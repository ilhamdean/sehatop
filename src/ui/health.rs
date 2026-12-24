//! The list of the Health page: one line per check, in groups. Beside a pane a line has a name, a
//! meter and a value; on a page of its own the sentence takes the place of the meter.

use ratatui::crossterm::event::KeyCode;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};

use super::app::App;
use super::canvas::Canvas;
use super::detail;
use super::drawn::{Click, View};
use super::hint::Hint;
use super::scroll::List;
use super::text::{fit, width};
use super::theme::Theme;
use crate::checks::{Check, Level};
use crate::lang::Lang;

/// First row of the list, after the headline.
const TOP: u16 = 2;
/// Names stand behind the mark, and what follows two columns after the longest name.
const NAME: u16 = 2;
const SENTENCE: u16 = 18;
/// Cells of the thin meters. A long value beside one of them makes all of them shorter.
const METER: u16 = 10;
const LEAST_METER: u16 = 5;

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
            // The headline above already says that these need attention.
            if check.level != Level::Attention {
                rows.push(Row::Group(check.level));
            }
            group = Some(check.level);
        }
        rows.push(Row::Line(i, check));
    }
    rows
}

fn space(height: u16) -> usize {
    height.saturating_sub(TOP).into()
}

fn list_of(rows: &[Row], height: u16) -> List {
    let lines = rows.iter().enumerate().filter(|(_, row)| matches!(row, Row::Line(..)));
    List::within(space(height), rows.len(), lines.map(|(y, _)| y..y + 1).collect())
}

/// The rows of the list in this part of the window, for moving through them.
pub fn list(checks: &[Check], area: Rect) -> List {
    list_of(&rows(checks), area.height)
}

/// The row of this check.
pub fn row_of(checks: &[Check], index: usize) -> usize {
    rows(checks).iter().position(|row| matches!(row, Row::Line(i, _) if *i == index)).unwrap_or(0)
}

fn group_name(level: Level, lang: Lang) -> &'static str {
    match level {
        Level::Attention => lang.t("Needs attention", "Perlu perhatian"),
        Level::Suggestion => lang.t("Suggestions", "Saran"),
        Level::NotChecked => lang.t("Not checked yet", "Belum diperiksa"),
        Level::Good => lang.t("Good", "Baik"),
        Level::Known => lang.t("You know about these", "Sudah kamu tahu"),
    }
}

/// The mark in front of a check, and its colour.
pub fn mark(level: Level, urgent: bool, theme: Theme) -> (&'static str, Style) {
    let (mark, style) = match level {
        Level::Attention => ("▲", theme.yellow()),
        Level::Suggestion => ("●", theme.blue()),
        Level::NotChecked => ("○", theme.muted()),
        Level::Good => ("✓", theme.green()),
        Level::Known => ("–", theme.muted()),
    };
    (mark, if urgent { theme.red() } else { style })
}

fn meter_width(checks: &[Check], room: u16) -> u16 {
    let values = checks.iter().filter(|check| check.meter.is_some()).map(|check| width(&check.value));
    let longest = values.max().unwrap_or(0) as u16;
    room.saturating_sub(SENTENCE + 2 + longest).clamp(LEAST_METER, METER)
}

pub fn draw(app: &App, c: &mut Canvas) {
    c.wheel(View::List);
    let nothing_to_do = !app.checking()
        && app.checks.iter().any(|check| check.level == Level::Good)
        && app.checks.iter().all(|check| matches!(check.level, Level::NotChecked | Level::Good));
    let style = if nothing_to_do { c.theme.green() } else { Style::new() };
    c.headline(app.headline(), style, "", Style::new());

    let at = app.selected.at(&app.check_ids());
    let rows = rows(&app.checks);
    let list = list_of(&rows, c.height());
    let meter = meter_width(&app.checks, c.width());
    c.more(NAME, TOP + list.height() as u16, list.below(at));
    for (y, row) in (TOP..).zip(rows.iter().skip(list.first(at)).take(list.height())) {
        match row {
            Row::Blank => {}
            Row::Group(level) => c.title(y, group_name(*level, c.lang)),
            Row::Line(i, check) => {
                draw_line(c, y, check, *i == at.line, app.wide().then_some(meter));
                if *i == at.line {
                    c.select(y, 1, !app.in_pane());
                }
                c.click_lines(y, 1, Click::Line(*i));
            }
        }
    }
}

/// `meter` is its width beside a pane. In a narrow window the sentence stands there.
fn draw_line(c: &mut Canvas, y: u16, check: &Check, selected: bool, meter: Option<u16>) {
    let theme = c.theme;
    let weight = |on: bool| if on { Modifier::BOLD } else { Modifier::empty() };
    let (sign, accent) = mark(check.level, check.urgent, theme);
    // An open question is not a finding, and what the user knows is no news, so these stay quiet.
    let quiet = matches!(check.level, Level::NotChecked | Level::Known);
    c.put(0, y, sign, accent.add_modifier(weight(!quiet)));
    let name = if check.level == Level::Known && !selected { theme.muted() } else { Style::new() };
    c.put_fit(NAME, y, &check.name, SENTENCE - 1, name.add_modifier(weight(selected)));

    let value = match check.level {
        _ if check.urgent || check.level == Level::Attention => accent,
        Level::NotChecked => theme.blue(),
        _ => theme.muted(),
    };
    let right = c.width();
    let room = usize::from(right - SENTENCE);
    // A value is short. Only one that isn't gives way, to the sentence or to the name.
    let most = if meter.is_some() { room } else { room / 2 };
    let text = match check.value.split_once(' ') {
        // "56% of new": the sentence says that too, so it goes first where both don't fit.
        Some((share, _))
            if share.ends_with('%')
                && meter.is_none()
                && width(&check.sentence) + 2 + width(&check.value) > room =>
        {
            share.into()
        }
        _ => fit(&check.value, most),
    };
    let end = c.put_right(right, y, &text, value.add_modifier(weight(selected))).saturating_sub(2);
    let Some(cells) = meter else {
        let sentence = if selected { Style::new() } else { theme.muted() };
        c.put_fit(SENTENCE, y, &check.sentence, end, sentence);
        return;
    };
    if let Some(share) = check.meter.filter(|_| SENTENCE + cells <= end) {
        let colour = if check.level == Level::Known { theme.used() } else { accent };
        c.meter(SENTENCE, y, cells, share, colour);
    }
}

/// The keys while the list has them.
pub fn hints(app: &App, pane: Rect) -> Vec<Hint> {
    let lang = app.lang;
    let mut hints = Vec::new();
    if let Some(check) = app.selected_check() {
        hints.push(Hint::arrows(lang.t("select", "pilih")));
        if !app.wide() {
            hints.push(Hint::new("Enter", KeyCode::Enter, lang.t("open", "buka")));
        } else {
            hints.extend(Hint::numbers(check.detail.actions.len(), lang));
            if detail::list(check, lang, pane).scrolls() {
                hints.push(Hint::new("→", KeyCode::Right, lang.t("read on", "baca terus")));
            } else if !check.detail.actions.is_empty() {
                hints.push(Hint::new("→", KeyCode::Right, lang.t("details", "detail")));
            }
        }
    }
    hints.push(Hint::next_page(lang));
    hints
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::{app, checks, footer, key, keys, more, page, render, screen, with_checks};
    use super::*;
    use crate::lang::Lang::{En, Id};
    use ratatui::style::Color;

    #[test]
    fn the_list_beside_the_pane_has_meters() {
        let app = with_checks(app(En), checks());
        assert_eq!(
            screen(app, 100, 24),
            "

    Health     Clean up     History                                           ASUS TUF Gaming F15


    2 things need attention                   Gets hot under heavy work                    95°C
                                              The CPU reaches 95°C, then slows itself down so
  ▌ ▲ Cooling         ━━━━╸        95°C       it won't get hotter. Heavy work such as builds
    ▲ Battery         ━━━━━  56% of new       takes longer.

    Suggestions                               What you can do
    ● Power profile         Performance       1 Use the Balanced power       applies right away
    ● Boot partition          not clean         profile
    ● Updates                 5 updates       2 Clean the dust from the fans         open guide
                                              3 Replace the thermal paste            open guide
    Good                                      4 Test again                           30 seconds
    ✓ Memory          ━━━━━         55%
    ✓ Disk            ━━━━━         76%       Measurements
    ✓ SSD             ━━━━━    23% worn       Temperature under load  95°C       should stay
    ✓ WiFi                    0 crashes                                          below 90°C
    ✓ System                   0 failed       ↓ 10 more lines


    ↑↓ select    1-4 do it    → read on    Tab next page    ? all keys    q quit

"
        );
    }

    #[test]
    fn a_narrow_window_has_sentences_in_place_of_meters() {
        let app = with_checks(app(En), checks());
        assert_eq!(
            screen(app, 80, 24),
            "

    Health     Clean up     History                       ASUS TUF Gaming F15

    2 things need attention

  ▌ ▲ Cooling         Gets hot under heavy work                          95°C
    ▲ Battery         Holds much less than when new                56% of new

    Suggestions
    ● Power profile   Makes the laptop hot and loud               Performance
    ● Boot partition  Needs a one-time repair                       not clean
    ● Updates         Some apps can be updated                      5 updates

    Good
    ✓ Memory          Enough room, 6.9 GB free                            55%
    ✓ Disk            Enough room, 109 GB free                            76%
    ✓ SSD             Wear is still low                              23% worn
    ✓ WiFi            Stable for the last 7 days                    0 crashes
    ✓ System          All services are running                       0 failed



    ↑↓ select    Enter open    Tab next page    ? all keys    q quit

"
        );
    }

    #[test]
    fn urgent_checks_are_red_and_a_healthy_laptop_has_a_green_headline() {
        let mut list = checks();
        list[0].urgent = true;
        let mut a = with_checks(app(En), list);
        let buffer = render(&mut a, 80, 24);
        assert_eq!(buffer[(4, 5)].fg, Color::Red);
        assert_eq!(buffer[(76, 5)].fg, Color::Red);
        assert_eq!(buffer[(4, 6)].fg, Color::Yellow);
        assert_eq!(buffer[(4, 3)].fg, Color::Reset);

        let good: Vec<Check> = checks().into_iter().filter(|c| c.level == Level::Good).collect();
        let mut open: Check = good[0].clone();
        (open.id, open.level) = ("cooling", Level::NotChecked);
        let headline = |list| render(&mut with_checks(app(En), list), 80, 24)[(4, 3)].fg;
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
        for (w, h) in [(80, 24), (113, 33)] {
            let buffer = render(&mut a, w, h);
            let shown = page(&mut a, w, h);
            let row = shown.iter().position(|l| l.starts_with("– Battery")).expect("a line with its mark");
            assert_eq!(shown[row - 1], "You know about these");
            assert!(shown[row + 1..].iter().all(String::is_empty), "{shown:#?}");
            let area = a.layout().list();
            let style = |x: u16| buffer[(area.x + x, area.y + row as u16)].style();
            // Neither the mark nor the name stands out.
            assert_eq!((style(0), style(NAME)), (style(area.width - 1), style(area.width - 1)));
            let headline = buffer[(area.x, area.y)].fg;
            assert_eq!(headline, Color::Reset, "not healthy only because the user knows about it");
        }
    }

    #[test]
    fn a_meter_can_be_read_without_colours() {
        for (theme, unselected) in [(Theme::COLOURLESS, "━━╸───────"), (Theme::PLAIN, "━━╸━━━━━━━")]
        {
            // What the user knows has no colour of its own, so its meter could become one long line.
            for (level, mark) in [(Level::Good, "✓"), (Level::Known, "–")] {
                let mut list = checks();
                let ssd = list.iter().position(|check| check.id == "ssd").unwrap();
                list[ssd].level = level;
                let mut a = with_checks(app(En), list);
                a.theme = theme;
                let meter = |a: &mut App| {
                    let buffer = render(a, 113, 33);
                    let area = a.layout().list();
                    let line = |y: &u16| {
                        buffer[(area.x, *y)].symbol() == mark
                            && buffer[(area.x + NAME, *y)].symbol() == "S"
                            && buffer[(area.x + NAME + 1, *y)].symbol() == "S"
                    };
                    let y = area.rows().map(|row| row.y).find(line).expect("the line of the SSD");
                    let cells = (0..METER).map(|x| &buffer[(area.x + SENTENCE + x, y)]);
                    let faint = |cell: &ratatui::buffer::Cell| cell.modifier.contains(Modifier::DIM);
                    let filled = cells.clone().take(2).any(faint);
                    (cells.map(|cell| cell.symbol()).collect::<String>(), filled)
                };
                assert_eq!(meter(&mut a), (unselected.to_string(), false), "{level:?}");
                keys(&mut a, KeyCode::Down, ssd);
                let selected = "━━╸───────".to_string();
                assert_eq!(meter(&mut a), (selected, false), "the selected line never has colours here");
            }
        }
    }

    #[test]
    fn the_selection_stays_on_its_line_when_lines_arrive_above() {
        let all = checks();
        let mut a = app(En);
        a.data = crate::model::Data::default();
        a.set_checks(all[5..7].to_vec(), String::new());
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
    fn new_lines_never_move_what_the_user_looks_at() {
        for (w, h) in [(80, 16), (100, 16)] {
            let all = checks();
            let mut a = with_checks(app(En), all[1..].to_vec());
            render(&mut a, w, h);
            keys(&mut a, KeyCode::Down, 6);
            let row = |a: &mut App| page(a, w, h).iter().position(|l| l.contains("SSD"));
            let before = row(&mut a);
            assert!(before.is_some());
            a.set_checks(all, String::new());
            assert_eq!(row(&mut a), before, "{w}x{h}");
        }
    }

    #[test]
    fn a_long_value_gives_way_to_the_sentence_only_in_the_smallest_window() {
        for lang in [En, Id] {
            let mut list = checks();
            list[1].value = lang.t("56% of new", "56% dari baru").into();
            let mut a = with_checks(app(lang), list);
            for (w, h, value) in [(60, 16, " 56%"), (80, 24, &*format!(" {}", a.checks[1].value))] {
                let shown = page(&mut a, w, h);
                let line = shown.iter().find(|l| l.contains("than when new")).unwrap();
                assert!(line.ends_with(value), "{line}");
            }
        }
    }

    #[test]
    fn a_long_list_scrolls_with_the_selection_and_keeps_the_headline() {
        let mut a = with_checks(app(En), checks());
        let top = page(&mut a, 80, 16);
        assert_eq!(top[0], "2 things need attention");
        assert!(top[2].starts_with("▲ Cooling"));
        assert!(!top.iter().any(|l| l.contains("System")));
        assert!(more(&top).is_some(), "{top:#?}");

        key(&mut a, KeyCode::End);
        let bottom = page(&mut a, 80, 16);
        assert_eq!(bottom[0], "2 things need attention");
        let last = bottom.iter().rfind(|l| !l.is_empty()).unwrap();
        assert!(last.starts_with("✓ System") && more(&bottom).is_none(), "{bottom:#?}");

        keys(&mut a, KeyCode::Up, 20);
        assert_eq!(page(&mut a, 80, 16), top);
        key(&mut a, KeyCode::PageDown);
        assert_ne!(page(&mut a, 80, 16), top);
        key(&mut a, KeyCode::PageUp);
        assert_eq!(page(&mut a, 80, 16), top);
    }

    #[test]
    fn columns_never_touch_in_either_language_or_size() {
        for lang in [En, Id] {
            let mut list = checks();
            list[0].name = "Pendingin lama".into();
            list[0].sentence = "x".repeat(30);
            list[1].value = "Performance".into();
            for (w, h) in [(60, 16), (72, 20), (80, 24), (99, 30), (100, 24), (113, 33), (200, 50)] {
                let mut a = with_checks(app(lang), list.clone());
                let shown = page(&mut a, w, h);
                let room = usize::from(a.layout().list().width);
                for line in shown.iter().filter(|l| l.contains('▲') || l.contains('✓')) {
                    let cells: Vec<char> = line.chars().collect();
                    assert_eq!(cells[usize::from(SENTENCE) - 1], ' ', "{line}");
                    assert_eq!(cells.len(), room, "values end in one column: {line}");
                    // Between the name column and the value there is always a gap of two.
                    assert!(line.rsplit_once("  ").is_some_and(|(l, _)| l.chars().count() > 4), "{line}");
                }
            }
        }
    }

    #[test]
    fn nothing_is_claimed_before_the_readings_are_in() {
        let mut a = app(En);
        a.data = crate::model::Data::default();
        assert_eq!(page(&mut a, 80, 24)[0], "Checking…");
        assert_eq!(footer(&mut a, 80, 24), "Tab next page    ? all keys    q quit");
        // Lines appear as they arrive, the headline waits.
        a.set_checks(checks()[..1].to_vec(), "1 thing needs attention".into());
        let lines = page(&mut a, 80, 24);
        assert_eq!(lines[0], "Checking…");
        assert!(lines[2].contains("Cooling"));
    }

    #[test]
    fn the_footer_offers_only_what_works_on_this_line() {
        let mut a = with_checks(app(En), checks());
        let rest = "Tab next page    ? all keys    q quit";
        assert_eq!(footer(&mut a, 113, 33), format!("↑↓ select    1-4 do it    → details    {rest}"));
        key(&mut a, KeyCode::Down);
        assert_eq!(footer(&mut a, 113, 33), format!("↑↓ select    {rest}"), "nothing to do there");
        keys(&mut a, KeyCode::Down, 2);
        assert_eq!(footer(&mut a, 113, 33), format!("↑↓ select    1 do it    → details    {rest}"));
        key(&mut a, KeyCode::Home);
        assert_eq!(footer(&mut a, 113, 20), format!("↑↓ select    1-4 do it    → read on    {rest}"));
        // The numbers are not on the screen in a narrow window.
        assert_eq!(footer(&mut a, 80, 24), format!("↑↓ select    Enter open    {rest}"));
        assert!(key(&mut a, KeyCode::Char('1')).is_empty() && a.message().is_none());
    }

    #[test]
    fn only_what_is_selected_has_a_background_and_no_color_means_none() {
        let mut a = with_checks(app(En), checks());
        let buffer = render(&mut a, 80, 24);
        for (i, cell) in buffer.content.iter().enumerate() {
            let (x, y) = (i % 80, i / 80);
            let page_name = y == 1 && (2..=11).contains(&x);
            let line = y == 5 && (2..=77).contains(&x);
            assert_eq!(cell.bg != Color::Reset, page_name || line, "{x},{y}");
        }
        assert_eq!(buffer[(2, 5)].symbol(), "▌");

        // Without mixed greys the line is one plain bar, whatever colours its texts have.
        for theme in [Theme::PLAIN, Theme::COLOURLESS] {
            a.theme = theme;
            let buffer = render(&mut a, 80, 24);
            for x in 2..=77 {
                let cell = &buffer[(x, 5)];
                assert_eq!((cell.fg, cell.bg), (Color::Reset, Color::Reset));
                assert!(cell.modifier.contains(Modifier::REVERSED) && !cell.modifier.contains(Modifier::DIM));
            }
            let coloured = buffer.content.iter().any(|c| c.fg != Color::Reset || c.bg != Color::Reset);
            assert_eq!(coloured, theme == Theme::PLAIN);
        }
    }
}
