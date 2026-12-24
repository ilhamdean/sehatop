//! Drawing into a part of the window: the pane, a page, or a line at the edge. Columns and rows
//! count from the corner of that part and everything is cut at its edge, so the same code draws
//! the pane of a wide window and the page of a narrow one.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};

use super::drawn::{Click, Drawn, View};
use super::layout::{INDENT, Split};
use super::text::{fit, width};
use super::theme::{Theme, console_sign};
use crate::lang::Lang;

/// Long texts are easier to read in lines of about this many columns.
pub const TEXT_WIDTH: u16 = 80;

pub struct Canvas<'a> {
    buf: &'a mut Buffer,
    drawn: &'a mut Drawn,
    /// Where text may go.
    area: Rect,
    /// The same with the space around it that belongs to it.
    outer: Rect,
    /// This is the pane beside a list.
    on_pane: bool,
    /// Colour behind the text, if it isn't the terminal's own.
    back: Option<Color>,
    pub theme: Theme,
    pub lang: Lang,
}

/// Filled half cells of a meter: at least one, and never all of them unless it is really full.
fn halves(cells: u16, share: f64) -> u16 {
    let all = cells * 2;
    let share = if share.is_finite() { share.clamp(0.0, 1.0) } else { 0.0 };
    let filled = ((f64::from(all) * share).round() as u16).max(1);
    if share < 1.0 { filled.min(all.saturating_sub(1)) } else { filled }
}

/// "↓ 4 more lines", or nothing when there are none.
fn hidden(arrow: &str, count: usize, lang: Lang) -> String {
    let lines = if count == 1 { "line" } else { "lines" };
    match count {
        0 => String::new(),
        _ => lang.t(format!("{arrow} {count} more {lines}"), format!("{arrow} {count} baris lagi")),
    }
}

impl<'a> Canvas<'a> {
    /// The whole window.
    pub fn new(buf: &'a mut Buffer, drawn: &'a mut Drawn, theme: Theme, lang: Lang) -> Self {
        let area = buf.area;
        Canvas { buf, drawn, area, outer: area, on_pane: false, back: None, theme, lang }
    }

    /// A part of the window, given by the area for its text.
    pub fn part(&mut self, area: Rect) -> Canvas<'_> {
        let outer = Rect::new(area.x.saturating_sub(INDENT), area.y, area.width + INDENT + 1, area.height);
        self.sub(area, outer.intersection(self.area), None)
    }

    /// The same with a colour behind it.
    pub fn strip(&mut self, area: Rect, back: Option<Color>) -> Canvas<'_> {
        let mut c = self.part(area);
        c.paint(back);
        c
    }

    /// The pane beside a list. Without greys to mix, a thin line separates the two.
    pub fn pane(&mut self, split: &Split) -> Canvas<'_> {
        let back = self.theme.surface();
        if back.is_none() {
            let (x, muted) = (split.surface.x - 2, self.theme.muted());
            for y in split.surface.y..split.surface.bottom() {
                self.put(x, y, "│", muted);
            }
        }
        let mut c = self.sub(split.pane, split.surface, back);
        c.on_pane = true;
        c.paint(back);
        c
    }

    fn sub(&mut self, area: Rect, outer: Rect, back: Option<Color>) -> Canvas<'_> {
        let (theme, lang) = (self.theme, self.lang);
        Canvas { buf: self.buf, drawn: self.drawn, area, outer, on_pane: false, back, theme, lang }
    }

    fn paint(&mut self, back: Option<Color>) {
        self.back = back;
        if let Some(colour) = back {
            self.buf.set_style(self.outer, Style::new().bg(colour));
        }
    }

    pub fn width(&self) -> u16 {
        self.area.width
    }

    pub fn height(&self) -> u16 {
        self.area.height
    }

    /// Write `text` and return the column after it.
    pub fn put(&mut self, x: u16, y: u16, text: &str, style: Style) -> u16 {
        if x >= self.area.width || y >= self.area.height {
            return x;
        }
        // Start from a clean style, or a dimmed cell below would dim this text too.
        let mut clean = Style::reset();
        clean.bg = self.back.or(clean.bg);
        let room = usize::from(self.area.width - x);
        let (end, _) = self.buf.set_stringn(self.area.x + x, self.area.y + y, text, room, clean.patch(style));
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

    /// A click on these cells does this.
    pub fn click(&mut self, x: u16, y: u16, width: u16, click: Click) {
        let cells = Rect::new(self.area.x + x, self.area.y + y, width, 1);
        self.drawn.click(cells.intersection(self.area), click);
    }

    /// The same for whole lines, as wide as the bar of the selected one.
    pub fn click_lines(&mut self, y: u16, rows: u16, click: Click) {
        let lines = self.bar(y, rows);
        self.drawn.click(lines, click);
    }

    /// The wheel scrolls this while the pointer is over this part of the window.
    pub fn wheel(&mut self, view: View) {
        self.drawn.view(self.outer, view);
    }

    /// A new temperature needs a new frame while this one is on the screen.
    pub fn live(&mut self) {
        self.drawn.live = true;
    }

    /// The cells of a selection bar: a little wider than the text.
    fn bar(&self, y: u16, rows: u16) -> Rect {
        let left = self.area.x.saturating_sub(INDENT);
        let right = self.area.right() + 1 + u16::from(self.on_pane);
        let bar = Rect::new(left, self.area.y + y, right - left, rows);
        bar.intersection(self.outer)
    }

    /// Show these rows as the selected line. The blue mark is where the keys act; the other side
    /// of the window keeps a quieter bar. Call it after the line was drawn.
    pub fn select(&mut self, y: u16, rows: u16, focused: bool) {
        let bar = self.bar(y, rows);
        let tint = self.theme.selection(focused, self.on_pane);
        for at in bar.positions() {
            let Some(cell) = self.buf.cell_mut(at) else { continue };
            if let Some(colour) = tint {
                cell.set_bg(colour);
            } else if focused {
                // The two parts of a meter lose their colours here, so give them two shapes.
                if cell.symbol() == "━" && cell.modifier.contains(Modifier::DIM) {
                    cell.set_symbol("─");
                }
                // One plain bar; accents and dim text would break it into patches.
                let weight = (cell.modifier & Modifier::BOLD) | Modifier::REVERSED;
                cell.set_style(Style::reset().add_modifier(weight));
            }
        }
        // A reversed line needs no mark, and a quiet bar has one only when it can't have a colour.
        let mark = match (focused, tint) {
            (true, Some(_)) => self.theme.blue(),
            (false, None) => self.theme.muted(),
            _ => return,
        };
        for y in bar.rows().map(|row| row.y) {
            if let Some(cell) = self.buf.cell_mut((bar.x, y)) {
                cell.set_symbol("▌").set_style(mark);
            }
        }
    }

    /// The name of the page the user is on.
    pub fn pill(&mut self, x: u16, cells: u16) {
        let pill = Rect::new(self.area.x + x - INDENT, self.area.y, cells + 2 * INDENT, 1);
        let style = match self.theme.selection(true, false) {
            Some(colour) => self.theme.blue().bg(colour),
            None => Style::new().add_modifier(Modifier::REVERSED),
        };
        self.buf.set_style(pill, style.add_modifier(Modifier::BOLD));
    }

    /// Fade everything drawn so far, so a dialog stands out. Only the dialog can be clicked then.
    pub fn fade(&mut self) {
        for cell in &mut self.buf.content {
            // The bars of a chart are solid, so they need less than a text to be seen.
            let solid = cell.symbol().starts_with(|c| matches!(c, '▁'..='█' | '▒'));
            let front = if solid { self.theme.rest() } else { self.theme.behind(cell.fg) };
            cell.set_style(Style::reset().patch(front).bg(self.theme.faded(cell.bg)));
        }
        self.drawn.cover();
    }

    /// Replace what the fonts of the Linux console can't show, in everything drawn so far.
    pub fn use_console_signs(&mut self) {
        for cell in &mut self.buf.content {
            if let Some(sign) = console_sign(cell.symbol()) {
                cell.set_symbol(sign);
            }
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

    /// The name of a group of lines.
    pub fn title(&mut self, y: u16, text: &str) {
        self.put_fit(0, y, text, self.width(), self.theme.muted());
    }

    /// The first line of a page or pane, with a value or an aside at the right when there is room.
    pub fn headline(&mut self, text: &str, style: Style, aside: &str, aside_style: Style) {
        let right = self.width();
        let end = self.put_fit(0, 0, text, right, style.add_modifier(Modifier::BOLD));
        if usize::from(end) + 2 + width(aside) <= right.into() {
            self.put_right(right, 0, aside, aside_style);
        }
    }

    /// At the lower edge of something that scrolls: how much there is below.
    pub fn more(&mut self, x: u16, y: u16, below: usize) {
        self.put(x, y, &hidden("↓", below, self.lang), self.theme.muted());
    }

    /// At the right end of its title: how much there is above. Returns where that starts.
    pub fn above(&mut self, end: u16, y: u16, above: usize) -> u16 {
        self.put_right(end, y, &hidden("↑", above, self.lang), self.theme.muted())
    }

    pub fn meter(&mut self, x: u16, y: u16, cells: u16, share: f64, style: Style) {
        let filled = halves(cells, share);
        self.put_times(x, y, self.theme.rest_cell(), cells, self.theme.rest());
        self.put_times(x, y, "━", filled / 2, style);
        if filled % 2 == 1 {
            self.put(x + filled / 2, y, "╸", style);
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
