//! Finding out what takes up space, the useful answers first.
//!
//! Four walkers share one list of folders to measure. Commands (Docker, the journal, Go) run
//! beside them. The big folders that are only listed wait until everything that can be cleaned is
//! on the list, because Steam alone can take a minute.

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use super::cargo::{Found, dev_roots, find};
use super::node::{idle_projects, is_modules_folder, is_web_build, project_of};
use super::remove::{known_home, needs_idle, refusal, wrong_folder, wrong_inside};
use super::size::{Count, folder_size, used};
use super::usage::{Running, in_use};
use super::{Folder, Item, Job, ScanEvent, Work, item, tools};
use crate::lang::Lang;
use crate::util;

/// More walks at the same time slow each other down, and the laptop with them.
const WALKERS: usize = 4;
/// Longest wait before `cancel` is noticed.
const TICK: Duration = Duration::from_millis(100);
/// Smaller lines are not worth reading.
const WORTH_SHOWING: u64 = 1_000_000;
/// Small build folders are quick to keep and slow to miss.
const BIG_BUILD: u64 = 200_000_000;
/// An install takes its minute and the network however little it brings, so small folders stay. Not
/// higher, because they add up: every old worktree of a pnpm project has one that frees only 20 to
/// 50 MB, as the store keeps the rest.
const BIG_WEB: u64 = 20_000_000;
const BIG_DOWNLOAD: u64 = 500_000_000;
/// What `journalctl --vacuum-size=200M` keeps.
const JOURNAL_KEPT: u64 = 200 << 20;

/// Where to look. Only tests use other places than `Places::here`.
pub(super) struct Places {
    /// Without symlinks.
    pub home: PathBuf,
    /// Searched for Rust and web projects.
    pub roots: Vec<PathBuf>,
    /// Flatpak apps installed for all users.
    pub flatpak: PathBuf,
}

impl Places {
    /// `None` without a usable home folder. Only Docker and the journal are looked at then.
    pub(super) fn here() -> Option<Places> {
        let home = known_home()?;
        let roots = dev_roots(std::env::var_os("SEHATOP_DEV_ROOTS").as_deref(), &home);
        Some(Places { home, roots, flatpak: PathBuf::from("/var/lib/flatpak") })
    }
}

/// When a folder is measured. The number is the place of its queue in `Board::queues`.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Turn {
    First = 0,
    Next = 1,
    /// Not before everything else has at least been started.
    Last = 2,
}

enum Task {
    FindBuilds,
    Measure { key: &'static str, folder: Folder, count: Count },
}

/// A line that waits for the sizes of its folders.
struct Line {
    item: Item,
    folders: usize,
    measured: Vec<Folder>,
}

#[derive(Default)]
struct Board {
    queues: [VecDeque<Task>; 3],
    lines: Vec<Line>,
    /// Searches that may still add folders to measure.
    searches: usize,
}

pub(super) struct Scan {
    lang: Lang,
    tx: Sender<ScanEvent>,
    cancel: Arc<AtomicBool>,
    board: Mutex<Board>,
    /// The board changed.
    changed: Condvar,
}

impl Scan {
    pub(super) fn new(lang: Lang, tx: Sender<ScanEvent>, cancel: Arc<AtomicBool>) -> Scan {
        Scan { lang, tx, cancel, board: Mutex::default(), changed: Condvar::new() }
    }

    /// Runs until everything is measured or cancelled. `Done` is sent in both cases, when no
    /// thread is left.
    pub(super) fn run(&self, places: Option<&Places>) {
        std::thread::scope(|threads| {
            threads.spawn(|| self.docker());
            threads.spawn(|| self.journal());
            if let Some(places) = places {
                self.board().searches = 1;
                threads.spawn(|| self.go(&places.home));
                self.folders(places);
            }
        });
        let _ = self.tx.send(ScanEvent::Done);
    }

    /// Everything that needs no command: list what exists, then measure it.
    fn folders(&self, places: &Places) {
        {
            let mut board = self.board();
            board.searches += 1;
            board.queues[Turn::First as usize].push_back(Task::FindBuilds);
        }
        self.list(places);
        std::thread::scope(|threads| {
            for _ in 0..WALKERS {
                threads.spawn(|| self.walk(places));
            }
        });
    }

    fn walk(&self, places: &Places) {
        while let Some(task) = self.next_task() {
            match task {
                Task::FindBuilds => self.find_builds(places),
                Task::Measure { key, folder, count } => {
                    // What has to stay frees nothing, and such folders are not offered.
                    let stays = needs_idle(key) && wrong_inside(key, &folder.path, &self.cancel).is_some();
                    let size = if stays { Some(0) } else { folder_size(&folder.path, count, &self.cancel) };
                    if let Some(size) = size {
                        self.measured(key, Folder { size, ..folder }, places);
                    }
                }
            }
        }
    }

    /// The next folder to measure, waiting for one while a search is still running.
    fn next_task(&self) -> Option<Task> {
        let mut board = self.board();
        loop {
            if self.cancelled() {
                return None;
            }
            for turn in [Turn::First, Turn::Next] {
                if let Some(task) = board.queues[turn as usize].pop_front() {
                    return Some(task);
                }
            }
            if board.searches == 0 {
                return board.queues[Turn::Last as usize].pop_front();
            }
            board = self.changed.wait_timeout(board, TICK).unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    /// Show a line and queue its folders. Folders that are missing or the same one are left out;
    /// without any folder there is no line.
    fn add(&self, item: Item, paths: &[PathBuf], count: Count, turn: Turn) {
        let mut folders: Vec<PathBuf> = Vec::new();
        for path in paths.iter().filter_map(|p| p.canonicalize().ok()).filter(|p| p.is_dir()) {
            if !folders.contains(&path) {
                folders.push(path);
            }
        }
        let folders = folders.into_iter().map(|path| Folder { path, size: 0, days: None }).collect();
        self.add_folders(item, folders, count, turn);
    }

    /// The same for folders that are known to be there. Their sizes are filled in later.
    fn add_folders(&self, item: Item, folders: Vec<Folder>, count: Count, turn: Turn) {
        if folders.is_empty() {
            return;
        }
        self.send(item.clone());
        let key = item.key;
        let mut board = self.board();
        board.lines.push(Line { item, folders: folders.len(), measured: Vec::new() });
        let tasks = folders.into_iter().map(|folder| Task::Measure { key, folder, count });
        board.queues[turn as usize].extend(tasks);
        self.changed.notify_all();
    }

    fn search_finished(&self) {
        self.board().searches -= 1;
        self.changed.notify_all();
    }

    /// One folder of a line is known. After the last one the line gets its size.
    fn measured(&self, key: &'static str, folder: Folder, places: &Places) {
        let line = {
            let mut board = self.board();
            let Some(at) = board.lines.iter().position(|l| l.item.key == key) else { return };
            board.lines[at].measured.push(folder);
            if board.lines[at].measured.len() < board.lines[at].folders {
                return;
            }
            board.lines.swap_remove(at)
        };
        self.send(match key {
            "rust" => {
                let running = Running::now(&places.home);
                rust_item(line.measured, |path| in_use(path, running.as_ref()), self.lang)
            }
            "node" | "web" => web_item(line.item, line.measured, self.lang),
            _ => other_item(line.item, line.measured),
        });
    }

    fn find_builds(&self, places: &Places) {
        let mut found = find(&places.roots, &self.cancel);
        // Offer only what cleaning would accept.
        found.targets.retain(|target| refusal("rust", target, places).is_none());
        let job = delete_folders("rust", found.targets.clone(), self.lang);
        self.add(item("rust", self.lang, Some(job)), &found.targets, Count::All, Turn::First);
        self.find_web(&found, places);
        self.search_finished();
    }

    /// The lines for `node_modules` and web builds. Only folders that may go are measured.
    fn find_web(&self, found: &Found, places: &Places) {
        let idle = idle_projects(found, Running::now(&places.home).as_ref(), &self.cancel);
        // Web builds first: they are ticked, and quick to measure.
        let web: (_, _, fn(&Path) -> bool) = ("web", &found.web, is_web_build);
        for (key, paths, is_kind) in [web, ("node", &found.modules, is_modules_folder)] {
            let mut folders = Vec::new();
            let mut active = HashSet::new();
            for path in paths {
                match idle.get(project_of(path)) {
                    Some(days) if wrong_folder(key, path, places).is_none() => {
                        folders.push(Folder { path: path.clone(), size: 0, days: Some(*days) });
                    }
                    None if is_kind(path) => _ = active.insert(project_of(path)),
                    _ => {}
                }
            }
            let job = delete_folders(key, folders.iter().map(|f| f.path.clone()).collect(), self.lang);
            let mut line = item(key, self.lang, Some(job));
            line.about += &left_alone(active.len(), self.lang);
            self.add_folders(line, folders, Count::Freed, Turn::Next);
        }
    }

    /// Lines whose place is known in advance.
    fn list(&self, places: &Places) {
        let home = |path: &str| places.home.join(path);
        let caches = [
            ("npm", ".npm/_cacache", "npm cache clean --force", Count::All),
            ("pnpm", ".local/share/pnpm/store", "pnpm store prune", Count::Unshared),
            ("pip", ".cache/pip", "python3 -m pip cache purge", Count::All),
        ];
        for (key, path, words, count) in caches {
            let line = item(key, self.lang, installed(words));
            self.add(line, &[home(path)], count, Turn::Next);
        }
        let conda = home("miniconda3/bin/conda");
        if let (true, Some(conda)) = (conda.is_file(), conda.to_str()) {
            let words = [conda, "clean", "-a", "-y"].map(String::from).to_vec();
            let job = Job { shown: "conda clean -a -y".to_string(), work: Work::Command(words) };
            let line = item("conda", self.lang, Some(job));
            self.add(line, &[home("miniconda3/pkgs")], Count::Unshared, Turn::Next);
        }
        self.thumbnails(places);
        let line = item("trash", self.lang, installed("gio trash --empty"));
        self.add(line, &[home(".local/share/Trash")], Count::All, Turn::Next);

        let listed = |key, paths: &[PathBuf], turn| {
            self.add(item(key, self.lang, None), paths, Count::All, turn);
        };
        // Measured one by one, so that the biggest are known.
        listed("playwright", &subfolders(&home(".cache/ms-playwright")), Turn::Next);
        listed("flatpak", &[home(".local/share/flatpak"), places.flatpak.clone()], Turn::Last);
        // Usually the first one is a symlink to the second.
        let steam = [home(".steam/steam/steamapps"), home(".local/share/Steam/steamapps")];
        listed("steam", &steam, Turn::Last);
        let mut models = subfolders(&home(".cache/huggingface"));
        models.retain(|folder| !folder.ends_with("hub"));
        models.extend(subfolders(&home(".cache/huggingface/hub")));
        models.push(home(".ollama/models"));
        listed("models", &models, Turn::Last);
        self.downloads(&home("Downloads"));
    }

    fn thumbnails(&self, places: &Places) {
        // ~/.cache may be a symlink to another disk; the job needs the real path.
        let Ok(cache) = places.home.join(".cache").canonicalize() else { return };
        let path = cache.join("thumbnails");
        let shown = self.lang.t("delete the thumbnails folder", "hapus folder thumbnails").to_string();
        let job = refusal("thumbnails", &path, places)
            .is_none()
            .then(|| Job { shown, work: Work::Delete(vec![path.clone()]) });
        self.add(item("thumbnails", self.lang, job), &[path], Count::All, Turn::Next);
    }

    fn downloads(&self, folder: &Path) {
        let big = big_files(folder, BIG_DOWNLOAD);
        if big.is_empty() {
            return;
        }
        let (n, limit) = (big.len(), self.lang.size(BIG_DOWNLOAD));
        let files = if n == 1 { "file" } else { "files" };
        let note =
            self.lang.t(format!("{n} {files} larger than {limit}"), format!("{n} file di atas {limit}"));
        let line = item("downloads", self.lang, None);
        self.send(Item { note, size: Some(total(&big)), folders: big, ..line });
    }

    fn go(&self, home: &Path) {
        let job = installed("go clean -cache");
        let folder = if job.is_some() {
            let answer = self.ask(&["go", "env", "GOCACHE"], Duration::from_secs(10));
            answer.and_then(|a| tools::go_cache(&a, home))
        } else {
            Some(home.join(".cache/go-build"))
        };
        self.add(item("go", self.lang, job), folder.as_slice(), Count::All, Turn::First);
        self.search_finished();
    }

    fn journal(&self) {
        let size = self
            .ask(&["journalctl", "--disk-usage"], Duration::from_secs(10))
            .and_then(|out| tools::journal_size(&out))
            .map_or(0, |size| size.saturating_sub(JOURNAL_KEPT));
        if size >= WORTH_SHOWING {
            let command = "sudo journalctl --vacuum-size=200M".to_string();
            let job = Job { shown: command.clone(), work: Work::Terminal(command) };
            self.send(Item { size: Some(size), ..item("journal", self.lang, Some(job)) });
        }
    }

    fn docker(&self) {
        let quick = Duration::from_secs(10);
        let context = ["docker", "context", "inspect", "--format", "{{.Endpoints.docker.Host}}"];
        let Some(address) = self.ask(&context, quick) else { return };
        // The address goes into every command, so cleaning reaches the Docker that was measured
        // even if another one is selected in the meantime.
        let Some(host) = tools::local_docker(&address) else { return };
        let docker = ["docker", "--host", host];
        // Quick, and fails when Docker is not running or not allowed for this user.
        let version = [&docker[..], &["version", "--format", "{{.Server.Version}}"]].concat();
        if self.ask(&version, quick).is_none() {
            return;
        }
        let job = |words: &str| {
            let command = docker.iter().copied().chain(words.split(' ')).map(String::from).collect();
            Job { shown: format!("docker {words}"), work: Work::Command(command) }
        };
        // This variable selects a builder that `docker system df` doesn't measure and that may run
        // on another computer.
        let own_builder = std::env::var_os("BUILDX_BUILDER").is_none();
        let build = own_builder.then(|| job("builder prune -a -f"));
        let lines = [
            ("Build Cache", item("docker-build", self.lang, build)),
            ("Images", item("docker-images", self.lang, Some(job("image prune -a -f")))),
            ("Local Volumes", item("docker-volumes", self.lang, None)),
            ("Containers", item("docker-containers", self.lang, None)),
        ];
        // Nearly every Docker has these two, so they show up before the slow part.
        for (_, line) in &lines[..2] {
            self.send(line.clone());
        }
        // Docker measures every volume here, which takes a while with many of them.
        let df = [&docker[..], &["system", "df", "--format", "{{json .}}"]].concat();
        let output = self.ask(&df, Duration::from_secs(90)).unwrap_or_default();
        for (kind, line) in lines {
            self.send(Item { size: Some(tools::reclaimable(&output, kind).unwrap_or(0)), ..line });
        }
    }

    /// The output of a command that only reads, or `None` when it failed. A cancelled scan doesn't
    /// wait for it; the command then ends by itself.
    fn ask(&self, words: &[&str], timeout: Duration) -> Option<String> {
        let (tx, rx) = channel();
        let words: Vec<String> = words.iter().map(|w| w.to_string()).collect();
        std::thread::spawn(move || {
            let words: Vec<&str> = words.iter().map(String::as_str).collect();
            let _ = tx.send(util::run(&words, timeout));
        });
        loop {
            match rx.recv_timeout(TICK) {
                Ok(output) => return output.ok().then_some(output.stdout),
                Err(RecvTimeoutError::Timeout) if !self.cancelled() => {}
                Err(_) => return None,
            }
        }
    }

    fn send(&self, mut item: Item) {
        if self.cancelled() {
            return;
        }
        if item.size.is_some_and(|size| size < WORTH_SHOWING) {
            // The UI hides this line, so it must not be ticked or cleaned either.
            item = Item { size: Some(0), job: None, ticked: false, folders: Vec::new(), ..item };
        }
        let _ = self.tx.send(ScanEvent::Item(item));
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    fn board(&self) -> MutexGuard<'_, Board> {
        self.board.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The job for this command line, if its program is installed.
fn installed(words: &str) -> Option<Job> {
    let command: Vec<String> = words.split(' ').map(String::from).collect();
    util::has(command.first()?).then(|| Job { shown: words.to_string(), work: Work::Command(command) })
}

/// The real folders in this one. Nothing when it isn't there.
fn subfolders(folder: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    entries.filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| e.path()).collect()
}

/// The files directly in this folder that take more room than `limit`, the biggest first.
fn big_files(folder: &Path, limit: u64) -> Vec<Folder> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let files = entries.filter_map(|e| Some((e.path(), e.metadata().ok()?))).filter(|(_, m)| m.is_file());
    let files = files.map(|(path, meta)| Folder { path, size: used(&meta), days: None });
    biggest_first(files.filter(|file| file.size > limit).collect())
}

pub(super) fn delete_folders(key: &str, paths: Vec<PathBuf>, lang: Lang) -> Job {
    let kind = match key {
        "rust" => "target",
        "node" => "node_modules",
        _ => lang.t("web build", "build web"),
    };
    let shown = match paths.len() {
        1 => lang.t(format!("delete the {kind} folder"), format!("hapus folder {kind}")),
        n => lang.t(format!("delete {n} {kind} folders"), format!("hapus {n} folder {kind}")),
    };
    Job { shown, work: Work::Delete(paths) }
}

pub(super) fn total(folders: &[Folder]) -> u64 {
    folders.iter().map(|folder| folder.size).sum()
}

fn biggest_first(mut folders: Vec<Folder>) -> Vec<Folder> {
    folders.sort_by_key(|folder| std::cmp::Reverse(folder.size));
    folders
}

/// All build folders together. Those in use are left out of the size and the job. If all of them
/// are, the line is only listed, with the room they take.
fn rust_item(folders: Vec<Folder>, busy: impl Fn(&Path) -> bool, lang: Lang) -> Item {
    let big = biggest_first(folders.into_iter().filter(|folder| folder.size >= BIG_BUILD).collect());
    let (taken, free): (Vec<_>, Vec<_>) = big.into_iter().partition(|folder| busy(&folder.path));
    let size = Some(total(if free.is_empty() { &taken } else { &free }));
    let targets: Vec<PathBuf> = free.iter().map(|folder| folder.path.clone()).collect();
    let job = (!targets.is_empty()).then(|| delete_folders("rust", targets, lang));
    let mut line = Item { size, folders: free, ..item("rust", lang, job) };
    if !taken.is_empty() {
        let (n, verb) = (taken.len(), if taken.len() == 1 { "is" } else { "are" });
        line.note =
            lang.t(format!("{n} in use {verb} left alone"), format!("{n} sedang dipakai, tidak disentuh"));
        // Without a job the text already says that everything is in use.
        if line.job.is_some() {
            line.about += &format!(" {}.", line.note);
        }
    }
    line
}

/// `node_modules` or web builds together. All of them are in projects nobody works on.
fn web_item(line: Item, folders: Vec<Folder>, lang: Lang) -> Item {
    let folders = biggest_first(folders.into_iter().filter(|folder| folder.size >= BIG_WEB).collect());
    let job = delete_folders(line.key, folders.iter().map(|folder| folder.path.clone()).collect(), lang);
    Item { size: Some(total(&folders)), job: Some(job), folders, ..line }
}

/// Every other line. A command finds its folders itself, and parts of Steam or Flatpak are nothing
/// to delete by hand, so those name none.
fn other_item(line: Item, folders: Vec<Folder>) -> Item {
    let size = Some(total(&folders));
    let deletes = line.job.as_ref().is_some_and(|job| matches!(job.work, Work::Delete(_)));
    let named = deletes || matches!(line.key, "models" | "playwright");
    let mut folders = if named { biggest_first(folders) } else { Vec::new() };
    folders.retain(|folder| folder.size >= WORTH_SHOWING);
    Item { size, folders, ..line }
}

/// A sentence about the projects that are worked on, or nothing. Their folders are not measured, so
/// there is no size.
fn left_alone(projects: usize, lang: Lang) -> String {
    match projects {
        0 => String::new(),
        1 => lang
            .t(
                " 1 project you used in the last 30 days is left alone.",
                " 1 proyek yang kamu pakai dalam 30 hari terakhir dibiarkan.",
            )
            .to_string(),
        n => lang.t(
            format!(" {n} projects you used in the last 30 days are left alone."),
            format!(" {n} proyek yang kamu pakai dalam 30 hari terakhir dibiarkan."),
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::sync::mpsc::{Receiver, channel};

    use super::super::cargo::fake_project;
    use super::super::node::{age, fake_web_project, idle_days};
    use super::*;

    const GB: u64 = 1_000_000_000;

    fn builds(sizes: &[(&str, u64)]) -> Vec<Folder> {
        sizes.iter().map(|(path, size)| Folder { path: path.into(), size: *size, days: None }).collect()
    }

    fn named(item: &Item) -> Vec<&str> {
        item.folders.iter().filter_map(|folder| folder.path.to_str()).collect()
    }

    fn deleted(item: &Item) -> Vec<&str> {
        match item.job.as_ref().map(|job| &job.work) {
            Some(Work::Delete(paths)) => paths.iter().filter_map(|p| p.to_str()).collect(),
            _ => vec![],
        }
    }

    #[test]
    fn rust_line_adds_up_the_big_build_folders() {
        let sizes =
            builds(&[("/p/a", GB), ("/p/small", 199_999_999), ("/p/b", 3 * GB), ("/p/c", 200_000_000)]);
        let line = rust_item(sizes, |_| false, Lang::En);
        assert_eq!(line.size, Some(4_200_000_000));
        assert_eq!(deleted(&line), ["/p/b", "/p/a", "/p/c"]);
        assert_eq!(named(&line), deleted(&line));
        assert_eq!(line.folders[0].size, 3 * GB);
        assert_eq!(line.job.unwrap().shown, "delete 3 target folders");
        assert_eq!(line.note, "Rebuilt on the next build");
        assert!(line.ticked);
    }

    #[test]
    fn build_folders_in_use_are_neither_counted_nor_deleted() {
        let sizes = builds(&[("/p/a", GB), ("/p/busy", 5 * GB), ("/p/small-busy", 10)]);
        let line = rust_item(sizes, |p| p.ends_with("busy") || p.ends_with("small-busy"), Lang::En);
        assert_eq!((line.size, deleted(&line)), (Some(GB), vec!["/p/a"]));
        assert_eq!(named(&line), ["/p/a"]);
        assert_eq!(line.note, "1 in use is left alone");
        assert!(line.about.ends_with("takes longer. 1 in use is left alone."), "{}", line.about);
        assert_eq!(line.job.unwrap().shown, "delete the target folder");
    }

    #[test]
    fn nothing_can_be_cleaned_when_every_build_folder_is_in_use() {
        let line = rust_item(builds(&[("/p/a", GB), ("/p/b", GB)]), |_| true, Lang::Id);
        assert_eq!((line.job, line.ticked, line.size), (None, false, Some(2 * GB)));
        assert_eq!(line.folders, []);
        assert_eq!(line.note, "2 sedang dipakai, tidak disentuh");
        let nothing = rust_item(builds(&[("/p/a", 10)]), |_| true, Lang::En);
        assert_eq!((nothing.job, nothing.size), (None, Some(0)));
    }

    #[test]
    fn small_folders_of_web_projects_are_left_out() {
        let line = |key, lang| item(key, lang, None);
        let sizes = builds(&[("/p/a", 20_000_000), ("/p/small", 19_999_999), ("/p/b", GB)]);
        let node = web_item(line("node", Lang::En), sizes.clone(), Lang::En);
        assert_eq!((node.size, deleted(&node)), (Some(1_020_000_000), vec!["/p/b", "/p/a"]));
        assert_eq!(named(&node), deleted(&node));
        assert_eq!(node.job.unwrap().shown, "delete 2 node_modules folders");
        let web = web_item(line("web", Lang::Id), sizes[..1].to_vec(), Lang::Id);
        assert_eq!(web.job.unwrap().shown, "hapus folder build web");
        assert_eq!(web_item(line("web", Lang::En), sizes[1..2].to_vec(), Lang::En).size, Some(0));
    }

    #[test]
    fn projects_that_stay_are_counted() {
        assert_eq!(left_alone(0, Lang::En), "");
        assert_eq!(left_alone(1, Lang::En), " 1 project you used in the last 30 days is left alone.");
        assert!(left_alone(7, Lang::Id).starts_with(" 7 proyek yang kamu pakai"));
    }

    /// Lists and measures these places only: no commands, nothing outside the temporary folder.
    fn scan_folders(places: &Places, cancel: bool) -> Receiver<ScanEvent> {
        let (tx, rx) = channel();
        Scan::new(Lang::En, tx, Arc::new(AtomicBool::new(cancel))).folders(places);
        rx
    }

    fn places(dir: &Path) -> Places {
        let home = dir.canonicalize().unwrap().join("home");
        fs::create_dir_all(&home).unwrap();
        Places { roots: vec![home.join("Dev")], flatpak: home.join("no-flatpak"), home }
    }

    fn write(path: PathBuf, bytes: usize) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![7; bytes]).unwrap();
    }

    #[test]
    fn every_line_comes_first_without_and_then_with_its_size() {
        let dir = tempfile::tempdir().unwrap();
        let places = places(dir.path());
        write(places.home.join(".cache/thumbnails/large/a.png"), 2_000_000);
        write(places.home.join(".local/share/Steam/steamapps/common/game"), 3_000_000);
        write(places.home.join(".cache/pip/tiny"), 10);
        fs::create_dir_all(places.home.join(".steam")).unwrap();
        symlink(places.home.join(".local/share/Steam"), places.home.join(".steam/steam")).unwrap();
        fake_project(&places.home.join("Dev/app"));

        let mut lines: Vec<(&str, Vec<Item>)> = Vec::new();
        for event in scan_folders(&places, false) {
            let ScanEvent::Item(item) = event else { continue };
            match lines.iter_mut().find(|(key, _)| *key == item.key) {
                Some((_, seen)) => seen.push(item),
                None => lines.push((item.key, vec![item])),
            }
        }
        let mut keys: Vec<&str> = lines.iter().map(|(key, _)| *key).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["pip", "rust", "steam", "thumbnails"]);
        for (key, seen) in &lines {
            assert_eq!(seen.len(), 2, "{key}");
            assert_eq!(seen[0].size, None, "{key}");
        }
        let last = |key: &str| &lines.iter().find(|(k, _)| *k == key).unwrap().1[1];
        // One real folder behind two paths counts once.
        assert!((3_000_000..4_000_000).contains(&last("steam").size.unwrap()));
        assert_eq!(last("steam").job, None);
        assert!(last("thumbnails").ticked);
        assert!(last("thumbnails").size.unwrap() >= 2_000_000);
        assert_eq!(deleted(last("thumbnails")), [places.home.join(".cache/thumbnails").to_str().unwrap()]);
        // Too small to show, so it can't be cleaned by accident either.
        for key in ["pip", "rust"] {
            let line = last(key);
            assert_eq!((line.size, &line.job, line.ticked), (Some(0), &None, false), "{key}");
        }
    }

    /// The last state of every line.
    fn finished(places: &Places) -> Vec<Item> {
        let items = scan_folders(places, false).into_iter().filter_map(|event| match event {
            ScanEvent::Item(item) if item.size.is_some() => Some(item),
            _ => None,
        });
        items.collect()
    }

    /// A file that takes room without writing all of it to the disk.
    fn big_file(path: &Path, bytes: u64) {
        write(path.to_path_buf(), 1);
        let file = fs::File::options().write(true).open(path).unwrap();
        rustix::fs::fallocate(&file, rustix::fs::FallocateFlags::empty(), 0, bytes).unwrap();
    }

    #[test]
    fn web_projects_nobody_works_on_are_offered_with_their_age() {
        let dir = tempfile::tempdir().unwrap();
        let places = places(dir.path());
        let dev = places.home.join("Dev");
        for name in ["old", "older", "used", "no-lock", "cloned"] {
            let modules = fake_web_project(&dev.join(name));
            big_file(
                &modules.join("left-pad/big.node"),
                if name == "older" { 30_000_000 } else { 21_000_000 },
            );
        }
        big_file(&dev.join("old/.next/cache/pack"), 22_000_000);
        fs::remove_file(dev.join("no-lock/package-lock.json")).unwrap();
        // Somebody works on a package right in there.
        write(dev.join("cloned/node_modules/library/.git/HEAD"), 1);
        for (name, days) in [("old", 40), ("older", 400), ("used", 40), ("no-lock", 40), ("cloned", 40)] {
            age(&dev.join(name), days);
        }
        write(dev.join("used/src/new.js"), 1);

        let lines = finished(&places);
        let line = |key: &str| lines.iter().find(|item| item.key == key).unwrap();
        let path = |name: &str| dev.join(name).display().to_string();
        let node = line("node");
        assert_eq!(named(node), [path("older/node_modules"), path("old/node_modules")]);
        assert_eq!(deleted(node), named(node));
        assert_eq!(node.folders.iter().map(|f| f.days).collect::<Vec<_>>(), [Some(400), Some(40)]);
        assert_eq!(node.size, Some(node.folders.iter().map(|f| f.size).sum()));
        assert!(!node.ticked);
        assert!(node.about.ends_with(" 1 project you used in the last 30 days is left alone."));
        let web = line("web");
        assert_eq!((named(web), web.ticked), (vec![&*path("old/.next")], true));
        assert_eq!(deleted(web), named(web));
    }

    #[test]
    fn only_used_web_projects_make_no_line() {
        let dir = tempfile::tempdir().unwrap();
        let places = places(dir.path());
        // Somebody ran an install in the folder that holds all projects, and works in one of them.
        let modules = fake_web_project(&places.home.join("Dev"));
        fs::remove_dir_all(places.home.join("Dev/.git")).unwrap();
        assert_eq!(idle_days(modules.parent().unwrap(), &AtomicBool::new(false)), Some(40));
        write(places.home.join("Dev/client/app/main.py"), 1);
        assert_eq!(finished(&places), []);
    }

    #[test]
    fn lines_that_are_only_listed_name_what_takes_the_room() {
        let dir = tempfile::tempdir().unwrap();
        let places = places(dir.path());
        let home = &places.home;
        write(home.join(".cache/ms-playwright/chromium-1/chrome"), 2_000_000);
        write(home.join(".cache/ms-playwright/firefox-2/firefox"), 3_000_000);
        write(home.join(".cache/ms-playwright/.links/a"), 10);
        write(home.join(".cache/huggingface/hub/models--a--b/blobs/1"), 2_000_000);
        write(home.join(".cache/huggingface/xet/chunk"), 10);
        write(home.join(".ollama/models/blobs/2"), 4_000_000);
        write(home.join(".local/share/Steam/steamapps/common/game"), 2_000_000);
        let lines = finished(&places);
        let names = |key: &str| {
            let folders = &lines.iter().find(|item| item.key == key).unwrap().folders;
            let names = folders.iter().map(|f| f.path.strip_prefix(home).unwrap().display().to_string());
            names.collect::<Vec<_>>()
        };
        assert_eq!(
            names("playwright"),
            [".cache/ms-playwright/firefox-2", ".cache/ms-playwright/chromium-1"]
        );
        assert_eq!(names("models"), [".ollama/models", ".cache/huggingface/hub/models--a--b"]);
        assert_eq!(names("steam"), [] as [&str; 0]);
    }

    #[test]
    fn big_downloads_are_named_one_by_one() {
        let dir = tempfile::tempdir().unwrap();
        for (name, bytes) in [("letter.pdf", 10), ("film.iso", 200_000), ("system.iso", 300_000)] {
            write(dir.path().join(name), bytes);
        }
        write(dir.path().join("folder/big.zip"), 400_000);
        symlink(dir.path().join("film.iso"), dir.path().join("link")).unwrap();
        let big = big_files(dir.path(), 100_000);
        let paths: Vec<PathBuf> = big.into_iter().map(|file| file.path).collect();
        assert_eq!(paths, [dir.path().join("system.iso"), dir.path().join("film.iso")]);
    }

    #[test]
    fn a_linked_thumbnail_folder_is_measured_but_not_offered() {
        let dir = tempfile::tempdir().unwrap();
        let places = places(dir.path());
        write(places.home.join("Pictures/a.png"), 2_000_000);
        fs::create_dir_all(places.home.join(".cache")).unwrap();
        symlink(places.home.join("Pictures"), places.home.join(".cache/thumbnails")).unwrap();
        let events: Vec<ScanEvent> = scan_folders(&places, false).into_iter().collect();
        assert_eq!(events.len(), 2);
        for event in events {
            assert!(matches!(event, ScanEvent::Item(Item { job: None, ticked: false, .. })));
        }
    }

    #[test]
    fn a_cancelled_scan_sends_no_lines() {
        let dir = tempfile::tempdir().unwrap();
        let places = places(dir.path());
        write(places.home.join(".cache/pip/file"), 2_000_000);
        assert_eq!(scan_folders(&places, true).into_iter().count(), 0);
    }
}
