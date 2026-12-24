//! The footer: the keys that do something now, and the two that always do.

use ratatui::crossterm::event::KeyCode;
use ratatui::style::Modifier;

use super::canvas::Canvas;
use super::drawn::Click;
use super::text::width;
use crate::lang::Lang;

/// A key and what it does.
#[derive(Debug, Clone, PartialEq)]
pub struct Hint {
    key: String,
    label: String,
    /// The same with a click. Not every hint stands for a single key.
    code: Option<KeyCode>,
}

const ARROWS: &str = "↑↓";

impl Hint {
    pub fn new(key: &str, code: KeyCode, label: impl Into<String>) -> Hint {
        Hint { key: key.into(), label: label.into(), code: Some(code) }
    }

    pub fn arrows(label: &str) -> Hint {
        Hint { key: ARROWS.into(), label: label.into(), code: None }
    }

    /// "1-4 do it", for the actions that have a number.
    pub fn numbers(count: usize, lang: Lang) -> Option<Hint> {
        let label = lang.t("do it", "jalankan").to_string();
        match count.min(9) {
            0 => None,
            1 => Some(Hint { key: "1".into(), label, code: Some(KeyCode::Char('1')) }),
            last => Some(Hint { key: format!("1-{last}"), label, code: None }),
        }
    }

    pub fn back(lang: Lang) -> Hint {
        Hint::new("Esc", KeyCode::Esc, lang.t("back", "kembali"))
    }

    pub fn next_page(lang: Lang) -> Hint {
        Hint::new("Tab", KeyCode::Tab, lang.t("next page", "halaman lain"))
    }

    fn width(&self) -> usize {
        let label = if self.label.is_empty() { 0 } else { 1 + width(&self.label) };
        width(&self.key) + label
    }
}

/// Put these into one line of `room` cells, together with the two that are always there. Narrow
/// windows get smaller gaps first, then fewer hints: what is easiest to guess goes first, then the
/// words after the question mark, and the way back last.
fn fitting(mut hints: Vec<Hint>, room: usize, lang: Lang) -> (Vec<Hint>, u16) {
    let quit = Hint::new("q", KeyCode::Char('q'), lang.t("quit", "keluar"));
    let help = |label| Hint::new("?", KeyCode::Char('?'), label);
    let long = [help(lang.t("all keys", "semua tombol")), quit.clone()];
    let short = [help(""), quit];
    loop {
        let easy = |key: &str| hints.iter().position(|hint| hint.key == key);
        let guessed = easy("Tab").or(easy(ARROWS));
        for fixed in [Some(&long), guessed.is_none().then_some(&short)].into_iter().flatten() {
            let text: usize = hints.iter().chain(fixed).map(Hint::width).sum();
            let gaps = hints.len() + fixed.len() - 1;
            if let Some(gap) = (2..=4).rev().find(|gap| text + gaps * gap <= room) {
                hints.extend(fixed.iter().cloned());
                return (hints, gap as u16);
            }
        }
        let last = hints.iter().rposition(|hint| hint.code != Some(KeyCode::Esc));
        let Some(next) = guessed.or(last).or(hints.len().checked_sub(1)) else {
            return (short.to_vec(), 2);
        };
        hints.remove(next);
    }
}

pub fn draw(c: &mut Canvas, hints: Vec<Hint>) {
    let (hints, gap) = fitting(hints, c.width().into(), c.lang);
    let mut x = 0;
    for hint in hints {
        c.put(x, 0, &hint.key, c.theme.blue().add_modifier(Modifier::BOLD));
        c.put(x + width(&hint.key) as u16 + 1, 0, &hint.label, c.theme.muted());
        let end = x + hint.width() as u16;
        if let Some(code) = hint.code {
            c.click(x, 0, end - x, Click::Key(code));
        } else if hint.key == ARROWS {
            c.click(x, 0, 1, Click::Key(KeyCode::Up));
            c.click(x + 1, 0, 1, Click::Key(KeyCode::Down));
        }
        x = end + gap;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::Lang::{En, Id};

    fn shown(room: usize, lang: Lang) -> Vec<String> {
        let hints = vec![
            Hint::arrows(lang.t("select", "pilih")),
            Hint::new("Enter", KeyCode::Enter, lang.t("do it", "jalankan")),
            Hint::back(lang),
            Hint::next_page(lang),
        ];
        let (hints, gap) = fitting(hints, room, lang);
        let used: usize = hints.iter().map(Hint::width).sum();
        let used = used + (hints.len() - 1) * usize::from(gap);
        assert!(used <= room || hints.len() == 2, "{used} of {room}");
        hints.into_iter().map(|hint| hint.key).collect()
    }

    #[test]
    fn narrow_windows_keep_the_way_out_and_drop_what_is_easy_to_guess() {
        assert_eq!(shown(100, En), ["↑↓", "Enter", "Esc", "Tab", "?", "q"]);
        assert_eq!(shown(60, En), ["↑↓", "Enter", "Esc", "?", "q"]);
        // The smallest window has 53 columns.
        assert_eq!(shown(53, En), ["↑↓", "Enter", "Esc", "?", "q"]);
        assert_eq!(shown(53, Id), ["Enter", "Esc", "?", "q"]);
        for lang in [En, Id] {
            assert_eq!(shown(10, lang), ["?", "q"], "always there");
        }
    }

    #[test]
    fn the_way_back_stays_longer_than_what_can_be_done() {
        for lang in [En, Id] {
            let space = Hint::new(lang.t("Space", "Spasi"), KeyCode::Char(' '), "tick");
            let enter = Hint::new("Enter", KeyCode::Enter, "clean 12 things");
            let left = |room| -> Vec<String> {
                let hints = vec![space.clone(), enter.clone(), Hint::back(lang)];
                fitting(hints, room, lang).0.into_iter().map(|hint| hint.key).collect()
            };
            let tick = lang.t("Space", "Spasi");
            assert_eq!(left(60), [tick, "Enter", "Esc", "?", "q"]);
            assert_eq!(left(40), [tick, "Esc", "?", "q"]);
            assert_eq!(left(28), ["Esc", "?", "q"]);
        }
    }

    #[test]
    fn the_words_after_the_question_mark_go_before_a_key_that_does_something() {
        let hints = || {
            let space = Hint::new("Spasi", KeyCode::Char(' '), "centang");
            let enter = Hint::new("Enter", KeyCode::Enter, "bersihkan");
            vec![Hint::arrows("pilih"), space, enter, Hint::new("→", KeyCode::Right, "buka")]
        };
        let label = |room| {
            let (hints, gap) = fitting(hints(), room, Id);
            assert!(hints.iter().any(|hint| hint.key == "Spasi") && gap >= 2);
            let used: usize = hints.iter().map(Hint::width).sum();
            assert!(used + (hints.len() - 1) * usize::from(gap) <= room);
            hints.into_iter().find(|hint| hint.key == "?").unwrap().label
        };
        assert_eq!([80, 53].map(label), ["semua tombol", ""]);
    }

    #[test]
    fn a_single_action_has_no_range() {
        let key = |count| Hint::numbers(count, En).map(|hint| hint.key);
        assert_eq!([0, 1, 4, 12].map(key), [None, Some("1".into()), Some("1-4".into()), Some("1-9".into())]);
    }
}
