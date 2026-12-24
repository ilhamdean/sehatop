//! The page behind a line of the Health page: what it means, what the user can do, the numbers.

use ratatui::style::{Modifier, Style};

use super::app::App;
use super::canvas::{Canvas, Hint, LEFT, NAME, message_row, right_edge};
use super::chart::{self, CHART_ROWS};
use super::health::draw_mark;
use super::scroll::List;
use super::sheet::Sheet;
use super::text::{sentences, width};
use crate::checks::{Check, Level, Measurement};
use crate::lang::Lang;

/// First row under the title.
const TOP: u16 = 4;
/// Columns of the measurements: name at `NAME`, then value and note.
pub const VALUE: u16 = 32;
pub const NOTE: u16 = 46;

/// Which check is open, and where the user is on its page.
#[derive(Debug, Clone, PartialEq)]
pub struct Open {
    pub id: &'static str,
    pub action: usize,
    /// Rows scrolled on while this action is selected.
    pub extra: usize,
    pub guide: Option<Sheet>,
}

impl Open {
    pub fn new(id: &'static str) -> Open {
        Open { id, action: 0, extra: 0, guide: None }
    }
}

enum Row<'a> {
    Blank,
    Title(&'static str),
    Text(String),
    Action(usize),
    Measurement(&'a Measurement),
}

fn rows(check: &Check, lang: Lang, window: u16) -> Vec<Row<'_>> {
    let detail = &check.detail;
    let room = right_edge(window).saturating_sub(NAME);
    let mut rows: Vec<Row> = sentences(&detail.text, room.into()).into_iter().map(Row::Text).collect();
    if !detail.actions.is_empty() {
        rows.push(Row::Blank);
        rows.push(Row::Title(lang.t("What you can do", "Yang bisa dilakukan")));
        rows.extend((0..detail.actions.len()).map(Row::Action));
    }
    if !detail.measurements.is_empty() {
        rows.push(Row::Blank);
        rows.push(Row::Title(lang.t("Measurements", "Hasil pengukuran")));
        rows.extend(detail.measurements.iter().map(Row::Measurement));
    }
    rows
}

fn space(height: u16) -> usize {
    message_row(height).saturating_sub(TOP).into()
}

fn list_of(rows: &[Row], height: u16) -> List {
    let actions = rows.iter().enumerate().filter(|(_, row)| matches!(row, Row::Action(_)));
    List::new(rows.len(), space(height), actions.map(|(y, _)| y).collect())
}

/// The rows of this page, for moving through them.
pub fn list(app: &App, check: &Check, height: u16) -> List {
    list_of(&rows(check, app.lang, app.width), height)
}

pub fn draw(app: &App, c: &mut Canvas) {
    let (Some(open), Some(check)) = (&app.open, app.open_check()) else { return };
    if let Some(guide) = &open.guide {
        return guide.draw(c);
    }
    title(c, &check.detail.title, check.level, check.urgent);
    let rows = rows(check, c.lang, c.width());
    let height = space(c.height());
    let first = list_of(&rows, c.height()).first((open.action, open.extra));
    for (y, row) in (TOP..).zip(rows.iter().skip(first).take(height)) {
        match row {
            Row::Blank => {}
            Row::Title(text) => c.title(y, text),
            Row::Text(text) => drop(c.put(NAME, y, text, c.theme.muted())),
            Row::Action(i) => action(c, y, check, *i, *i == open.action),
            Row::Measurement(m) => measurement(c, y, check, m),
        }
    }
    // A blank row and a title come before the chart. It is the first thing to go.
    if let Some(limit) = check.detail.temperature_limit
        && rows.len() + 2 + usize::from(CHART_ROWS) <= height
    {
        chart::temperature(c, TOP + rows.len() as u16 + 1, &app.temperatures, limit);
    }
}

fn title(c: &mut Canvas, text: &str, level: Level, urgent: bool) {
    draw_mark(c, 3, level, urgent);
    c.put_fit(NAME, 3, text, c.right_edge(), Style::new().add_modifier(Modifier::BOLD));
}

fn action(c: &mut Canvas, y: u16, check: &Check, index: usize, selected: bool) {
    let action = &check.detail.actions[index];
    // The number is the key that runs it, so there is none after 9.
    if index < 9 {
        let key = (index + 1).to_string();
        c.put(LEFT, y, &key, c.theme.blue().add_modifier(Modifier::BOLD));
    }
    let end = c.put_right(c.right_edge(), y, &action.hint, c.theme.muted());
    let style = if selected { Style::new().add_modifier(Modifier::BOLD) } else { Style::new() };
    c.put_fit(NAME, y, &action.label, end.saturating_sub(2), style);
    if selected {
        c.select(y);
    }
}

fn measurement(c: &mut Canvas, y: u16, check: &Check, m: &Measurement) {
    let hot = match m.hot {
        true if check.urgent => c.theme.red(),
        true => c.theme.yellow(),
        false => Style::new(),
    };
    columns(c, y, &m.name, &m.value, &m.note, hot);
}

/// One line with a name, a value and a note. A long value moves the note, so they never touch.
pub fn columns(c: &mut Canvas, y: u16, name: &str, value: &str, note: &str, style: Style) {
    c.put_fit(NAME, y, name, VALUE - 2, Style::new());
    let end = c.put_fit(VALUE, y, value, c.right_edge(), style);
    let x = NOTE.max(end + 2);
    if usize::from(x) + width(note).min(4) <= c.right_edge().into() {
        c.put_fit(x, y, note, c.right_edge(), c.theme.muted());
    }
}

pub fn hints(app: &App) -> Vec<Hint> {
    let lang = app.lang;
    if let Some(guide) = app.open.as_ref().and_then(|o| o.guide.as_ref()) {
        return guide.hints(lang, app.width, app.page_height());
    }
    let mut hints = Vec::new();
    if let Some(check) = app.open_check() {
        let actions = check.detail.actions.len();
        if actions > 1 {
            hints.push(("↑↓", lang.t("select", "pilih")));
        } else if list(app, check, app.page_height()).more(0) > 0 {
            hints.push(("↑↓", lang.t("scroll", "gulir")));
        }
        if actions > 0 {
            hints.push(("Enter", lang.t("run", "jalankan")));
        }
    }
    hints.push(("Esc", lang.t("back", "kembali")));
    hints
}

#[cfg(test)]
mod tests {
    use super::super::app::{Effect, Event};
    use super::super::fixtures::{app, checks, item, key, keys, lines, render, screen, with_checks};
    use super::*;
    use crate::checks::{Action, ActionKind};
    use crate::clean::ScanEvent;
    use crate::lang::Lang::{En, Id};
    use ratatui::crossterm::event::KeyCode;

    fn opened(lang: Lang) -> App {
        let mut a = with_checks(app(lang), checks());
        key(&mut a, KeyCode::Enter);
        a
    }

    #[test]
    fn the_detail_page_looks_like_the_design() {
        // A flat line at 63°C is 14 of 23 dots below the top.
        let mut a = opened(En);
        a.temperatures = std::iter::repeat_n(Some(63.0), 120).collect();
        assert_eq!(
            screen(a, 100, 28),
            "
   Health    Clean up    History                                              ASUS TUF Gaming F15
   ──────

   ▲ Cooling: gets hot under heavy work
     The CPU reaches 95°C, then slows itself down so it won't get hotter.
     Heavy work such as builds takes longer.

   What you can do
   1 Use the Balanced power profile                                            applies right away
   2 Clean the dust from the fans                                                      open guide
   3 Replace the thermal paste                                                         open guide
   4 Test again                                                                        30 seconds

   Measurements
     Temperature under load     95°C          should stay below 90°C
     CPU speed under load       3,400 MHz     should reach 4,100 MHz
     Temperature now            63°C          normal
     Last tested                9 Dec

   Temperature, last 2 minutes
    100°
          ┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄     limit 90°C

          ⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤

     40°

   ↑↓ select    Enter run    Esc back
"
        );
    }

    #[test]
    fn a_small_terminal_drops_the_chart_and_then_scrolls_the_numbers() {
        let mut a = opened(En);
        let small = lines(&render(&mut a, 80, 24));
        assert!(small.iter().any(|l| l.contains("Last tested")));
        assert!(!small.iter().any(|l| l.contains("last 2 minutes")));

        let tiny = lines(&render(&mut a, 60, 16));
        assert!(!tiny.iter().any(|l| l.contains("Last tested")));
        keys(&mut a, KeyCode::Down, 20);
        let end = lines(&render(&mut a, 60, 16));
        assert!(end[13].contains("Last tested"), "{end:#?}");
        assert_eq!(end[3], "   ▲ Cooling: gets hot under heavy work");
        assert_eq!(a.open.as_ref().map(|o| o.action), Some(3));
        // One press up moves the view again at once.
        key(&mut a, KeyCode::Up);
        assert!(!lines(&render(&mut a, 60, 16))[13].contains("Last tested"));
    }

    /// The cooling page with this many sentences, in the smallest window.
    fn with_sentences(count: usize) -> App {
        let mut list = checks();
        list[0].detail.text =
            (1..=count).map(|i| format!("Sentence {i} is short.")).collect::<Vec<_>>().join(" ");
        let mut a = with_checks(app(En), list);
        a.resize(60, 16);
        key(&mut a, KeyCode::Enter);
        a
    }

    #[test]
    fn a_small_window_shows_the_start_of_the_text_first() {
        // The first action still fits below the text, so both are on the screen.
        let mut a = with_sentences(7);
        let page = lines(&render(&mut a, 60, 16));
        assert_eq!(page[4], "     Sentence 1 is short.");
        assert!(page[13].contains("1 Use the Balanced power profile"), "{page:#?}");

        for back in [KeyCode::Up, KeyCode::Home] {
            let mut a = with_sentences(9);
            assert_eq!(lines(&render(&mut a, 60, 16))[4], "     Sentence 1 is short.");
            keys(&mut a, KeyCode::Down, 30);
            assert!(!lines(&render(&mut a, 60, 16)).join("").contains("Sentence 1 "));
            keys(&mut a, back, 30);
            assert_eq!(lines(&render(&mut a, 60, 16))[4], "     Sentence 1 is short.");
        }
    }

    #[test]
    fn enter_never_runs_an_action_that_is_out_of_view() {
        let mut a = with_sentences(9);
        assert!(key(&mut a, KeyCode::Enter).is_empty());
        let page = lines(&render(&mut a, 60, 16));
        assert!(page[13].contains("1 Use the Balanced power profile"), "{page:#?}");
        assert!(matches!(key(&mut a, KeyCode::Enter)[..], [Effect::Apply(_)]));
    }

    #[test]
    fn number_keys_run_an_action_directly() {
        let mut a = opened(En);
        let commands = vec![vec!["system76-power".to_string(), "profile".into(), "balanced".into()]];
        assert_eq!(key(&mut a, KeyCode::Char('1')), [Effect::Apply(commands)]);
        assert_eq!(a.message().map(|m| m.1), Some("Working…".into()));
        // Not twice at the same time, and there is no ninth action.
        assert!(key(&mut a, KeyCode::Char('1')).is_empty());
        assert!(key(&mut a, KeyCode::Char('9')).is_empty());
        assert!(a.dialog.is_none());
    }

    #[test]
    fn guides_are_numbered_wrapped_and_closed_with_escape() {
        let mut a = opened(En);
        key(&mut a, KeyCode::Char('2'));
        let page = lines(&render(&mut a, 60, 16));
        assert_eq!(page[3], "   Clean the dust from the fans");
        assert_eq!(page[5], "   1 Shut the laptop down and unplug the charger.");
        assert!(page[6].starts_with("   2 Hold the fan still"));
        assert!(page[7].starts_with("     "), "the rest of a step stays in its column: {page:#?}");
        assert_eq!(page[15], "   Esc back");
        key(&mut a, KeyCode::Esc);
        assert!(lines(&render(&mut a, 60, 16))[3].contains("Cooling"));
        key(&mut a, KeyCode::Esc);
        assert!(a.open.is_none());
    }

    #[test]
    fn long_texts_never_touch_the_next_column() {
        for lang in [En, Id] {
            for (w, h) in [(60, 16), (80, 24), (100, 28)] {
                let mut list = checks();
                let detail = &mut list[0].detail;
                detail.actions[0].label = "a".repeat(120);
                detail.actions[0].hint = "asks for your password".into();
                detail.measurements[0].name = "b".repeat(60);
                detail.measurements[0].value = "INTEL SSDPEKNU512GZ".into();
                detail.measurements[0].note = "c".repeat(90);
                let mut a = with_checks(app(lang), list);
                key(&mut a, KeyCode::Enter);
                let page = lines(&render(&mut a, w, h));
                let action = page.iter().find(|l| l.contains("aaa")).unwrap();
                assert!(action.contains("a…  asks for your password"), "{action}");
                if let Some(numbers) = page.iter().find(|l| l.contains("bbb")) {
                    assert!(numbers.contains("b…  INTEL SSDPEKNU512GZ"), "{numbers}");
                    assert!(numbers.chars().count() <= usize::from(w) - 3);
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
        let page = lines(&render(&mut a, 100, 28));
        assert_eq!(page[27], "   Esc back");
        assert!(!page.iter().any(|l| l.contains("What you can do")));
    }

    #[test]
    fn a_check_that_disappears_closes_its_page() {
        let mut a = opened(En);
        a.set_checks(checks()[1..].to_vec(), String::new());
        assert!(a.open.is_none());
        // Fewer actions than before: the selection moves to the last one that is left.
        let mut a = opened(En);
        keys(&mut a, KeyCode::Down, 3);
        let mut list = checks();
        list[0].detail.actions =
            vec![Action { label: "Clean up".into(), hint: String::new(), kind: ActionKind::OpenCleanUp }];
        a.set_checks(list, String::new());
        assert_eq!(key(&mut a, KeyCode::Enter), [Effect::Scan]);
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
        assert_eq!(a.open.as_ref().map(|o| o.action), Some(2));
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
    fn the_question_on_clean_up_stays_when_a_page_on_health_goes() {
        let mut a = opened(En);
        key(&mut a, KeyCode::Tab);
        a.on_event(Event::Scan(ScanEvent::Item(item("rust", Some(9), true))));
        key(&mut a, KeyCode::Enter);
        a.set_checks(checks()[1..].to_vec(), String::new());
        assert!(a.open.is_none() && a.dialog.is_some());
    }
}
