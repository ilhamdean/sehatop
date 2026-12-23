//! What takes up space, and how to get it back.
//!
//! Only things that can be rebuilt or downloaded again can be cleaned from here, plus unused Docker
//! images, old system logs and the trash, which are never ticked for the user. Docker volumes,
//! stopped containers, AI models, Flatpak and Steam are listed so the user knows, and never deleted.

mod cargo;
mod remove;
mod scan;
mod size;
mod tools;
mod usage;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Sender;
use std::time::Duration;

use crate::lang::Lang;
use crate::util;

/// Every key, in the order the lines are meant to be shown. They arrive in the order they are
/// found, which is a little different every time.
pub const ORDER: [&str; 18] = [
    "rust",
    "docker-build",
    "docker-images",
    "journal",
    "go",
    "npm",
    "pnpm",
    "pip",
    "conda",
    "thumbnails",
    "trash",
    "flatpak",
    "steam",
    "docker-volumes",
    "docker-containers",
    "models",
    "playwright",
    "downloads",
];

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
/// A cancelled scan sends no more lines, but still `Done`, when its last thread has stopped.
pub fn scan(lang: Lang, tx: &Sender<ScanEvent>, cancel: &Arc<AtomicBool>) {
    let scan = scan::Scan::new(lang, tx.clone(), cancel.clone());
    std::thread::spawn(move || scan.run(scan::Places::here().as_ref()));
}

/// A line without a size yet. Without a job it is only listed.
fn item(key: &'static str, lang: Lang, job: Option<Job>) -> Item {
    const NEXT_BUILD: (&str, &str) = ("Rebuilt on the next build", "Dibuat lagi saat build berikutnya");
    const REBUILT: (&str, &str) = ("Rebuilt automatically", "Dibuat lagi otomatis");
    const AGAIN: (&str, &str) = ("Downloaded again when needed", "Diunduh lagi kalau dibutuhkan");
    let (name, note) = match key {
        "rust" => (("Rust build output", "Hasil build Rust"), NEXT_BUILD),
        "docker-build" => (("Docker build cache", "Cache Docker"), NEXT_BUILD),
        // Not `AGAIN`: images that were built, saved or loaded here can't simply be downloaded.
        "docker-images" => (
            ("Docker images", "Image Docker"),
            ("Gone until downloaded or built again", "Hilang sampai diunduh atau dibuat lagi"),
        ),
        "go" => (("Go build cache", "Cache Go"), REBUILT),
        "npm" => (("npm cache", "Cache npm"), AGAIN),
        "pnpm" => (("pnpm cache", "Cache pnpm"), AGAIN),
        "pip" => (("pip cache", "Cache pip"), AGAIN),
        "conda" => (("conda cache", "Cache conda"), AGAIN),
        "thumbnails" => (("Thumbnails", "Thumbnail gambar"), REBUILT),
        // `gio` empties the trash of every connected drive. The size is that of the home folder
        // only, because the others don't free anything on this disk.
        "trash" => (
            ("Trash", "Tempat sampah"),
            ("Gone for good, also on connected drives", "Hilang permanen, juga di drive lain"),
        ),
        "journal" => {
            (("System logs", "Log sistem"), ("Old logs are gone for good", "Log lama hilang permanen"))
        }
        "flatpak" => (
            ("Flatpak apps", "Aplikasi Flatpak"),
            ("Remove unused ones in your app store", "Hapus lewat toko aplikasi"),
        ),
        "steam" => (("Steam", "Steam"), ("Remove games in Steam", "Hapus game lewat Steam")),
        "docker-volumes" => (
            ("Docker volumes", "Volume Docker"),
            ("May hold databases from old projects", "Bisa berisi database proyek lama"),
        ),
        "docker-containers" => (
            ("Stopped containers", "Container berhenti"),
            ("See them with docker ps -a", "Lihat dengan docker ps -a"),
        ),
        "models" => (
            ("AI models", "Model AI"),
            ("Remove the ones you no longer use", "Hapus yang sudah tidak dipakai"),
        ),
        "playwright" => (
            ("Playwright browsers", "Browser Playwright"),
            ("Used by browser tests in projects", "Dipakai tes browser di proyek"),
        ),
        "downloads" => (("Big downloads", "Unduhan besar"), ("Large files", "File besar")),
        _ => ((key, key), ("", "")),
    };
    let rebuilds_itself = matches!(key, "rust" | "docker-build" | "go" | "thumbnails");
    Item {
        key,
        name: lang.t(name.0, name.1).to_string(),
        note: lang.t(note.0, note.1).to_string(),
        size: None,
        ticked: rebuilds_itself && job.is_some(),
        job,
    }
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
pub fn clean(items: Vec<Item>, lang: Lang, tx: &Sender<CleanEvent>) {
    let tx = tx.clone();
    std::thread::spawn(move || {
        // Sending fails when nobody listens any more. What the user asked for is still finished.
        for item in &items {
            let Some(job) = &item.job else { continue };
            if matches!(job.work, Work::Terminal(_)) {
                continue;
            }
            let _ = tx.send(CleanEvent::Started(item.key));
            let result = match &job.work {
                Work::Command(words) => run(words, &job.shown, lang),
                Work::Delete(paths) => remove::remove_all(item.key, paths, lang),
                Work::Terminal(_) => Ok(()),
            };
            let _ = tx.send(CleanEvent::Finished(item.key, result));
        }
        let _ = tx.send(CleanEvent::AllDone);
    });
}

/// Pruning years of Docker builds takes minutes. After ten, something is stuck.
const LONGEST_CLEAN: Duration = Duration::from_secs(600);

fn run(words: &[String], shown: &str, lang: Lang) -> Result<(), String> {
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    match util::run(&words, LONGEST_CLEAN).code {
        0 => Ok(()),
        124 => Err(lang.t(
            format!("{shown} was stopped after 10 minutes"),
            format!("{shown} dihentikan setelah 10 menit"),
        )),
        _ => Err(lang
            .t(format!("{shown} stopped with an error"), format!("{shown} berhenti karena ada kesalahan"))),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::mpsc::channel;
    use std::time::Instant;

    use super::cargo::fake_project;
    use super::*;

    fn command(key: &'static str, words: &[&str]) -> Item {
        let work = Work::Command(words.iter().map(|w| w.to_string()).collect());
        item(key, Lang::En, Some(Job { shown: words.join(" "), work }))
    }

    fn delete(key: &'static str, path: &Path) -> Item {
        let work = Work::Delete(vec![path.to_path_buf()]);
        item(key, Lang::En, Some(Job { shown: "delete".to_string(), work }))
    }

    #[test]
    fn texts_fit_their_columns_in_both_languages() {
        for key in ORDER {
            for lang in [Lang::En, Lang::Id] {
                let line = item(key, lang, None);
                assert!((1..=19).contains(&line.name.chars().count()), "{}", line.name);
                assert!((1..=40).contains(&line.note.chars().count()), "{}", line.note);
                assert_ne!(line.name, key);
            }
        }
    }

    #[test]
    fn cleaning_goes_on_after_an_item_that_fails() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().canonicalize().unwrap();
        let target = fake_project(&dir.join("app"));
        let keep = dir.join("not/a/build");
        std::fs::create_dir_all(&keep).unwrap();
        let in_terminal = "touch must-not-run".to_string();
        let items = vec![
            command("npm", &["false"]),
            item("steam", Lang::En, None),
            Item {
                job: Some(Job { shown: String::new(), work: Work::Terminal(in_terminal) }),
                ..item("journal", Lang::En, None)
            },
            delete("thumbnails", &keep),
            delete("rust", &target),
            command("go", &["true"]),
        ];
        let (tx, rx) = channel();
        clean(items, Lang::En, &tx);
        drop(tx);
        let events: Vec<CleanEvent> = rx.into_iter().collect();
        let failed = Err("false stopped with an error".to_string());
        let left = format!("Changed since it was measured, left alone: {}", util::tilde(&keep));
        use CleanEvent::{AllDone, Finished, Started};
        assert_eq!(
            events,
            [
                Started("npm"),
                Finished("npm", failed),
                Started("thumbnails"),
                Finished("thumbnails", Err(left)),
                Started("rust"),
                Finished("rust", Ok(())),
                Started("go"),
                Finished("go", Ok(())),
                AllDone,
            ]
        );
        assert!(keep.exists() && !target.exists());
    }

    #[test]
    fn cleaning_finishes_when_nobody_listens() {
        let dir = tempfile::tempdir().unwrap();
        let target = fake_project(&dir.path().canonicalize().unwrap().join("app"));
        let (tx, rx) = channel();
        drop(rx);
        clean(vec![command("npm", &["false"]), delete("rust", &target)], Lang::En, &tx);
        let start = Instant::now();
        while target.exists() && start.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!target.exists());
    }
}
