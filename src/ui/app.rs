//! What the app shows and how it reacts. No terminal, thread, clock or file in here: keys and
//! events go in, `Effect`s come out, and the runtime carries them out.

use std::collections::VecDeque;

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::style::Style;
use serde_json::Value;

use super::canvas::{Canvas, Hint, LEFT, MIN_SIZE, message_row, right_edge};
use super::cleanup::CleanUp;
use super::detail::{self, Open};
use super::dialog::{self, Answer, Confirm, Dialog};
use super::health;
use super::history::HistoryPage;
use super::sheet::Sheet;
use super::test_run::{STRESS_SECONDS, TestRun};
use super::text::{fit, sentences, width};
use super::theme::Theme;
use crate::bench::{self, DISK_TEST_WRITES_GB, Sample, Speed, StressResult};
use crate::checks::{Action, ActionKind, Change, Check};
use crate::clean::{CleanEvent, Item, ScanEvent};
use crate::history::{Entry, Trend};
use crate::lang::Lang;
use crate::model::{Data, Reading, Release, Sensors, Smart};
use crate::update::{RUNNING, Version};
use crate::util::tilde;

/// The chart shows two minutes, one reading per second.
pub const CHART_SECONDS: usize = 120;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Health,
    CleanUp,
    History,
}

impl Page {
    pub const ALL: [Page; 3] = [Page::Health, Page::CleanUp, Page::History];

    pub fn name(self, lang: Lang) -> &'static str {
        match self {
            Page::Health => lang.t("Health", "Kondisi"),
            Page::CleanUp => lang.t("Clean up", "Bersihkan"),
            Page::History => lang.t("History", "Riwayat"),
        }
    }
}

/// Something the runtime has to do.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    Quit,
    /// Start every collector.
    Read,
    /// Work out the checks and trends again from `data` and `entries`, then call `set_checks`
    /// and `set_history`.
    Refresh,
    /// Save today's numbers, unless that happened recently.
    Snapshot,
    /// Append to the history and report back with `Event::Saved`.
    Save {
        kind: &'static str,
        data: Value,
    },
    /// Look for things to clean, and forget an earlier search.
    Scan,
    /// Clean these in the background.
    Clean(Vec<Item>),
    /// Run these in the real terminal: key and command.
    CleanInTerminal(Vec<(&'static str, String)>),
    /// Run these in the background, one after another, until one fails.
    Apply(Vec<Vec<String>>),
    /// Hide the finding of this check until it gets worse, and show it again.
    PutAside(&'static str),
    BringBack(&'static str),
    /// Run this in the real terminal.
    Terminal(String),
    ReadSmart(String),
    StressTest,
    DiskTest,
    StopTest,
    /// Download this in the background and put it in the place of the running program.
    UpdateSehatop(Release),
}

/// Something that happened outside.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Reading(Reading),
    /// Every collector is finished, also those that failed.
    ReadingsDone,
    Sensors(Sensors),
    Saved(Result<Entry, String>),
    Scan(ScanEvent),
    Clean(CleanEvent),
    /// `Err` holds a sentence for the user, also below.
    CleanedInTerminal(Vec<(&'static str, Result<(), String>)>),
    Applied(Result<(), String>),
    /// The name of the check that is under Known now, or no longer.
    PutAside(Result<String, String>),
    BroughtBack(Result<String, String>),
    /// A command in the real terminal ended.
    TerminalDone(Result<(), String>),
    SmartRead(Result<Smart, String>),
    StressSample(Sample),
    /// The result and its verdict; `None` when the user stopped it.
    StressDone(Option<(StressResult, String)>),
    DiskResult(usize, Option<Speed>),
    /// `None` when the user stopped it.
    DiskDone(Option<Value>),
    /// The running test ended without a result; the sentence tells the user why.
    TestFailed(String),
    /// GitHub has answered. Comes at most once.
    Release(Release),
    /// This version of sehatop is in place now.
    Updated(Result<Version, String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Plain,
    Good,
    Bad,
}

/// Keeps the selection on the same line while lines come and go around it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Selection {
    /// `None` until the user moves: then the first line is selected, whichever that is.
    id: Option<&'static str>,
    index: usize,
}

impl Selection {
    pub fn index(&self, ids: &[&'static str]) -> usize {
        let found = self.id.and_then(|id| ids.iter().position(|i| *i == id));
        found.unwrap_or(self.index.min(ids.len().saturating_sub(1)))
    }

    pub fn set(&mut self, ids: &[&'static str], index: usize) {
        self.index = index.min(ids.len().saturating_sub(1));
        self.id = ids.get(self.index).copied();
    }

    /// The list changed. If the selected line is gone, its neighbour takes over.
    pub fn follow(&mut self, ids: &[&'static str]) {
        if self.id.is_some() {
            self.set(ids, self.index(ids));
        }
    }
}

pub struct App {
    pub lang: Lang,
    pub theme: Theme,
    pub width: u16,
    pub height: u16,
    pub page: Page,
    /// Something visible changed since the last frame.
    pub dirty: bool,

    pub data: Data,
    pub entries: Vec<Entry>,
    /// CPU temperature, one reading per second, newest last.
    pub temperatures: VecDeque<Option<f64>>,

    pub checks: Vec<Check>,
    headline: String,
    pub selected: Selection,
    /// The page behind a line of the Health page.
    pub open: Option<Open>,
    /// A test that is running, or whose result is still on the screen.
    pub test: Option<TestRun>,
    pub cleanup: CleanUp,
    pub history: HistoryPage,

    pub dialog: Option<Dialog>,
    message: Option<(Tone, String)>,
    /// The setting that is being changed.
    applying: Option<Change>,
    /// The new sehatop that is being downloaded.
    updating: Option<Version>,
    reading: bool,
    /// Something changed while the collectors were running, so they have to run once more.
    read_again: bool,
    /// A test, the search on Clean up or the cleaning kept the CPU busy during these readings, so
    /// the idle temperature among them says nothing.
    spoiled: bool,
    /// The user asked for new readings and is waiting for them.
    refreshing: bool,
    all_readings_in: bool,
    idle_temperature_in: bool,
    snapshot_asked: bool,
}

impl App {
    pub fn new(lang: Lang, theme: Theme, entries: Vec<Entry>) -> App {
        App {
            lang,
            theme,
            width: 0,
            height: 0,
            page: Page::Health,
            dirty: true,
            data: Data::default(),
            entries,
            temperatures: VecDeque::with_capacity(CHART_SECONDS),
            checks: Vec::new(),
            headline: String::new(),
            selected: Selection::default(),
            open: None,
            test: None,
            cleanup: CleanUp::default(),
            history: HistoryPage::default(),
            dialog: None,
            message: None,
            applying: None,
            updating: None,
            reading: false,
            read_again: false,
            spoiled: false,
            refreshing: false,
            all_readings_in: false,
            idle_temperature_in: false,
            snapshot_asked: false,
        }
    }

    /// What to do once the first frame is on the screen.
    pub fn start(&mut self) -> Vec<Effect> {
        let mut effects = vec![Effect::Refresh];
        effects.extend(self.read());
        effects
    }

    pub fn resize(&mut self, width: u16, height: u16) {
        if (self.width, self.height) != (width, height) {
            (self.width, self.height) = (width, height);
            self.dirty = true;
        }
    }

    fn too_small(&self) -> bool {
        self.width < MIN_SIZE.0 || self.height < MIN_SIZE.1
    }

    pub fn set_checks(&mut self, checks: Vec<Check>, headline: String) {
        let action = self.selected_action().map(|a| a.label.clone());
        self.checks = checks;
        self.headline = headline;
        self.selected.follow(&self.check_ids());
        self.follow_action(action.as_deref());
        self.dirty = true;
    }

    fn selected_action(&self) -> Option<&Action> {
        self.open_check()?.detail.actions.get(self.open.as_ref()?.action)
    }

    /// Stay on this action while others come and go around it. If it is gone, or its whole page,
    /// a question about it makes no sense any more.
    fn follow_action(&mut self, label: Option<&str>) {
        let actions = self.open_check().map(|check| &check.detail.actions);
        let at = actions.and_then(|all| all.iter().position(|a| Some(a.label.as_str()) == label));
        let count = actions.map(Vec::len);
        match (&mut self.open, count) {
            (Some(open), Some(count)) => open.action = at.unwrap_or(open.action.min(count.saturating_sub(1))),
            _ => self.open = None,
        }
        // Clean up asks its own question.
        if at.is_none() && self.page == Page::Health {
            self.dialog = None;
        }
    }

    pub fn set_history(&mut self, trends: Vec<Trend>, headline: String, notes: Vec<(String, String)>) {
        self.history.set(trends, headline, notes);
        self.dirty = true;
    }

    pub fn check_ids(&self) -> Vec<&'static str> {
        self.checks.iter().map(|c| c.id).collect()
    }

    pub fn open_check(&self) -> Option<&Check> {
        let open = self.open.as_ref()?;
        self.checks.iter().find(|c| c.id == open.id)
    }

    /// The first sentence of the Health page.
    pub fn headline(&self) -> &str {
        if self.checking() { self.lang.t("Checking…", "Memeriksa…") } else { &self.headline }
    }

    /// Some readings are still missing. A collector that failed never delivers, so the end of all
    /// collectors counts too.
    pub fn checking(&self) -> bool {
        !(self.all_readings_in || self.data.complete())
    }

    fn testing(&self) -> bool {
        self.test.as_ref().is_some_and(TestRun::running)
    }

    /// Our own work that heats the CPU.
    fn working(&self) -> bool {
        self.testing() || self.cleanup.working()
    }

    /// Something is going on, so the runtime should look for news more often.
    pub fn busy(&self) -> bool {
        self.reading || self.applying.is_some() || self.updating.is_some() || self.working()
    }

    /// Is the live chart, or anything else that follows the sensors, on the screen?
    fn shows_sensors(&self) -> bool {
        self.page == Page::Health
            && match (&self.test, &self.open) {
                (Some(test), _) => test.limit.is_some(),
                (None, Some(open)) => {
                    open.guide.is_none()
                        && self.open_check().is_some_and(|c| c.detail.temperature_limit.is_some())
                }
                (None, None) => false,
            }
    }

    // ---------------------------------------------------------------- keys

    pub fn on_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        if key.kind == KeyEventKind::Release {
            return Vec::new();
        }
        self.dirty = true;
        let held =
            key.modifiers.intersection(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER);
        match (key.code, held) {
            (KeyCode::Char('c'), KeyModifiers::CONTROL) => return self.quit(),
            (KeyCode::Char('q'), held) if held.is_empty() => return self.quit(),
            (_, held) if !held.is_empty() => return Vec::new(),
            _ => {}
        }
        if self.too_small() {
            return Vec::new();
        }
        // Keys act on the page as the user sees it, which a long message has made shorter.
        let height = self.page_height();
        self.message = None;
        if self.dialog.is_some() {
            return self.dialog_key(key.code);
        }
        if self.testing() {
            return self.test_key(key.code);
        }
        match key.code {
            KeyCode::Tab | KeyCode::Right => self.turn_page(1),
            KeyCode::BackTab | KeyCode::Left => self.turn_page(Page::ALL.len() - 1),
            KeyCode::Char('r') => self.reload(),
            code => match self.page {
                Page::Health if self.test.is_some() => {
                    if matches!(code, KeyCode::Esc | KeyCode::Enter) {
                        self.test = None;
                    }
                    Vec::new()
                }
                Page::Health if self.open.is_some() => self.detail_key(code, height),
                Page::Health => self.health_key(code, height),
                Page::CleanUp => self.cleanup_key(code, height),
                Page::History => {
                    self.history.on_key(code, self.lang, self.width, height);
                    Vec::new()
                }
            },
        }
    }

    fn quit(&mut self) -> Vec<Effect> {
        // What still waits for a password simply doesn't run then.
        if self.cleanup.cleaning() && !self.cleanup.waiting() {
            self.say(
                Tone::Plain,
                self.lang.t("Still cleaning, please wait", "Masih membersihkan, tunggu sebentar"),
            );
            return Vec::new();
        }
        vec![Effect::Quit]
    }

    fn turn_page(&mut self, steps: usize) -> Vec<Effect> {
        let now = Page::ALL.iter().position(|p| *p == self.page).unwrap_or(0);
        self.go(Page::ALL[(now + steps) % Page::ALL.len()])
    }

    fn go(&mut self, page: Page) -> Vec<Effect> {
        self.page = page;
        if page != Page::CleanUp || !self.cleanup.start_scan() {
            return Vec::new();
        }
        self.work_begins();
        vec![Effect::Scan]
    }

    fn reload(&mut self) -> Vec<Effect> {
        self.refreshing = true;
        let mut effects = self.read();
        if self.page == Page::CleanUp && self.cleanup.restart_scan() {
            self.work_begins();
            effects.push(Effect::Scan);
        }
        effects
    }

    /// Start the collectors, or let them run once more when they are already running.
    fn read(&mut self) -> Vec<Effect> {
        // A test needs the laptop for itself, so the collectors wait until it is over.
        if self.reading || self.testing() {
            self.read_again = true;
            return Vec::new();
        }
        (self.reading, self.read_again, self.spoiled) = (true, false, self.working());
        vec![Effect::Read]
    }

    fn work_begins(&mut self) {
        self.spoiled |= self.reading;
    }

    /// Read what is still missing: something changed meanwhile, or the idle temperature didn't
    /// count. A new one can only be measured after our own work.
    fn catch_up(&mut self) -> Vec<Effect> {
        let idle_missing = self.spoiled && !self.working();
        if !self.reading && (self.read_again || idle_missing) { self.read() } else { Vec::new() }
    }

    fn health_key(&mut self, code: KeyCode, height: u16) -> Vec<Effect> {
        let ids = self.check_ids();
        let now = self.selected.index(&ids);
        let next = health::step(self, code, now, height);
        if next != now || code == KeyCode::Enter {
            self.selected.set(&ids, next);
        }
        if code == KeyCode::Enter {
            self.open = ids.get(now).map(|id| Open::new(id));
        }
        Vec::new()
    }

    fn detail_key(&mut self, code: KeyCode, height: u16) -> Vec<Effect> {
        let Some(open) = &mut self.open else { return Vec::new() };
        if let Some(guide) = &mut open.guide {
            if code == KeyCode::Esc {
                open.guide = None;
            } else {
                guide.on_key(code, self.width, height);
            }
            return Vec::new();
        }
        let now = (open.action, open.extra);
        let Some(list) = self.open_check().map(|check| detail::list(self, check, height)) else {
            return Vec::new();
        };
        let next = match code {
            KeyCode::Esc => {
                self.open = None;
                return Vec::new();
            }
            KeyCode::Char(c @ '1'..='9') => return self.run_action(c as usize - '1' as usize),
            KeyCode::Enter if list.shows(now) => return self.run_action(now.0),
            // Nothing runs before the user could see what it is.
            KeyCode::Enter => list.reveal(now.0),
            code => list.step(code, now),
        };
        if let Some(open) = &mut self.open {
            (open.action, open.extra) = next;
        }
        Vec::new()
    }

    fn run_action(&mut self, index: usize) -> Vec<Effect> {
        let lang = self.lang;
        let Some(action) = self.open_check().and_then(|c| c.detail.actions.get(index)).cloned() else {
            return Vec::new();
        };
        if let Some(open) = self.open.as_mut().filter(|open| open.action != index) {
            (open.action, open.extra) = (index, 0);
        }
        let run = lang.t("Run", "Jalankan");
        let start = lang.t("Start", "Mulai");
        self.dialog = Some(match action.kind {
            ActionKind::Apply(change) => {
                // One at a time: two changes to the same setting would race each other.
                if self.applying.is_some() {
                    return Vec::new();
                }
                let commands = change.commands.clone();
                self.applying = Some(change);
                return vec![Effect::Apply(commands)];
            }
            ActionKind::PutAside(id) => return vec![Effect::PutAside(id)],
            ActionKind::BringBack(id) => return vec![Effect::BringBack(id)],
            ActionKind::Guide { title, steps } => {
                if let Some(open) = &mut self.open {
                    open.guide = Some(Sheet::steps(title, &steps));
                }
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

    fn cleanup_key(&mut self, code: KeyCode, height: u16) -> Vec<Effect> {
        if self.cleanup.cleaning() {
            return if code == KeyCode::Enter { self.cleanup.ask_password() } else { Vec::new() };
        }
        let lang = self.lang;
        match code {
            KeyCode::Char(' ') => {
                if !self.cleanup.toggle(height) {
                    self.say(Tone::Plain, lang.t("Still measuring this one", "Yang ini masih dihitung"));
                }
            }
            KeyCode::Enter if !self.cleanup.has_selectable() => {}
            KeyCode::Enter if self.cleanup.chosen().is_empty() => {
                self.say(Tone::Plain, lang.t("Tick something with Space first", "Centang dulu dengan Spasi"));
            }
            KeyCode::Enter => self.dialog = Some(self.cleanup.dialog(lang)),
            code => self.cleanup.on_key(code, height),
        }
        Vec::new()
    }

    fn dialog_key(&mut self, code: KeyCode) -> Vec<Effect> {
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

    fn confirmed(&mut self, confirm: Confirm) -> Vec<Effect> {
        match confirm {
            Confirm::Clean(keys) => {
                self.work_begins();
                self.cleanup.start(&keys)
            }
            Confirm::Terminal(command) => vec![Effect::Terminal(command)],
            Confirm::ReadSmart(device) => vec![Effect::ReadSmart(device)],
            Confirm::StressTest => {
                let limit = self.open_check().and_then(|check| check.detail.temperature_limit);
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

    fn test_key(&mut self, code: KeyCode) -> Vec<Effect> {
        match &mut self.test {
            Some(test) if code == KeyCode::Esc && !test.stopping => {
                test.stopping = true;
                vec![Effect::StopTest]
            }
            _ => Vec::new(),
        }
    }

    // -------------------------------------------------------------- events

    pub fn on_event(&mut self, event: Event) -> Vec<Effect> {
        let lang = self.lang;
        if !matches!(event, Event::Sensors(_)) {
            self.dirty = true;
        }
        match event {
            Event::Reading(reading) => {
                self.apply(reading);
                self.refreshed()
            }
            Event::ReadingsDone => self.readings_done(),
            Event::Sensors(sensors) => {
                if self.temperatures.len() == CHART_SECONDS {
                    self.temperatures.pop_front();
                }
                self.temperatures.push_back(sensors.temp_c);
                self.dirty |= self.shows_sensors();
                Vec::new()
            }
            Event::Saved(Ok(entry)) => {
                // Today's numbers are saved without anybody asking, so nobody waits to hear it.
                if matches!(entry.kind.as_str(), "stress" | "disk") {
                    self.say(Tone::Good, lang.t("Saved to the history", "Tersimpan di riwayat"));
                }
                self.entries.push(entry);
                vec![Effect::Refresh]
            }
            Event::Saved(Err(why)) => {
                self.say(
                    Tone::Bad,
                    lang.t(
                        format!("Could not save the history: {why}"),
                        format!("Riwayat tidak bisa disimpan: {why}"),
                    ),
                );
                Vec::new()
            }
            Event::Scan(event) => {
                self.cleanup.on_scan(event);
                self.catch_up()
            }
            Event::Clean(event) => {
                self.cleanup.on_clean(event, lang);
                self.after_cleaning()
            }
            Event::CleanedInTerminal(results) => {
                self.cleanup.on_terminal(results, lang);
                self.after_cleaning()
            }
            Event::Applied(result) => {
                // Its `undo` is at hand here for a key that puts it back.
                let done = self.applying.take().map(|change| change.done);
                self.finished(result, done)
            }
            Event::TerminalDone(result) => self.finished(result, None),
            Event::PutAside(Ok(name)) => {
                let text = lang.t(
                    format!("{name} is under Known now. It comes back when it gets worse."),
                    format!("{name} sekarang ada di Sudah tahu. Nanti muncul lagi kalau memburuk."),
                );
                self.say(Tone::Good, text);
                vec![Effect::Refresh]
            }
            Event::BroughtBack(Ok(name)) => {
                let text = lang.t(
                    format!("{name} is shown as a finding again."),
                    format!("{name} ditampilkan lagi seperti semula."),
                );
                self.say(Tone::Good, text);
                vec![Effect::Refresh]
            }
            Event::PutAside(Err(why)) | Event::BroughtBack(Err(why)) => {
                let text =
                    lang.t(format!("Could not save this: {why}"), format!("Ini tidak bisa disimpan: {why}"));
                self.say(Tone::Bad, text);
                Vec::new()
            }
            Event::SmartRead(Ok(smart)) => {
                self.say(Tone::Good, lang.t("Done", "Selesai"));
                save("smart", &smart)
            }
            Event::SmartRead(Err(why)) => {
                self.say(Tone::Bad, why);
                Vec::new()
            }
            Event::StressSample(sample) => {
                if let Some(test) = &mut self.test {
                    test.on_sample(sample);
                }
                Vec::new()
            }
            Event::DiskResult(index, speed) => {
                if let Some(test) = &mut self.test {
                    test.on_speed(index, speed);
                }
                Vec::new()
            }
            Event::StressDone(None) | Event::DiskDone(None) => {
                self.test = None;
                self.say(
                    Tone::Plain,
                    lang.t("Stopped, nothing was saved", "Dihentikan, tidak ada yang disimpan"),
                );
                self.catch_up()
            }
            Event::StressDone(Some((result, verdict))) => {
                let mut effects = save("stress", &result);
                effects.extend(self.finish_test(verdict));
                effects
            }
            Event::DiskDone(Some(data)) => {
                let text = bench::disk_verdict(&data, lang);
                let mut effects = vec![Effect::Save { kind: "disk", data }];
                effects.extend(self.finish_test(text));
                effects
            }
            Event::TestFailed(why) => self.finish_test(why),
            Event::Release(release) => {
                self.data.release = Some(release);
                vec![Effect::Refresh]
            }
            Event::Updated(result) => {
                self.updating = None;
                match result {
                    Ok(version) => {
                        // Nothing left to install, although the old version still runs.
                        self.data.release = None;
                        let text = lang.t(
                            format!("sehatop {version} is installed. Close and open it to use it."),
                            format!(
                                "sehatop {version} sudah terpasang. Tutup lalu buka lagi untuk memakainya."
                            ),
                        );
                        self.say(Tone::Good, text);
                    }
                    Err(why) => self.say(Tone::Bad, why),
                }
                vec![Effect::Refresh]
            }
        }
    }

    fn apply(&mut self, reading: Reading) {
        let old_idle = self.data.cpu.as_ref().and_then(|c| c.temp_idle_c);
        self.data.apply(reading);
        if let Some(cpu) = &mut self.data.cpu {
            if self.spoiled {
                cpu.temp_idle_c = None;
            }
            self.idle_temperature_in |= cpu.temp_idle_c.is_some();
            // While the CPU is read again its idle temperature comes later; keep the old one
            // until then, so no line disappears for a few seconds.
            cpu.temp_idle_c = cpu.temp_idle_c.or(old_idle);
        }
    }

    fn readings_done(&mut self) -> Vec<Effect> {
        self.reading = false;
        self.all_readings_in = true;
        // No idle temperature by now means that this laptop has no sensor, unless it didn't count.
        self.idle_temperature_in |= !self.spoiled;
        self.refreshing &= self.read_again;
        let mut effects = self.refreshed();
        effects.extend(self.catch_up());
        effects
    }

    /// New readings are in. The first set goes into the history, once. What could not be read is
    /// left out of it: waiting for the kernel log would mean that some laptops never save anything.
    fn refreshed(&mut self) -> Vec<Effect> {
        let mut effects = vec![Effect::Refresh];
        if !self.checking() && self.idle_temperature_in && !self.snapshot_asked {
            self.snapshot_asked = true;
            effects.push(Effect::Snapshot);
        }
        effects
    }

    /// `done` says what changed, where that is known.
    fn finished(&mut self, result: Result<(), String>, done: Option<String>) -> Vec<Effect> {
        match result {
            Ok(()) => {
                let done = done.unwrap_or_else(|| self.lang.t("Done", "Selesai").to_string());
                self.say(Tone::Good, done);
            }
            Err(why) => self.say(Tone::Bad, why),
        }
        self.read()
    }

    fn after_cleaning(&mut self) -> Vec<Effect> {
        if self.cleanup.take_finished() {
            self.read()
        } else if self.page == Page::CleanUp {
            self.cleanup.ask_password()
        } else {
            // A password prompt must not take the screen away from another page or a test.
            self.catch_up()
        }
    }

    fn finish_test(&mut self, outcome: String) -> Vec<Effect> {
        if let Some(test) = &mut self.test {
            test.outcome = Some(outcome);
        }
        self.catch_up()
    }

    fn say(&mut self, tone: Tone, text: impl Into<String>) {
        self.message = Some((tone, text.into()));
    }

    /// The last words in the terminal when the user has left during an update, which stops it.
    /// `installed` is there when the update was faster.
    pub fn stopped_update(&self, installed: Option<Version>) -> Option<String> {
        self.updating?;
        Some(match installed {
            Some(version) => self
                .lang
                .t(format!("sehatop {version} is installed."), format!("sehatop {version} sudah terpasang.")),
            None => self.lang.t(
                format!("The update was stopped. sehatop {RUNNING} is still installed."),
                format!("Pembaruan dihentikan. sehatop {RUNNING} masih terpasang."),
            ),
        })
    }

    /// The text above the footer.
    pub fn message(&self) -> Option<(Tone, String)> {
        let plain = |text: &str| Some((Tone::Plain, text.to_string()));
        if self.message.is_some() {
            self.message.clone()
        } else if self.cleanup.waiting() {
            plain(match self.page {
                Page::CleanUp => self.lang.t(
                    "The last step needs your password, press Enter",
                    "Langkah terakhir butuh kata sandimu, tekan Enter",
                ),
                _ => self.lang.t(
                    "Cleaning needs your password, open Clean up",
                    "Pembersihan butuh kata sandimu, buka Bersihkan",
                ),
            })
        } else if self.page == Page::CleanUp && self.cleanup.asks_password() {
            plain(self.lang.t("It asks for your password at the end", "Di akhir nanti diminta kata sandi"))
        } else if self.applying.is_some() {
            plain(self.lang.t("Working…", "Sedang dikerjakan…"))
        } else if let Some(version) = self.updating {
            plain(
                &self
                    .lang
                    .t(format!("Downloading sehatop {version}…"), format!("Mengunduh sehatop {version}…")),
            )
        } else if self.refreshing {
            plain(self.lang.t("Reading everything again…", "Membaca ulang semuanya…"))
        } else if self.page == Page::CleanUp {
            self.cleanup.selected_error(self.width).map(|why| (Tone::Bad, why.to_string()))
        } else {
            None
        }
    }

    /// The message in as many lines as it needs. The names of the pages always stay in view.
    fn message_lines(&self) -> Option<(Tone, Vec<String>)> {
        let (tone, text) = self.message()?;
        let mut lines = sentences(&text, right_edge(self.width).saturating_sub(LEFT).into());
        lines.truncate(message_row(self.height).saturating_sub(2).into());
        Some((tone, lines))
    }

    /// The height that the pages have. From its second line on, a message makes them shorter.
    pub fn page_height(&self) -> u16 {
        let lines = self.message_lines().map_or(0, |(_, lines)| lines.len());
        self.height - lines.saturating_sub(1) as u16
    }

    fn hints(&self) -> Vec<Hint> {
        match self.page {
            Page::Health if self.test.is_some() => {
                self.test.iter().flat_map(|t| t.hints(self.lang)).collect()
            }
            Page::Health if self.open.is_some() => detail::hints(self),
            Page::Health => health::hints(self),
            Page::CleanUp => self.cleanup.hints(self.lang, self.page_height()),
            Page::History => self.history.hints(self.lang, self.width, self.page_height()),
        }
    }
}

fn save(kind: &'static str, value: &impl serde::Serialize) -> Vec<Effect> {
    serde_json::to_value(value).map_or(Vec::new(), |data| vec![Effect::Save { kind, data }])
}

/// Draw one frame. Reads the state and changes nothing.
pub fn draw(app: &App, frame: &mut Frame) {
    let mut c = Canvas::new(frame, app.theme, app.lang);
    if app.too_small() {
        return draw_too_small(&mut c);
    }
    let model = app.data.system.as_ref().and_then(|s| s.model.as_deref()).unwrap_or_default();
    c.header(app.page, &health::short_model(model));
    c.set_height(app.page_height());
    match app.page {
        Page::Health => match (&app.test, &app.open) {
            (Some(test), _) => test.draw(&mut c, &app.temperatures),
            (None, Some(_)) => detail::draw(app, &mut c),
            (None, None) => health::draw(app, &mut c),
        },
        Page::CleanUp => app.cleanup.draw(&mut c, app.data.disk.as_ref().and_then(|d| d.root)),
        Page::History => app.history.draw(&mut c),
    }
    if let Some((tone, lines)) = app.message_lines() {
        let style = match tone {
            Tone::Plain => Style::new(),
            Tone::Good => c.theme.green(),
            Tone::Bad => c.theme.red(),
        };
        for (y, line) in (c.message_row()..).zip(&lines) {
            c.put(LEFT, y, line, style);
        }
    }
    c.set_height(app.height);
    c.footer(&app.hints());
    if let Some(dialog) = &app.dialog {
        c.fade();
        dialog::draw(dialog, &mut c);
    }
}

fn draw_too_small(c: &mut Canvas) {
    let (w, h) = MIN_SIZE;
    let text = c.lang.t(
        format!("Please make this window larger ({w}×{h} or more)"),
        format!("Perbesar dulu jendela ini (minimal {w}×{h})"),
    );
    let text = fit(&text, c.width().into());
    let x = c.width().saturating_sub(width(&text) as u16) / 2;
    c.put(x, c.height() / 2, &text, Style::new());
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::{
        app, checks, items, key, keys, lines, notes, open, release, render, trends, with_checks,
    };
    use super::*;
    use crate::clean::ScanEvent;
    use crate::known::Known;
    use crate::lang::Lang::{En, Id};
    use crate::model::{self, Cpu, Disk, Updates};

    fn press(app: &mut App, code: KeyCode, held: KeyModifiers) -> Vec<Effect> {
        app.on_key(KeyEvent::new(code, held))
    }

    /// Every collector's answer, the first CPU reading without its idle temperature.
    fn readings() -> Vec<Reading> {
        let data = model::sample();
        vec![
            Reading::Cpu(Cpu { temp_idle_c: None, ..data.cpu.unwrap() }),
            Reading::System(data.system.unwrap()),
            Reading::Power(data.power.unwrap()),
            Reading::Gpu(data.gpu.unwrap()),
            Reading::Memory(data.memory.unwrap()),
            Reading::Battery(data.battery.unwrap()),
            Reading::Disk(data.disk.unwrap()),
            Reading::Logs(data.logs.unwrap()),
            Reading::Updates(data.updates.unwrap()),
        ]
    }

    #[test]
    fn todays_numbers_are_saved_once_and_only_with_the_idle_temperature() {
        let mut a = App::new(En, Theme::PLAIN, Vec::new());
        assert_eq!(a.start(), [Effect::Refresh, Effect::Read]);
        for reading in readings() {
            assert!(a.checking());
            assert_eq!(a.on_event(Event::Reading(reading)), [Effect::Refresh]);
        }
        assert!(!a.checking());
        let cpu = Reading::Cpu(model::sample().cpu.unwrap());
        assert_eq!(a.on_event(Event::Reading(cpu.clone())), [Effect::Refresh, Effect::Snapshot]);
        assert_eq!(a.on_event(Event::Reading(cpu)), [Effect::Refresh]);
        assert_eq!(a.on_event(Event::ReadingsDone), [Effect::Refresh]);
    }

    #[test]
    fn a_laptop_without_a_temperature_sensor_is_saved_too() {
        let mut a = App::new(En, Theme::PLAIN, Vec::new());
        a.start();
        for reading in readings() {
            a.on_event(Event::Reading(reading));
        }
        assert_eq!(a.on_event(Event::ReadingsDone), [Effect::Refresh, Effect::Snapshot]);
    }

    #[test]
    fn a_collector_that_fails_does_not_block_the_page_forever() {
        let mut a = App::new(En, Theme::PLAIN, Vec::new());
        a.start();
        a.on_event(Event::Reading(Reading::Updates(Updates::default())));
        a.set_checks(checks(), "2 things need attention".into());
        assert_eq!(a.headline(), "Checking…");
        a.on_event(Event::ReadingsDone);
        assert_eq!(a.headline(), "2 things need attention");
    }

    #[test]
    fn todays_numbers_are_saved_without_what_could_not_be_read() {
        let mut a = App::new(En, Theme::PLAIN, Vec::new());
        a.start();
        for reading in readings().into_iter().filter(|r| !matches!(r, Reading::Logs(_))) {
            a.on_event(Event::Reading(reading));
        }
        let cpu = Reading::Cpu(model::sample().cpu.unwrap());
        assert_eq!(a.on_event(Event::Reading(cpu)), [Effect::Refresh], "the log may still come");
        assert_eq!(a.on_event(Event::ReadingsDone), [Effect::Refresh, Effect::Snapshot]);
    }

    #[test]
    fn reading_again_keeps_the_idle_temperature_until_the_new_one_is_in() {
        let mut a = app(En);
        assert_eq!(key(&mut a, KeyCode::Char('r')), [Effect::Read]);
        assert_eq!(a.message().map(|m| m.1), Some("Reading everything again…".into()));
        let first = Cpu { temp_idle_c: None, temp_c: Some(70.0), ..Cpu::default() };
        a.on_event(Event::Reading(Reading::Cpu(first)));
        let cpu = a.data.cpu.clone().unwrap();
        assert_eq!((cpu.temp_c, cpu.temp_idle_c), (Some(70.0), Some(55.0)));

        // A change while the collectors run needs one more round, and only one.
        assert!(a.on_event(Event::Applied(Ok(()))).is_empty());
        assert!(a.on_event(Event::Applied(Ok(()))).is_empty());
        assert!(a.on_event(Event::ReadingsDone).contains(&Effect::Read));
        assert!(!a.on_event(Event::ReadingsDone).contains(&Effect::Read));
        key(&mut a, KeyCode::Home);
        assert_eq!(a.message(), None);
        assert!(!a.busy());
    }

    /// A CPU reading, first without and then with its idle temperature.
    fn cpu(idle: Option<f64>) -> Event {
        Event::Reading(Reading::Cpu(Cpu { temp_idle_c: idle, ..model::sample().cpu.unwrap() }))
    }

    fn idle(a: &App) -> Option<f64> {
        a.data.cpu.as_ref().and_then(|c| c.temp_idle_c)
    }

    /// The app has just been opened, and the collectors are running.
    fn started() -> App {
        let mut a = with_checks(App::new(En, Theme::PLAIN, Vec::new()), checks());
        a.resize(100, 28);
        a.start();
        a
    }

    /// Every reading arrives, except the second one of the CPU.
    fn all_but_idle(a: &mut App) {
        for reading in readings() {
            assert_eq!(a.on_event(Event::Reading(reading)), [Effect::Refresh]);
        }
    }

    #[test]
    fn a_test_during_the_readings_does_not_spoil_the_idle_temperature() {
        let end_of_test: [(Event, bool); 2] =
            [(Event::StressDone(None), false), (Event::StressDone(Some(Default::default())), true)];
        for (over, saved) in end_of_test {
            let mut a = started();
            key(&mut a, KeyCode::Enter);
            key(&mut a, KeyCode::Char('4'));
            assert_eq!(key(&mut a, KeyCode::Enter), [Effect::StressTest]);
            all_but_idle(&mut a);
            assert_eq!(a.on_event(cpu(Some(82.0))), [Effect::Refresh], "no snapshot of a hot laptop");
            assert_eq!(idle(&a), None);
            // The next round waits for the end of the test, also when something else asks for it.
            assert_eq!(a.on_event(Event::ReadingsDone), [Effect::Refresh]);
            assert!(a.on_event(Event::Applied(Ok(()))).is_empty());
            let effects = a.on_event(over);
            assert_eq!(effects.last(), Some(&Effect::Read));
            assert_eq!(effects.len(), 1 + usize::from(saved), "{effects:?}");

            assert_eq!(a.on_event(cpu(None)), [Effect::Refresh]);
            assert_eq!(a.on_event(cpu(Some(55.0))), [Effect::Refresh, Effect::Snapshot]);
            assert_eq!(idle(&a), Some(55.0));
            assert_eq!(a.on_event(Event::ReadingsDone), [Effect::Refresh], "once is enough");
        }
    }

    #[test]
    fn a_test_that_ends_before_the_readings_spoils_them_too() {
        let mut a = with_checks(app(En), checks());
        key(&mut a, KeyCode::Char('r'));
        key(&mut a, KeyCode::Enter);
        key(&mut a, KeyCode::Char('4'));
        key(&mut a, KeyCode::Enter);
        assert!(a.on_event(Event::StressDone(None)).is_empty(), "the collectors are still running");
        a.on_event(cpu(Some(82.0)));
        assert_eq!(idle(&a), Some(55.0), "the old one stays");
        assert_eq!(a.on_event(Event::ReadingsDone), [Effect::Refresh, Effect::Read]);
        a.on_event(cpu(Some(57.0)));
        assert_eq!(idle(&a), Some(57.0));
    }

    #[test]
    fn the_search_on_clean_up_does_not_spoil_the_idle_temperature() {
        let mut a = started();
        assert_eq!(key(&mut a, KeyCode::Tab), [Effect::Scan]);
        all_but_idle(&mut a);
        assert_eq!(a.on_event(cpu(Some(82.0))), [Effect::Refresh]);
        assert_eq!(a.on_event(Event::ReadingsDone), [Effect::Refresh]);
        assert!(a.on_event(Event::Scan(ScanEvent::Item(items().remove(0)))).is_empty());
        assert_eq!(a.on_event(Event::Scan(ScanEvent::Done)), [Effect::Read]);
        assert_eq!(a.on_event(cpu(Some(55.0))), [Effect::Refresh, Effect::Snapshot]);
        assert_eq!(a.on_event(Event::ReadingsDone), [Effect::Refresh]);
    }

    #[test]
    fn a_test_does_not_start_while_clean_up_is_busy() {
        for lang in [En, Id] {
            let mut a = with_checks(app(lang), checks());
            key(&mut a, KeyCode::Tab);
            key(&mut a, KeyCode::BackTab);
            for (check, number) in [("cooling", '4'), ("ssd", '1')] {
                a.open = None;
                open(&mut a, check);
                assert!(key(&mut a, KeyCode::Char(number)).is_empty() && a.dialog.is_none());
                let message = lang.t("   Wait until Clean up is done", "   Tunggu halaman Bersihkan selesai");
                let page = lines(&render(&mut a, 60, 16));
                assert!(page[14].starts_with(message) && !page[14].contains('…'), "{page:#?}");
            }
            a.on_event(Event::Scan(ScanEvent::Done));
            key(&mut a, KeyCode::Char('1'));
            assert!(a.dialog.is_some());
        }
    }

    #[test]
    fn tab_and_arrows_go_round_the_pages_and_search_only_once() {
        let mut a = with_checks(app(En), checks());
        assert_eq!(key(&mut a, KeyCode::Right), [Effect::Scan]);
        assert_eq!(a.page, Page::CleanUp);
        assert!(key(&mut a, KeyCode::Tab).is_empty());
        assert_eq!(a.page, Page::History);
        key(&mut a, KeyCode::Tab);
        assert_eq!(a.page, Page::Health);
        key(&mut a, KeyCode::Left);
        assert_eq!(a.page, Page::History);
        assert!(key(&mut a, KeyCode::BackTab).is_empty(), "the search is already running");
        assert_eq!(a.page, Page::CleanUp);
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
    fn after_a_change_the_app_says_what_changed() {
        let mut a = with_checks(app(En), checks());
        open(&mut a, "cooling");
        let effects = key(&mut a, KeyCode::Enter);
        assert!(matches!(effects[..], [Effect::Apply(_)]), "{effects:?}");
        assert!(key(&mut a, KeyCode::Enter).is_empty(), "one change at a time");
        assert_eq!(a.on_event(Event::Applied(Ok(()))), [Effect::Read]);
        let done = "The power profile changed from Performance to Balanced.";
        assert_eq!(a.message(), Some((Tone::Good, done.into())));
        a.on_event(Event::ReadingsDone);
        // It is over, so the next one can start, and a failed one doesn't claim to be done.
        assert!(matches!(key(&mut a, KeyCode::Enter)[..], [Effect::Apply(_)]));
        a.on_event(Event::Applied(Err("system76-power did not answer".into())));
        assert_eq!(a.message(), Some((Tone::Bad, "system76-power did not answer".into())));
    }

    #[test]
    fn what_was_put_aside_or_brought_back_is_said() {
        let mut data = model::sample();
        data.cpu = None;
        let evaluate = |known: &Known| crate::checks::evaluate(&data, &[], known, En);
        let mut a = with_checks(app(En), evaluate(&Known::default()));
        open(&mut a, "battery");
        key(&mut a, KeyCode::End);
        assert_eq!(key(&mut a, KeyCode::Enter), [Effect::PutAside("battery")]);
        assert_eq!(a.on_event(Event::PutAside(Ok("Battery".into()))), [Effect::Refresh]);
        let text = "Battery is under Known now. It comes back when it gets worse.";
        assert_eq!(a.message(), Some((Tone::Good, text.into())));

        let known = Known::of(&a.checks[..1]);
        let mut a = with_checks(app(En), evaluate(&known));
        open(&mut a, "battery");
        key(&mut a, KeyCode::End);
        assert_eq!(key(&mut a, KeyCode::Enter), [Effect::BringBack("battery")]);
        assert_eq!(a.on_event(Event::BroughtBack(Ok("Battery".into()))), [Effect::Refresh]);
        assert_eq!(a.message(), Some((Tone::Good, "Battery is shown as a finding again.".into())));

        for failed in [Event::PutAside(Err("disk full".into())), Event::BroughtBack(Err("disk full".into()))]
        {
            assert!(a.on_event(failed).is_empty());
            assert_eq!(a.message(), Some((Tone::Bad, "Could not save this: disk full".into())));
        }
    }

    #[test]
    fn results_of_actions_are_shown_and_read_again() {
        let mut a = with_checks(app(En), checks());
        assert_eq!(a.on_event(Event::Applied(Err("asusctl did not answer".into()))), [Effect::Read]);
        let page = lines(&render(&mut a, 80, 24));
        assert_eq!(page[22], "   asusctl did not answer");
        a.on_event(Event::ReadingsDone);
        assert_eq!(a.on_event(Event::TerminalDone(Ok(()))), [Effect::Read]);
        assert_eq!(a.message(), Some((Tone::Good, "Done".into())));

        assert!(a.on_event(Event::Saved(Err("Permission denied".into()))).is_empty());
        assert_eq!(a.message(), Some((Tone::Bad, "Could not save the history: Permission denied".into())));

        let smart = Smart { percentage_used: Some(23.0), ..Smart::default() };
        let effects = a.on_event(Event::SmartRead(Ok(smart)));
        assert!(
            matches!(&effects[..], [Effect::Save { kind: "smart", data }] if data["percentage_used"] == 23.0),
            "{effects:?}"
        );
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
                let text = lang.t("   Downloading sehatop 0.3.1…", "   Mengunduh sehatop 0.3.1…");
                assert_eq!(page[14], text);
            }
        }
    }

    #[test]
    fn the_end_of_an_update_is_told_and_the_release_forgotten() {
        for lang in [En, Id] {
            let mut a = with_checks(app(lang), checks());
            assert_eq!(a.on_event(Event::Release(release())), [Effect::Refresh]);
            open(&mut a, "updates");
            keys(&mut a, KeyCode::Enter, 2);
            let why = "GitHub can't be reached. Check your internet connection.";
            assert_eq!(a.on_event(Event::Updated(Err(why.into()))), [Effect::Refresh]);
            assert_eq!(a.message(), Some((Tone::Bad, why.into())));
            assert_eq!(a.data.release, Some(release()), "still there to try again");
            // Reading everything again doesn't forget it either.
            assert_eq!(key(&mut a, KeyCode::Char('r')), [Effect::Read]);
            for reading in readings() {
                a.on_event(Event::Reading(reading));
            }
            a.on_event(Event::ReadingsDone);
            assert_eq!(a.data.release, Some(release()));

            keys(&mut a, KeyCode::Enter, 1);
            assert_eq!(key(&mut a, KeyCode::Enter), [Effect::UpdateSehatop(release())]);
            let version = release().version;
            assert_eq!(a.on_event(Event::Updated(Ok(version))), [Effect::Refresh]);
            assert_eq!((a.data.release.is_none(), a.busy()), (true, false));
            let page = lines(&render(&mut a, 80, 24));
            let text = lang.t(
                "   sehatop 0.3.1 is installed. Close and open it to use it.",
                "   sehatop 0.3.1 sudah terpasang. Tutup lalu buka lagi untuk memakainya.",
            );
            assert_eq!(page[22], text);
        }
    }

    #[test]
    fn a_long_message_can_be_read_completely_in_every_window() {
        for lang in [En, Id] {
            for trouble in crate::update::troubles() {
                let text = trouble.text(lang);
                for mut a in views(lang).into_iter().filter(|a| a.dialog.is_none()) {
                    a.on_event(Event::Updated(Err(text.clone())));
                    for (w, h) in [(60, 16), (64, 18), (80, 24), (100, 28)] {
                        let page = lines(&render(&mut a, w, h));
                        let shown = page.join("\n");
                        // The page ends where the message starts, and the footer is still there.
                        let start = usize::from(message_row(a.page_height()));
                        let message: Vec<_> =
                            page[start..usize::from(h) - 1].iter().map(|l| l.trim()).collect();
                        assert_eq!(message.join(" "), text, "{w}x{h}\n{shown}");
                        assert!((1..=3).contains(&message.len()), "{w}x{h}\n{shown}");
                        assert!(!page[usize::from(h) - 1].is_empty(), "{w}x{h}\n{shown}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_message_without_end_leaves_the_rest_of_the_window_alone() {
        let mut a = with_checks(app(En), checks());
        a.on_event(Event::Applied(Err("much too long ".repeat(200))));
        let page = lines(&render(&mut a, 60, 16));
        assert!(page[0].contains("Health") && page[2].is_empty(), "{page:#?}");
        assert!(page[15].ends_with("q quit"), "{page:#?}");
    }

    #[test]
    fn enter_runs_nothing_that_a_long_message_hides() {
        let mut a = with_checks(app(En), checks());
        a.resize(60, 16);
        open(&mut a, "updates");
        a.on_event(Event::Applied(Err("word ".repeat(100))));
        let hidden = lines(&render(&mut a, 60, 16)).join("\n");
        assert!(!hidden.contains("Update sehatop"), "{hidden}");
        assert!(key(&mut a, KeyCode::Enter).is_empty() && a.dialog.is_none(), "now it is in view");
        assert!(lines(&render(&mut a, 60, 16)).join("\n").contains("Update sehatop"));
        key(&mut a, KeyCode::Enter);
        assert!(a.dialog.is_some());
    }

    #[test]
    fn leaving_during_an_update_says_what_is_installed() {
        for lang in [En, Id] {
            let mut a = with_checks(app(lang), checks());
            assert_eq!(a.stopped_update(None), None);
            open(&mut a, "updates");
            keys(&mut a, KeyCode::Enter, 2);
            assert_eq!(key(&mut a, KeyCode::Char('q')), [Effect::Quit]);
            let stopped = a.stopped_update(None).unwrap();
            let still = lang.t("is still installed", "masih terpasang");
            assert!(stopped.contains(&format!("sehatop {RUNNING} {still}")), "{stopped}");
            // The update was faster than the key.
            let done = a.stopped_update(Version::parse("0.3.1")).unwrap();
            assert!(done.contains("sehatop 0.3.1") && !done.contains(still), "{done}");
            a.on_event(Event::Updated(Err("no".into())));
            assert_eq!(a.stopped_update(None), None, "it was over already");
        }
    }

    #[test]
    fn a_tiny_window_only_asks_for_more_room() {
        for (lang, text) in [(En, "Please make this window larger"), (Id, "Perbesar dulu jendela ini")] {
            for (w, h) in [(59, 16), (60, 15), (100, 3)] {
                let mut a = with_checks(app(lang), checks());
                let page = lines(&render(&mut a, w, h));
                let filled: Vec<_> = page.iter().filter(|l| !l.is_empty()).collect();
                assert_eq!(filled.len(), 1, "{page:#?}");
                assert!(filled[0].contains(text));
                assert!(key(&mut a, KeyCode::Enter).is_empty() && a.open.is_none());
            }
            // Even without room for the sentence nothing may break.
            for (w, h) in [(1, 1), (10, 2)] {
                render(&mut with_checks(app(lang), checks()), w, h);
            }
        }
    }

    /// Every page and view of the app, as the keys that lead there.
    fn views(lang: Lang) -> Vec<App> {
        use KeyCode::{BackTab, Char, Enter, Tab};
        let ways: [&[KeyCode]; 14] = [
            &[],
            &[Enter],
            &[Enter, Char('2')],
            &[Enter, Char('4')],
            &[Enter, Char('4'), Enter],
            &[Tab],
            &[Tab, Enter],
            &[Tab, Enter, Enter],
            &[BackTab],
            &[BackTab, Enter],
            &[Char('j'), Char('j'), Char('j'), Enter],
            &[Char('j'), Char('j'), Char('j'), Enter, Enter],
            &[Char('j'), Char('j'), Char('j'), Char('j'), Enter],
            &[Char('j'), Char('j'), Char('j'), Char('j'), Enter, Enter],
        ];
        ways.iter()
            .map(|way| {
                let mut a = with_checks(app(lang), checks());
                a.set_history(trends(), "Disk use is up since 12 Dec".into(), notes());
                for item in items() {
                    a.on_event(Event::Scan(ScanEvent::Item(item)));
                }
                for code in *way {
                    key(&mut a, *code);
                }
                a
            })
            .collect()
    }

    /// What is different on this laptop, and its history.
    type Laptop<'a> = (fn(&mut Disk), &'a [Entry]);

    /// The page of the SSD and the question behind its first action, with the real texts: the health
    /// is known, the program for it is missing, and nobody knows how to install it, without and with
    /// an old reading.
    fn ssd_views(lang: Lang) -> Vec<App> {
        let old = Entry {
            ts: "2026-12-08T09:30:00+08:00".into(),
            kind: "smart".into(),
            data: serde_json::json!({"percentage_used": 23, "media_errors": 0, "unsafe_shutdowns": 363}),
            source: None,
        };
        let laptops: [Laptop; 4] = [
            (|d| d.smart = Some(Smart { percentage_used: Some(25.0), ..Smart::default() }), &[]),
            (
                |d| {
                    d.has_smartctl = false;
                    d.smartctl_install = Some("sudo zypper install smartmontools".into());
                },
                &[],
            ),
            (|d| d.has_smartctl = false, &[]),
            (|d| d.has_smartctl = false, &[old]),
        ];
        let view = |(edit, history): Laptop, asks: bool| {
            let mut data = model::sample();
            edit(data.disk.as_mut().unwrap());
            let mut a =
                with_checks(app(lang), crate::checks::evaluate(&data, history, &Known::default(), lang));
            open(&mut a, "ssd");
            if asks {
                key(&mut a, KeyCode::Enter);
            }
            a
        };
        laptops.into_iter().flat_map(|laptop| [view(laptop, false), view(laptop, true)]).collect()
    }

    #[test]
    fn every_view_fits_every_window_in_both_languages() {
        for lang in [En, Id] {
            for mut a in views(lang).into_iter().chain(ssd_views(lang)) {
                for (w, h) in [(60, 16), (64, 18), (80, 24), (100, 28), (200, 60)] {
                    let page = lines(&render(&mut a, w, h));
                    let shown = page.join("\n");
                    if a.dialog.is_none() {
                        // The row above the footer belongs to messages, and there is none now.
                        assert_eq!(page[usize::from(h) - 2], "", "{w}x{h}\n{shown}");
                    } else {
                        assert!(shown.contains(lang.t("Cancel", "Batal")), "{w}x{h}\n{shown}");
                    }
                    let footer = page[usize::from(h) - 1].trim();
                    let ends = [
                        lang.t("quit", "keluar"),
                        lang.t("back", "kembali"),
                        lang.t("stop", "hentikan"),
                        lang.t("next page", "halaman lain"),
                    ];
                    assert!(ends.iter().any(|end| footer.ends_with(end)), "{w}x{h}: {footer}");
                    assert!(page[0].contains("ASUS TUF"), "{w}x{h}: {}", page[0]);
                }
            }
        }
    }
}
