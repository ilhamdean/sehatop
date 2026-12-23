//! What takes up space, and how to get it back.
//!
//! Only things that can be rebuilt or downloaded again can be cleaned from here, plus old system
//! logs and the trash, which are never ticked for the user. Docker volumes, stopped containers,
//! AI models, Flatpak and Steam are listed so the user knows, and never deleted.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Sender;

use crate::lang::Lang;

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    /// Stable id: "rust", "docker-build", "go", ...
    pub key: &'static str,
    /// At most 19 characters: "Rust build output".
    pub name: String,
    /// At most 40 characters: "Rebuilt on the next build".
    pub note: String,
    /// `None` while it is still being measured.
    pub size: Option<u64>,
    /// `None` means it is only listed.
    pub job: Option<Job>,
    /// Ticked at the start. Only for things that rebuild themselves on this laptop.
    pub ticked: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Job {
    /// What the dialog shows: "go clean -cache", or "delete 3 target folders".
    pub shown: String,
    pub work: Work,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Work {
    /// Runs in the background.
    Command(Vec<String>),
    /// Remove these folders, each after checking again that nothing uses it.
    Delete(Vec<PathBuf>),
    /// Needs `sudo`, so the UI runs it with `sh -c` in the real terminal.
    Terminal(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum ScanEvent {
    /// A new line, or an update of the line with the same key.
    Item(Item),
    Done,
}

/// Look for things to clean. Lines appear at once and get their size when it is known.
/// Returns immediately; the work happens in threads that stop soon after `cancel` is set.
pub fn scan(_lang: Lang, _tx: &Sender<ScanEvent>, _cancel: &Arc<AtomicBool>) {
    todo!("lane C")
}

#[derive(Debug, Clone, PartialEq)]
pub enum CleanEvent {
    Started(&'static str),
    /// `Err` holds a sentence for the user.
    Finished(&'static str, Result<(), String>),
    AllDone,
}

/// Clean these items one after another in a thread. `Work::Terminal` items are the caller's job
/// and are skipped here.
pub fn clean(_items: Vec<Item>, _lang: Lang, _tx: &Sender<CleanEvent>) {
    todo!("lane C")
}
