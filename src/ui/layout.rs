//! Where everything is in a window of a given size. Drawing and keys ask the same functions, so a
//! key always acts on what the user sees.

use ratatui::layout::Rect;

/// Below this size nothing useful fits.
pub const MIN_SIZE: (u16, u16) = (60, 16);
/// From this width on a list stands beside a pane with everything about the selected line.
const WIDE: u16 = 100;
/// The content stops growing here, or hints would drift away from their labels.
pub const MAX_WIDTH: u16 = 150;
/// From this height on there is a blank row above the header and below the footer.
const TALL: u16 = 24;

/// Left edge of the selection bar and of everything with a colour behind it.
const EDGE: u16 = 2;
/// Text starts this far inside of that, on every page.
pub const INDENT: u16 = 2;
/// Between the list and the pane, and between the edge of the pane and its text.
const GAP: u16 = 3;
const PADDING: u16 = 3;

/// Which side the keys act on, on a page with a list and a pane.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Focus {
    #[default]
    List,
    /// In a narrow window this means that the line is open as a page of its own.
    Pane,
}

/// The areas of one frame. All of them are for text; what stands behind the text is larger.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    pub header: Rect,
    pub footer: Rect,
    /// The result of the last action, above the footer.
    pub bar: Rect,
    /// Everything between header and footer.
    pub page: Rect,
    /// The same space in two parts, when the window is wide enough.
    pub split: Option<Split>,
}

/// A list at the left and a pane at the right.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Split {
    pub list: Rect,
    /// The whole pane with its colour, and the part of it for text.
    pub surface: Rect,
    pub pane: Rect,
}

fn right_edge(width: u16) -> u16 {
    width.min(MAX_WIDTH).saturating_sub(EDGE)
}

/// Columns for text in a page over the whole width, and in the result bar.
pub fn text_width(width: u16) -> u16 {
    right_edge(width).saturating_sub(EDGE + INDENT + 1)
}

impl Layout {
    /// `bar` is the number of lines of the result bar, or 0 without one.
    pub fn new(width: u16, height: u16, bar: u16) -> Layout {
        let blank = u16::from(height >= TALL);
        let (left, text) = (EDGE + INDENT, text_width(width));
        let row = |y, height| Rect::new(left, y, text, height);
        let footer = height.saturating_sub(1 + blank);
        let top = blank + 2;
        // The names of the pages and some of the page always stay in view.
        let bar = bar.min(footer.saturating_sub(top + 4));
        // A message of one line fits into the blank row above the footer, so nothing moves for it.
        let bar_top = footer.saturating_sub(bar.max(1));
        let end = bar_top.max(top);
        let split = (width >= WIDE).then(|| Split::new(right_edge(width), top, end - top, bar > 0));
        // The first line stands on the same row on every page, with a pane beside it or without.
        let page = top + u16::from(split.is_some());
        Layout {
            header: row(blank, 1),
            footer: row(footer, 1),
            bar: row(bar_top, bar),
            page: row(page, end.saturating_sub(page)),
            split,
        }
    }

    /// Where a list goes: beside the pane, or on a page of its own.
    pub fn list(&self) -> Rect {
        self.split.map_or(self.page, |split| split.list)
    }

    /// Where everything about the selected line goes.
    pub fn pane(&self) -> Rect {
        self.split.map_or(self.page, |split| split.pane)
    }
}

impl Split {
    fn new(right: u16, top: u16, height: u16, bar_below: bool) -> Split {
        let room = right - EDGE - GAP;
        // The list needs less: a name, a meter and a value.
        let list = (room * 2).div_ceil(5).clamp(38, 50);
        // The surface has blank rows of its own. The last one keeps it apart from a message below.
        let surface = Rect::new(EDGE + list + GAP, top, room - list, height - u16::from(bar_below));
        Split {
            list: Rect::new(EDGE + INDENT, top + 1, list - INDENT - 1, height.saturating_sub(1)),
            surface,
            pane: Rect::new(
                surface.x + PADDING,
                top + 1,
                surface.width - 2 * PADDING,
                height.saturating_sub(2),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_columns_are_those_of_the_design() {
        let wide = Layout::new(110, 32, 0);
        let split = wide.split.unwrap();
        assert_eq!(split.surface, Rect::new(47, 3, 61, 26));
        assert_eq!(split.pane, Rect::new(50, 4, 55, 24));
        assert_eq!((split.list.x, split.list.y, split.list.right()), (4, 4, 43));
        assert_eq!((wide.header.y, wide.footer.y), (1, 30));

        let small = Layout::new(80, 24, 0);
        assert!(small.split.is_none());
        assert_eq!((small.header.y, small.page.y, small.footer.y), (1, 3, 22));
        assert_eq!((small.page.x, small.page.right(), small.page.bottom()), (4, 77, 21));
    }

    #[test]
    fn the_blank_rows_go_first_in_short_windows() {
        let short = Layout::new(80, 23, 0);
        assert_eq!((short.header.y, short.page.y, short.footer.y), (0, 2, 22));
        assert_eq!(short.page.bottom(), 21);
    }

    #[test]
    fn a_message_of_one_line_moves_nothing() {
        for (w, h) in [(60, 16), (80, 24), (113, 33), (200, 50)] {
            let (without, with) = (Layout::new(w, h, 0), Layout::new(w, h, 1));
            assert_eq!((with.bar.y, with.bar.height), (with.footer.y - 1, 1));
            assert_eq!((with.page, with.footer, with.header), (without.page, without.footer, without.header));
            let texts = |layout: &Layout| layout.split.map(|split| (split.list, split.pane));
            assert_eq!(texts(&with), texts(&without));
            assert!(with.split.is_none_or(|split| split.surface.bottom() < with.bar.y));
        }
    }

    #[test]
    fn a_longer_message_takes_rows_from_the_page() {
        let short = Layout::new(60, 16, 3);
        assert_eq!((short.bar.y, short.bar.height, short.page.bottom()), (12, 3, 12));
        // However long it is, there is something left above it.
        for (w, h) in [(60, 16), (100, 24), (200, 50)] {
            let layout = Layout::new(w, h, 99);
            assert!(layout.page.height >= 2 && layout.bar.bottom() <= layout.footer.y, "{layout:?}");
        }
    }

    #[test]
    fn nothing_overlaps_and_very_wide_windows_stay_together() {
        for width in 60..=250 {
            for height in 16..=60 {
                for bar in 0..4 {
                    let layout = Layout::new(width, height, bar);
                    assert!(layout.header.bottom() < layout.page.y);
                    assert!(layout.page.bottom() < layout.footer.y);
                    assert!(layout.header.right() < MAX_WIDTH.min(width));
                    let Some(split) = layout.split else { continue };
                    assert!(
                        split.list.right() + 3 < split.pane.x && split.pane.right() < layout.page.right()
                    );
                    assert!(split.pane.width >= 49 && split.list.width >= 35, "{layout:?}");
                }
            }
        }
    }
}
