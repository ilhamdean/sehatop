//! What takes up space, and how to get it back.
//!
//! Only things that can be rebuilt or downloaded again can be cleaned from here, plus unused Docker
//! images, old system logs and the trash, which are never ticked for the user. Docker volumes,
//! stopped containers, AI models, Flatpak and Steam are listed so the user knows, and never deleted.

mod cargo;
mod git_index;
mod node;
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
use crate::util::{self, Failure};

/// Every key, in the order the lines are meant to be shown. They arrive in the order they are
/// found, which is a little different every time.
pub const ORDER: [&str; 20] = [
    "rust",
    "node",
    "web",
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
    /// What this is and what happens after cleaning, or how to remove it by hand when it is only
    /// listed. A few short sentences.
    pub about: String,
    /// `None` while it is still being measured.
    pub size: Option<u64>,
    /// `None` means it is only listed.
    pub job: Option<Job>,
    /// Ticked at the start. Only for things that rebuild themselves on this laptop.
    pub ticked: bool,
    /// The biggest first. What will be deleted, or for lines that are only listed what takes the
    /// room. Empty while it is being measured, and when a command finds the folders itself.
    pub folders: Vec<Folder>,
}

/// A folder, or a file for the line of big downloads.
#[derive(Debug, Clone, PartialEq)]
pub struct Folder {
    pub path: PathBuf,
    /// Bytes on the disk.
    pub size: u64,
    /// Days since anybody worked on its project. Only known for `node` and `web`.
    pub days: Option<u32>,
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
    // Short, because a narrow window cuts the longer ones.
    const GONE: (&str, &str) = ("Gone for good", "Hilang permanen");
    let (name, note) = match key {
        "rust" => (("Rust build output", "Hasil build Rust"), NEXT_BUILD),
        "node" => (
            ("Old node_modules", "node_modules lama"),
            ("Gone until you install them again", "Hilang sampai kamu install lagi"),
        ),
        "web" => (("Old web builds", "Build web lama"), NEXT_BUILD),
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
        "trash" => (("Trash", "Tempat sampah"), GONE),
        "journal" => (("System logs", "Log sistem"), GONE),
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
    let about = about(key, job.is_some());
    // Not "node": the user has to run the install again, and needs the network for it.
    let rebuilds_itself = matches!(key, "rust" | "web" | "docker-build" | "go" | "thumbnails");
    Item {
        key,
        name: lang.t(name.0, name.1).to_string(),
        note: lang.t(note.0, note.1).to_string(),
        about: lang.t(about.0, about.1).to_string(),
        size: None,
        ticked: rebuilds_itself && job.is_some(),
        job,
        folders: Vec::new(),
    }
}

/// What the line is and what happens after cleaning it. A line that can't be cleaned from here says
/// how to do it by hand.
fn about(key: &str, can_clean: bool) -> (&'static str, &'static str) {
    match (key, can_clean) {
        ("rust", true) => (
            "Files that Rust makes while building. The next build makes them again, so only that one \
             takes longer.",
            "File yang dibuat Rust saat build. Build berikutnya membuatnya lagi, jadi cuma build itu \
             yang lebih lama.",
        ),
        ("rust", false) => (
            "Files that Rust makes while building. All of them are in use now. To clean them, close \
             the programs that work in these projects and look again.",
            "File yang dibuat Rust saat build. Semuanya sedang dipakai. Kalau mau dibersihkan, tutup \
             dulu program yang membuka proyeknya, lalu cek lagi.",
        ),
        ("node", _) => (
            "Packages of JavaScript projects that nobody touched for 30 days. To work on one again, \
             run its install first, for example npm install. That needs the internet. Changes you \
             made inside packages yourself are lost.",
            "Paket milik proyek JavaScript yang sudah 30 hari tidak dikerjakan. Kalau mau lanjut di \
             proyeknya, jalankan install dulu, misalnya npm install. Itu butuh internet. Perubahan \
             yang kamu buat sendiri di dalam paket akan hilang.",
        ),
        ("web", _) => (
            "Files that Next.js and Nuxt make while building, in projects that nobody touched for 30 \
             days. The next build makes them again, so only that one takes longer.",
            "File yang dibuat Next.js dan Nuxt saat build, di proyek yang sudah 30 hari tidak \
             dikerjakan. Build berikutnya membuatnya lagi, jadi cuma build itu yang lebih lama.",
        ),
        ("docker-build", true) => (
            "Steps that Docker keeps from building images. The next build of an image makes them \
             again, so only that one takes longer.",
            "Langkah yang disimpan Docker saat membuat image. Build berikutnya membuatnya lagi, jadi \
             cuma build itu yang lebih lama.",
        ),
        ("docker-build", false) => (
            "Steps that Docker keeps from building images. BUILDX_BUILDER selects a builder of your \
             own, so clean it yourself with docker buildx prune.",
            "Langkah yang disimpan Docker saat membuat image. BUILDX_BUILDER memilih builder-mu \
             sendiri, jadi bersihkan sendiri dengan docker buildx prune.",
        ),
        ("docker-images", _) => (
            "Images that no container uses, not even a stopped one. Docker downloads them again when \
             needed, but those you built yourself have to be built again.",
            "Image yang tidak dipakai container mana pun, termasuk yang berhenti. Docker mengunduhnya \
             lagi kalau dibutuhkan, tapi image buatanmu sendiri harus kamu build ulang.",
        ),
        ("journal", _) => (
            "Messages from the system, useful to look into old problems. The newest 200 MB stay, the \
             rest is gone for good.",
            "Catatan dari sistem, berguna untuk melacak masalah lama. 200 MB terbaru tetap disimpan, \
             sisanya hilang permanen.",
        ),
        ("go", true) => (
            "What Go keeps from building and testing. The next build makes it again, so only that one \
             takes longer.",
            "Hasil build dan tes yang disimpan Go. Build berikutnya membuatnya lagi, jadi cuma build \
             itu yang lebih lama.",
        ),
        ("go", false) => (
            "What Go keeps from building and testing. Go itself is not installed any more, so you can \
             delete the folder ~/.cache/go-build yourself.",
            "Hasil build dan tes yang disimpan Go. Go-nya sudah tidak terpasang, jadi kamu bisa hapus \
             sendiri folder ~/.cache/go-build.",
        ),
        ("npm", true) => (
            "Packages that npm keeps after downloading them. Your projects still work without them, \
             and npm downloads them again when needed.",
            "Paket yang disimpan npm setelah diunduh. Proyekmu tetap jalan tanpa ini, dan npm \
             mengunduhnya lagi kalau dibutuhkan.",
        ),
        ("npm", false) => (
            "Packages that npm keeps after downloading them. npm itself was not found, so you can \
             delete the folder ~/.npm/_cacache yourself.",
            "Paket yang disimpan npm setelah diunduh. npm-nya tidak ditemukan, jadi kamu bisa hapus \
             sendiri folder ~/.npm/_cacache.",
        ),
        ("pnpm", true) => (
            "Packages that pnpm keeps although no project uses them any more. pnpm downloads them \
             again when needed.",
            "Paket yang masih disimpan pnpm padahal tidak dipakai proyek mana pun. pnpm mengunduhnya \
             lagi kalau dibutuhkan.",
        ),
        ("pnpm", false) => (
            "Packages that pnpm keeps although no project uses them any more. pnpm itself was not \
             found, so you can delete the folder ~/.local/share/pnpm/store yourself.",
            "Paket yang masih disimpan pnpm padahal tidak dipakai proyek mana pun. pnpm-nya tidak \
             ditemukan, jadi kamu bisa hapus sendiri folder ~/.local/share/pnpm/store.",
        ),
        ("pip", true) => (
            "Python packages that pip keeps after downloading them. What is installed still works, \
             and pip downloads them again when needed.",
            "Paket Python yang disimpan pip setelah diunduh. Yang sudah terpasang tetap jalan, dan \
             pip mengunduhnya lagi kalau dibutuhkan.",
        ),
        ("pip", false) => (
            "Python packages that pip keeps after downloading them. Python itself was not found, so \
             you can delete the folder ~/.cache/pip yourself.",
            "Paket Python yang disimpan pip setelah diunduh. Python-nya tidak ditemukan, jadi kamu \
             bisa hapus sendiri folder ~/.cache/pip.",
        ),
        ("conda", _) => (
            "Downloads and packages that no conda environment uses. Your environments still work, and \
             conda downloads the rest again when needed.",
            "Unduhan dan paket yang tidak dipakai environment conda mana pun. Environment-mu tetap \
             jalan, dan conda mengunduhnya lagi kalau dibutuhkan.",
        ),
        ("thumbnails", true) => (
            "Small previews of your pictures and videos. They are made again when you open a folder \
             with them.",
            "Gambar kecil untuk pratinjau foto dan videomu. Nanti dibuat lagi saat kamu buka \
             foldernya.",
        ),
        ("thumbnails", false) => (
            "Small previews of your pictures and videos. The folder ~/.cache/thumbnails is a link to \
             another place, so look there yourself before you delete anything.",
            "Gambar kecil untuk pratinjau foto dan videomu. Folder ~/.cache/thumbnails adalah tautan \
             ke tempat lain, jadi cek sendiri dulu isinya sebelum menghapus.",
        ),
        ("trash", true) => (
            "Files that you deleted, also those on connected drives. After cleaning they can't be \
             brought back.",
            "File yang sudah kamu hapus, termasuk yang ada di drive lain yang terhubung. Setelah \
             dibersihkan tidak bisa dikembalikan.",
        ),
        ("trash", false) => (
            "Files that you deleted. Empty the trash in your file manager. After that they can't be \
             brought back.",
            "File yang sudah kamu hapus. Kosongkan lewat aplikasi pengelola file. Setelah itu tidak \
             bisa dikembalikan.",
        ),
        ("flatpak", _) => (
            "Apps from Flatpak and the parts they share. Remove apps in your app store, then run \
             flatpak uninstall --unused for the parts that are left.",
            "Aplikasi dari Flatpak dan komponen yang dipakai bersama. Hapus aplikasinya lewat toko \
             aplikasi, lalu jalankan flatpak uninstall --unused untuk sisanya.",
        ),
        ("steam", _) => (
            "Games from Steam and what they need. In your Steam library, right-click a game, then \
             choose Manage and Uninstall.",
            "Game dari Steam dan komponennya. Di Library Steam, klik kanan gamenya, lalu pilih Manage \
             dan Uninstall.",
        ),
        ("docker-volumes", _) => (
            "Data that containers keep, such as the databases of old projects. List them with docker \
             volume ls, and delete one with docker volume rm and its name.",
            "Data yang disimpan container, misalnya database proyek lama. Lihat dengan docker volume \
             ls, lalu hapus dengan docker volume rm dan namanya.",
        ),
        ("docker-containers", _) => (
            "Containers that don't run now, with everything that was written in them. List them with \
             docker ps -a, and delete one with docker rm and its name.",
            "Container yang sedang tidak jalan, termasuk semua yang tertulis di dalamnya. Lihat \
             dengan docker ps -a, lalu hapus dengan docker rm dan namanya.",
        ),
        ("models", _) => (
            "AI models from Ollama and Hugging Face. Delete an Ollama model with ollama rm and its \
             name. The others are in ~/.cache/huggingface/hub and are downloaded again when needed.",
            "Model AI dari Ollama dan Hugging Face. Model Ollama dihapus dengan ollama rm dan \
             namanya. Yang lain ada di ~/.cache/huggingface/hub dan diunduh lagi kalau dibutuhkan.",
        ),
        ("playwright", _) => (
            "Browsers that Playwright downloaded for tests. You can delete the folders of old \
             versions. If a project still needs one, npx playwright install brings it back.",
            "Browser yang diunduh Playwright untuk tes. Folder versi lama boleh kamu hapus. Kalau \
             ternyata masih dibutuhkan proyek, npx playwright install mengunduhnya lagi.",
        ),
        ("downloads", _) => (
            "Large files in your Downloads folder. Open it in your file manager and delete what you \
             no longer need.",
            "File besar di folder Downloads. Buka foldernya di pengelola file, lalu hapus yang sudah \
             tidak kamu butuhkan.",
        ),
        _ => ("", ""),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum CleanEvent {
    Started(&'static str),
    /// Some of its folders are gone and some are not. This is the line as it is now, and `Finished`
    /// says why.
    Partly(Item),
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
            if let (Err(_), Some(rest)) = (&result, what_is_left(item, lang)) {
                let _ = tx.send(CleanEvent::Partly(rest));
            }
            let _ = tx.send(CleanEvent::Finished(item.key, result));
        }
        let _ = tx.send(CleanEvent::AllDone);
    });
}

/// The line without the folders that are gone. `None` when all or none of them are.
fn what_is_left(item: &Item, lang: Lang) -> Option<Item> {
    let there = |folder: &&Folder| folder.path.symlink_metadata().is_ok();
    let folders: Vec<Folder> = item.folders.iter().filter(there).cloned().collect();
    if folders.is_empty() || folders.len() == item.folders.len() {
        return None;
    }
    let paths = folders.iter().map(|folder| folder.path.clone()).collect();
    let (size, job) = (scan::total(&folders), scan::delete_folders(item.key, paths, lang));
    Some(Item { size: Some(size), job: Some(job), folders, ..item.clone() })
}

/// Pruning years of Docker builds takes minutes. After ten, something is stuck.
const LONGEST_CLEAN: Duration = Duration::from_secs(600);

fn run(words: &[String], shown: &str, lang: Lang) -> Result<(), String> {
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let stopped =
        lang.t(format!("{shown} stopped with an error"), format!("{shown} berhenti karena ada kesalahan"));
    util::attempt(&words, LONGEST_CLEAN).map_err(|failure| match failure {
        Failure::TimedOut => lang.t(
            format!("{shown} was stopped after 10 minutes"),
            format!("{shown} dihentikan setelah 10 menit"),
        ),
        Failure::Missing => lang.t(
            format!("{shown} did not run, the program is missing"),
            format!("{shown} tidak jalan, programnya tidak ada"),
        ),
        Failure::Error(Some(why)) => format!("{stopped}: {why}"),
        Failure::Error(None) => stopped,
    })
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
    fn every_line_explains_itself_in_both_languages() {
        for key in ORDER {
            for can_clean in [true, false] {
                let (english, indonesian) = about(key, can_clean);
                for text in [english, indonesian] {
                    assert!((60..=230).contains(&text.chars().count()), "{key}: {text}");
                    assert!(text.ends_with('.') && !text.contains("  "), "{key}: {text}");
                }
                assert_ne!(english, indonesian);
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
            command("pip", &["sh", "-c", "echo 'No space left.' >&2; false"]),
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
        let why = "sh -c echo 'No space left.' >&2; false stopped with an error: No space left".to_string();
        let left = format!("Changed since it was measured, left alone: {}", util::tilde(&keep));
        use CleanEvent::{AllDone, Finished, Started};
        assert_eq!(
            events,
            [
                Started("npm"),
                Finished("npm", failed),
                Started("pip"),
                Finished("pip", Err(why)),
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
    fn a_line_that_is_half_gone_is_sent_again_with_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().canonicalize().unwrap();
        let target = fake_project(&dir.join("app"));
        let keep = dir.join("not/a/build");
        std::fs::create_dir_all(&keep).unwrap();
        let folder = |path: &Path, size| Folder { path: path.to_path_buf(), size, days: None };
        let line = |folders: Vec<Folder>| {
            let work = Work::Delete(folders.iter().map(|folder| folder.path.clone()).collect());
            let job = Some(Job { shown: "delete 2 target folders".into(), work });
            Item { size: Some(12), folders, ..item("rust", Lang::En, job) }
        };
        let (tx, rx) = channel();
        clean(vec![line(vec![folder(&target, 7), folder(&keep, 5)])], Lang::En, &tx);
        drop(tx);
        let events: Vec<CleanEvent> = rx.into_iter().collect();
        let [CleanEvent::Started("rust"), CleanEvent::Partly(rest), CleanEvent::Finished("rust", Err(_)), _] =
            &events[..]
        else {
            panic!("{events:?}")
        };
        assert_eq!((rest.size, &rest.folders), (Some(5), &vec![folder(&keep, 5)]));
        let job = Job { shown: "delete the target folder".into(), work: Work::Delete(vec![keep.clone()]) };
        assert_eq!(rest.job, Some(job));

        // Nothing changed, so there is nothing to tell.
        let (tx, rx) = channel();
        clean(vec![line(vec![folder(&keep, 5)])], Lang::En, &tx);
        drop(tx);
        assert!(!rx.into_iter().any(|event| matches!(event, CleanEvent::Partly(_))));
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
