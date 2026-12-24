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
use std::time::SystemTime;

use super::cargo::{Found, is_build_folder};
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

/// Next.js: every build leaves the first one, the development server the second one, since version
/// 16 in a folder of its own.
const NEXT: [&str; 3] = ["BUILD_ID", "build-manifest.json", "dev/build-manifest.json"];
/// Nuxt 3 and later write the first two, Nuxt 2 the last one.
const NUXT: [&str; 3] = ["nuxt.json", "nuxt.d.ts", "components/nuxt-child.js"];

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

fn is_beside_package(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|m| m.is_dir()) && path.with_file_name("package.json").is_file()
}

/// Next to the folder, or above it in the same project: the packages of a monorepo share one.
fn has_lock_file(path: &Path) -> bool {
    let project = project_of(path);
    let mut folders = path.ancestors().skip(1).take_while(|p| p.starts_with(project));
    folders.any(|p| LOCK_FILES.iter().any(|name| p.join(name).is_file()))
}

/// The project that one of these folders belongs to: the repository around it, or the folder with
/// the `package.json` when there is none. A repository and not a package, because a package that
/// looks old is still needed by the rest.
pub(super) fn project_of(path: &Path) -> &Path {
    let package = path.parent().unwrap_or(path);
    package.ancestors().find(|p| exists(&p.join(".git"))).unwrap_or(package)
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
        return false;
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

    /// Every commit, checkout and `git add` changes one of these files.
    fn git(&mut self, git: &Path) -> Option<()> {
        let git = git_folder(git)?;
        self.saw(&git.join("HEAD").metadata().ok()?)?;
        for name in ["index", "logs/HEAD"] {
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
    let projects: HashSet<&Path> = folders.map(|path| project_of(path)).collect();
    let unused = projects.into_iter().filter(|project| !running.uses(project));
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
        age(&git.join("index"), 2);
        assert_eq!(days(&tree), None);
        assert_eq!(days(&dir.join("main")), Some(40));
        // The repository it belongs to is gone.
        fs::remove_dir_all(&git).unwrap();
        assert_eq!(days(&tree), None);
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

    #[test]
    fn a_lock_file_counts_up_to_the_top_of_the_repository() {
        let (_keep, dir) = folder();
        fake_web_project(&dir.join("mono"));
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
