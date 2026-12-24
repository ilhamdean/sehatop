//! Is something still using a folder?
//!
//! Two questions, because neither is enough alone. Where do programs work and run from: that finds
//! an open editor or terminal, a program started from its build folder, and a container that was
//! given the project. And does Cargo hold its lock: that finds a build whose project is elsewhere
//! (`$CARGO_TARGET_DIR`).

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::File;
use std::path::{Path, PathBuf};

use rustix::fs::{FlockOperation, flock};
use rustix::io::Errno;

/// The names Cargo has used for its lock files, old and new.
const LOCKS: [&str; 3] = [".cargo-lock", ".cargo-build-lock", ".cargo-artifact-lock"];

/// The folders that belong to the project around them, also when they are symlinks.
const OWNED: [&str; 4] = ["target", "node_modules", ".next", ".nuxt"];

/// What running programs use, read once so that many folders can be compared with it.
#[derive(Debug, Default)]
pub(super) struct Running {
    /// Build folders and packages of the projects somebody works in, with symlinks resolved.
    owned: HashSet<PathBuf>,
    /// Working folders, program files, files named on a command line, and folders given to
    /// containers.
    places: HashSet<PathBuf>,
}

impl Running {
    /// `None` when this can't be found out. Nothing may be deleted then.
    pub(super) fn now() -> Option<Running> {
        let mut folders = HashSet::new();
        let mut programs = HashSet::new();
        let our_mounts = std::fs::read("/proc/self/mountinfo").ok()?;
        let mut other_mounts = HashSet::new();
        for entry in std::fs::read_dir("/proc").ok()?.flatten() {
            if !entry.file_name().as_encoded_bytes().iter().all(u8::is_ascii_digit) {
                continue;
            }
            let process = entry.path();
            let folder = std::fs::read_link(process.join("cwd")).ok();
            // Other users' programs hide both links, but not the line they were started with. It
            // also names the script that an interpreter such as node runs.
            let line = std::fs::read(process.join("cmdline")).unwrap_or_default();
            programs.extend(named_files(&line, folder.as_deref().unwrap_or(Path::new("/"))));
            programs.extend(std::fs::read_link(process.join("exe")));
            folders.extend(folder);
            // The threads of the kernel have no command line, and they see what we see.
            if !line.is_empty()
                && let Ok(mounts) = std::fs::read(process.join("mountinfo"))
                && mounts != our_mounts
            {
                other_mounts.insert(mounts);
            }
        }
        // sehatop itself always shows up, so an empty list means that /proc is not usable.
        if folders.is_empty() {
            return None;
        }
        let text = String::from_utf8_lossy;
        programs.extend(other_mounts.iter().flat_map(|m| given_folders(&text(m), &text(&our_mounts))));
        programs.extend(linked_commands(&std::env::var_os("PATH").unwrap_or_default()));
        Some(Running::new(folders, programs))
    }

    fn new(folders: HashSet<PathBuf>, programs: HashSet<PathBuf>) -> Running {
        // Works for the project that owns the build folder, and also for a checkout that reaches a
        // shared one through a symlink.
        let projects: HashSet<&Path> = folders.iter().flat_map(|f| f.ancestors()).collect();
        let owned = projects.iter().flat_map(|p| OWNED.map(|name| p.join(name)));
        let owned = owned.filter_map(|path| path.canonicalize().ok()).collect();
        Running { owned, places: folders.into_iter().chain(programs).collect() }
    }

    /// `path` must be free of symlinks.
    pub(super) fn uses(&self, path: &Path) -> bool {
        self.owned.contains(path) || self.places.iter().any(|place| place.starts_with(path))
    }
}

/// Files and folders on the command line of a program that works in `folder`, as in
/// `node app/server.js` or `--config=/home/someone/app/vite.config.js`.
fn named_files(line: &[u8], folder: &Path) -> Vec<PathBuf> {
    let words = line.split(|b| *b == 0).map(String::from_utf8_lossy);
    let mut files = Vec::new();
    for word in words.filter(|word| word.contains('/')) {
        let names = std::iter::once(&*word).chain(word.split_once('=').map(|(_, value)| value));
        files.extend(names.filter_map(|name| folder.join(name).canonicalize().ok()));
        // As it stands too: a program that was rebuilt while it runs is not there any more.
        files.extend(Path::new(&*word).is_absolute().then(|| PathBuf::from(&*word)));
    }
    files
}

/// The folders of this computer that a program in a container was given (`docker run -v`), found by
/// comparing its mounts with ours. Both are the text of a /proc/<id>/mountinfo.
fn given_folders(theirs: &str, ours: &str) -> Vec<PathBuf> {
    // The disk, the folder on that disk, and where it is mounted.
    let parts = |line: &str| {
        let mut words = line.split(' ').skip(2);
        Some((words.next()?.to_string(), mount_path(words.next()?), mount_path(words.next()?)))
    };
    let ours: Vec<_> = ours.lines().filter_map(parts).collect();
    let mut folders = Vec::new();
    for (disk, folder, _) in theirs.lines().filter_map(parts) {
        for (_, root, point) in ours.iter().filter(|(other, ..)| *other == disk) {
            folders.extend(folder.strip_prefix(root).map(|inside| point.join(inside)));
        }
    }
    folders
}

/// A path in a mountinfo file. The kernel writes blanks and backslashes as octal numbers there.
pub(super) fn mount_path(text: &str) -> PathBuf {
    let text = text.replace("\\040", " ").replace("\\011", "\t").replace("\\012", "\n");
    PathBuf::from(text.replace("\\134", "\\"))
}

/// Commands that are links to a program elsewhere, such as ~/.local/bin/tool pointing into a build
/// folder. They count as used although they don't run now: the command would be gone.
fn linked_commands(path: &OsStr) -> Vec<PathBuf> {
    let folders: Vec<PathBuf> = std::env::split_paths(path).filter(|f| f.is_absolute()).collect();
    let links = folders.iter().flat_map(std::fs::read_dir).flatten().flatten();
    let links = links.filter(|e| e.file_type().is_ok_and(|t| t.is_symlink())).map(|e| e.path());
    links.chain(folders.iter().cloned()).filter_map(|p| p.canonicalize().ok()).collect()
}

/// Take Cargo's locks in this build folder. `None` when a build holds one. As long as the files are
/// kept, a build that starts now waits, so nothing appears while the folder is being deleted.
pub(super) fn lock_builds(target: &Path) -> Option<Vec<File>> {
    // They are in target/debug, or in target/<platform>/debug.
    let profiles = subfolders(target);
    let nested: Vec<PathBuf> = profiles.iter().flat_map(|p| subfolders(p)).collect();
    let mut held = Vec::new();
    for folder in std::iter::once(target.to_path_buf()).chain(profiles).chain(nested) {
        for path in LOCKS.map(|name| folder.join(name)) {
            if !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
                continue;
            }
            let Ok(file) = File::open(&path) else { continue };
            match flock(&file, FlockOperation::NonBlockingLockExclusive) {
                Ok(()) => held.push(file),
                Err(Errno::WOULDBLOCK) => return None,
                // Some network disks have no locks. Cargo works without them there.
                Err(_) => {}
            }
        }
    }
    Some(held)
}

fn subfolders(folder: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    entries.filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| e.path()).collect()
}

/// Something uses this folder, or it can't be found out.
pub(super) fn in_use(path: &Path, running: Option<&Running>) -> bool {
    running.is_none_or(|r| r.uses(path)) || lock_builds(path).is_none()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::super::cargo::fake_project;
    use super::super::node::fake_web_project;
    use super::*;

    fn working_in(folder: &Path) -> Running {
        Running::new(HashSet::from([folder.to_path_buf()]), HashSet::new())
    }

    fn folder() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().canonicalize().unwrap();
        (dir, path)
    }

    #[test]
    fn working_anywhere_in_the_project_uses_its_build_folder() {
        let (_keep, dir) = folder();
        let target = fake_project(&dir.join("app"));
        for place in ["app", "app/src/deep", "app/target/debug"] {
            assert!(working_in(&dir.join(place)).uses(&target), "{place}");
        }
        for place in ["", "app-two", "other"] {
            assert!(!working_in(&dir.join(place)).uses(&target), "{place}");
        }
    }

    #[test]
    fn working_in_a_checkout_that_shares_the_build_folder_uses_it() {
        let (_keep, dir) = folder();
        let shared = fake_project(&dir.join("main"));
        fs::create_dir(dir.join("worktree")).unwrap();
        symlink(&shared, dir.join("worktree/target")).unwrap();
        assert!(working_in(&dir.join("worktree/src")).uses(&shared));
    }

    #[test]
    fn a_program_from_the_build_folder_uses_it() {
        let (_keep, dir) = folder();
        let target = fake_project(&dir.join("app"));
        let running = |program: PathBuf| Running::new(HashSet::new(), HashSet::from([program]));
        assert!(running(target.join("debug/app")).uses(&target));
        // How the kernel shows a program that was rebuilt while it runs.
        assert!(running(target.join("debug/app (deleted)")).uses(&target));
        assert!(!running(dir.join("app/target-old/app")).uses(&target));
    }

    #[test]
    fn a_command_linked_into_the_build_folder_uses_it() {
        let (_keep, dir) = folder();
        let target = fake_project(&dir.join("app"));
        fs::create_dir(dir.join("bin")).unwrap();
        fs::write(dir.join("bin/plain"), "").unwrap();
        assert_eq!(linked_commands(dir.join("bin").as_os_str()), [dir.join("bin")]);
        symlink(target.join("debug/deps/app"), dir.join("bin/app")).unwrap();
        let commands = linked_commands(dir.join("bin").as_os_str()).into_iter().collect();
        assert!(Running::new(HashSet::new(), commands).uses(&target));
    }

    #[test]
    fn a_server_that_works_in_the_project_uses_it() {
        let (_keep, dir) = folder();
        let modules = fake_web_project(&dir.join("app"));
        for place in ["app", "app/src"] {
            let running = working_in(&dir.join(place));
            assert!(running.uses(&dir.join("app")) && running.uses(&modules), "{place}");
        }
        assert!(!working_in(&dir).uses(&dir.join("app")));
        // From a checkout that borrows the packages of this one.
        fs::create_dir(dir.join("tree")).unwrap();
        symlink(&modules, dir.join("tree/node_modules")).unwrap();
        assert!(working_in(&dir.join("tree")).uses(&modules));
    }

    #[test]
    fn files_named_on_a_command_line_are_used() {
        let (_keep, dir) = folder();
        fake_web_project(&dir.join("app"));
        symlink(dir.join("app"), dir.join("link")).unwrap();
        let page = dir.join("app/src/pages/index.js");
        let words = |word: &str| format!("node\0--watch\0{word}\0--port=80/tcp\0").into_bytes();
        let relative = [
            "app/src/pages/index.js",
            "link/src/pages/index.js",
            "--config=app/src/pages/index.js",
            "app/../app/src/pages/index.js",
        ];
        for word in relative {
            assert_eq!(named_files(&words(word), &dir), std::slice::from_ref(&page), "{word}");
        }
        assert!(named_files(&words(page.to_str().unwrap()), Path::new("/")).contains(&page));
        assert_eq!(named_files(&words("app/missing.js"), &dir), [] as [PathBuf; 0]);
        // How a program that was deleted while it runs was started.
        assert_eq!(named_files(b"/gone/tool\0-v", &dir), [PathBuf::from("/gone/tool")]);
        assert_eq!(named_files(b"", &dir), [] as [PathBuf; 0]);
    }

    #[test]
    fn a_folder_given_to_a_container_is_used() {
        let ours = "29 1 259:3 / / rw shared:1 - ext4 /dev/nvme0n1p3 rw\n\
                    30 29 259:4 /@home /home rw shared:2 - btrfs /dev/nvme0n1p4 rw\n\
                    broken line";
        let theirs = "90 80 0:55 / / rw - overlay overlay rw\n\
                      91 90 259:4 /@home/someone/my\\040app /app rw - btrfs /dev/nvme0n1p4 rw\n\
                      92 90 259:3 /srv/data /data ro - ext4 /dev/nvme0n1p3 rw\n\
                      93 90 259:4 /@other /other rw - btrfs /dev/nvme0n1p4 rw";
        let given = given_folders(theirs, ours);
        assert_eq!(given, [PathBuf::from("/home/someone/my app"), PathBuf::from("/srv/data")]);
        let running = Running::new(HashSet::new(), given.into_iter().collect());
        assert!(running.uses(Path::new("/home/someone/my app")));
        assert!(!running.uses(Path::new("/home/someone/other")));
    }

    #[test]
    fn a_running_build_is_noticed_by_its_lock() {
        let (_keep, dir) = folder();
        let target = fake_project(&dir);
        fs::create_dir_all(target.join("x86_64-unknown-linux-musl/release")).unwrap();
        let locks = ["debug/.cargo-lock", "x86_64-unknown-linux-musl/release/.cargo-build-lock"];
        for lock in locks {
            fs::write(target.join(lock), "").unwrap();
            let build = File::open(target.join(lock)).unwrap();
            flock(&build, FlockOperation::LockExclusive).unwrap();
            assert!(lock_builds(&target).is_none(), "{lock}");
            assert!(in_use(&target, Some(&Running::default())), "{lock}");
        }
        assert_eq!(lock_builds(&target).map(|held| held.len()), Some(2));
        assert!(!in_use(&target, Some(&Running::default())));
    }

    #[test]
    fn not_knowing_counts_as_in_use() {
        let (_keep, dir) = folder();
        assert!(in_use(&fake_project(&dir), None));
    }
}
