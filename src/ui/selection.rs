//! The selected line of a list whose lines come and go.

use super::scroll::At;

/// Keeps the selection on the same line while others arrive or leave around it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Selection {
    /// `None` until the user does something: then the first line is selected, whichever that is.
    id: Option<&'static str>,
    at: At,
}

impl Selection {
    pub fn index(&self, ids: &[&'static str]) -> usize {
        let found = self.id.and_then(|id| ids.iter().position(|i| *i == id));
        found.unwrap_or(self.at.line.min(ids.len().saturating_sub(1)))
    }

    /// The user has done something, so the selected line is the one they mean.
    pub fn pinned(&self) -> bool {
        self.id.is_some()
    }

    pub fn at(&self, ids: &[&'static str]) -> At {
        self.at.with_line(self.index(ids))
    }

    /// Move, or only scroll.
    pub fn go(&mut self, ids: &[&'static str], at: At) {
        if at.line != self.index(ids) {
            self.id = ids.get(at.line).copied();
        }
        self.at = at;
    }

    /// From now on this line stays selected, also when others arrive above it.
    pub fn pin(&mut self, ids: &[&'static str]) {
        self.at = self.at(ids);
        self.id = ids.get(self.at.line).copied();
    }

    /// The list changed. If the selected line is gone, its neighbour takes over.
    pub fn follow(&mut self, ids: &[&'static str]) {
        if self.id.is_some() {
            self.pin(ids);
        }
    }

    /// The selected line moved from one row to another.
    pub fn shift(&mut self, before: usize, after: usize) {
        self.at.shift(before, after);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_selection_stays_on_its_line_and_a_neighbour_takes_over() {
        let mut s = Selection::default();
        s.follow(&["b", "c"]);
        assert_eq!(s.index(&["a", "b", "c"]), 0, "not touched yet: the first one, whichever that is");
        s.pin(&["b", "c"]);
        s.follow(&["a", "b", "c"]);
        assert_eq!(s.index(&["a", "b", "c"]), 1);
        s.follow(&["a", "c"]);
        assert_eq!(s.index(&["a", "c"]), 1);
        s.follow(&["a"]);
        assert_eq!(s.index(&["a"]), 0);
        assert_eq!(s.index(&[]), 0);
    }
}
