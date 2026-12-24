//! What the app shows and how it reacts to news. No terminal, thread, clock or file in here: keys
//! and events go in, `Effect`s come out, and the runtime carries them out. `input` has the keys.

use std::collections::VecDeque;
use std::time::Duration;

use serde_json::Value;

use super::cleanup::CleanUp;
use super::detail::Pane;
use super::dialog::Dialog;
use super::drawn::Drawn;
use super::ending;
use super::health;
use super::history::HistoryPage;
use super::layout::{Focus, Layout, MIN_SIZE, text_width};
use super::message::{Message, Tone, Undo};
use super::selection::Selection;
use super::test_run::TestRun;
use super::theme::Theme;
use crate::bench::{Sample, Speed, StressResult};
use crate::checks::{self, Action, ActionKind, Check, Setting, TakeBack};
use crate::clean::{CleanEvent, Item, ScanEvent};
use crate::history::{Entry, Trend};
use crate::known::Edit;
use crate::lang::Lang;
use crate::model::{Data, Reading, Release, Sensors, Smart};
use crate::update::{RUNNING, Version};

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
    /// Change this in the background, or put it back.
    Apply(Setting),
    TakeBack(TakeBack),
    /// Hide the findings of this check until they get worse, and show them again. To undo the other
    /// one it comes with the notes from before.
    PutAside(&'static str, Option<Edit>),
    BringBack(&'static str, Option<Edit>),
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
    /// What a change did, and the way back when it changed something, also if it failed halfway.
    Applied(Result<String, String>, Option<TakeBack>),
    /// The id and name of the check that the user knows about now, or no longer, and the notes from
    /// before.
    PutAside(&'static str, Result<(String, Edit), String>),
    BroughtBack(&'static str, Result<(String, Edit), String>),
    /// This command in the real terminal ended.
    TerminalDone(String, Result<(), String>),
    SmartRead(Result<Smart, String>),
    StressSample(Sample),
    /// The result and its verdict; `None` when the user stopped it.
    StressDone(Option<(StressResult, String)>),
    DiskResult(usize, Option<Speed>),
    /// The same for the disk test.
    DiskDone(Option<(Value, String)>),
    /// The running test ended without a result; the sentence tells the user why.
    TestFailed(String),
    /// GitHub has answered. Comes at most once.
    Release(Release),
    /// This version of sehatop is in place now.
    Updated(Result<Version, String>),
}

pub struct App {
    pub lang: Lang,
    pub theme: Theme,
    pub width: u16,
    pub height: u16,
    pub page: Page,
    /// Time since the start, told by the runtime before every key and click.
    pub clock: Duration,
    /// When Enter was pressed the last time.
    pub(super) last_enter: Option<Duration>,
    /// Something visible changed since the last frame.
    pub dirty: bool,
    /// What stood where on the last frame.
    pub drawn: Drawn,

    pub data: Data,
    pub entries: Vec<Entry>,
    /// CPU temperature, one reading per second, newest last.
    pub temperatures: VecDeque<Option<f64>>,

    pub checks: Vec<Check>,
    headline: String,
    pub selected: Selection,
    /// The side of the Health page that has the keys.
    pub focus: Focus,
    /// The details of the selected check.
    pub pane: Pane,
    /// A test that is running, or whose result is still on the screen.
    pub test: Option<TestRun>,
    pub cleanup: CleanUp,
    pub history: HistoryPage,

    pub dialog: Option<Dialog>,
    /// The list of all keys lies on top of everything.
    pub help: bool,
    pub(super) message: Option<Message>,
    /// A setting is being changed.
    pub(super) applying: bool,
    /// The new sehatop that is being downloaded.
    pub(super) updating: Option<Version>,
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
            clock: Duration::ZERO,
            last_enter: None,
            dirty: true,
            drawn: Drawn::default(),
            data: Data::default(),
            entries,
            temperatures: VecDeque::with_capacity(CHART_SECONDS),
            checks: Vec::new(),
            headline: String::new(),
            selected: Selection::default(),
            focus: Focus::List,
            pane: Pane::default(),
            test: None,
            cleanup: CleanUp::default(),
            history: HistoryPage::default(),
            dialog: None,
            help: false,
            message: None,
            applying: false,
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

    /// This frame is on the screen now.
    pub fn on_screen(&mut self, drawn: Drawn) {
        (self.drawn, self.dirty) = (drawn, false);
        let (now, hidden) = (self.clock, self.help || self.too_small());
        if let Some(dialog) = self.dialog.as_mut().filter(|_| !hidden) {
            dialog.shown(now);
        }
    }

    pub fn too_small(&self) -> bool {
        self.width < MIN_SIZE.0 || self.height < MIN_SIZE.1
    }

    /// Where everything is now. A message takes its rows from the page.
    pub fn layout(&self) -> Layout {
        let room = text_width(self.width);
        let bar = self.message().map_or(0, |message| message.height(room, self.lang));
        Layout::new(self.width, self.height, bar)
    }

    /// Is there room for a list and a pane?
    pub fn wide(&self) -> bool {
        Layout::new(self.width, self.height, 0).split.is_some()
    }

    /// The keys act on the pane, or on its page in a narrow window. A test and a guide always
    /// have them, because they are there to be read.
    pub fn in_pane(&self) -> bool {
        self.test.is_some() || self.pane.guide.is_some() || self.focus == Focus::Pane
    }

    pub fn set_checks(&mut self, checks: Vec<Check>, headline: String) {
        let place = |app: &App| {
            let index = app.selected.index(&app.check_ids());
            (app.selected_check().map(|check| check.id), health::row_of(&app.checks, index))
        };
        let (id, row) = place(self);
        let chosen = self.selected.pinned();
        let action = self.selected_action().cloned();
        self.checks = checks;
        self.headline = headline;
        self.go_to_result(id);
        self.selected.follow(&self.check_ids());
        if !self.checking() {
            // The first line is only a guess until everything is in. From then on the user reads.
            self.selected.pin(&self.check_ids());
        }
        let (now, new_row) = place(self);
        self.selected.shift(row, new_row);
        if now == id {
            self.follow_action(action.as_ref());
        } else {
            // A guide can still be read to its end.
            self.pane = Pane { guide: self.pane.guide.take(), moved: chosen, ..Pane::default() };
            self.focus = Focus::List;
            self.close_question();
        }
        self.dirty = true;
    }

    /// A setting that is right now may need no line any more. Then what came of it is on another one.
    fn go_to_result(&mut self, selected: Option<&'static str>) {
        let ids = self.check_ids();
        let Some(id) = selected.filter(|id| self.selected.pinned() && !ids.contains(id)) else { return };
        if let Some(line) = checks::result_of(id).and_then(|id| ids.iter().position(|i| *i == id)) {
            self.selected.go(&ids, self.selected.at(&ids).with_line(line));
        }
    }

    pub fn selected_action(&self) -> Option<&Action> {
        self.selected_check()?.detail.actions.get(self.pane.at.line)
    }

    /// Stay on this action while others come and go around it. If it is gone, the first one is next,
    /// and a question about it makes no sense any more.
    fn follow_action(&mut self, before: Option<&Action>) {
        let Some(check) = self.selected_check() else { return };
        let actions = &check.detail.actions;
        // "Show it as a finding again" takes the place of "I know about this". The other way round,
        // one more Enter would hide the line again.
        let same = |now: &Action, before: &Action| {
            let kinds = (&before.kind, &now.kind);
            now.label == before.label || matches!(kinds, (ActionKind::PutAside(_), ActionKind::BringBack(_)))
        };
        let before = before.filter(|_| !self.pane.moved);
        let at = before.and_then(|before| actions.iter().position(|now| same(now, before)));
        let another = at.is_none() && !actions.is_empty() && (before.is_some() || self.pane.moved);
        if self.pane.entered {
            self.pane.at.line = at.unwrap_or(0);
            self.pane.moved = another;
        }
        if at.is_none() {
            self.close_question();
        }
    }

    /// Clean up asks its own question, which has nothing to do with the checks.
    fn close_question(&mut self) {
        if self.page == Page::Health {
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

    pub fn selected_check(&self) -> Option<&Check> {
        self.checks.get(self.selected.index(&self.check_ids()))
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

    pub fn testing(&self) -> bool {
        self.test.as_ref().is_some_and(TestRun::running)
    }

    /// Our own work that heats the CPU.
    fn working(&self) -> bool {
        self.testing() || self.cleanup.working()
    }

    /// Something is going on, so the runtime should look for news more often.
    pub fn busy(&self) -> bool {
        self.reading || self.applying || self.updating.is_some() || self.working()
    }

    pub fn go(&mut self, page: Page) -> Vec<Effect> {
        self.page = page;
        self.message = None;
        if page != Page::CleanUp || !self.cleanup.start_scan() {
            return Vec::new();
        }
        self.work_begins();
        vec![Effect::Scan]
    }

    pub fn reload(&mut self) -> Vec<Effect> {
        self.refreshing = true;
        self.message = None;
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

    pub fn work_begins(&mut self) {
        self.spoiled |= self.reading;
    }

    /// Read what is still missing: something changed meanwhile, or the idle temperature didn't
    /// count. A new one can only be measured after our own work.
    fn catch_up(&mut self) -> Vec<Effect> {
        let idle_missing = self.spoiled && !self.working();
        if !self.reading && (self.read_again || idle_missing) { self.read() } else { Vec::new() }
    }

    // -------------------------------------------------------------- events

    pub fn on_event(&mut self, event: Event) -> Vec<Effect> {
        let lang = self.lang;
        if !matches!(event, Event::Sensors(_)) {
            self.dirty = true;
        }
        match event {
            Event::Reading(reading) => {
                let of_disk = matches!(reading, Reading::Disk(_));
                self.apply(reading);
                if of_disk {
                    self.disk_was_read();
                }
                self.refreshed()
            }
            Event::ReadingsDone => self.readings_done(),
            Event::Sensors(sensors) => {
                if self.temperatures.len() == CHART_SECONDS {
                    self.temperatures.pop_front();
                }
                self.temperatures.push_back(sensors.temp_c);
                self.dirty |= self.drawn.live;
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
            Event::Applied(result, back) => {
                self.applying = false;
                let undo = back.map(Undo::Change);
                match result {
                    Ok(done) => self.tell(Tone::Good, done, undo),
                    Err(why) => self.tell(Tone::Bad, why, undo),
                }
                self.read()
            }
            Event::TerminalDone(command, result) => {
                match ending::of_command(&command, result, lang) {
                    Ok(done) => self.say(Tone::Good, done),
                    Err(why) => self.say(Tone::Bad, why),
                }
                self.read()
            }
            Event::PutAside(id, Ok((name, before))) => {
                let text = lang.t(
                    format!("{name} moved to the end of the list. It comes back when it gets worse."),
                    format!("{name} pindah ke akhir daftar. Nanti naik lagi kalau memburuk."),
                );
                self.tell(Tone::Good, text, Some(Undo::PutAside(id, before)));
                vec![Effect::Refresh]
            }
            Event::BroughtBack(id, Ok((name, before))) => {
                let text = lang.t(
                    format!("{name} is shown as a finding again."),
                    format!("{name} ditampilkan lagi seperti semula."),
                );
                self.tell(Tone::Good, text, Some(Undo::BringBack(id, before)));
                vec![Effect::Refresh]
            }
            Event::PutAside(_, Err(why)) | Event::BroughtBack(_, Err(why)) => {
                let text =
                    lang.t(format!("Could not save this: {why}"), format!("Ini tidak bisa disimpan: {why}"));
                self.say(Tone::Bad, text);
                Vec::new()
            }
            Event::SmartRead(Ok(smart)) => {
                self.say(Tone::Good, ending::of_smart(&smart, lang));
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
            Event::DiskDone(Some((data, verdict))) => {
                let mut effects = vec![Effect::Save { kind: "disk", data }];
                effects.extend(self.finish_test(verdict));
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

    fn after_cleaning(&mut self) -> Vec<Effect> {
        if self.cleanup.take_finished() {
            self.message = self.cleanup.result(self.lang, None);
            self.read()
        } else if self.page == Page::CleanUp {
            self.cleanup.ask_password()
        } else {
            // A password prompt must not take the screen away from another page or a test. The
            // line above the footer tells it instead, so no old result may stand there.
            if self.cleanup.waiting() {
                self.message = None;
            }
            self.catch_up()
        }
    }

    /// Now the result of a cleaning can say how much is free, unless something else stands there.
    fn disk_was_read(&mut self) {
        // A round that began before the end of the cleaning still has the old number.
        if self.read_again || !self.cleanup.disk_was_read() {
            return;
        }
        let free = self.data.disk.as_ref().and_then(|disk| disk.root).map(|root| root.free);
        if self.message.is_some() && self.message == self.cleanup.result(self.lang, None) {
            self.message = self.cleanup.result(self.lang, free);
        }
    }

    fn finish_test(&mut self, outcome: String) -> Vec<Effect> {
        if let Some(test) = &mut self.test {
            test.outcome = Some(outcome);
        }
        self.catch_up()
    }

    pub fn say(&mut self, tone: Tone, text: impl Into<String>) {
        self.tell(tone, text, None);
    }

    /// The same with a way back.
    pub fn tell(&mut self, tone: Tone, text: impl Into<String>, undo: Option<Undo>) {
        self.message = Some(Message { undo, ..Message::new(tone, text) });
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
    pub fn message(&self) -> Option<Message> {
        let plain = |text: &str| Some(Message::new(Tone::Plain, text));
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
        } else if self.page == Page::CleanUp && self.cleanup.may_take_long() {
            plain(match self.cleanup.asks_password() {
                true => self.lang.t(
                    "This may take some minutes. It asks for your password at the end.",
                    "Ini bisa makan beberapa menit. Di akhir nanti diminta kata sandi.",
                ),
                false => self.lang.t("This may take some minutes", "Ini bisa makan beberapa menit"),
            })
        } else if self.page == Page::CleanUp && self.cleanup.asks_password() {
            plain(self.lang.t("It asks for your password at the end", "Di akhir nanti diminta kata sandi"))
        } else if self.applying {
            plain(self.lang.t("Working…", "Sedang dikerjakan…"))
        } else if let Some(version) = self.updating {
            plain(
                &self
                    .lang
                    .t(format!("Downloading sehatop {version}…"), format!("Mengunduh sehatop {version}…")),
            )
        } else if self.refreshing {
            plain(self.lang.t("Reading everything again…", "Membaca ulang semuanya…"))
        } else {
            None
        }
    }
}

fn save(kind: &'static str, value: &impl serde::Serialize) -> Vec<Effect> {
    serde_json::to_value(value).map_or(Vec::new(), |data| vec![Effect::Save { kind, data }])
}

#[cfg(test)]
mod tests {
    use ratatui::crossterm::event::KeyCode;

    use super::super::fixtures::{app, bar, checks, items, key, keys, open, release, with_checks};
    use super::*;
    use crate::clean::ScanEvent;
    use crate::lang::Lang::{En, Id};
    use crate::model::{self, Cpu, Updates};

    fn told(a: &App) -> Option<(Tone, String)> {
        a.message().map(|m| (m.tone, m.text))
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
        assert_eq!(a.message().map(|m| m.text), Some("Reading everything again…".into()));
        let first = Cpu { temp_idle_c: None, temp_c: Some(70.0), ..Cpu::default() };
        a.on_event(Event::Reading(Reading::Cpu(first)));
        let cpu = a.data.cpu.clone().unwrap();
        assert_eq!((cpu.temp_c, cpu.temp_idle_c), (Some(70.0), Some(55.0)));

        // A change while the collectors run needs one more round, and only one.
        assert!(a.on_event(Event::TerminalDone("sudo x".into(), Ok(()))).is_empty());
        assert!(a.on_event(Event::TerminalDone("sudo x".into(), Ok(()))).is_empty());
        assert!(a.on_event(Event::ReadingsDone).contains(&Effect::Read));
        assert!(!a.on_event(Event::ReadingsDone).contains(&Effect::Read));
        key(&mut a, KeyCode::Esc);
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
            assert!(a.on_event(Event::TerminalDone("sudo x".into(), Ok(()))).is_empty());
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
    fn results_of_actions_are_shown_and_read_again() {
        let mut a = with_checks(app(En), checks());
        assert_eq!(
            a.on_event(Event::TerminalDone("sudo x".into(), Err("asusctl did not answer".into()))),
            [Effect::Read]
        );
        assert_eq!(bar(&mut a, 80, 24), "✗ asusctl did not answer.");
        a.on_event(Event::ReadingsDone);
        assert_eq!(a.on_event(Event::TerminalDone("sudo x".into(), Ok(()))), [Effect::Read]);
        assert_eq!(told(&a), Some((Tone::Good, "The command ended without an error.".into())));

        assert!(a.on_event(Event::Saved(Err("Permission denied".into()))).is_empty());
        assert_eq!(told(&a), Some((Tone::Bad, "Could not save the history: Permission denied".into())));

        let smart = Smart { percentage_used: Some(23.0), ..Smart::default() };
        let effects = a.on_event(Event::SmartRead(Ok(smart)));
        assert!(
            matches!(&effects[..], [Effect::Save { kind: "smart", data }] if data["percentage_used"] == 23.0),
            "{effects:?}"
        );
        assert_eq!(told(&a), Some((Tone::Good, "The SSD's health is read: 23% worn.".into())));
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
            assert_eq!(told(&a), Some((Tone::Bad, why.into())));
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
            let text = lang.t(
                "✓ sehatop 0.3.1 is installed. Close and open it to use it.",
                "✓ sehatop 0.3.1 sudah terpasang. Tutup lalu buka lagi untuk memakainya.",
            );
            assert_eq!(bar(&mut a, 80, 24), text);
        }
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
}
