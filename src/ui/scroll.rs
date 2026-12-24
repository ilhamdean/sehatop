//! Lists that may be taller than their space. The view moves only as far as it has to: the
//! selected line stays in view, and everything else stays where the user last saw it.

use std::ops::Range;

use ratatui::crossterm::event::KeyCode;

/// Rows of context above and below the line that a key moves to.
const MARGIN: usize = 2;

/// Where the user is in a list.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct At {
    /// The selected line.
    pub line: usize,
    /// The first row in view.
    first: usize,
    /// The user has scrolled away from the selected line, so it may be out of view.
    loose: bool,
}

impl At {
    /// The beginning of a text, also when its first line that can be selected is further down.
    pub fn top() -> At {
        At { loose: true, ..At::default() }
    }

    /// The same view with another line selected.
    pub fn with_line(self, line: usize) -> At {
        At { line, ..self }
    }

    /// Rows came or went above the selected line: keep it at the same place on the screen.
    pub fn shift(&mut self, before: usize, after: usize) {
        if self.first > 0 {
            self.first = (self.first + after).saturating_sub(before);
        }
    }
}

pub struct List {
    total: usize,
    /// Rows in view.
    height: usize,
    /// Rows of the lines that can be selected.
    lines: Vec<Range<usize>>,
}

impl List {
    fn new(total: usize, height: usize, lines: Vec<Range<usize>>) -> List {
        List { total, height, lines }
    }

    /// A list in a part of the window with this many rows. When it is taller, the last one of them
    /// says how much is below, and stays free at the end, so that nothing moves.
    pub fn within(room: usize, total: usize, lines: Vec<Range<usize>>) -> List {
        List::new(total, if total > room { room.saturating_sub(1) } else { room }, lines)
    }

    /// Only to read: nothing in it can be selected.
    pub fn text(room: usize, total: usize) -> List {
        List::within(room, total, Vec::new())
    }

    /// How many rows are in view.
    pub fn height(&self) -> usize {
        self.height
    }

    /// How many are below them.
    pub fn below(&self, at: At) -> usize {
        self.last() - self.first(at)
    }

    fn last(&self) -> usize {
        self.total.saturating_sub(self.height)
    }

    /// Is there more than fits?
    pub fn scrolls(&self) -> bool {
        self.last() > 0
    }

    /// The first row nearest to `first` that has these rows in view, with some context.
    fn bring(&self, first: usize, rows: &Range<usize>, margin: usize) -> usize {
        // Little windows have no room for context.
        let margin = margin.min(self.height.saturating_sub(rows.len()) / 3);
        let end = (rows.end + margin).min(self.total);
        first.max(end.saturating_sub(self.height)).min(rows.start.saturating_sub(margin))
    }

    /// First row to show. This is worked out for every frame, so a window that gets smaller and
    /// larger again ends up where it was.
    pub fn first(&self, at: At) -> usize {
        let first = at.first.min(self.last());
        match self.lines.get(at.line) {
            Some(rows) if !at.loose => self.bring(first, rows, 0),
            _ => first,
        }
    }

    /// Is this line completely in view? A list without such lines has nothing to hide.
    pub fn shows(&self, at: At, line: usize) -> bool {
        let first = self.first(at);
        self.lines.get(line).is_none_or(|rows| first <= rows.start && rows.end <= first + self.height)
    }

    /// Select this line and bring it into view.
    pub fn reveal(&self, at: At, line: usize) -> At {
        let first = self.first(at);
        let first = self.lines.get(line).map_or(first, |rows| self.bring(first, rows, MARGIN));
        At { line, first, loose: false }
    }

    /// Select this line, which is in view, without moving anything.
    pub fn pick(&self, at: At, line: usize) -> At {
        At { line, first: self.first(at), loose: false }
    }

    /// Move the view and leave the selection where it is.
    pub fn scroll(&self, at: At, rows: isize) -> At {
        let now = self.first(at);
        let first = now.saturating_add_signed(rows).min(self.last());
        At { first, loose: at.loose || first != now, ..at }
    }

    /// Where a key moves.
    pub fn step(&self, code: KeyCode, at: At) -> At {
        // The window may have changed since the last key.
        let first = self.first(at);
        let at = At { first, ..at };
        let rows = self.lines.get(at.line);
        let above = rows.is_some_and(|rows| rows.start < first);
        let below = rows.is_some_and(|rows| rows.end > first + self.height);
        let last = at.line + 1 >= self.lines.len();
        let page = self.height.saturating_sub(1).max(1) as isize;
        match code {
            // After the last line the text goes on, and comes back the same way.
            KeyCode::Up if (last && above) || at.line == 0 => self.scroll(at, -1),
            KeyCode::Up => self.reveal(at, at.line - 1),
            // What stands above a line is read before the line after it is selected.
            KeyCode::Down if last || below => self.scroll(at, 1),
            KeyCode::Down => self.reveal(at, at.line + 1),
            KeyCode::PageUp => self.turn(at, -page),
            KeyCode::PageDown => self.turn(at, page),
            KeyCode::Home => At::top(),
            KeyCode::End => At { line: self.lines.len().saturating_sub(1), first: self.last(), loose: true },
            _ => at,
        }
    }

    /// Move the view by this many rows, and the selection with it.
    fn turn(&self, at: At, rows: isize) -> At {
        let moved = self.scroll(at, rows);
        let Some(now) = self.lines.get(at.line) else { return moved };
        let goal = now.start.saturating_add_signed(rows);
        let line = if rows > 0 {
            self.lines.iter().rposition(|line| line.start <= goal)
        } else {
            self.lines.iter().position(|line| line.start >= goal)
        };
        let line = line.unwrap_or(at.line);
        At { line, first: moved.first, loose: !self.shows(moved, line) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(rows: impl IntoIterator<Item = usize>) -> Vec<Range<usize>> {
        rows.into_iter().map(|row| row..row + 1).collect()
    }

    fn walk(list: &List, code: KeyCode, from: At) -> Vec<(usize, usize)> {
        let mut at = from;
        let mut seen = vec![(at.line, list.first(at))];
        loop {
            at = list.step(code, at);
            let now = (at.line, list.first(at));
            if seen.last() == Some(&now) {
                return seen;
            }
            seen.push(now);
        }
    }

    #[test]
    fn a_list_moves_only_when_the_selection_comes_near_its_edge() {
        let short = List::new(10, 20, lines(0..10));
        assert!(walk(&short, KeyCode::Down, At::default()).iter().all(|(_, first)| *first == 0));
        let long = List::new(30, 10, lines(0..30));
        let down = walk(&long, KeyCode::Down, At::default());
        assert_eq!(down[7..10], [(7, 0), (8, 1), (9, 2)]);
        assert_eq!(down.last(), Some(&(29, 20)));
        let end = long.step(KeyCode::End, At::default());
        let up = walk(&long, KeyCode::Up, end);
        assert_eq!(up[7..10], [(22, 20), (21, 19), (20, 18)]);
        assert_eq!(up.last(), Some(&(0, 0)));
    }

    #[test]
    fn down_scrolls_on_after_the_last_line_and_up_comes_back() {
        // Two lines can be selected; the rest is below them.
        let list = List::new(9, 4, lines([1, 2]));
        let down = walk(&list, KeyCode::Down, At::top());
        assert_eq!(down, [(0, 0), (1, 0), (1, 1), (1, 2), (1, 3), (1, 4), (1, 5)]);
        let end = list.step(KeyCode::End, At::top());
        assert_eq!(walk(&list, KeyCode::Up, end), [(1, 5), (1, 4), (1, 3), (1, 2), (0, 0)]);
    }

    #[test]
    fn what_stands_above_the_first_line_is_shown_first() {
        let fits = List::new(20, 10, lines([9, 10, 11]));
        assert!(fits.first(At::top()) == 0 && fits.shows(At::top(), 0));
        // It doesn't fit: down brings it into view before the next line is selected.
        let tall = List::new(20, 10, lines([12, 13, 14]));
        assert!(!tall.shows(At::top(), 0) && tall.shows(tall.reveal(At::top(), 0), 0));
        assert_eq!(walk(&tall, KeyCode::Down, At::top())[..5], [(0, 0), (0, 1), (0, 2), (0, 3), (1, 6)]);
        for list in [fits, tall] {
            let end = list.step(KeyCode::End, At::top());
            assert_eq!(list.first(end), 10);
            assert_eq!(walk(&list, KeyCode::Up, end).last(), Some(&(0, 0)));
            assert_eq!(list.step(KeyCode::Home, end), At::top());
        }
    }

    #[test]
    fn a_list_without_selectable_lines_only_scrolls() {
        let text = List::text(11, 14);
        assert_eq!(walk(&text, KeyCode::Down, At::top()).len(), 5);
        assert_eq!(text.first(text.step(KeyCode::End, At::top())), 4);
        assert_eq!(text.first(text.step(KeyCode::Up, At::top())), 0);
        assert!(text.scrolls() && !List::text(10, 10).scrolls());
    }

    #[test]
    fn the_last_row_of_the_window_says_how_much_is_below() {
        let text = List::text(10, 14);
        assert_eq!((text.height(), text.below(At::top())), (9, 5));
        let below: Vec<_> = (0..6)
            .scan(At::top(), |at, _| {
                *at = text.step(KeyCode::Down, *at);
                Some(text.below(*at))
            })
            .collect();
        assert_eq!(below, [4, 3, 2, 1, 0, 0]);
        // Everything fits, so every row is there for it.
        assert_eq!((List::text(14, 14).height(), List::text(14, 14).below(At::top())), (14, 0));
    }

    #[test]
    fn page_keys_move_a_screen_and_the_selection_with_it() {
        let long = List::new(30, 10, lines(0..30));
        assert_eq!(
            walk(&long, KeyCode::PageDown, At::default()),
            [(0, 0), (9, 9), (18, 18), (27, 20), (29, 20)]
        );
        let end = long.step(KeyCode::End, At::default());
        assert_eq!(walk(&long, KeyCode::PageUp, end), [(29, 20), (20, 11), (11, 2), (2, 0), (0, 0)]);
        // The lines are over after a few rows, but the text goes on.
        let text = List::new(40, 10, lines([2, 3]));
        let down = walk(&text, KeyCode::PageDown, At::top());
        assert_eq!(down, [(0, 0), (1, 9), (1, 18), (1, 27), (1, 30)]);
        let end = text.step(KeyCode::End, At::top());
        assert_eq!(walk(&text, KeyCode::PageUp, end).last(), Some(&(0, 0)));
        // Everything fits: the ends of the list.
        let short = List::new(5, 10, lines([1, 3]));
        assert_eq!(short.step(KeyCode::PageDown, At::default()).line, 1);
    }

    #[test]
    fn the_view_comes_back_after_a_smaller_window() {
        let window = |height| List::new(30, height, lines(0..30));
        let mut at = At::default();
        for _ in 0..12 {
            at = window(10).step(KeyCode::Down, at);
        }
        let before = window(10).first(at);
        assert!(window(4).shows(at, 12) && window(4).first(at) != before);
        assert_eq!(window(10).first(at), before);
        // Scrolled away on purpose: the line may stay out of view until a key moves it.
        let away = window(10).scroll(at, 30);
        assert_eq!((away.line, window(10).first(away)), (12, 20));
        assert!(!window(10).shows(away, 12));
        assert!(window(10).shows(window(10).step(KeyCode::Down, away), 13));
    }

    #[test]
    fn a_line_of_several_rows_is_shown_completely() {
        let list = List::new(20, 6, vec![0..2, 2..3, 7..10, 10..11]);
        let at = list.reveal(At::default(), 2);
        assert_eq!(list.first(at), 5);
        assert!(list.shows(at, 2) && !list.shows(at, 1));
        // Half of it is not enough.
        assert!(!list.shows(At { first: 3, ..At::top() }, 2));
    }

    #[test]
    fn rows_that_arrive_above_do_not_move_the_line() {
        let list = |total: usize| List::new(total, 5, lines(0..total));
        let mut at = list(20).reveal(At::default(), 10);
        let place = 10 - list(20).first(at);
        (at.line, _) = (12, at.shift(10, 12));
        assert_eq!(12 - list(22).first(at), place);
        // At the top there is nothing to hold on to.
        let mut top = At::default();
        top.shift(0, 2);
        assert_eq!(top, At::default());
    }
}
