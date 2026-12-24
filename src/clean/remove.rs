//! The only code in sehatop that deletes folders.
//!
//! `refusal` decides and never changes anything. `remove` asks it twice around opening the folder,
//! then deletes through the open folder, so a path that changes meaning in between can't lead
//! somewhere else.

use std::os::fd::{AsRawFd, OwnedFd};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use rustix::fs::{Mode, OFlags};

use super::cargo::{MARKERS, is_build_folder, is_skipped};
use super::node::{
    REPOSITORIES, has_source, idle_days, installed_at, is_changed, is_committed, is_marker,
    is_modules_folder, is_web_build, project_of,
};
use super::scan::Places;
use super::usage::{Running, lock_builds, mounted_inside};
use crate::lang::Lang;
use crate::util;

/// More folders inside each other than any real project has. Deleting goes into each of them from
/// the one above, and thousands of them would use up the memory for that.
const DEEPEST: usize = 200;

/// Why a folder stays.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Refusal {
    /// Never something to delete, whatever is there.
    Unsafe,
    /// Deleted by somebody else already, which is fine.
    Gone,
    /// A symlink, or behind one: the real folder is somewhere else.
    Elsewhere,
    /// Not, or no longer, the kind of folder this item cleans.
    Changed,
    /// Another disk or folder is mounted in it, and deleting would empty that too.
    Mounted,
    /// A repository is in it, which may hold work that is nowhere else.
    Repository,
    /// Somebody changed a package in it, and an install brings back the original.
    Edited,
    /// More than `DEEPEST` folders inside each other.
    TooDeep,
    /// Somebody worked on its project in the last 30 days, or that can't be found out.
    Recent,
    InUse,
    /// The running programs could not be checked.
    Unknown,
}

#[derive(Debug)]
pub(super) enum Trouble {
    Refused(Refusal),
    Failed(std::io::Error),
}

impl From<Refusal> for Trouble {
    fn from(refusal: Refusal) -> Self {
        Trouble::Refused(refusal)
    }
}

impl From<std::io::Error> for Trouble {
    fn from(error: std::io::Error) -> Self {
        Trouble::Failed(error)
    }
}

/// The home folder without symlinks, or `None` when `$HOME` is missing, empty, relative, `/` or
/// not there. Without it nothing can be protected from deletion, so nothing is offered then.
pub(super) fn known_home() -> Option<PathBuf> {
    util::home().canonicalize().ok().filter(|home| home.parent().is_some())
}

/// Why the item `key` must not delete `path`, or `None`. Only looks, never changes anything, and
/// doesn't check for running programs.
pub(super) fn refusal(key: &str, path: &Path, places: &Places) -> Option<Refusal> {
    wrong_folder(key, path, places).or_else(|| {
        let recent = needs_idle(key) && idle_days(project_of(path), &AtomicBool::new(false)).is_none();
        recent.then_some(Refusal::Recent)
    })
}

/// Items that are only cleaned in projects nobody works on.
pub(super) fn needs_idle(key: &str) -> bool {
    matches!(key, "node" | "web")
}

/// The same without asking when somebody last worked on the project, which takes a while.
pub(super) fn wrong_folder(key: &str, path: &Path, places: &Places) -> Option<Refusal> {
    let home = &places.home;
    if is_unsafe(path, home) {
        return Some(Refusal::Unsafe);
    }
    if matches!(path.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound) {
        return Some(Refusal::Gone);
    }
    // The scan only offers paths without symlinks. If one leads through a symlink now, a folder
    // was replaced since.
    if !path.canonicalize().is_ok_and(|real| real == path) {
        return Some(Refusal::Elsewhere);
    }
    // Everything that may be deleted is named here. An unknown item deletes nothing.
    let expected = match key {
        "rust" => is_build_folder(path),
        "thumbnails" => {
            path.is_dir() && home.join(".cache").canonicalize().is_ok_and(|c| c.join("thumbnails") == path)
        }
        "node" => is_searched(path, places) && is_modules_folder(path) && !is_committed(path),
        "web" => is_searched(path, places) && is_web_build(path) && has_source(path) && !is_committed(path),
        _ => false,
    };
    if !expected {
        return Some(Refusal::Changed);
    }
    match std::fs::read("/proc/self/mountinfo") {
        Ok(mounts) if !mounted_inside(&mounts, path) => None,
        Ok(_) => Some(Refusal::Mounted),
        Err(_) => Some(Refusal::Unknown),
    }
}

/// The same for what is deeper in the folder. Reads all of it, so it is asked last.
pub(super) fn wrong_inside(key: &str, path: &Path, cancel: &AtomicBool) -> Option<Refusal> {
    let installed = if key == "node" { installed_at(path) } else { None };
    let mut open = vec![(path.to_path_buf(), 1, installed)];
    while let Some((folder, depth, installed)) = open.pop() {
        if depth > DEEPEST {
            return Some(Refusal::TooDeep);
        }
        let entries = match std::fs::read_dir(&folder) {
            Err(e) if e.kind() == std::io::ErrorKind::InvalidFilename => return Some(Refusal::TooDeep),
            // What can't be read can't be deleted either.
            entries => entries.into_iter().flatten().flatten(),
        };
        for entry in entries {
            if cancel.load(Ordering::Relaxed) {
                return Some(Refusal::Unknown);
            }
            // People clone a package into `node_modules` to work on it. In `target` it is different:
            // there the build scripts of some packages download repositories.
            let name = entry.file_name();
            if needs_idle(key) && REPOSITORIES.iter().any(|top| name == *top) {
                return Some(Refusal::Repository);
            }
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                // Tools keep what they made themselves in folders with a dot. pnpm and npm (with
                // linked packages) have a folder like that for the packages.
                let is_package =
                    !name.as_encoded_bytes().starts_with(b".") || name == ".pnpm" || name == ".store";
                open.push((entry.path(), depth + 1, installed.filter(|_| is_package)));
            } else if installed.is_some_and(|time| is_changed(&entry.path(), time)) {
                return Some(Refusal::Edited);
            }
        }
    }
    None
}

/// Paths that are wrong by their text alone.
fn is_unsafe(path: &Path, home: &Path) -> bool {
    !path.is_absolute()
        || path.components().any(|c| c == Component::ParentDir)
        // `/` itself is the first component. Two below it, such as /home/someone or /usr/lib, are
        // still whole homes and systems.
        || path.components().count() - 1 < 3
        // `/`, the home folder and everything above it.
        || home.starts_with(path)
}

/// Does the search for projects come to this folder? Editors and tools keep packages of their own in
/// hidden folders such as ~/.vscode and ~/.nvm, and nothing there may go.
fn is_searched(path: &Path, places: &Places) -> bool {
    let Some(project) = path.parent() else { return false };
    let reached =
        |from: &Path| project.strip_prefix(from).is_ok_and(|way| way.iter().all(|name| !is_skipped(name)));
    let mut roots = places.roots.iter().filter_map(|root| root.canonicalize().ok());
    roots.any(|root| reached(&root)) && (!path.starts_with(&places.home) || reached(&places.home))
}

/// A folder that is kept open. Its `path` leads to this very folder, also when a name above it is
/// replaced by a symlink.
struct OpenFolder(OwnedFd);

impl OpenFolder {
    fn open(path: &Path) -> std::io::Result<OpenFolder> {
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        Ok(OpenFolder(rustix::fs::open(path, flags, Mode::empty())?))
    }

    fn path(&self) -> PathBuf {
        PathBuf::from(format!("/proc/self/fd/{}", self.0.as_raw_fd()))
    }

    /// Does the kernel say that the open folder is at this path right now?
    fn is_at(&self, path: &Path) -> bool {
        std::fs::read_link(self.path()).is_ok_and(|real| real == path)
    }
}

/// Delete one folder after checking everything again.
pub(super) fn remove(key: &str, path: &Path, places: &Places) -> Result<(), Trouble> {
    match refusal(key, path, places) {
        Some(Refusal::Gone) => return Ok(()),
        Some(refusal) => return Err(refusal.into()),
        None => {}
    }
    let folder = OpenFolder::open(path)?;
    // Checked again now that it is open: the open folder was at this path before and after, so it
    // is the one that was checked, and from here on only the open folder is used.
    if refusal(key, path, places).is_some() || !folder.is_at(path) {
        return Err(Refusal::Changed.into());
    }
    if let Some(refusal) = wrong_inside(key, &folder.path(), &AtomicBool::new(false)) {
        return Err(refusal.into());
    }
    let running = Running::now(&places.home).ok_or(Refusal::Unknown)?;
    // A development server works in the project, not in `node_modules`.
    if running.uses(path) || (needs_idle(key) && running.uses(project_of(path))) {
        return Err(Refusal::InUse.into());
    }
    let _locks = lock_builds(&folder.path()).ok_or(Refusal::InUse)?;
    empty(&folder.path())?;
    // Only removes an empty folder, so it can't do harm even if the path was replaced meanwhile.
    Ok(std::fs::remove_dir(path)?)
}

/// Delete what is in the folder, and go on when something can't be deleted. The files that show what
/// kind of folder it is go last: after a failure or an interruption, the next scan still recognises
/// what is left.
fn empty(folder: &Path) -> std::io::Result<()> {
    let entries = std::fs::read_dir(folder)?.collect::<std::io::Result<Vec<_>>>()?;
    let (markers, rest): (Vec<_>, Vec<_>) = entries
        .into_iter()
        .partition(|e| MARKERS.iter().any(|m| e.file_name() == *m) || is_marker(&e.file_name()));
    let mut result = Ok(());
    for entry in &rest {
        result = result.and(delete(entry));
    }
    result?;
    markers.iter().try_for_each(delete)
}

/// Neither way follows symlinks: a link is deleted, never what it points to.
fn delete(entry: &std::fs::DirEntry) -> std::io::Result<()> {
    if entry.file_type()?.is_dir() {
        std::fs::remove_dir_all(entry.path())
    } else {
        std::fs::remove_file(entry.path())
    }
}

/// Delete these folders one after another. A problem with one doesn't stop the others; the first
/// one is returned as a sentence.
pub(super) fn remove_all(key: &str, paths: &[PathBuf], lang: Lang) -> Result<(), String> {
    let Some(places) = Places::here() else {
        return Err(lang
            .t(
                "Your home folder could not be found, so nothing was deleted",
                "Folder home kamu tidak ditemukan, jadi tidak ada yang dihapus",
            )
            .to_string());
    };
    let mut result = Ok(());
    for path in paths {
        result = result.and(remove(key, path, &places).map_err(|trouble| trouble.sentence(path, lang)));
    }
    result
}

impl Trouble {
    /// The reason comes first, so it can still be read when a long path is cut off.
    fn sentence(&self, path: &Path, lang: Lang) -> String {
        let reason = match self {
            Trouble::Refused(refusal) => refusal.reason(lang).to_string(),
            Trouble::Failed(e) if e.kind() == std::io::ErrorKind::PermissionDenied => lang
                .t("No permission to delete some files", "Tidak ada izin menghapus sebagian file")
                .to_string(),
            Trouble::Failed(e) => {
                lang.t(format!("Not everything was deleted ({e})"), format!("Belum terhapus semua ({e})"))
            }
        };
        format!("{reason}: {}", util::tilde(path))
    }
}

impl Refusal {
    fn reason(self, lang: Lang) -> &'static str {
        match self {
            Refusal::Unsafe => lang.t("Not safe to delete, left alone", "Tidak aman dihapus, dibiarkan"),
            Refusal::Gone => lang.t("Already gone", "Sudah tidak ada"),
            Refusal::Elsewhere => lang
                .t("Now a link to another folder, left alone", "Sekarang tautan ke folder lain, dibiarkan"),
            Refusal::Changed => {
                lang.t("Changed since it was measured, left alone", "Sudah berubah sejak dihitung, dibiarkan")
            }
            Refusal::Mounted => {
                lang.t("Another disk is mounted in it, left alone", "Ada disk lain di dalamnya, dibiarkan")
            }
            Refusal::Repository => {
                lang.t("There is a repository in it, left alone", "Ada repositori di dalamnya, dibiarkan")
            }
            Refusal::Edited => lang.t(
                "Somebody changed a package in it, left alone",
                "Ada paket yang diubah sendiri di dalamnya, dibiarkan",
            ),
            Refusal::TooDeep => lang.t(
                "Too many folders inside each other, left alone",
                "Terlalu banyak folder bertingkat, dibiarkan",
            ),
            Refusal::Recent => {
                lang.t("Its project was used recently, left alone", "Proyeknya baru saja dipakai, dibiarkan")
            }
            Refusal::InUse => lang.t(
                "A program is using it. Close it, then tick this again",
                "Sedang dipakai program lain. Tutup dulu, lalu centang lagi",
            ),
            Refusal::Unknown => lang.t(
                "Running programs could not be checked, left alone",
                "Program yang berjalan tidak bisa dicek, dibiarkan",
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs::{self, File};
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::process::Command;
    use std::time::Duration;

    use super::super::cargo::fake_project;
    use super::super::git_index::fake_index;
    use super::super::node::{age, fake_web_project, write};
    use super::*;

    fn places(home: &Path, root: &Path) -> Places {
        Places { home: home.into(), roots: vec![root.into()], flatpak: "/missing".into() }
    }

    /// A temporary folder with a home inside, both without symlinks in their paths. Projects are
    /// searched in all of it.
    fn folder() -> (tempfile::TempDir, PathBuf, Places) {
        let keep = tempfile::tempdir().unwrap();
        let dir = keep.path().canonicalize().unwrap();
        let home = dir.join("home/someone");
        fs::create_dir_all(&home).unwrap();
        let places = places(&home, &dir);
        (keep, dir, places)
    }

    #[test]
    fn dangerous_paths_are_refused_by_their_text() {
        let home = Path::new("/home/someone");
        let paths = [
            "",
            "target",
            "./target",
            "~/app/target",
            "/",
            "//",
            "/home",
            "/home/someone",
            "/home/someone/",
            "/usr/lib",
            "/srv/target",
            "/home/someone/app/../target",
            "/home/someone/app/target/..",
            "/home/someone/../../etc/x/y",
        ];
        let everywhere = places(home, Path::new("/"));
        for path in paths {
            for key in ["rust", "node", "web", "thumbnails", "other"] {
                assert_eq!(refusal(key, Path::new(path), &everywhere), Some(Refusal::Unsafe), "{path}");
            }
        }
        // A home that is deep in the tree protects all its parents, however long they are.
        let deep = Path::new("/data/users/team/someone");
        assert!(is_unsafe(Path::new("/data/users/team"), deep));
        assert!(!is_unsafe(Path::new("/data/users/team/someone/app/target"), deep));
        assert!(!is_unsafe(Path::new("/home/someone/target"), home));
    }

    #[test]
    fn only_real_build_folders_are_accepted_for_rust() {
        let (_keep, dir, places) = folder();
        let target = fake_project(&dir.join("app"));
        assert_eq!(refusal("rust", &target, &places), None);
        assert_eq!(refusal("rust", &dir.join("app"), &places), Some(Refusal::Changed));
        assert_eq!(refusal("rust", &target.join("debug"), &places), Some(Refusal::Changed));
        for key in ["node", "web", "thumbnails"] {
            assert_eq!(refusal(key, &target, &places), Some(Refusal::Changed), "{key}");
        }
        assert_eq!(refusal("unknown", &target, &places), Some(Refusal::Changed));
        assert_eq!(refusal("rust", &dir.join("other/target"), &places), Some(Refusal::Gone));
        fs::remove_file(dir.join("app/Cargo.toml")).unwrap();
        assert_eq!(refusal("rust", &target, &places), Some(Refusal::Changed));
    }

    #[test]
    fn symlinks_are_refused_wherever_they_are_in_the_path() {
        let (_keep, dir, places) = folder();
        let shared = fake_project(&dir.join("main"));
        fs::create_dir(dir.join("worktree")).unwrap();
        fs::write(dir.join("worktree/Cargo.toml"), "[package]").unwrap();
        symlink(&shared, dir.join("worktree/target")).unwrap();
        symlink(dir.join("main"), dir.join("link")).unwrap();
        for path in ["worktree/target", "link/target"] {
            assert_eq!(refusal("rust", &dir.join(path), &places), Some(Refusal::Elsewhere), "{path}");
        }
    }

    #[test]
    fn only_the_thumbnail_folder_itself_is_accepted_for_thumbnails() {
        let (_keep, dir, places) = folder();
        let thumbnails = places.home.join(".cache/thumbnails");
        fs::create_dir_all(&thumbnails).unwrap();
        assert_eq!(refusal("thumbnails", &thumbnails, &places), None);
        assert_eq!(refusal("rust", &thumbnails, &places), Some(Refusal::Changed));
        assert_eq!(refusal("thumbnails", &places.home.join(".cache"), &places), Some(Refusal::Changed));
        let other = dir.join("other/.cache/thumbnails");
        fs::create_dir_all(&other).unwrap();
        assert_eq!(refusal("thumbnails", &other, &places), Some(Refusal::Changed));
        fs::remove_dir(&thumbnails).unwrap();
        symlink(&other, &thumbnails).unwrap();
        assert_eq!(refusal("thumbnails", &thumbnails, &places), Some(Refusal::Elsewhere));
    }

    #[test]
    fn mounts_are_found_in_the_folder_only() {
        let mounts = b"29 37 0:26 / /sys rw,nosuid shared:7 - sysfs sysfs rw\n\
                      37 1 259:3 / / rw,noatime shared:1 - ext4 /dev/nvme0n1p3 rw\n\
                      90 37 259:3 /data /srv/my\\040app/target/data rw shared:1 - ext4 /dev/sda1 rw\n\
                      broken line";
        assert!(mounted_inside(mounts, Path::new("/srv/my app/target")));
        assert!(mounted_inside(mounts, Path::new("/srv/my app/target/data")));
        assert!(!mounted_inside(mounts, Path::new("/srv/my app/target/data/deeper")));
        assert!(!mounted_inside(mounts, Path::new("/srv/other/target")));
        assert!(!mounted_inside(b"", Path::new("/srv/other/target")));
    }

    #[test]
    fn an_open_folder_notices_that_its_path_leads_elsewhere() {
        let (_keep, dir, _) = folder();
        let target = fake_project(&dir.join("app"));
        let other = fake_project(&dir.join("other"));
        let open = OpenFolder::open(&target).unwrap();
        assert!(open.is_at(&target));
        fs::rename(dir.join("app"), dir.join("moved")).unwrap();
        symlink(dir.join("other"), dir.join("app")).unwrap();
        assert!(!open.is_at(&target));
        // What is deleted through the open folder is still the folder that was opened.
        empty(&open.path()).unwrap();
        assert!(other.join("debug/deps/app").exists());
        assert_eq!(fs::read_dir(dir.join("moved/target")).unwrap().count(), 0);
        // A symlink can't be opened at all.
        symlink(&other, dir.join("link")).unwrap();
        assert!(OpenFolder::open(&dir.join("link")).is_err());
    }

    #[test]
    fn deleting_keeps_the_project_and_what_links_point_to() {
        let (_keep, dir, places) = folder();
        let target = fake_project(&dir.join("app"));
        fs::create_dir(dir.join("precious")).unwrap();
        fs::write(dir.join("precious/file"), "keep me").unwrap();
        symlink(dir.join("precious"), target.join("folder-link")).unwrap();
        symlink(dir.join("precious/file"), target.join("debug/file-link")).unwrap();
        remove("rust", &target, &places).unwrap();
        assert!(!target.exists());
        assert!(dir.join("app/Cargo.toml").exists());
        assert_eq!(fs::read_to_string(dir.join("precious/file")).unwrap(), "keep me");
        // A second time there is nothing left to do, and that is no error.
        remove("rust", &target, &places).unwrap();
    }

    #[test]
    fn a_folder_that_came_into_use_after_the_scan_stays() {
        let (_keep, dir, places) = folder();
        let target = fake_project(&dir.join("app"));
        let mut editor = Command::new("sleep").arg("60").current_dir(dir.join("app")).spawn().unwrap();
        let result = remove("rust", &target, &places);
        editor.kill().unwrap();
        editor.wait().unwrap();
        assert!(matches!(result, Err(Trouble::Refused(Refusal::InUse))), "{result:?}");
        assert!(target.join("debug/deps/app").exists());
        remove("rust", &target, &places).unwrap();
        assert!(!target.exists());
    }

    #[test]
    fn one_refused_folder_does_not_stop_the_others() {
        let (_keep, dir, _) = folder();
        let first = fake_project(&dir.join("first"));
        fs::remove_file(dir.join("first/Cargo.toml")).unwrap();
        let second = fake_project(&dir.join("second"));
        let paths = [first.clone(), PathBuf::from("relative/target"), second.clone()];
        let error = remove_all("rust", &paths, Lang::En).unwrap_err();
        assert!(error.starts_with("Changed since it was measured"), "{error}");
        assert!(first.join("debug/deps/app").exists());
        assert!(!second.exists());
    }

    #[test]
    fn only_folders_of_untouched_projects_are_accepted_for_node_and_web() {
        let (_keep, dir, places) = folder();
        let modules = fake_web_project(&dir.join("app"));
        let build = dir.join("app/.next");
        assert_eq!(refusal("node", &modules, &places), None);
        assert_eq!(refusal("web", &build, &places), None);
        for (key, path) in [("web", &modules), ("node", &build), ("rust", &modules), ("rust", &build)] {
            assert_eq!(refusal(key, path, &places), Some(Refusal::Changed), "{key}");
        }
        assert_eq!(refusal("node", &dir.join("app/src"), &places), Some(Refusal::Changed));
        assert_eq!(refusal("node", &dir.join("gone/node_modules"), &places), Some(Refusal::Gone));
        write(&dir.join(".git/HEAD"), "");
        write(&dir.join("app/.git/index"), fake_index(&["node_modules/left-pad/index.js"]));
        age(&dir.join("app/.git"), 40);
        assert_eq!(refusal("node", &modules, &places), Some(Refusal::Changed));
        assert_eq!(refusal("web", &build, &places), None);
    }

    #[test]
    fn packages_outside_the_searched_places_are_never_accepted() {
        let (_keep, dir, mut places) = folder();
        let home = places.home.clone();
        let modules = |project: &str| fake_web_project(&home.join(project));
        places.roots = vec![home.join("Dev"), home.join("link")];
        fs::create_dir_all(dir.join("disk")).unwrap();
        symlink(dir.join("disk"), home.join("link")).unwrap();
        assert_eq!(refusal("node", &modules("Dev/app"), &places), None);
        assert_eq!(refusal("node", &fake_web_project(&dir.join("disk/app")), &places), None);
        let others =
            ["Apps/tool", ".vscode/extensions/x", ".nvm/lib", "Dev/.cache/x", "Dev/vendor/x", "Dev/dist"];
        for other in others {
            assert_eq!(refusal("node", &modules(other), &places), Some(Refusal::Changed), "{other}");
        }
        // Not even when somebody asks for a search in there.
        places.roots = vec![home.join(".nvm"), home.join(".vscode/extensions")];
        for hidden in [".nvm/lib", ".vscode/extensions/x"] {
            assert_eq!(refusal("node", &modules(hidden), &places), Some(Refusal::Changed), "{hidden}");
        }
    }

    #[test]
    fn a_project_that_was_touched_after_the_scan_keeps_its_folders() {
        let (_keep, dir, places) = folder();
        let modules = fake_web_project(&dir.join("app"));
        assert_eq!(refusal("node", &modules, &places), None);
        write(&dir.join("app/src/pages/index.js"), "changed");
        for (key, path) in [("node", modules.clone()), ("web", dir.join("app/.next"))] {
            let result = remove(key, &path, &places);
            assert!(matches!(result, Err(Trouble::Refused(Refusal::Recent))), "{result:?}");
        }
        assert!(modules.join("left-pad/index.js").exists());
        assert!(dir.join("app/.next/BUILD_ID").exists());
    }

    #[test]
    fn a_repository_inside_the_packages_keeps_them() {
        let (_keep, dir, places) = folder();
        let modules = fake_web_project(&dir.join("app"));
        let tops = [
            "my-library/.git/HEAD",
            "@team/library/.git",
            ".pnpm/library@1.0.0/node_modules/library/.git/HEAD",
            "my-library/.hg/hgrc",
        ];
        for top in tops {
            write(&modules.join(top), "text");
            age(&modules, 40);
            let result = remove("node", &modules, &places);
            assert!(matches!(result, Err(Trouble::Refused(Refusal::Repository))), "{top}: {result:?}");
            assert!(modules.join(top).exists() && modules.join("left-pad/index.js").exists(), "{top}");
            fs::remove_dir_all(modules.join(Path::new(top).iter().next().unwrap())).unwrap();
        }
        // The kind of file that every package has.
        write(&modules.join("left-pad/.gitignore"), "text");
        age(&modules, 40);
        remove("node", &modules, &places).unwrap();
        // Build scripts of Rust download repositories into this folder.
        let target = fake_project(&dir.join("rust"));
        write(&target.join("debug/build/zlib/out/zlib/.git/HEAD"), "text");
        remove("rust", &target, &places).unwrap();
        assert!(!modules.exists() && !target.exists());
    }

    #[test]
    fn a_package_that_was_changed_by_hand_stays() {
        let (_keep, dir, places) = folder();
        let modules = fake_web_project(&dir.join("app"));
        age(&modules, 60);
        let note = modules.join(".package-lock.json").metadata().unwrap().modified().unwrap();
        let write_after = |file: &str, seconds| {
            write(&modules.join(file), "text");
            let file = File::options().write(true).open(modules.join(file)).unwrap();
            file.set_modified(note + Duration::from_secs(seconds)).unwrap();
        };
        let packages = [
            "left-pad/index.js",
            "own/a.ts",
            "@team/ui/button.svelte",
            "left-pad/style.css",
            "left-pad/package.json",
            ".pnpm/left-pad@1.3.0/node_modules/left-pad/lib/a.mjs",
            ".store/left-pad@1.3.0-abc/node_modules/left-pad/index.d.cts",
        ];
        for file in packages {
            write_after(file, 6 * 60);
            let result = remove("node", &modules, &places);
            assert!(matches!(result, Err(Trouble::Refused(Refusal::Edited))), "{file}: {result:?}");
            fs::remove_file(modules.join(file)).unwrap();
        }
        // The last steps of the install.
        write_after("left-pad/index.js", 4 * 60);
        // What tools leave there while they run.
        for file in [
            ".vite/deps/vue.js",
            ".cache/babel/a.js",
            "left-pad/build/app.o",
            ".prisma/client/index.js",
            ".pnpm-workspace-state-v1.json",
            "left-pad/.notes.json",
        ] {
            write_after(file, 60 * 60);
        }
        remove("node", &modules, &places).unwrap();
        assert!(!modules.exists());
    }

    #[test]
    fn a_web_build_without_its_source_stays() {
        let (_keep, dir, places) = folder();
        fake_web_project(&dir.join("app"));
        let build = dir.join("app/.next");
        assert_eq!(refusal("web", &build, &places), None);
        fs::remove_dir_all(dir.join("app/src")).unwrap();
        assert_eq!(refusal("web", &build, &places), Some(Refusal::Changed));
    }

    #[test]
    fn folders_that_are_too_deep_are_not_touched() {
        let (_keep, dir, places) = folder();
        let target = fake_project(&dir.join("app"));
        let nested = |levels: usize| target.join(vec!["d"; levels].join("/"));
        fs::create_dir_all(nested(DEEPEST)).unwrap();
        let result = remove("rust", &target, &places);
        assert!(matches!(result, Err(Trouble::Refused(Refusal::TooDeep))), "{result:?}");
        assert!(target.join("debug/deps/app").exists());
        fs::remove_dir(nested(DEEPEST)).unwrap();
        remove("rust", &target, &places).unwrap();
        assert!(!target.exists());
        // Long names make a path that can't be read to its end.
        fake_project(&dir.join("app"));
        let mut folder = File::open(&target).unwrap();
        for _ in 0..20 {
            let name = "n".repeat(250);
            rustix::fs::mkdirat(&folder, &name, Mode::RWXU).unwrap();
            folder = rustix::fs::openat(&folder, &name, OFlags::RDONLY, Mode::empty()).unwrap().into();
        }
        let result = remove("rust", &target, &places);
        assert!(matches!(result, Err(Trouble::Refused(Refusal::TooDeep))), "{result:?}");
    }

    #[test]
    fn packages_that_became_a_symlink_after_the_scan_stay() {
        let (_keep, dir, places) = folder();
        let modules = fake_web_project(&dir.join("app"));
        let other = fake_web_project(&dir.join("other"));
        assert_eq!(refusal("node", &modules, &places), None);
        fs::remove_dir_all(&modules).unwrap();
        symlink(&other, &modules).unwrap();
        let result = remove("node", &modules, &places);
        assert!(matches!(result, Err(Trouble::Refused(Refusal::Elsewhere))), "{result:?}");
        // The same when the whole project was replaced.
        fs::rename(dir.join("app"), dir.join("moved")).unwrap();
        symlink(dir.join("other"), dir.join("app")).unwrap();
        let result = remove("node", &modules, &places);
        assert!(matches!(result, Err(Trouble::Refused(Refusal::Elsewhere))), "{result:?}");
        assert!(other.join("left-pad/index.js").exists());
    }

    #[test]
    fn a_server_that_works_in_the_project_keeps_its_packages() {
        let (_keep, dir, places) = folder();
        let modules = fake_web_project(&dir.join("app"));
        let mut server = Command::new("sleep").arg("60").current_dir(dir.join("app/src")).spawn().unwrap();
        let result = remove("node", &modules, &places);
        server.kill().unwrap();
        server.wait().unwrap();
        assert!(matches!(result, Err(Trouble::Refused(Refusal::InUse))), "{result:?}");
        assert!(modules.join("left-pad/index.js").exists());
    }

    #[test]
    fn all_folders_of_a_project_can_go_one_after_another() {
        let (_keep, dir, places) = folder();
        let modules = fake_web_project(&dir.join("app"));
        let package = dir.join("app/packages/ui");
        write(&package.join("package.json"), "{}");
        write(&package.join("node_modules/left-pad/index.js"), "");
        write(&dir.join("app/package-lock.json"), r#"{"packages": {"packages/ui": {}}}"#);
        age(&dir.join("app/package-lock.json"), 40);
        // pnpm links the packages of a workspace to each other.
        symlink(&package, modules.join("ui")).unwrap();
        age(&package, 40);
        for (key, path) in
            [("node", modules), ("web", dir.join("app/.next")), ("node", package.join("node_modules"))]
        {
            remove(key, &path, &places).unwrap();
            assert!(!path.exists());
        }
        for kept in ["package.json", "package-lock.json", "src/pages/index.js", ".git/HEAD"] {
            assert!(dir.join("app").join(kept).exists(), "{kept}");
        }
        assert!(package.join("package.json").exists());
    }

    #[test]
    fn the_message_about_permissions_is_true_for_own_files_too() {
        let trouble = Trouble::Failed(std::io::ErrorKind::PermissionDenied.into());
        for (lang, start) in [(Lang::En, "No permission to delete"), (Lang::Id, "Tidak ada izin menghapus")] {
            let sentence = trouble.sentence(Path::new("/srv/app/node_modules"), lang);
            assert!(
                sentence.starts_with(start) && sentence.ends_with(": /srv/app/node_modules"),
                "{sentence}"
            );
        }
    }

    #[test]
    fn what_is_left_after_a_failure_is_still_recognised() {
        let (_keep, dir, _) = folder();
        let modules = fake_web_project(&dir.join("app"));
        // Deleting stops at a folder that can't be changed, before it comes to the marker.
        let locked = modules.join("left-pad");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
        let result = empty(&modules);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        // Root can delete it all the same.
        assert_eq!(result.is_err(), modules.join(".package-lock.json").exists());
        assert!(is_marker(".package-lock.json".as_ref()) && is_marker("dev".as_ref()));
        assert!(!is_marker("left-pad".as_ref()) && !is_marker("server".as_ref()));
    }
}
