//! The History page: then and now, a chart of the selected line, and the latest notes.

use ratatui::crossterm::event::KeyCode;
use ratatui::style::{Modifier, Style};

use super::canvas::{Canvas, Hint, NAME, message_row};
use super::chart::{self, CHART_ROWS};
use super::scroll::List;
use super::sheet::{NOTE, Sheet};
use crate::history::Trend;
use crate::lang::Lang;

/// Header of the table; the lines follow below it.
const TOP: u16 = 5;
/// Notes shown on the page itself.
const LATEST: usize = 3;

#[derive(Debug, Clone, Default)]
pub struct HistoryPage {
    trends: Vec<Trend>,
    headline: String,
    notes: Vec<(String, String)>,
    selected: usize,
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
    fn new(right: u16) -> Columns {
        match right {
            90.. => Columns { before: 32, day: Some(40), now: 54, change: 70 },
            75.. => Columns { before: 29, day: Some(37), now: 46, change: 56 },
            _ => Columns { before: 29, day: None, now: 37, change: 44 },
        }
    }
}

impl HistoryPage {
    pub fn set(&mut self, trends: Vec<Trend>, headline: String, notes: Vec<(String, String)>) {
        self.selected = self.selected.min(trends.len().saturating_sub(1));
        (self.trends, self.headline, self.notes) = (trends, headline, notes);
    }

    pub fn on_key(&mut self, code: KeyCode, lang: Lang, width: u16, height: u16) {
        if let Some(sheet) = &mut self.all_notes {
            if code == KeyCode::Esc {
                self.all_notes = None;
            } else {
                sheet.on_key(code, width, height);
            }
        } else if code == KeyCode::Enter {
            if !self.notes.is_empty() {
                self.all_notes = Some(Sheet::notes(notes_title(lang).into(), &self.notes));
            }
        } else {
            let list = self.table(usize::from(message_row(height).saturating_sub(TOP + 1)));
            (self.selected, _) = list.step(code, (self.selected, 0));
        }
    }

    pub fn hints(&self, lang: Lang, width: u16, height: u16) -> Vec<Hint> {
        if let Some(sheet) = &self.all_notes {
            return sheet.hints(lang, width, height);
        }
        let mut hints = Vec::new();
        if !self.trends.is_empty() {
            hints.push(("↑↓", lang.t("select", "pilih")));
        }
        if !self.notes.is_empty() {
            hints.push(("Enter", lang.t("see all notes", "lihat semua catatan")));
        }
        hints.push(("Tab", lang.t("next page", "halaman lain")));
        hints.push(("q", lang.t("quit", "keluar")));
        hints
    }

    pub fn draw(&self, c: &mut Canvas) {
        if let Some(sheet) = &self.all_notes {
            return sheet.draw(c);
        }
        let end = message_row(c.height());
        let mut y = TOP;
        if self.trends.is_empty() {
            let text = c.lang.t(
                "Numbers appear here after the first days",
                "Angkanya muncul di sini setelah beberapa hari",
            );
            c.headline(3, text, "", Style::new());
        } else {
            c.headline(3, &self.headline, "", Style::new());
            y = self.draw_table(c, y, end) + 1;
        }
        // When the window is short the notes go first, then the chart.
        let trend = self.trends.get(self.selected).filter(|t| !t.bars.is_empty());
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
                c.put_fit(NAME, y, day, NOTE - 1, c.theme.muted());
                c.put_fit(NOTE, y, text, c.right_edge(), Style::new());
            }
        }
    }

    fn table(&self, height: usize) -> List {
        List::new(self.trends.len(), height, (0..self.trends.len()).collect())
    }

    /// Returns the row after the last line.
    fn draw_table(&self, c: &mut Canvas, y: u16, end: u16) -> u16 {
        let (lang, theme, right) = (c.lang, c.theme, c.right_edge());
        let at = Columns::new(right);
        let muted = theme.muted();
        c.put_fit(at.before, y, lang.t("Before", "Sebelumnya"), at.now - 1, muted);
        c.put_fit(at.now, y, lang.t("Now", "Sekarang"), at.change - 1, muted);
        c.put_fit(at.change, y, lang.t("Change", "Perubahan"), right, muted);
        let mut y = y + 1;
        let height = usize::from(end.saturating_sub(y));
        let first = self.table(height).first((self.selected, 0));
        for (i, trend) in self.trends.iter().enumerate().skip(first).take(height) {
            let selected = i == self.selected;
            let plain = Style::new();
            let name = if selected { plain.add_modifier(Modifier::BOLD) } else { plain };
            c.put_fit(NAME, y, &trend.name, at.before - 1, name);
            let (before, day) = trend.before.as_ref().map_or(("-", ""), |(v, d)| (v, d));
            c.put_fit(at.before, y, before, at.day.unwrap_or(at.now) - 1, plain);
            if let Some(x) = at.day {
                c.put_fit(x, y, day, at.now - 1, muted);
            }
            c.put_fit(at.now, y, trend.now.as_deref().unwrap_or("-"), at.change - 1, plain);
            c.put_fit(at.change, y, &trend.change, right, if trend.hot { theme.yellow() } else { muted });
            if selected {
                c.select(y);
            }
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
    use super::super::fixtures::{app, key, keys, lines, notes, render, screen, trends};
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
            screen(opened(En), 100, 28),
            "
   Health    Clean up    History                                              ASUS TUF Gaming F15
                         ───────

   Disk use is up since 12 Dec

                                Before                Now             Change
     Disk used                  60%     12 Dec        76%             up 16 points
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


   ↑↓ select    Enter see all notes    Tab next page    q quit
"
        );
    }

    #[test]
    fn short_windows_drop_the_notes_first_and_then_the_chart() {
        let mut a = opened(En);
        let small = lines(&render(&mut a, 80, 24));
        assert_eq!(small[6], "     Disk used               60%     12 Dec   76%       up 16 points");
        assert!(small[11].contains("Disk used, 10 to 23 Dec"));
        assert!(small[19].contains("10  11  12") && small[19].ends_with("23"));
        assert!(!small.iter().any(|l| l.contains("Health saved")));

        let tiny = lines(&render(&mut a, 60, 16));
        assert!(!tiny.iter().any(|l| l.contains("10 to 23") || l.contains("█")));
        assert!(tiny[9].contains("Temperature under load") && tiny[9].contains("not tested s…"));
    }

    #[test]
    fn the_chart_follows_the_selection_and_the_last_bar_is_bright() {
        let mut a = opened(En);
        let buffer = render(&mut a, 100, 28);
        let bar = |x: u16| (buffer[(x, 17)].fg, buffer[(x, 17)].modifier.contains(Modifier::DIM));
        assert_eq!(bar(11), (Color::Blue, true));
        assert_eq!(bar(89), (Color::Blue, false));

        key(&mut a, KeyCode::Down);
        let page = lines(&render(&mut a, 100, 28));
        assert!(page[11].contains("Battery capacity, 10 to 23 Dec"));
        // Nothing was measured on the 12th: a gap in the bars, but its day is still there.
        assert_eq!(page[17].chars().skip(11).take(21).collect::<String>(), "███   ███         ███");
        assert!(page[19].contains("11    12    13"));
        // This line has no chart, so the notes move up.
        key(&mut a, KeyCode::End);
        assert_eq!(lines(&render(&mut a, 100, 28))[11], "   Notes");
    }

    #[test]
    fn all_notes_open_and_scroll() {
        let mut a = opened(En);
        let many: Vec<(String, String)> =
            (1..=40).rev().map(|i| (format!("{i} Dec"), format!("Note number {i}"))).collect();
        a.set_history(trends(), String::new(), many);
        key(&mut a, KeyCode::Enter);
        let page = lines(&render(&mut a, 80, 24));
        assert_eq!(page[3], "   Notes");
        assert_eq!(page[5], "     40 Dec   Note number 40");
        assert_eq!(page[23], "   ↑↓ scroll    Esc back");
        keys(&mut a, KeyCode::Down, 60);
        assert_eq!(lines(&render(&mut a, 80, 24))[21], "     1 Dec    Note number 1");
        key(&mut a, KeyCode::Esc);
        assert!(lines(&render(&mut a, 80, 24))[5].contains("Before"));
    }

    #[test]
    fn a_new_history_says_when_numbers_appear() {
        for lang in [En, Id] {
            let mut a = app(lang);
            key(&mut a, KeyCode::BackTab);
            key(&mut a, KeyCode::Enter);
            let page = lines(&render(&mut a, 60, 16));
            assert_eq!(
                page[3].trim(),
                lang.t(
                    "Numbers appear here after the first days",
                    "Angkanya muncul di sini setelah beberapa hari"
                )
            );
            assert!(page[4..15].iter().all(String::is_empty));
            assert!(!page[15].contains("Enter"));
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
                let page = lines(&render(&mut a, w, h));
                let row = &page[6];
                assert!(row.contains("load ") && row.matches("100.0% ").count() == 2, "{row}");
                assert_eq!(row.chars().count(), usize::from(w) - 3, "{row}");
                assert_eq!(page[3].chars().count(), usize::from(w) - 3);
            }
        }
    }
}
