//! Lists that may be taller than their space. While the first line is selected the view starts at
//! the top, so whatever stands above that line is read first. Further down the selected line stays
//! near the middle, and after the last one the list scrolls on to its end.

use ratatui::crossterm::event::KeyCode;

/// Where the user is: the selected line, and how many rows the view was scrolled on from there.
pub type At = (usize, usize);

pub struct List {
    total: usize,
    height: usize,
    /// Rows of the lines that can be selected.
    lines: Vec<usize>,
}

impl List {
    pub fn new(total: usize, height: usize, lines: Vec<usize>) -> List {
        List { total, height, lines }
    }

    /// Only to read: nothing in it can be selected.
    pub fn text(total: usize, height: usize) -> List {
        List::new(total, height, Vec::new())
    }

    fn last(&self) -> usize {
        self.total.saturating_sub(self.height)
    }

    /// First row to show, with `row` near the middle.
    pub fn around(&self, row: usize) -> usize {
        row.saturating_sub(self.height / 2).min(self.last())
    }

    fn start(&self, line: usize) -> usize {
        match self.lines.get(line) {
            Some(row) if line > 0 => self.around(*row),
            _ => 0,
        }
    }

    /// First row to show.
    pub fn first(&self, (line, extra): At) -> usize {
        self.start(line) + extra.min(self.more(line))
    }

    /// How far the view scrolls on while this line stays selected: from the first line until it
    /// is in view itself, and from the last one to the end of the list.
    pub fn more(&self, line: usize) -> usize {
        match self.lines.get(line + 1) {
            None => self.last() - self.start(line),
            Some(_) => self.reveal(line).1,
        }
    }

    /// Is the selected line itself in view? A list without such lines has nothing to hide.
    pub fn shows(&self, at: At) -> bool {
        let first = self.first(at);
        self.lines.get(at.0).is_none_or(|row| (first..first + self.height).contains(row))
    }

    /// The position that brings this line into view.
    pub fn reveal(&self, line: usize) -> At {
        let row = self.lines.get(line).copied().unwrap_or(0);
        (line, (row + 1).saturating_sub(self.start(line) + self.height))
    }

    /// Where a key moves.
    pub fn step(&self, code: KeyCode, (line, extra): At) -> At {
        // The window may have grown since, and old extra rows must not swallow key presses.
        let extra = extra.min(self.more(line));
        match code {
            KeyCode::Up | KeyCode::Char('k') if extra > 0 => (line, extra - 1),
            KeyCode::Up | KeyCode::Char('k') if line > 0 => (line - 1, self.more(line - 1)),
            KeyCode::Down | KeyCode::Char('j') if extra < self.more(line) => (line, extra + 1),
            KeyCode::Down | KeyCode::Char('j') if line + 1 < self.lines.len() => (line + 1, 0),
            KeyCode::Home => (0, 0),
            KeyCode::End => {
                let last = self.lines.len().saturating_sub(1);
                (last, self.more(last))
            }
            _ => (line, extra),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn walk(list: &List, code: KeyCode, from: At) -> Vec<usize> {
        let mut at = from;
        let mut seen = vec![list.first(at)];
        loop {
            let next = list.step(code, at);
            if next == at {
                return seen;
            }
            at = next;
            seen.push(list.first(at));
        }
    }

    #[test]
    fn lists_scroll_only_when_they_have_to() {
        assert_eq!(List::new(10, 20, (0..10).collect()).first((9, 0)), 0);
        let long = List::new(30, 10, (0..30).collect());
        assert_eq!([0, 5, 15, 29].map(|line| long.first((line, 0))), [0, 0, 10, 20]);
        assert_eq!(long.first((29, 99)), 20);
    }

    #[test]
    fn down_scrolls_on_after_the_last_line_and_up_comes_back() {
        // Three lines can be selected; the rest is below them.
        let list = List::new(8, 4, vec![1, 2, 3]);
        assert_eq!(list.step(KeyCode::Down, (1, 0)), (2, 0));
        assert_eq!(walk(&list, KeyCode::Down, (2, 0)), [1, 2, 3, 4]);
        assert_eq!(list.step(KeyCode::End, (0, 0)), (2, 3));
        assert_eq!(list.step(KeyCode::Up, (2, 3)), (2, 2));
        assert_eq!(list.step(KeyCode::Up, (2, 0)), (1, 0));
        assert_eq!(List::new(8, 8, vec![1, 2, 3]).step(KeyCode::Up, (2, 5)), (1, 0));
    }

    #[test]
    fn what_stands_above_the_first_line_is_shown_first() {
        // The first line just fits, so nothing has to move to show both.
        let fits = List::new(20, 10, vec![9, 10, 11]);
        assert_eq!((fits.first((0, 0)), fits.more(0)), (0, 0));
        // It doesn't fit: down brings it into view before the next line is selected.
        let tall = List::new(20, 10, vec![12, 13, 14]);
        assert!(!tall.shows((0, 0)) && tall.shows(tall.reveal(0)));
        assert_eq!(tall.step(KeyCode::Down, (0, 0)), (0, 1));
        assert_eq!(tall.step(KeyCode::Down, (0, 3)), (1, 0));
        for list in [fits, tall] {
            let end = list.step(KeyCode::End, (0, 0));
            assert_eq!(list.first(end), 10);
            assert_eq!(walk(&list, KeyCode::Up, end).last(), Some(&0));
            assert_eq!(list.first(list.step(KeyCode::Home, end)), 0);
        }
    }

    #[test]
    fn a_list_without_selectable_lines_only_scrolls() {
        let text = List::text(14, 10);
        assert_eq!(walk(&text, KeyCode::Down, (0, 0)), [0, 1, 2, 3, 4]);
        assert_eq!(text.step(KeyCode::End, (0, 0)), (0, 4));
        assert_eq!(text.step(KeyCode::Up, (0, 0)), (0, 0));
    }
}
