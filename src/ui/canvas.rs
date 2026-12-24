//! Drawing on the shared column grid. One `put` is one piece of text; everything is cut at the
//! edge of the window, so no caller has to check.

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};

use super::app::Page;
use super::text::{fit, width};
use super::theme::Theme;
use crate::lang::Lang;

/// Left edge of titles and marks.
pub const LEFT: u16 = 3;
/// Names, and all text under a title.
pub const NAME: u16 = 5;

/// Below this size nothing useful fits.
pub const MIN_SIZE: (u16, u16) = (60, 16);

/// The key and what it does.
pub type Hint = (&'static str, &'static str);

pub struct Canvas<'a> {
    buf: &'a mut Buffer,
    area: Rect,
    height: u16,
    pub theme: Theme,
    pub lang: Lang,
}

/// Right edge: text ends in the column before it.
pub fn right_edge(width: u16) -> u16 {
    width.saturating_sub(3)
}

/// The row above the footer. Content ends above it.
pub fn message_row(height: u16) -> u16 {
    height.saturating_sub(2)
}

/// Filled half cells of a meter: at least one, and never all of them unless it is really full.
fn halves(cells: u16, share: f64) -> u16 {
    let all = cells * 2;
    let share = if share.is_finite() { share.clamp(0.0, 1.0) } else { 0.0 };
    let filled = ((f64::from(all) * share).round() as u16).max(1);
    if share < 1.0 { filled.min(all.saturating_sub(1)) } else { filled }
}

impl<'a> Canvas<'a> {
    pub fn new(frame: &'a mut Frame, theme: Theme, lang: Lang) -> Self {
        let area = frame.area();
        Canvas { buf: frame.buffer_mut(), area, height: area.height, theme, lang }
    }

    pub fn width(&self) -> u16 {
        self.area.width
    }

    pub fn height(&self) -> u16 {
        self.height
    }

    /// Draw as if the window had this height. The footer stays where it is.
    pub fn set_height(&mut self, height: u16) {
        self.height = height;
    }

    pub fn right_edge(&self) -> u16 {
        right_edge(self.area.width)
    }

    pub fn message_row(&self) -> u16 {
        message_row(self.height)
    }

    /// Write `text` and return the column after it.
    pub fn put(&mut self, x: u16, y: u16, text: &str, style: Style) -> u16 {
        if x >= self.area.width || y >= self.area.height {
            return x;
        }
        // Start from a clean style, or a dimmed cell below would dim this text too.
        let style = Style::reset().patch(style);
        let (end, _) = self.buf.set_stringn(self.area.x + x, self.area.y + y, text, usize::MAX, style);
        end - self.area.x
    }

    /// Write `text` between `x` and `end` (not included), shortened if it doesn't fit.
    pub fn put_fit(&mut self, x: u16, y: u16, text: &str, end: u16, style: Style) -> u16 {
        self.put(x, y, &fit(text, end.saturating_sub(x).into()), style)
    }

    /// Write `text` so that it ends before `end`. Returns the column where it starts.
    pub fn put_right(&mut self, end: u16, y: u16, text: &str, style: Style) -> u16 {
        let x = end.saturating_sub(width(text) as u16);
        self.put(x, y, text, style);
        x
    }

    pub fn put_times(&mut self, x: u16, y: u16, cell: &str, times: u16, style: Style) {
        self.put(x, y, &cell.repeat(times.into()), style);
    }

    /// Show this line as the selected one. Call it after the line was drawn.
    pub fn select(&mut self, y: u16) {
        let tint = self.theme.selection();
        for x in LEFT - 1..=self.right_edge() {
            let Some(cell) = self.buf.cell_mut((self.area.x + x, self.area.y + y)) else { continue };
            match tint {
                Some(colour) => cell.set_bg(colour),
                None => {
                    // The two parts of a meter lose their colours here, so give them two shapes.
                    if cell.symbol() == "━" && cell.modifier.contains(Modifier::DIM) {
                        cell.set_symbol("─");
                    }
                    // One plain bar; accents and dim text would break it into patches.
                    cell.set_style(
                        Style::reset().add_modifier((cell.modifier & Modifier::BOLD) | Modifier::REVERSED),
                    )
                }
            };
        }
    }

    /// Fade everything drawn so far, so a dialog stands out.
    pub fn fade(&mut self) {
        for cell in &mut self.buf.content {
            let style = Style::reset().patch(self.theme.behind(cell.fg));
            cell.set_style(style);
        }
    }

    pub fn clear(&mut self, x: u16, y: u16, w: u16, h: u16) {
        for row in y..y + h {
            self.put_times(x, row, " ", w, Style::new());
        }
    }

    pub fn frame(&mut self, x: u16, y: u16, w: u16, h: u16, style: Style) {
        let line = "─".repeat(w.saturating_sub(2).into());
        self.put(x, y, &format!("╭{line}╮"), style);
        for row in y + 1..y + h - 1 {
            self.put(x, row, "│", style);
            self.put(x + w - 1, row, "│", style);
        }
        self.put(x, y + h - 1, &format!("╰{line}╯"), style);
    }

    pub fn title(&mut self, y: u16, text: &str) {
        self.put_fit(LEFT, y, text, self.right_edge(), self.theme.muted());
    }

    /// The sentence at the top of a page, with an aside at the right when there is room.
    pub fn headline(&mut self, y: u16, text: &str, aside: &str, style: Style) {
        let right = self.right_edge();
        let end = self.put_fit(LEFT, y, text, right, style.add_modifier(Modifier::BOLD));
        if usize::from(end) + 2 + width(aside) <= right.into() {
            self.put_right(right, y, aside, self.theme.muted());
        }
    }

    pub fn meter(&mut self, x: u16, y: u16, cells: u16, share: f64, style: Style) {
        let filled = halves(cells, share);
        self.put_times(x, y, self.theme.rest_cell(), cells, self.theme.rest());
        self.put_times(x, y, "━", filled / 2, style);
        if filled % 2 == 1 {
            self.put(x + filled / 2, y, "╸", style);
        }
    }

    /// Page names at the left, the laptop at the right.
    pub fn header(&mut self, page: Page, model: &str) {
        let mut x = LEFT;
        for p in Page::ALL {
            let name = p.name(self.lang);
            if p == page {
                self.put(x, 0, name, self.theme.blue().add_modifier(Modifier::BOLD));
                self.put_times(x, 1, "─", width(name) as u16, self.theme.blue());
            } else {
                self.put(x, 0, name, self.theme.muted());
            }
            x += width(name) as u16 + 4;
        }
        let right = self.right_edge();
        // A model name cut down to a few letters says nothing, so leave it out then.
        if x + 8 <= right || usize::from(x) + width(model) <= right.into() {
            let model = fit(model, right.saturating_sub(x).into());
            self.put_right(right, 0, &model, self.theme.muted());
        }
    }

    /// The keys that work now. Narrow windows get smaller gaps, then fewer keys: the last one
    /// (quit or back) always stays.
    pub fn footer(&mut self, hints: &[Hint]) {
        let mut hints = hints.to_vec();
        let room = usize::from(right_edge(self.area.width).saturating_sub(LEFT));
        let text: fn(&[Hint]) -> usize =
            |hints| hints.iter().map(|(key, label)| width(key) + 1 + width(label)).sum();
        let gap = loop {
            let gaps = hints.len().saturating_sub(1);
            match (2..=4).rev().find(|gap| text(&hints) + gaps * gap <= room) {
                Some(gap) => break gap as u16,
                None if hints.len() > 1 => drop(hints.remove(hints.len() - 2)),
                None => break 2,
            }
        };
        let y = self.area.height.saturating_sub(1);
        let mut x = LEFT;
        for (key, label) in hints {
            x = self.put(x, y, key, self.theme.blue().add_modifier(Modifier::BOLD));
            x = self.put(x + 1, y, label, self.theme.muted()) + gap;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_meter_is_never_empty_and_only_full_at_the_top() {
        assert_eq!(halves(10, 0.95), 19);
        assert_eq!(halves(10, 0.55), 11);
        assert_eq!(halves(10, 0.38), 8);
        assert_eq!(halves(10, 0.0), 1);
        assert_eq!(halves(10, 0.999), 19);
        assert_eq!(halves(10, 1.0), 20);
        assert_eq!(halves(10, 1.7), 20);
        assert_eq!(halves(10, f64::NAN), 1);
    }
}
