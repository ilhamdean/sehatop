//! `sehatop report`: the Health page as plain text, for a terminal or a file.

use crate::checks::{self, Action, ActionKind, Check, Level, NAME_WIDTH, SENTENCE_WIDTH, VALUE_WIDTH};
use crate::lang::Lang;
use crate::model::{Data, System};

/// Fits a terminal of the usual size and most mail and issue forms.
const WIDTH: usize = 80;

const BOLD: &str = "1";
const DIM: &str = "2";
const RED: &str = "31";
const GREEN: &str = "32";
const YELLOW: &str = "33";
const BLUE: &str = "34";

/// `color` adds ANSI colours; leave it off when the output is not a terminal.
pub fn render(data: &Data, checks: &[Check], lang: Lang, color: bool) -> String {
    let mut lines: Vec<String> = data.system.iter().flat_map(|s| header(s, lang)).collect();
    if !lines.is_empty() {
        lines.push(String::new());
    }
    lines.push(paint(BOLD, &checks::headline(checks, lang), color));
    for (level, title) in [
        (Level::Attention, lang.t("Needs attention", "Perlu perhatian")),
        (Level::Suggestion, lang.t("Suggestions", "Saran")),
        (Level::NotChecked, lang.t("Not checked yet", "Belum diperiksa")),
        (Level::Good, lang.t("Good", "Baik")),
        (Level::Known, lang.t("You know about these", "Sudah kamu tahu")),
    ] {
        let group: Vec<&Check> = checks.iter().filter(|c| c.level == level).collect();
        if !group.is_empty() {
            lines.extend([String::new(), paint(DIM, title, color)]);
            lines.extend(group.iter().flat_map(|check| row(check, color)));
        }
    }
    lines.join("\n") + "\n"
}

fn paint(code: &str, text: &str, color: bool) -> String {
    if color { format!("\x1b[{code}m{text}\x1b[0m") } else { text.to_string() }
}

/// The line of a check, and under it the first thing to do about it.
fn row(check: &Check, color: bool) -> Vec<String> {
    let (mark, code) = match (check.level, check.urgent) {
        (Level::Attention, true) => ("▲", RED),
        (Level::Attention, false) => ("▲", YELLOW),
        (Level::Suggestion, _) => ("●", BLUE),
        (Level::NotChecked, _) => ("○", DIM),
        (Level::Good, _) => ("✓", GREEN),
        (Level::Known, _) => ("–", DIM),
    };
    // Padded before colouring: the colour codes would count as characters.
    let name = format!("{:<NAME_WIDTH$}", check.name);
    let sentence = format!("{:<SENTENCE_WIDTH$}", check.sentence);
    let value = format!("{:>VALUE_WIDTH$}", check.value);
    let value = if check.level == Level::Attention { paint(code, &value, color) } else { value };
    let mark = paint(code, mark, color);
    let mut lines = vec![format!("{mark} {name}  {sentence}  {value}").trim_end().to_string()];
    let wants_action = matches!(check.level, Level::Attention | Level::Suggestion);
    // Putting it aside does nothing about it, and only the app can do that.
    let is_step = |action: &&Action| !matches!(action.kind, ActionKind::PutAside(_));
    if let Some(action) = check.detail.actions.first().filter(is_step).filter(|_| wants_action) {
        // Under the sentence: after the mark, the name and the gaps between them.
        let indent = " ".repeat(NAME_WIDTH + 4);
        lines.push(indent + &paint(DIM, &first_step(action), color));
    }
    lines
}

/// A command stays on one line however long it is, so it can be copied.
fn first_step(action: &Action) -> String {
    match &action.kind {
        ActionKind::Terminal { command, .. } => format!("$ {command}"),
        _ => action.label.clone(),
    }
}

/// The laptop, then the system it runs.
fn header(system: &System, lang: Lang) -> Vec<String> {
    let uptime = system.uptime_s.map(|s| {
        let time = duration(s, lang);
        lang.t(format!("on for {time}"), format!("menyala {time}"))
    });
    let kernel = system.kernel.as_ref().map(|k| format!("kernel {k}"));
    let software: Vec<String> = [system.os.clone(), kernel, uptime].into_iter().flatten().collect();
    let lines = [laptop(system).unwrap_or_default(), software.join(", ")];
    lines.iter().filter(|line| !line.is_empty()).map(|line| checks::fit(line, WIDTH)).collect()
}

/// Some makers put only a part number in the model ("21CBCTO1WW"), so their name goes first.
fn laptop(system: &System) -> Option<String> {
    let model = system.model.as_deref()?;
    let maker = system.vendor.as_deref().and_then(|v| v.split_whitespace().next()).unwrap_or_default();
    let first = model.split_whitespace().next()?;
    // "ASUS TUF ..." by "ASUSTeK COMPUTER INC." already says it.
    let named = maker.is_empty() || maker.to_lowercase().starts_with(&first.to_lowercase());
    Some(if named { model.to_string() } else { format!("{maker} {model}") })
}

fn duration(seconds: f64, lang: Lang) -> String {
    let (minutes, hours, days) = (seconds / 60.0, seconds / 3600.0, seconds / 86_400.0);
    let (n, one, many, id) = if hours < 1.0 {
        (minutes, "minute", "minutes", "menit")
    } else if days < 2.0 {
        (hours, "hour", "hours", "jam")
    } else {
        (days, "day", "days", "hari")
    };
    let n = n.floor();
    format!("{} {}", lang.num(n, 0), lang.t(if n == 1.0 { one } else { many }, id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checks::evaluate;
    use crate::known::Known;
    use crate::lang::Lang::{En, Id};
    use crate::model::{Smart, sample};

    fn report(data: &Data, lang: Lang, color: bool) -> String {
        render(data, &evaluate(data, &[], &Known::default(), lang), lang, color)
    }

    #[test]
    fn plain_report() {
        let text = report(&sample(), En, false);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "ASUS TUF Gaming F15 FX506HC_FX506HC");
        assert_eq!(lines[1], "Pop!_OS 24.04 LTS, kernel 7.2.15-76070215-generic, on for 10 hours");
        assert_eq!(lines[3], "1 thing needs attention");
        assert_eq!(lines[5], "Needs attention");
        assert_eq!(lines[6], "▲ Battery         Holds much less than when new       56% of new");
        assert_eq!(lines[7], "                  Replace the battery");
        assert!(text.contains("\n                  $ flatpak update\n"));
        assert!(text.contains("○ Cooling         Needs a 30-second test              start test"));
        assert!(text.ends_with("0 failed\n"));
        assert!(!text.contains('\x1b'));
    }

    #[test]
    fn lines_fit_80_columns_and_values_line_up() {
        for lang in [En, Id] {
            let text = report(&sample(), lang, false);
            for line in text.lines().filter(|l| !l.trim_start().starts_with('$')) {
                assert!(line.chars().count() <= WIDTH, "{line:?}");
            }
            let marked = text.lines().filter(|l| l.starts_with(['▲', '●', '○', '✓']));
            let ends: Vec<usize> = marked.map(|l| l.chars().count()).collect();
            assert!(ends.len() > 5 && ends.iter().all(|end| *end == ends[0]), "{ends:?}");
        }
    }

    #[test]
    fn a_worn_ssd_is_not_told_to_test_its_speed() {
        let mut data = sample();
        let smart = Smart { percentage_used: Some(75.0), ..Smart::default() };
        data.disk.as_mut().unwrap().smart = Some(smart);
        let text = report(&data, En, false);
        assert!(text.contains("▲ SSD             Much of its life is used up           75% worn"), "{text}");
        assert!(!text.contains("Test the disk speed"), "{text}");
    }

    #[test]
    fn what_the_user_knows_comes_last_and_without_a_step() {
        let data = sample();
        let known = Known::of(&evaluate(&data, &[], &Known::default(), En));
        let text = |lang| render(&data, &evaluate(&data, &[], &known, lang), lang, false);
        let last = |text: String| text.split("\n\n").last().unwrap().to_string();
        let group = last(text(En));
        assert!(text(En).contains("\nNothing new, 4 things you know about\n"), "{}", text(En));
        let first =
            "You know about these\n– Battery         Holds much less than when new       56% of new\n";
        assert!(group.starts_with(first), "{group}");
        assert_eq!(group.lines().count(), 5, "a line for each and no steps: {group}");
        assert!(last(text(Id)).starts_with("Sudah kamu tahu\n– Baterai"));
        assert!(!text(En).contains("I know about this"));
    }

    #[test]
    fn i_know_about_this_is_no_step() {
        let mut check = crate::checks::testing::finding("x", Level::Attention, "x", None);
        let kind = ActionKind::PutAside("x");
        check.detail.actions = vec![Action { label: "I know about this".into(), hint: String::new(), kind }];
        assert!(!render(&Data::default(), &[check], En, false).contains("I know about this"));
    }

    #[test]
    fn colour_changes_nothing_but_the_codes() {
        let mut data = sample();
        data.disk.as_mut().unwrap().root.as_mut().unwrap().pct = 95.0;
        let coloured = report(&data, En, true);
        assert!(coloured.contains("\x1b[31m▲\x1b[0m Disk"));
        assert!(coloured.contains("\x1b[33m▲\x1b[0m Battery"));
        let codes = regex_lite::Regex::new("\x1b\\[[0-9]+m").unwrap();
        assert_eq!(codes.replace_all(&coloured, ""), report(&data, En, false));
    }

    #[test]
    fn a_machine_that_tells_nothing_still_gets_a_report() {
        assert_eq!(render(&Data::default(), &[], En, false), "Nothing has been checked yet\n");
    }

    #[test]
    fn the_maker_is_named_when_the_model_does_not() {
        let name = |vendor: Option<&str>, model: &str| {
            laptop(&System { vendor: vendor.map(Into::into), model: Some(model.into()), ..System::default() })
        };
        assert_eq!(name(Some("LENOVO"), "21CBCTO1WW").as_deref(), Some("LENOVO 21CBCTO1WW"));
        assert_eq!(name(Some("Dell Inc."), "XPS 13 9310").as_deref(), Some("Dell XPS 13 9310"));
        assert_eq!(name(Some("HP"), "HP EliteBook 840").as_deref(), Some("HP EliteBook 840"));
        assert_eq!(name(None, "Laptop 13").as_deref(), Some("Laptop 13"));
        assert_eq!(name(Some("LENOVO"), " "), None);
    }

    #[test]
    fn uptime_in_the_largest_fitting_unit() {
        assert_eq!(duration(59.0, En), "0 minutes");
        assert_eq!(duration(3600.0, En), "1 hour");
        assert_eq!(duration(47.0 * 3600.0, En), "47 hours");
        assert_eq!(duration(48.0 * 3600.0, Id), "2 hari");
    }
}
