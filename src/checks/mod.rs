//! Turns readings into the lines of the Health page. Pure: everything comes in as arguments,
//! so every rule can be tested without hardware. No rule lives in the UI.

use chrono::{Local, NaiveDateTime};
use serde::{Deserialize, Serialize};

use crate::history::{self, Entry};
use crate::known::{self, Known};
use crate::lang::Lang;
use crate::model::{Battery, Data, Power, Release};

mod battery;
mod cooling;
mod disk;
mod guides;
mod logs;
mod memory;
mod power;
mod release;
mod updates;

pub(crate) use cooling::{slow_test, slowed_by_heat, started_hot, too_slow};
/// Where the lines of the Health page start to warn. The History page draws the same limits.
pub(crate) use {
    battery::WORN as BATTERY_LIMIT, cooling::HOT as HEAT_LIMIT, disk::FILLING_UP as DISK_LIMIT,
    disk::WORN as WEAR_LIMIT,
};

/// Column widths of the Health page and the report, in characters.
pub(crate) const NAME_WIDTH: usize = 14;
pub(crate) const SENTENCE_WIDTH: usize = 30;
pub(crate) const VALUE_WIDTH: usize = 14;

/// The groups of the Health page, in the order they are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Level {
    Attention,
    Suggestion,
    /// Needs something from the user first, such as a load test.
    NotChecked,
    Good,
    /// A finding that the user has put aside. It is no worse than it was then.
    Known,
}

/// One line of the Health page and the page behind it.
#[derive(Debug, Clone, PartialEq)]
pub struct Check {
    /// Stable id, used to keep the selection when lines move: "cooling", "battery", ...
    pub id: &'static str,
    pub level: Level,
    /// Data loss or a full disk is near. Sorted first in its group and shown in red.
    pub urgent: bool,
    /// At most 14 characters, so it fits its column.
    pub name: String,
    /// A plain sentence without a full stop, at most 30 characters.
    pub sentence: String,
    /// Shown at the right edge, at most 11 characters: "95°C", "56%", "5 updates".
    pub value: String,
    /// 0.0 to 1.0 when a thin meter helps.
    pub meter: Option<f64>,
    /// Everything that is wrong here, worst first. The line shows the first one that the user doesn't
    /// know about; the details tell all of them.
    pub findings: Vec<Finding>,
    /// Reasons of findings that may be there all the same, because a reading for them is missing or
    /// says too little yet. What the user knows about them is kept until they are really gone.
    /// "failed" stands for the reasons of all the services that failed.
    pub not_ruled_out: Vec<&'static str>,
    /// Nothing is wrong and nobody needs a line that says so. It is not shown, and only lets go what
    /// the user knew about an earlier problem.
    pub silent: bool,
    pub detail: Detail,
}

/// One thing that is wrong, and how its line looks.
#[derive(Debug, Clone, PartialEq)]
pub struct Finding {
    /// What it is, the same in every language: "worn", "failed/cups.service".
    pub reason: String,
    pub level: Level,
    pub urgent: bool,
    pub sentence: String,
    pub value: String,
    pub meter: Option<f64>,
    /// Numbers that tell how bad it is, each where more is worse, and by how much it has to grow to be
    /// news again. Always in the same order; a last one that nobody can tell is left out.
    pub weight: Vec<(f64, f64)>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Detail {
    /// "Cooling: gets hot under heavy work"
    pub title: String,
    /// What it means, one or two sentences. The UI wraps it.
    pub text: String,
    pub actions: Vec<Action>,
    pub measurements: Vec<Measurement>,
    /// Draw the live temperature of the last two minutes, with this line as the limit.
    pub temperature_limit: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Measurement {
    pub name: String,
    pub value: String,
    /// What it should be or why it matters. May be empty.
    pub note: String,
    /// This number is the reason for the finding.
    pub hot: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Action {
    /// "Use the Balanced power profile"
    pub label: String,
    /// "applies right away", "open guide", "30 seconds", "asks for your password"
    pub hint: String,
    pub kind: ActionKind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ActionKind {
    /// Runs at once without root. Only for settings that can be put back.
    Apply(Setting),
    /// Shown in a dialog first, then run with `sh -c` in the real terminal, where `sudo` can
    /// ask for the password itself. `note` says what it does.
    Terminal { command: String, note: String },
    /// Steps the user does by hand.
    Guide { title: String, steps: Vec<String> },
    /// The 30-second load test.
    StressTest,
    /// The disk speed test. Asks first, because it writes about 3.5 GB.
    DiskTest,
    /// Read the SSD's health log with `sudo smartctl` and store it in the history.
    ReadSmart { device: String },
    /// Go to the Clean up page.
    OpenCleanUp,
    /// Replace sehatop with this release. Asks first.
    UpdateSehatop(Release),
    /// "I know about this": hide the finding of this check until it gets worse.
    PutAside(&'static str),
    /// Show the finding of this check again.
    BringBack(&'static str),
}

/// What an action sets. How is only worked out right before it happens, see `change`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Setting {
    BalancedProfile,
    BalancedOnCharger,
    /// Stop charging at 80%, and charge until it is full again.
    ChargeLimit,
    FullCharge,
}

/// Steps that change a setting, and what they did in words.
#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    /// Run one after another until one fails. None when it is set like that already.
    pub steps: Vec<Step>,
    /// "The power profile changed from Performance to Balanced."
    pub done: String,
    /// "The power profile is Performance again."
    pub undone: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub command: Vec<String>,
    /// What puts back the earlier value. `None` when nobody knows it.
    pub back: Option<Vec<Vec<String>>>,
}

/// The way back from a change.
#[derive(Debug, Clone, PartialEq)]
pub struct TakeBack {
    pub commands: Vec<Vec<String>>,
    pub done: String,
}

impl Change {
    /// Somebody has set it like that already.
    fn already(done: impl Into<String>) -> Self {
        Change { steps: Vec::new(), done: done.into(), undone: String::new() }
    }

    /// The way back from the first so many steps, the last one first. `None` when that changed nothing,
    /// or something that nobody can put back.
    pub fn take_back(&self, steps: usize) -> Option<TakeBack> {
        let back: Option<Vec<_>> = self.steps[..steps].iter().rev().map(|step| step.back.clone()).collect();
        let commands = back?.concat();
        (!commands.is_empty()).then(|| TakeBack { commands, done: self.undone.clone() })
    }
}

/// How to change this setting, coming from these values. They have to be new: since the last reading
/// somebody may have changed it elsewhere, and that is what an undo has to bring back. `None` when
/// there is no tool for it.
pub fn change(setting: Setting, power: &Power, battery: &Battery, lang: Lang) -> Option<Change> {
    match setting {
        Setting::BalancedProfile => power::to_balanced(power, lang),
        Setting::BalancedOnCharger => Some(power::to_balanced_on_charger(power, lang)),
        Setting::ChargeLimit => battery::to_limit(battery, battery::GENTLE_LIMIT, lang),
        Setting::FullCharge => battery::to_limit(battery, battery::FULL, lang),
    }
}

/// Every line that applies to this laptop, sorted by level, urgent ones first. Lines whose
/// readings have not arrived yet are left out, and so is hardware that isn't there.
/// `history` is oldest first. `known` is what the user has put aside.
pub fn evaluate(data: &Data, history: &[Entry], known: &Known, lang: Lang) -> Vec<Check> {
    evaluate_at(data, history, known, lang, Local::now().naive_local())
}

/// What every rule gets to see.
struct Input<'a> {
    data: &'a Data,
    history: &'a [Entry],
    lang: Lang,
    /// Local time. Passed in, so rules about "the last 7 days" can be tested.
    now: NaiveDateTime,
}

impl Input<'_> {
    /// "9 Dec", with its year when it isn't the last 9 December.
    fn day(&self, iso: &str) -> String {
        let day = iso.get(..10).and_then(|day| day.parse().ok());
        day.map_or_else(|| self.lang.day(iso), |day| history::day_text(day, self.now.date(), self.lang))
    }
}

fn evaluate_at(data: &Data, history: &[Entry], known: &Known, lang: Lang, now: NaiveDateTime) -> Vec<Check> {
    let input = Input { data, history, lang, now };
    let mut checks = apply_rules(&input);
    checks.retain(|check| !check.silent);
    for check in &mut checks {
        check.leave_out(known, &input);
    }
    checks.sort_by_key(|c| (c.level, !c.urgent));
    checks
}

/// Takes away the notes about problems that are gone, so the next one of the same kind is news.
pub fn solved(data: &Data, history: &[Entry], known: &Known) -> known::Edit {
    let now = Local::now().naive_local();
    known.solved(&apply_rules(&Input { data, history, lang: Lang::En, now }))
}

/// The line that shows what came of an action when the line that offered it is gone.
pub fn result_of(id: &str) -> Option<&'static str> {
    match id {
        "charge-limit" => Some("battery"),
        "asus-power" => Some("power-profile"),
        _ => None,
    }
}

/// What the readings say, whatever the user has put aside.
fn apply_rules(input: &Input) -> Vec<Check> {
    // Also the order of the lines within a level.
    let rules: [fn(&Input) -> Option<Check>; 15] = [
        cooling::cooling,
        release::release,
        battery::battery,
        memory::memory,
        disk::disk,
        disk::ssd,
        logs::wifi,
        logs::system,
        power::profile,
        power::asus,
        power::graphics,
        battery::charge_limit,
        disk::trim,
        logs::boot_partition,
        updates::updates,
    ];
    rules.iter().filter_map(|rule| rule(input)).collect()
}

/// "2 things need attention", or that nothing does. What the user has put aside is no news, but it
/// is no reason to call the laptop healthy either.
pub fn headline(checks: &[Check], lang: Lang) -> String {
    let count = |level| checks.iter().filter(|c| c.level == level).count();
    let known = count(Level::Known);
    let known_things = match known {
        1 => lang.t("1 thing you know about", "1 hal yang sudah kamu tahu").to_string(),
        n => lang.t(format!("{n} things you know about"), format!("{n} hal yang sudah kamu tahu")),
    };
    match (count(Level::Attention), count(Level::Suggestion), count(Level::Good)) {
        (0, 0, _) if known > 0 => {
            lang.t(format!("Nothing new, {known_things}"), format!("Tidak ada yang baru, {known_things}"))
        }
        (0, 1, _) if known > 0 => {
            lang.t(format!("1 suggestion, {known_things}"), format!("Ada 1 saran, {known_things}"))
        }
        (0, n, _) if known > 0 => {
            lang.t(format!("{n} suggestions, {known_things}"), format!("Ada {n} saran, {known_things}"))
        }
        (0, 0, 0) => {
            // Without a single result nobody can say that the laptop is healthy.
            lang.t("Nothing has been checked yet", "Belum ada yang diperiksa").to_string()
        }
        (0, 0, _) => lang
            .t("Your laptop is healthy, nothing to do", "Laptopmu sehat, tidak ada yang perlu dilakukan")
            .to_string(),
        (0, 1, _) => lang.t("Nothing is wrong, 1 suggestion", "Tidak ada masalah, ada 1 saran").to_string(),
        (0, n, _) => {
            lang.t(format!("Nothing is wrong, {n} suggestions"), format!("Tidak ada masalah, ada {n} saran"))
        }
        (1, ..) => lang.t("1 thing needs attention", "Ada 1 hal yang perlu diperhatikan").to_string(),
        (n, ..) => {
            lang.t(format!("{n} things need attention"), format!("Ada {n} hal yang perlu diperhatikan"))
        }
    }
}

// ---------------------------------------------------------------- building blocks for the rules

impl Check {
    fn new(
        id: &'static str,
        level: Level,
        name: &str,
        sentence: impl Into<String>,
        value: impl Into<String>,
    ) -> Self {
        let sentence = sentence.into();
        let title = format!("{name}: {}", lower_first(&sentence));
        Check {
            id,
            level,
            urgent: false,
            name: name.to_string(),
            sentence,
            value: fit(&value.into(), VALUE_WIDTH),
            meter: None,
            findings: Vec::new(),
            not_ruled_out: Vec::new(),
            silent: false,
            detail: Detail { title, ..Detail::default() },
        }
    }

    /// A line with these findings. `None` without any.
    fn found(id: &'static str, name: &str, findings: Vec<Finding>) -> Option<Self> {
        let mut check = Check::new(id, Level::Attention, name, "", "");
        check.show(findings.first()?);
        Some(Check { findings, ..check })
    }

    /// For a line that is there only when something is wrong, and now nothing is.
    fn fine(id: &'static str) -> Self {
        Check { silent: true, ..Check::new(id, Level::Good, "", "", "") }
    }

    /// The line, as it is by now, is about a problem, and that is the only one it can have.
    fn only(&mut self, reason: &str, weight: Vec<(f64, f64)>) {
        self.findings = vec![Finding {
            urgent: self.urgent,
            meter: self.meter,
            weight,
            ..Finding::new(reason, self.level, &*self.sentence, &*self.value)
        }];
    }

    fn show(&mut self, finding: &Finding) {
        (self.level, self.urgent, self.meter) = (finding.level, finding.urgent, finding.meter);
        (self.sentence, self.value) = (finding.sentence.clone(), fit(&finding.value, VALUE_WIDTH));
        self.detail.title = format!("{}: {}", self.name, lower_first(&finding.sentence));
    }

    /// Show the first finding that the user doesn't know about. Without one the line goes to Known.
    fn leave_out(&mut self, known: &Known, input: &Input) {
        let lang = input.lang;
        let note = |finding: &Finding| known.note(self.id, finding);
        let Some(open) = self.findings.iter().find(|finding| note(finding).is_none()).cloned() else {
            if let Some(day) = self.findings.first().and_then(note).map(|note| input.day(&note.day)) {
                self.hide(&day, lang);
            }
            return;
        };
        let aside = self.findings.iter().filter(|finding| note(finding).is_some());
        // All failed services have the same sentence, so there it takes the name.
        let words = |finding: &Finding| match finding.reason.split_once('/') {
            Some((_, name)) => name.to_string(),
            None => lower_first(&finding.sentence),
        };
        let aside: Vec<String> = aside.map(words).collect();
        self.show(&open);
        if !aside.is_empty() {
            let aside = aside.join("; ");
            self.detail.text +=
                &lang.t(format!(" You already know: {aside}."), format!(" Yang sudah kamu tahu: {aside}."));
        }
        // A disk that fails or is full can't wait.
        if !self.findings.iter().any(|finding| finding.urgent) {
            self.offer_to_hide(lang);
        }
    }

    fn offer_to_hide(&mut self, lang: Lang) {
        self.detail.actions.push(Action {
            label: lang.t("I know about this", "Aku sudah tahu").to_string(),
            hint: lang.t("hides it until it gets worse", "disembunyikan sampai memburuk").to_string(),
            kind: ActionKind::PutAside(self.id),
        });
    }

    fn hide(&mut self, day: &str, lang: Lang) {
        self.level = Level::Known;
        self.detail.text += &lang.t(
            format!(" You put this aside on {day}. It comes back when it gets worse."),
            format!(" Kamu sudah tahu soal ini sejak {day}. Nanti muncul lagi kalau memburuk."),
        );
        self.detail.actions.push(Action {
            label: lang.t("Show it as a finding again", "Tampilkan lagi seperti semula").to_string(),
            hint: lang.t("applies right away", "langsung berlaku").to_string(),
            kind: ActionKind::BringBack(self.id),
        });
    }
}

impl Finding {
    fn new(
        reason: impl Into<String>,
        level: Level,
        sentence: impl Into<String>,
        value: impl Into<String>,
    ) -> Self {
        Finding {
            reason: reason.into(),
            level,
            urgent: false,
            sentence: sentence.into(),
            value: value.into(),
            meter: None,
            weight: Vec::new(),
        }
    }
}

impl Measurement {
    fn new(name: impl Into<String>, value: impl Into<String>, note: impl Into<String>) -> Self {
        Measurement { name: name.into(), value: value.into(), note: note.into(), hot: false }
    }

    fn hot(self, hot: bool) -> Self {
        Measurement { hot, ..self }
    }
}

impl Action {
    fn terminal(label: &str, hint: &str, command: impl Into<String>, note: impl Into<String>) -> Self {
        let kind = ActionKind::Terminal { command: command.into(), note: note.into() };
        Action { label: label.to_string(), hint: hint.to_string(), kind }
    }

    /// `label` is also the title of the guide.
    fn guide(label: &str, lang: Lang, steps: Vec<String>) -> Self {
        Action {
            label: label.to_string(),
            hint: lang.t("open guide", "buka panduan").to_string(),
            kind: ActionKind::Guide { title: label.to_string(), steps },
        }
    }
}

/// In the place of a value, where the sentence speaks only for the smaller half.
fn rest_not_read(lang: Lang) -> &'static str {
    lang.t("rest not read", "sisanya belum")
}

/// The reasons for which this is true.
fn reasons<const N: usize>(list: [(&'static str, bool); N]) -> Vec<&'static str> {
    list.into_iter().filter(|(_, is_true)| *is_true).map(|(reason, _)| reason).collect()
}

fn applies_now(label: &str, setting: Setting, lang: Lang) -> Action {
    Action {
        label: label.to_string(),
        hint: lang.t("applies right away", "langsung berlaku").to_string(),
        kind: ActionKind::Apply(setting),
    }
}

fn asks_password(lang: Lang) -> &'static str {
    lang.t("asks for your password", "minta kata sandimu")
}

/// Keeps a leading abbreviation such as "NVIDIA" as it is.
fn lower_first(text: &str) -> String {
    let mut chars = text.chars();
    match (chars.next(), chars.clone().next()) {
        (Some(first), second) if !second.is_some_and(char::is_uppercase) => {
            first.to_lowercase().chain(chars).collect()
        }
        _ => text.to_string(),
    }
}

/// Cut text that is too long for its column. Only names from the machine ever need it.
pub(crate) fn fit(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.to_string();
    }
    text.chars().take(width.saturating_sub(1)).chain(['…']).collect()
}

fn percent(value: f64, lang: Lang) -> String {
    format!("{}%", lang.num(value, 0))
}

fn degrees(value: f64, lang: Lang) -> String {
    format!("{}°C", lang.num(value, 0))
}

/// A percentage as the filled part of a meter.
fn filled(percent: f64) -> Option<f64> {
    Some((percent / 100.0).clamp(0.0, 1.0))
}

/// "5 updates", or just the number when it is so long that the word would push the sentence aside.
fn counted(n: u32, word: &str, lang: Lang) -> String {
    const WIDTH: usize = 11;
    let number = lang.num(f64::from(n), 0);
    let full = format!("{number} {word}");
    if full.chars().count() <= WIDTH { full } else { number }
}

#[cfg(test)]
pub(crate) mod testing {
    use chrono::NaiveDate;
    use serde_json::Value;

    use super::*;

    pub(super) fn now() -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 12, 24).unwrap().and_hms_opt(10, 0, 0).unwrap()
    }

    pub(super) fn entry(day: &str, kind: &str, data: Value) -> Entry {
        Entry { ts: format!("{day}T09:30:00+08:00"), kind: kind.to_string(), data, source: None }
    }

    /// A line of which only this matters.
    pub(crate) fn finding(
        id: &'static str,
        level: Level,
        reason: &'static str,
        weight: Option<(f64, f64)>,
    ) -> Check {
        let mut check = Check::new(id, level, "Name", "Sentence", "");
        if !reason.is_empty() {
            check.only(reason, weight.into_iter().collect());
        }
        check
    }

    /// The line as its rule made it, without the action to put it aside.
    pub(super) fn find(data: &Data, history: &[Entry], lang: Lang, id: &str) -> Option<Check> {
        let checks = apply_rules(&Input { data, history, lang, now: now() });
        checks.into_iter().find(|c| c.id == id && !c.silent)
    }

    /// The names of the notes about problems that are gone.
    pub(super) fn gone(data: &Data, history: &[Entry], known: &Known) -> Vec<String> {
        let checks = apply_rules(&Input { data, history, lang: Lang::En, now: now() });
        known.solved(&checks).into_iter().map(|(name, _)| name).collect()
    }

    /// The English line with this id, which must be there.
    pub(super) fn line(data: &Data, history: &[Entry], id: &str) -> Check {
        find(data, history, Lang::En, id).unwrap_or_else(|| panic!("no line {id}"))
    }

    pub(super) fn measured<'a>(check: &'a Check, name: &str) -> Option<&'a Measurement> {
        check.detail.measurements.iter().find(|m| m.name == name)
    }

    /// The command of the first action that opens the terminal.
    pub(super) fn terminal(check: &Check) -> Option<&str> {
        check.detail.actions.iter().find_map(|a| match &a.kind {
            ActionKind::Terminal { command, .. } => Some(command.as_str()),
            _ => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use serde_json::json;

    use super::testing::{entry, find, measured, now};
    use super::*;
    use crate::lang::Lang::{En, Id};
    use crate::model::{
        Asusd, Cpu, Disk, Logs, ProfileTool, Smart, Support, Trim, Updates, UpgradeTool, sample,
    };
    use crate::update::Version;

    type Situation = (Data, Vec<Entry>);

    fn old_stress() -> Entry {
        let data = json!({"max_temp_c": 95, "avg_w": 47.4, "avg_mhz_late": 3400, "throttle_events": 37283});
        entry("2026-12-09", "stress", data)
    }

    #[test]
    fn a_laptop_with_some_problems() {
        let checks = evaluate_at(&sample(), &[old_stress()], &Known::default(), En, now());
        let lines: Vec<_> = checks.iter().map(|c| (c.level, c.id, c.sentence.as_str(), &*c.value)).collect();
        use Level::{Attention, Good, NotChecked, Suggestion};
        assert_eq!(
            lines,
            [
                (Attention, "cooling", "Gets hot under heavy work", "95°C"),
                (Attention, "battery", "Holds much less than when new", "56% of new"),
                (Suggestion, "power-profile", "Makes the laptop hot and loud", "Performance"),
                (Suggestion, "boot-partition", "Needs a one-time repair", "not clean"),
                (Suggestion, "updates", "Some apps can be updated", "5 updates"),
                (NotChecked, "ssd", "Reading its wear needs sudo", "read now"),
                (Good, "memory", "Enough room, 7.4 GB free", "55%"),
                (Good, "disk", "Enough room, 109 GB free", "76%"),
                (Good, "wifi", "Stable for the last 7 days", "0 crashes"),
                (Good, "system", "All services are running", "0 failed"),
            ]
        );
        assert_eq!(checks[0].detail.title, "Cooling: gets hot under heavy work");
        assert_eq!(headline(&checks, En), "2 things need attention");
        assert_eq!(headline(&checks, Id), "Ada 2 hal yang perlu diperhatikan");
    }

    #[test]
    fn urgent_lines_come_first_in_their_group() {
        let mut data = sample();
        data.disk.as_mut().unwrap().root.as_mut().unwrap().pct = 95.0;
        let checks = evaluate_at(&data, &[old_stress()], &Known::default(), En, now());
        let ids: Vec<_> = checks.iter().take(3).map(|c| c.id).collect();
        assert_eq!(ids, ["disk", "cooling", "battery"]);
    }

    /// A laptop without security updates is a danger to its user, a worn battery is only a bother.
    #[test]
    fn the_end_of_support_comes_before_the_battery() {
        let mut data = sample();
        data.system.as_mut().unwrap().support.as_mut().unwrap().until = "2026-11-14".into();
        let checks = evaluate_at(&data, &[old_stress()], &Known::default(), En, now());
        let ids: Vec<_> = checks.iter().take(3).map(|c| c.id).collect();
        assert_eq!(ids, ["cooling", "release", "battery"]);
    }

    #[test]
    fn nothing_is_said_about_what_was_not_read() {
        assert_eq!(evaluate_at(&Data::default(), &[old_stress()], &Known::default(), En, now()), []);
        // Everything has reported, but this machine has none of the hardware.
        let empty = Data {
            system: Some(Default::default()),
            cpu: Some(Default::default()),
            power: Some(Default::default()),
            gpu: Some(Default::default()),
            memory: Some(Default::default()),
            battery: Some(Default::default()),
            disk: Some(Default::default()),
            logs: Some(Logs { readable: true, days: 7, ..Default::default() }),
            updates: Some(Default::default()),
            release: None,
        };
        let ids: Vec<_> =
            evaluate_at(&empty, &[old_stress()], &Known::default(), En, now()).iter().map(|c| c.id).collect();
        assert_eq!(ids, ["system"]);
    }

    #[test]
    fn headlines() {
        let check = |level| Check::new("x", level, "X", "Y", "");
        let (attention, suggestion) = (check(Level::Attention), check(Level::Suggestion));
        let (unknown, good) = (check(Level::NotChecked), check(Level::Good));
        let one = [attention, good.clone()];
        assert_eq!(headline(&one, En), "1 thing needs attention");
        let tip = [suggestion.clone(), good.clone()];
        assert_eq!(headline(&tip, En), "Nothing is wrong, 1 suggestion");
        let tips = [suggestion.clone(), suggestion.clone(), suggestion];
        assert_eq!(headline(&tips, En), "Nothing is wrong, 3 suggestions");
        assert_eq!(headline(&tips, Id), "Tidak ada masalah, ada 3 saran");
        assert_eq!(headline(&[unknown.clone(), good], En), "Your laptop is healthy, nothing to do");
        // Not a single result is no reason to call the laptop healthy.
        assert_eq!(headline(&[unknown], En), "Nothing has been checked yet");
        assert_eq!(headline(&[], Id), "Belum ada yang diperiksa");
    }

    #[test]
    fn what_the_user_knows_is_not_counted_but_not_healthy_either() {
        let check = |level| Check::new("x", level, "X", "Y", "");
        let (known, good) = (check(Level::Known), check(Level::Good));
        let one = [good.clone(), known.clone()];
        assert_eq!(headline(&one, En), "Nothing new, 1 thing you know about");
        assert_eq!(headline(&one, Id), "Tidak ada yang baru, 1 hal yang sudah kamu tahu");
        assert_eq!(headline(&[known.clone(), known.clone()], En), "Nothing new, 2 things you know about");
        let tip = [check(Level::Suggestion), good.clone(), known.clone()];
        assert_eq!(headline(&tip, En), "1 suggestion, 1 thing you know about");
        assert_eq!(headline(&tip, Id), "Ada 1 saran, 1 hal yang sudah kamu tahu");
        let open = [check(Level::Attention), good, known];
        assert_eq!(headline(&open, En), "1 thing needs attention");
    }

    #[test]
    fn a_finding_is_put_aside_and_comes_back() {
        let data = sample();
        let checks = |known: &Known, data: &Data| evaluate_at(data, &[], known, En, now());
        let battery = |checks: &[Check]| checks.iter().find(|c| c.id == "battery").cloned().unwrap();
        let open = battery(&checks(&Known::default(), &data));
        let last = open.detail.actions.last().unwrap();
        assert_eq!((&*last.label, &last.kind), ("I know about this", &ActionKind::PutAside("battery")));

        let known = Known::of(std::slice::from_ref(&open));
        let all = checks(&known, &data);
        let aside = battery(&all);
        assert_eq!(all.last(), Some(&aside), "the last line of all");
        assert_eq!((aside.level, &aside.sentence, &aside.value), (Level::Known, &open.sentence, &open.value));
        assert!(aside.detail.text.contains("You put this aside on 24 Dec."), "{}", aside.detail.text);
        let next_year = now() + chrono::TimeDelta::days(365);
        let later = battery(&evaluate_at(&data, &[], &known, En, next_year)).detail.text;
        assert!(later.contains("You put this aside on 24 Dec 2026."), "{later}");
        let last = aside.detail.actions.last().unwrap();
        assert_eq!(last.kind, ActionKind::BringBack("battery"));
        // Everything else that can be done about it stays.
        let others = |check: &Check| check.detail.actions[..check.detail.actions.len() - 1].to_vec();
        assert_eq!(others(&aside), others(&open));

        let with_health = |health| {
            let mut data = sample();
            data.battery.as_mut().unwrap().health_pct = Some(health);
            battery(&checks(&known, &data)).level
        };
        let now = data.battery.as_ref().unwrap().health_pct.unwrap();
        assert_eq!(with_health(now - 4.9), Level::Known);
        assert_eq!(with_health(now - 5.0), Level::Attention);
        assert_eq!(with_health(85.0), Level::Good);
    }

    /// The log and the answer from GitHub come after the rest. Until then nobody can say that the
    /// problem is gone.
    #[test]
    fn a_note_waits_for_the_reading_it_is_about() {
        let forgets = |note, data: &Data| !testing::gone(data, &[], &Known::of(&[note])).is_empty();
        let ran_out = || testing::finding("memory", Level::Attention, "ran-out", None);
        let failed = || testing::finding("system", Level::Attention, "failed/cups.service", None);
        let waiting = || testing::finding("updates", Level::Suggestion, "waiting", None);
        let updates = |packages, flatpak, has_flatpak| Data {
            updates: Some(Updates { packages, flatpak, has_flatpak, ..Updates::default() }),
            ..sample()
        };
        assert!(forgets(ran_out(), &sample()));
        assert!(!forgets(ran_out(), &Data { logs: None, ..sample() }));

        assert!(forgets(failed(), &sample()));
        for unread in [
            |logs: &mut Logs| logs.system_units_unread = true,
            |logs: &mut Logs| logs.user_units_unread = true,
            // With something else that is wrong, so the line is there as a finding.
            |logs: &mut Logs| {
                logs.system_units_unread = true;
                logs.unclean_shutdowns = vec!["2026-12-20 01:02:03".into()];
            },
        ] {
            let mut data = sample();
            unread(data.logs.as_mut().unwrap());
            assert!(!forgets(failed(), &data), "{:?}", data.logs);
        }

        assert!(forgets(waiting(), &updates(Some(0), Some(0), true)));
        assert!(forgets(waiting(), &updates(Some(0), None, false)), "there is no Flatpak");
        assert!(!forgets(waiting(), &updates(Some(0), None, true)));
        assert!(!forgets(waiting(), &updates(None, Some(0), true)));
        // A new sehatop is a finding, although the packages are still unread.
        let mut data = updates(None, Some(0), true);
        data.release = Some(Release { version: Version::parse("999.0.0").unwrap(), file: "/x".into() });
        assert!(!forgets(waiting(), &data));

        let new_sehatop = || testing::finding("updates", Level::Suggestion, "sehatop", None);
        let mut data = sample();
        data.updates = Some(Updates { packages: Some(0), ..Updates::default() });
        assert!(!forgets(new_sehatop(), &data));
        data.release = Some(Release { version: Version::parse("0.0.1").unwrap(), file: "/x".into() });
        assert!(forgets(new_sehatop(), &data));
    }

    /// A line shows only one problem, and the others must not hide behind a note about it.
    #[test]
    fn the_line_shows_the_first_problem_that_is_not_put_aside() {
        let with = |units: &[&str], unclean: usize| {
            let mut data = sample();
            let logs = data.logs.as_mut().unwrap();
            logs.failed_units = units.iter().map(|unit| unit.to_string()).collect();
            logs.unclean_shutdowns = vec!["2026-12-20T09:00:00+08:00".into(); unclean];
            data
        };
        let system = |known: &Known, data: &Data| {
            let checks = evaluate_at(data, &[], known, En, now());
            checks.into_iter().find(|check| check.id == "system").unwrap()
        };
        let note = |data: &Data| Known::of(&[system(&Known::default(), data)]);
        let one = note(&with(&["cups.service"], 0));
        assert_eq!(system(&one, &with(&["cups.service"], 0)).level, Level::Known);

        let check = system(&one, &with(&["bluetooth.service"], 0));
        assert_eq!((check.level, &*check.sentence), (Level::Attention, "A service has failed"));
        let check = system(&one, &with(&["bluetooth.service", "cups.service"], 3));
        assert_eq!((check.level, &*check.sentence), (Level::Attention, "2 services have failed"));
        assert!(check.detail.text.ends_with(" You already know: cups.service."), "{}", check.detail.text);
        let check = system(&one, &with(&["cups.service"], 3));
        assert_eq!((&*check.sentence, &*check.value), ("Was not shut down properly", "3 times"));
        assert_eq!(check.detail.title, "System: was not shut down properly");
        // All of them are on the page, so "I know about this" is about all of them.
        let last = &check.detail.actions.last().unwrap().kind;
        assert_eq!(*last, ActionKind::PutAside("system"));
        let all = note(&with(&["cups.service"], 3));
        assert_eq!(system(&all, &with(&["cups.service"], 3)).level, Level::Known);
        assert_eq!(system(&all, &with(&["cups.service"], 4)).level, Level::Attention);

        // One that was repaired is forgotten, although the other still fails.
        let both = note(&with(&["bluetooth.service", "cups.service"], 0));
        let gone = |data: &Data| testing::gone(data, &[], &both);
        assert_eq!(gone(&with(&["cups.service"], 0)), ["system/failed/bluetooth.service"]);
    }

    /// Some lines are there only when something is wrong. Without a line the note has to go too, or
    /// the next time would stay hidden.
    #[test]
    fn a_line_that_is_gone_is_solved_when_it_could_be_checked() {
        let change = |change: &dyn Fn(&mut Data)| {
            let mut data = sample();
            change(&mut data);
            data
        };
        let logs = |dirty, readable| {
            change(&|d| {
                let logs = d.logs.as_mut().unwrap();
                (logs.efi_device, logs.efi_dirty) = (Some("/dev/nvme0n1p1".into()), dirty);
                logs.readable = readable;
            })
        };
        let trim = |enabled| change(&|d| d.disk.as_mut().unwrap().trim.as_mut().unwrap().enabled = enabled);
        let limit = |limit| {
            change(&|d| {
                d.battery.as_mut().unwrap().charge_limit = limit;
                d.power.as_mut().unwrap().on_ac = Some(true);
            })
        };
        let graphics =
            |mode: Option<&str>| change(&|d| d.power.as_mut().unwrap().graphics = mode.map(str::to_string));
        let asus = |epp: &str| {
            change(&|d| {
                let asusd = d.power.as_mut().unwrap().asusd.as_mut().unwrap();
                asusd.epp_balanced = Some(epp.into());
            })
        };
        let no_asusd = change(&|d| d.power.as_mut().unwrap().asusd = None);
        let until = |until: &str| {
            change(&|d| d.system.as_mut().unwrap().support.as_mut().unwrap().until = until.into())
        };
        let no_support = change(&|d| d.system.as_mut().unwrap().support = None);
        for (id, wrong, fine, unread) in [
            ("boot-partition", logs(true, true), logs(false, true), logs(false, false)),
            ("trim", trim(false), trim(true), change(&|d| d.disk.as_mut().unwrap().trim = None)),
            ("charge-limit", limit(Some(100.0)), limit(Some(80.0)), limit(None)),
            ("graphics", graphics(Some("nvidia")), graphics(Some("hybrid")), graphics(None)),
            ("asus-power", asus("Performance"), asus("BalancePerformance"), no_asusd),
            ("release", until("2026-12-01"), until("2029-05-31"), no_support),
        ] {
            let found = find(&wrong, &[], En, id).unwrap();
            let note = format!("{id}/{}", found.findings[0].reason);
            let known = Known::of(&[found]);
            assert_eq!(testing::gone(&wrong, &[], &known), [""; 0], "{id}");
            assert_eq!(testing::gone(&unread, &[], &known), [""; 0], "{id}");
            assert_eq!(testing::gone(&fine, &[], &known), [note], "{id}");
            // It is still not worth a line.
            let checks = evaluate_at(&fine, &[], &known, En, now());
            assert!(checks.iter().all(|check| check.id != id && !check.silent), "{id}");
        }
        let known = Known::of(&[find(&logs(true, true), &[], En, "boot-partition").unwrap()]);
        assert_eq!(solved(&logs(false, true), &[], &known), [("boot-partition/dirty".to_string(), None)]);
    }

    #[test]
    fn something_urgent_can_not_be_put_aside() {
        let mut data = sample();
        let mut pct = |pct| {
            data.disk.as_mut().unwrap().root.as_mut().unwrap().pct = pct;
            find(&data, &[], En, "disk").unwrap()
        };
        let known = Known::of(&[pct(94.0), pct(96.0)]);
        let checks = evaluate_at(&data, &[], &known, En, now());
        assert_eq!((checks[0].id, checks[0].level, checks[0].urgent), ("disk", Level::Attention, true));
        let is_note = |a: &Action| matches!(a.kind, ActionKind::PutAside(_) | ActionKind::BringBack(_));
        assert!(!checks[0].detail.actions.iter().any(is_note));
    }

    /// Only a finding can be put aside, so only a finding offers it.
    #[test]
    fn lines_without_a_finding_have_nothing_to_put_aside() {
        for check in evaluate_at(&sample(), &[], &Known::default(), En, now()) {
            let offers = check.detail.actions.iter().any(|a| a.kind == ActionKind::PutAside(check.id));
            assert_eq!(offers, check.level <= Level::Suggestion, "{}", check.id);
        }
    }

    #[test]
    fn a_new_sehatop_and_the_end_of_support_are_never_hidden() {
        let with = |packages, version: Option<&str>, until: &str| {
            let mut data = sample();
            data.system.as_mut().unwrap().support.as_mut().unwrap().until = until.into();
            data.updates = Some(Updates { packages: Some(packages), ..Updates::default() });
            let file = "/usr/local/bin/sehatop".into();
            data.release = version.map(|v| Release { version: Version::parse(v).unwrap(), file });
            data
        };
        let hidden = |then: &Data, now_: &Data| {
            let known = Known::of(&evaluate_at(then, &[], &Known::default(), En, now()));
            let checks = evaluate_at(now_, &[], &known, En, now());
            checks.iter().find(|c| c.id == "updates").unwrap().level == Level::Known
        };
        let (alive, dead) = ("2029-05-31", "2026-12-23");
        let few = with(5, None, alive);
        assert!(hidden(&few, &with(24, None, alive)));
        assert!(!hidden(&few, &with(25, None, alive)));
        assert!(!hidden(&few, &with(5, Some("999.0.0"), alive)));
        assert!(!hidden(&few, &with(5, None, dead)));
        let newer = with(5, Some("999.0.0"), alive);
        assert!(hidden(&newer, &with(9, Some("999.0.0"), alive)));
        assert!(!hidden(&newer, &with(5, Some("999.0.1"), alive)));
        assert!(!hidden(&newer, &with(5, Some("999.0.0"), dead)));
        assert!(!hidden(&with(0, None, dead), &with(0, Some("999.0.0"), dead)));
        // Another problem than the one that was put aside, and that one doesn't hide it.
        assert!(!hidden(&with(0, None, dead), &with(5, None, dead)));
        assert!(hidden(&with(5, None, dead), &with(0, None, dead)));

        // The line about the version itself: a note about one version says nothing about the next.
        let release = |then: &str, today: &str| {
            let known = Known::of(&evaluate_at(&with(0, None, then), &[], &Known::default(), En, now()));
            let checks = evaluate_at(&with(0, None, today), &[], &known, En, now());
            checks.iter().find(|c| c.id == "release").unwrap().level
        };
        assert_eq!(release("2026-07-09", "2026-07-09"), Level::Known);
        assert_eq!(release("2026-07-09", "2026-12-01"), Level::Attention);
        assert_eq!(release("2027-01-15", "2026-12-23"), Level::Attention);
        assert_eq!(release("2027-01-15", "2027-01-15"), Level::Known);
    }

    #[test]
    fn texts_are_shaped_for_their_columns() {
        assert_eq!(lower_first("Gets hot"), "gets hot");
        assert_eq!(lower_first("NVIDIA GPU is on"), "NVIDIA GPU is on");
        assert_eq!(lower_first("A service"), "a service");
        assert_eq!(lower_first(""), "");
        assert_eq!(fit("Balanced", 11), "Balanced");
        assert_eq!(fit("Performances", 11), "Performanc…");
        assert_eq!(counted(999, "crashes", En), "999 crashes");
        assert_eq!(counted(1000, "crashes", En), "1,000");
    }

    /// The collector leaves the log out when it could not be read in time, and calls an adapter
    /// that crashes without a known message "no WiFi". Then the lines are missing, and nothing else
    /// may claim to know what is in there.
    #[test]
    fn what_was_not_read_is_left_out() {
        for (lang, closed) in [(En, "Programs closed"), (Id, "Program yang ditutup")] {
            let ids = |data: &Data| -> Vec<&str> {
                evaluate_at(data, &[], &Known::default(), lang, now()).iter().map(|c| c.id).collect()
            };
            let all = ids(&sample());
            let without = |gone: &[&str]| -> Vec<&str> {
                all.iter().filter(|id| !gone.contains(id)).copied().collect()
            };
            let memory = |data: &Data| find(data, &[], lang, "memory").unwrap();
            let mut data = sample();
            data.logs.as_mut().unwrap().has_wifi = false;
            assert_eq!(ids(&data), without(&["wifi"]));
            assert!(measured(&memory(&data), closed).is_some());
            data.logs = None;
            assert_eq!(ids(&data), without(&["wifi", "system", "boot-partition"]));
            assert_eq!(measured(&memory(&data), closed), None);
            assert_eq!(memory(&data).sentence, memory(&sample()).sentence);
        }
    }

    /// Laptops in all kinds of trouble, so that every sentence is on screen once.
    fn situations() -> Vec<Situation> {
        let mut all: Vec<Situation> = vec![(sample(), vec![]), (sample(), vec![old_stress()])];
        for (max, start, late, events) in [
            (78.0, Some(4100), Some(4000), Some(0)),
            (88.0, Some(4100), Some(3000), Some(50)),
            (92.0, Some(4100), Some(4000), Some(5)),
            (92.0, Some(4100), Some(3000), Some(0)),
            (99.0, Some(4100), Some(3000), None),
            (92.0, None, None, None),
            (97.0, None, Some(3000), Some(50)),
        ] {
            let data = json!({"max_temp_c": max, "start_mhz": start, "avg_mhz_late": late,
                "throttle_events": events, "avg_w": 128.4});
            all.push((sample(), vec![entry("2026-12-20", "stress", data)]));
        }
        // Far too slow, with and without a reason for it.
        for (on_ac, profile) in
            [(true, "Balanced"), (false, "Balanced"), (true, "Battery"), (false, "Battery")]
        {
            let data = json!({"max_temp_c": 62, "start_mhz": 1400, "avg_mhz_late": 1400, "throttle_events": 0,
                "base_mhz": 2700, "on_ac": on_ac, "profile": profile});
            all.push((sample(), vec![entry("2026-12-20", "stress", data)]));
        }
        // Slowed down by heat in everyday use, alone and on top of what a test says.
        for (minutes, awake) in [(0.1, 5.0), (59.0, 100.0), (202.0, 2009.0), (74_040.0, 74_040.0)] {
            let mut data = sample();
            let cpu = data.cpu.as_mut().unwrap();
            (cpu.pkg_throttle_ms, cpu.awake_s) = (Some(minutes * 60_000.0), Some(awake * 60.0));
            all.push((data.clone(), vec![]));
            all.push((data, vec![old_stress()]));
        }
        // Without the key, as the older tool wrote it.
        let old = json!({"max_temp_c": 92, "avg_mhz_late": 3000, "avg_w": 80});
        all.push((sample(), vec![entry("2026-12-20", "stress", old)]));
        for smart in [
            json!({"percentage_used": 4, "tb_written": 1234.5, "unsafe_shutdowns": 12345}),
            json!({"percentage_used": 45, "available_spare": 15}),
            json!({"percentage_used": 75, "available_spare": 5}),
            json!({"percentage_used": 95}),
            json!({"percentage_used": 255}),
            json!({"percentage_used": 3, "media_errors": 1234567}),
            json!({"percentage_used": 3, "critical_warning": 4}),
            json!({"critical_warning": 0}),
        ] {
            all.push((sample(), vec![entry("2026-12-20", "smart", smart)]));
        }
        for tb in [99.0, 98.0, 60.0, 0.1, 99.999] {
            let old = json!({"percentage_used": 49, "tb_written": tb, "unsafe_shutdowns": 1});
            let new = json!({"percentage_used": 50, "tb_written": 100, "unsafe_shutdowns": 1234});
            all.push((sample(), vec![entry("2026-12-10", "smart", old), entry("2026-12-20", "smart", new)]));
        }
        let mut no_smartctl = sample();
        no_smartctl.disk.as_mut().unwrap().has_smartctl = false;
        all.push((no_smartctl, vec![entry("2026-12-20", "smart", json!({"percentage_used": 23}))]));
        let mut change = |edit: &dyn Fn(&mut Data)| {
            let mut data = sample();
            edit(&mut data);
            all.push((data, vec![]));
        };
        change(&|d| d.cpu = Some(Cpu { temp_idle_c: Some(71.0), temp_c: Some(104.0), ..Cpu::default() }));
        for health in [65.0, 85.0, 104.0] {
            change(&|d| {
                let battery = d.battery.as_mut().unwrap();
                (battery.health_pct, battery.cycles, battery.model) = (Some(health), Some(1234.0), None);
            });
        }
        for limit in [90.0, 100.0] {
            change(&|d| d.battery.as_mut().unwrap().charge_limit = Some(limit));
        }
        for (available, swap_free, psi) in [
            (999_000_000, 12_000_000_000, 0.0),
            (5_000_000_000, 12_000_000_000, 45.0),
            (5_000_000_000, 1_000_000_000, 0.0),
        ] {
            change(&|d| {
                let memory = d.memory.as_mut().unwrap();
                (memory.available, memory.swap_free) = (Some(available), Some(swap_free));
                memory.psi_mem_avg300 = Some(psi);
            });
        }
        for pct in [85.0, 95.0] {
            change(&|d| d.disk.as_mut().unwrap().root.as_mut().unwrap().pct = pct);
        }
        change(&|d| {
            let trim = Some(Trim { enabled: false, schedule: None });
            d.disk = Some(Disk { trim, rotational: Some(false), ..Disk::default() });
        });
        for install in [Some("sudo zypper install smartmontools"), None] {
            change(&|d| {
                let disk = d.disk.as_mut().unwrap();
                (disk.has_smartctl, disk.smartctl_install) = (false, install.map(String::from));
            });
        }
        change(&|d| {
            let smart = Smart { percentage_used: Some(25.0), ..Smart::default() };
            d.disk.as_mut().unwrap().smart = Some(smart);
        });
        for profile in ["power-saver", "Battery", "balanced", "SomethingVeryLong", ""] {
            change(&|d| {
                let power = d.power.as_mut().unwrap();
                power.profile = Some(profile.to_string());
                power.tool = Some(ProfileTool::Powerprofilesctl);
                power.graphics = Some("nvidia".into());
                power.asusd = Some(Asusd { on_ac: Some("Performance".into()), ..Asusd::default() });
            });
        }
        change(&|d| {
            let asusd = d.power.as_mut().unwrap().asusd.as_mut().unwrap();
            asusd.epp_balanced = Some("Performance".into());
        });
        for (crashes, since) in [
            (0, "2026-12-24 09:00:00"),
            (0, "2026-12-23 08:00:00"),
            (0, "2026-12-20 08:00:00"),
            (0, "garbage"),
            (1, "2026-12-01 08:00:00"),
            (9, "2026-12-01 08:00:00"),
            (123_456, "2026-12-01 08:00:00"),
        ] {
            change(&|d| {
                let logs = d.logs.as_mut().unwrap();
                logs.wifi_crashes = BTreeMap::from([("2026-12-24".to_string(), crashes)]);
                logs.journal_since = Some(since.to_string());
                logs.oom_kills = crashes;
                logs.segfault_by_proc = BTreeMap::from([("cc1plus".to_string(), crashes)]);
            });
        }
        for (errors, units, unclean) in
            [(1, 0, 0), (1_234_567, 0, 0), (0, 1, 0), (0, 1234, 0), (0, 0, 1), (0, 0, 9), (2, 2, 2)]
        {
            change(&|d| {
                let logs = d.logs.as_mut().unwrap();
                logs.fs_errors = errors;
                logs.failed_units =
                    (0..units).map(|i| format!("a-service-with-a-long-name-{i}.service")).collect();
                logs.unclean_shutdowns =
                    (0..unclean).map(|i| format!("2026-12-{} 01:02:03", 10 + i)).collect();
            });
        }
        for (system, user) in [(true, true), (true, false), (false, true)] {
            for failed in [vec![], vec!["x@1-2.service".to_string(), "x@3-4.service".to_string()]] {
                change(&|d| {
                    let logs = d.logs.as_mut().unwrap();
                    (logs.system_units_unread, logs.user_units_unread) = (system, user);
                    logs.failed_units = failed.clone();
                });
            }
        }
        change(&|d| d.logs = Some(Logs { has_wifi: true, ..Logs::default() }));
        for (packages, flatpak) in [
            (Some(0), Some(0)),
            (Some(0), None),
            (None, Some(0)),
            (Some(1), Some(0)),
            (Some(12_345), Some(3)),
            (None, Some(3)),
        ] {
            change(&|d| {
                let packages_command = Some("sudo apt upgrade".into());
                let has_flatpak = true;
                let held_back = Some(3);
                d.updates = Some(Updates { packages, packages_command, flatpak, has_flatpak, held_back });
            });
        }
        for (updates, version) in [
            (Updates { packages: Some(0), flatpak: Some(0), ..Updates::default() }, "999.999.999"),
            (Updates { packages: Some(0), flatpak: Some(0), ..Updates::default() }, "0.0.1"),
            (Updates::default(), "999.999.999"),
        ] {
            change(&|d| {
                let version = Version::parse(version).unwrap();
                d.updates = Some(updates.clone());
                d.release = Some(Release { version, file: "/usr/local/bin/sehatop".into() });
            });
        }
        // The day of the last security updates, and the one of the normal support.
        for (until, normal) in [
            ("2025-05-31", None),
            ("2026-07-09", None),
            ("2026-12-24", None),
            ("2026-12-25", None),
            ("2027-02-20", Some("2026-01-31")),
            ("2028-06-30", Some("2026-07-11")),
        ] {
            let tools = [None, Some(UpgradeTool::DoReleaseUpgrade), Some(UpgradeTool::DnfSystemUpgrade)];
            for (upgrade_tool, waiting) in tools.into_iter().zip([0, 0, 12]) {
                change(&|d| {
                    let (until, normal_until) = (until.to_string(), normal.map(str::to_string));
                    let system = d.system.as_mut().unwrap();
                    system.support = Some(Support { until, normal_until, upgrade_tool });
                    // The other one has the exclamation mark that no text of sehatop may have.
                    system.os = Some("Ubuntu 24.04 LTS".into());
                    d.updates.as_mut().unwrap().packages = Some(waiting);
                    d.updates.as_mut().unwrap().flatpak = None;
                });
            }
        }
        all
    }

    #[test]
    fn every_line_fits_its_columns_in_both_languages() {
        let width = |text: &str| text.chars().count();
        let mut seen = BTreeSet::new();
        for (data, history) in situations() {
            for lang in [En, Id] {
                let checks = evaluate_at(&data, &history, &Known::default(), lang, now());
                let put_aside = evaluate_at(&data, &history, &Known::of(&checks), lang, now());
                let open = |check: &Check| check.level <= Level::Suggestion;
                assert!(put_aside.iter().all(|check| check.urgent || !open(check)));
                let mut all: Vec<Check> = checks.iter().cloned().chain(put_aside).collect();
                for check in checks.into_iter().filter(|check| check.findings.len() > 1) {
                    all.extend(each_finding_alone(&check, &data, &history, lang));
                }
                for check in all {
                    seen.insert(check.id);
                    let is_finding = !matches!(check.level, Level::NotChecked | Level::Good);
                    assert_eq!(is_finding, !check.findings.is_empty(), "{check:?}");
                    // With the same reason one note would hide both.
                    let reasons: BTreeSet<_> = check.findings.iter().map(|f| f.reason.as_str()).collect();
                    assert!(!reasons.contains(""), "{check:?}");
                    let steps = check.findings.iter().flat_map(|f| &f.weight).map(|(_, step)| *step);
                    assert!(steps.into_iter().all(|step| step > 0.0), "step {check:?}");
                    assert!(width(&check.name) <= NAME_WIDTH, "name {:?}", check.name);
                    assert!(width(&check.sentence) <= SENTENCE_WIDTH, "sentence {:?}", check.sentence);
                    assert!(!check.sentence.ends_with('.'), "full stop {:?}", check.sentence);
                    assert!(width(&check.value) <= VALUE_WIDTH, "value {:?}", check.value);
                    assert!(check.meter.is_none_or(|m| (0.0..=1.0).contains(&m)), "meter {check:?}");
                    detail_fits(&check.detail);
                }
            }
        }
        assert_eq!(seen.len(), 15, "a rule without a situation: {seen:?}");
    }

    /// The line for a user who knows about everything in it but one, for each of them in turn.
    fn each_finding_alone(check: &Check, data: &Data, history: &[Entry], lang: Lang) -> Vec<Check> {
        let line = |open: usize| {
            let mut others = check.clone();
            let finding = others.findings.remove(open);
            let checks = evaluate_at(data, history, &Known::of(&[others]), lang, now());
            let shown = checks.into_iter().find(|c| c.id == check.id).unwrap();
            let expected = check.findings.iter().find(|f| f.urgent).unwrap_or(&finding);
            assert_eq!((shown.level, &shown.sentence), (expected.level, &expected.sentence));
            shown
        };
        // Of a thousand failed services some are enough.
        (0..check.findings.len().min(5)).map(line).collect()
    }

    /// The detail page in 80 columns: 26 for the name, 13 for the value and 31 for the note.
    /// A longer value is fine when nothing stands behind it.
    fn detail_fits(detail: &Detail) {
        let width = |text: &str| text.chars().count();
        assert!(width(&detail.title) <= 72, "title {:?}", detail.title);
        assert!(!detail.text.is_empty(), "no text for {:?}", detail.title);
        assert!(detail.text.ends_with('.'), "text {:?}", detail.text);
        for m in &detail.measurements {
            assert!(width(&m.name) <= 26, "measurement {m:?}");
            assert!(m.note.is_empty() || (width(&m.value) <= 13 && width(&m.note) <= 31), "note {m:?}");
        }
        let mut texts = vec![detail.text.as_str()];
        for action in &detail.actions {
            assert!(width(&action.label) + width(&action.hint) <= 68, "action {action:?}");
            match &action.kind {
                ActionKind::Terminal { note, .. } => texts.push(note),
                ActionKind::Guide { steps, .. } => {
                    assert!((5..=8).contains(&steps.len()), "steps {:?}", action.label);
                    texts.extend(steps.iter().map(String::as_str));
                }
                _ => {}
            }
        }
        for text in texts {
            // A forgotten space or a doubled one in a sentence that spans lines in the code.
            assert!(!text.contains("  ") && !text.contains('\n') && !text.contains('!'), "{text:?}");
        }
    }
}
