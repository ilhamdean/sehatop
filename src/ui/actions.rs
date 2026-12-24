//! What the actions of a check do: at once, or after a question.

use ratatui::layout::Rect;

use super::app::{App, Applying, Effect, Page};
use super::detail;
use super::dialog::{Confirm, Dialog};
use super::message::{Tone, Undo};
use super::sheet::Sheet;
use super::test_run::{STRESS_SECONDS, TestRun};
use crate::bench::DISK_TEST_WRITES_GB;
use crate::checks::{ActionKind, Change};
use crate::util::tilde;

impl App {
    /// The same for a number key, Enter and a click. An action that is out of view only comes into
    /// view: nothing runs before the user could see what it is.
    pub fn run_action(&mut self, index: usize, area: Rect) -> Vec<Effect> {
        let lang = self.lang;
        let Some(check) = self.selected_check() else { return Vec::new() };
        let Some(action) = check.detail.actions.get(index).cloned() else { return Vec::new() };
        let list = detail::list(check, lang, area);
        let seen = list.shows(self.pane.at, index);
        self.pane.at = if seen { list.pick(self.pane.at, index) } else { list.reveal(self.pane.at, index) };
        self.pane.entered = true;
        self.selected.pin(&self.check_ids());
        if !seen {
            return Vec::new();
        }
        self.message = None;
        let run = lang.t("Run", "Jalankan");
        let start = lang.t("Start", "Mulai");
        self.dialog = Some(match action.kind {
            ActionKind::Apply(change) => return self.change_setting(change, false),
            ActionKind::PutAside(id) => return vec![Effect::PutAside(id)],
            ActionKind::BringBack(id) => return vec![Effect::BringBack(id)],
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
                    format!("The laptop will get hot and loud for {STRESS_SECONDS} seconds."),
                    format!("Laptop akan panas dan bising selama {STRESS_SECONDS} detik."),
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

    fn change_setting(&mut self, change: Change, is_undo: bool) -> Vec<Effect> {
        // One at a time: two changes to the same setting would race each other.
        if self.applying.is_some() {
            return Vec::new();
        }
        let commands = change.commands.clone();
        self.applying = Some(Applying { change, is_undo });
        vec![Effect::Apply(commands)]
    }

    /// Put back what the last action did. It doesn't ask, because nothing new happens.
    pub fn undo(&mut self) -> Vec<Effect> {
        let Some(undo) = self.message.as_mut().and_then(|message| message.undo.take()) else {
            return Vec::new();
        };
        self.message = None;
        match undo {
            Undo::Change(change) => self.change_setting(change, true),
            Undo::PutAside(id) => vec![Effect::BringBack(id)],
            Undo::BringBack(id) => vec![Effect::PutAside(id)],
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
    use super::super::fixtures::{app, bar, checks, click, key, lines, open, release, render, with_checks};
    use super::*;
    use crate::checks::{Check, Level};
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

    /// The power profile with a way back, and the app after the user chose to change it.
    fn changing(w: u16, h: u16) -> App {
        let command = |name: &str| vec![vec!["set-profile".to_string(), name.into()]];
        let undo = Change { commands: command("fast"), done: "It is fast again.".into(), undo: None };
        let change =
            Change { commands: command("calm"), done: "It is calm now.".into(), undo: Some(Box::new(undo)) };
        let mut list = checks();
        list[0].detail.actions[0].kind = ActionKind::Apply(change);
        let mut a = with_checks(app(En), list);
        a.resize(w, h);
        open(&mut a, "cooling");
        assert_eq!(key(&mut a, KeyCode::Enter), [Effect::Apply(command("calm"))]);
        assert!(key(&mut a, KeyCode::Enter).is_empty(), "one change at a time");
        a
    }

    #[test]
    fn a_change_says_what_it_did_and_can_be_put_back() {
        for (w, h) in [(60, 16), (80, 24), (113, 33)] {
            let mut a = changing(w, h);
            assert_eq!(bar(&mut a, w, h), "Working…");
            assert_eq!(a.on_event(Event::Applied(1, Ok(()))), [Effect::Read]);
            let shown = bar(&mut a, w, h);
            assert!(shown.starts_with("✓ It is calm now. ") && shown.ends_with(" u undo"), "{shown}");
            // Without a second question: it only puts back what was there.
            assert!(matches!(&key(&mut a, KeyCode::Char('u'))[..], [Effect::Apply(c)] if c[0][1] == "fast"));
            assert_eq!(bar(&mut a, w, h), "Working…");
            assert!(key(&mut a, KeyCode::Char('u')).is_empty());
            a.on_event(Event::Applied(1, Ok(())));
            assert_eq!(bar(&mut a, w, h), "✓ It is fast again.");
        }
    }

    #[test]
    fn a_change_that_failed_halfway_can_be_put_back_too() {
        let undo = |a: &mut App| key(a, KeyCode::Char('u'));
        let failed = |worked| Event::Applied(worked, Err("asusctl did not answer".into()));
        let mut a = changing(113, 33);
        a.on_event(failed(0));
        assert_eq!(bar(&mut a, 113, 33), "✗ asusctl did not answer");
        assert!(undo(&mut a).is_empty(), "nothing was changed");

        let mut a = changing(113, 33);
        // Also when the way back itself fails, as often as it takes.
        for worked in [1, 0, 0] {
            a.on_event(failed(worked));
            assert!(bar(&mut a, 113, 33).ends_with("u undo"));
            assert!(matches!(&undo(&mut a)[..], [Effect::Apply(c)] if c[0][1] == "fast"));
        }
        a.on_event(Event::Applied(1, Ok(())));
        assert_eq!(bar(&mut a, 113, 33), "✓ It is fast again.");
    }

    /// The lines of a laptop with a worn battery, as the rules make them.
    fn evaluated(known: &Known) -> Vec<Check> {
        let mut data = model::sample();
        data.cpu = None;
        crate::checks::evaluate(&data, &[], known, En)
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
        for (w, h) in [(80, 24), (113, 33)] {
            for way in ways {
                let mut a = with_checks(app(En), found.clone());
                a.resize(w, h);
                open(&mut a, "battery");
                // The last action. What it leads to is said, and the line is still the selected one.
                let last = |a: &App| a.selected_check().unwrap().detail.actions.len() - 1;
                let index = last(&a);
                assert_eq!(way(&mut a, index), [Effect::PutAside("battery")]);
                let answer = Event::PutAside("battery", Ok("Battery".into()));
                assert_eq!(a.on_event(answer), [Effect::Refresh]);
                a.set_checks(known.clone(), String::new());
                assert_eq!(selected(&a), ("battery", Level::Known));
                assert!(a.in_pane());
                assert!(bar(&mut a, w, h).starts_with("✓ Battery moved to the end of the list."));

                let index = last(&a);
                assert_eq!(way(&mut a, index), [Effect::BringBack("battery")]);
                let answer = Event::BroughtBack("battery", Ok("Battery".into()));
                assert_eq!(a.on_event(answer), [Effect::Refresh]);
                a.set_checks(found.clone(), String::new());
                assert_eq!(selected(&a), ("battery", Level::Attention));
                assert!(bar(&mut a, w, h).starts_with("✓ Battery is shown as a finding again."));
                // Both have a way back.
                assert_eq!(key(&mut a, KeyCode::Char('u')), [Effect::PutAside("battery")]);
                a.on_event(Event::PutAside("battery", Ok("Battery".into())));
                assert_eq!(click(&mut a, Click::Key(KeyCode::Char('u'))), [Effect::BringBack("battery")]);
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
