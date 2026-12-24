//! Read-only collectors. Nothing here writes, needs root, or wakes a sleeping GPU, so they are
//! safe to run at any time.

mod disk;
mod hardware;
mod journal;
mod packages;
mod release;
mod sensors;
mod smart;
mod udisks;

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::Duration;

use crate::model::{Cpu, Data, Reading};
use crate::util;

pub use hardware::{battery, power};
pub use sensors::{rated, sensors, throttled_ms, watts};
pub use smart::parse_smart;

/// How long the update checks may wait for the network while the app shows everything else.
const NETWORK_LIMIT_APP: Duration = Duration::from_secs(60);
/// The same for a command that prints nothing until all is read. The Flatpak check takes 1 to 5
/// seconds on a working connection, so this only cuts off one that hangs.
const NETWORK_LIMIT_REPORT: Duration = Duration::from_secs(20);

/// Start every collector in its own thread. Each sends its `Reading` as soon as it is done.
pub fn spawn_all(tx: &Sender<Reading>) {
    start(tx, NETWORK_LIMIT_APP);
}

/// Run every collector at the same time and wait for all of them.
pub fn collect_all() -> Data {
    let (tx, rx) = channel();
    start(&tx, NETWORK_LIMIT_REPORT);
    // Only the threads hold a sender now, so the loop ends when the last one finishes or panics.
    drop(tx);
    let mut data = Data::default();
    for reading in rx {
        data.apply(reading);
    }
    data
}

fn start(tx: &Sender<Reading>, network_limit: Duration) {
    // Our own collectors heat the CPU. Each holds a `busy` until it is done, and `idle` ends
    // when the last one is gone.
    let (busy, idle) = channel();
    spawn(tx, &busy, || Reading::System(hardware::system()));
    spawn(tx, &busy, || Reading::Power(hardware::power()));
    spawn(tx, &busy, || Reading::Gpu(hardware::gpu()));
    spawn(tx, &busy, || Reading::Memory(hardware::memory()));
    spawn(tx, &busy, || Reading::Battery(hardware::battery()));
    spawn(tx, &busy, || Reading::Disk(disk::disk()));
    spawn(tx, &busy, || journal::logs().map(Reading::Logs));
    let to = tx.clone();
    thread::spawn(move || send(&to, Reading::Updates(packages::updates(busy, network_limit))));
    let to = tx.clone();
    thread::spawn(move || cpu(&to, &idle, sensors::cpu(), sensors::idle_temp));
}

/// A job that returns `None` sends nothing, so its part of `Data` stays missing.
fn spawn<R: Into<Option<Reading>> + 'static>(tx: &Sender<Reading>, busy: &Sender<()>, job: fn() -> R) {
    let (tx, busy) = (tx.clone(), busy.clone());
    thread::spawn(move || {
        if let Some(reading) = job().into() {
            send(&tx, reading);
        }
        // Named here so that the thread owns it; a panic drops it too.
        drop(busy);
    });
}

fn send(tx: &Sender<Reading>, reading: Reading) {
    // The receiver may be gone (the app was closed); there is nothing left to do then.
    let _ = tx.send(reading);
}

/// Sent twice, so the screen does not wait for the idle temperature.
fn cpu(tx: &Sender<Reading>, idle: &Receiver<()>, mut cpu: Cpu, idle_temp: fn() -> Option<f64>) {
    send(tx, Reading::Cpu(cpu.clone()));
    if cpu.temp_c.is_some() {
        // Nobody sends anything: this returns when the last `busy` is dropped.
        let _ = idle.recv();
        cpu.temp_idle_c = idle_temp();
    }
    send(tx, Reading::Cpu(cpu));
}

/// Entries of a folder in name order; empty if it cannot be read.
fn entries(path: &Path) -> Vec<PathBuf> {
    let Ok(dir) = std::fs::read_dir(path) else { return Vec::new() };
    let mut found: Vec<PathBuf> = dir.filter_map(|e| e.ok()).map(|e| e.path()).collect();
    found.sort();
    found
}

/// Like `util::read`, but an empty file is as good as a missing one.
fn text(path: impl AsRef<Path>) -> Option<String> {
    util::read(path).filter(|s| !s.is_empty())
}

fn round(value: f64, decimals: i32) -> f64 {
    let factor = 10f64.powi(decimals);
    (value * factor).round() / factor
}

/// A fake `/sys` or `/etc` for tests.
#[cfg(test)]
fn write_tree(root: &Path, files: &[(&str, &str)]) {
    for (path, content) in files {
        let path = root.join(path);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(path, format!("{content}\n"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::RecvTimeoutError;

    #[test]
    fn the_idle_temperature_waits_until_the_other_collectors_are_done() {
        let ((tx, rx), (busy, idle)) = (channel(), channel());
        let now = Cpu { temp_c: Some(80.0), ..Cpu::default() };
        let first = now.clone();
        thread::spawn(move || cpu(&tx, &idle, first, || Some(50.0)));
        assert_eq!(rx.recv(), Ok(Reading::Cpu(now.clone())));
        assert_eq!(rx.recv_timeout(Duration::from_millis(50)), Err(RecvTimeoutError::Timeout));
        drop(busy);
        assert_eq!(rx.recv(), Ok(Reading::Cpu(Cpu { temp_idle_c: Some(50.0), ..now })));
        assert!(rx.recv().is_err());
    }

    #[test]
    fn without_a_cpu_sensor_nothing_waits() {
        let ((tx, rx), (_busy, idle)) = (channel(), channel());
        cpu(&tx, &idle, Cpu::default(), || Some(50.0));
        drop(tx);
        assert_eq!(rx.iter().collect::<Vec<_>>(), vec![Reading::Cpu(Cpu::default()); 2]);
    }

    #[test]
    fn a_collector_without_an_answer_holds_nobody_up() {
        let ((tx, rx), (busy, idle)) = (channel(), channel::<()>());
        spawn::<Reading>(&tx, &busy, || panic!("a test of a broken collector"));
        spawn::<Option<Reading>>(&tx, &busy, || None);
        drop((tx, busy));
        assert!(rx.recv().is_err());
        assert!(idle.recv().is_err());
    }
}
