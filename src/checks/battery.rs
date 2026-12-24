//! How much the battery still holds, and whether it is kept full all the time. The reading is
//! the more worn battery when a laptop has two, so the sentences never claim to cover both.

use super::{
    Action, Change, Check, Input, Level, Measurement, Setting, Step, applies_now, asks_password, filled,
    guides, percent,
};
use crate::history::Entry;
use crate::lang::Lang;
use crate::model::Battery;

/// Under this the time without a charger is close to half of what it was.
pub(crate) const WORN: f64 = 60.0;
/// Makers commonly promise 80% after a few hundred charges, so less than that is aging.
const LESS: f64 = 80.0;
/// The battery's own estimate wobbles by about a point, so only a larger drop is real.
const REAL_DROP: f64 = 2.0;
/// Lithium batteries age much faster when they are kept above this.
pub(super) const GENTLE_LIMIT: f64 = 80.0;
/// No limit at all.
pub(super) const FULL: f64 = 100.0;
/// Points of capacity that a user who knows about the battery would notice as well.
const NOTICEABLE: f64 = 5.0;

pub(super) fn battery(input: &Input) -> Option<Check> {
    let lang = input.lang;
    let battery = input.data.battery.as_ref().filter(|b| b.present)?;
    let health = battery.health_pct?;
    let (level, sentence) = if health < WORN {
        (Level::Attention, lang.t("Holds much less than when new", "Kapasitas sudah banyak turun"))
    } else if health < LESS {
        (Level::Good, lang.t("Holds less than when new", "Kapasitas sudah berkurang"))
    } else {
        (Level::Good, lang.t("Holds almost as much as new", "Kapasitas masih seperti baru"))
    };
    let name = lang.t("Battery", "Baterai");
    // A bare number would read like the charge.
    let now = percent(health, lang);
    let value = lang.t(format!("{now} of new"), format!("{now} dari baru"));
    let mut check = Check::new("battery", level, name, sentence, value);
    check.meter = filled(health);
    check.detail.text = text(health, input);
    if level == Level::Attention {
        check.only("worn", vec![(100.0 - health, NOTICEABLE)]);
        check.detail.actions.push(guides::replace_battery(battery.model.as_deref(), lang));
    }
    if let Some(power) = input.data.power.as_ref().filter(|_| battery.charge_limit.is_some_and(|l| l < FULL))
    {
        check.detail.actions.push(set_limit(FULL, power.has_asusctl, lang));
    }
    check.detail.measurements = measurements(battery, health, lang);
    Some(check)
}

fn text(health: f64, input: &Input) -> String {
    let lang = input.lang;
    let now = percent(health, lang);
    let mut text = lang.t(
        format!("This battery holds {now} of what it held when it was new."),
        format!("Kapasitas baterai ini sekarang {now} dari saat masih baru."),
    );
    if health < LESS {
        text += lang.t(
            " So the laptop runs shorter without the charger.",
            " Jadi laptop lebih cepat habis daya tanpa charger.",
        );
    }
    if let Some((day, old)) = first_reading(input.history).filter(|(_, old)| old - health >= REAL_DROP) {
        let (day, was, lost) = (input.day(day), lang.num(old, 1), lang.num(old - health, 1));
        text += &lang.t(
            format!(" On {day} it was {was}%, so it lost {lost} points since then."),
            format!(" Pada {day} masih {was}%, jadi sudah turun {lost} poin."),
        );
    }
    text
}

fn first_reading(history: &[Entry]) -> Option<(&str, f64)> {
    let mut snapshots = history.iter().filter(|e| e.kind == "snapshot");
    snapshots.find_map(|e| Some((e.ts.as_str(), e.num("battery_health_pct")?)))
}

fn measurements(battery: &Battery, health: f64, lang: Lang) -> Vec<Measurement> {
    let mut all = vec![
        Measurement::new(
            lang.t("Capacity", "Kapasitas"),
            format!("{}%", lang.num(health, 1)),
            lang.t("compared with new", "dibanding saat baru"),
        )
        .hot(health < WORN),
    ];
    if let Some(charge) = battery.capacity_pct {
        let name = lang.t("Charge now", "Isi sekarang");
        all.push(Measurement::new(name, percent(charge, lang), status(battery, lang)));
    }
    if let Some(limit) = battery.charge_limit {
        let note = if limit < FULL {
            lang.t("charging stops here", "pengisian berhenti di sini")
        } else {
            lang.t("charges until it is full", "diisi sampai penuh")
        };
        all.push(Measurement::new(lang.t("Charge limit", "Batas isi daya"), percent(limit, lang), note));
    }
    if let Some(cycles) = battery.cycles {
        let note = lang.t("full charges so far", "kali isi penuh sejauh ini");
        all.push(Measurement::new(lang.t("Charge cycles", "Siklus isi"), lang.num(cycles, 0), note));
    }
    if let Some(model) = &battery.model {
        all.push(Measurement::new(lang.t("Model", "Model"), model, ""));
    }
    all
}

fn status(battery: &Battery, lang: Lang) -> &'static str {
    match battery.status.as_deref() {
        Some("Charging") => lang.t("charging", "sedang diisi"),
        Some("Discharging") => lang.t("in use", "sedang dipakai"),
        Some("Not charging") => lang.t("not charging", "tidak sedang diisi"),
        Some("Full") => lang.t("full", "penuh"),
        _ => "",
    }
}

pub(super) fn charge_limit(input: &Input) -> Option<Check> {
    let lang = input.lang;
    let battery = input.data.battery.as_ref().filter(|b| b.present)?;
    let limit = battery.charge_limit?;
    if limit <= GENTLE_LIMIT {
        return Some(Check::fine("charge-limit"));
    }
    let power = input.data.power.as_ref()?;
    // On battery the charge goes down by itself, so the limit doesn't matter then.
    if power.on_ac != Some(true) {
        return None;
    }
    let sentence = if limit >= FULL {
        lang.t("Always full wears it out", "Selalu penuh bikin cepat aus")
    } else {
        // "Always full" would be wrong for a limit of 85 or 90%.
        lang.t("Above 80% wears it out faster", "Di atas 80% lebih cepat aus")
    };
    let name = lang.t("Charge limit", "Batas isi daya");
    let mut check = Check::new("charge-limit", Level::Suggestion, name, sentence, percent(limit, lang));
    check.only("high-limit", Vec::new());
    check.detail.text = lang
        .t(
            "The laptop is plugged in now. If it usually is, it keeps charging to the top, and a battery \
             that stays almost full ages faster. A limit of 80% prevents that. Set it back to 100% before \
             a long day without a charger.",
            "Laptop sedang dicolok. Kalau memang sering begitu, baterai terus diisi sampai hampir penuh \
             dan jadi lebih cepat aus. Batas 80% mencegahnya. Kembalikan ke 100% sebelum seharian tanpa \
             charger.",
        )
        .to_string();
    check.detail.actions.push(set_limit(GENTLE_LIMIT, power.has_asusctl, lang));
    check.detail.measurements = measurements_of_limit(battery, limit, lang);
    Some(check)
}

fn measurements_of_limit(battery: &Battery, limit: f64, lang: Lang) -> Vec<Measurement> {
    let note = lang.t("80% is easier on the battery", "80% lebih ringan untuk baterai");
    let name = lang.t("Charge limit", "Batas isi daya");
    let mut all = vec![Measurement::new(name, percent(limit, lang), note).hot(true)];
    if let Some(charge) = battery.capacity_pct {
        let name = lang.t("Charge now", "Isi sekarang");
        all.push(Measurement::new(name, percent(charge, lang), status(battery, lang)));
    }
    all
}

fn asus_limit(limit: f64) -> Vec<String> {
    ["asusctl", "battery", "limit", &format!("{limit:.0}")].map(str::to_string).to_vec()
}

/// To `GENTLE_LIMIT` or `FULL`.
pub(super) fn to_limit(battery: &Battery, limit: f64, lang: Lang) -> Option<Change> {
    let now = battery.charge_limit?;
    let (earlier, new) = (percent(now, lang), percent(limit, lang));
    // One that is lower than the gentle one is even gentler.
    let already = if limit < FULL { now <= limit } else { now >= limit };
    if already {
        return Some(Change::already(lang.t(
            format!("The charge limit is {earlier} now."),
            format!("Batas isi daya sekarang {earlier}."),
        )));
    }
    // asusctl takes nothing above 100.
    let back = (now <= FULL).then(|| vec![asus_limit(now)]);
    Some(Change {
        steps: vec![Step { command: asus_limit(limit), back }],
        done: lang.t(
            format!("The charge limit changed from {earlier} to {new}."),
            format!("Batas isi daya berubah dari {earlier} ke {new}."),
        ),
        undone: lang.t(
            format!("The charge limit is {earlier} again."),
            format!("Batas isi daya kembali ke {earlier}."),
        ),
    })
}

fn set_limit(limit: f64, has_asusctl: bool, lang: Lang) -> Action {
    let (label, setting, note) = if limit < FULL {
        (
            lang.t("Stop charging at 80%", "Berhenti mengisi di 80%"),
            Setting::ChargeLimit,
            lang.t(
                "Sets the limit to 80%. Most laptops forget it after a restart, then you have to do this \
                 again.",
                "Mengatur batasnya ke 80%. Di kebanyakan laptop ini hilang setelah restart, jadi perlu \
                 diulang lagi.",
            ),
        )
    } else {
        (
            lang.t("Charge to 100% again", "Isi sampai 100% lagi"),
            Setting::FullCharge,
            lang.t(
                "Sets the limit to 100%, so the battery is charged until it is full.",
                "Mengatur batasnya ke 100%, jadi baterai diisi sampai penuh.",
            ),
        )
    };
    if has_asusctl {
        return applies_now(label, setting, lang);
    }
    let command =
        format!("echo {limit:.0} | sudo tee /sys/class/power_supply/BAT*/charge_control_end_threshold");
    Action::terminal(label, asks_password(lang), command, note)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::ActionKind;
    use super::super::testing::{entry, find, line, measured, terminal};
    use super::*;
    use crate::lang::Lang::{En, Id};
    use crate::model::{Data, sample};

    fn with(edit: impl Fn(&mut Battery)) -> Data {
        let mut data = sample();
        edit(data.battery.as_mut().unwrap());
        data
    }

    #[test]
    fn health_levels() {
        let at = |health| {
            let check = line(&with(|b| b.health_pct = Some(health)), &[], "battery");
            (check.level, check.sentence)
        };
        assert_eq!(at(59.9), (Level::Attention, "Holds much less than when new".into()));
        assert_eq!(at(60.0), (Level::Good, "Holds less than when new".into()));
        assert_eq!(at(79.9), (Level::Good, "Holds less than when new".into()));
        assert_eq!(at(80.0), (Level::Good, "Holds almost as much as new".into()));
        let id = find(&sample(), &[], Id, "battery").unwrap();
        assert_eq!((id.name.as_str(), id.sentence.as_str()), ("Baterai", "Kapasitas sudah banyak turun"));
        assert_eq!(id.value, "56% dari baru");
    }

    #[test]
    fn a_new_battery_can_hold_more_than_promised() {
        let check = line(&with(|b| b.health_pct = Some(103.0)), &[], "battery");
        assert_eq!((check.value.as_str(), check.meter), ("103% of new", Some(1.0)));
    }

    #[test]
    fn desktops_and_silent_batteries_have_no_line() {
        for data in [with(|b| b.present = false), with(|b| b.health_pct = None)] {
            assert_eq!(find(&data, &[], En, "battery"), None);
        }
    }

    #[test]
    fn the_drop_is_told_from_two_points_on() {
        let text = |old: f64| {
            let history = [
                entry("2026-06-01", "snapshot", json!({"battery_health_pct": null})),
                entry("2026-06-02", "snapshot", json!({"battery_health_pct": old})),
                entry("2026-12-02", "snapshot", json!({"battery_health_pct": 56})),
            ];
            line(&sample(), &history, "battery").detail.text
        };
        assert!(text(62.0).contains("On 2 Jun it was 62.0%, so it lost 6.3 points"));
        assert!(!text(57.6).contains("2 Jun"));
        // A new battery was put in: the old one's number is lower.
        assert!(!text(40.0).contains("2 Jun"));
        let old = [entry("2025-06-02", "snapshot", json!({"battery_health_pct": 62}))];
        assert!(line(&sample(), &old, "battery").detail.text.contains("On 2 Jun 2025 it was 62.0%"));
    }

    #[test]
    fn the_guide_names_the_model_when_it_is_known() {
        let steps = |data: &Data| match &line(data, &[], "battery").detail.actions[0].kind {
            ActionKind::Guide { steps, .. } => steps.join(" "),
            other => panic!("not a guide: {other:?}"),
        };
        assert!(steps(&sample()).contains("A32-K55"));
        assert!(steps(&with(|b| b.model = None)).contains("on the label of the battery"));
        assert!(steps(&sample()).contains("stop using and charging"));
    }

    #[test]
    fn charge_limit_only_matters_above_80_and_on_the_charger() {
        let sentence = |limit, on_ac| {
            let mut data = with(|b| b.charge_limit = limit);
            data.power.as_mut().unwrap().on_ac = on_ac;
            find(&data, &[], En, "charge-limit").map(|c| c.sentence)
        };
        assert_eq!(sentence(Some(100.0), Some(true)).as_deref(), Some("Always full wears it out"));
        // "Always full" would not be true here.
        assert_eq!(sentence(Some(81.0), Some(true)).as_deref(), Some("Above 80% wears it out faster"));
        assert_eq!(sentence(Some(80.0), Some(true)), None);
        assert_eq!(sentence(Some(100.0), Some(false)), None);
        assert_eq!(sentence(Some(100.0), None), None);
        assert_eq!(sentence(None, Some(true)), None);
    }

    #[test]
    fn the_limit_is_set_with_the_tool_that_is_there() {
        let mut data = with(|b| b.charge_limit = Some(100.0));
        let check = line(&data, &[], "charge-limit");
        assert_eq!(check.detail.actions[0].kind, ActionKind::Apply(Setting::ChargeLimit));
        let change =
            |limit| to_limit(&Battery { charge_limit: limit, ..Battery::default() }, GENTLE_LIMIT, En);
        let command = |limit: &str| ["asusctl", "battery", "limit", limit].map(String::from).to_vec();
        let there = change(Some(100.0)).unwrap();
        assert_eq!((there.steps.len(), &there.steps[0].command), (1, &command("80")));
        assert_eq!(there.done, "The charge limit changed from 100% to 80%.");
        let back = there.take_back(1).unwrap();
        assert_eq!((back.commands, &*back.done), (vec![command("100")], "The charge limit is 100% again."));
        // asusctl refuses to go back to this one.
        assert_eq!(change(Some(255.0)).unwrap().take_back(1), None);
        // Somebody has changed it in the meantime.
        let already = change(Some(60.0)).unwrap();
        assert_eq!((already.steps, &*already.done), (vec![], "The charge limit is 60% now."));
        assert_eq!(change(None), None);
        assert_eq!(measured(&check, "Charge now").unwrap().note, "not charging");
        data.power.as_mut().unwrap().has_asusctl = false;
        let check = line(&data, &[], "charge-limit");
        let command = "echo 80 | sudo tee /sys/class/power_supply/BAT*/charge_control_end_threshold";
        assert_eq!(terminal(&check), Some(command));
    }

    #[test]
    fn a_limit_can_be_taken_away_again() {
        let mut data = with(|b| b.charge_limit = Some(80.0));
        let offered = |data: &Data| line(data, &[], "battery").detail.actions.last().unwrap().clone();
        let there = offered(&data);
        assert_eq!(there.label, "Charge to 100% again");
        assert_eq!(there.kind, ActionKind::Apply(Setting::FullCharge));
        let full =
            |limit| to_limit(&Battery { charge_limit: Some(limit), ..Battery::default() }, FULL, En).unwrap();
        let change = full(80.0);
        let command = |limit: &str| ["asusctl", "battery", "limit", limit].map(String::from).to_vec();
        assert_eq!((change.steps.len(), &change.steps[0].command), (1, &command("100")));
        assert_eq!(change.done, "The charge limit changed from 80% to 100%.");
        let back = change.take_back(1).unwrap();
        assert_eq!((back.commands, &*back.done), (vec![command("80")], "The charge limit is 80% again."));
        assert_eq!(full(100.0), Change::already("The charge limit is 100% now."));

        data.power.as_mut().unwrap().has_asusctl = false;
        let command = "echo 100 | sudo tee /sys/class/power_supply/BAT*/charge_control_end_threshold";
        assert_eq!(terminal(&line(&data, &[], "battery")), Some(command));
        // Nothing to take away.
        for limit in [Some(100.0), None] {
            data.battery.as_mut().unwrap().charge_limit = limit;
            assert!(offered(&data).label.starts_with("Replace"), "{limit:?}");
        }
    }
}
