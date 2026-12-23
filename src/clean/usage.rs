//! Is something still using a folder?
//!
//! Two questions, because neither is enough alone. Where do programs work and run from: that finds
//! an open editor or terminal, and a program started from its build folder. And does Cargo hold its
//! lock: that finds a build whose project is elsewhere (`$CARGO_TARGET_DIR`) or runs in a container.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::File;
use std::path::{Path, PathBuf};

use rustix::fs::{FlockOperation, flock};
use rustix::io::Errno;

/// The names Cargo has used for its lock files, old and new.
const LOCKS: [&str; 3] = [".cargo-lock", ".cargo-build-lock", ".cargo-artifact-lock"];

/// What running programs use, read once so that many folders can be compared with it.
#[derive(Debug, Default)]
pub(super) struct Running {
    /// Build folders of the projects somebody works in, with symlinks resolved.
    builds: HashSet<PathBuf>,
    /// Working folders and program files.
    places: HashSet<PathBuf>,
}

impl Running {
    /// `None` when this can't be found out. Nothing may be deleted then.
    pub(super) fn now() -> Option<Running> {
        let mut folders = HashSet::new();
        let mut programs = HashSet::new();
        for entry in std::fs::read_dir("/proc").ok()?.flatten() {
            if !entry.file_name().as_encoded_bytes().iter().all(u8::is_ascii_digit) {
                continue;
            }
            let process = entry.path();
            folders.extend(std::fs::read_link(process.join("cwd")));
            match std::fs::read_link(process.join("exe")) {
                Ok(program) => _ = programs.insert(program),
                // Other users' programs hide this link, but not the name they were started with.
                Err(_) => programs.extend(started_as(&process)),
            }
        }
        // sehatop itself always shows up, so an empty list means that /proc is not usable.
        if folders.is_empty() {
            return None;
        }
        programs.extend(linked_commands(&std::env::var_os("PATH").unwrap_or_default()));
        Some(Running::new(folders, programs))
    }

    fn new(folders: HashSet<PathBuf>, programs: HashSet<PathBuf>) -> Running {
        // Works for the project that owns the build folder, and also for a checkout that reaches a
        // shared one through a symlink.
        let projects: HashSet<&Path> = folders.iter().flat_map(|f| f.ancestors()).collect();
        let builds = projects.iter().filter_map(|p| p.join("target").canonicalize().ok()).collect();
        Running { builds, places: folders.into_iter().chain(programs).collect() }
    }

    /// `path` must be free of symlinks.
    pub(super) fn uses(&self, path: &Path) -> bool {
        self.builds.contains(path) || self.places.iter().any(|place| place.starts_with(path))
    }
}

/// The program file of a process, as given on its command line.
fn started_as(process: &Path) -> Option<PathBuf> {
    let line = std::fs::read(process.join("cmdline")).ok()?;
    let name = String::from_utf8_lossy(line.split(|b| *b == 0).next()?).into_owned();
    Path::new(&name).is_absolute().then(|| PathBuf::from(name))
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
