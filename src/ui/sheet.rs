//! A text to read: the steps of a guide, or all notes of the history. It takes the place of the
//! page or pane it was opened from.

use ratatui::crossterm::event::KeyCode;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};

use super::canvas::{Canvas, TEXT_WIDTH};
use super::hint::Hint;
use super::scroll::{At, List};
use super::text::wrap;
use crate::lang::Lang;

/// First row of the text.
const TOP: u16 = 2;

/// Where the text of a note starts, after its day.
pub const NOTE: u16 = 8;

#[derive(Debug, Clone, PartialEq)]
pub struct Sheet {
    title: String,
    /// What stands at the left of the text (a step number or a day), and the text.
    rows: Vec<(String, String)>,
    kind: Kind,
    at: At,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Steps,
    Notes,
}

impl Sheet {
    pub fn steps(title: String, steps: &[String]) -> Sheet {
        let rows = steps.iter().enumerate().map(|(i, step)| ((i + 1).to_string(), step.clone())).collect();
        Sheet { title, rows, kind: Kind::Steps, at: At::top() }
    }

    pub fn notes(title: String, notes: &[(String, String)]) -> Sheet {
        Sheet { title, rows: notes.to_vec(), kind: Kind::Notes, at: At::top() }
    }

    /// Column of the text.
    fn text(&self) -> u16 {
        match self.kind {
            // From step 10 on the numbers need one more column.
            Kind::Steps if self.rows.len() > 9 => 3,
            Kind::Steps => 2,
            Kind::Notes => NOTE,
        }
    }

    fn lines(&self, width: u16) -> Vec<(&str, String)> {
        let room = width.min(TEXT_WIDTH).saturating_sub(self.text());
        let mut lines = Vec::new();
        for (left, text) in &self.rows {
            for (i, line) in wrap(text, room.into()).into_iter().enumerate() {
                lines.push((if i == 0 { left.as_str() } else { "" }, line));
            }
        }
        lines
    }

    /// Its lines in this part of the window.
    fn list(&self, area: Rect) -> List {
        List::text(self.lines(area.width).len(), space(area.height))
    }

    pub fn on_key(&mut self, code: KeyCode, area: Rect) {
        self.at = self.list(area).step(code, self.at);
    }

    pub fn scroll(&mut self, rows: isize, area: Rect) {
        self.at = self.list(area).scroll(self.at, rows);
    }

    pub fn hints(&self, lang: Lang, area: Rect) -> Vec<Hint> {
        let scroll = self.list(area).scrolls().then(|| Hint::arrows(lang.t("scroll", "gulir")));
        scroll.into_iter().chain([Hint::back(lang), Hint::next_page(lang)]).collect()
    }

    pub fn draw(&self, c: &mut Canvas) {
        c.headline(&self.title, Style::new(), "", Style::new());
        let lines = self.lines(c.width());
        let height = space(c.height());
        let first = List::text(lines.len(), height).first(self.at);
        let text = self.text();
        let style = match self.kind {
            Kind::Steps => c.theme.blue().add_modifier(Modifier::BOLD),
            Kind::Notes => c.theme.muted(),
        };
        for (y, line) in (TOP..).zip(lines.iter().skip(first).take(height)) {
            c.put_fit(0, y, line.0, text - 1, style);
            c.put(text, y, &line.1, Style::new());
        }
    }
}

fn space(height: u16) -> usize {
    height.saturating_sub(TOP).into()
}
