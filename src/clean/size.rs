//! How much room a folder takes on the disk.

use std::collections::HashMap;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

/// Which files of a folder are counted.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Count {
    All,
    /// Only files that are linked nowhere else. The clean commands of pnpm and conda keep the
    /// others, because projects still use them, so counting those would promise too much.
    Unshared,
    /// What deleting the folder frees. pnpm links the files of its store into every project, and a
    /// file stays on the disk as long as one link to it is left somewhere else. So it only counts
    /// when all its links were found in this folder. Copies that share their blocks on Btrfs or XFS
    /// can't be recognised and count in full.
    Freed,
}

/// Bytes really used below `root`: files linked twice count once, symlinks are not followed, other
/// disks mounted inside are left out, and so is what can't be read. `None` when cancelled.
pub(super) fn folder_size(root: &Path, count: Count, cancel: &AtomicBool) -> Option<u64> {
    let Ok(top) = root.symlink_metadata() else { return Some(0) };
    let mut total = used(&top);
    // How often each file with more than one link was found.
    let mut linked: HashMap<u64, u64> = HashMap::new();
    let mut open = vec![root.to_path_buf()];
    while let Some(folder) = open.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else { continue };
        for entry in entries.flatten() {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            // Describes a symlink itself, not what it points to.
            let Ok(meta) = entry.metadata() else { continue };
            if meta.dev() != top.dev() {
                continue;
            }
            if meta.is_dir() {
                open.push(entry.path());
            } else if meta.nlink() > 1 {
                let found = linked.entry(meta.ino()).or_default();
                *found += 1;
                let counts = match count {
                    Count::All => *found == 1,
                    Count::Unshared => false,
                    Count::Freed => *found == meta.nlink(),
                };
                if !counts {
                    continue;
                }
            }
            total += used(&meta);
        }
    }
    Some(total)
}

/// The kernel counts in units of 512 bytes, whatever the block size of the disk is.
pub(super) fn used(meta: &std::fs::Metadata) -> u64 {
    meta.blocks() * 512
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::*;

    const MB: u64 = 1_000_000;

    fn size(root: &Path, count: Count) -> u64 {
        folder_size(root, count, &AtomicBool::new(false)).unwrap()
    }

    fn write(path: &Path, bytes: u64) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        // Not zeros: some file systems store those without using any room.
        fs::write(path, vec![7; bytes as usize]).unwrap();
    }

    #[test]
    fn hard_links_count_once() {
        let dir = tempfile::tempdir().unwrap();
        write(&dir.path().join("deps/app"), 3 * MB);
        fs::hard_link(dir.path().join("deps/app"), dir.path().join("app")).unwrap();
        let all = size(dir.path(), Count::All);
        assert!((3 * MB..4 * MB).contains(&all), "{all}");
    }

    #[test]
    fn unshared_leaves_out_what_a_project_still_links_to() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("store");
        write(&store.join("used"), 5 * MB);
        write(&store.join("unused"), 2 * MB);
        fs::hard_link(store.join("used"), dir.path().join("project-file")).unwrap();
        let unshared = size(&store, Count::Unshared);
        assert!((2 * MB..3 * MB).contains(&unshared), "{unshared}");
        assert!(size(&store, Count::All) >= 7 * MB);
    }

    #[test]
    fn deleting_frees_only_files_without_links_elsewhere() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("store");
        write(&store.join("package"), 5 * MB);
        let modules = dir.path().join("app/node_modules");
        write(&modules.join("own"), MB);
        write(&modules.join("twice"), 2 * MB);
        fs::hard_link(modules.join("twice"), modules.join("again")).unwrap();
        fs::hard_link(store.join("package"), modules.join("package")).unwrap();
        let freed = size(&modules, Count::Freed);
        assert!((3 * MB..4 * MB).contains(&freed), "{freed}");
        // The store is gone, so the last links are the ones in this folder.
        fs::remove_dir_all(&store).unwrap();
        assert!(size(&modules, Count::Freed) >= 8 * MB);
    }

    #[test]
    fn symlinks_are_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        write(&dir.path().join("big/file"), 5 * MB);
        let cache = dir.path().join("cache");
        write(&cache.join("small"), MB);
        symlink(dir.path().join("big"), cache.join("folder")).unwrap();
        symlink(dir.path().join("big/file"), cache.join("file")).unwrap();
        // A link to a folder above would never end if it was followed.
        symlink(dir.path(), cache.join("loop")).unwrap();
        assert!(size(&cache, Count::All) < 2 * MB);
    }

    #[test]
    fn missing_folders_are_empty_and_cancel_gives_no_size() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(size(&dir.path().join("missing"), Count::All), 0);
        write(&dir.path().join("file"), 10);
        assert_eq!(folder_size(dir.path(), Count::All, &AtomicBool::new(true)), None);
    }
}
