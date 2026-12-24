//! The question before anything that takes long, needs a password or can't be undone.

use std::time::Duration;

use ratatui::crossterm::event::KeyCode;
use ratatui::style::{Modifier, Style};

use super::canvas::Canvas;
use super::drawn::{Click, View};
use super::scroll::{At, List};
use super::text::{sentences, width, wrap};
use crate::model::Release;

/// Space inside the frame, and where the second column of a list starts.
const PAD: u16 = 3;
const DETAIL: u16 = 23;
const MAX_WIDTH: u16 = 68;
/// An Enter or a click that comes sooner was not meant for the question: the second one of a double
/// click, or the first repeat of a key that is held down, which comes after about half a second.
const SETTLE: Duration = Duration::from_millis(700);

/// What the user agrees to.
#[derive(Debug, Clone, PartialEq)]
pub enum Confirm {
    /// Exactly the lines the question lists. More sizes may arrive while it is open.
    Clean(Vec<&'static str>),
    Terminal(String),
    ReadSmart(String),
    StressTest,
    DiskTest,
    UpdateSehatop(Release),
}

pub enum Answer {
    /// Still thinking.
    Open,
    Confirmed,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Dialog {
    title: String,
    text: String,
    body: Body,
    /// Label of the first button; the second is always "Cancel".
    button: String,
    cancel_chosen: bool,
    at: At,
    /// When it was on the screen for the first time.
    shown: Option<Duration>,
    pub confirm: Confirm,
}

#[derive(Debug, Clone, PartialEq)]
enum Body {
    Nothing,
    /// Shown in full, however long it is.
    Command(String),
    /// What will be cleaned and how, then every folder that goes.
    List(Vec<(String, String)>, Vec<String>),
}

impl Dialog {
    pub fn new(title: String, text: String, button: &str, confirm: Confirm) -> Dialog {
        Dialog {
            title,
            text,
            body: Body::Nothing,
            button: button.to_string(),
            cancel_chosen: false,
            at: At::top(),
            shown: None,
            confirm,
        }
    }

    /// Start on "Cancel".
    pub fn careful(self) -> Dialog {
        Dialog { cancel_chosen: true, ..self }
    }

    pub fn command(self, command: String) -> Dialog {
        Dialog { body: Body::Command(command), ..self }
    }

    pub fn list(self, rows: Vec<(String, String)>, folders: Vec<String>) -> Dialog {
        Dialog { body: Body::List(rows, folders), ..self }
    }

    /// It is on the screen now.
    pub fn shown(&mut self, now: Duration) {
        self.shown.get_or_insert(now);
    }

    /// Nobody can answer what was never on the screen.
    pub fn was_shown(&self) -> bool {
        self.shown.is_some()
    }

    /// It is there for long enough that an Enter or a click is meant for it.
    pub fn settled(&self, now: Duration) -> bool {
        self.shown.is_some_and(|shown| now.saturating_sub(shown) >= SETTLE)
    }

    pub fn on_key(&mut self, code: KeyCode, window: u16, height: u16) -> Answer {
        match code {
            KeyCode::Esc => return Answer::Cancelled,
            KeyCode::Enter if self.cancel_chosen => return Answer::Cancelled,
            KeyCode::Enter => return Answer::Confirmed,
            KeyCode::Left | KeyCode::Right | KeyCode::Tab | KeyCode::BackTab => {
                self.cancel_chosen = !self.cancel_chosen;
            }
            code => {
                self.at = Layout::new(self, window, height).list.step(code, self.at);
            }
        }
        Answer::Open
    }

    pub fn scroll(&mut self, rows: isize, window: u16, height: u16) {
        self.at = Layout::new(self, window, height).list.scroll(self.at, rows);
    }
}

/// Sizes and wrapped texts for one window size.
struct Layout {
    width: u16,
    height: u16,
    /// Everything between title and buttons.
    lines: Vec<Line>,
    list: List,
}

#[derive(Default)]
struct Line {
    first: String,
    /// Second column, muted.
    second: String,
    muted: bool,
}

impl Layout {
    fn new(dialog: &Dialog, window: u16, height: u16) -> Layout {
        let width = MAX_WIDTH.min(window.saturating_sub(4));
        let room = usize::from(width.saturating_sub(2 * PAD));
        let text = sentences(&dialog.text, room).into_iter();
        let mut lines: Vec<Line> = text.map(|first| Line { first, muted: true, ..Line::default() }).collect();
        if dialog.body != Body::Nothing {
            lines.push(Line::default());
        }
        match &dialog.body {
            Body::Nothing => {}
            Body::Command(command) => {
                lines.extend(wrap(command, room).into_iter().map(|first| Line { first, ..Line::default() }));
            }
            Body::List(rows, folders) => {
                for (name, how) in rows {
                    let how = wrap(how, usize::from(width.saturating_sub(DETAIL + PAD)));
                    let names = std::iter::once(name.clone()).chain(std::iter::repeat(String::new()));
                    lines.extend(names.zip(how).map(|(first, second)| Line { first, second, muted: false }));
                }
                if !folders.is_empty() {
                    lines.push(Line::default());
                }
                let folders = folders.iter().flat_map(|folder| wrap(folder, room));
                lines.extend(folders.map(|first| Line { first, muted: true, ..Line::default() }));
            }
        }
        // Frame, blank and title above; two blanks, buttons, blank and frame below. The first of the
        // two blanks says how much is below, when there is more than fits.
        let fixed = 8;
        let list = List::text(usize::from(height).saturating_sub(fixed - 1), lines.len());
        let height = height.min((fixed + lines.len()) as u16);
        Layout { width, height, lines, list }
    }
}

pub fn draw(dialog: &Dialog, c: &mut Canvas) {
    let layout = Layout::new(dialog, c.width(), c.height());
    let (w, h) = (layout.width, layout.height);
    let (left, top) = ((c.width() - w) / 2, (c.height() - h) / 2);
    let (muted, plain) = (c.theme.muted(), Style::new());
    c.clear(left, top, w, h);
    c.frame(left, top, w, h, muted);
    c.wheel(View::Dialog);
    (top..top + h).for_each(|y| c.click(left, y, w, Click::Question));

    let x = left + PAD;
    let end = left + w - PAD;
    let list = &layout.list;
    let title_end = c.above(end, top + 2, list.first(dialog.at));
    c.put_fit(x, top + 2, &dialog.title, title_end, plain.add_modifier(Modifier::BOLD));
    let lines = layout.lines.iter().skip(list.first(dialog.at)).take(list.height());
    for (y, line) in (top + 3..).zip(lines) {
        let stop = if line.second.is_empty() { end } else { left + DETAIL - 1 };
        c.put_fit(x, y, &line.first, stop, if line.muted { muted } else { plain });
        c.put(left + DETAIL, y, &line.second, muted);
    }
    c.more(x, top + 3 + list.height() as u16, list.below(dialog.at));

    let y = top + h - 3;
    let styles = if dialog.cancel_chosen { (plain, c.theme.button()) } else { (c.theme.button(), plain) };
    let ok = c.put(x, y, &format!(" {} ", dialog.button), styles.0);
    c.click(x, y, ok - x, Click::Button { cancel: false });
    // Both labels keep their place when the choice moves, so only the colour changes.
    let after = c.put(ok + 1, y, c.lang.t(" Cancel ", " Batal "), styles.1);
    c.click(ok + 1, y, after - ok - 1, Click::Button { cancel: true });
    let mut hint = c.lang.t("←→ choose, Enter", "←→ pilih, Enter").to_string();
    if list.scrolls() {
        hint = format!("{}, {hint}", c.lang.t("↑↓ see all", "↑↓ gulir"));
    }
    if usize::from(after) + 1 + width(&hint) <= end.into() {
        c.put_right(end, y, &hint, muted);
    }
}

#[cfg(test)]
mod tests {
    use super::super::app::Effect;
    use super::super::fixtures::{app, checks, key, keys, lines, open, render, with_checks};
    use super::*;
    use crate::checks::{ActionKind, Check};
    use crate::lang::Lang::{En, Id};

    const LONG: &str = "sudo mkdir -p /etc/systemd/system/fstrim.timer.d && printf '[Timer]\\nOnCalendar=\\nOnCalendar=daily\\n' | sudo tee /etc/systemd/system/fstrim.timer.d/daily.conf && sudo systemctl daemon-reload";

    fn with_command(command: &str) -> Vec<Check> {
        let mut list = checks();
        let boot = list.iter_mut().find(|c| c.id == "boot").unwrap();
        boot.detail.actions[0].kind =
            ActionKind::Terminal { command: command.into(), note: "Repairs the boot partition.".into() };
        list
    }

    /// What stands between the left and right line of the frame.
    fn inside(page: &[String]) -> Vec<String> {
        page.iter()
            .filter_map(|l| Some(l.split_once('│')?.1.rsplit_once('│')?.0.trim().to_string()))
            .collect()
    }

    #[test]
    fn a_long_command_is_shown_in_full() {
        for lang in [En, Id] {
            for (w, h) in [(60, 24), (80, 24), (100, 28)] {
                let mut a = with_checks(app(lang), with_command(LONG));
                open(&mut a, "boot");
                key(&mut a, KeyCode::Enter);
                let shown = inside(&lines(&render(&mut a, w, h))).concat().replace(' ', "");
                assert!(shown.contains(&LONG.replace(' ', "")), "{shown}");
                assert_eq!(key(&mut a, KeyCode::Enter), [Effect::Terminal(LONG.into())]);
                assert!(a.dialog.is_none());
            }
        }
    }

    #[test]
    fn a_command_taller_than_the_window_can_be_scrolled() {
        let command = (0..30).map(|i| format!("echo {i}")).collect::<Vec<_>>().join("\n");
        let mut a = with_checks(app(En), with_command(&command));
        open(&mut a, "boot");
        key(&mut a, KeyCode::Enter);
        let page = lines(&render(&mut a, 60, 16)).join("\n");
        assert!(page.contains("echo 0 ") && !page.contains("echo 29") && page.contains("Cancel"));
        // Of the note, a blank row and 30 lines, eight are in view.
        assert!(page.contains("│  ↓ 24 more lines  ") && page.matches("more line").count() == 1, "{page}");
        // The same for what is above, in the row of the title.
        keys(&mut a, KeyCode::Down, 3);
        let page = lines(&render(&mut a, 60, 16)).join("\n");
        assert!(page.contains("  ↑ 3 more lines  │") && page.contains("│  ↓ 21 more lines  "), "{page}");
        keys(&mut a, KeyCode::Down, 40);
        let page = lines(&render(&mut a, 60, 16)).join("\n");
        assert!(!page.contains("echo 0 ") && page.contains("echo 29") && page.contains("Cancel"), "{page}");
        assert!(page.contains("↑ 24 more lines") && page.matches("more line").count() == 1, "{page}");
        // One press goes back at once, however often down was pressed.
        key(&mut a, KeyCode::Up);
        assert!(!lines(&render(&mut a, 60, 16)).join("\n").contains("echo 29"));
    }

    #[test]
    fn arrows_and_tab_choose_and_escape_cancels() {
        let mut a = with_checks(app(En), with_command("true"));
        open(&mut a, "boot");
        for cancel in
            [vec![KeyCode::Esc], vec![KeyCode::Right, KeyCode::Enter], vec![KeyCode::BackTab, KeyCode::Enter]]
        {
            key(&mut a, KeyCode::Enter);
            assert!(a.dialog.is_some());
            for code in cancel {
                assert!(key(&mut a, code).is_empty());
            }
            assert!(a.dialog.is_none() && a.in_pane());
        }
        key(&mut a, KeyCode::Enter);
        keys(&mut a, KeyCode::Tab, 2);
        assert_eq!(key(&mut a, KeyCode::Enter), [Effect::Terminal("true".into())]);
    }

    #[test]
    fn the_buttons_stay_in_place_and_only_the_chosen_one_is_marked() {
        let mut a = with_checks(app(En), with_command("true"));
        open(&mut a, "boot");
        key(&mut a, KeyCode::Enter);
        let before = render(&mut a, 80, 24);
        key(&mut a, KeyCode::Right);
        let after = render(&mut a, 80, 24);
        assert_eq!(lines(&before), lines(&after));
        let marked = |b: &ratatui::buffer::Buffer| -> String {
            b.content.iter().filter(|c| c.modifier.contains(Modifier::REVERSED)).map(|c| c.symbol()).collect()
        };
        assert_eq!(marked(&before), " Run ");
        assert_eq!(marked(&after), " Cancel ");
    }
}
