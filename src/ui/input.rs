//! Keys and the mouse. The same keys do the same on every page, and a click does what the key for
//! it does.

use std::time::Duration;

use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};

use super::app::{App, Effect, Page};
use super::cleanup::still_cleaning;
use super::detail::{self, Pane};
use super::dialog::Answer;
use super::drawn::{Click, View};
use super::health;
use super::layout::{Focus, Layout};
use super::message::Tone;
use super::scroll::At;
use crate::checks::ActionKind;

/// Rows for one step of the wheel.
const WHEEL: isize = 3;

/// A key that is held down repeats faster than this, even at five times a second or when the
/// connection stalls for a moment. Someone who presses it again and again is slower.
const REPEAT: Duration = Duration::from_millis(300);

/// `h`, `j`, `k` and `l` are the arrows for those who are used to them.
fn plain(code: KeyCode) -> KeyCode {
    match code {
        KeyCode::Char('h') => KeyCode::Left,
        KeyCode::Char('j') => KeyCode::Down,
        KeyCode::Char('k') => KeyCode::Up,
        KeyCode::Char('l') => KeyCode::Right,
        code => code,
    }
}

impl App {
    pub fn on_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        if key.kind == KeyEventKind::Release {
            return Vec::new();
        }
        self.dirty = true;
        let repeated = self.is_repeated(&key);
        let held =
            key.modifiers.intersection(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER);
        if (key.code, held) == (KeyCode::Char('c'), KeyModifiers::CONTROL) {
            return self.quit();
        }
        if std::mem::take(&mut self.help) || !held.is_empty() {
            return Vec::new();
        }
        if key.code == KeyCode::Char('q') {
            return self.quit();
        }
        if self.too_small() {
            return Vec::new();
        }
        // Keys act on the page as the user sees it, which a message has made shorter.
        let layout = self.layout();
        let code = plain(key.code);
        self.settle_message(code == KeyCode::Esc);
        if code == KeyCode::Char('?') {
            self.help = true;
            return Vec::new();
        }
        if self.dialog.is_some() {
            return self.dialog_key(code, repeated);
        }
        if self.testing() {
            return self.test_key(code);
        }
        match code {
            KeyCode::Tab => self.turn_page(1),
            KeyCode::BackTab => self.turn_page(Page::ALL.len() - 1),
            KeyCode::Char('r') => self.reload(),
            KeyCode::Char('u') => self.undo(),
            code => match self.page {
                Page::Health => self.health_key(code, &layout),
                Page::CleanUp => self.cleanup_key(code, &layout),
                Page::History => {
                    self.history.on_key(code, self.lang, &layout);
                    Vec::new()
                }
            },
        }
    }

    /// Is this Enter held down? Few terminals say so.
    fn is_repeated(&mut self, key: &KeyEvent) -> bool {
        let last = if key.code == KeyCode::Enter { self.last_enter.replace(self.clock) } else { None };
        key.kind == KeyEventKind::Repeat || last.is_some_and(|last| self.clock.saturating_sub(last) < REPEAT)
    }

    /// The user did something, so a remark about the last key is over. A result stays until it is
    /// put away, something else is said, or the page changes.
    fn settle_message(&mut self, put_away: bool) {
        if put_away || self.message.as_ref().is_some_and(|message| message.tone == Tone::Plain) {
            self.message = None;
        }
    }

    fn quit(&mut self) -> Vec<Effect> {
        // What still waits for a password simply doesn't run then.
        if self.cleanup.cleaning() && !self.cleanup.waiting() {
            self.say(Tone::Plain, still_cleaning(self.lang));
            return Vec::new();
        }
        vec![Effect::Quit]
    }

    fn turn_page(&mut self, steps: usize) -> Vec<Effect> {
        let now = Page::ALL.iter().position(|p| *p == self.page).unwrap_or(0);
        self.go(Page::ALL[(now + steps) % Page::ALL.len()])
    }

    fn health_key(&mut self, code: KeyCode, layout: &Layout) -> Vec<Effect> {
        let back = matches!(code, KeyCode::Esc | KeyCode::Left);
        if self.test.is_some() {
            if back || code == KeyCode::Enter {
                self.test = None;
            }
        } else if let Some(guide) = &mut self.pane.guide {
            if back {
                self.pane.guide = None;
            } else {
                guide.on_key(code, layout.pane());
            }
        } else if self.focus == Focus::Pane {
            return self.pane_key(code, layout);
        } else {
            return self.list_key(code, layout);
        }
        Vec::new()
    }

    fn list_key(&mut self, code: KeyCode, layout: &Layout) -> Vec<Effect> {
        match code {
            KeyCode::Right | KeyCode::Enter => self.enter_pane(),
            // In a narrow window nobody can see here what the numbers stand for.
            KeyCode::Char(c @ '1'..='9') if layout.split.is_some() => {
                return self.run_action(c as usize - '1' as usize, layout.pane());
            }
            code => {
                let at = self.selected.at(&self.check_ids());
                self.select_check(health::list(&self.checks, layout.list()).step(code, at));
            }
        }
        Vec::new()
    }

    fn enter_pane(&mut self) {
        if !self.checks.is_empty() {
            self.selected.pin(&self.check_ids());
            // A line with nothing else to do must not wait for one more Enter to be hidden.
            let hides = matches!(self.selected_action().map(|a| &a.kind), Some(ActionKind::PutAside(_)));
            self.pane.moved = hides && (self.pane.moved || !self.pane.entered);
            self.pane.entered = true;
            self.focus = Focus::Pane;
        }
    }

    /// The details always belong to the selected check.
    pub fn select_check(&mut self, at: At) {
        let ids = self.check_ids();
        if at.line != self.selected.index(&ids) {
            self.pane = Pane::default();
        }
        self.selected.go(&ids, at);
    }

    fn pane_key(&mut self, code: KeyCode, layout: &Layout) -> Vec<Effect> {
        match code {
            KeyCode::Esc | KeyCode::Left => self.focus = Focus::List,
            KeyCode::Enter => return self.run_action(self.pane.at.line, layout.pane()),
            KeyCode::Char(c @ '1'..='9') => {
                return self.run_action(c as usize - '1' as usize, layout.pane());
            }
            code => {
                self.pane.moved = false;
                if let Some(check) = self.selected_check() {
                    let list = detail::list(check, self.lang, layout.pane());
                    self.pane.at = list.step(code, self.pane.at);
                }
            }
        }
        Vec::new()
    }

    fn cleanup_key(&mut self, code: KeyCode, layout: &Layout) -> Vec<Effect> {
        let lang = self.lang;
        match code {
            KeyCode::Char(' ') => self.tick(layout),
            KeyCode::Enter if self.cleanup.waiting() => return self.cleanup.ask_password(),
            KeyCode::Enter if self.cleanup.cleaning() => self.say(Tone::Plain, still_cleaning(lang)),
            KeyCode::Enter if !self.cleanup.can_clean() => {}
            KeyCode::Enter if self.cleanup.chosen().is_empty() => {
                self.say(Tone::Plain, lang.t("Tick something with Space first", "Centang dulu dengan Spasi"));
            }
            KeyCode::Enter => self.dialog = Some(self.cleanup.dialog(lang)),
            code => self.cleanup.on_key(code, lang, layout),
        }
        Vec::new()
    }

    fn tick(&mut self, layout: &Layout) {
        if let Some(why_not) = self.cleanup.toggle(self.lang, layout) {
            self.say(Tone::Plain, why_not);
        }
    }

    /// Keys that wait together arrive before the next frame, and Enter may still be held down from
    /// opening the question. Both must not answer it.
    fn dialog_key(&mut self, code: KeyCode, repeated: bool) -> Vec<Effect> {
        let Some(dialog) = self.dialog.as_ref().filter(|dialog| dialog.was_shown()) else {
            return Vec::new();
        };
        if code == KeyCode::Enter && (repeated || !dialog.settled(self.clock)) {
            return Vec::new();
        }
        self.answer(code)
    }

    fn click_question(&mut self, x: u16, y: u16) -> Vec<Effect> {
        if !self.dialog.as_ref().is_some_and(|dialog| dialog.settled(self.clock)) {
            return Vec::new();
        }
        let confirmed = match self.drawn.click_at(x, y) {
            Some(Click::Question) => return Vec::new(),
            click => click == Some(Click::Button { cancel: false }),
        };
        self.dirty = true;
        let dialog = self.dialog.take().filter(|_| confirmed);
        dialog.map_or(Vec::new(), |dialog| self.confirmed(dialog.confirm))
    }

    fn answer(&mut self, code: KeyCode) -> Vec<Effect> {
        let Some(dialog) = &mut self.dialog else { return Vec::new() };
        match dialog.on_key(code, self.width, self.height) {
            Answer::Open => return Vec::new(),
            Answer::Cancelled => self.dialog = None,
            Answer::Confirmed => {
                if let Some(dialog) = self.dialog.take() {
                    return self.confirmed(dialog.confirm);
                }
            }
        }
        Vec::new()
    }

    fn test_key(&mut self, code: KeyCode) -> Vec<Effect> {
        match &mut self.test {
            Some(test) if code == KeyCode::Esc && !test.stopping => {
                test.stopping = true;
                vec![Effect::StopTest]
            }
            _ => Vec::new(),
        }
    }

    // --------------------------------------------------------------- mouse

    pub fn on_mouse(&mut self, mouse: MouseEvent) -> Vec<Effect> {
        let (x, y) = (mouse.column, mouse.row);
        match mouse.kind {
            // Held keys belong to the terminal: Shift selects text, Ctrl often opens links.
            MouseEventKind::Down(MouseButton::Left) if mouse.modifiers.is_empty() => {
                return self.on_click(x, y);
            }
            MouseEventKind::ScrollUp => self.on_wheel(x, y, -WHEEL),
            MouseEventKind::ScrollDown => self.on_wheel(x, y, WHEEL),
            _ => {}
        }
        Vec::new()
    }

    fn on_click(&mut self, x: u16, y: u16) -> Vec<Effect> {
        // Something changed since the last frame, so the user meant what is no longer there.
        if self.dirty {
            return Vec::new();
        }
        if self.help {
            (self.help, self.dirty) = (false, true);
            return Vec::new();
        }
        if self.dialog.is_some() {
            return self.click_question(x, y);
        }
        let Some(click) = self.drawn.click_at(x, y) else { return Vec::new() };
        self.dirty = true;
        match click {
            Click::Key(code) => return self.on_key(code.into()),
            // The keys for these wait until the test is over, too.
            _ if self.testing() => return Vec::new(),
            _ => {}
        }
        let layout = self.layout();
        self.settle_message(false);
        match (click, self.page) {
            (Click::Page(page), now) if page != now => return self.go(page),
            (Click::Action(index), _) => {
                // Whoever points at an action has seen it.
                self.pane.moved = false;
                return self.run_action(index, layout.pane());
            }
            (Click::Line(index), Page::Health) => self.click_check(index, &layout),
            (Click::Line(index), Page::CleanUp) => self.cleanup.select(index, &layout),
            (Click::Tick(index), _) => {
                self.cleanup.select(index, &layout);
                self.tick(&layout);
            }
            (Click::Line(index), Page::History) => self.history.select(index, self.lang, &layout),
            (Click::Notes, _) => self.history.open_notes(self.lang),
            _ => {}
        }
        Vec::new()
    }

    /// Beside the pane a click selects the line. In a narrow window it opens it, because there is
    /// nothing else to do with a line.
    fn click_check(&mut self, index: usize, layout: &Layout) {
        (self.test, self.pane.guide) = (None, None);
        let at = self.selected.at(&self.check_ids());
        self.select_check(health::list(&self.checks, layout.list()).pick(at, index));
        self.selected.pin(&self.check_ids());
        self.focus = Focus::List;
        if layout.split.is_none() {
            self.enter_pane();
        }
    }

    /// Scroll what is under the pointer. The selection stays where it is.
    fn on_wheel(&mut self, x: u16, y: u16, rows: isize) {
        let Some(view) = self.drawn.view_at(x, y) else { return };
        self.dirty = true;
        let layout = self.layout();
        match (view, self.page) {
            (View::Dialog, _) => {
                if let Some(dialog) = &mut self.dialog {
                    dialog.scroll(rows, self.width, self.height);
                }
            }
            (View::Pane, Page::Health) if self.test.is_some() => {}
            (View::Pane, Page::Health) => {
                if let Some(guide) = &mut self.pane.guide {
                    guide.scroll(rows, layout.pane());
                } else if let Some(check) = self.selected_check() {
                    let list = detail::list(check, self.lang, layout.pane());
                    self.pane.at = list.scroll(self.pane.at, rows);
                }
            }
            (View::List, Page::Health) => {
                let ids = self.check_ids();
                let list = health::list(&self.checks, layout.list());
                self.selected.go(&ids, list.scroll(self.selected.at(&ids), rows));
            }
            (view, Page::CleanUp) => self.cleanup.scroll(view, rows, self.lang, &layout),
            (view, Page::History) => self.history.scroll(rows, view, self.lang, &layout),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::app::Event;
    use super::super::fixtures::{
        app, bar, checks, click, item, items, key, keys, lines, mouse, notes, open, page, pane, render,
        trends, with_checks,
    };
    use super::super::message::Undo;
    use super::*;
    use crate::checks::Check;
    use crate::clean::ScanEvent;
    use crate::lang::Lang::En;

    fn press(app: &mut App, code: KeyCode, held: KeyModifiers) -> Vec<Effect> {
        app.on_key(KeyEvent::new(code, held))
    }

    #[test]
    fn q_and_ctrl_c_quit_from_everywhere() {
        let mut a = with_checks(app(En), checks());
        open(&mut a, "boot");
        key(&mut a, KeyCode::Enter);
        assert!(a.dialog.is_some());
        assert_eq!(press(&mut a, KeyCode::Char('c'), KeyModifiers::CONTROL), [Effect::Quit]);
        assert_eq!(key(&mut a, KeyCode::Char('q')), [Effect::Quit]);
        a.resize(20, 5);
        assert_eq!(key(&mut a, KeyCode::Char('q')), [Effect::Quit]);
        // Held keys are not the plain keys: Alt+Enter must not confirm anything.
        a.resize(100, 28);
        assert!(press(&mut a, KeyCode::Enter, KeyModifiers::ALT).is_empty());
        assert!(a.dialog.is_some());
    }

    #[test]
    fn tab_goes_round_the_pages_and_searches_only_once() {
        let mut a = with_checks(app(En), checks());
        assert_eq!(key(&mut a, KeyCode::Tab), [Effect::Scan]);
        assert_eq!(a.page, Page::CleanUp);
        assert!(key(&mut a, KeyCode::Tab).is_empty());
        assert_eq!(a.page, Page::History);
        key(&mut a, KeyCode::Tab);
        assert_eq!(a.page, Page::Health);
        key(&mut a, KeyCode::BackTab);
        assert_eq!(a.page, Page::History);
        assert!(key(&mut a, KeyCode::BackTab).is_empty(), "the search is already running");
        assert_eq!(a.page, Page::CleanUp);
        // Left and right go in and out, never to another page.
        for code in [KeyCode::Right, KeyCode::Left, KeyCode::Left] {
            key(&mut a, code);
            assert_eq!(a.page, Page::CleanUp);
        }
    }

    #[test]
    fn letters_and_arrows_go_in_and_out() {
        for (w, h) in [(80, 24), (113, 33)] {
            for (into, out) in [
                (KeyCode::Right, KeyCode::Left),
                (KeyCode::Enter, KeyCode::Esc),
                (KeyCode::Char('l'), KeyCode::Char('h')),
            ] {
                let mut a = with_checks(app(En), checks());
                a.resize(w, h);
                key(&mut a, into);
                assert!(a.in_pane());
                key(&mut a, KeyCode::Char('j'));
                assert_eq!((a.pane.at.line, a.selected.index(&a.check_ids())), (1, 0));
                key(&mut a, out);
                assert!(!a.in_pane());
                key(&mut a, out);
                assert_eq!(a.page, Page::Health);
                key(&mut a, KeyCode::Char('j'));
                assert_eq!(a.selected.index(&a.check_ids()), 1);
            }
        }
    }

    #[test]
    fn enter_runs_nothing_that_a_long_message_hides() {
        let mut list = checks();
        list[4].detail.text = "This is the first sentence. This is the second one.".into();
        let mut a = with_checks(app(En), list);
        a.resize(60, 16);
        open(&mut a, "updates");
        a.on_event(Event::TerminalDone("sudo x".into(), Err("word ".repeat(100))));
        let hidden = lines(&render(&mut a, 60, 16)).join("\n");
        assert!(!hidden.contains("Update sehatop"), "{hidden}");
        assert!(key(&mut a, KeyCode::Enter).is_empty() && a.dialog.is_none(), "now it is in view");
        assert!(lines(&render(&mut a, 60, 16)).join("\n").contains("Update sehatop"));
        key(&mut a, KeyCode::Enter);
        assert!(a.dialog.is_some());
    }

    #[test]
    fn a_result_stays_until_it_is_put_away() {
        let done = |a: &mut App| {
            a.on_event(Event::TerminalDone("sudo x".into(), Ok(())));
            assert_eq!(bar(a, 113, 33), "✓ The command ended without an error.");
        };
        let mut a = with_checks(app(En), checks());
        done(&mut a);
        for code in [KeyCode::Down, KeyCode::Right, KeyCode::Left, KeyCode::Char('?'), KeyCode::Char('?')] {
            key(&mut a, code);
            assert_eq!(bar(&mut a, 113, 33), "✓ The command ended without an error.", "{code:?}");
        }
        key(&mut a, KeyCode::Esc);
        assert_eq!(bar(&mut a, 113, 33), "");
        done(&mut a);
        key(&mut a, KeyCode::Tab);
        assert_ne!(bar(&mut a, 113, 33), "✓ The command ended without an error.");
        // A remark about a key goes with the next one.
        a.on_event(Event::Scan(ScanEvent::Item(item("rust", None, true))));
        key(&mut a, KeyCode::Char(' '));
        assert_eq!(bar(&mut a, 113, 33), "Still measuring this one");
        key(&mut a, KeyCode::Down);
        assert_eq!(bar(&mut a, 113, 33), "");
    }

    #[test]
    fn undo_runs_what_the_message_brought_and_only_once() {
        let mut a = with_checks(app(En), checks());
        assert!(key(&mut a, KeyCode::Char('u')).is_empty());
        a.say(Tone::Good, "The profile is Balanced");
        assert!(key(&mut a, KeyCode::Char('u')).is_empty());
        assert!(a.message().is_some(), "nothing to undo, so the result stays");
        a.message.as_mut().unwrap().undo = Some(Undo::BringBack("battery", vec![]));
        assert_eq!(key(&mut a, KeyCode::Char('u')), [Effect::PutAside("battery", Some(vec![]))]);
        assert!(key(&mut a, KeyCode::Char('u')).is_empty());
    }

    #[test]
    fn any_key_or_click_puts_the_list_of_keys_away_and_does_nothing_else() {
        let mut a = with_checks(app(En), checks());
        let before = lines(&render(&mut a, 113, 33));
        for code in [KeyCode::Char('q'), KeyCode::Enter, KeyCode::Char('4'), KeyCode::Tab, KeyCode::Char('?')]
        {
            key(&mut a, KeyCode::Char('?'));
            assert!(lines(&render(&mut a, 113, 33)).join("").contains("All keys"));
            assert!(key(&mut a, code).is_empty());
            assert_eq!(lines(&render(&mut a, 113, 33)), before);
        }
        key(&mut a, KeyCode::Char('?'));
        render(&mut a, 113, 33);
        assert!(mouse(&mut a, LEFT, (6, 1)).is_empty());
        assert_eq!(lines(&render(&mut a, 113, 33)), before);
        // It also lies on top of a question, which is still there afterwards.
        key(&mut a, KeyCode::Char('4'));
        key(&mut a, KeyCode::Char('?'));
        assert!(key(&mut a, KeyCode::Enter).is_empty() && a.dialog.is_some());
    }

    /// Everything that asks before it runs something, with the question just opened by Enter.
    fn questions() -> Vec<App> {
        let mut cleaning = searched(100, 28);
        press(&mut cleaning, KeyCode::Enter, KeyModifiers::NONE);
        let mut all = vec![cleaning];
        // A load test, a command in the terminal, reading the SSD, and an update of sehatop.
        for (id, action) in [("cooling", 3), ("boot", 0), ("ssd", 1), ("updates", 1)] {
            let mut a = full(100, 28);
            open(&mut a, id);
            keys(&mut a, KeyCode::Down, action);
            press(&mut a, KeyCode::Enter, KeyModifiers::NONE);
            all.push(a);
        }
        for a in &all {
            assert!(a.dialog.is_some());
        }
        all
    }

    /// Enter arrives this much later, and nobody has drawn anything in between.
    fn enter_after(a: &mut App, ms: u64) -> Vec<Effect> {
        a.clock += Duration::from_millis(ms);
        press(a, KeyCode::Enter, KeyModifiers::NONE)
    }

    #[test]
    fn nothing_answers_a_question_before_it_was_on_the_screen() {
        for mut a in questions() {
            // However long the first frame takes.
            assert!(enter_after(&mut a, 5).is_empty() && enter_after(&mut a, 5000).is_empty());
            for code in [KeyCode::Tab, KeyCode::Left, KeyCode::Esc] {
                assert!(press(&mut a, code, KeyModifiers::NONE).is_empty());
            }
            // Neither the list of keys nor a window that is too small shows it.
            a.help = true;
            render(&mut a, 100, 28);
            a.help = false;
            render(&mut a, 30, 8);
            a.resize(100, 28);
            assert!(enter_after(&mut a, 5000).is_empty() && a.dialog.is_some());

            // The second Enter of two quick ones comes too early even now.
            render(&mut a, 100, 28);
            assert!(enter_after(&mut a, 200).is_empty() && a.dialog.is_some());
            // The question still starts where it did, and one that is meant for it works.
            assert_eq!(enter_after(&mut a, 600).len(), 1);
            assert!(a.dialog.is_none());
        }
    }

    #[test]
    fn an_enter_that_is_held_down_never_confirms() {
        for mut a in questions() {
            render(&mut a, 100, 28);
            assert!(enter_after(&mut a, 500).is_empty());
            // The usual rate, and five times a second for three seconds.
            for wait in [33; 100].into_iter().chain([200; 15]) {
                assert!(enter_after(&mut a, wait).is_empty() && a.dialog.is_some());
                render(&mut a, 100, 28);
            }
            // Some terminals say so themselves.
            let mut held = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
            held.kind = KeyEventKind::Repeat;
            a.clock += Duration::from_secs(5);
            assert!(a.on_key(held).is_empty() && a.dialog.is_some());
            assert_eq!(enter_after(&mut a, 400).len(), 1);
        }
    }

    #[test]
    fn someone_who_presses_enter_several_times_gets_through() {
        for mut a in questions() {
            render(&mut a, 100, 28);
            // The one that comes too early doesn't make the next one wait any longer.
            assert!(enter_after(&mut a, 400).is_empty() && a.dialog.is_some());
            assert_eq!(enter_after(&mut a, 400).len(), 1);
            assert!(a.dialog.is_none());
        }
    }

    #[test]
    fn a_question_can_be_closed_as_soon_as_it_is_there() {
        for mut a in questions() {
            render(&mut a, 100, 28);
            assert!(press(&mut a, KeyCode::Esc, KeyModifiers::NONE).is_empty() && a.dialog.is_none());
        }
    }

    #[test]
    fn the_place_survives_a_change_of_the_window() {
        let mut a = with_checks(app(En), checks());
        a.resize(113, 33);
        keys(&mut a, KeyCode::Down, 7);
        key(&mut a, KeyCode::Right);
        key(&mut a, KeyCode::Down);
        let place = |a: &App| (a.selected.index(&a.check_ids()), a.focus, a.pane.at.line);
        assert_eq!(place(&a), (7, Focus::Pane, 1));
        let wide = lines(&render(&mut a, 113, 33));
        // Narrow: the pane had the keys, so its page is what the user sees.
        assert!(pane(&mut a, 80, 24)[0].starts_with("✓ SSD: Wear is still low"));
        // Even a window that is too small for anything changes nothing.
        render(&mut a, 30, 8);
        assert_eq!(lines(&render(&mut a, 113, 33)), wide);
        assert_eq!(place(&a), (7, Focus::Pane, 1));

        // With the keys in the list the narrow window shows the list.
        key(&mut a, KeyCode::Left);
        assert!(page(&mut a, 80, 24)[0].contains("things need attention"));
        assert_eq!(place(&a), (7, Focus::List, 1));
    }

    #[test]
    fn a_test_that_ends_gives_the_place_back() {
        for from_the_list in [true, false] {
            let mut a = with_checks(app(En), checks());
            a.resize(113, 33);
            if !from_the_list {
                key(&mut a, KeyCode::Right);
            }
            let focus = a.focus;
            key(&mut a, KeyCode::Char('4'));
            assert_eq!(key(&mut a, KeyCode::Enter), [Effect::StressTest]);
            assert_eq!(pane(&mut a, 113, 33)[0], "Load test");
            assert!(page(&mut a, 113, 33)[2].starts_with("▲ Cooling"), "the list stays");
            assert_eq!(pane(&mut a, 80, 24)[0], "Load test");
            a.on_event(Event::StressDone(None));
            assert_eq!((a.focus, a.selected.index(&a.check_ids()), a.pane.at.line), (focus, 0, 3));
        }
    }

    // --------------------------------------------------------------- mouse

    const LEFT: MouseEventKind = MouseEventKind::Down(MouseButton::Left);

    /// Everything has something on it, and the window has this size.
    fn full(w: u16, h: u16) -> App {
        let mut a = with_checks(app(En), checks());
        a.set_history(trends(), "Disk use is up since 12 Dec".into(), notes());
        a.resize(w, h);
        a
    }

    /// The page Clean up after its search.
    fn searched(w: u16, h: u16) -> App {
        let mut a = full(w, h);
        click(&mut a, Click::Page(Page::CleanUp));
        for item in items() {
            a.on_event(Event::Scan(ScanEvent::Item(item)));
        }
        a.on_event(Event::Scan(ScanEvent::Done));
        a
    }

    #[test]
    fn a_click_does_what_the_key_does() {
        for (w, h) in [(80, 24), (113, 33)] {
            let mut a = full(w, h);
            assert_eq!(click(&mut a, Click::Page(Page::CleanUp)), [Effect::Scan]);
            assert_eq!(a.page, Page::CleanUp);
            a.on_event(Event::Scan(ScanEvent::Done));
            click(&mut a, Click::Page(Page::Health));
            click(&mut a, Click::Line(0));
            assert_eq!(a.in_pane(), !a.wide(), "only a narrow window opens it");
            // An action asks first where its key does.
            assert!(click(&mut a, Click::Action(3)).is_empty() && a.dialog.is_some());
            assert!(click(&mut a, Click::Button { cancel: true }).is_empty() && a.dialog.is_none());
            assert!(matches!(click(&mut a, Click::Action(0))[..], [Effect::Apply(_)]));
            click(&mut a, Click::Action(3));
            assert_eq!(click(&mut a, Click::Button { cancel: false }), [Effect::StressTest]);
            // A running test only listens to its own hint, and to nothing behind it.
            assert!(click(&mut a, Click::Page(Page::History)).is_empty());
            assert_eq!(a.page, Page::Health);
            assert_eq!(click(&mut a, Click::Key(KeyCode::Esc)), [Effect::StopTest]);
            a.on_event(Event::StressDone(None));
            assert_eq!(click(&mut a, Click::Key(KeyCode::Char('q'))), [Effect::Quit]);
            click(&mut a, Click::Key(KeyCode::Char('?')));
            assert!(a.help);
        }
    }

    #[test]
    fn a_click_beside_a_question_closes_it_and_one_inside_does_not() {
        let corner = (0, 27);
        for mut a in questions() {
            render(&mut a, 100, 28);
            let ok = a.drawn.place(Click::Button { cancel: false }).unwrap();
            // Its title is two rows above the first text, and right of both buttons nothing happens.
            for place in [(ok.x + 8, ok.y - 2), (ok.x + 40, ok.y), (ok.x - 3, ok.y)] {
                assert!(mouse(&mut a, LEFT, place).is_empty() && a.dialog.is_some(), "{place:?}");
            }
            assert!(mouse(&mut a, LEFT, corner).is_empty() && a.dialog.is_none());
        }
        // Only the question goes. What was clicked on behind it doesn't happen.
        let mut a = searched(100, 28);
        key(&mut a, KeyCode::Enter);
        render(&mut a, 100, 28);
        assert!(mouse(&mut a, LEFT, (6, 2)).is_empty());
        assert!(a.dialog.is_none() && a.page == Page::CleanUp);
    }

    #[test]
    fn a_double_click_opens_a_question_and_does_not_answer_it() {
        let mut a = searched(100, 28);
        render(&mut a, 100, 28);
        let enter = a.drawn.place(Click::Key(KeyCode::Enter)).unwrap();
        mouse(&mut a, LEFT, enter.into());
        render(&mut a, 100, 28);
        a.clock += Duration::from_millis(200);
        let ok = a.drawn.place(Click::Button { cancel: false }).unwrap();
        for at in [enter, ok] {
            let event = MouseEvent { kind: LEFT, column: at.x, row: at.y, modifiers: KeyModifiers::NONE };
            assert!(a.on_mouse(event).is_empty() && a.dialog.is_some());
        }
        assert_eq!(mouse(&mut a, LEFT, ok.into()).len(), 1);
    }

    #[test]
    fn a_click_on_a_line_of_the_list_closes_what_covers_the_pane() {
        let mut a = full(113, 33);
        key(&mut a, KeyCode::Right);
        key(&mut a, KeyCode::Char('2'));
        click(&mut a, Click::Line(0));
        assert!(a.pane.guide.is_none() && a.focus == Focus::List);
        click(&mut a, Click::Line(7));
        assert_eq!(a.selected.index(&a.check_ids()), 7);
        assert!(pane(&mut a, 113, 33)[0].starts_with("Wear is still low"));
    }

    #[test]
    fn boxes_and_lines_on_clean_up_and_lines_on_history_can_be_clicked() {
        let mut a = searched(80, 24);
        let total = |a: &mut App| page(a, 80, 24)[0].split("  ").next().unwrap().to_string();
        assert_eq!(total(&mut a), "28.6 GB will be freed");
        click(&mut a, Click::Line(1));
        assert_eq!(total(&mut a), "28.6 GB will be freed", "a line is only selected");
        click(&mut a, Click::Tick(1));
        assert_eq!(total(&mut a), "17.9 GB will be freed");
        // The line stays selected, so Space takes the same one.
        key(&mut a, KeyCode::Char(' '));
        assert_eq!(total(&mut a), "28.6 GB will be freed");
        click(&mut a, Click::Key(KeyCode::Enter));
        assert!(a.dialog.is_some());
        click(&mut a, Click::Button { cancel: true });

        a.go(Page::History);
        assert!(page(&mut a, 80, 24)[7].starts_with("Disk used  "));
        click(&mut a, Click::Line(1));
        assert!(page(&mut a, 80, 24)[7].starts_with("Battery capacity  "));
    }

    #[test]
    fn every_target_is_where_its_text_is() {
        let mut a = full(113, 33);
        let buffer = render(&mut a, 113, 33);
        let text = |a: &App, click: Click, cells: u16| {
            let at = a.drawn.place(click).unwrap_or_else(|| panic!("{click:?}"));
            // A target may start one or two cells before its text, where its colour starts.
            let row = (at.x..at.x + cells).map(|x| buffer[(x, at.y)].symbol()).collect::<String>();
            row.trim_start_matches(['▌', ' ']).to_string()
        };
        assert!(text(&a, Click::Page(Page::History), 12).starts_with("History"));
        assert!(text(&a, Click::Line(1), 14).starts_with("▲ Battery"));
        assert!(text(&a, Click::Action(1), 20).starts_with("2 Clean the dust"));
        assert_eq!(text(&a, Click::Key(KeyCode::Char('?')), 10), "? all keys");
        assert_eq!(text(&a, Click::Key(KeyCode::Tab), 13), "Tab next page");
    }

    #[test]
    fn other_buttons_and_empty_places_do_nothing() {
        let mut a = full(113, 33);
        let before = lines(&render(&mut a, 113, 33));
        let line = a.drawn.place(Click::Line(4)).unwrap().into();
        let kinds = [
            MouseEventKind::Down(MouseButton::Right),
            MouseEventKind::Down(MouseButton::Middle),
            MouseEventKind::Up(MouseButton::Left),
            MouseEventKind::Drag(MouseButton::Left),
            MouseEventKind::Moved,
            MouseEventKind::ScrollLeft,
        ];
        for kind in kinds {
            assert!(mouse(&mut a, kind, line).is_empty() && !a.dirty, "{kind:?}");
        }
        // The space between the lists, a blank row, and outside of the window.
        for place in [(45, 10), (0, 0), (112, 32), (4, 5), (300, 300)] {
            assert!(mouse(&mut a, LEFT, place).is_empty() && !a.dirty, "{place:?}");
        }
        assert_eq!(lines(&render(&mut a, 113, 33)), before);
    }

    #[test]
    fn a_click_waits_for_the_frame_it_belongs_to() {
        let mut a = full(113, 33);
        render(&mut a, 113, 33);
        let place = a.drawn.place(Click::Line(4)).unwrap().into();
        // New readings came in after the last frame, so another line may stand here now.
        a.set_checks(checks()[1..].to_vec(), String::new());
        assert!(mouse(&mut a, LEFT, place).is_empty());
        assert_eq!(a.selected.index(&a.check_ids()), 0);
    }

    #[test]
    fn the_wheel_scrolls_what_is_under_the_pointer_and_selects_nothing() {
        let mut list: Vec<Check> = checks();
        list[0].detail.text = "A short sentence. ".repeat(60);
        let mut a = with_checks(app(En), list);
        let (w, h) = (100, 16);
        let (left, right) = (page(&mut a, w, h), pane(&mut a, w, h));
        mouse(&mut a, MouseEventKind::ScrollDown, (60, 8));
        assert_eq!(page(&mut a, w, h), left);
        assert_eq!(pane(&mut a, w, h)[1], right[4]);
        mouse(&mut a, MouseEventKind::ScrollUp, (60, 8));
        assert_eq!(pane(&mut a, w, h), right);

        mouse(&mut a, MouseEventKind::ScrollDown, (10, 8));
        assert_eq!(page(&mut a, w, h)[2], left[5]);
        assert_eq!(pane(&mut a, w, h), right);
        assert_eq!((a.selected.index(&a.check_ids()), a.focus), (0, Focus::List));
        // The next key brings the selection back into view.
        key(&mut a, KeyCode::Down);
        assert!(page(&mut a, w, h).iter().any(|l| l.contains("Battery")));

        // The footer has nothing to scroll.
        render(&mut a, w, h);
        mouse(&mut a, MouseEventKind::ScrollDown, (10, 15));
        assert!(!a.dirty);
    }

    #[test]
    fn the_wheel_scrolls_questions_guides_notes_and_long_lists() {
        // Each of these is longer than the smallest window.
        let mut a = searched(60, 16);
        for key in ["models", "playwright", "downloads"] {
            a.on_event(Event::Scan(ScanEvent::Item(item(key, Some(9), false))));
        }
        let top = page(&mut a, 60, 16);
        mouse(&mut a, MouseEventKind::ScrollDown, (10, 8));
        assert_ne!(page(&mut a, 60, 16), top);

        let many = (1..=40).map(|i| (format!("{i} Dec"), format!("Note number {i}"))).collect();
        a.set_history(trends(), String::new(), many);
        a.go(Page::History);
        // The first one opens the selected line.
        keys(&mut a, KeyCode::Enter, 2);
        let top = page(&mut a, 60, 16);
        mouse(&mut a, MouseEventKind::ScrollDown, (10, 8));
        assert_eq!(page(&mut a, 60, 16)[2], top[5]);

        let mut list = checks();
        let command = (0..30).map(|i| format!("echo {i}")).collect::<Vec<_>>().join("\n");
        list[3].detail.actions[0].kind =
            crate::checks::ActionKind::Terminal { command, note: "Repairs it.".into() };
        let mut a = with_checks(app(En), list);
        a.resize(60, 16);
        open(&mut a, "boot");
        key(&mut a, KeyCode::Enter);
        assert!(lines(&render(&mut a, 60, 16)).join("\n").contains("echo 0 "));
        mouse(&mut a, MouseEventKind::ScrollDown, (30, 8));
        assert!(!lines(&render(&mut a, 60, 16)).join("\n").contains("echo 0 "));
    }
}
