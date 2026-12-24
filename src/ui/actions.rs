//! What the actions of a check do: at once, or after a question.

use ratatui::layout::Rect;

use super::app::{App, Effect, Page};
use super::detail;
use super::dialog::{Confirm, Dialog};
use super::message::{Tone, Undo};
use super::sheet::Sheet;
use super::test_run::{STRESS_SECONDS, TestRun};
use crate::bench::{COOLDOWN_SECONDS, DISK_TEST_WRITES_GB};
use crate::checks::ActionKind;
use crate::util::tilde;

impl App {
    /// The same for a number key, Enter and a click. An action that is out of view only comes into
    /// view, and one that a key finds in the place of another is only selected: nothing runs before
    /// the user could see what it is.
    pub fn run_action(&mut self, index: usize, area: Rect) -> Vec<Effect> {
        let lang = self.lang;
        let Some(check) = self.selected_check() else { return Vec::new() };
        let Some(action) = check.detail.actions.get(index).cloned() else { return Vec::new() };
        let list = detail::list(check, lang, area);
        let seen = list.shows(self.pane.at, index);
        let chosen = !std::mem::take(&mut self.pane.moved);
        self.pane.at = if seen { list.pick(self.pane.at, index) } else { list.reveal(self.pane.at, index) };
        self.pane.entered = true;
        self.selected.pin(&self.check_ids());
        if !(seen && chosen) {
            return Vec::new();
        }
        self.message = None;
        let run = lang.t("Run", "Jalankan");
        let start = lang.t("Start", "Mulai");
        self.dialog = Some(match action.kind {
            ActionKind::Apply(setting) => return self.change_setting(Effect::Apply(setting)),
            ActionKind::PutAside(id) => return vec![Effect::PutAside(id, None)],
            ActionKind::BringBack(id) => return vec![Effect::BringBack(id, None)],
            ActionKind::Guide { title, steps } => {
                self.pane.guide = Some(Sheet::steps(title, &steps));
                return Vec::new();
            }
            ActionKind::OpenCleanUp => return self.go(Page::CleanUp),
            ActionKind::Terminal { command, note } => {
                Dialog::new(action.label, note, run, Confirm::Terminal(command.clone())).command(command)
            }
            ActionKind::ReadSmart { device } => {
                let note = lang.t(
                    "Reads what the SSD recorded about itself. It asks for your password.",
                    "Membaca catatan kondisi dari SSD-nya sendiri. Nanti diminta kata sandi.",
                );
                let command = format!("sudo smartctl -j -a {device}");
                Dialog::new(action.label, note.into(), run, Confirm::ReadSmart(device)).command(command)
            }
            ActionKind::StressTest | ActionKind::DiskTest if self.cleanup.working() => {
                let text = lang.t(
                    "Wait until Clean up is done, then start the test",
                    "Tunggu halaman Bersihkan selesai, baru mulai tesnya",
                );
                self.say(Tone::Plain, text);
                return Vec::new();
            }
            ActionKind::StressTest => {
                let title = lang.t("Start the load test?", "Mulai tes beban?");
                let note = lang.t(
                    format!(
                        "The laptop will get hot and loud for {STRESS_SECONDS} seconds, then it cools down \
                         for {COOLDOWN_SECONDS} seconds."
                    ),
                    format!(
                        "Laptop akan panas dan bising selama {STRESS_SECONDS} detik, lalu didinginkan \
                         {COOLDOWN_SECONDS} detik."
                    ),
                );
                Dialog::new(title.into(), note, start, Confirm::StressTest)
            }
            ActionKind::DiskTest => {
                let title = lang.t("Start the disk speed test?", "Mulai tes kecepatan disk?");
                let gb = lang.num(DISK_TEST_WRITES_GB, 1);
                let note = lang.t(
                    format!("It writes about {gb} GB to the disk and takes about a minute."),
                    format!("Tes ini menulis sekitar {gb} GB ke disk, kira-kira satu menit."),
                );
                Dialog::new(title.into(), note, start, Confirm::DiskTest)
            }
            ActionKind::UpdateSehatop(_) if self.updating.is_some() => return Vec::new(),
            ActionKind::UpdateSehatop(release) => {
                let file = tilde(&release.file);
                let note = lang.t(
                    format!("Downloads the new version from GitHub and checks it. Then it replaces {file}."),
                    format!("Mengunduh versi baru dari GitHub dan mengeceknya. Lalu {file} diganti."),
                );
                let update = lang.t("Update", "Perbarui");
                Dialog::new(action.label, note, update, Confirm::UpdateSehatop(release))
            }
        });
        Vec::new()
    }

    fn change_setting(&mut self, change: Effect) -> Vec<Effect> {
        // One at a time: two changes to the same setting would race each other.
        if self.applying {
            return Vec::new();
        }
        self.applying = true;
        vec![change]
    }

    /// Put back what the last action did. It doesn't ask, because nothing new happens.
    pub fn undo(&mut self) -> Vec<Effect> {
        let Some(undo) = self.message.as_mut().and_then(|message| message.undo.take()) else {
            return Vec::new();
        };
        self.message = None;
        match undo {
            Undo::Change(back) => self.change_setting(Effect::TakeBack(back)),
            Undo::PutAside(id, before) => vec![Effect::BringBack(id, Some(before))],
            Undo::BringBack(id, before) => vec![Effect::PutAside(id, Some(before))],
        }
    }

    pub fn confirmed(&mut self, confirm: Confirm) -> Vec<Effect> {
        match confirm {
            Confirm::Clean(keys) => {
                self.work_begins();
                self.cleanup.start(&keys)
            }
            Confirm::Terminal(command) => vec![Effect::Terminal(command)],
            Confirm::ReadSmart(device) => vec![Effect::ReadSmart(device)],
            Confirm::StressTest => {
                let limit = self.selected_check().and_then(|check| check.detail.temperature_limit);
                self.start_test(TestRun::stress(limit), Effect::StressTest)
            }
            Confirm::DiskTest => self.start_test(TestRun::disk(), Effect::DiskTest),
            Confirm::UpdateSehatop(release) => {
                self.updating = Some(release.version);
                vec![Effect::UpdateSehatop(release)]
            }
        }
    }

    fn start_test(&mut self, test: TestRun, effect: Effect) -> Vec<Effect> {
        self.test = Some(test);
        self.work_begins();
        vec![effect]
    }
}

#[cfg(test)]
mod tests {
    use ratatui::crossterm::event::KeyCode;

    use super::super::app::Event;
    use super::super::drawn::Click;
    use super::super::fixtures::{
        app, bar, checks, click, footer, key, lines, open, pane, release, render, with_checks,
    };
    use super::*;
    use crate::checks::{Action, Check, Level, Setting, TakeBack};
    use crate::clean::ScanEvent;
    use crate::known::Known;
    use crate::lang::Lang::{En, Id};
    use crate::model;

    #[test]
    fn a_test_does_not_start_while_clean_up_is_busy() {
        for lang in [En, Id] {
            let mut a = with_checks(app(lang), checks());
            key(&mut a, KeyCode::Tab);
            key(&mut a, KeyCode::BackTab);
            for (check, number) in [("cooling", '4'), ("ssd", '1')] {
                open(&mut a, check);
                assert!(key(&mut a, KeyCode::Char(number)).is_empty() && a.dialog.is_none());
                let message =
                    lang.t("    Wait until Clean up is done", "    Tunggu halaman Bersihkan selesai");
                let page = lines(&render(&mut a, 60, 16));
                assert!(page[14].starts_with(message) && !page[14].contains('…'), "{page:#?}");
            }
            a.on_event(Event::Scan(ScanEvent::Done));
            key(&mut a, KeyCode::Char('1'));
            assert!(a.dialog.is_some());
        }
    }

    /// The app after the user chose to change the power profile.
    fn changing(w: u16, h: u16) -> App {
        let mut a = with_checks(app(En), checks());
        a.resize(w, h);
        open(&mut a, "cooling");
        assert_eq!(key(&mut a, KeyCode::Enter), [Effect::Apply(Setting::BalancedProfile)]);
        assert!(key(&mut a, KeyCode::Enter).is_empty(), "one change at a time");
        a
    }

    fn way_back() -> TakeBack {
        let command = ["set-profile", "fast"].map(String::from).to_vec();
        TakeBack { commands: vec![command], done: "It is fast again.".into() }
    }

    #[test]
    fn a_change_says_what_it_did_and_can_be_put_back() {
        for (w, h) in [(60, 16), (80, 24), (113, 33)] {
            let mut a = changing(w, h);
            assert_eq!(bar(&mut a, w, h), "Working…");
            let done = Event::Applied(Ok("It is calm now.".into()), Some(way_back()));
            assert_eq!(a.on_event(done), [Effect::Read]);
            let shown = bar(&mut a, w, h);
            assert!(shown.starts_with("✓ It is calm now. ") && shown.ends_with(" u undo"), "{shown}");
            // Without a second question: it only puts back what was there.
            assert_eq!(key(&mut a, KeyCode::Char('u')), [Effect::TakeBack(way_back())]);
            assert_eq!(bar(&mut a, w, h), "Working…");
            assert!(key(&mut a, KeyCode::Char('u')).is_empty());
            a.on_event(Event::Applied(Ok("It is fast again.".into()), None));
            assert_eq!(bar(&mut a, w, h), "✓ It is fast again.");
        }
    }

    #[test]
    fn a_change_that_failed_halfway_can_be_put_back_too() {
        let undo = |a: &mut App| key(a, KeyCode::Char('u'));
        let failed = |back| Event::Applied(Err("asusctl did not answer".into()), back);
        let mut a = changing(113, 33);
        a.on_event(failed(None));
        assert_eq!(bar(&mut a, 113, 33), "✗ asusctl did not answer");
        assert!(undo(&mut a).is_empty(), "nothing was changed");

        let mut a = changing(113, 33);
        // Also when the way back itself fails, as often as it takes.
        for _ in 0..3 {
            a.on_event(failed(Some(way_back())));
            assert!(bar(&mut a, 113, 33).ends_with("u undo"));
            assert_eq!(undo(&mut a), [Effect::TakeBack(way_back())]);
        }
        a.on_event(Event::Applied(Ok("It is fast again.".into()), None));
        assert_eq!(bar(&mut a, 113, 33), "✓ It is fast again.");
    }

    /// The lines of a laptop with a worn battery, as the rules make them.
    fn evaluated(known: &Known) -> Vec<Check> {
        with_limit(60.0, known)
    }

    fn with_limit(charge_limit: f64, known: &Known) -> Vec<Check> {
        let mut data = model::sample();
        data.cpu = None;
        data.battery.as_mut().unwrap().charge_limit = Some(charge_limit);
        crate::checks::evaluate(&data, &[], known, En)
    }

    /// The row of the pane with the selection, which has another background than the title.
    fn marked(a: &mut App) -> Option<String> {
        let rows = pane(a, 113, 33);
        let area = a.layout().pane();
        let buffer = render(a, 113, 33);
        let background = |y: usize| buffer[(area.x, area.y + y as u16)].bg;
        (1..rows.len()).find(|y| background(*y) != background(0)).map(|y| rows[y].clone())
    }

    #[test]
    fn after_a_change_the_result_is_selected_and_the_same_key_does_nothing_new() {
        for (w, h) in [(80, 24), (113, 33)] {
            let mut a = with_checks(app(En), with_limit(100.0, &Known::default()));
            a.resize(w, h);
            open(&mut a, "charge-limit");
            assert_eq!(key(&mut a, KeyCode::Char('1')), [Effect::Apply(Setting::ChargeLimit)]);
            a.on_event(Event::Applied(Ok("The charge limit changed.".into()), None));
            a.set_checks(with_limit(80.0, &Known::default()), String::new());
            assert_eq!(selected(&a).0, "battery");
            // Its guide would open now, and with a new battery it would charge to 100% again.
            assert!(key(&mut a, KeyCode::Char('1')).is_empty() && a.pane.guide.is_none());
        }
        // In the wide window it is marked now, so the next one means it.
        let mut a = with_checks(app(En), with_limit(100.0, &Known::default()));
        a.resize(113, 33);
        open(&mut a, "charge-limit");
        a.set_checks(with_limit(80.0, &Known::default()), String::new());
        key(&mut a, KeyCode::Char('2'));
        assert!(marked(&mut a).unwrap().contains("Charge to 100% again"));
        assert_eq!(key(&mut a, KeyCode::Char('2')), [Effect::Apply(Setting::FullCharge)]);
    }

    #[test]
    fn a_line_without_a_result_leaves_the_selection_in_its_place() {
        let mut a = with_checks(app(En), checks());
        a.resize(113, 33);
        open(&mut a, "power");
        let mut list = checks();
        list.retain(|check| check.id != "power");
        a.set_checks(list, String::new());
        assert_eq!(selected(&a).0, "boot");
        assert!(key(&mut a, KeyCode::Char('1')).is_empty() && a.dialog.is_none());
        key(&mut a, KeyCode::Char('1'));
        assert!(a.dialog.is_some());
        // Somebody who goes there, or points at it, means it.
        let ways: [fn(&mut App) -> Vec<Effect>; 2] = [
            |a| {
                key(a, KeyCode::Down);
                key(a, KeyCode::Up);
                key(a, KeyCode::Char('1'))
            },
            |a| click(a, Click::Action(0)),
        ];
        for way in ways {
            let mut a = with_checks(app(En), checks());
            a.resize(113, 33);
            open(&mut a, "power");
            let mut list = checks();
            list.retain(|check| check.id != "power");
            a.set_checks(list, String::new());
            way(&mut a);
            assert!(a.dialog.is_some());
        }
    }

    #[test]
    fn enter_never_puts_a_line_aside_that_only_lost_its_action() {
        let known = Known::default();
        let mut found = evaluated(&known);
        let battery = found.iter().position(|check| check.id == "battery").unwrap();
        let aside = found[battery].detail.actions.pop().unwrap();
        let guide = found[battery].detail.actions[0].clone();
        let update = Action {
            label: "Update sehatop to 0.4.1".into(),
            hint: String::new(),
            kind: ActionKind::UpdateSehatop(release()),
        };
        let mut with_actions = |actions: &[&Action]| {
            found[battery].detail.actions = actions.iter().map(|action| (*action).clone()).collect();
            found.clone()
        };
        let before = with_actions(&[&guide, &update, &aside]);
        // The first action is next, and not the one that takes its place. Enter only marks it.
        let after = with_actions(&[&guide, &aside]);
        for first in [KeyCode::Enter, KeyCode::Up] {
            let mut a = with_checks(app(En), before.clone());
            a.resize(113, 33);
            open(&mut a, "battery");
            key(&mut a, KeyCode::Down);
            a.set_checks(after.clone(), String::new());
            assert!(marked(&mut a).unwrap().contains("Replace the battery"));
            assert!(key(&mut a, first).is_empty() && a.pane.guide.is_none());
            assert!(marked(&mut a).unwrap().contains("Replace the battery"));
            key(&mut a, KeyCode::Enter);
            assert!(a.pane.guide.is_some());
        }
        // Nothing but "I know about this" is left, or there was nothing else. It isn't marked.
        for before in [before, with_actions(&[&aside])] {
            let mut a = with_checks(app(En), before);
            a.resize(113, 33);
            open(&mut a, "battery");
            a.set_checks(with_actions(&[&aside]), String::new());
            for _ in 0..2 {
                assert_eq!(marked(&mut a), None);
                assert!(!footer(&mut a, 113, 33).contains("Enter"));
                key(&mut a, KeyCode::Esc);
                key(&mut a, KeyCode::Enter);
            }
            assert!(key(&mut a, KeyCode::Enter).is_empty());
            assert!(marked(&mut a).unwrap().contains("I know about this"));
            assert_eq!(key(&mut a, KeyCode::Enter), [Effect::PutAside("battery", None)]);
        }
    }

    fn selected(a: &App) -> (&'static str, Level) {
        a.selected_check().map(|check| (check.id, check.level)).unwrap()
    }

    #[test]
    fn a_finding_can_be_put_aside_and_brought_back_and_stays_selected() {
        let ways: [fn(&mut App, usize) -> Vec<Effect>; 3] = [
            |a, last| key(a, KeyCode::Char(char::from_digit(last as u32 + 1, 10).unwrap())),
            |a, last| click(a, Click::Action(last)),
            |a, _| {
                key(a, KeyCode::End);
                key(a, KeyCode::Enter)
            },
        ];
        let found = evaluated(&Known::default());
        let battery: Vec<Check> = found.iter().filter(|check| check.id == "battery").cloned().collect();
        let known = evaluated(&Known::of(&battery));
        let note = || vec![("battery/worn".to_string(), None)];
        for (w, h) in [(80, 24), (113, 33)] {
            for way in ways {
                let mut a = with_checks(app(En), found.clone());
                a.resize(w, h);
                open(&mut a, "battery");
                // The last action. What it leads to is said, and the line is still the selected one.
                let last = |a: &App| a.selected_check().unwrap().detail.actions.len() - 1;
                let index = last(&a);
                assert_eq!(way(&mut a, index), [Effect::PutAside("battery", None)]);
                let answer = Event::PutAside("battery", Ok(("Battery".into(), note())));
                assert_eq!(a.on_event(answer), [Effect::Refresh]);
                a.set_checks(known.clone(), String::new());
                assert_eq!(selected(&a), ("battery", Level::Known));
                assert!(a.in_pane());
                assert!(bar(&mut a, w, h).starts_with("✓ Battery moved to the end of the list."));

                let index = last(&a);
                assert_eq!(way(&mut a, index), [Effect::BringBack("battery", None)]);
                let answer = Event::BroughtBack("battery", Ok(("Battery".into(), note())));
                assert_eq!(a.on_event(answer), [Effect::Refresh]);
                a.set_checks(found.clone(), String::new());
                assert_eq!(selected(&a), ("battery", Level::Attention));
                assert!(bar(&mut a, w, h).starts_with("✓ Battery is shown as a finding again."));
                // Both have a way back, to the notes as they were.
                assert_eq!(key(&mut a, KeyCode::Char('u')), [Effect::PutAside("battery", Some(note()))]);
                a.on_event(Event::PutAside("battery", Ok(("Battery".into(), note()))));
                let effects = click(&mut a, Click::Key(KeyCode::Char('u')));
                assert_eq!(effects, [Effect::BringBack("battery", Some(note()))]);
            }
        }
    }

    #[test]
    fn a_note_that_could_not_be_saved_is_said() {
        let mut a = with_checks(app(En), checks());
        for failed in [Event::PutAside, Event::BroughtBack] {
            assert!(a.on_event(failed("battery", Err("disk full".into()))).is_empty());
            assert_eq!(bar(&mut a, 113, 33), "✗ Could not save this: disk full");
            assert!(key(&mut a, KeyCode::Char('u')).is_empty());
        }
    }

    #[test]
    fn reading_the_ssd_asks_first_and_shows_the_command() {
        for lang in [En, Id] {
            let mut a = with_checks(app(lang), checks());
            open(&mut a, "ssd");
            key(&mut a, KeyCode::Char('2'));
            let page = lines(&render(&mut a, 80, 24)).join("\n");
            assert!(page.contains("sudo smartctl -j -a /dev/nvme0"), "{page}");
            assert!(
                page.contains(lang.t("It asks for your password.", "Nanti diminta kata sandi.")),
                "{page}"
            );
            assert_eq!(key(&mut a, KeyCode::Enter), [Effect::ReadSmart("/dev/nvme0".into())]);
        }
    }

    #[test]
    fn updating_sehatop_asks_first_and_runs_once() {
        for lang in [En, Id] {
            let mut a = with_checks(app(lang), checks());
            open(&mut a, "updates");
            key(&mut a, KeyCode::Enter);
            let page = lines(&render(&mut a, 60, 16)).join("\n");
            for text in ["sehatop", "0.3.1", "GitHub", "/usr/local/bin/sehatop"] {
                assert!(page.contains(text), "{text}\n{page}");
            }
            assert!(!a.busy());
            assert_eq!(key(&mut a, KeyCode::Enter), [Effect::UpdateSehatop(release())]);
            assert!(a.busy());
            // The message comes back after another one, and a second start does nothing.
            for code in [KeyCode::Enter, KeyCode::Char('1')] {
                assert!(key(&mut a, code).is_empty() && a.dialog.is_none());
                let page = lines(&render(&mut a, 60, 16));
                let text = lang.t("    Downloading sehatop 0.3.1…", "    Mengunduh sehatop 0.3.1…");
                assert_eq!(page[14], text);
            }
        }
    }
}
