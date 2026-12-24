//! One frame: the header, the page, the line above the footer, the footer, and what lies on top.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;

use super::app::{App, Page};
use super::canvas::Canvas;
use super::drawn::{Click, Drawn};
use super::hint::{self, Hint};
use super::layout::{INDENT, Layout, MAX_WIDTH, MIN_SIZE};
use super::text::{fit, width, wrap};
use super::{detail, dialog, health, help};

/// The longest model name that still looks like a name and not like a part number.
const MODEL_WIDTH: usize = 24;

/// Draw one frame. Reads the state and changes nothing. Returns what stands where.
pub fn draw(app: &App, frame: &mut Frame) -> Drawn {
    let mut drawn = Drawn::default();
    let mut c = Canvas::new(frame.buffer_mut(), &mut drawn, app.theme, app.lang);
    if app.too_small() {
        draw_too_small(&mut c);
        return drawn;
    }
    let layout = app.layout();
    draw_header(app, &mut c.part(layout.header));
    draw_page(app, &layout, &mut c);
    if let Some(message) = app.message() {
        message.draw(&mut c.strip(layout.bar, app.theme.strip(message.tone)));
    }
    hint::draw(&mut c.part(layout.footer), hints(app, &layout));
    // What lies on top is in the middle of the content, not of a window that is much wider.
    let content = Rect::new(0, 0, app.width.min(MAX_WIDTH), app.height);
    if let Some(dialog) = &app.dialog {
        c.fade();
        dialog::draw(dialog, &mut c.part(content));
    }
    if app.help {
        c.fade();
        help::draw(&mut c.part(content));
    }
    if app.theme.console {
        c.use_console_signs();
    }
    drawn
}

fn draw_page(app: &App, layout: &Layout, c: &mut Canvas) {
    let disk = app.data.disk.as_ref().and_then(|d| d.root);
    match (app.page, &layout.split) {
        (Page::Health, Some(split)) => {
            health::draw(app, &mut c.part(split.list));
            detail::draw(app, &mut c.pane(split));
        }
        (Page::Health, None) if app.in_pane() => detail::draw(app, &mut c.part(layout.page)),
        (Page::Health, None) => health::draw(app, &mut c.part(layout.page)),
        (Page::CleanUp, Some(split)) => {
            app.cleanup.draw(&mut c.part(split.list), disk, false);
            app.cleanup.draw_pane(&mut c.pane(split), disk, false);
        }
        (Page::CleanUp, None) if app.cleanup.in_pane() => {
            app.cleanup.draw_pane(&mut c.part(layout.page), disk, true);
        }
        (Page::CleanUp, None) => app.cleanup.draw(&mut c.part(layout.page), disk, true),
        (Page::History, _) => app.history.draw(layout, c),
    }
}

fn hints(app: &App, layout: &Layout) -> Vec<Hint> {
    match app.page {
        Page::Health if app.in_pane() => detail::hints(app, layout.pane()),
        Page::Health => health::hints(app, layout.pane()),
        Page::CleanUp => app.cleanup.hints(app.lang, layout),
        Page::History => app.history.hints(app.lang, layout),
    }
}

/// Page names at the left, the laptop at the right.
fn draw_header(app: &App, c: &mut Canvas) {
    let mut x = 0;
    for page in Page::ALL {
        let name = page.name(app.lang);
        let cells = width(name) as u16;
        let style = if page == app.page { Style::new() } else { c.theme.muted() };
        c.put(x, 0, name, style);
        if page == app.page {
            c.pill(x, cells);
        }
        c.click(x, 0, cells, Click::Page(page));
        // One blank column between two of them, and the space inside of both.
        x += cells + 2 * INDENT + 1;
    }
    let model = app.data.system.as_ref().and_then(|s| s.model.as_deref()).unwrap_or_default();
    let mut model = short_model(model);
    let (x, right) = (x - 1, c.width());
    // The first words say enough. Half a word says nothing.
    while usize::from(x) + width(&model) > right.into() {
        model.truncate(model.rfind(' ').unwrap_or(0));
    }
    c.put_right(right, 0, &model, c.theme.muted());
}

/// "ASUS TUF Gaming F15 FX506HC_FX506HC" is shown as "ASUS TUF Gaming F15".
fn short_model(model: &str) -> String {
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

fn draw_too_small(c: &mut Canvas) {
    let (w, h) = MIN_SIZE;
    let text = c.lang.t(
        format!("Please make this window larger ({w}×{h} or more)"),
        format!("Perbesar dulu jendela ini (minimal {w}×{h})"),
    );
    let lines = wrap(&text, c.width().into());
    let top = c.height().saturating_sub(lines.len() as u16) / 2;
    for (y, line) in (top..).zip(&lines) {
        let x = c.width().saturating_sub(width(line) as u16) / 2;
        c.put(x, y, line, Style::new());
    }
}

#[cfg(test)]
mod tests {
    use ratatui::crossterm::event::KeyCode;
    use ratatui::style::Color;

    use super::super::app::{Effect, Event};
    use super::super::fixtures::{
        app, bar, checks, click, footer, items, key, lines, notes, open, render, trends_in, with_checks,
    };
    use super::super::message::{Tone, Undo};
    use super::super::theme::Theme;
    use super::*;
    use crate::clean::ScanEvent;
    use crate::history::Entry;
    use crate::known::Known;
    use crate::lang::Lang::{self, En, Id};
    use crate::model::{self, Disk, Smart};

    #[test]
    fn a_tiny_window_only_asks_for_more_room() {
        for (lang, text) in [(En, "Please make this window larger"), (Id, "Perbesar dulu jendela ini")] {
            for (w, h) in [(59, 16), (60, 15), (100, 3)] {
                let mut a = with_checks(app(lang), checks());
                let page = lines(&render(&mut a, w, h));
                let filled: Vec<_> = page.iter().filter(|l| !l.is_empty()).collect();
                assert_eq!(filled.len(), 1, "{page:#?}");
                assert!(filled[0].contains(text));
                assert!(key(&mut a, KeyCode::Enter).is_empty() && !a.in_pane());
            }
            // The size is what the user needs to know, so all of the sentence shows.
            for (w, h) in [(40, 10), (30, 8), (20, 5)] {
                let page = lines(&render(&mut with_checks(app(lang), checks()), w, h));
                let words: Vec<&str> = page.iter().flat_map(|l| l.split_whitespace()).collect();
                assert!(words.join(" ").starts_with(text) && page.join("").contains("60×16"), "{page:#?}");
            }
            // Even without room for the sentence nothing may break.
            for (w, h) in [(1, 1), (10, 2)] {
                render(&mut with_checks(app(lang), checks()), w, h);
            }
        }
    }

    #[test]
    fn the_linux_console_only_gets_signs_that_its_fonts_have() {
        let mut theme = Theme::PLAIN;
        theme.console = true;
        let mut seen = String::new();
        for mut a in views(En).into_iter().chain(ssd_views(Id)) {
            a.theme = theme;
            a.temperatures.extend((0..120).map(|t| Some(40.0 + f64::from(t) / 2.0)));
            a.say(Tone::Good, "It worked");
            for (w, h) in [(80, 24), (113, 33)] {
                seen += &lines(&render(&mut a, w, h)).concat();
            }
        }
        // Found in the Lat15, Lat2 and Uni fonts of the package console-setup.
        let known = "–—…·×°−≥←↑→↓▲●■░▒█─│━╸═╌╭╮╰╯✗";
        let unknown: std::collections::BTreeSet<char> =
            seen.chars().filter(|c| !c.is_ascii() && !known.contains(*c)).collect();
        assert!(unknown.is_empty(), "{unknown:?}");
        assert!(seen.contains("+ It worked") && seen.contains("-  System logs"), "the marks still differ");
    }

    /// Every page and view of the app, as the keys that lead there.
    fn views(lang: Lang) -> Vec<App> {
        use KeyCode::{BackTab, Char, Enter, Tab};
        let ways: [&[KeyCode]; 15] = [
            &[],
            &[Enter],
            &[Enter, Char('2')],
            &[Enter, Char('4')],
            &[Enter, Char('4'), Enter],
            &[Tab],
            &[Tab, Enter],
            &[Tab, Enter, Enter],
            &[BackTab],
            &[BackTab, Enter],
            &[Char('j'), Char('j'), Char('j'), Enter],
            &[Char('j'), Char('j'), Char('j'), Enter, Enter],
            &[Char('j'), Char('j'), Char('j'), Char('j'), Enter],
            &[Char('j'), Char('j'), Char('j'), Char('j'), Enter, Enter],
            &[Char('?')],
        ];
        ways.iter()
            .map(|way| {
                let mut a = with_checks(app(lang), checks());
                a.set_history(trends_in(lang), "Disk use is up since 12 Dec".into(), notes());
                for item in items() {
                    a.on_event(Event::Scan(ScanEvent::Item(item)));
                }
                for code in *way {
                    key(&mut a, *code);
                }
                a
            })
            .collect()
    }

    /// What is different on this laptop, and its history.
    type Laptop<'a> = (fn(&mut Disk), &'a [Entry]);

    /// The page of the SSD and the question behind its first action, with the real texts: the health
    /// is known, the program for it is missing, and nobody knows how to install it, without and with
    /// an old reading.
    fn ssd_views(lang: Lang) -> Vec<App> {
        let old = Entry {
            ts: "2026-12-08T09:30:00+08:00".into(),
            kind: "smart".into(),
            data: serde_json::json!({"percentage_used": 23, "media_errors": 0, "unsafe_shutdowns": 363}),
            source: None,
        };
        let laptops: [Laptop; 4] = [
            (|d| d.smart = Some(Smart { percentage_used: Some(25.0), ..Smart::default() }), &[]),
            (
                |d| {
                    d.has_smartctl = false;
                    d.smartctl_install = Some("sudo zypper install smartmontools".into());
                },
                &[],
            ),
            (|d| d.has_smartctl = false, &[]),
            (|d| d.has_smartctl = false, &[old]),
        ];
        let view = |(edit, history): Laptop, asks: bool| {
            let mut data = model::sample();
            edit(data.disk.as_mut().unwrap());
            let mut a =
                with_checks(app(lang), crate::checks::evaluate(&data, history, &Known::default(), lang));
            open(&mut a, "ssd");
            if asks {
                key(&mut a, KeyCode::Enter);
            }
            a
        };
        laptops.into_iter().flat_map(|laptop| [view(laptop, false), view(laptop, true)]).collect()
    }

    const WINDOWS: [(u16, u16); 6] = [(60, 16), (80, 24), (99, 30), (100, 24), (113, 33), (200, 50)];

    #[test]
    fn every_view_fits_every_window_in_both_languages() {
        for lang in [En, Id] {
            for mut a in views(lang).into_iter().chain(ssd_views(lang)) {
                for (w, h) in WINDOWS {
                    let screen = lines(&render(&mut a, w, h));
                    let shown = screen.join("\n");
                    let layout = a.layout();
                    // What lies on top may need every row there is.
                    if a.dialog.is_some() || a.help {
                        let text = if a.help { ("quit", "keluar") } else { ("Cancel", "Batal") };
                        assert!(shown.contains(lang.t(text.0, text.1)), "{w}x{h}\n{shown}");
                        continue;
                    }
                    let end = lang.t("? all keys", "? semua tombol");
                    let footer = &screen[usize::from(layout.footer.y)];
                    assert!(footer.contains(end), "{w}x{h}: {footer}");
                    assert!(footer.ends_with(lang.t("q quit", "q keluar")), "{w}x{h}: {footer}");
                    assert!(screen[usize::from(layout.header.y)].contains("ASUS TUF"), "{w}x{h}\n{shown}");
                    // Free rows around the page, and nothing at the edges of the window.
                    for y in [layout.header.y + 1, layout.footer.y - 1] {
                        assert_eq!(screen[usize::from(y)], "", "{w}x{h}\n{shown}");
                    }
                    for line in &screen {
                        assert!(line.is_empty() || line.starts_with("  "), "{w}x{h}\n{shown}");
                        assert!(line.chars().count() <= usize::from(w.min(150)) - 2, "{w}x{h}\n{shown}");
                    }
                }
            }
        }
    }

    #[test]
    fn nothing_is_cut_and_no_column_touches_the_next() {
        for lang in [En, Id] {
            for mut a in views(lang).into_iter().chain(ssd_views(lang)) {
                a.help = false;
                if a.page != Page::Health {
                    continue;
                }
                for (w, h) in WINDOWS {
                    let screen = lines(&render(&mut a, w, h));
                    let shown = screen.join("\n");
                    // The smallest window has no room for the longest sentences of the list.
                    let cut = shown.contains('…') && !a.testing();
                    assert!(!cut || (w == 60 && !a.in_pane()), "{w}x{h}\n{shown}");
                    let Some(split) = a.layout().split.filter(|_| a.dialog.is_none()) else { continue };
                    for line in &screen[usize::from(split.surface.y)..usize::from(split.surface.bottom())] {
                        let between: String = line
                            .chars()
                            .skip(split.list.right().into())
                            .take((split.pane.x - split.list.right()).into())
                            .collect();
                        assert_eq!(between.trim_matches([' ', '▌', '│']), "", "{w}x{h}\n{shown}");
                    }
                }
            }
        }
    }

    #[test]
    fn nothing_behind_a_dialog_keeps_its_colour() {
        for theme in [app(En).theme, Theme::PLAIN] {
            for mut a in views(En) {
                (a.theme, a.help) = (theme, a.dialog.is_none());
                let buffer = render(&mut a, 113, 33);
                let corner = |symbol| {
                    let at = buffer.content.iter().position(|cell| cell.symbol() == symbol).unwrap();
                    buffer.pos_of(at)
                };
                let (from, to) = (corner("╭"), corner("╯"));
                for y in 0..33 {
                    for x in (0..113).filter(|x| !(from.1..=to.1).contains(&y) || *x < from.0 || *x > to.0) {
                        let colour = buffer[(x, y)].fg;
                        assert!(matches!(colour, Color::Reset | Color::Rgb(..)), "{x}, {y}: {colour}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_short_result_moves_nothing_on_any_page() {
        for mut a in views(En).into_iter().filter(|a| a.dialog.is_none() && !a.help) {
            a.temperatures = std::iter::repeat_n(Some(63.0), 120).collect();
            for (w, h) in WINDOWS {
                a.message = None;
                let mut before = lines(&render(&mut a, w, h));
                a.say(Tone::Good, "The charge limit is 80% now.");
                let after = lines(&render(&mut a, w, h));
                let row = usize::from(a.layout().bar.y);
                assert_eq!(before[row], "", "{w}x{h}");
                before[row] = "    ✓ The charge limit is 80% now.".into();
                assert_eq!(after, before, "{w}x{h}");
            }
        }
    }

    #[test]
    fn a_long_message_can_be_read_completely_in_every_window() {
        for lang in [En, Id] {
            for trouble in crate::update::troubles() {
                let text = trouble.text(lang);
                for mut a in views(lang).into_iter().filter(|a| a.dialog.is_none() && !a.help) {
                    a.on_event(Event::Updated(Err(text.clone())));
                    for (w, h) in [(60, 16), (80, 24), (113, 33)] {
                        assert_eq!(bar(&mut a, w, h), format!("✗ {text}"), "{w}x{h}");
                        assert!((1..=3).contains(&a.layout().bar.height), "{w}x{h}");
                        assert!(!footer(&mut a, w, h).is_empty(), "{w}x{h}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_result_can_be_taken_back_when_it_says_so() {
        for (lang, label) in [(En, "u undo"), (Id, "u batalkan")] {
            for (w, h) in WINDOWS {
                let mut a = with_checks(app(lang), checks());
                a.say(Tone::Good, "The Balanced profile is on. ".repeat(4).trim());
                let without = bar(&mut a, w, h);
                assert!(!without.contains(label), "{without}");
                a.message.as_mut().unwrap().undo = Some(Undo::BringBack("battery", vec![]));
                let page = lines(&render(&mut a, w, h));
                let first = &page[usize::from(a.layout().bar.y)];
                assert!(first.ends_with(&format!("  {label}")), "{first}");
                assert_eq!(first.chars().count(), usize::from(w.min(150)) - 3, "{first}");
                let effects = click(&mut a, Click::Key(KeyCode::Char('u')));
                assert_eq!((effects, a.message()), (vec![Effect::PutAside("battery", Some(vec![]))], None));
            }
        }
    }

    #[test]
    fn the_keys_are_all_shown_in_the_smallest_window() {
        for (lang, last) in [
            (En, "Hold Shift to select text with the mouse"),
            (Id, "Tahan Shift untuk menyeleksi teks dengan mouse"),
        ] {
            for (w, h) in WINDOWS {
                let mut a = with_checks(app(lang), checks());
                key(&mut a, KeyCode::Char('?'));
                let shown = lines(&render(&mut a, w, h)).join("\n");
                for text in ["PgUp PgDn", "Home End", "Shift+Tab", lang.t("quit", "keluar"), last, "╰", "╭"]
                {
                    assert!(shown.contains(text), "{w}x{h}: {text}\n{shown}");
                }
                assert!(!shown.contains('…'), "{w}x{h}\n{shown}");
            }
        }
    }

    #[test]
    fn a_message_without_end_leaves_the_rest_of_the_window_alone() {
        let mut a = with_checks(app(En), checks());
        a.on_event(Event::TerminalDone("sudo x".into(), Err("much too long ".repeat(200))));
        let page = lines(&render(&mut a, 60, 16));
        assert!(page[0].contains("Health") && page[2].contains("things need"), "{page:#?}");
        assert!(page[15].ends_with("q quit"), "{page:#?}");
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
