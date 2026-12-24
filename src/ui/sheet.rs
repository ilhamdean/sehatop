//! A text to read: the steps of a guide, or all notes of the history. It takes the place of the
//! page or pane it was opened from.

use ratatui::crossterm::event::KeyCode;
use ratatui::layout::Rect;
use ratatui::style::Style;

use super::canvas::{Canvas, TEXT_WIDTH};
use super::hint::Hint;
use super::scroll::{At, List};
use super::text::{width, wrap};
use crate::lang::Lang;

/// First row of the text.
const TOP: u16 = 2;

/// Between a day and its note, and between a number and its step.
pub const AFTER_DAY: u16 = 2;
const AFTER_NUMBER: u16 = 1;

#[derive(Debug, Clone, PartialEq)]
pub struct Sheet {
    title: String,
    /// What stands at the left of the text (a step number or a day), and the text.
    rows: Vec<(String, String)>,
    gap: u16,
    at: At,
}

/// Where the texts start: after the longest day or number, if there is any.
pub fn column(rows: &[(String, String)], gap: u16) -> u16 {
    match rows.iter().map(|(left, _)| width(left)).max() {
        None | Some(0) => 0,
        Some(widest) => widest as u16 + gap,
    }
}

impl Sheet {
    pub fn steps(title: String, steps: &[String]) -> Sheet {
        let rows = steps.iter().enumerate().map(|(i, step)| ((i + 1).to_string(), step.clone())).collect();
        Sheet { title, rows, gap: AFTER_NUMBER, at: At::top() }
    }

    /// `none` stands there as long as there are no notes.
    pub fn notes(title: String, notes: &[(String, String)], none: &str) -> Sheet {
        let rows = if notes.is_empty() { vec![(String::new(), none.into())] } else { notes.to_vec() };
        Sheet { title, rows, gap: AFTER_DAY, at: At::top() }
    }

    fn lines(&self, width: u16) -> Vec<(&str, String)> {
        let room = width.min(TEXT_WIDTH).saturating_sub(column(&self.rows, self.gap));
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
        List::text(space(area.height), self.lines(area.width).len())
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
        let list = List::text(space(c.height()), lines.len());
        let text = column(&self.rows, self.gap);
        for (y, line) in (TOP..).zip(lines.iter().skip(list.first(self.at)).take(list.height())) {
            // Quiet, also for the steps: a blue number is a key, and these are none.
            c.put(0, y, line.0, c.theme.muted());
            c.put(text, y, &line.1, Style::new());
        }
        c.more(text, TOP + list.height() as u16, list.below(self.at));
    }
}

fn space(height: u16) -> usize {
    height.saturating_sub(TOP).into()
}
