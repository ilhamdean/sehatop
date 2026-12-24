//! The line above the footer: what an action did, or what is going on.

use ratatui::crossterm::event::KeyCode;
use ratatui::style::{Modifier, Style};

use super::canvas::Canvas;
use super::drawn::Click;
use super::text::{sentences, width};
use crate::checks::TakeBack;
use crate::known::Edit;
use crate::lang::Lang;

/// Text after the mark.
const TEXT: u16 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Something is going on, or a key did nothing and this is why.
    Plain,
    Good,
    /// It worked, but not all of it.
    Partly,
    Bad,
}

/// What was done, with everything that is needed to put it back.
#[derive(Debug, Clone, PartialEq)]
pub enum Undo {
    Change(TakeBack),
    /// This check was put aside, or brought back, and this puts back the notes from before.
    PutAside(&'static str, Edit),
    BringBack(&'static str, Edit),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub tone: Tone,
    pub text: String,
    /// The way back, if there is one.
    pub undo: Option<Undo>,
}

impl Message {
    pub fn new(tone: Tone, text: impl Into<String>) -> Message {
        Message { tone, text: text.into(), undo: None }
    }

    /// Where the text starts: only a result has a mark.
    fn indent(&self) -> u16 {
        if self.tone == Tone::Plain { 0 } else { TEXT }
    }

    /// The text in as many lines as it needs in this width.
    fn lines(&self, room: u16, lang: Lang) -> Vec<String> {
        let undo = self.undo.as_ref().map_or(0, |_| width(undo_label(lang)) as u16 + 4);
        sentences(&self.text, room.saturating_sub(self.indent() + undo).into())
    }

    pub fn height(&self, room: u16, lang: Lang) -> u16 {
        self.lines(room, lang).len() as u16
    }

    /// Fill this part of the window with it.
    pub fn draw(&self, c: &mut Canvas) {
        let mark = match self.tone {
            Tone::Plain => None,
            Tone::Good => Some(("✓", c.theme.green())),
            Tone::Partly => Some(("▲", c.theme.yellow())),
            Tone::Bad => Some(("✗", c.theme.red())),
        };
        if let Some((mark, style)) = mark {
            c.put(0, 0, mark, style.add_modifier(Modifier::BOLD));
        }
        for (y, line) in (0..).zip(self.lines(c.width(), c.lang)) {
            c.put(self.indent(), y, &line, Style::new());
        }
        if self.undo.is_some() {
            let x = c.put_right(c.width(), 0, undo_label(c.lang), Style::new());
            c.put(x - 2, 0, "u", c.theme.blue().add_modifier(Modifier::BOLD));
            c.click(x - 2, 0, c.width() - (x - 2), Click::Key(KeyCode::Char('u')));
        }
    }
}

fn undo_label(lang: Lang) -> &'static str {
    lang.t("undo", "batalkan")
}
