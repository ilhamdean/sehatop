//! A page of text to read: the steps of a guide, or all notes of the history.

use ratatui::crossterm::event::KeyCode;
use ratatui::style::{Modifier, Style};

use super::canvas::{Canvas, Hint, LEFT, NAME, message_row, right_edge};
use super::scroll::{max_extra, offset, step};
use super::text::wrap;
use crate::lang::Lang;

/// First row of the text.
const TOP: u16 = 5;

/// Where the text of a note starts, after its day.
pub const NOTE: u16 = 14;

#[derive(Debug, Clone, PartialEq)]
pub struct Sheet {
    title: String,
    /// What stands at the left of the text (a step number or a day), and the text.
    rows: Vec<(String, String)>,
    kind: Kind,
    scroll: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Steps,
    Notes,
}

impl Sheet {
    pub fn steps(title: String, steps: &[String]) -> Sheet {
        let rows = steps.iter().enumerate().map(|(i, step)| ((i + 1).to_string(), step.clone())).collect();
        Sheet { title, rows, kind: Kind::Steps, scroll: 0 }
    }

    pub fn notes(title: String, notes: &[(String, String)]) -> Sheet {
        Sheet { title, rows: notes.to_vec(), kind: Kind::Notes, scroll: 0 }
    }

    /// Columns of the left part and of the text.
    fn columns(&self) -> (u16, u16) {
        match self.kind {
            // From step 10 on the numbers need one more column.
            Kind::Steps if self.rows.len() > 9 => (LEFT, NAME + 1),
            Kind::Steps => (LEFT, NAME),
            Kind::Notes => (NAME, NOTE),
        }
    }

    fn lines(&self, width: u16) -> Vec<(&str, String)> {
        let room = right_edge(width).saturating_sub(self.columns().1);
        let mut lines = Vec::new();
        for (left, text) in &self.rows {
            for (i, line) in wrap(text, room.into()).into_iter().enumerate() {
                lines.push((if i == 0 { left.as_str() } else { "" }, line));
            }
        }
        lines
    }

    fn max_scroll(&self, width: u16, height: u16) -> usize {
        max_extra(self.lines(width).len(), space(height), 0)
    }

    pub fn on_key(&mut self, code: KeyCode, width: u16, height: u16) {
        let max = self.max_scroll(width, height);
        (_, self.scroll) = step(code, (0, self.scroll), 0, |_| max);
    }

    pub fn hints(&self, lang: Lang, width: u16, height: u16) -> Vec<Hint> {
        let mut hints = vec![("Esc", lang.t("back", "kembali"))];
        if self.max_scroll(width, height) > 0 {
            hints.insert(0, ("↑↓", lang.t("scroll", "gulir")));
        }
        hints
    }

    pub fn draw(&self, c: &mut Canvas) {
        c.headline(3, &self.title, "", Style::new());
        let lines = self.lines(c.width());
        let height = space(c.height());
        let first = offset(lines.len(), height, 0, self.scroll);
        let (left, text) = self.columns();
        let style = match self.kind {
            Kind::Steps => c.theme.blue().add_modifier(Modifier::BOLD),
            Kind::Notes => c.theme.muted(),
        };
        for (y, line) in (TOP..).zip(lines.iter().skip(first).take(height)) {
            c.put_fit(left, y, line.0, text - 1, style);
            c.put(text, y, &line.1, Style::new());
        }
    }
}

fn space(height: u16) -> usize {
    message_row(height).saturating_sub(TOP).into()
}
