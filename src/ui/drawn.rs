//! What stood where on the last frame, so that a click means what the user saw.

use ratatui::crossterm::event::KeyCode;
use ratatui::layout::{Position, Rect};

use super::app::Page;

/// What a click does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Click {
    Page(Page),
    /// The same as this key: a hint in the footer, or "u undo".
    Key(KeyCode),
    /// Select this line of the list.
    Line(usize),
    /// Select it and tick its box.
    Tick(usize),
    /// Run this action, like its number key.
    Action(usize),
    /// Open all notes.
    Notes,
    /// The first or the second button of the question.
    Button {
        cancel: bool,
    },
    /// Somewhere else on the question, where nothing happens. A click outside of it closes it.
    Question,
}

/// What the wheel scrolls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    List,
    Pane,
    Dialog,
}

/// A map of one frame. What was drawn later lies on top.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Drawn {
    clicks: Vec<(Rect, Click)>,
    views: Vec<(Rect, View)>,
    /// The live temperature is on the screen, so every new reading needs a new frame.
    pub live: bool,
}

impl Drawn {
    pub fn click(&mut self, area: Rect, click: Click) {
        self.clicks.push((area, click));
    }

    pub fn view(&mut self, area: Rect, view: View) {
        self.views.push((area, view));
    }

    /// Something covers the whole window.
    pub fn cover(&mut self) {
        *self = Drawn { live: self.live, ..Drawn::default() };
    }

    pub fn click_at(&self, x: u16, y: u16) -> Option<Click> {
        find(&self.clicks, x, y)
    }

    pub fn view_at(&self, x: u16, y: u16) -> Option<View> {
        find(&self.views, x, y)
    }

    /// Where to click for this, for the tests.
    #[cfg(test)]
    pub fn place(&self, click: Click) -> Option<Position> {
        self.clicks.iter().rfind(|(_, c)| *c == click).map(|(area, _)| area.as_position())
    }
}

fn find<T: Copy>(areas: &[(Rect, T)], x: u16, y: u16) -> Option<T> {
    areas.iter().rfind(|(area, _)| area.contains(Position::new(x, y))).map(|(_, found)| *found)
}
