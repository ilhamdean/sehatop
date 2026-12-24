//! What the actions of a check do: at once, or after a question.

use ratatui::layout::Rect;

use super::app::{App, Effect, Page};
use super::detail;
use super::dialog::{Confirm, Dialog};
use super::message::Tone;
use super::sheet::Sheet;
use super::test_run::{STRESS_SECONDS, TestRun};
use crate::bench::DISK_TEST_WRITES_GB;
use crate::checks::ActionKind;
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
            ActionKind::Apply(commands) => {
                // One at a time: two changes to the same setting would race each other.
                if std::mem::replace(&mut self.applying, true) {
                    return Vec::new();
                }
                return vec![Effect::Apply(commands)];
            }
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
    use super::super::fixtures::{app, checks, key, lines, open, release, render, with_checks};
    use super::*;
    use crate::clean::ScanEvent;
    use crate::lang::Lang::{En, Id};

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
