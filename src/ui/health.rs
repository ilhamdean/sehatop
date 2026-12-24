//! The Health page: one line per check, in groups.

use ratatui::crossterm::event::KeyCode;
use ratatui::style::{Modifier, Style};

use super::app::App;
use super::canvas::{Canvas, Hint, LEFT, NAME, message_row};
use super::scroll::List;
use super::text::{fit, width};
use super::theme::Theme;
use crate::checks::{Check, Level};
use crate::lang::Lang;

/// The sentence starts here, two columns after the longest name.
const SENTENCE: u16 = 21;
/// Cells of the thin meter, and how far it starts before the right edge.
const METER: u16 = 10;
const METER_BACK: u16 = 24;
const TOP: u16 = 5;
/// The longest model name that still looks like a name and not like a part number.
const MODEL_WIDTH: usize = 24;

enum Row<'a> {
    Blank,
    Group(Level),
    Line(usize, &'a Check),
}

fn rows(checks: &[Check]) -> Vec<Row<'_>> {
    let mut rows = Vec::new();
    let mut group = None;
    for (i, check) in checks.iter().enumerate() {
        if group != Some(check.level) {
            if group.is_some() {
                rows.push(Row::Blank);
            }
            rows.push(Row::Group(check.level));
            group = Some(check.level);
        }
        rows.push(Row::Line(i, check));
    }
    rows
}

fn list(rows: &[Row], height: u16) -> List {
    let lines = rows.iter().enumerate().filter(|(_, row)| matches!(row, Row::Line(..)));
    List::new(rows.len(), space(height), lines.map(|(y, _)| y).collect())
}

/// Which check a key selects.
pub fn step(app: &App, code: KeyCode, selected: usize, height: u16) -> usize {
    list(&rows(&app.checks), height).step(code, (selected, 0)).0
}

fn space(height: u16) -> usize {
    message_row(height).saturating_sub(TOP).into()
}

fn group_name(level: Level, lang: Lang) -> &'static str {
    match level {
        Level::Attention => lang.t("Needs attention", "Perlu perhatian"),
        Level::Suggestion => lang.t("Suggestions", "Saran"),
        Level::NotChecked => lang.t("Not checked yet", "Belum diperiksa"),
        Level::Good => lang.t("Good", "Baik"),
        Level::Known => lang.t("Known", "Sudah tahu"),
    }
}

/// Draw the mark in front of a check. Returns its colour for the rest of the line.
pub fn draw_mark(c: &mut Canvas, y: u16, level: Level, urgent: bool) -> Style {
    let (mark, accent) = mark(level, urgent, c.theme);
    // An open question is not a finding, and what the user knows is no news, so these stay quiet.
    let quiet = matches!(level, Level::NotChecked | Level::Known);
    let weight = if quiet { Modifier::empty() } else { Modifier::BOLD };
    c.put(LEFT, y, mark, accent.add_modifier(weight));
    accent
}

fn mark(level: Level, urgent: bool, theme: Theme) -> (&'static str, Style) {
    let (mark, style) = match level {
        Level::Attention => ("▲", theme.yellow()),
        Level::Suggestion => ("●", theme.blue()),
        Level::NotChecked => ("○", theme.muted()),
        Level::Good => ("✓", theme.green()),
        Level::Known => ("–", theme.muted()),
    };
    (mark, if urgent { theme.red() } else { style })
}

pub fn draw(app: &App, c: &mut Canvas) {
    let nothing_to_do = !app.checking()
        && app.checks.iter().any(|check| check.level == Level::Good)
        && app.checks.iter().all(|check| matches!(check.level, Level::NotChecked | Level::Good));
    let style = if nothing_to_do { c.theme.green() } else { Style::new() };
    c.headline(3, app.headline(), "", style);

    let selected = app.selected.index(&app.check_ids());
    let rows = rows(&app.checks);
    let first = list(&rows, c.height()).first((selected, 0));
    for (y, row) in (TOP..).zip(rows.iter().skip(first).take(space(c.height()))) {
        match row {
            Row::Blank => {}
            Row::Group(level) => c.title(y, group_name(*level, c.lang)),
            Row::Line(i, check) => draw_line(c, y, check, *i == selected),
        }
    }
}

fn draw_line(c: &mut Canvas, y: u16, check: &Check, selected: bool) {
    let theme = c.theme;
    let right = c.right_edge();
    let accent = draw_mark(c, y, check.level, check.urgent);
    let loud = check.urgent || check.level == Level::Attention;
    let name = if selected { Style::new().add_modifier(Modifier::BOLD) } else { Style::new() };
    c.put_fit(NAME, y, &check.name, SENTENCE - 1, name);
    let value = match check.level {
        _ if loud => accent,
        Level::NotChecked => theme.blue(),
        _ => theme.muted(),
    };
    let mut end = c.put_right(right, y, &fit(&check.value, usize::from(right - SENTENCE) / 2), value) - 2;
    // The sentence matters more than the meter when there is no room for both.
    let meter = right.saturating_sub(METER_BACK);
    let sentence_end = usize::from(SENTENCE) + width(&check.sentence);
    if let Some(share) = check.meter
        && end >= meter + METER
        && sentence_end + 2 <= meter.into()
    {
        c.meter(meter, y, METER, share, accent);
        end = meter - 2;
    }
    c.put_fit(SENTENCE, y, &check.sentence, end, if loud { Style::new() } else { theme.muted() });
    if selected {
        c.select(y);
    }
}

pub fn hints(app: &App) -> Vec<Hint> {
    let lang = app.lang;
    let mut hints = Vec::new();
    if !app.checks.is_empty() {
        hints.push(("↑↓", lang.t("select", "pilih")));
        hints.push(("Enter", lang.t("open", "buka")));
    }
    hints.push(("Tab", lang.t("next page", "halaman lain")));
    hints.push(("q", lang.t("quit", "keluar")));
    hints
}

/// "ASUS TUF Gaming F15 FX506HC_FX506HC" is shown as "ASUS TUF Gaming F15".
pub fn short_model(model: &str) -> String {
    let model = model.split('_').next().unwrap_or_default();
    let mut words: Vec<&str> = Vec::new();
    for word in model.split_whitespace() {
        // Some makers put their name in front of a name that already has it.
        if words.first().is_some_and(|vendor| vendor.eq_ignore_ascii_case(word)) {
            continue;
        }
        let used: usize = words.iter().map(|w| width(w) + 1).sum();
        if !words.is_empty() && used + width(word) > MODEL_WIDTH {
            break;
        }
        words.push(word);
    }
    fit(&words.join(" "), MODEL_WIDTH)
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::{app, checks, key, keys, render, screen, with_checks};
    use super::*;
    use crate::lang::Lang::{En, Id};
    use ratatui::style::Color;

    #[test]
    fn health_looks_like_the_design() {
        let app = with_checks(app(En), checks());
        assert_eq!(
            screen(app, 100, 28),
            "
   Health    Clean up    History                                              ASUS TUF Gaming F15
   ──────

   2 things need attention

   Needs attention
   ▲ Cooling         Gets hot under heavy work                           ━━━━━━━━━╸          95°C
   ▲ Battery         Holds much less than when new                       ━━━━━╸━━━━           56%

   Suggestions
   ● Power profile   Makes the laptop hot and loud                                    Performance
   ● Boot partition  Needs a one-time repair                                            not clean
   ● Updates         Some apps can be updated                                           5 updates

   Good
   ✓ Memory          Enough room, 6.9 GB free                            ━━━━━╸━━━━           55%
   ✓ Disk            Enough room, 109 GB free                            ━━━━━━━╸━━           76%
   ✓ SSD             Wear is still low                                   ━━╸━━━━━━━           23%
   ✓ WiFi            Stable for the last 7 days                                         0 crashes
   ✓ System          All services are running                                            0 failed







   ↑↓ select    Enter open    Tab next page    q quit
"
        );
    }

    #[test]
    fn a_small_terminal_uses_the_same_columns() {
        let app = with_checks(app(En), checks());
        assert_eq!(
            screen(app, 80, 24),
            "
   Health    Clean up    History                          ASUS TUF Gaming F15
   ──────

   2 things need attention

   Needs attention
   ▲ Cooling         Gets hot under heavy work       ━━━━━━━━━╸          95°C
   ▲ Battery         Holds much less than when new   ━━━━━╸━━━━           56%

   Suggestions
   ● Power profile   Makes the laptop hot and loud                Performance
   ● Boot partition  Needs a one-time repair                        not clean
   ● Updates         Some apps can be updated                       5 updates

   Good
   ✓ Memory          Enough room, 6.9 GB free        ━━━━━╸━━━━           55%
   ✓ Disk            Enough room, 109 GB free        ━━━━━━━╸━━           76%
   ✓ SSD             Wear is still low               ━━╸━━━━━━━           23%
   ✓ WiFi            Stable for the last 7 days                     0 crashes
   ✓ System          All services are running                        0 failed



   ↑↓ select    Enter open    Tab next page    q quit
"
        );
    }

    #[test]
    fn urgent_checks_are_red_and_a_healthy_laptop_has_a_green_headline() {
        let mut list = checks();
        list[0].urgent = true;
        let mut a = with_checks(app(En), list);
        let buffer = render(&mut a, 100, 28);
        assert_eq!(buffer[(3, 6)].fg, Color::Red);
        assert_eq!(buffer[(94, 6)].fg, Color::Red);
        assert_eq!(buffer[(3, 7)].fg, Color::Yellow);
        assert_eq!(buffer[(3, 3)].fg, Color::Reset);

        let good: Vec<Check> = checks().into_iter().filter(|c| c.level == Level::Good).collect();
        let mut open: Check = good[0].clone();
        (open.id, open.level) = ("cooling", Level::NotChecked);
        let headline = |list| render(&mut with_checks(app(En), list), 100, 28)[(3, 3)].fg;
        assert_eq!(headline(good.clone()), Color::Green);
        assert_eq!(headline([vec![open.clone()], good].concat()), Color::Green);
        assert_eq!(headline(vec![open]), Color::Reset, "nothing has been checked yet");
    }

    #[test]
    fn what_the_user_knows_is_the_last_group_and_quiet() {
        let mut list: Vec<Check> = checks().into_iter().filter(|c| c.level == Level::Good).collect();
        let mut battery = checks().remove(1);
        battery.level = Level::Known;
        list.push(battery);
        let mut a = with_checks(app(En), list);
        let buffer = render(&mut a, 100, 28);
        let page = super::super::fixtures::lines(&buffer);
        let row = page.iter().position(|l| l.starts_with("   – Battery")).expect("a line with its mark");
        assert_eq!(page[row - 1], "   Known");
        assert!(page[row + 1..].iter().all(|l| !l.contains(" ✓ ")), "{page:#?}");
        assert_eq!(buffer[(3, row as u16)].style().add_modifier, Modifier::empty());
        assert_eq!(buffer[(3, 3)].fg, Color::Reset, "the laptop is not healthy only because it is known");
    }

    #[test]
    fn a_meter_can_be_read_without_colours() {
        for (theme, unselected) in [(Theme::COLOURLESS, "━━╸───────"), (Theme::PLAIN, "━━╸━━━━━━━")]
        {
            let mut a = with_checks(app(En), checks());
            a.theme = theme;
            let meter = |a: &mut App| {
                let page = screen_lines(a, 80, 24);
                let line = page.iter().find(|l| l.contains("✓ SSD")).cloned().unwrap_or_default();
                line.chars().skip(53).take(10).collect::<String>()
            };
            assert_eq!(meter(&mut a), unselected);
            keys(&mut a, KeyCode::Down, 7);
            assert_eq!(meter(&mut a), "━━╸───────", "the selected line never has colours here");
        }
    }

    #[test]
    fn the_selection_stays_on_its_line_when_lines_arrive_above() {
        let all = checks();
        let mut a = with_checks(app(En), all[5..7].to_vec());
        assert_eq!(a.selected.index(&a.check_ids()), 0);
        // Not moved yet, so the first line is selected, whichever that is.
        a.set_checks(all[4..7].to_vec(), String::new());
        assert_eq!(a.selected.index(&a.check_ids()), 0);

        key(&mut a, KeyCode::Down);
        assert_eq!(a.check_ids()[1], "memory");
        a.set_checks(all.clone(), String::new());
        let now = a.selected.index(&a.check_ids());
        assert_eq!(a.check_ids()[now], "memory");

        // Its line disappears: the line that took its place is selected.
        let without: Vec<Check> = all.into_iter().filter(|c| c.id != "memory").collect();
        a.set_checks(without, String::new());
        assert_eq!(a.selected.index(&a.check_ids()), now);
    }

    #[test]
    fn a_long_list_scrolls_with_the_selection_and_keeps_the_headline() {
        let mut a = with_checks(app(En), checks());
        let top = screen_lines(&mut a, 80, 16);
        assert_eq!(top[3], "   2 things need attention");
        assert_eq!(top[5], "   Needs attention");
        assert!(!top.iter().any(|l| l.contains("System")));

        key(&mut a, KeyCode::End);
        let bottom = screen_lines(&mut a, 80, 16);
        assert_eq!(bottom[3], "   2 things need attention");
        assert!(bottom[13].contains("✓ System"), "{bottom:#?}");
        assert_eq!(bottom[14], "");
        assert!(bottom[15].contains("q quit"));

        keys(&mut a, KeyCode::Up, 20);
        assert_eq!(screen_lines(&mut a, 80, 16), top);
    }

    fn screen_lines(a: &mut App, w: u16, h: u16) -> Vec<String> {
        super::super::fixtures::lines(&render(a, w, h))
    }

    #[test]
    fn columns_never_touch_in_either_language_or_size() {
        for lang in [En, Id] {
            let mut list = checks();
            list[0].name = "Pendingin lama".into();
            list[0].sentence = "x".repeat(30);
            list[1].value = "Performance".into();
            for (w, h) in [(60, 16), (72, 20), (80, 24), (100, 28), (180, 50)] {
                let mut a = with_checks(app(lang), list.clone());
                for line in screen_lines(&mut a, w, h).iter().filter(|l| l.contains('▲') || l.contains('✓'))
                {
                    let cells: Vec<char> = line.chars().collect();
                    assert_eq!(cells[usize::from(SENTENCE) - 1], ' ', "{line}");
                    assert!(cells.len() <= usize::from(w) - 3, "{line}");
                    // Between the name column and the value there is always a gap of two.
                    assert!(
                        line.trim_end().rsplit_once("  ").is_some_and(|(l, _)| l.chars().count() > 20),
                        "{line}"
                    );
                }
            }
        }
    }

    #[test]
    fn nothing_is_claimed_before_the_readings_are_in() {
        let mut a = app(En);
        a.data = crate::model::Data::default();
        let lines = screen_lines(&mut a, 80, 24);
        assert_eq!(lines[3], "   Checking…");
        assert_eq!(lines[23], "   Tab next page    q quit");
        // Lines appear as they arrive, the headline waits.
        a.set_checks(checks()[..1].to_vec(), "1 thing needs attention".into());
        let lines = screen_lines(&mut a, 80, 24);
        assert_eq!(lines[3], "   Checking…");
        assert!(lines[6].contains("Cooling"));
    }

    #[test]
    fn only_the_selected_line_has_a_background_and_no_color_means_none() {
        let mut a = with_checks(app(En), checks());
        let buffer = render(&mut a, 100, 28);
        for (i, cell) in buffer.content.iter().enumerate() {
            let (x, y) = (i % 100, i / 100);
            let selected = y == 6 && (2..=97).contains(&x);
            assert_eq!(cell.bg != Color::Reset, selected, "{x},{y}");
        }

        // Without mixed greys the line is one plain bar, whatever colours its texts have.
        for theme in [Theme::PLAIN, Theme::COLOURLESS] {
            a.theme = theme;
            let buffer = render(&mut a, 100, 28);
            for x in 2..=97 {
                let cell = &buffer[(x, 6)];
                assert_eq!((cell.fg, cell.bg), (Color::Reset, Color::Reset));
                assert!(cell.modifier.contains(Modifier::REVERSED) && !cell.modifier.contains(Modifier::DIM));
            }
            let coloured = buffer.content.iter().any(|c| c.fg != Color::Reset || c.bg != Color::Reset);
            assert_eq!(coloured, theme == Theme::PLAIN);
        }
    }

    #[test]
    fn model_names_are_shortened() {
        assert_eq!(short_model("ASUS TUF Gaming F15 FX506HC_FX506HC"), "ASUS TUF Gaming F15");
        assert_eq!(short_model("HP HP EliteBook 840 G8"), "HP EliteBook 840 G8");
        assert_eq!(short_model("ThinkPad X13"), "ThinkPad X13");
        assert_eq!(short_model("ABCDEFGHIJKLMNOPQRSTUVWXYZ"), "ABCDEFGHIJKLMNOPQRSTUVW…");
        assert_eq!(short_model("_"), "");
        assert_eq!(short_model(""), "");
    }
}
