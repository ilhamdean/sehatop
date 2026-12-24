//! Connects the app to the machine: the terminal, the threads, and what the other modules do.

use std::collections::VecDeque;
use std::io::{self, IsTerminal};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use ratatui::crossterm::event as input;
use serde_json::Value;

use super::app::{App, Effect, Event};
use super::drawn::Drawn;
use super::frame::draw;
use super::terminal::{Screen, read_visibly, restore, run_visibly, say, wait_for_enter};
use super::test_run::STRESS_SECONDS;
use super::text::sentence;
use super::theme::Theme;
use crate::brightness::Lights;
use crate::checks::{Change, Check, Setting, TakeBack};
use crate::clean::{CleanEvent, Item, ScanEvent};
use crate::known::{self, Edit, Known};
use crate::lang::Lang;
use crate::model::{Battery, Power, Release};
use crate::util::{self, Failure};
use crate::{bench, checks, clean, collect, history, update};

/// How long to wait for a key before looking for news from the threads. Keys wake the app at
/// once in either case.
const WAIT_BUSY: Duration = Duration::from_millis(50);
const WAIT_IDLE: Duration = Duration::from_millis(250);
/// Stopping a test kills its processes and removes its file, which takes well under a second.
const STOP_TIMEOUT: Duration = Duration::from_secs(3);
/// Settings go to a service that answers within a second; more than this means it hangs.
const APPLY_TIMEOUT: Duration = Duration::from_secs(15);

pub fn run(lang: Lang) -> io::Result<()> {
    if !io::stdout().is_terminal() {
        return Err(io::Error::other(lang.t(
            "the app needs a terminal, use `sehatop report` for plain text",
            "aplikasi ini butuh terminal, pakai `sehatop report` untuk teks biasa",
        )));
    }
    // It can't move the cursor, so every frame would come out as a heap of codes.
    if std::env::var_os("TERM").is_some_and(|term| term == "dumb") {
        return Err(io::Error::other(lang.t(
            "this terminal can't show the app, use `sehatop report` for plain text",
            "terminal ini tidak bisa menampilkan aplikasinya, pakai `sehatop report` untuk teks biasa",
        )));
    }
    let theme = Theme::detect();
    let jobs = Jobs::default();
    // Dropped after the screen: the terminal is back at once, then the last work is stopped.
    let _stop = StopOnDrop(jobs.clone());
    let screen = Screen::open()?;
    watch_signals(jobs.clone(), screen.lent.clone())?;
    let (tx, rx) = channel();
    let app = App::new(lang, theme, Vec::new());
    let (known, test) = (Known::default(), Arc::default());
    let start = Instant::now();
    let mut runtime = Runtime { app, start, screen, jobs: jobs.clone(), lang, tx, rx, test, known };
    let result = runtime.run();
    let Runtime { app, screen, rx, .. } = runtime;
    drop(screen);
    jobs.stop();
    // An update may have ended just before it could be stopped.
    let installed = rx.try_iter().find_map(|event| match event {
        Event::Updated(result) => result.ok(),
        _ => None,
    });
    if let Some(text) = app.stopped_update(installed) {
        say(&text);
    }
    result
}

/// Work that has to end before the process does.
#[derive(Clone, Default)]
struct Jobs(Arc<Mutex<Vec<Job>>>);

struct Job {
    cancel: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

impl Jobs {
    fn lock(&self) -> MutexGuard<'_, Vec<Job>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn start(&self, cancel: Arc<AtomicBool>, work: impl FnOnce() + Send + 'static) {
        let mut jobs = self.lock();
        jobs.retain(|job| !job.thread.is_finished());
        jobs.push(Job { cancel, thread: thread::spawn(work) });
    }

    /// Ask everything to stop and wait for it, but not forever. Quitting and a signal may do this
    /// at the same time, and neither may end the process early. So the jobs stay in the list until
    /// they are really over.
    fn stop(&self) {
        let deadline = Instant::now() + STOP_TIMEOUT;
        while self.still_running() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn still_running(&self) -> bool {
        let mut jobs = self.lock();
        jobs.retain(|job| !job.thread.is_finished());
        for job in jobs.iter() {
            job.cancel.store(true, Relaxed);
        }
        !jobs.is_empty()
    }
}

/// The answer of a thread. It is sent when this goes out of scope, so also after a panic: whoever
/// waits for the work always hears that it is over.
struct Reply {
    tx: Sender<Event>,
    event: Option<Event>,
}

impl Reply {
    /// `failed` is sent if the work never gets to `send`.
    fn new(tx: &Sender<Event>, failed: Event) -> Reply {
        Reply { tx: tx.clone(), event: Some(failed) }
    }

    fn send(mut self, event: Event) {
        self.event = Some(event);
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        if let Some(event) = self.event.take() {
            let _ = self.tx.send(event);
        }
    }
}

struct StopOnDrop(Jobs);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.stop();
    }
}

/// `kill`, a closed window or a logout must not leave a load process or a test file behind.
fn watch_signals(jobs: Jobs, lent: Arc<AtomicBool>) -> io::Result<()> {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
    let mut signals = signal_hook::iterator::Signals::new([SIGINT, SIGTERM, SIGHUP])?;
    thread::spawn(move || {
        for signal in signals.forever() {
            // While a command has the terminal, Ctrl+C stops that command and not the app. In
            // the app itself Ctrl+C arrives as a key.
            if signal == SIGINT && lent.load(Relaxed) {
                continue;
            }
            jobs.stop();
            restore();
            std::process::exit(128 + signal);
        }
    });
    Ok(())
}

struct Runtime {
    app: App,
    start: Instant,
    screen: Screen,
    jobs: Jobs,
    lang: Lang,
    tx: Sender<Event>,
    rx: Receiver<Event>,
    /// Stops the running test.
    test: Arc<AtomicBool>,
    /// What the user has put aside.
    known: Known,
}

impl Runtime {
    fn run(&mut self) -> io::Result<()> {
        self.draw()?;
        self.watch_sensors();
        self.look_for_release();
        self.app.entries = history::load();
        self.known = known::load();
        let mut effects = self.app.start();
        while !self.perform(effects)? {
            if self.app.dirty {
                self.draw()?;
            }
            effects = self.keys(if self.app.busy() { WAIT_BUSY } else { WAIT_IDLE })?;
            while let Ok(event) = self.rx.try_recv() {
                effects.extend(self.app.on_event(event));
            }
        }
        Ok(())
    }

    fn draw(&mut self) -> io::Result<()> {
        let app = &mut self.app;
        let mut drawn = Drawn::default();
        self.screen.terminal.draw(|frame| {
            // Asking the terminal again could give another size than the one this frame has.
            let size = frame.area();
            app.resize(size.width, size.height);
            drawn = draw(app, frame);
        })?;
        app.clock = self.start.elapsed();
        app.on_screen(drawn);
        Ok(())
    }

    /// Wait for a key or a click, then take everything that is already there.
    fn keys(&mut self, mut wait: Duration) -> io::Result<Vec<Effect>> {
        let mut effects = Vec::new();
        while input::poll(wait)? {
            let event = input::read()?;
            self.app.clock = self.start.elapsed();
            match event {
                input::Event::Key(key) => effects.extend(self.app.on_key(key)),
                input::Event::Mouse(mouse) => effects.extend(self.app.on_mouse(mouse)),
                input::Event::Resize(..) => self.app.dirty = true,
                _ => {}
            }
            wait = Duration::ZERO;
        }
        Ok(effects)
    }

    /// `true` when the user quits.
    fn perform(&mut self, effects: Vec<Effect>) -> io::Result<bool> {
        let mut queue = VecDeque::from(effects);
        let mut refresh = false;
        while let Some(effect) = queue.pop_front() {
            let event = match effect {
                Effect::Quit => return Ok(true),
                Effect::Refresh => {
                    refresh = true;
                    None
                }
                Effect::Terminal(command) => Some(self.terminal(&command)?),
                Effect::CleanInTerminal(commands) => Some(self.clean_in_terminal(commands)?),
                Effect::ReadSmart(device) => Some(self.read_smart(&device)?),
                Effect::Snapshot => {
                    let (data, entries) = (&self.app.data, &self.app.entries);
                    if let Some(smart) = history::smart_due(entries, data) {
                        queue.push_back(Effect::Save { kind: "smart", data: smart });
                    }
                    history::snapshot_due(entries).then(|| saved("snapshot", history::snapshot(data)))
                }
                Effect::Save { kind, data } => Some(saved(kind, data)),
                Effect::PutAside(id, before) => {
                    let edit = |_: &Known, check: &Check| before.unwrap_or_else(|| known::put_aside(check));
                    self.keep_known(id, edit).map(|result| Event::PutAside(id, result))
                }
                Effect::BringBack(id, before) => {
                    let edit =
                        |known: &Known, check: &Check| before.unwrap_or_else(|| known.bring_back(check));
                    self.keep_known(id, edit).map(|result| Event::BroughtBack(id, result))
                }
                effect => {
                    self.start(effect);
                    None
                }
            };
            if let Some(event) = event {
                queue.extend(self.app.on_event(event));
            }
        }
        // Readings often arrive together; the checks only have to be worked out once.
        if refresh {
            self.refresh();
        }
        Ok(false)
    }

    /// Change the notes about this check. `None` when its line is gone in the meantime.
    fn keep_known(
        &mut self,
        id: &str,
        edit: impl FnOnce(&Known, &Check) -> Edit,
    ) -> Option<Result<(String, Edit), String>> {
        let check = self.app.checks.iter().find(|check| check.id == id)?;
        Some(match known::save(edit(&self.known, check)) {
            Ok((known, before)) => {
                self.known = known;
                Ok((check.name.clone(), before))
            }
            Err(why) => Err(why.to_string()),
        })
    }

    fn refresh(&mut self) {
        let (data, entries, lang) = (&self.app.data, &self.app.entries, self.lang);
        let checks = checks::evaluate(data, entries, &self.known, lang);
        let solved = checks::solved(data, entries, &self.known);
        // Nobody asked for this, so nobody waits for an answer. It is tried again the next time.
        if !solved.is_empty()
            && let Ok((known, _)) = known::save(solved)
        {
            self.known = known;
        }
        let headline = checks::headline(&checks, lang);
        let trends = history::trends(entries, data, lang);
        let change = history::headline(&trends, lang);
        let notes = history::notes(entries, lang);
        self.app.set_checks(checks, headline);
        self.app.set_history(trends, change, notes);
    }

    /// What runs in the background and answers later.
    fn start(&mut self, effect: Effect) {
        match effect {
            Effect::Read => self.read(),
            Effect::Scan => self.scan(),
            Effect::Clean(items) => self.clean(items),
            Effect::Apply(setting) => self.change_setting(move |lang| {
                // Read now, because it may have been changed elsewhere since the last time.
                let before = (collect::power(), collect::battery());
                let change = checks::change(setting, &before.0, &before.1, lang)?;
                let (result, back) = apply(&change, &Lights::of_this_laptop(), lang);
                let result = result.map_err(|why| {
                    // An error alone doesn't tell what applies now.
                    let now = (collect::power(), collect::battery());
                    after_an_error(setting, &before, &now, &why, lang)
                });
                Some((result, back))
            }),
            Effect::TakeBack(back) => {
                self.change_setting(move |lang| Some(take_back(back, &Lights::of_this_laptop(), lang)))
            }
            Effect::StressTest => self.stress_test(),
            Effect::DiskTest => self.disk_test(),
            Effect::StopTest => self.test.store(true, Relaxed),
            Effect::UpdateSehatop(release) => self.update_sehatop(release),
            _ => {}
        }
    }

    fn change_setting(&self, change: impl FnOnce(Lang) -> Option<Applied> + Send + 'static) {
        let lang = self.lang;
        let failed = lang.t("This did not work, please try again", "Ini tidak berhasil, coba lagi");
        let reply = Reply::new(&self.tx, Event::Applied(Err(failed.into()), None));
        thread::spawn(move || {
            if let Some((result, back)) = change(lang) {
                reply.send(Event::Applied(result, back));
            }
        });
    }

    /// One reading per second from the start, because the chart shows the last two minutes.
    fn watch_sensors(&self) {
        let tx = self.tx.clone();
        thread::spawn(move || {
            while tx.send(Event::Sensors(collect::sensors())).is_ok() {
                thread::sleep(Duration::from_secs(1));
            }
        });
    }

    /// Asks GitHub once per start. Nothing waits for the answer, and without one nothing is said.
    fn look_for_release(&self) {
        let unwanted = std::env::var_os("SEHATOP_NO_UPDATE_CHECK").is_some_and(|value| !value.is_empty());
        if unwanted || !update::fits_here() {
            return;
        }
        // Asked now: once another window has updated sehatop, the answer would be a deleted file.
        let Ok(file) = std::env::current_exe() else { return };
        let (tx, cancel) = (self.tx.clone(), Arc::new(AtomicBool::new(false)));
        self.jobs.start(cancel.clone(), move || {
            if let Ok(version) = update::newest(&cancel) {
                let _ = tx.send(Event::Release(Release { version, file }));
            }
        });
    }

    fn update_sehatop(&self, release: Release) {
        let lang = self.lang;
        let failed = lang.t("This did not work, please try again", "Ini tidak berhasil, coba lagi");
        let reply = Reply::new(&self.tx, Event::Updated(Err(failed.into())));
        let cancel = Arc::new(AtomicBool::new(false));
        self.jobs.start(cancel.clone(), move || {
            let Release { version, file } = release;
            let result = update::install(version, &file, &cancel);
            reply.send(Event::Updated(result.map_err(|why| why.text(lang))));
        });
    }

    fn read(&self) {
        let (tx, readings) = channel();
        collect::spawn_all(&tx);
        // Only the collectors hold a sender now, so the loop below ends with the last of them.
        drop(tx);
        let tx = self.tx.clone();
        thread::spawn(move || {
            for reading in readings {
                let _ = tx.send(Event::Reading(reading));
            }
            let _ = tx.send(Event::ReadingsDone);
        });
    }

    fn scan(&self) {
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, found) = channel();
        clean::scan(self.lang, &tx, &cancel);
        drop(tx);
        let tx = self.tx.clone();
        // This job ends with the last search thread, so waiting for it means waiting for them.
        self.jobs.start(cancel, move || {
            let mut done = false;
            for event in found {
                done |= event == ScanEvent::Done;
                let _ = tx.send(Event::Scan(event));
            }
            if !done {
                let _ = tx.send(Event::Scan(ScanEvent::Done));
            }
        });
    }

    fn clean(&self, items: Vec<Item>) {
        let (tx, events) = channel();
        clean::clean(items, self.lang, &tx);
        drop(tx);
        let tx = self.tx.clone();
        thread::spawn(move || {
            for event in events.iter().take_while(|e| *e != CleanEvent::AllDone) {
                let _ = tx.send(Event::Clean(event));
            }
            // Sent exactly once, also when the cleaning ended early.
            let _ = tx.send(Event::Clean(CleanEvent::AllDone));
        });
    }

    fn stress_test(&mut self) {
        let (cancel, reply) = self.new_test();
        let (tx, lang, stop) = (self.tx.clone(), self.lang, cancel.clone());
        self.jobs.start(cancel, move || {
            let result = bench::cpu_stress(STRESS_SECONDS, bench::COOLDOWN_SECONDS, &stop, |sample| {
                let _ = tx.send(Event::StressSample(*sample));
            });
            let stopped = result.cancelled || stop.load(Relaxed);
            let verdict = bench::verdict(&result, lang);
            reply.send(Event::StressDone((!stopped).then_some((result, verdict))));
        });
    }

    fn disk_test(&mut self) {
        let entries = self.app.entries.clone();
        let (cancel, reply) = self.new_test();
        let (tx, lang, stop) = (self.tx.clone(), self.lang, cancel.clone());
        self.jobs.start(cancel, move || {
            let result = bench::disk_speed(&stop, lang, |index, speed| {
                let _ = tx.send(Event::DiskResult(index, speed));
            });
            reply.send(match result {
                _ if stop.load(Relaxed) => Event::DiskDone(None),
                Ok(data) => {
                    let verdict = bench::disk_verdict(&data, &entries, lang);
                    Event::DiskDone(Some((data, verdict)))
                }
                Err(why) => Event::TestFailed(why),
            });
        });
    }

    /// The flag that stops this test, and its answer.
    fn new_test(&mut self) -> (Arc<AtomicBool>, Reply) {
        self.test = Arc::default();
        let failed = self.lang.t("The test ended with an error.", "Tesnya berhenti karena kesalahan.");
        (self.test.clone(), Reply::new(&self.tx, Event::TestFailed(failed.into())))
    }

    fn terminal(&mut self, command: &str) -> io::Result<Event> {
        let lang = self.lang;
        let result = self.screen.lend(|| {
            let result = run_visibly(command, lang);
            wait_for_enter(lang);
            result
        })?;
        Ok(Event::TerminalDone(command.to_string(), result))
    }

    fn clean_in_terminal(&mut self, commands: Vec<(&'static str, String)>) -> io::Result<Event> {
        let lang = self.lang;
        let results = self.screen.lend(|| {
            let results = commands.iter().map(|(key, command)| (*key, run_visibly(command, lang))).collect();
            wait_for_enter(lang);
            results
        })?;
        Ok(Event::CleanedInTerminal(results))
    }

    fn read_smart(&mut self, device: &str) -> io::Result<Event> {
        let lang = self.lang;
        let smart = self.screen.lend(|| {
            // The exit code of smartctl is a set of flags and not zero on many healthy disks, so
            // only the output counts.
            let output = read_visibly(&["sudo", "smartctl", "-j", "-a", device], lang);
            let smart = output.and_then(|json| collect::parse_smart(&json));
            if smart.is_none() {
                say(no_smart(lang));
                wait_for_enter(lang);
            }
            smart
        })?;
        Ok(Event::SmartRead(smart.ok_or_else(|| no_smart(lang).into())))
    }
}

fn no_smart(lang: Lang) -> &'static str {
    lang.t("The SSD's health log could not be read", "Catatan kondisi SSD tidak bisa dibaca")
}

fn saved(kind: &str, data: Value) -> Event {
    Event::Saved(history::append(kind, data).map_err(|e| e.to_string()))
}

/// A sentence about what a change did or why it failed, and the way back.
type Applied = (Result<String, String>, Option<TakeBack>);

fn apply(change: &Change, lights: &Lights, lang: Lang) -> Applied {
    let commands = change.steps.iter().map(|step| &step.command);
    with_note(lights.keep(commands, lang, || run_steps(change, lang)))
}

fn take_back(back: TakeBack, lights: &Lights, lang: Lang) -> Applied {
    let commands = back.commands.clone();
    with_note(lights.keep(commands.iter(), lang, || run_all(back, lang)))
}

/// It worked or not all the same, and the user should know this too.
fn with_note(((result, back), note): (Applied, Option<&str>)) -> Applied {
    let add = |text: String| match note {
        Some(note) => format!("{} {note}", sentence(&text)),
        None => text,
    };
    (result.map(add).map_err(add), back)
}

/// Run the steps one after another until one fails. Those before it did change something, so they
/// can be taken back.
fn run_steps(change: &Change, lang: Lang) -> Applied {
    for (worked, step) in change.steps.iter().enumerate() {
        if let Err(failed) = apply_one(&step.command, lang) {
            let changed = worked + usize::from(failed.may_have_worked);
            return (Err(failed.why), change.take_back(changed));
        }
    }
    (Ok(change.done.clone()), change.take_back(change.steps.len()))
}

/// What this setting is after a change that didn't work, and why it didn't.
fn after_an_error(
    setting: Setting,
    before: &(Power, Battery),
    now: &(Power, Battery),
    why: &str,
    lang: Lang,
) -> String {
    let capital = |name: &str| name.split_at_checked(1).map(|(first, rest)| first.to_uppercase() + rest);
    let value = |(power, battery): &(Power, Battery)| match setting {
        Setting::BalancedProfile => power.profile.as_deref().and_then(capital),
        Setting::BalancedOnCharger => power.asusd.as_ref()?.on_ac.clone(),
        _ => battery.charge_limit.map(|limit| format!("{}%", lang.num(limit, 0))),
    };
    let Some(now) = value(now) else { return sentence(why) };
    let why = sentence(why);
    let name = match setting {
        Setting::BalancedProfile => lang.t("The power profile", "Profil daya"),
        Setting::BalancedOnCharger => lang.t("The profile on the charger", "Profil saat dicas"),
        _ => lang.t("The charge limit", "Batas isi daya"),
    };
    if value(before).as_ref() == Some(&now) {
        lang.t(format!("{name} is still {now}. {why}"), format!("{name} masih {now}. {why}"))
    } else {
        lang.t(format!("{name} is {now} now. {why}"), format!("{name} sekarang {now}. {why}"))
    }
}

/// Run all of them, also after one that fails: a program that doesn't answer must not keep the
/// others from putting back their part. Then the whole way back can be tried again.
fn run_all(back: TakeBack, lang: Lang) -> Applied {
    let results: Vec<_> = back.commands.iter().map(|command| apply_one(command, lang)).collect();
    match results.into_iter().find_map(Result::err) {
        Some(failed) => {
            let state = lang.t("This is not back to how it was yet.", "Ini belum kembali seperti semula.");
            (Err(format!("{state} {}", sentence(&failed.why))), Some(back))
        }
        None => (Ok(back.done), None),
    }
}

struct Failed {
    why: String,
    /// It was stopped because it took too long, and nobody knows how far it got.
    may_have_worked: bool,
}

fn apply_one(command: &[String], lang: Lang) -> Result<(), Failed> {
    let words: Vec<&str> = command.iter().map(String::as_str).collect();
    let program = words.first().copied().unwrap_or_default();
    let Err(failure) = util::attempt(&words, APPLY_TIMEOUT) else { return Ok(()) };
    let may_have_worked = failure == Failure::TimedOut;
    let why = match failure {
        Failure::Missing => {
            lang.t(format!("{program} is not installed"), format!("{program} belum terpasang"))
        }
        Failure::TimedOut => {
            lang.t(format!("{program} did not answer"), format!("{program} tidak merespons"))
        }
        Failure::Error(Some(why)) => lang.t(
            format!("{program} stopped with an error: {why}"),
            format!("{program} berhenti karena ada kesalahan: {why}"),
        ),
        Failure::Error(None) => {
            let command = words.join(" ");
            lang.t(format!("This did not work: {command}"), format!("Ini tidak berhasil: {command}"))
        }
    };
    Err(Failed { why, may_have_worked })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checks::Step;
    use crate::lang::Lang::{En, Id};

    fn command(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| w.to_string()).collect()
    }

    /// Steps that are taken back with "undo 1", "undo 2" and so on.
    fn change(commands: &[&[&str]]) -> Change {
        let step = |(i, words): (usize, &&[&str])| Step {
            command: command(words),
            back: Some(vec![command(&["undo", &(i + 1).to_string()])]),
        };
        let steps = commands.iter().enumerate().map(step).collect();
        Change { steps, done: "Changed.".into(), undone: "Changed back.".into() }
    }

    fn back(steps: &[&str]) -> Option<TakeBack> {
        let commands = steps.iter().map(|step| command(&["undo", step])).collect();
        Some(TakeBack { commands, done: "Changed back.".into() })
    }

    #[test]
    fn a_change_stops_at_the_first_step_that_fails_and_only_what_worked_is_taken_back() {
        let failed = |why: &str| Err(why.to_string());
        for (steps, result, way_back) in [
            (&[&["true"][..], &["true"]][..], Ok("Changed.".to_string()), back(&["2", "1"])),
            (
                &[&["true"], &["false", "x"], &["not-a-command"]],
                failed("This did not work: false x"),
                back(&["1"]),
            ),
            (&[&["not-a-command"]], failed("not-a-command is not installed"), None),
            (
                &[&["sh", "-c", "echo 'No such profile.' >&2; exit 1"]],
                failed("sh stopped with an error: No such profile"),
                None,
            ),
            // What was stopped because it took too long may have done its work. 124 stands for that.
            (&[&["true"], &["sh", "-c", "exit 124"]], failed("sh did not answer"), back(&["2", "1"])),
        ] {
            assert_eq!(apply(&change(steps), &no_lights(), En), (result, way_back), "{steps:?}");
        }
        // Nobody knows what one of them was before, so nothing could be promised.
        let mut unknown = change(&[&["true"], &["true"], &["false"]]);
        unknown.steps[0].back = None;
        assert_eq!(apply(&unknown, &no_lights(), En).1, None);
        assert_eq!(apply(&change(&[]), &no_lights(), En), (Ok("Changed.".into()), None));
    }

    #[test]
    fn the_way_back_goes_on_after_a_failure_and_can_be_tried_again() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("restored").to_str().unwrap().to_string();
        let restore = |first: &[&str]| TakeBack {
            commands: vec![command(first), command(&["touch", &file])],
            done: "Changed back.".into(),
        };
        let (result, again) = take_back(restore(&["false"]), &no_lights(), En);
        let why = "This is not back to how it was yet. This did not work: false.";
        assert_eq!((result, again), (Err(why.into()), Some(restore(&["false"]))));
        assert!(std::path::Path::new(&file).exists(), "the other command did its part");
        assert_eq!(take_back(restore(&["true"]), &no_lights(), En), (Ok("Changed back.".into()), None));
    }

    fn no_lights() -> Lights {
        Lights::new("/not-there", &["false"])
    }

    /// A laptop with a screen and a keyboard that can be dark, and with a system76-power that does
    /// what it is told.
    struct Lit(tempfile::TempDir);

    impl Lit {
        const SCREEN: &str = "class/backlight/panel/brightness";
        const KEYS: &str = "class/leds/maker::kbd_backlight/brightness";
        const CAPS_LOCK: &str = "class/leds/input3::capslock/brightness";

        fn new() -> Lit {
            let lit = Lit(tempfile::tempdir().unwrap());
            for (file, value) in [(Lit::SCREEN, "57600"), (Lit::KEYS, "3"), (Lit::CAPS_LOCK, "1")] {
                std::fs::create_dir_all(lit.path(file).parent().unwrap()).unwrap();
                std::fs::write(lit.path(file), format!("{value}\n")).unwrap();
            }
            for program in ["system76-power", "another-tool"] {
                std::os::unix::fs::symlink("/bin/sh", lit.path(program)).unwrap();
            }
            lit
        }

        fn path(&self, name: &str) -> std::path::PathBuf {
            self.0.path().join(name)
        }

        /// This program sets these files, and ends with this code.
        fn command(&self, program: &str, values: &[(&str, u32)], code: i32) -> Vec<String> {
            let set = |(file, value): &(&str, u32)| format!("echo {value} > {}; ", self.path(file).display());
            let script = values.iter().map(set).collect::<String>() + &format!("exit {code}");
            command(&[self.path(program).to_str().unwrap(), "-c", &script])
        }

        /// The lights, set by something that only writes down what it was asked for.
        fn lights(&self) -> Lights {
            let script = format!("echo \"$@\" >> {}", self.path("asked").display());
            Lights::new(self.0.path(), &["sh", "-c", &script, "sh"])
        }

        fn asked(&self) -> Vec<String> {
            let asked = std::fs::read_to_string(self.path("asked")).unwrap_or_default();
            asked.lines().map(str::to_string).collect()
        }
    }

    fn one_step(command: Vec<String>) -> Change {
        let step = Step { command, back: None };
        Change { steps: vec![step], done: "Changed.".into(), undone: String::new() }
    }

    const DARKER: [(&str, u32); 3] = [(Lit::SCREEN, 38400), (Lit::KEYS, 1), (Lit::CAPS_LOCK, 0)];
    const SET_BACK: [&str; 2] = ["backlight panel 57600", "leds maker::kbd_backlight 3"];

    #[test]
    fn what_a_change_of_the_profile_made_darker_is_set_back() {
        // Also when it failed or took too long, because the screen is dark all the same.
        for (code, worked) in [(0, true), (1, false), (124, false)] {
            let lit = Lit::new();
            let change = one_step(lit.command("system76-power", &DARKER, code));
            let (result, _) = apply(&change, &lit.lights(), En);
            assert_eq!(result.is_ok(), worked, "{result:?}");
            assert_eq!(lit.asked(), SET_BACK, "{code}");
        }
    }

    #[test]
    fn what_the_way_back_made_darker_is_set_back() {
        let lit = Lit::new();
        let commands = vec![command(&["true"]), lit.command("system76-power", &DARKER, 0)];
        let back = TakeBack { commands, done: "Changed back.".into() };
        assert_eq!(take_back(back, &lit.lights(), En), (Ok("Changed back.".into()), None));
        assert_eq!(lit.asked(), SET_BACK);
    }

    #[test]
    fn the_light_is_left_alone_when_nothing_made_it_darker() {
        // The user made the keyboard brighter in the meantime.
        for (program, values) in [
            ("system76-power", &[][..]),
            ("system76-power", &[(Lit::SCREEN, 57600), (Lit::KEYS, 4)]),
            ("another-tool", &DARKER),
        ] {
            let lit = Lit::new();
            let change = one_step(lit.command(program, values, 0));
            assert_eq!(apply(&change, &lit.lights(), En).0, Ok("Changed.".into()));
            assert_eq!(lit.asked(), [""; 0], "{program} {values:?}");
        }
    }

    #[test]
    fn a_light_that_stays_dark_is_told_and_the_change_still_worked() {
        let result = |values, code, set: &[&str], lang| {
            let lit = Lit::new();
            let change = one_step(lit.command("system76-power", values, code));
            apply(&change, &Lights::new(lit.0.path(), set), lang).0
        };
        let screen = "Changed. The screen may be darker now.";
        for set in ["false", "not-a-command"] {
            assert_eq!(result(&DARKER, 0, &[set], En).as_deref(), Ok(screen), "{set}");
        }
        let id = result(&DARKER, 0, &["false"], Id);
        assert_eq!(id.as_deref(), Ok("Changed. Layar mungkin jadi lebih redup."));
        let keys = result(&[(Lit::KEYS, 0)], 0, &["false"], En);
        assert_eq!(keys.as_deref(), Ok("Changed. The keyboard light may be darker now."));
        // A failure tells both.
        let failed = result(&DARKER, 124, &["false"], En).unwrap_err();
        assert!(failed.ends_with("system76-power did not answer. The screen may be darker now."), "{failed}");
    }

    #[test]
    fn a_laptop_without_such_lights_is_fine() {
        let lit = Lit::new();
        std::fs::remove_dir_all(lit.path("class")).unwrap();
        let change = one_step(lit.command("system76-power", &[], 0));
        assert_eq!(apply(&change, &lit.lights(), En).0, Ok("Changed.".into()));
        assert_eq!(lit.asked(), [""; 0]);
    }

    #[test]
    fn after_an_error_the_user_knows_what_applies_now() {
        let laptop = |profile: &str, limit: f64| {
            let power = Power { profile: Some(profile.into()), ..Power::default() };
            (power, Battery { charge_limit: Some(limit), ..Battery::default() })
        };
        let (fast, calm) = (laptop("performance", 100.0), laptop("balanced", 80.0));
        let unknown = Default::default();
        let text = |setting, now, lang| after_an_error(setting, &fast, now, "x did not answer", lang);
        let (profile, limit) = (Setting::BalancedProfile, Setting::ChargeLimit);
        assert_eq!(text(profile, &fast, En), "The power profile is still Performance. x did not answer.");
        // The first of two steps worked, or it took too long but got through.
        assert_eq!(text(profile, &calm, En), "The power profile is Balanced now. x did not answer.");
        assert_eq!(text(limit, &fast, Id), "Batas isi daya masih 100%. x did not answer.");
        // It can't be read now, so nothing is claimed.
        assert_eq!(text(limit, &unknown, En), "x did not answer.");
        assert_eq!(text(Setting::BalancedOnCharger, &fast, En), "x did not answer.");
    }

    #[test]
    fn stopping_waits_until_the_work_has_cleaned_up() {
        let jobs = Jobs::default();
        let cleaned = Arc::new(AtomicBool::new(false));
        let cancel = Arc::new(AtomicBool::new(false));
        let (stop, flag, cancel_seen) = (cancel.clone(), cleaned.clone(), cancel.clone());
        jobs.start(cancel, move || {
            while !stop.load(Relaxed) {
                thread::sleep(Duration::from_millis(1));
            }
            thread::sleep(Duration::from_millis(50));
            flag.store(true, Relaxed);
        });
        // Quitting and a signal at the same time: both have to wait.
        let first = jobs.clone();
        let first = thread::spawn(move || first.stop());
        while !cancel_seen.load(Relaxed) {
            thread::sleep(Duration::from_millis(1));
        }
        drop(StopOnDrop(jobs));
        assert!(cleaned.load(Relaxed));
        assert!(first.join().is_ok());
    }

    #[test]
    fn a_page_that_waits_gets_an_answer_even_after_a_panic() {
        let (tx, rx) = channel();
        let failed = || Event::Applied(Err("failed".into()), None);
        let reply = Reply::new(&tx, failed());
        let thread = thread::spawn(move || {
            let _reply = reply;
            panic!("a test of a broken thread");
        });
        assert!(thread.join().is_err());
        assert_eq!(rx.try_recv(), Ok(failed()));

        let done = || Event::Applied(Ok("Changed.".into()), None);
        Reply::new(&tx, failed()).send(done());
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [done()], "exactly one");
    }
}
