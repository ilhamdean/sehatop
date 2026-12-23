//! The only code in sehatop that deletes folders.
//!
//! `refusal` decides and never changes anything. `remove` asks it twice around opening the folder,
//! then deletes through the open folder, so a path that changes meaning in between can't lead
//! somewhere else.

use std::os::fd::{AsRawFd, OwnedFd};
use std::path::{Component, Path, PathBuf};

use rustix::fs::{Mode, OFlags};

use super::cargo::{MARKERS, is_build_folder};
use super::usage::{Running, lock_builds};
use crate::lang::Lang;
use crate::util;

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
/// doesn't check for running programs. `home` comes from `known_home`.
pub(super) fn refusal(key: &str, path: &Path, home: &Path) -> Option<Refusal> {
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
        _ => false,
    };
    if !expected {
        return Some(Refusal::Changed);
    }
    match std::fs::read("/proc/self/mountinfo") {
        Ok(mounts) if !mounted_inside(&String::from_utf8_lossy(&mounts), path) => None,
        Ok(_) => Some(Refusal::Mounted),
        Err(_) => Some(Refusal::Unknown),
    }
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

/// Is something mounted on this folder or below it? `mounts` is the text of /proc/self/mountinfo.
fn mounted_inside(mounts: &str, path: &Path) -> bool {
    mounts.lines().filter_map(|line| line.split(' ').nth(4)).any(|point| {
        // The kernel writes blanks and backslashes as octal numbers.
        let point = point.replace("\\040", " ").replace("\\011", "\t").replace("\\012", "\n");
        Path::new(&point.replace("\\134", "\\")).starts_with(path)
    })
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
pub(super) fn remove(key: &str, path: &Path, home: &Path) -> Result<(), Trouble> {
    match refusal(key, path, home) {
        Some(Refusal::Gone) => return Ok(()),
        Some(refusal) => return Err(refusal.into()),
        None => {}
    }
    let folder = OpenFolder::open(path)?;
    // Checked again now that it is open: the open folder was at this path before and after, so it
    // is the one that was checked, and from here on only the open folder is used.
    if refusal(key, path, home).is_some() || !folder.is_at(path) {
        return Err(Refusal::Changed.into());
    }
    if Running::now().ok_or(Refusal::Unknown)?.uses(path) {
        return Err(Refusal::InUse.into());
    }
    let _locks = lock_builds(&folder.path()).ok_or(Refusal::InUse)?;
    empty(&folder.path())?;
    // Only removes an empty folder, so it can't do harm even if the path was replaced meanwhile.
    Ok(std::fs::remove_dir(path)?)
}

/// Delete what is in the folder, and go on when something can't be deleted. Cargo's marker files go
/// last: after a failure or an interruption, the next scan still recognises what is left.
fn empty(folder: &Path) -> std::io::Result<()> {
    let entries = std::fs::read_dir(folder)?.collect::<std::io::Result<Vec<_>>>()?;
    let (markers, rest): (Vec<_>, Vec<_>) =
        entries.into_iter().partition(|e| MARKERS.iter().any(|name| e.file_name() == *name));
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
    let Some(home) = known_home() else {
        return Err(lang
            .t(
                "Your home folder could not be found, so nothing was deleted",
                "Folder home kamu tidak ditemukan, jadi tidak ada yang dihapus",
            )
            .to_string());
    };
    let mut result = Ok(());
    for path in paths {
        result = result.and(remove(key, path, &home).map_err(|trouble| trouble.sentence(path, lang)));
    }
    result
}

impl Trouble {
    /// The reason comes first, so it can still be read when a long path is cut off.
    fn sentence(&self, path: &Path, lang: Lang) -> String {
        let reason = match self {
            Trouble::Refused(refusal) => refusal.reason(lang).to_string(),
            Trouble::Failed(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                lang.t("Some files belong to another user", "Sebagian file milik pengguna lain").to_string()
            }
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
            Refusal::InUse => lang.t("In use now, left alone", "Sedang dipakai, dibiarkan"),
            Refusal::Unknown => lang.t(
                "Running programs could not be checked, left alone",
                "Program yang berjalan tidak bisa dicek, dibiarkan",
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::process::Command;

    use super::super::cargo::fake_project;
    use super::*;

    /// A temporary folder with a home inside, both without symlinks in their paths.
    fn folder() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let keep = tempfile::tempdir().unwrap();
        let dir = keep.path().canonicalize().unwrap();
        let home = dir.join("home/someone");
        fs::create_dir_all(&home).unwrap();
        (keep, dir, home)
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
        for path in paths {
            for key in ["rust", "thumbnails", "other"] {
                assert_eq!(refusal(key, Path::new(path), home), Some(Refusal::Unsafe), "{path}");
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
        let (_keep, dir, home) = folder();
        let target = fake_project(&dir.join("app"));
        assert_eq!(refusal("rust", &target, &home), None);
        assert_eq!(refusal("rust", &dir.join("app"), &home), Some(Refusal::Changed));
        assert_eq!(refusal("rust", &target.join("debug"), &home), Some(Refusal::Changed));
        assert_eq!(refusal("thumbnails", &target, &home), Some(Refusal::Changed));
        assert_eq!(refusal("unknown", &target, &home), Some(Refusal::Changed));
        assert_eq!(refusal("rust", &dir.join("other/target"), &home), Some(Refusal::Gone));
        fs::remove_file(dir.join("app/Cargo.toml")).unwrap();
        assert_eq!(refusal("rust", &target, &home), Some(Refusal::Changed));
    }

    #[test]
    fn symlinks_are_refused_wherever_they_are_in_the_path() {
        let (_keep, dir, home) = folder();
        let shared = fake_project(&dir.join("main"));
        fs::create_dir(dir.join("worktree")).unwrap();
        fs::write(dir.join("worktree/Cargo.toml"), "[package]").unwrap();
        symlink(&shared, dir.join("worktree/target")).unwrap();
        symlink(dir.join("main"), dir.join("link")).unwrap();
        for path in ["worktree/target", "link/target"] {
            assert_eq!(refusal("rust", &dir.join(path), &home), Some(Refusal::Elsewhere), "{path}");
        }
    }

    #[test]
    fn only_the_thumbnail_folder_itself_is_accepted_for_thumbnails() {
        let (_keep, dir, home) = folder();
        let thumbnails = home.join(".cache/thumbnails");
        fs::create_dir_all(&thumbnails).unwrap();
        assert_eq!(refusal("thumbnails", &thumbnails, &home), None);
        assert_eq!(refusal("rust", &thumbnails, &home), Some(Refusal::Changed));
        assert_eq!(refusal("thumbnails", &home.join(".cache"), &home), Some(Refusal::Changed));
        let other = dir.join("other/.cache/thumbnails");
        fs::create_dir_all(&other).unwrap();
        assert_eq!(refusal("thumbnails", &other, &home), Some(Refusal::Changed));
        fs::remove_dir(&thumbnails).unwrap();
        symlink(&other, &thumbnails).unwrap();
        assert_eq!(refusal("thumbnails", &thumbnails, &home), Some(Refusal::Elsewhere));
    }

    #[test]
    fn mounts_are_found_in_the_folder_only() {
        let mounts = "29 37 0:26 / /sys rw,nosuid shared:7 - sysfs sysfs rw\n\
                      37 1 259:3 / / rw,noatime shared:1 - ext4 /dev/nvme0n1p3 rw\n\
                      90 37 259:3 /data /srv/my\\040app/target/data rw shared:1 - ext4 /dev/sda1 rw\n\
                      broken line";
        assert!(mounted_inside(mounts, Path::new("/srv/my app/target")));
        assert!(mounted_inside(mounts, Path::new("/srv/my app/target/data")));
        assert!(!mounted_inside(mounts, Path::new("/srv/my app/target/data/deeper")));
        assert!(!mounted_inside(mounts, Path::new("/srv/other/target")));
        assert!(!mounted_inside("", Path::new("/srv/other/target")));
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
        let (_keep, dir, home) = folder();
        let target = fake_project(&dir.join("app"));
        fs::create_dir(dir.join("precious")).unwrap();
        fs::write(dir.join("precious/file"), "keep me").unwrap();
        symlink(dir.join("precious"), target.join("folder-link")).unwrap();
        symlink(dir.join("precious/file"), target.join("debug/file-link")).unwrap();
        remove("rust", &target, &home).unwrap();
        assert!(!target.exists());
        assert!(dir.join("app/Cargo.toml").exists());
        assert_eq!(fs::read_to_string(dir.join("precious/file")).unwrap(), "keep me");
        // A second time there is nothing left to do, and that is no error.
        remove("rust", &target, &home).unwrap();
    }

    #[test]
    fn a_folder_that_came_into_use_after_the_scan_stays() {
        let (_keep, dir, home) = folder();
        let target = fake_project(&dir.join("app"));
        let mut editor = Command::new("sleep").arg("60").current_dir(dir.join("app")).spawn().unwrap();
        let result = remove("rust", &target, &home);
        editor.kill().unwrap();
        editor.wait().unwrap();
        assert!(matches!(result, Err(Trouble::Refused(Refusal::InUse))), "{result:?}");
        assert!(target.join("debug/deps/app").exists());
        remove("rust", &target, &home).unwrap();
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
}
