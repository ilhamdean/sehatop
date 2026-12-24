//! Turns readings into the lines of the Health page. Pure: everything comes in as arguments,
//! so every rule can be tested without hardware. No rule lives in the UI.

use chrono::{Local, NaiveDateTime};

use crate::history::Entry;
use crate::lang::Lang;
use crate::model::{Data, Release};

mod battery;
mod cooling;
mod disk;
mod guides;
mod logs;
mod memory;
mod power;
mod updates;

pub(crate) use cooling::{slow_test, too_slow};

/// Column widths of the Health page and the report, in characters.
pub(crate) const NAME_WIDTH: usize = 14;
pub(crate) const SENTENCE_WIDTH: usize = 30;
pub(crate) const VALUE_WIDTH: usize = 11;

/// The four groups of the Health page, in the order they are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    Attention,
    Suggestion,
    /// Needs something from the user first, such as a load test.
    NotChecked,
    Good,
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
    pub detail: Detail,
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
    /// Runs at once without root. Only for settings that the same key can put back.
    Apply(Vec<Vec<String>>),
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
}

/// Every line that applies to this laptop, sorted by level, urgent ones first. Lines whose
/// readings have not arrived yet are left out, and so is hardware that isn't there.
/// `history` is oldest first.
pub fn evaluate(data: &Data, history: &[Entry], lang: Lang) -> Vec<Check> {
    evaluate_at(data, history, lang, Local::now().naive_local())
}

/// What every rule gets to see.
struct Input<'a> {
    data: &'a Data,
    history: &'a [Entry],
    lang: Lang,
    /// Local time. Passed in, so rules about "the last 7 days" can be tested.
    now: NaiveDateTime,
}

fn evaluate_at(data: &Data, history: &[Entry], lang: Lang, now: NaiveDateTime) -> Vec<Check> {
    let input = Input { data, history, lang, now };
    // Also the order of the lines within a level.
    let rules: [fn(&Input) -> Option<Check>; 14] = [
        cooling::cooling,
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
    let mut checks: Vec<Check> = rules.iter().filter_map(|rule| rule(&input)).collect();
    checks.sort_by_key(|c| (c.level, !c.urgent));
    checks
}

/// "2 things need attention", or that nothing does.
pub fn headline(checks: &[Check], lang: Lang) -> String {
    let count = |level| checks.iter().filter(|c| c.level == level).count();
    match (count(Level::Attention), count(Level::Suggestion), count(Level::Good)) {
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
            detail: Detail { title, ..Detail::default() },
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

/// "5 updates", or just the number when the word would not fit its column.
fn counted(n: u32, word: &str, lang: Lang) -> String {
    let number = lang.num(f64::from(n), 0);
    let full = format!("{number} {word}");
    if full.chars().count() <= VALUE_WIDTH { full } else { number }
}

#[cfg(test)]
mod testing {
    use chrono::NaiveDate;
    use serde_json::Value;

    use super::*;

    pub(super) fn now() -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 12, 24).unwrap().and_hms_opt(10, 0, 0).unwrap()
    }

    pub(super) fn entry(day: &str, kind: &str, data: Value) -> Entry {
        Entry { ts: format!("{day}T09:30:00+08:00"), kind: kind.to_string(), data, source: None }
    }

    pub(super) fn find(data: &Data, history: &[Entry], lang: Lang, id: &str) -> Option<Check> {
        evaluate_at(data, history, lang, now()).into_iter().find(|c| c.id == id)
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
    use crate::model::{Asusd, Cpu, Disk, Logs, ProfileTool, Smart, Trim, Updates, sample};
    use crate::update::Version;

    type Situation = (Data, Vec<Entry>);

    fn old_stress() -> Entry {
        let data = json!({"max_temp_c": 95, "avg_w": 47.4, "avg_mhz_late": 3400, "throttle_events": 37283});
        entry("2026-12-09", "stress", data)
    }

    #[test]
    fn a_laptop_with_some_problems() {
        let checks = evaluate_at(&sample(), &[old_stress()], En, now());
        let lines: Vec<_> = checks.iter().map(|c| (c.level, c.id, c.sentence.as_str(), &*c.value)).collect();
        use Level::{Attention, Good, NotChecked, Suggestion};
        assert_eq!(
            lines,
            [
                (Attention, "cooling", "Gets hot under heavy work", "95°C"),
                (Attention, "battery", "Holds much less than when new", "56%"),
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
        let checks = evaluate_at(&data, &[old_stress()], En, now());
        let ids: Vec<_> = checks.iter().take(3).map(|c| c.id).collect();
        assert_eq!(ids, ["disk", "cooling", "battery"]);
    }

    #[test]
    fn nothing_is_said_about_what_was_not_read() {
        assert_eq!(evaluate_at(&Data::default(), &[old_stress()], En, now()), []);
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
        let ids: Vec<_> = evaluate_at(&empty, &[old_stress()], En, now()).iter().map(|c| c.id).collect();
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
                evaluate_at(data, &[], lang, now()).iter().map(|c| c.id).collect()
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
                logs.failed_units = vec!["a-service-with-a-long-name.service".into(); units];
                logs.unclean_shutdowns =
                    (0..unclean).map(|i| format!("2026-12-{} 01:02:03", 10 + i)).collect();
            });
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
                d.updates = Some(Updates { packages, packages_command, flatpak, held_back: Some(3) });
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
        all
    }

    #[test]
    fn every_line_fits_its_columns_in_both_languages() {
        let width = |text: &str| text.chars().count();
        let mut seen = BTreeSet::new();
        for (data, history) in situations() {
            for lang in [En, Id] {
                for check in evaluate_at(&data, &history, lang, now()) {
                    seen.insert(check.id);
                    assert!(width(&check.name) <= NAME_WIDTH, "name {:?}", check.name);
                    assert!(width(&check.sentence) <= SENTENCE_WIDTH, "sentence {:?}", check.sentence);
                    assert!(!check.sentence.ends_with('.'), "full stop {:?}", check.sentence);
                    assert!(width(&check.value) <= VALUE_WIDTH, "value {:?}", check.value);
                    assert!(check.meter.is_none_or(|m| (0.0..=1.0).contains(&m)), "meter {check:?}");
                    detail_fits(&check.detail);
                }
            }
        }
        assert_eq!(seen.len(), 14, "a rule without a situation: {seen:?}");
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
