//! The History page: then and now, a chart of the selected line, and the latest notes.

use ratatui::crossterm::event::KeyCode;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};

use super::canvas::Canvas;
use super::chart::{self, CHART_ROWS};
use super::drawn::{Click, View};
use super::hint::Hint;
use super::scroll::{At, List};
use super::sheet::{NOTE, Sheet};
use crate::history::Trend;
use crate::lang::Lang;

/// Header of the table; the lines follow below it.
const TOP: u16 = 2;
/// Notes shown on the page itself.
const LATEST: usize = 3;

#[derive(Debug, Clone, Default)]
pub struct HistoryPage {
    trends: Vec<Trend>,
    headline: String,
    notes: Vec<(String, String)>,
    at: At,
    /// The page with all notes, when it is open.
    all_notes: Option<Sheet>,
}

/// Columns of the table. Narrow windows move them together, very narrow ones lose the day.
struct Columns {
    before: u16,
    day: Option<u16>,
    now: u16,
    change: u16,
}

impl Columns {
    fn new(width: u16) -> Columns {
        match width {
            86.. => Columns { before: 27, day: Some(35), now: 49, change: 65 },
            71.. => Columns { before: 24, day: Some(32), now: 41, change: 51 },
            // One blank after the longest name, or the last column would be cut.
            _ => Columns { before: 23, day: None, now: 30, change: 37 },
        }
    }
}

impl HistoryPage {
    pub fn set(&mut self, trends: Vec<Trend>, headline: String, notes: Vec<(String, String)>) {
        self.at.line = self.at.line.min(trends.len().saturating_sub(1));
        (self.trends, self.headline, self.notes) = (trends, headline, notes);
    }

    pub fn on_key(&mut self, code: KeyCode, lang: Lang, area: Rect) {
        if let Some(sheet) = &mut self.all_notes {
            if matches!(code, KeyCode::Esc | KeyCode::Left) {
                self.all_notes = None;
            } else {
                sheet.on_key(code, area);
            }
        } else if matches!(code, KeyCode::Enter | KeyCode::Right) {
            if !self.notes.is_empty() {
                self.all_notes = Some(Sheet::notes(notes_title(lang).into(), &self.notes));
            }
        } else {
            self.at = self.table(area.height).step(code, self.at);
        }
    }

    pub fn select(&mut self, index: usize, area: Rect) {
        self.at = self.table(area.height).pick(self.at, index);
    }

    pub fn scroll(&mut self, rows: isize, area: Rect) {
        match &mut self.all_notes {
            Some(sheet) => sheet.scroll(rows, area),
            None => self.at = self.table(area.height).scroll(self.at, rows),
        }
    }

    pub fn hints(&self, lang: Lang, area: Rect) -> Vec<Hint> {
        if let Some(sheet) = &self.all_notes {
            return sheet.hints(lang, area);
        }
        let mut hints = Vec::new();
        if !self.trends.is_empty() {
            hints.push(Hint::arrows(lang.t("select", "pilih")));
        }
        if !self.notes.is_empty() {
            hints.push(Hint::new("Enter", KeyCode::Enter, lang.t("all notes", "semua catatan")));
        }
        hints.push(Hint::next_page(lang));
        hints
    }

    pub fn draw(&self, c: &mut Canvas) {
        c.wheel(View::List);
        if let Some(sheet) = &self.all_notes {
            return sheet.draw(c);
        }
        let end = c.height();
        let mut y = TOP;
        if self.trends.is_empty() {
            let text = c.lang.t(
                "Numbers appear here after the first days",
                "Angkanya muncul di sini setelah beberapa hari",
            );
            c.headline(text, Style::new(), "", Style::new());
        } else {
            c.headline(&self.headline, Style::new(), "", Style::new());
            y = self.draw_table(c, y) + 1;
        }
        // When the window is short the notes go first, then the chart.
        let trend = self.trends.get(self.at.line).filter(|t| !t.bars.is_empty());
        let chart = 1 + CHART_ROWS + 2;
        if let Some(trend) = trend
            && y + chart <= end
        {
            c.title(y, &trend.chart_title);
            chart::bars(c, y + 1, trend);
            y += chart + 1;
        }
        let latest = &self.notes[..self.notes.len().min(LATEST)];
        if !latest.is_empty() && y + 1 + latest.len() as u16 <= end {
            c.title(y, notes_title(c.lang));
            for (y, (day, text)) in (y + 1..).zip(latest) {
                c.put_fit(0, y, day, NOTE - 1, c.theme.muted());
                c.put_fit(NOTE, y, text, c.width(), Style::new());
            }
        }
    }

    /// The lines of the table on a page of this height.
    fn table(&self, height: u16) -> List {
        let space = height.saturating_sub(TOP + 1).into();
        List::new(self.trends.len(), space, (0..self.trends.len()).map(|y| y..y + 1).collect())
    }

    /// Returns the row after the last line.
    fn draw_table(&self, c: &mut Canvas, y: u16) -> u16 {
        let (lang, theme, right) = (c.lang, c.theme, c.width());
        let at = Columns::new(right);
        let muted = theme.muted();
        c.put_fit(at.before, y, lang.t("Before", "Dulu"), at.now - 1, muted);
        c.put_fit(at.now, y, lang.t("Now", "Kini"), at.change - 1, muted);
        c.put_fit(at.change, y, lang.t("Change", "Perubahan"), right, muted);
        let mut y = y + 1;
        let height = usize::from(c.height().saturating_sub(y));
        let first = self.table(c.height()).first(self.at);
        for (i, trend) in self.trends.iter().enumerate().skip(first).take(height) {
            let selected = i == self.at.line;
            let plain = Style::new();
            let name = if selected { plain.add_modifier(Modifier::BOLD) } else { plain };
            c.put_fit(0, y, &trend.name, at.before - 1, name);
            let (before, day) = trend.before.as_ref().map_or(("-", ""), |(v, d)| (v, d));
            c.put_fit(at.before, y, before, at.day.unwrap_or(at.now) - 1, plain);
            if let Some(x) = at.day {
                c.put_fit(x, y, day, at.now - 1, muted);
            }
            c.put_fit(at.now, y, trend.now.as_deref().unwrap_or("-"), at.change - 1, plain);
            c.put_fit(at.change, y, &trend.change, right, if trend.hot { theme.yellow() } else { muted });
            if selected {
                c.select(y, 1, true);
            }
            c.click_lines(y, 1, Click::Line(i));
            y += 1;
        }
        y
    }
}

fn notes_title(lang: Lang) -> &'static str {
    lang.t("Notes", "Catatan")
}

#[cfg(test)]
mod tests {
    use super::super::app::App;
    use super::super::fixtures::{app, footer, key, keys, notes, page, render, screen, trends};
    use super::*;
    use crate::lang::Lang::{En, Id};
    use ratatui::style::Color;

    fn opened(lang: Lang) -> App {
        let mut a = app(lang);
        a.set_history(trends(), "Disk use is up since 12 Dec".into(), notes());
        key(&mut a, KeyCode::BackTab);
        a
    }

    #[test]
    fn history_looks_like_the_design() {
        assert_eq!(
            screen(opened(En), 99, 33),
            "

    Health     Clean up     History                                          ASUS TUF Gaming F15

    Disk use is up since 12 Dec

                               Before                Now             Change
  ▌ Disk used                  60%     12 Dec        76%             up 16 points
    Battery capacity           55.7%   12 Dec        55.7%           no change
    SSD wear                   23%     8 Dec         -               not checked since
    Temperature under load     95°C    9 Dec         -               not tested since

    Disk used, 10 to 23 Dec
     100%
                                                                 ▁▁▁   ▂▂▂   ▃▃▃   ▄▄▄   ▄▄▄
           ▆▆▆   ▅▅▅   ▅▅▅   ▅▅▅   ▆▆▆   ▆▆▆   ▇▇▇   ███   ▇▇▇   ███   ███   ███   ███   ███
           ███   ███   ███   ███   ███   ███   ███   ███   ███   ███   ███   ███   ███   ███
           ███   ███   ███   ███   ███   ███   ███   ███   ███   ███   ███   ███   ███   ███
       0%  ███   ███   ███   ███   ███   ███   ███   ███   ███   ███   ███   ███   ███   ███
           ─────────────────────────────────────────────────────────────────────────────────
           10    11    12    13    14    15    16    17    18    19    20    21    22    23

    Notes
    12 Dec   Health saved
    9 Dec    Load test reached 95°C, sehatop installed
    8 Dec    Disk speed test and SSD check






    ↑↓ select    Enter all notes    Tab next page    ? all keys    q quit

"
        );
    }

    #[test]
    fn short_windows_drop_the_notes_first_and_then_the_chart() {
        let mut a = opened(En);
        let small = page(&mut a, 80, 24);
        assert_eq!(small[3], "Disk used               60%     12 Dec   76%       up 16 points");
        assert!(small[8].contains("Disk used, 10 to 23 Dec"));
        assert!(small[16].contains("10  11  12") && small[16].ends_with("23"));
        assert!(!small.iter().any(|l| l.contains("Health saved")));

        let tiny = page(&mut a, 60, 16);
        assert!(!tiny.iter().any(|l| l.contains("10 to 23") || l.contains("█")));
        assert_eq!(tiny[6], "Temperature under load 95°C   -      not tested since");
    }

    #[test]
    fn the_chart_follows_the_selection_and_the_last_bar_is_bright() {
        let mut a = opened(En);
        let buffer = render(&mut a, 100, 28);
        let bar = |x: u16| (buffer[(x, 18)].fg, buffer[(x, 18)].modifier.contains(Modifier::DIM));
        assert_eq!(bar(11), (Color::Blue, true));
        assert_eq!(bar(89), (Color::Blue, false));

        key(&mut a, KeyCode::Down);
        let shown = page(&mut a, 100, 28);
        assert!(shown[8].contains("Battery capacity, 10 to 23 Dec"));
        // Nothing was measured on the 12th: a gap in the bars, but its day is still there.
        assert_eq!(shown[14].chars().skip(7).take(21).collect::<String>(), "███   ███         ███");
        assert!(shown[16].contains("11    12    13"));
        // This line has no chart, so the notes move up.
        key(&mut a, KeyCode::End);
        assert_eq!(page(&mut a, 100, 28)[8], "Notes");
    }

    #[test]
    fn all_notes_open_and_scroll() {
        let mut a = opened(En);
        let many: Vec<(String, String)> =
            (1..=40).rev().map(|i| (format!("{i} Dec"), format!("Note number {i}"))).collect();
        a.set_history(trends(), String::new(), many);
        key(&mut a, KeyCode::Enter);
        let shown = page(&mut a, 80, 24);
        assert_eq!(shown[0], "Notes");
        assert_eq!(shown[2], "40 Dec   Note number 40");
        assert_eq!(footer(&mut a, 80, 24), "↑↓ scroll    Esc back    Tab next page    ? all keys    q quit");
        keys(&mut a, KeyCode::Down, 60);
        assert_eq!(page(&mut a, 80, 24).last().unwrap(), "1 Dec    Note number 1");
        key(&mut a, KeyCode::Esc);
        assert!(page(&mut a, 80, 24)[2].contains("Before"));
    }

    #[test]
    fn a_new_history_says_when_numbers_appear() {
        for lang in [En, Id] {
            let mut a = app(lang);
            key(&mut a, KeyCode::BackTab);
            key(&mut a, KeyCode::Enter);
            let shown = page(&mut a, 60, 16);
            assert_eq!(
                shown[0].trim(),
                lang.t(
                    "Numbers appear here after the first days",
                    "Angkanya muncul di sini setelah beberapa hari"
                )
            );
            assert!(shown[1..].iter().all(String::is_empty));
            assert!(!footer(&mut a, 60, 16).contains("Enter"));
        }
    }

    #[test]
    fn columns_never_touch() {
        for lang in [En, Id] {
            for (w, h) in [(60, 16), (77, 20), (80, 24), (93, 28), (100, 28)] {
                let mut a = opened(lang);
                let mut list = trends();
                list[0].name = "Temperature under load".into();
                list[0].before = Some(("100.0%".into(), "12 Dec".into()));
                list[0].now = Some("100.0%".into());
                list[0].change = "x".repeat(40);
                a.set_history(list, "h".repeat(200), Vec::new());
                let shown = page(&mut a, w, h);
                let row = &shown[3];
                assert!(row.contains("load ") && row.matches("100.0% ").count() == 2, "{row}");
                assert_eq!(row.chars().count(), usize::from(w) - 7, "{row}");
                assert_eq!(shown[0].chars().count(), usize::from(w) - 7);
            }
        }
    }
}
