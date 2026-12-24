//! Everything about one check: what it means, what the user can do, the numbers. In a wide window
//! it stands beside the list, in a narrow one it is a page of its own.

use ratatui::crossterm::event::KeyCode;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};

use super::app::App;
use super::canvas::{Canvas, TEXT_WIDTH};
use super::chart;
use super::drawn::{Click, View};
use super::health::mark;
use super::hint::Hint;
use super::layout::Focus;
use super::scroll::{At, List};
use super::sheet::Sheet;
use super::table::{self, Columns};
use super::text::{width, wrap};
use crate::checks::{ActionKind, Check, Measurement};
use crate::lang::Lang;

/// First row under the title.
const TOP: u16 = 1;
/// The text of an action, after its number.
const LABEL: u16 = 2;
/// A label takes a second row before it gets less than this.
const LEAST_LABEL: usize = 16;
/// Rows of the temperature chart below its title where the user has to scroll to it.
const CHART: u16 = 4;

/// Where the user is in the details of the selected check.
#[derive(Debug, Clone, PartialEq)]
pub struct Pane {
    /// The selected action, and how far the text is scrolled.
    pub at: At,
    /// The user has been here, so the place is worth showing from the other side too.
    pub entered: bool,
    /// Nobody has chosen this action: the line or the action that the user was on is gone, or there
    /// is nothing but "I know about this". The next key only shows it, so the same key pressed again
    /// never does something else.
    pub moved: bool,
    pub guide: Option<Sheet>,
}

impl Default for Pane {
    fn default() -> Pane {
        Pane { at: At::top(), entered: false, moved: false, guide: None }
    }
}

enum Row<'a> {
    Blank,
    Title(&'static str),
    Text(String),
    /// An action and one line of its label. Only the first line has the number and the hint.
    Action {
        index: usize,
        first: bool,
        label: String,
    },
    Measurement(&'a Measurement, table::Row),
    /// The live temperature. The blank rows after this one belong to it.
    Chart(f64),
}

/// The rows below the title, and the columns of the measurements.
fn rows(check: &Check, lang: Lang, room: u16) -> (Vec<Row<'_>>, Columns) {
    let detail = &check.detail;
    let mut rows = Vec::new();
    if !detail.text.is_empty() {
        rows.extend(wrap(&detail.text, room.min(TEXT_WIDTH).into()).into_iter().map(Row::Text));
    }
    if !detail.actions.is_empty() {
        rows.push(Row::Blank);
        rows.push(Row::Title(lang.t("What you can do", "Yang bisa dilakukan")));
        for (index, action) in detail.actions.iter().enumerate() {
            let taken = usize::from(LABEL) + 2 + width(&action.hint);
            let label = wrap(&action.label, usize::from(room).saturating_sub(taken).max(LEAST_LABEL));
            let label = label.into_iter().enumerate();
            rows.extend(label.map(|(i, label)| Row::Action { index, first: i == 0, label }));
        }
    }
    let lines: Vec<table::Line> = detail
        .measurements
        .iter()
        .map(|m| table::Line { name: &m.name, value: &m.value, note: &m.note })
        .collect();
    let columns = Columns::new(&lines, room);
    if !lines.is_empty() {
        rows.push(Row::Blank);
        rows.push(Row::Title(lang.t("Measurements", "Hasil pengukuran")));
        for (m, line) in detail.measurements.iter().zip(&lines) {
            rows.extend(columns.rows(line).into_iter().map(|row| Row::Measurement(m, row)));
        }
    }
    if let Some(limit) = detail.temperature_limit {
        rows.extend([Row::Blank, Row::Chart(limit)]);
        rows.extend((0..CHART).map(|_| Row::Blank));
    }
    (rows, columns)
}

fn space(height: u16) -> usize {
    height.saturating_sub(TOP).into()
}

fn list_of(rows: &[Row], height: u16) -> List {
    let mut actions: Vec<std::ops::Range<usize>> = Vec::new();
    for (y, row) in rows.iter().enumerate() {
        match (row, actions.last_mut()) {
            (Row::Action { first: true, .. }, _) => actions.push(y..y + 1),
            (Row::Action { .. }, Some(action)) => action.end = y + 1,
            _ => {}
        }
    }
    List::within(space(height), rows.len(), actions)
}

/// The rows of a check in this part of the window, for moving through them.
pub fn list(check: &Check, lang: Lang, area: Rect) -> List {
    list_of(&rows(check, lang, area.width).0, area.height)
}

/// What stands in the pane, or on the page: a test, a guide, or the selected check.
pub fn draw(app: &App, c: &mut Canvas) {
    c.wheel(View::Pane);
    if let Some(test) = &app.test {
        test.draw(c, &app.temperatures);
    } else if let Some(guide) = &app.pane.guide {
        guide.draw(c);
    } else if let Some(check) = app.selected_check() {
        draw_check(app, check, c);
    }
}

fn draw_check(app: &App, check: &Check, c: &mut Canvas) {
    title(c, check, app.wide());
    let (rows, columns) = rows(check, c.lang, c.width());
    let list = list_of(&rows, c.height());
    let (edge, mut below) = (TOP + list.height() as u16, list.below(app.pane.at));
    let selected = app.focus == Focus::Pane || app.pane.entered;
    for (y, row) in (TOP..).zip(rows.iter().skip(list.first(app.pane.at)).take(list.height())) {
        match row {
            Row::Blank => {}
            Row::Title(text) => c.title(y, text),
            Row::Text(text) => drop(c.put(0, y, text, c.theme.muted())),
            Row::Action { index, first, label } => {
                let selected = selected && *index == app.pane.at.line;
                let hint = if *first { &check.detail.actions[*index].hint } else { "" };
                let kind = &check.detail.actions[*index].kind;
                let quiet = matches!(kind, ActionKind::PutAside(_) | ActionKind::BringBack(_));
                // "I know about this" is never where the selection ends up by itself.
                let selected = selected && !(quiet && app.pane.moved);
                action(c, y, (*index, *first), label, hint, (selected, quiet));
                if selected {
                    c.select(y, 1, app.focus == Focus::Pane && !app.pane.moved);
                }
            }
            Row::Measurement(m, row) => {
                let hot = if check.urgent { c.theme.red() } else { c.theme.yellow() };
                columns.draw(c, y, row, if m.hot { hot } else { Style::new() });
            }
            // Its title alone would stand there like a mistake.
            Row::Chart(_) if y + 1 == edge => below += 1,
            Row::Chart(limit) => {
                // It takes all the space that is left. With none it goes on below the edge.
                let end = if list.scrolls() { y + 1 + CHART } else { c.height() };
                chart::temperature(c, y, end, &app.temperatures, *limit);
            }
        }
    }
    if below > 0 {
        // A chart reaches further than it can be seen.
        c.clear(0, edge, c.width(), 1);
    }
    c.more(0, edge, below);
}

/// Beside the list the sentence is enough; a page of its own also says what it is about.
fn title(c: &mut Canvas, check: &Check, beside_the_list: bool) {
    let (sign, accent) = mark(check.level, check.urgent, c.theme);
    let strong = accent.add_modifier(Modifier::BOLD);
    if beside_the_list {
        return c.headline(&check.sentence, Style::new(), &check.value, strong);
    }
    c.headline(&format!("{sign} {}", check.detail.title), Style::new(), &check.value, strong);
    c.put(0, 0, sign, strong);
}

/// `quiet` is for what only sorts the list. It solves nothing, so it steps back behind the others.
fn action(
    c: &mut Canvas,
    y: u16,
    (index, first): (usize, bool),
    label: &str,
    hint: &str,
    (selected, quiet): (bool, bool),
) {
    // The number is the key that runs it, so there is none after 9.
    if first && index < 9 {
        let weight = if quiet && !selected { Modifier::empty() } else { Modifier::BOLD };
        c.put(0, y, &(index + 1).to_string(), c.theme.blue().add_modifier(weight));
    }
    let end = c.put_right(c.width(), y, hint, c.theme.muted());
    let style = match (selected, quiet) {
        (true, _) => Style::new().add_modifier(Modifier::BOLD),
        (false, true) => c.theme.muted(),
        (false, false) => Style::new(),
    };
    c.put_fit(LABEL, y, label, end, style);
    c.click_lines(y, 1, Click::Action(index));
}

/// The keys while the pane, or the page, has them.
pub fn hints(app: &App, area: Rect) -> Vec<Hint> {
    let lang = app.lang;
    if let Some(test) = &app.test {
        return test.hints(lang);
    }
    if let Some(guide) = &app.pane.guide {
        return guide.hints(lang, area);
    }
    let mut hints = Vec::new();
    if let Some(check) = app.selected_check() {
        let (actions, list) = (check.detail.actions.len(), list(check, lang, area));
        if actions > 1 {
            hints.push(Hint::arrows(lang.t("select", "pilih")));
        } else if list.scrolls() {
            hints.push(Hint::arrows(lang.t("scroll", "gulir")));
        }
        // Out of view, or when nobody has chosen it, Enter only shows it.
        if actions > 0 && !app.pane.moved && list.shows(app.pane.at, app.pane.at.line) {
            hints.push(Hint::new("Enter", KeyCode::Enter, lang.t("do it", "jalankan")));
        }
    }
    hints.extend([Hint::back(lang), Hint::next_page(lang)]);
    hints
}

#[cfg(test)]
mod tests {
    use super::super::app::{Effect, Event};
    use super::super::fixtures::{
        app, checks, footer, item, key, keys, lines, more, open, page, pane, render, screen, with_checks,
    };
    use super::super::theme::Theme;
    use super::*;
    use crate::checks::{Action, Setting};
    use crate::clean::ScanEvent;
    use crate::history::Entry;
    use crate::known::Known;
    use crate::lang::Lang::{En, Id};
    use crate::model;

    fn opened(lang: Lang) -> App {
        let mut a = with_checks(app(lang), checks());
        key(&mut a, KeyCode::Enter);
        a
    }

    #[test]
    fn the_wide_window_looks_like_the_design() {
        let mut a = with_checks(app(En), checks());
        a.temperatures = std::iter::repeat_n(Some(63.0), 120).collect();
        assert_eq!(
            screen(a, 113, 33),
            "

    Health     Clean up     History                                                        ASUS TUF Gaming F15


    2 things need attention                        Gets hot under heavy work                            95°C
                                                   The CPU reaches 95°C, then slows itself down so it won't
  ▌ ▲ Cooling         ━━━━━━━━━╸        95°C       get hotter. Heavy work such as builds takes longer.
    ▲ Battery         ━━━━━╸━━━━  56% of new
                                                   What you can do
    Suggestions                                    1 Use the Balanced power profile       applies right away
    ● Power profile              Performance       2 Clean the dust from the fans                 open guide
    ● Boot partition               not clean       3 Replace the thermal paste                    open guide
    ● Updates                      5 updates       4 Test again                                   30 seconds

    Good                                           Measurements
    ✓ Memory          ━━━━━╸━━━━         55%       Temperature under load  95°C       should stay below 90°C
    ✓ Disk            ━━━━━━━╸━━         76%       CPU speed under load    3,400 MHz  should reach 4,100 MHz
    ✓ SSD             ━━╸━━━━━━━    23% worn       Temperature now         63°C       normal
    ✓ WiFi                         0 crashes       Last tested             9 Dec
    ✓ System                        0 failed
                                                   Temperature, last 2 minutes                    limit 90°C

                                                   ╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌


                                                   ▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁
                                                   █████████████████████████████████████████████████████████
                                                   █████████████████████████████████████████████████████████
                                                   █████████████████████████████████████████████████████████


    ↑↓ select    1-4 do it    → details    Tab next page    ? all keys    q quit

"
        );
    }

    #[test]
    fn a_narrow_window_shows_the_same_as_a_page() {
        assert_eq!(
            screen(opened(En), 80, 24),
            "

    Health     Clean up     History                       ASUS TUF Gaming F15

    ▲ Cooling: gets hot under heavy work                                 95°C
    The CPU reaches 95°C, then slows itself down so it won't get hotter.
    Heavy work such as builds takes longer.

    What you can do
  ▌ 1 Use the Balanced power profile                       applies right away
    2 Clean the dust from the fans                                 open guide
    3 Replace the thermal paste                                    open guide
    4 Test again                                                   30 seconds

    Measurements
    Temperature under load  95°C       should stay below 90°C
    CPU speed under load    3,400 MHz  should reach 4,100 MHz
    Temperature now         63°C       normal
    Last tested             9 Dec


    ↓ 5 more lines

    ↑↓ select   Enter do it   Esc back   Tab next page   ? all keys   q quit

"
        );
    }

    /// The rows of the chart that are in view. The title is one of them.
    fn chart_rows(shown: &[String]) -> usize {
        let title = |l: &String| l.contains("last 2 minutes") || l.contains("2 menit terakhir");
        let end = shown.iter().position(|l| l.starts_with("↓ ")).unwrap_or(shown.len());
        shown.iter().position(title).map_or(0, |y| end - y)
    }

    #[test]
    fn the_chart_is_never_lost() {
        for lang in [En, Id] {
            for (w, h) in [(60, 16), (80, 24), (99, 30), (100, 24), (100, 28), (113, 33), (200, 50)] {
                let mut a = with_checks(app(lang), checks());
                a.temperatures = std::iter::repeat_n(Some(95.0), 120).collect();
                key(&mut a, KeyCode::Right);
                // Either all of it is there, or something says that there is more.
                let shown = pane(&mut a, w, h);
                assert_eq!(chart_rows(&shown) > 4, more(&shown).is_none(), "{shown:#?}");
                key(&mut a, KeyCode::End);
                let shown = pane(&mut a, w, h);
                assert_eq!(more(&shown), None);
                assert!(chart_rows(&shown) > 4 && shown.concat().contains("██"), "{shown:#?}");
                // Its title stays readable, and the numbers before it come back with one key.
                keys(&mut a, KeyCode::PageUp, 9);
                assert!(pane(&mut a, w, h)[1].contains("CPU"));
            }
        }
    }

    /// With the real texts, for a laptop that is hot in the test and in everyday use. There is no row
    /// to spare, so a longer sentence or one more number moves the chart out of view.
    #[test]
    fn a_hot_laptop_fits_with_its_chart() {
        let mut data = model::sample();
        let cpu = data.cpu.as_mut().unwrap();
        (cpu.pkg_throttle_ms, cpu.awake_s) = (Some(13_000_000.0), Some(126_000.0));
        let test = serde_json::json!({"max_temp_c": 95, "start_mhz": 4100, "avg_mhz_late": 3133,
            "avg_w": 39.6, "throttle_events": 4453, "throttle_ms": 29000});
        let history = [Entry { ts: "2026-12-24".into(), kind: "stress".into(), data: test, source: None }];
        for lang in [En, Id] {
            let list = crate::checks::evaluate(&data, &history, &Known::default(), lang);
            let mut a = with_checks(app(lang), list);
            open(&mut a, "cooling");
            let shown = pane(&mut a, 113, 33);
            assert_eq!(chart_rows(&shown), 5, "{shown:#?}");
            let has = |text: &str| shown.iter().any(|line| line.contains(text));
            assert!(has(lang.t("5 I know about this", "5 Aku sudah tahu")), "{shown:#?}");
            assert!(has(lang.t("3.6 hours", "3,6 jam")), "{shown:#?}");
        }
    }

    #[test]
    fn a_small_window_scrolls_after_the_last_action() {
        let mut a = opened(En);
        assert!(chart_rows(&pane(&mut a, 60, 16)) == 0);
        assert!(footer(&mut a, 60, 16).starts_with("↑↓ select  Enter do it  Esc back"));
        keys(&mut a, KeyCode::Down, 30);
        // Enter does nothing while its action is out of view, so nobody offers it.
        assert!(footer(&mut a, 60, 16).starts_with("↑↓ select    Esc back"));
        let end = pane(&mut a, 60, 16);
        // The last row stays free where it said how much was below.
        assert_eq!((chart_rows(&end), end[11].as_str()), (6, ""), "{end:#?}");
        assert!(end[0].starts_with("▲ Cooling: gets hot under heavy work"));
        assert_eq!(a.pane.at.line, 3);
        // One press up moves the view again at once.
        key(&mut a, KeyCode::Up);
        assert_eq!(chart_rows(&pane(&mut a, 60, 16)), 4);
    }

    /// The cooling page with this many sentences, in the smallest window.
    fn with_sentences(count: usize) -> App {
        let mut list = checks();
        list[0].detail.text =
            (1..=count).map(|i| format!("Sentence {i} is short.")).collect::<Vec<_>>().join("\n");
        let mut a = with_checks(app(En), list);
        a.resize(60, 16);
        key(&mut a, KeyCode::Enter);
        a
    }

    #[test]
    fn a_small_window_shows_the_start_of_the_text_first() {
        for back in [KeyCode::Up, KeyCode::Home, KeyCode::PageUp] {
            let mut a = with_sentences(12);
            assert_eq!(pane(&mut a, 60, 16)[1], "Sentence 1 is short.");
            keys(&mut a, KeyCode::Down, 30);
            assert!(!pane(&mut a, 60, 16).join("").contains("Sentence 1 "));
            keys(&mut a, back, 40);
            assert_eq!(pane(&mut a, 60, 16)[1], "Sentence 1 is short.");
        }
    }

    #[test]
    fn nothing_runs_before_it_is_in_view() {
        for code in [KeyCode::Enter, KeyCode::Char('1')] {
            let mut a = with_sentences(12);
            assert!(!pane(&mut a, 60, 16).join("").contains("Balanced"));
            assert!(key(&mut a, code).is_empty(), "the first press only shows it");
            let shown = pane(&mut a, 60, 16);
            assert!(shown.iter().any(|l| l.contains("1 Use the Balanced power profile")), "{shown:#?}");
            assert!(matches!(key(&mut a, code)[..], [Effect::Apply(_)]));
        }
        // The same beside the list, where the number works without going there first.
        let mut list = checks();
        list[0].detail.text = "A short sentence. ".repeat(40);
        let mut a = with_checks(app(En), list);
        a.resize(100, 24);
        assert!(key(&mut a, KeyCode::Char('4')).is_empty() && a.dialog.is_none());
        assert!(pane(&mut a, 100, 24).iter().any(|l| l.contains("4 Test again")));
        key(&mut a, KeyCode::Char('4'));
        assert!(a.dialog.is_some());
    }

    #[test]
    fn number_keys_run_an_action_directly() {
        for (w, h) in [(80, 24), (113, 33)] {
            let mut a = with_checks(app(En), checks());
            a.resize(w, h);
            if !a.wide() {
                key(&mut a, KeyCode::Right);
            }
            assert_eq!(key(&mut a, KeyCode::Char('1')), [Effect::Apply(Setting::BalancedProfile)]);
            assert_eq!(a.message().map(|m| m.text), Some("Working…".into()));
            // Not twice at the same time, and there is no ninth action.
            assert!(key(&mut a, KeyCode::Char('1')).is_empty());
            assert!(key(&mut a, KeyCode::Char('9')).is_empty());
            assert!(a.dialog.is_none());
        }
    }

    #[test]
    fn guides_are_numbered_wrapped_and_closed_with_escape() {
        for back in [KeyCode::Esc, KeyCode::Left] {
            let mut a = opened(En);
            a.resize(60, 16);
            key(&mut a, KeyCode::Char('2'));
            let shown = pane(&mut a, 60, 16);
            assert_eq!(shown[0], "Clean the dust from the fans");
            assert_eq!(shown[2], "1 Shut the laptop down and unplug the charger.");
            // Its numbers don't look like keys.
            let (at, muted) = (a.layout().pane(), a.theme.muted().fg);
            let buffer = render(&mut a, 60, 16);
            assert_eq!(Some(buffer[(at.x, at.y + 2)].fg), muted);
            assert_ne!(Some(buffer[(at.x + 2, at.y + 2)].fg), muted);
            assert!(shown[3].starts_with("2 Hold the fan still"));
            assert!(shown[4].starts_with("  "), "the rest of a step stays in its column: {shown:#?}");
            assert_eq!(footer(&mut a, 60, 16), "Esc back    Tab next page    ? all keys    q quit");
            key(&mut a, back);
            assert!(pane(&mut a, 60, 16)[0].contains("Cooling"));
            key(&mut a, back);
            assert!(!a.in_pane());
        }
    }

    #[test]
    fn a_guide_opened_from_the_list_goes_back_to_the_list() {
        let mut a = with_checks(app(En), checks());
        a.resize(113, 33);
        let before = lines(&render(&mut a, 113, 33));
        key(&mut a, KeyCode::Char('2'));
        assert_eq!(pane(&mut a, 113, 33)[0], "Clean the dust from the fans");
        assert_eq!(page(&mut a, 113, 33)[0], "2 things need attention", "the list stays");
        key(&mut a, KeyCode::Esc);
        assert_eq!(lines(&render(&mut a, 113, 33)), before);
        // The keys go to the list again, and another line closes the old guide for good.
        key(&mut a, KeyCode::Char('2'));
        key(&mut a, KeyCode::Esc);
        key(&mut a, KeyCode::Down);
        assert!(pane(&mut a, 113, 33)[0].starts_with("Holds much less than when new"));
    }

    #[test]
    fn long_texts_never_touch_the_next_column() {
        for lang in [En, Id] {
            for (w, h) in [(60, 16), (80, 24), (99, 30), (100, 24), (113, 33), (200, 50)] {
                let mut list = checks();
                let detail = &mut list[0].detail;
                detail.actions[0].label = "a".repeat(120);
                detail.actions[0].hint = "asks for your password".into();
                detail.measurements[0].name = "b".repeat(60);
                detail.measurements[0].value = "INTEL SSDPEKNU512GZ".into();
                detail.measurements[0].note = "c".repeat(90);
                let mut a = with_checks(app(lang), list);
                key(&mut a, KeyCode::Enter);
                let shown = pane(&mut a, w, h);
                let action = shown.iter().find(|l| l.contains("aaa")).unwrap();
                assert!(action.contains("  asks for your password"), "{action}");
                if let Some(numbers) = shown.iter().find(|l| l.contains("SSDPEK")) {
                    assert!(numbers.contains("  INTEL SSDPEKNU512GZ"), "{numbers}");
                }
            }
        }
    }

    #[test]
    fn a_check_without_actions_only_offers_to_go_back() {
        let mut list = checks();
        list[0].detail.actions.clear();
        let mut a = with_checks(app(En), list);
        key(&mut a, KeyCode::Enter);
        assert!(key(&mut a, KeyCode::Enter).is_empty());
        assert_eq!(footer(&mut a, 113, 33), "Esc back    Tab next page    ? all keys    q quit");
        assert!(!pane(&mut a, 113, 33).iter().any(|l| l.contains("What you can do")));
        // Too long for the window: now there is something to scroll.
        assert!(footer(&mut a, 60, 16).starts_with("↑↓ scroll    Esc back"));
        let mut list = checks();
        list[0].detail.actions.clear();
        list[0].detail.text = "A short sentence. ".repeat(40);
        a.set_checks(list, String::new());
        assert!(footer(&mut a, 113, 33).starts_with("↑↓ scroll    Esc back"));
        let top = pane(&mut a, 113, 33);
        key(&mut a, KeyCode::Down);
        assert_eq!(pane(&mut a, 113, 33)[1], top[2]);
    }

    #[test]
    fn a_check_that_disappears_closes_its_page() {
        let mut a = opened(En);
        a.set_checks(checks()[1..].to_vec(), String::new());
        assert!(!a.in_pane());
        // The selected action is gone: the first Enter shows which one is next, the second runs it.
        let mut a = opened(En);
        keys(&mut a, KeyCode::Down, 3);
        let mut list = checks();
        list[0].detail.actions =
            vec![Action { label: "Clean up".into(), hint: String::new(), kind: ActionKind::OpenCleanUp }];
        a.set_checks(list, String::new());
        assert!(key(&mut a, KeyCode::Enter).is_empty());
        assert_eq!(key(&mut a, KeyCode::Enter), [Effect::Scan]);
    }

    #[test]
    fn a_guide_can_be_read_to_the_end_whatever_happens_to_its_check() {
        let mut a = opened(En);
        key(&mut a, KeyCode::Char('2'));
        a.set_checks(checks()[1..].to_vec(), String::new());
        assert_eq!(pane(&mut a, 80, 24)[0], "Clean the dust from the fans");
        key(&mut a, KeyCode::Esc);
        assert!(page(&mut a, 80, 24)[0].contains("things need attention") || !a.in_pane());
    }

    #[test]
    fn new_readings_keep_the_selected_action_and_its_question() {
        let mut a = opened(En);
        keys(&mut a, KeyCode::Down, 3);
        key(&mut a, KeyCode::Enter);
        // Another action goes, and the selection stays on "Test again".
        let mut list = checks();
        list[0].detail.actions.remove(0);
        a.set_checks(list.clone(), String::new());
        assert!(a.dialog.is_some());
        assert_eq!(a.pane.at.line, 2);
        // Now it is gone itself, or its page. Enter must not start it any more.
        list[0].detail.actions.pop();
        for list in [list.clone(), list[1..].to_vec()] {
            let mut a = opened(En);
            key(&mut a, KeyCode::Char('4'));
            assert!(a.dialog.is_some());
            a.set_checks(list, String::new());
            assert!(a.dialog.is_none());
        }
    }

    #[test]
    fn new_readings_never_scroll_the_text_under_the_reader() {
        let long = |count: usize| {
            let mut list = checks();
            list[0].detail.actions.clear();
            list[0].detail.text = (0..count).map(|i| format!("Sentence {i} is short. ")).collect();
            list
        };
        let mut a = with_checks(app(En), long(60));
        key(&mut a, KeyCode::Right);
        render(&mut a, 113, 33);
        keys(&mut a, KeyCode::Down, 9);
        let before = pane(&mut a, 113, 33);
        a.set_checks(long(60), String::new());
        assert_eq!(pane(&mut a, 113, 33), before);
    }

    #[test]
    fn the_question_on_clean_up_stays_when_a_page_on_health_goes() {
        let mut a = opened(En);
        key(&mut a, KeyCode::Tab);
        a.on_event(Event::Scan(ScanEvent::Item(item("rust", Some(9), true))));
        key(&mut a, KeyCode::Enter);
        a.set_checks(checks()[1..].to_vec(), String::new());
        assert!(!a.in_pane() && a.dialog.is_some());
    }

    #[test]
    fn the_side_with_the_keys_is_marked_in_every_theme() {
        // The blue mark, or the reversed line, stands on one side only.
        for theme in [app(En).theme, Theme::PLAIN, Theme::COLOURLESS] {
            let mut a = with_checks(app(En), checks());
            a.theme = theme;
            let strong = |a: &mut App| {
                let buffer = render(a, 113, 33);
                let split = a.layout().split.unwrap();
                let marked = |x: u16, y: u16| {
                    let cell = &buffer[(x, y)];
                    let reversed = cell.modifier.contains(Modifier::REVERSED);
                    reversed || (cell.symbol() == "▌" && cell.fg == ratatui::style::Color::Blue)
                };
                let side = |from: u16, to: u16| {
                    (split.surface.y..split.surface.bottom()).any(|y| (from..to).any(|x| marked(x, y)))
                };
                (side(0, split.surface.x), side(split.surface.x, 113))
            };
            assert_eq!(strong(&mut a), (true, false));
            key(&mut a, KeyCode::Right);
            assert_eq!(strong(&mut a), (false, true));
            key(&mut a, KeyCode::Left);
            assert_eq!(strong(&mut a), (true, false));
        }
    }
}
