//! One walk through the user's projects, and the `target` folders Cargo built into.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// Where people usually keep their projects, below the home folder. Not the whole home folder: a
/// program somebody built in ~/Apps may well run from its build folder.
const DEV_FOLDERS: [&str; 18] = [
    "Dev",
    "dev",
    "Developer",
    "Development",
    "Project",
    "Projects",
    "projects",
    "Code",
    "code",
    "Repos",
    "repos",
    "git",
    "src",
    "source",
    "work",
    "workspace",
    "workspaces",
    // The Orca app keeps the working copies of its agents there.
    "orca",
];
/// Folders full of other people's code. Those starting with a dot are skipped too.
const SKIP: [&str; 5] = ["node_modules", "venv", "vendor", "dist", "target"];
/// Deep enough for ~/Dev/client/product/service/crate, and still quick on a slow disk.
const MAX_DEPTH: usize = 5;
/// Cargo writes these into every folder it builds into.
pub(super) const MARKERS: [&str; 2] = ["CACHEDIR.TAG", ".rustc_info.json"];

/// Folders to search: `setting` is `$SEHATOP_DEV_ROOTS`, separated by colons, `~` allowed.
/// Relative paths are ignored, because they would depend on where sehatop was started.
pub(super) fn dev_roots(setting: Option<&OsStr>, home: &Path) -> Vec<PathBuf> {
    let Some(setting) = setting.filter(|s| !s.is_empty()) else {
        return DEV_FOLDERS.iter().map(|d| home.join(d)).collect();
    };
    std::env::split_paths(setting)
        .map(|path| path.strip_prefix("~").map(|rest| home.join(rest)).unwrap_or(path))
        .filter(|path| path.is_absolute())
        .collect()
}

/// What the walk found, as paths without symlinks above the last name, each real folder once.
#[derive(Debug, Default)]
pub(super) struct Found {
    /// The folders Cargo built into.
    pub targets: Vec<PathBuf>,
    /// Every `node_modules`, whether it may go or not.
    pub modules: Vec<PathBuf>,
    /// Every `.next` and `.nuxt`.
    pub web: Vec<PathBuf>,
    /// `node_modules` that are symlinks. Never something to delete, but they say who else uses the
    /// real folder.
    pub links: Vec<PathBuf>,
}

/// Search below these roots, reading every folder once. Symlinks are never followed: several
/// checkouts may share one build folder through them.
pub(super) fn find(roots: &[PathBuf], cancel: &AtomicBool) -> Found {
    let mut found = Found::default();
    let mut seen = HashSet::new();
    for root in roots {
        let Ok(root) = root.canonicalize() else { continue };
        let Ok(top) = root.metadata() else { continue };
        let mut open = vec![(root, 0)];
        while let Some((folder, depth)) = open.pop() {
            if cancel.load(Ordering::Relaxed) {
                return found;
            }
            let target = folder.join("target");
            if is_build_folder(&target)
                && let Ok(meta) = target.symlink_metadata()
                && meta.dev() == top.dev()
                && seen.insert((meta.dev(), meta.ino()))
            {
                found.targets.push(target);
            }
            for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
                let name = entry.file_name();
                let list = match name.to_str() {
                    Some("node_modules") => Some(&mut found.modules),
                    Some(".next" | ".nuxt") => Some(&mut found.web),
                    _ if depth == MAX_DEPTH || is_skipped(&name) => continue,
                    _ => None,
                };
                // The metadata is that of a symlink itself, so a link is no folder here.
                let Ok(meta) = entry.metadata() else { continue };
                if meta.is_symlink() && name == "node_modules" {
                    found.links.push(entry.path());
                }
                // Another disk or a network folder mounted below is left alone.
                if !meta.is_dir() || meta.dev() != top.dev() {
                    continue;
                }
                match list {
                    Some(list) if seen.insert((meta.dev(), meta.ino())) => list.push(entry.path()),
                    Some(_) => {}
                    None => open.push((entry.path(), depth + 1)),
                }
            }
        }
    }
    found
}

/// Folders the walk doesn't go into.
pub(super) fn is_skipped(name: &OsStr) -> bool {
    SKIP.iter().any(|s| name == *s) || name.as_encoded_bytes().starts_with(b".")
}

/// Is this a real folder that Cargo built into? A folder that is only called "target" is not, and
/// neither is a crate that happens to live in a folder with that name: Cargo then builds right
/// between its source files.
pub(super) fn is_build_folder(target: &Path) -> bool {
    let kind = |path: PathBuf| path.symlink_metadata().map(|m| m.file_type());
    let Some(project) = target.parent() else { return false };
    target.file_name() == Some(OsStr::new("target"))
        && kind(target.to_path_buf()).is_ok_and(|k| k.is_dir())
        && project.join("Cargo.toml").is_file()
        && MARKERS.iter().any(|name| kind(target.join(name)).is_ok_and(|k| k.is_file()))
        && ["Cargo.toml", ".git"]
            .iter()
            .all(|name| matches!(kind(target.join(name)), Err(e) if e.kind() == std::io::ErrorKind::NotFound))
}

/// A project with a build folder, as Cargo leaves it. Returns the build folder.
#[cfg(test)]
pub(super) fn fake_project(folder: &Path) -> PathBuf {
    let target = folder.join("target");
    std::fs::create_dir_all(target.join("debug/deps")).unwrap();
    std::fs::write(folder.join("Cargo.toml"), "[package]").unwrap();
    std::fs::write(target.join("CACHEDIR.TAG"), "Signature: 8a477f597d28d172789f06886806bc55").unwrap();
    std::fs::write(target.join("debug/.cargo-lock"), "").unwrap();
    std::fs::write(target.join("debug/deps/app"), "binary").unwrap();
    target
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::*;

    /// A temporary folder, and its path without symlinks.
    fn folder() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().canonicalize().unwrap();
        (dir, path)
    }

    fn find(roots: &[&Path]) -> Vec<PathBuf> {
        let roots: Vec<PathBuf> = roots.iter().map(|r| r.to_path_buf()).collect();
        let mut found = super::find(&roots, &AtomicBool::new(false)).targets;
        found.sort();
        found
    }

    #[test]
    fn finds_projects_and_nested_projects() {
        let (_keep, dir) = folder();
        let outer = fake_project(&dir.join("app"));
        let inner = fake_project(&dir.join("app/tools/helper"));
        assert_eq!(find(&[&dir]), [outer.clone(), inner]);
        // The root may be a project itself.
        assert!(find(&[&dir.join("app")]).contains(&outer));
    }

    #[test]
    fn a_folder_that_is_only_called_target_is_not_found() {
        let (_keep, dir) = folder();
        let no_manifest = fake_project(&dir.join("java"));
        fs::remove_file(no_manifest.with_file_name("Cargo.toml")).unwrap();
        let no_marker = fake_project(&dir.join("manual"));
        fs::remove_file(no_marker.join("CACHEDIR.TAG")).unwrap();
        assert_eq!(find(&[&dir]), [] as [PathBuf; 0]);
        // Older folders have the other marker only.
        fs::write(no_marker.join(".rustc_info.json"), "{}").unwrap();
        assert_eq!(find(&[&dir]), [no_marker]);
    }

    #[test]
    fn a_crate_that_lives_in_a_folder_called_target_is_not_a_build_folder() {
        let (_keep, dir) = folder();
        let target = fake_project(&dir);
        assert!(is_build_folder(&target));
        fs::write(target.join("Cargo.toml"), "[package]").unwrap();
        assert!(!is_build_folder(&target));
    }

    #[test]
    fn symlinks_are_neither_found_nor_followed() {
        let (_keep, dir) = folder();
        let shared = fake_project(&dir.join("main"));
        fs::create_dir(dir.join("worktree")).unwrap();
        fs::write(dir.join("worktree/Cargo.toml"), "[package]").unwrap();
        symlink(&shared, dir.join("worktree/target")).unwrap();
        symlink(dir.join("main"), dir.join("same-project")).unwrap();
        assert_eq!(find(&[&dir]), [shared]);
    }

    #[test]
    fn overlapping_and_linked_roots_count_once() {
        let (_keep, dir) = folder();
        let target = fake_project(&dir.join("work/app"));
        symlink(dir.join("work"), dir.join("link")).unwrap();
        let roots = [dir.as_path(), &dir.join("work"), &dir.join("link"), &dir.join("missing")];
        assert_eq!(find(&roots), [target]);
    }

    #[test]
    fn stays_out_of_foreign_code_and_too_deep_folders() {
        let (_keep, dir) = folder();
        for skipped in ["web/node_modules/x", ".hidden/x", "vendor/x", "app/target/package/x"] {
            fake_project(&dir.join(skipped));
        }
        fake_project(&dir.join("1/2/3/4/5/6"));
        let deepest = fake_project(&dir.join("1/2/3/4/5"));
        assert_eq!(find(&[&dir]), [deepest]);
    }

    #[test]
    fn roots_come_from_the_setting_or_the_usual_folders() {
        let home = Path::new("/home/someone");
        let roots = |s: &str| dev_roots(Some(OsStr::new(s)), home);
        assert_eq!(roots("/data/a:~/b"), [PathBuf::from("/data/a"), home.join("b")]);
        assert_eq!(roots("relative:../up::~other"), [] as [PathBuf; 0]);
        assert_eq!(roots(""), dev_roots(None, home));
        for usual in ["Projects", "dev", "code", "git", "workspaces", "orca"] {
            assert!(dev_roots(None, home).contains(&home.join(usual)), "{usual}");
        }
        assert!(!dev_roots(None, home).contains(&home.join("Apps")));
    }
}
