//! Read-only collectors. Nothing here writes, needs root, or wakes a sleeping GPU, so they are
//! safe to run at any time.

mod disk;
mod hardware;
mod journal;
mod packages;
mod sensors;
mod smart;

use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;

use crate::model::{Data, Reading};
use crate::util;

pub use sensors::{sensors, watts};
pub use smart::parse_smart;

/// Start every collector in its own thread. Each sends its `Reading` as soon as it is done.
pub fn spawn_all(tx: &Sender<Reading>) {
    spawn(tx, |tx| send(tx, Reading::System(hardware::system())));
    spawn(tx, cpu);
    spawn(tx, |tx| send(tx, Reading::Power(hardware::power())));
    spawn(tx, |tx| send(tx, Reading::Gpu(hardware::gpu())));
    spawn(tx, |tx| send(tx, Reading::Memory(hardware::memory())));
    spawn(tx, |tx| send(tx, Reading::Battery(hardware::battery())));
    spawn(tx, |tx| send(tx, Reading::Disk(disk::disk())));
    spawn(tx, |tx| send(tx, Reading::Logs(journal::logs())));
    spawn(tx, |tx| send(tx, Reading::Updates(packages::updates())));
}

/// Run every collector at the same time and wait for all of them.
pub fn collect_all() -> Data {
    let (tx, rx) = std::sync::mpsc::channel();
    spawn_all(&tx);
    // Only the threads hold a sender now, so the loop ends when the last one finishes or panics.
    drop(tx);
    let mut data = Data::default();
    for reading in rx {
        data.apply(reading);
    }
    data
}

fn spawn(tx: &Sender<Reading>, job: impl FnOnce(&Sender<Reading>) + Send + 'static) {
    let tx = tx.clone();
    std::thread::spawn(move || job(&tx));
}

fn send(tx: &Sender<Reading>, reading: Reading) {
    // The receiver may be gone (the app was closed); there is nothing left to do then.
    let _ = tx.send(reading);
}

/// Sent twice, so the screen does not wait for the idle temperature.
fn cpu(tx: &Sender<Reading>) {
    let mut cpu = sensors::cpu();
    send(tx, Reading::Cpu(cpu.clone()));
    cpu.temp_idle_c = sensors::idle_temp();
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
