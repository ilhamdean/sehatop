//! Lists that may be taller than their space. The selected line stays near the middle, and a
//! list that continues below its last selectable line scrolls on from there.

use ratatui::crossterm::event::KeyCode;

/// First row to show. `extra` rows were scrolled past what the selection asks for.
pub fn offset(total: usize, height: usize, selected: usize, extra: usize) -> usize {
    let last = total.saturating_sub(height);
    selected.saturating_sub(height / 2).min(last).saturating_add(extra).min(last)
}

/// How many rows are still below when this row is selected.
pub fn max_extra(total: usize, height: usize, selected: usize) -> usize {
    total.saturating_sub(height) - offset(total, height, selected, 0)
}

/// Where a key moves (selected line, extra rows) in a list with `count` selectable lines.
/// `max_extra` tells how far a selected line can scroll on.
pub fn step(
    code: KeyCode,
    (index, extra): (usize, usize),
    count: usize,
    max_extra: impl Fn(usize) -> usize,
) -> (usize, usize) {
    match code {
        KeyCode::Up | KeyCode::Char('k') => match extra.min(max_extra(index)) {
            0 => (index.saturating_sub(1), 0),
            extra => (index, extra - 1),
        },
        KeyCode::Down | KeyCode::Char('j') if index + 1 < count => (index + 1, 0),
        KeyCode::Down | KeyCode::Char('j') => (index, (extra + 1).min(max_extra(index))),
        KeyCode::Home => (0, 0),
        KeyCode::End => {
            let last = count.saturating_sub(1);
            (last, max_extra(last))
        }
        _ => (index, extra),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_scroll_only_when_they_have_to() {
        assert_eq!(offset(10, 20, 9, 0), 0);
        assert_eq!(offset(30, 10, 0, 0), 0);
        assert_eq!(offset(30, 10, 15, 0), 10);
        assert_eq!(offset(30, 10, 29, 0), 20);
        assert_eq!(offset(30, 10, 15, 99), 20);
    }

    #[test]
    fn down_scrolls_on_after_the_last_line_and_up_comes_back() {
        // Three lines can be selected; two more rows are below them.
        let more = |_| 2;
        let down = |at| step(KeyCode::Down, at, 3, more);
        let up = |at| step(KeyCode::Up, at, 3, more);
        assert_eq!(down((1, 0)), (2, 0));
        assert_eq!(down((2, 0)), (2, 1));
        assert_eq!(down((2, 2)), (2, 2));
        assert_eq!(up((2, 2)), (2, 1));
        assert_eq!(up((2, 0)), (1, 0));
        // After the window grew, old extra rows must not swallow key presses.
        assert_eq!(step(KeyCode::Up, (2, 5), 3, |_| 0), (1, 0));
    }

    #[test]
    fn a_list_without_selectable_lines_only_scrolls() {
        assert_eq!(step(KeyCode::Down, (0, 0), 0, |_| 4), (0, 1));
        assert_eq!(step(KeyCode::End, (0, 0), 0, |_| 4), (0, 4));
        assert_eq!(step(KeyCode::Up, (0, 0), 0, |_| 4), (0, 0));
    }
}
