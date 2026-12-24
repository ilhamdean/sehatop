//! The History page: what changed, line by line, and what happened when. Everything about the
//! selected line, with a chart, stands in the pane beside the list. In a narrow window it is below
//! the list, or a page of its own when there is no room for that either.

use ratatui::crossterm::event::KeyCode;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};

use super::canvas::{Canvas, TEXT_WIDTH};
use super::chart;
use super::drawn::{Click, View};
use super::hint::Hint;
use super::layout::Layout;
use super::scroll::List;
use super::selection::Selection;
use super::sheet::{self, Sheet};
use super::text::{width, wrap};
use crate::history::{self, Trend, Verdict};
use crate::lang::Lang;

/// Blank rows between the lines go before the latest notes are fewer than this.
const LEAST_NOTES: usize = 3;
/// Everything about a line has room below the list from this height on: the name, a sentence and the
/// chart.
const LEAST_BELOW: u16 = 2 + chart::LEAST_HEIGHT;
/// From here on the chart there is large enough to share the rest with the notes, and from here on
/// only the notes grow.
const ROOMY_BELOW: u16 = 13;
const MOST_BELOW: u16 = 20;

#[derive(Debug, Clone, Default)]
pub struct HistoryPage {
    trends: Vec<Trend>,
    headline: String,
    notes: Vec<(String, String)>,
    selected: Selection,
    /// The selected line is open as a page of its own. Counts only where there is no room for it
    /// beside or below the list.
    open: bool,
    /// All notes, when they are open.
    all_notes: Option<Sheet>,
}

/// Where the parts of the page are.
struct Places {
    list: Rect,
    /// From one line of the list to the next: 2 with a blank row between them.
    step: u16,
    notes: Rect,
    /// Everything about the selected line. `None`: only as a page of its own.
    line: Option<Rect>,
}

/// These rows of an area.
fn rows(area: Rect, from: u16, height: u16) -> Rect {
    Rect { y: area.y + from, height, ..area }.intersection(area)
}

/// Columns of the list, as wide as its texts.
struct Columns {
    before: u16,
    now: u16,
    /// The changes end here.
    change: u16,
    /// The day of the earlier value, where the pane doesn't say it.
    day: Option<u16>,
}

impl Columns {
    fn new(trends: &[Trend], room: u16, lang: Lang, beside_a_pane: bool) -> Columns {
        let widest = |text: &dyn Fn(&Trend) -> usize| trends.iter().map(text).max().unwrap_or(0) as u16;
        let compared = |t: &Trend| t.before.is_some() && t.now.is_some();
        let value = |text: &Option<String>| text.as_deref().map_or(0, width);
        let name = widest(&|t| width(t.name));
        let before = widest(&|t| if compared(t) { value(&t.before) } else { 0 });
        let now = before + 3;
        let rest = widest(&|t| {
            let first = if compared(t) { usize::from(now) } else { 0 };
            first + value(if compared(t) { &t.now } else { latest(t) }) + 1 + width(&t.change)
        });
        let day = widest(&|t| day(t, lang).map_or(0, |day| width(&day) + 3));
        let day = if beside_a_pane || name + rest + day + 2 > room { 0 } else { day };
        // What is left goes between the columns, but not so much that the eye loses the line.
        let free = room.saturating_sub(name + rest + day);
        let gap = (free / 2).clamp(1, 8);
        let before = name + gap;
        let change = (before + rest + (free - gap.min(free)).min(8)).min(room);
        Columns { before, now: before + now, change, day: (day > 0).then_some(change + 3) }
    }
}

/// The last value that is known.
fn latest(trend: &Trend) -> &Option<String> {
    if trend.now.is_some() { &trend.now } else { &trend.before }
}

fn day(trend: &Trend, lang: Lang) -> Option<String> {
    let day = trend.day.as_ref()?;
    Some(match trend.now {
        Some(_) => lang.t(format!("since {day}"), format!("sejak {day}")),
        None => lang.t(format!("on {day}"), day.clone()),
    })
}

impl HistoryPage {
    pub fn set(&mut self, trends: Vec<Trend>, headline: String, notes: Vec<(String, String)>) {
        (self.trends, self.headline, self.notes) = (trends, headline, notes);
        self.selected.follow(&self.ids());
    }

    fn ids(&self) -> Vec<&'static str> {
        self.trends.iter().map(|t| t.topic.id()).collect()
    }

    fn selected(&self) -> Option<&Trend> {
        self.trends.get(self.selected.index(&self.ids()))
    }

    /// The first lines of the page and their style: what changed, or when there will be something.
    fn head(&self, room: u16, lang: Lang) -> Vec<(String, bool)> {
        let room = room.min(TEXT_WIDTH).into();
        let mut head: Vec<_> = wrap(&self.headline, room).into_iter().map(|line| (line, true)).collect();
        if history::is_first_day(&self.trends) {
            let text = lang.t(
                "Every day you open sehatop, it saves a few numbers. From tomorrow on you see here what \
                 changed.",
                "Setiap hari kamu buka sehatop, beberapa angka disimpan. Mulai besok kelihatan di sini apa \
                 yang berubah.",
            );
            head.extend(wrap(text, room).into_iter().map(|line| (line, false)));
        }
        head
    }

    fn places(&self, layout: &Layout, lang: Lang) -> Places {
        let area = layout.list();
        let head = self.head(area.width, lang).len() as u16 + 1;
        let lines = self.trends.len() as u16;
        let notes = self.notes.len().min(LEAST_NOTES) as u16;
        if let Some(split) = layout.split {
            // Two blank rows and the title of the notes.
            let step = if head + 2 * lines + 2 + notes <= area.height { 2 } else { 1 };
            let list = head + step * lines;
            return Places {
                list: rows(area, 0, list),
                step,
                notes: rows(area, list + 1, area.height),
                line: Some(split.pane),
            };
        }
        let list = head + lines;
        let below = area.height.saturating_sub(list + 1);
        let line = match below.checked_sub(notes + 2) {
            _ if self.trends.is_empty() || below < LEAST_BELOW => 0,
            Some(rest) if rest >= ROOMY_BELOW => rest.min(MOST_BELOW),
            _ => below,
        };
        let after = if line > 0 { list + 1 + line + 1 } else { list + 1 };
        Places {
            list: rows(area, 0, list),
            step: 1,
            notes: rows(area, after, area.height),
            line: (line > 0).then(|| rows(area, list + 1, line)),
        }
    }

    /// The lines of the list, for moving through them.
    fn list(&self, places: &Places, head: u16) -> List {
        let step = usize::from(places.step);
        let lines = (0..self.trends.len()).map(|i| i * step..i * step + 1).collect();
        let total = (self.trends.len() * step).saturating_sub(step - 1);
        List::within(places.list.height.saturating_sub(head).into(), total, lines)
    }

    fn list_in(&self, layout: &Layout, lang: Lang) -> List {
        self.list(&self.places(layout, lang), self.head(layout.list().width, lang).len() as u16 + 1)
    }

    /// The selected line has the whole page.
    fn is_open(&self, layout: &Layout, lang: Lang) -> bool {
        self.open && !self.trends.is_empty() && self.places(layout, lang).line.is_none()
    }

    // ---------------------------------------------------------- keys and mouse

    pub fn on_key(&mut self, code: KeyCode, lang: Lang, layout: &Layout) {
        let back = matches!(code, KeyCode::Esc | KeyCode::Left);
        match (&mut self.all_notes, code) {
            (Some(_), _) if back => self.all_notes = None,
            (Some(sheet), _) => sheet.on_key(code, layout.pane()),
            _ if back => self.open = false,
            (_, KeyCode::Enter | KeyCode::Right) => {
                let shown = self.places(layout, lang).line.is_some() || self.open || self.trends.is_empty();
                match code {
                    _ if !shown => self.open_line(),
                    KeyCode::Enter => self.open_notes(lang),
                    // Right goes into the line, and there is no further in.
                    _ => {}
                }
            }
            _ => {
                let (ids, list) = (self.ids(), self.list_in(layout, lang));
                self.selected.go(&ids, list.step(code, self.selected.at(&ids)));
            }
        }
    }

    fn open_line(&mut self) {
        self.selected.pin(&self.ids());
        self.open = true;
    }

    pub fn open_notes(&mut self, lang: Lang) {
        let title = lang.t("All notes", "Semua catatan").into();
        let none = lang.t(
            "Nothing here yet. Load tests, disk tests and checks of the SSD will be listed here.",
            "Belum ada apa-apa. Nanti tes beban, tes disk, dan cek SSD dicatat di sini.",
        );
        self.all_notes = Some(Sheet::notes(title, &self.notes, none));
    }

    /// Beside or above its details a click selects the line, otherwise it opens it.
    pub fn select(&mut self, index: usize, lang: Lang, layout: &Layout) {
        let (ids, list) = (self.ids(), self.list_in(layout, lang));
        self.selected.go(&ids, list.pick(self.selected.at(&ids), index));
        self.all_notes = None;
        if self.places(layout, lang).line.is_none() {
            self.open_line();
        }
    }

    pub fn scroll(&mut self, rows: isize, view: View, lang: Lang, layout: &Layout) {
        match (&mut self.all_notes, view) {
            (Some(sheet), View::Pane) => sheet.scroll(rows, layout.pane()),
            (_, View::List) => {
                let (ids, list) = (self.ids(), self.list_in(layout, lang));
                self.selected.go(&ids, list.scroll(self.selected.at(&ids), rows));
            }
            _ => {}
        }
    }

    pub fn hints(&self, lang: Lang, layout: &Layout) -> Vec<Hint> {
        if let Some(sheet) = &self.all_notes {
            return sheet.hints(lang, layout.pane());
        }
        let open = self.is_open(layout, lang);
        let mut hints = Vec::new();
        if self.trends.len() > 1 {
            hints.push(Hint::arrows(lang.t("select", "pilih")));
        }
        if !open && !self.trends.is_empty() && self.places(layout, lang).line.is_none() {
            hints.push(Hint::new("Enter", KeyCode::Enter, lang.t("open", "buka")));
        } else {
            hints.push(Hint::new("Enter", KeyCode::Enter, lang.t("all notes", "catatan")));
        }
        hints.extend(open.then(|| Hint::back(lang)));
        hints.push(Hint::next_page(lang));
        hints
    }

    // ---------------------------------------------------------------- drawing

    /// Draw the whole page into the window.
    pub fn draw(&self, layout: &Layout, c: &mut Canvas) {
        let beside_a_pane = layout.split.is_some();
        if !beside_a_pane && (self.all_notes.is_some() || self.is_open(layout, c.lang)) {
            return self.draw_details(&mut c.part(layout.page), false);
        }
        let places = self.places(layout, c.lang);
        self.draw_list(&mut c.part(places.list), &places, beside_a_pane);
        self.draw_latest(&mut c.part(places.notes));
        if let Some(split) = &layout.split {
            self.draw_details(&mut c.pane(split), false);
        } else if let Some(area) = places.line {
            self.draw_details(&mut c.part(area), true);
        }
    }

    fn draw_list(&self, c: &mut Canvas, places: &Places, beside_a_pane: bool) {
        c.wheel(View::List);
        let head = self.head(c.width(), c.lang);
        for (y, (line, strong)) in (0..).zip(&head) {
            let strong = if *strong { Style::new().add_modifier(Modifier::BOLD) } else { c.theme.muted() };
            c.put(0, y, line, strong);
        }
        let top = head.len() as u16 + 1;
        let at = self.selected.at(&self.ids());
        let list = self.list(places, top);
        let (first, end) = (list.first(at) as u16, top + list.height() as u16);
        c.more(0, end, list.below(at));
        let columns = Columns::new(&self.trends, c.width(), c.lang, beside_a_pane);
        for (i, trend) in self.trends.iter().enumerate() {
            let Some(y) = (top + i as u16 * places.step).checked_sub(first).filter(|y| *y >= top) else {
                continue;
            };
            if y >= end {
                break;
            }
            draw_line(c, y, trend, &columns, i == at.line);
            if i == at.line {
                c.select(y, 1, self.all_notes.is_none());
            }
            c.click_lines(y, 1, Click::Line(i));
        }
    }

    /// The latest notes, as many as fit. Each has one row and says only the main thing if there is
    /// no room for more.
    fn draw_latest(&self, c: &mut Canvas) {
        // A title alone would only take space.
        if self.notes.is_empty() || c.height() < 2 {
            return;
        }
        c.title(0, c.lang.t("What happened", "Yang sudah terjadi"));
        // A day with its year needs more room, but only where it is in view.
        let shown = &self.notes[..self.notes.len().min(usize::from(c.height()) - 1)];
        let start = sheet::column(shown, sheet::AFTER_DAY);
        let room = usize::from(c.width() - start);
        for (y, (day, text)) in (1..).zip(shown) {
            c.put(0, y, day, c.theme.muted());
            let short = text.split(", ").next().unwrap_or(text);
            c.put_fit(start, y, if width(text) <= room { text } else { short }, c.width(), Style::new());
            c.click_lines(y, 1, Click::Notes);
        }
    }

    /// What stands in the pane, below the list or on a page: all notes, or the selected line. Right
    /// below the list the change isn't told again.
    fn draw_details(&self, c: &mut Canvas, below_the_list: bool) {
        c.wheel(View::Pane);
        if let Some(sheet) = &self.all_notes {
            return sheet.draw(c);
        }
        let Some(trend) = self.selected() else { return };
        let warn = trend.alarming || trend.verdict == Verdict::Worse;
        let value = if warn { c.theme.yellow() } else { Style::new() }.add_modifier(Modifier::BOLD);
        c.headline(trend.name, Style::new(), latest(trend).as_deref().unwrap_or_default(), value);
        let room = c.width().min(TEXT_WIDTH).into();
        let mut y = 1;
        let about = &trend.about[usize::from(below_the_list)..];
        for line in about.iter().flat_map(|sentence| wrap(sentence, room)) {
            c.put(0, y, &line, c.theme.muted());
            y += 1;
        }
        if !chart::bars(c, y, c.height(), &trend.chart) {
            for (y, line) in (y + 1..).zip(wrap(trend.chart.wait, room)) {
                c.put(0, y, &line, c.theme.muted());
            }
        }
    }
}

fn draw_line(c: &mut Canvas, y: u16, trend: &Trend, at: &Columns, selected: bool) {
    let (muted, bold) = (c.theme.muted(), Style::new().add_modifier(Modifier::BOLD));
    c.put_fit(0, y, trend.name, at.before - 1, if selected { bold } else { Style::new() });
    let value = |text: &Option<String>| text.clone().unwrap_or_default();
    if trend.before.is_some() && trend.now.is_some() {
        c.put(at.before, y, &value(&trend.before), muted);
        c.put(at.now - 2, y, "→", muted);
        c.put(at.now, y, &value(&trend.now), bold);
    } else {
        c.put(at.before, y, &value(latest(trend)), bold);
    }
    // Bold as well, for those who see no colours.
    let style = match trend.verdict {
        Verdict::Worse => c.theme.yellow().add_modifier(Modifier::BOLD),
        Verdict::Better => c.theme.green().add_modifier(Modifier::BOLD),
        Verdict::Normal => muted,
    };
    c.put_right(at.change, y, &trend.change, style);
    if let (Some(x), Some(day)) = (at.day, day(trend, c.lang)) {
        c.put(x, y, &day, muted);
    }
}

#[cfg(test)]
mod tests {
    use super::super::app::App;
    use super::super::fixtures::{
        app, click, footer, key, keys, lines, more, mouse, notes, page, pane, render, screen, trends,
        trends_in,
    };
    use super::super::theme::Theme;
    use super::*;
    use crate::history::Topic;
    use crate::lang::Lang::{En, Id};
    use ratatui::crossterm::event::MouseEventKind;
    use ratatui::style::Color;

    /// The page with these lines and notes.
    fn opened_with(lang: Lang, trends: Vec<Trend>, notes: Vec<(String, String)>) -> App {
        let mut a = app(lang);
        let headline = history::headline(&trends, lang);
        a.set_history(trends, headline, notes);
        key(&mut a, KeyCode::BackTab);
        a
    }

    fn opened(lang: Lang) -> App {
        opened_with(lang, trends_in(lang), notes())
    }

    fn many_notes() -> Vec<(String, String)> {
        (1..=40).rev().map(|i| (format!("{i} Dec"), format!("Note number {i}"))).collect()
    }

    /// Every size that has another arrangement.
    const WINDOWS: [(u16, u16); 9] =
        [(60, 16), (80, 24), (99, 34), (99, 60), (100, 16), (100, 24), (100, 28), (113, 33), (200, 50)];

    #[test]
    fn the_wide_window_looks_like_the_design() {
        assert_eq!(
            screen(opened(En), 113, 33),
            "

    Health     Clean up     History                                                        ASUS TUF Gaming F15


    Disk use is up since 10 Dec                    Disk used                                             76%
                                                   Up 14 points since 10 Dec.
  ▌ Disk used          62%   → 76%       +14       Above 80% it gets tight.

    Battery capacity   55.7% → 55.7%    same
                                                   100%
    SSD wear           23%      checked once
                                                         ╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌  80%
    Heat under load    95°C      tested once                                                   ▁▁ ▃▃ ▅▅
                                                                                   ▂▂ ▁▁ ▄▄ ▆▆ ██ ██ ██
                                                              ▅▅ ▄▄ ▃▃ ▄▄ ▇▇ ▅▅ ██ ██ ██ ██ ██ ██ ██ ██
    What happened                                             ██ ██ ██ ██ ██ ██ ██ ██ ██ ██ ██ ██ ██ ██
    12 Dec  Load test stopped early                 50%       ██ ██ ██ ██ ██ ██ ██ ██ ██ ██ ██ ██ ██ ██
    9 Dec   Load test reached 95°C                            ██ ██ ██ ██ ██ ██ ██ ██ ██ ██ ██ ██ ██ ██
    8 Dec   SSD check: 23% worn                               ██ ██ ██ ██ ██ ██ ██ ██ ██ ██ ██ ██ ██ ██
    7 Dec   Disk test                                         ██ ██ ██ ██ ██ ██ ██ ██ ██ ██ ██ ██ ██ ██
                                                              ██ ██ ██ ██ ██ ██ ██ ██ ██ ██ ██ ██ ██ ██
                                                              ██ ██ ██ ██ ██ ██ ██ ██ ██ ██ ██ ██ ██ ██
                                                     0%       ██ ██ ██ ██ ██ ██ ██ ██ ██ ██ ██ ██ ██ ██
                                                         ──────────────────────────────────────────────
                                                           9 Dec       13    15    17    19    21    23






    ↑↓ select    Enter all notes    Tab next page    ? all keys    q quit

"
        );
    }

    #[test]
    fn a_narrow_window_has_the_chart_below_the_list() {
        assert_eq!(
            screen(opened(En), 80, 24),
            "

    Health     Clean up     History                       ASUS TUF Gaming F15

    Disk use is up since 10 Dec

  ▌ Disk used               62%   → 76%            +14   since 10 Dec
    Battery capacity        55.7% → 55.7%         same   since 10 Dec
    SSD wear                23%           checked once   on 8 Dec
    Heat under load         95°C           tested once   on 9 Dec

    Disk used                                                             76%
    Above 80% it gets tight.

    100%
          ╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌  80%
                 ▆▆▆ ▅▅▅ ▅▅▅ ▅▅▅ ▆▆▆ ▆▆▆ ▇▇▇ ███ ▇▇▇ ███ ███ ███ ███ ███
     50%         ███ ███ ███ ███ ███ ███ ███ ███ ███ ███ ███ ███ ███ ███
                 ███ ███ ███ ███ ███ ███ ███ ███ ███ ███ ███ ███ ███ ███
      0%         ███ ███ ███ ███ ███ ███ ███ ███ ███ ███ ███ ███ ███ ███
          ──────────────────────────────────────────────────────────────
             9 Dec   11      13      15      17      19      21      23

    ↑↓ select    Enter all notes    Tab next page    ? all keys    q quit

"
        );
        // A taller one has room for the latest notes, too.
        let tall = page(&mut opened(En), 80, 34);
        let at = tall.iter().position(|l| l == "What happened").unwrap();
        assert!(
            tall[at + 1].starts_with("12 Dec  Load test stopped early") && tall.len() >= at + 4,
            "{tall:#?}"
        );
    }

    #[test]
    fn the_smallest_window_opens_the_line_and_then_the_notes() {
        let mut a = opened(En);
        let list = page(&mut a, 60, 16);
        assert_eq!(list[2], "Disk used         62%   → 76%      +14   since 10 Dec");
        assert_eq!(list[4], "SSD wear          23%     checked once   on 8 Dec");
        assert_eq!(
            (list[7].as_str(), list[8].as_str()),
            ("What happened", "12 Dec  Load test stopped early")
        );
        assert_eq!(footer(&mut a, 60, 16), "↑↓ select    Enter open    ? all keys    q quit");

        key(&mut a, KeyCode::Enter);
        let line = page(&mut a, 60, 16);
        assert!(line[0].starts_with("Disk used  ") && line[0].ends_with("76%"));
        assert_eq!(
            (line[1].as_str(), line[2].as_str()),
            ("Up 14 points since 10 Dec.", "Above 80% it gets tight.")
        );
        assert!(line[11].ends_with("  23") && line[11].contains(" Dec  "), "{line:#?}");
        assert_eq!(footer(&mut a, 60, 16), "Enter all notes    Esc back    ? all keys    q quit");
        // The other lines are one key away.
        key(&mut a, KeyCode::Down);
        assert!(page(&mut a, 60, 16)[0].starts_with("Battery capacity"));

        // The line is open, so there is no further in. The notes have their own key.
        key(&mut a, KeyCode::Right);
        assert!(page(&mut a, 60, 16)[0].starts_with("Battery capacity"));
        key(&mut a, KeyCode::Enter);
        assert_eq!(page(&mut a, 60, 16)[0], "All notes");
        key(&mut a, KeyCode::Left);
        assert!(page(&mut a, 60, 16)[0].starts_with("Battery capacity"));
        key(&mut a, KeyCode::Left);
        assert_eq!(page(&mut a, 60, 16)[0], list[0]);
        // The way back is told in both languages.
        let mut a = opened(Id);
        a.resize(60, 16);
        key(&mut a, KeyCode::Enter);
        assert!(footer(&mut a, 60, 16).contains("Esc kembali"));
    }

    #[test]
    fn only_enter_opens_the_notes_beside_the_pane() {
        let mut a = opened(En);
        a.resize(113, 33);
        let before = pane(&mut a, 113, 33);
        key(&mut a, KeyCode::Right);
        assert_eq!(pane(&mut a, 113, 33), before);
        key(&mut a, KeyCode::Enter);
        assert_eq!(pane(&mut a, 113, 33)[0], "All notes");
    }

    #[test]
    fn the_notes_make_room_for_a_year() {
        let old = |day: &str| (day.to_string(), "Disk test: reads 1,995 MB/s, writes 5 MB/s".to_string());
        let mut a = opened_with(En, trends(), vec![old("9 Dec"), old("31 Dec 2025")]);
        for (w, h) in [(60, 16), (99, 34), (100, 16), (113, 33)] {
            let shown = page(&mut a, w, h);
            let at = shown.iter().position(|l| l == "What happened").unwrap();
            assert!(shown[at + 1].starts_with("9 Dec        Disk test"), "{shown:#?}");
            assert!(shown[at + 2].starts_with("31 Dec 2025  Disk test"), "{shown:#?}");
        }
        a.resize(113, 33);
        key(&mut a, KeyCode::Enter);
        assert!(pane(&mut a, 113, 33)[3].starts_with("31 Dec 2025  Disk test: reads 1,995 MB/s, writes"));

        // The latest ones keep their room as long as no year is among them.
        let many = [many_notes(), vec![old("31 Dec 2025")]].concat();
        let mut a = opened_with(En, trends(), many);
        assert!(page(&mut a, 100, 16).last().unwrap().contains(" Dec  Note number"));
    }

    #[test]
    fn an_open_line_survives_a_change_of_the_window() {
        let mut a = opened(En);
        a.resize(60, 16);
        key(&mut a, KeyCode::Down);
        key(&mut a, KeyCode::Enter);
        let open = page(&mut a, 60, 16);
        assert!(pane(&mut a, 113, 33)[0].starts_with("Battery capacity"));
        assert_eq!(page(&mut a, 113, 33)[0], "Disk use is up since 10 Dec");
        // Enter does what the footer says, wherever the line is open already.
        assert!(footer(&mut a, 113, 33).contains("Enter all notes"));
        assert_eq!(page(&mut a, 60, 16), open);
    }

    #[test]
    fn at_least_three_notes_stand_beside_the_pane() {
        for lang in [En, Id] {
            for (w, h) in WINDOWS.into_iter().filter(|(w, _)| *w >= 100) {
                let mut a = opened_with(lang, trends_in(lang), many_notes());
                let shown = page(&mut a, w, h);
                let count = shown.iter().filter(|l| l.contains("Note number")).count();
                assert!(count >= 3, "{w}x{h}: {shown:#?}");
                assert!(shown.last().unwrap().contains("Note number"), "as many as fit");
                // Blank rows between the lines go first.
                assert_eq!(shown[3].is_empty(), h >= 24, "{w}x{h}: {shown:#?}");
            }
        }
    }

    #[test]
    fn a_note_without_room_says_only_the_main_thing() {
        let long = ("24 Dec".to_string(), "Disk test: reads 1,995 MB/s, writes 1,542 MB/s".to_string());
        let mut a = opened_with(En, trends(), vec![long]);
        let shown =
            |a: &mut App, w, h| page(a, w, h).iter().any(|l| l == "24 Dec  Disk test: reads 1,995 MB/s");
        assert!(shown(&mut a, 100, 28) && !shown(&mut a, 99, 34));
        key(&mut a, KeyCode::Enter);
        assert_eq!(pane(&mut a, 113, 33)[2], "24 Dec  Disk test: reads 1,995 MB/s, writes 1,542 MB/s");
    }

    #[test]
    fn all_notes_open_in_the_pane_and_scroll() {
        let mut a = opened_with(En, trends(), many_notes());
        let list = page(&mut a, 113, 33);
        let line = pane(&mut a, 113, 33);
        key(&mut a, KeyCode::Enter);
        let shown = pane(&mut a, 113, 33);
        assert_eq!((shown[0].as_str(), shown[2].as_str()), ("All notes", "40 Dec  Note number 40"));
        assert_eq!(page(&mut a, 113, 33), list, "the list stays");
        assert_eq!(more(&shown), Some(18));
        assert_eq!(footer(&mut a, 113, 33), "↑↓ scroll    Esc back    Tab next page    ? all keys    q quit");
        // The blue mark is where the keys act.
        assert_eq!(render(&mut a, 113, 33)[(2, 6)].symbol(), " ");

        keys(&mut a, KeyCode::Down, 60);
        let last = |a: &mut App| pane(a, 113, 33).into_iter().rfind(|l| l.contains("Note")).unwrap();
        assert_eq!((last(&mut a).as_str(), more(&pane(&mut a, 113, 33))), ("1 Dec   Note number 1", None));
        mouse(&mut a, MouseEventKind::ScrollUp, (60, 10));
        assert_eq!((last(&mut a).as_str(), more(&pane(&mut a, 113, 33))), ("4 Dec   Note number 4", Some(3)));
        mouse(&mut a, MouseEventKind::ScrollUp, (10, 10));
        assert_eq!(last(&mut a), "4 Dec   Note number 4", "that was the list");
        key(&mut a, KeyCode::Esc);
        assert_eq!(pane(&mut a, 113, 33), line);
        assert_eq!(render(&mut a, 113, 33)[(2, 6)].symbol(), "▌");
    }

    #[test]
    fn a_click_on_a_note_opens_all_and_one_on_a_line_shows_that_line() {
        for (w, h) in [(60, 16), (113, 33)] {
            let mut a = opened(En);
            a.resize(w, h);
            click(&mut a, Click::Notes);
            assert_eq!(pane(&mut a, w, h)[0], "All notes");
            if w >= 100 {
                click(&mut a, Click::Line(1));
            } else {
                key(&mut a, KeyCode::Esc);
                click(&mut a, Click::Line(1));
            }
            assert!(pane(&mut a, w, h)[0].starts_with("Battery capacity"), "{w}x{h}");
        }
    }

    /// Everything the chart needs, for every line.
    fn full_trends(lang: Lang) -> Vec<Trend> {
        let mut all = trends_in(lang);
        let days: Vec<_> = all[0].chart.bars.iter().rev().take(4).rev().map(|(day, _)| *day).collect();
        for (trend, values) in all[2..].iter_mut().zip([[21., 22., 23., 25.], [95., 97., 84., 95.]]) {
            trend.chart.bars = days.iter().copied().zip(values.map(Some)).collect();
        }
        all
    }

    #[test]
    fn the_chart_stands_still_from_line_to_line() {
        for lang in [En, Id] {
            for (w, h) in WINDOWS {
                let mut a = opened_with(lang, full_trends(lang), notes());
                a.resize(w, h);
                if w == 60 {
                    key(&mut a, KeyCode::Enter);
                }
                let mut places = Vec::new();
                for _ in 0..4 {
                    let shown = lines(&render(&mut a, w, h));
                    let axis =
                        shown.iter().position(|l| l.contains("───")).unwrap_or_else(|| panic!("{shown:#?}"));
                    places.push((axis, shown[axis].chars().count()));
                    key(&mut a, KeyCode::Down);
                }
                assert!(places.iter().all(|place| *place == places[0]), "{w}x{h}: {places:?}");
            }
        }
    }

    #[test]
    fn the_newest_bar_is_bright_and_days_without_a_reading_are_gaps() {
        let mut a = opened(En);
        // The pane starts at column 50 and its bars 6 further on; 15 days end at column 101.
        let buffer = render(&mut a, 113, 33);
        let bar = |x: u16| (buffer[(x, 20)].fg, buffer[(x, 20)].modifier.contains(Modifier::DIM));
        assert_eq!((buffer[(99, 20)].symbol(), bar(99)), ("█", (Color::Blue, true)));
        assert_eq!((buffer[(102, 20)].symbol(), bar(102)), ("█", (Color::Blue, false)));

        key(&mut a, KeyCode::Down);
        let shown = pane(&mut a, 113, 33);
        // 9 and 12 December are blank, although the days have their place.
        assert_eq!(shown[16].chars().skip(6).take(18).collect::<String>(), "     ██ ██    ██ █");
        assert!(shown[20].starts_with("        9 Dec       13    15"), "{shown:#?}");
    }

    #[test]
    fn without_colours_the_newest_bar_and_the_limit_have_their_own_shapes() {
        let mut a = opened(En);
        a.theme = Theme::COLOURLESS;
        let shown = pane(&mut a, 113, 33);
        assert!(shown[17].ends_with("▒▒ ▒▒ ▒▒ ██"), "{shown:#?}");
        assert!(shown.iter().any(|l| l.contains("╌╌╌╌╌") && l.ends_with("  80%")));
        // What matters is bold, because yellow and green are gone.
        let buffer = render(&mut a, 113, 33);
        let bold = |x, y| buffer[(x, y)].modifier.contains(Modifier::BOLD);
        assert!(bold(42, 6) && !bold(42, 8));
    }

    #[test]
    fn only_a_change_that_matters_has_a_colour() {
        let mut all = trends();
        all[1].verdict = Verdict::Better;
        all[1].change = "+9".into();
        let mut a = opened_with(En, all, notes());
        key(&mut a, KeyCode::End);
        let buffer = render(&mut a, 113, 33);
        let colour = |y| buffer[(42, y)].fg;
        assert_eq!([6, 8].map(colour), [Color::Yellow, Color::Green]);
        assert!(matches!(colour(10), Color::Rgb(..)));
    }

    #[test]
    fn one_or_two_readings_are_no_chart_but_a_sentence() {
        let mut a = opened(En);
        keys(&mut a, KeyCode::Down, 2);
        for (w, h) in WINDOWS.into_iter().filter(|(w, _)| *w > 60) {
            let shown = pane(&mut a, w, h).join(" ");
            assert!(
                shown.contains("A chart appears here after three checks of the SSD."),
                "{w}x{h}: {shown}"
            );
            assert!(!shown.contains("───"));
        }
    }

    #[test]
    fn the_first_visit_says_what_will_be_here() {
        for (lang, when) in [(En, "From tomorrow on"), (Id, "Mulai besok")] {
            let today = history::trends(&[], &crate::model::sample(), lang);
            for trends in [Vec::new(), today] {
                let count = trends.len();
                let mut a = opened_with(lang, trends, Vec::new());
                for (w, h) in WINDOWS {
                    let shown = page(&mut a, w, h);
                    assert!(shown.join(" ").contains(when), "{w}x{h}: {shown:#?}");
                    assert_eq!(
                        shown[0],
                        lang.t("Nothing to compare yet", "Belum ada yang bisa dibandingkan")
                    );
                    let first =
                        shown.iter().filter(|l| l.ends_with(lang.t("first day", "hari pertama"))).count();
                    assert_eq!(first, count, "{w}x{h}: {shown:#?}");
                    assert!(!shown.iter().any(|l| l == lang.t("What happened", "Yang sudah terjadi")));
                }
                // All notes say what they are for as long as there are none.
                a.resize(113, 33);
                key(&mut a, KeyCode::Enter);
                let shown = pane(&mut a, 113, 33);
                assert!(shown[2].starts_with(lang.t("Nothing here yet. Load", "Belum ada apa-apa. Nanti")));
            }
        }
    }

    #[test]
    fn nothing_is_cut_and_no_column_touches_the_next() {
        for lang in [En, Id] {
            let mut wide = trends_in(lang);
            for trend in &mut wide {
                trend.before = Some("55.7%".into());
                trend.now = Some("100°C".into());
                trend.change = lang.t("same", "sama").into();
            }
            for all in [trends_in(lang), full_trends(lang), wide] {
                for (w, h) in WINDOWS {
                    let mut a = opened_with(lang, all.clone(), notes());
                    for _ in 0..4 {
                        let shown = lines(&render(&mut a, w, h)).join("\n");
                        assert!(!shown.contains('…'), "{w}x{h}\n{shown}");
                        for (line, trend) in page(&mut a, w, h)[2..].iter().zip(&all).filter(|_| h < 24) {
                            let words = format!(" {} ", line.replace(" → ", "  "));
                            for text in [Some(&trend.change), trend.now.as_ref(), trend.before.as_ref()] {
                                assert!(text.is_none_or(|t| words.contains(&format!(" {t} "))), "{words}");
                            }
                        }
                        key(&mut a, KeyCode::Down);
                    }
                }
            }
        }
    }

    #[test]
    fn the_selection_stays_on_its_line_while_others_arrive() {
        let all = trends();
        let mut a = opened_with(En, all[2..].to_vec(), notes());
        key(&mut a, KeyCode::Down);
        a.set_history(all, String::new(), notes());
        assert_eq!(a.history.selected().unwrap().topic, Topic::Heat);
        assert!(pane(&mut a, 113, 33)[0].starts_with("Heat under load"));
    }
}
