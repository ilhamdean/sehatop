//! `node_modules` and the build folders of Next.js and Nuxt: which ones can be made again, and
//! which projects nobody has touched for a while.
//!
//! These folders come back only when the user runs a command, so they are offered only for projects
//! that are not worked on. Whatever can't be found out counts as worked on.

use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsStr;
use std::fs::Metadata;
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use serde_json::Value;

use super::cargo::{Found, is_build_folder, is_skipped};
use super::git_index;
use super::usage::Running;

/// Long enough that somebody who comes back to the project expects to set it up again.
const IDLE_DAYS: u32 = 30;

/// One of these names the exact version of every package. Without it an install brings other
/// versions than before, and the project may not run any more.
const LOCK_FILES: [&str; 6] =
    ["package-lock.json", "npm-shrinkwrap.json", "pnpm-lock.yaml", "yarn.lock", "bun.lock", "bun.lockb"];

/// What npm, pnpm, Yarn 1 and later Yarns write into `node_modules` at the end of an install.
/// Bun and npm before version 7 leave nothing like it.
const INSTALLED: [&str; 4] = [".package-lock.json", ".modules.yaml", ".yarn-integrity", ".yarn-state.yml"];

/// What shows that a folder is the top of a repository. Only the first one can be read here.
pub(super) const REPOSITORIES: [&str; 7] = [".git", ".hg", ".svn", ".jj", ".sl", ".bzr", ".pijul"];

/// Next.js: every build leaves the first one, the development server the second one, since version
/// 16 in a folder of its own.
const NEXT: [&str; 3] = ["BUILD_ID", "build-manifest.json", "dev/build-manifest.json"];
/// Where the pages are that Next.js builds.
const NEXT_SOURCE: [&str; 4] = ["app", "pages", "src/app", "src/pages"];
/// Nuxt 3 and later write the first two, Nuxt 2 the last one.
const NUXT: [&str; 3] = ["nuxt.json", "nuxt.d.ts", "components/nuxt-child.js"];
const NUXT_SOURCE: [&str; 5] = ["app", "pages", "app.vue", "src/pages", "src/app.vue"];

/// Is this one of the files, or a folder with one of them, by which these folders are recognised?
pub(super) fn is_marker(name: &OsStr) -> bool {
    INSTALLED.iter().chain(&NEXT).chain(&NUXT).any(|marker| Path::new(marker).starts_with(name))
}

/// Is this a real `node_modules` that an install can bring back as it is now?
pub(super) fn is_modules_folder(path: &Path) -> bool {
    path.file_name() == Some(OsStr::new("node_modules"))
        && is_beside_package(path)
        // Those inside another `node_modules` belong to the outer one.
        && path.ancestors().skip(1).all(|p| p.file_name() != path.file_name())
        && has_lock_file(path)
}

/// When the packages in this `node_modules` were complete, or `None` when nothing says so. Scripts
/// that change packages run right after the install, so they get five minutes.
pub(super) fn installed_at(modules: &Path) -> Option<SystemTime> {
    let notes = INSTALLED.iter().filter_map(|name| modules.join(name).symlink_metadata().ok());
    Some(notes.filter_map(|meta| meta.modified().ok()).max()? + Duration::from_secs(5 * 60))
}

/// Was this file of a package changed after the install? Then somebody repaired or tried something
/// in it, and that is nowhere else. Tools leave notes too, in files with a dot or another ending.
pub(super) fn is_changed(file: &Path, installed: SystemTime) -> bool {
    let endings = ["js", "jsx", "ts", "tsx", "mjs", "cjs", "mts", "cts", "vue", "svelte", "css", "json"];
    let is_note = file.file_name().is_some_and(|name| name.as_encoded_bytes().starts_with(b"."));
    !is_note
        && file.extension().is_some_and(|ending| endings.iter().any(|e| ending == *e))
        && file.symlink_metadata().and_then(|meta| meta.modified()).is_ok_and(|time| time > installed)
}

/// Is this a real folder that Next.js or Nuxt built into? The name alone says nothing: people also
/// keep a file of their own in there.
pub(super) fn is_web_build(path: &Path) -> bool {
    let markers = match path.file_name().and_then(OsStr::to_str) {
        Some(".next") => NEXT,
        Some(".nuxt") => NUXT,
        _ => return false,
    };
    is_beside_package(path)
        && markers.iter().any(|name| path.join(name).symlink_metadata().is_ok_and(|m| m.is_file()))
}

/// Can this build be made again from what is beside it? A server only gets the finished pages, for
/// example the `standalone` folder of Next.js, and there `next build` has nothing to build from.
/// Texts that the pages read while they run are copied along, also from `app`, so a folder with that
/// name is not enough.
pub(super) fn has_source(build: &Path) -> bool {
    let folders: &[&str] = if build.ends_with(".nuxt") { &NUXT_SOURCE } else { &NEXT_SOURCE };
    let mut open: Vec<PathBuf> = folders.iter().map(|name| build.with_file_name(name)).collect();
    while let Some(path) = open.pop() {
        let ending = path.extension().and_then(OsStr::to_str);
        if matches!(ending, Some("js" | "jsx" | "ts" | "tsx" | "vue")) && path.is_file() {
            return true;
        }
        let entries = std::fs::read_dir(&path).into_iter().flatten().flatten();
        let real = entries.filter(|e| !is_skipped(&e.file_name()) && !e.path().is_symlink());
        open.extend(real.map(|entry| entry.path()));
    }
    false
}

fn is_beside_package(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|m| m.is_dir()) && path.with_file_name("package.json").is_file()
}

/// Next to the folder, or above it in the same project: the packages of a workspace share one.
fn has_lock_file(path: &Path) -> bool {
    let (project, package) = (project_of(path), path.parent().unwrap_or(path));
    LOCK_FILES.iter().any(|name| {
        let mut above = package.ancestors().skip(1).take_while(|p| p.starts_with(project));
        package.join(name).is_file() || above.any(|folder| is_locked_in(package, folder, name))
    })
}

/// Does the lock file in this folder above hold the packages of this one? A folder that only
/// happens to lie below another project is not in there. pnpm, npm, Bun and Yarn from version 2
/// name the folder of every package of the workspace. Yarn 1 doesn't, so that can't be found out.
fn is_locked_in(package: &Path, folder: &Path, lock_file: &str) -> bool {
    let name = package.strip_prefix(folder).ok().and_then(Path::to_str);
    let (Some(name), Ok(text)) = (name, std::fs::read_to_string(folder.join(lock_file))) else {
        return false;
    };
    match lock_file {
        "pnpm-lock.yaml" => {
            let packages = text.split_once("\nimporters:\n");
            packages.is_some_and(|(_, list)| list.contains(&format!("\n  {name}:\n")))
        }
        "yarn.lock" => text.contains(&format!("@workspace:{name}\"")),
        "bun.lock" => text.contains(&format!("\"{name}\": {{")),
        _ => serde_json::from_str::<Value>(&text).is_ok_and(|lock| lock["packages"][name].is_object()),
    }
}

/// The project that one of these folders belongs to: the repository around it, or the folder with
/// the `package.json` when there is none. A repository and not a package, because a package that
/// looks old is still needed by the rest.
pub(super) fn project_of(path: &Path) -> &Path {
    let package = path.parent().unwrap_or(path);
    let is_top = |folder: &&Path| REPOSITORIES.iter().any(|name| exists(&folder.join(name)));
    package.ancestors().find(is_top).unwrap_or(package)
}

/// Also when it can't be looked at.
fn exists(path: &Path) -> bool {
    !matches!(path.symlink_metadata(), Err(e) if e.kind() == ErrorKind::NotFound)
}

/// Is something in this folder part of the repository? Then it isn't only a copy of what can be
/// downloaded or built: people commit these folders because they changed something in them. Also yes
/// when it can't be found out.
pub(super) fn is_committed(path: &Path) -> bool {
    let project = project_of(path);
    let git = project.join(".git");
    if !exists(&git) {
        return REPOSITORIES.iter().any(|name| exists(&project.join(name)));
    }
    let (Some(git), Ok(inside)) = (git_folder(&git), path.strip_prefix(project)) else { return true };
    match std::fs::read(git.join("index")) {
        Ok(index) => git_index::holds(&index, inside.as_os_str().as_encoded_bytes()).unwrap_or(true),
        // A new repository has no index before the first `git add`. One with commits always has.
        Err(e) => e.kind() != ErrorKind::NotFound || exists(&git.join("logs/HEAD")),
    }
}

/// In a worktree or a submodule `.git` is a file that says where the real folder is.
fn git_folder(git: &Path) -> Option<PathBuf> {
    if git.is_dir() {
        return Some(git.to_path_buf());
    }
    let text = std::fs::read_to_string(git).ok()?;
    Some(git.parent()?.join(text.strip_prefix("gitdir:")?.trim()))
}

/// How many days ago somebody last worked on this project, or `None` when that was in the last 30
/// days or can't be found out. Stops at the first recent file, so projects in use cost nothing.
pub(super) fn idle_days(project: &Path, cancel: &AtomicBool) -> Option<u32> {
    let disk = project.symlink_metadata().ok()?.dev();
    let mut last = Last { now: SystemTime::now(), days: u32::MAX };
    let mut open = VecDeque::from([project.to_path_buf()]);
    while let Some(folder) = open.pop_front() {
        for entry in std::fs::read_dir(&folder).ok()? {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            let entry = entry.ok()?;
            let (path, meta) = (entry.path(), entry.metadata().ok()?);
            if entry.file_name() == ".git" {
                last.git(&path)?;
            } else if !meta.is_dir() {
                last.saw(&meta)?;
            } else if meta.dev() != disk {
                return None;
            } else if entry.file_name() == "node_modules" {
                last.install(&path, &meta)?;
            } else if !is_web_build(&path) && !is_build_folder(&path) {
                // The time of the folder itself doesn't count. It changes when something in it is
                // deleted, so cleaning one folder would make its project look used.
                open.push_back(path);
            }
        }
    }
    Some(last.days)
}

/// The latest change seen so far. Its functions return `None` for a recent one.
struct Last {
    now: SystemTime,
    days: u32,
}

impl Last {
    fn saw(&mut self, meta: &Metadata) -> Option<()> {
        // A time in the future is an error here, and so counts as recent.
        let age = self.now.duration_since(meta.modified().ok()?).ok()?;
        let days = u32::try_from(age.as_secs() / 86_400).ok()?;
        self.days = self.days.min(days);
        (days >= IDLE_DAYS).then_some(())
    }

    fn git(&mut self, git: &Path) -> Option<()> {
        let git = git_folder(git)?;
        git.join("HEAD").metadata().ok()?;
        self.checkout(&git)?;
        // Other checkouts of this repository can be anywhere, and they often borrow its packages.
        match std::fs::read_dir(git.join("worktrees")) {
            Ok(mut others) => others.try_for_each(|other| self.checkout(&other.ok()?.path())),
            Err(e) => (e.kind() == ErrorKind::NotFound).then_some(()),
        }
    }

    /// Every commit, checkout and `git add` changes one of these files.
    fn checkout(&mut self, git: &Path) -> Option<()> {
        for name in ["HEAD", "index", "logs/HEAD"] {
            match git.join(name).metadata() {
                Ok(meta) => self.saw(&meta)?,
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(_) => return None,
            }
        }
        Some(())
    }

    /// When the packages were installed. What else happens in `node_modules` says little, because
    /// editors and tools keep their caches there.
    fn install(&mut self, modules: &Path, meta: &Metadata) -> Option<()> {
        let written: Vec<_> =
            INSTALLED.iter().filter_map(|name| modules.join(name).symlink_metadata().ok()).collect();
        if written.is_empty() {
            return self.saw(meta);
        }
        written.iter().try_for_each(|meta| self.saw(meta))
    }
}

/// The projects among these that nobody works on, with the days since the last change. `running` is
/// `None` when the running programs can't be checked.
pub(super) fn idle_projects(
    found: &Found,
    running: Option<&Running>,
    cancel: &AtomicBool,
) -> HashMap<PathBuf, u32> {
    let Some(running) = running else { return HashMap::new() };
    let folders = found.modules.iter().chain(&found.web).chain(&found.links);
    let (mut projects, mut used) = (HashSet::new(), HashSet::new());
    for path in folders {
        projects.insert(project_of(path));
        if running.uses(path) {
            used.insert(project_of(path));
        }
    }
    let unused = projects.into_iter().filter(|project| !used.contains(project) && !running.uses(project));
    let mut idle: HashMap<PathBuf, u32> =
        unused.filter_map(|p| Some((p.to_path_buf(), idle_days(p, cancel)?))).collect();
    // A project in use may need the packages of another one that looks old. That one then counts as
    // used too, and so do those it needs itself, until nothing changes any more.
    let links: Vec<(&Path, PathBuf)> =
        found.modules.iter().chain(&found.links).flat_map(|path| links_out(path)).collect();
    loop {
        let before = idle.len();
        for (project, needed) in &links {
            if !idle.contains_key(*project) {
                idle.retain(|other, _| !needed.starts_with(other));
            }
        }
        if idle.len() == before {
            return idle;
        }
    }
}

/// Where this `node_modules` leads out of its project. A worktree may link the whole folder, and
/// `npm link` or `link:../other` link single packages, which then use the `node_modules` of the
/// project they are in.
fn links_out(modules: &Path) -> Vec<(&Path, PathBuf)> {
    let project = project_of(modules);
    let mut ends: Vec<PathBuf> = Vec::new();
    if modules.is_symlink() {
        ends.extend(modules.canonicalize());
    } else {
        let mut open = vec![modules.to_path_buf()];
        while let Some(folder) = open.pop() {
            for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
                let Ok(kind) = entry.file_type() else { continue };
                if kind.is_symlink() {
                    ends.extend(entry.path().canonicalize());
                } else if kind.is_dir() && entry.file_name().as_encoded_bytes().starts_with(b"@") {
                    // Packages with a scope are one folder deeper: @scope/package.
                    open.push(entry.path());
                }
            }
        }
    }
    ends.into_iter().filter(|end| !end.starts_with(project)).map(|end| (project, end)).collect()
}

/// Give everything in this folder, and the folder itself, a time that many days ago.
#[cfg(test)]
pub(super) fn age(path: &Path, days: i64) {
    use rustix::fs::{AtFlags, CWD, Timespec, Timestamps, utimensat};
    if path.symlink_metadata().unwrap().is_dir() {
        std::fs::read_dir(path).unwrap().for_each(|entry| age(&entry.unwrap().path(), days));
    }
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs() as i64;
    let time = Timespec { tv_sec: now - days * 86_400 - 60, tv_nsec: 0 };
    let times = Timestamps { last_access: time, last_modification: time };
    utimensat(CWD, path, &times, AtFlags::SYMLINK_NOFOLLOW).unwrap();
}

#[cfg(test)]
pub(super) fn write(path: &Path, content: impl AsRef<[u8]>) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

/// A repository with an installed and built package that nobody touched for 40 days. Returns its
/// `node_modules`; its `.next` is next to it.
#[cfg(test)]
pub(super) fn fake_web_project(folder: &Path) -> PathBuf {
    let files = [
        ".git/HEAD",
        ".git/logs/HEAD",
        "package.json",
        "package-lock.json",
        "src/pages/index.js",
        "node_modules/.package-lock.json",
        "node_modules/left-pad/index.js",
        ".next/BUILD_ID",
        ".next/cache/webpack",
    ];
    for file in files {
        write(&folder.join(file), "text");
    }
    write(&folder.join(".git/index"), git_index::fake_index(&["package.json", "src/pages/index.js"]));
    age(folder, 40);
    folder.join("node_modules")
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::super::cargo::{fake_project, find};
    use super::*;

    /// A temporary folder, and its path without symlinks.
    fn folder() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().canonicalize().unwrap();
        (dir, path)
    }

    fn days(project: &Path) -> Option<u32> {
        idle_days(project, &AtomicBool::new(false))
    }

    /// The names of the idle projects directly in this folder.
    fn idle(dir: &Path, running: &Running) -> Vec<String> {
        let found = find(&[dir.to_path_buf()], &AtomicBool::new(false));
        let idle = idle_projects(&found, Some(running), &AtomicBool::new(false));
        let mut names: Vec<String> =
            idle.keys().map(|p| p.strip_prefix(dir).unwrap().display().to_string()).collect();
        names.sort();
        names
    }

    #[test]
    fn an_untouched_project_is_idle_for_as_long_as_its_latest_change() {
        let (_keep, dir) = folder();
        fake_web_project(&dir);
        assert_eq!(days(&dir), Some(40));
        age(&dir.join("src/pages/index.js"), 30);
        assert_eq!(days(&dir), Some(30));
        assert_eq!(idle_days(&dir, &AtomicBool::new(true)), None);
        assert_eq!(days(&dir.join("missing")), None);
    }

    #[test]
    fn any_recent_file_makes_a_project_used() {
        let (_keep, dir) = folder();
        let files = [
            "src/pages/index.js",
            "src/deep/er/new.js",
            ".env",
            ".claude/worktrees/task/notes.md",
            ".git/HEAD",
            ".git/index",
            ".git/logs/HEAD",
            // The end of an install, whichever program did it.
            "node_modules/.package-lock.json",
            "node_modules/.modules.yaml",
            "packages/ui/node_modules/.yarn-integrity",
            // Only called like a build folder. The file in it may be the user's own.
            ".nuxt/app-secret",
            "target/notes.md",
        ];
        for file in files {
            fake_web_project(&dir);
            write(&dir.join(file), "text");
            for days_ago in [0, 29, -5] {
                age(&dir.join(file), days_ago);
                assert_eq!(days(&dir), None, "{file}, {days_ago} days ago");
            }
            age(&dir.join(file), 30);
            assert_eq!(days(&dir), Some(30), "{file}");
        }
    }

    #[test]
    fn changes_in_generated_folders_do_not_make_a_project_used() {
        let (_keep, dir) = folder();
        let modules = fake_web_project(&dir);
        write(&modules.join(".cache/eslint/new"), "text");
        write(&modules.join("left-pad/index.js"), "changed");
        write(&dir.join(".next/cache/webpack"), "changed");
        write(&dir.join(".next/server/new.js"), "text");
        fake_project(&dir.join("native"));
        age(&dir.join("native/Cargo.toml"), 35);
        assert_eq!(days(&dir), Some(35));
        // Cleaning them changes the folder around them, which must not count either.
        fs::remove_dir_all(dir.join(".next")).unwrap();
        fs::remove_dir_all(&modules).unwrap();
        assert_eq!(days(&dir), Some(35));
    }

    #[test]
    fn without_a_note_of_the_install_the_time_of_the_folder_counts() {
        let (_keep, dir) = folder();
        let modules = fake_web_project(&dir);
        fs::remove_file(modules.join(".package-lock.json")).unwrap();
        assert_eq!(days(&dir), None);
        age(&modules, 33);
        assert_eq!(days(&dir), Some(33));
    }

    #[test]
    fn what_can_not_be_read_counts_as_used() {
        let (_keep, dir) = folder();
        fake_web_project(&dir);
        fs::remove_file(dir.join(".git/HEAD")).unwrap();
        assert_eq!(days(&dir), None);
        fake_web_project(&dir);
        let locked = dir.join("src/pages");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        // Root can read it all the same.
        let readable = fs::read_dir(&locked).is_ok();
        let result = days(&dir);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(readable || result.is_none());
    }

    #[test]
    fn a_worktree_is_judged_by_its_own_git_files() {
        let (_keep, dir) = folder();
        fake_web_project(&dir.join("main"));
        let tree = dir.join("tree");
        let modules = fake_web_project(&tree);
        fs::remove_dir_all(tree.join(".git")).unwrap();
        let git = dir.join("main/.git/worktrees/tree");
        write(&git.join("HEAD"), "ref: refs/heads/tree");
        write(&git.join("index"), "text");
        write(&tree.join(".git"), "gitdir: ../main/.git/worktrees/tree\n");
        assert_eq!(project_of(&modules), tree);
        for path in [tree.join(".git"), git.clone()] {
            age(&path, 50);
        }
        assert_eq!(days(&tree), Some(40));
        assert_eq!(days(&dir.join("main")), Some(40));
        age(&git.join("index"), 2);
        assert_eq!(days(&tree), None);
        // The repository it belongs to is gone.
        fs::remove_dir_all(&git).unwrap();
        assert_eq!(days(&tree), None);
    }

    #[test]
    fn work_in_a_worktree_elsewhere_keeps_the_main_checkout() {
        let (_keep, dir) = folder();
        fake_web_project(&dir);
        let trees = dir.join(".git/worktrees");
        for name in ["HEAD", "index", "logs/HEAD"] {
            write(&trees.join("old/HEAD"), "ref: refs/heads/old");
            write(&trees.join("task").join(name), "text");
            age(&trees, 35);
            assert_eq!(days(&dir), Some(35), "{name}");
            age(&trees.join("task").join(name), 2);
            assert_eq!(days(&dir), None, "{name}");
            fs::remove_dir_all(&trees).unwrap();
        }
        // The other way round it doesn't count: each of them has its own packages.
        assert_eq!(days(&dir), Some(40));
    }

    #[test]
    fn only_modules_that_an_install_brings_back_are_accepted() {
        let (_keep, dir) = folder();
        let modules = fake_web_project(&dir.join("app"));
        assert!(is_modules_folder(&modules));
        assert!(!is_modules_folder(&dir.join("app/.next")));
        assert!(!is_modules_folder(&dir.join("app/src")));
        // Those of a package belong to the outer folder, whatever is next to them.
        write(&modules.join("left-pad/package.json"), "{}");
        write(&modules.join("left-pad/yarn.lock"), "");
        write(&modules.join("left-pad/node_modules/dep/index.js"), "");
        assert!(!is_modules_folder(&modules.join("left-pad/node_modules")));
        for lock in LOCK_FILES {
            fs::remove_file(dir.join("app/package-lock.json")).unwrap();
            assert!(!is_modules_folder(&modules), "{lock}");
            write(&dir.join("app").join(lock), "");
            assert!(is_modules_folder(&modules), "{lock}");
            fs::rename(dir.join("app").join(lock), dir.join("app/package-lock.json")).unwrap();
        }
        fs::remove_file(dir.join("app/package.json")).unwrap();
        assert!(!is_modules_folder(&modules));
        fake_web_project(&dir.join("app"));
        fs::rename(&modules, dir.join("elsewhere")).unwrap();
        symlink(dir.join("elsewhere"), &modules).unwrap();
        assert!(!is_modules_folder(&modules));
    }

    /// The lock file of pnpm for a workspace with this package.
    fn workspace_lock(package: &str) -> String {
        format!("lockfileVersion: '9.0'\n\nimporters:\n\n  .: {{}}\n\n  {package}:\n    dependencies:\n")
    }

    #[test]
    fn a_lock_file_above_counts_only_when_it_holds_this_package() {
        let (_keep, dir) = folder();
        fake_web_project(&dir);
        let package = dir.join("packages/ui");
        write(&package.join("package.json"), "{}");
        write(&package.join("node_modules/left-pad/index.js"), "");
        let locks = [
            ("pnpm-lock.yaml", workspace_lock("packages/ui"), true),
            ("package-lock.json", r#"{"packages": {"packages/ui": {"version": "1"}}}"#.into(), true),
            ("bun.lock", r#"{"workspaces": {"packages/ui": {"name": "ui"}}}"#.into(), true),
            ("yarn.lock", r#"  resolution: "ui@workspace:packages/ui""#.into(), true),
            // Another package of the workspace, or a project of its own above this one.
            ("pnpm-lock.yaml", workspace_lock("packages/ui-kit"), false),
            ("pnpm-lock.yaml", workspace_lock("old/packages/ui"), false),
            ("package-lock.json", r#"{"packages": {"": {}, "node_modules/ui": {}}}"#.into(), false),
            // Something it needs has the name of the folder.
            ("pnpm-lock.yaml", "\ndependencies:\n  packages/ui:\n    version: 1.0.0\n".into(), false),
            ("package-lock.json", r#"{"dependencies": {"packages/ui": {}}}"#.into(), false),
            // Yarn 1 doesn't say which packages it holds.
            ("yarn.lock", "left-pad@^1.0.0:\n  version \"1.3.0\"\n".into(), false),
        ];
        for (name, text, holds_it) in locks {
            write(&dir.join("package-lock.json"), "{}");
            write(&dir.join(name), &text);
            assert_eq!(has_lock_file(&package.join("node_modules")), holds_it, "{name}: {text}");
            fs::remove_file(dir.join(name)).unwrap();
        }
    }

    #[test]
    fn a_lock_file_counts_up_to_the_top_of_the_repository() {
        let (_keep, dir) = folder();
        fake_web_project(&dir.join("mono"));
        write(&dir.join("mono/pnpm-lock.yaml"), workspace_lock("packages/ui"));
        let package = dir.join("mono/packages/ui/node_modules");
        write(&package.join("left-pad/index.js"), "");
        assert!(!is_modules_folder(&package));
        write(&dir.join("mono/packages/ui/package.json"), "{}");
        assert!(is_modules_folder(&package));
        assert_eq!(project_of(&package), dir.join("mono"));
        // A repository inside another one has to bring its own.
        write(&dir.join("mono/packages/ui/.git/HEAD"), "");
        assert_eq!(project_of(&package), dir.join("mono/packages/ui"));
        assert!(!is_modules_folder(&package));
        // Without a repository nothing says that the folders belong together.
        fs::remove_dir_all(dir.join("mono/packages/ui/.git")).unwrap();
        fs::remove_dir_all(dir.join("mono/.git")).unwrap();
        assert_eq!(project_of(&package), dir.join("mono/packages/ui"));
        assert!(!is_modules_folder(&package));
    }

    #[test]
    fn web_builds_are_recognised_by_what_the_tools_write() {
        let (_keep, dir) = folder();
        write(&dir.join("package.json"), "{}");
        for (name, markers) in [(".next", NEXT), (".nuxt", NUXT)] {
            let build = dir.join(name);
            for marker in markers {
                write(&build.join("app-secret"), "mine");
                assert!(!is_web_build(&build), "{name}");
                write(&build.join(marker), "");
                assert!(is_web_build(&build), "{name}/{marker}");
                fs::remove_dir_all(&build).unwrap();
            }
        }
        write(&dir.join("dist/BUILD_ID"), "");
        assert!(!is_web_build(&dir.join("dist")));
        write(&dir.join("other/.next/BUILD_ID"), "");
        assert!(!is_web_build(&dir.join("other/.next")));
        symlink(dir.join("other/.next"), dir.join(".next")).unwrap();
        assert!(!is_web_build(&dir.join(".next")));
    }

    #[test]
    fn a_web_build_needs_its_source_beside_it() {
        let (_keep, dir) = folder();
        let next = ["app/page.tsx", "app/[lang]/layout.js", "pages/index.jsx", "src/app/page.js"];
        let nuxt = ["app.vue", "app/app.vue", "pages/index.vue", "src/pages/index.vue", "src/app.vue"];
        let cases = [(".next", &next[..]), (".nuxt", &nuxt[..])];
        for (name, sources) in cases {
            for source in sources {
                let project = dir.join("app");
                // What a server gets, with texts that the pages read.
                write(&project.join("server.js"), "");
                write(&project.join("nuxt.config.ts"), "");
                write(&project.join("app/posts/first.mdx"), "");
                write(&project.join("pages/node_modules/left-pad/index.js"), "");
                symlink("..", project.join("pages/loop")).unwrap();
                assert!(!has_source(&project.join(name)), "{name}");
                write(&project.join(source), "");
                assert!(has_source(&project.join(name)), "{name}: {source}");
                fs::remove_dir_all(&project).unwrap();
            }
        }
    }

    #[test]
    fn nothing_can_be_said_about_repositories_of_another_kind() {
        let (_keep, dir) = folder();
        let modules = fake_web_project(&dir.join("app"));
        for kind in &REPOSITORIES[1..] {
            // Beside a .git it is a second view of the same repository.
            fs::create_dir(dir.join("app").join(kind)).unwrap();
            assert!(!is_committed(&modules), "{kind}");
            fs::rename(dir.join("app/.git"), dir.join("git")).unwrap();
            assert!(is_committed(&modules), "{kind}");
            // The nearest one counts.
            fs::rename(dir.join("app").join(kind), dir.join(kind)).unwrap();
            assert!(is_committed(&modules), "{kind}");
            fs::rename(dir.join("git"), dir.join("app/.git")).unwrap();
            assert!(!is_committed(&modules), "{kind}");
            fs::remove_dir(dir.join(kind)).unwrap();
        }
    }

    #[test]
    fn committed_folders_are_noticed() {
        let (_keep, dir) = folder();
        let modules = fake_web_project(&dir);
        assert!(!is_committed(&modules));
        let index = dir.join(".git/index");
        write(&index, git_index::fake_index(&["node_modules/left-pad/index.js", "package.json"]));
        assert!(is_committed(&modules));
        assert!(!is_committed(&dir.join(".next")));
        // A package is listed with the way to it.
        let package = dir.join("packages/ui/node_modules");
        assert!(!is_committed(&package));
        write(&index, git_index::fake_index(&["packages/ui/node_modules/left-pad/index.js"]));
        assert!(is_committed(&package) && !is_committed(&modules));
        // Not a kind of index that can be read here.
        write(&index, "text");
        assert!(is_committed(&modules));
        // There were commits, but the list of their files is gone.
        fs::remove_file(&index).unwrap();
        assert!(is_committed(&modules));
        fs::remove_dir_all(dir.join(".git/logs")).unwrap();
        assert!(!is_committed(&modules));
        fs::remove_dir_all(dir.join(".git")).unwrap();
        assert!(!is_committed(&modules));
    }

    #[test]
    fn committed_folders_are_noticed_in_a_worktree() {
        let (_keep, dir) = folder();
        let main = fake_web_project(&dir.join("main"));
        let modules = fake_web_project(&dir.join("tree"));
        fs::remove_dir_all(dir.join("tree/.git")).unwrap();
        let git = dir.join("main/.git/worktrees/tree");
        write(&git.join("index"), git_index::fake_index(&["node_modules/left-pad/index.js"]));
        for link in ["gitdir: ../main/.git/worktrees/tree\n", &format!("gitdir: {}\n", git.display())] {
            write(&dir.join("tree/.git"), link);
            assert!(is_committed(&modules), "{link}");
            assert!(!is_committed(&dir.join("tree/.next")), "{link}");
        }
        // Each of them has an index of its own.
        assert!(!is_committed(&main));
        write(&dir.join("other/.git"), "not a link");
        assert!(is_committed(&dir.join("other/node_modules")));
    }

    #[test]
    fn work_in_one_package_keeps_the_whole_repository() {
        let (_keep, dir) = folder();
        fake_web_project(&dir.join("mono"));
        fake_web_project(&dir.join("other"));
        write(&dir.join("mono/packages/ui/node_modules/left-pad/index.js"), "");
        write(&dir.join("mono/packages/api/src/main.js"), "");
        age(&dir.join("mono/packages/ui"), 90);
        assert_eq!(idle(&dir, &Running::default()), ["other"]);
        age(&dir.join("mono/packages"), 90);
        assert_eq!(idle(&dir, &Running::default()), ["mono", "other"]);
        assert!(idle_projects(&Found::default(), None, &AtomicBool::new(false)).is_empty());
    }

    #[test]
    fn a_repository_inside_another_one_is_judged_alone() {
        let (_keep, dir) = folder();
        fake_web_project(&dir.join("outer"));
        fake_web_project(&dir.join("outer/inner"));
        write(&dir.join("outer/src/new.js"), "");
        assert_eq!(idle(&dir, &Running::default()), ["outer/inner"]);
        // The other way round, the change is also one in the outer repository.
        age(&dir.join("outer/src/new.js"), 40);
        age(&dir.join("outer/inner/.git/index"), 1);
        assert_eq!(idle(&dir, &Running::default()), [] as [&str; 0]);
    }

    #[test]
    fn using_one_folder_of_a_project_keeps_all_of_it() {
        let (_keep, dir) = folder();
        let dev = dir.join("Dev");
        fake_web_project(&dev.join("mono"));
        fake_web_project(&dev.join("other"));
        let package = dev.join("mono/packages/ui/node_modules");
        write(&package.join("left-pad/index.js"), "");
        age(&dev.join("mono/packages"), 40);
        assert_eq!(idle(&dev, &Running::default()), ["mono", "other"]);
        // Somebody works in a checkout that borrows the packages. It is in a place that isn't
        // searched for projects.
        fs::create_dir(dir.join("tree")).unwrap();
        symlink(&package, dir.join("tree/node_modules")).unwrap();
        let running = Running::default().working_in(HashSet::from([dir.join("tree")]));
        assert_eq!(idle(&dev, &running), ["other"]);
    }

    #[test]
    fn projects_that_a_used_project_links_to_are_used_too() {
        let (_keep, dir) = folder();
        for name in ["app", "library", "base", "tree", "main", "old", "alone"] {
            fake_web_project(&dir.join(name));
        }
        // npm link and link:../library, the second one with a scope.
        symlink(dir.join("library"), dir.join("app/node_modules/library")).unwrap();
        fs::create_dir(dir.join("library/node_modules/@team")).unwrap();
        symlink("../../../base", dir.join("library/node_modules/@team/base")).unwrap();
        // A worktree that borrows the packages of the main checkout.
        fs::remove_dir_all(dir.join("tree/node_modules")).unwrap();
        symlink("../main/node_modules", dir.join("tree/node_modules")).unwrap();
        age(&dir.join("tree/node_modules"), 40);
        // Both ends are old.
        symlink(dir.join("alone"), dir.join("old/node_modules/alone")).unwrap();
        let everything = ["alone", "app", "base", "library", "main", "old", "tree"];
        assert_eq!(idle(&dir, &Running::default()), everything);
        write(&dir.join("app/src/new.js"), "");
        write(&dir.join("tree/src/new.js"), "");
        assert_eq!(idle(&dir, &Running::default()), ["alone", "old"]);
    }
}
