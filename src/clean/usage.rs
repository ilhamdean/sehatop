//! Is something still using a folder?
//!
//! Two questions, because neither is enough alone. Where do programs work and run from: that finds
//! an open editor or terminal, a program started from its build folder, and a container that was
//! given the project. And does Cargo hold its lock: that finds a build whose project is elsewhere
//! (`$CARGO_TARGET_DIR`).

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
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
    /// Folders given to containers that hide where in them they work. Docker's do.
    given: HashSet<PathBuf>,
    /// Files that a program was started with and that are not where it works now. It left that folder
    /// after the start, or it hides where it works.
    names: HashSet<PathBuf>,
}

impl Running {
    /// `None` when this can't be found out. Nothing may be deleted then.
    pub(super) fn now(home: &Path) -> Option<Running> {
        Running::read(Path::new("/proc"), home)
    }

    /// `proc` is /proc, except in tests.
    fn read(proc: &Path, home: &Path) -> Option<Running> {
        let mut running = Running::default();
        let mut folders = HashSet::new();
        let our_text = std::fs::read(proc.join("self/mountinfo")).ok()?;
        let ours = read_mounts(&our_text);
        // Most programs see the same folders as another one.
        let mut views: HashMap<Vec<u8>, Vec<Mount>> = HashMap::new();
        for entry in std::fs::read_dir(proc).ok()?.flatten() {
            if !entry.file_name().as_encoded_bytes().iter().all(u8::is_ascii_digit) {
                continue;
            }
            let process = entry.path();
            let line = std::fs::read(process.join("cmdline")).unwrap_or_default();
            // The threads of the kernel have no command line, and they see what we see.
            let other_text = || std::fs::read(process.join("mountinfo")).unwrap_or_default();
            let text = if line.is_empty() { our_text.clone() } else { other_text() };
            let is_container = text != our_text;
            let mounts = &*views.entry(text).or_insert_with_key(|text| seen_from(&ours, read_mounts(text)));
            if is_container {
                running.places.extend(mounts.iter().flat_map(|mount| mount.here.iter().cloned()));
            }
            let works_in = running.add_program(&process, &line, mounts, home);
            // Programs of other users hide where they work.
            if works_in.is_empty() {
                running.given.extend(given_folders(mounts, home).cloned());
            }
            folders.extend(works_in);
        }
        // sehatop itself always shows up, so an empty list means that /proc is not usable.
        if folders.is_empty() {
            return None;
        }
        running.places.extend(linked_commands(&std::env::var_os("PATH").unwrap_or_default()));
        Some(running.working_in(folders))
    }

    /// Add the program file and the files on the command line, which also names the script that an
    /// interpreter such as node runs. Returns the folders it works in.
    fn add_program(&mut self, process: &Path, line: &[u8], mounts: &[Mount], home: &Path) -> Vec<PathBuf> {
        let link = |name| std::fs::read_link(process.join(name)).ok();
        // A program can have another folder as its `/`. Its mounts are named from there, the links
        // are not.
        let root = link("root").unwrap_or_default();
        let inside =
            |path: &Path| path.strip_prefix(&root).map_or(path.into(), |rest| Path::new("/").join(rest));
        let both = |path: PathBuf| [for_us(&inside(&path), mounts), vec![path]].concat();
        let folder = link("cwd");
        let start = folder.as_deref().map_or("/".into(), inside);
        self.places.extend(named_files(line, &start, mounts));
        if mounts.iter().any(|mount| shows(mount, home)) {
            let is_there = |name: &Path| for_us(&start.join(name), mounts).iter().any(|path| path.exists());
            self.names.extend(relative_names(line).filter(|name| !is_there(name)));
        }
        self.places.extend(link("exe").into_iter().flat_map(both));
        folder.into_iter().flat_map(both).collect()
    }

    /// Add the folders that somebody works in.
    pub(super) fn working_in(mut self, folders: HashSet<PathBuf>) -> Running {
        // Works for the project that owns the build folder, and also for a checkout that reaches a
        // shared one through a symlink.
        let projects: HashSet<&Path> = folders.iter().flat_map(|f| f.ancestors()).collect();
        let owned = projects.iter().flat_map(|p| OWNED.map(|name| p.join(name)));
        self.owned.extend(owned.filter_map(|path| path.canonicalize().ok()));
        self.places.extend(folders);
        self
    }

    /// `path` must be free of symlinks. It is a project, or one of the folders in `OWNED`.
    pub(super) fn uses(&self, path: &Path) -> bool {
        // What is beside `node_modules` belongs to its project. What is beside a project doesn't,
        // unless the name leads into it, as in `node app/server.js`.
        let is_owned = OWNED.iter().any(|name| path.ends_with(name));
        let has = |name: &PathBuf| {
            let beside = path.with_file_name(name);
            path.join(name).exists() || (is_owned || beside.starts_with(path)) && beside.exists()
        };
        self.owned.contains(path)
            || self.places.iter().any(|place| place.starts_with(path))
            || self.given.iter().any(|folder| path.starts_with(folder))
            || self.names.iter().any(has)
    }
}

/// Files and folders on the command line of a program that works in `folder`, as in
/// `node app/server.js` or `--config=/home/someone/app/vite.config.js`.
fn named_files(line: &[u8], folder: &Path, mounts: &[Mount]) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for word in line.split(|b| *b == 0).filter(|word| word.contains(&b'/')) {
        let value = word.iter().position(|b| *b == b'=').map(|at| &word[at + 1..]);
        for name in std::iter::once(word).chain(value).map(|name| Path::new(OsStr::from_bytes(name))) {
            let paths = for_us(&folder.join(name), mounts);
            files.extend(paths.iter().filter_map(|path| path.canonicalize().ok()));
            // As it stands too: a program that was rebuilt while it runs is not there any more.
            files.extend(name.is_absolute().then_some(paths).into_iter().flatten());
        }
    }
    files
}

/// The words of a command line that can be a file in an unknown folder, as in `node server.js` or
/// `target/debug/app`.
fn relative_names(line: &[u8]) -> impl Iterator<Item = PathBuf> {
    let words = line.split(|b| *b == 0).filter(|w| !w.starts_with(b"-") && !w.starts_with(b"/"));
    let names =
        words.filter(|w| w.iter().any(|b| b"./".contains(b)) && w.iter().any(u8::is_ascii_alphabetic));
    names.map(|name| PathBuf::from(OsStr::from_bytes(name)))
}

/// One line of a /proc/<id>/mountinfo: a folder of a disk, and where a program sees it.
struct Mount {
    id: Vec<u8>,
    /// The mount that this one lies in.
    parent: Vec<u8>,
    disk: Vec<u8>,
    folder: PathBuf,
    point: PathBuf,
    /// Where we see it. More than one path when it is mounted twice, none when only a container has
    /// it.
    here: Vec<PathBuf>,
}

fn read_mounts(text: &[u8]) -> Vec<Mount> {
    let read = |line: &[u8]| {
        let mut words = line.split(|b| *b == b' ');
        let [id, parent, disk] = [words.next()?, words.next()?, words.next()?].map(<[u8]>::to_vec);
        let [folder, point] = [words.next()?, words.next()?].map(mount_path);
        Some(Mount { id, parent, disk, folder, point, here: Vec::new() })
    };
    text.split(|b| *b == b'\n').filter_map(read).collect()
}

/// Fill in where we see the mounts of another program, by comparing them with ours.
fn seen_from(ours: &[Mount], mut theirs: Vec<Mount>) -> Vec<Mount> {
    for mount in &mut theirs {
        for our in ours.iter().filter(|our| our.disk == mount.disk) {
            mount.here.extend(mount.folder.strip_prefix(&our.folder).map(|inside| our.point.join(inside)));
        }
    }
    theirs
}

/// What the path of another program can mean for us: the same path, and the folders of this
/// computer that it sees there. A mount that is covered by a later one counts too, because too many
/// paths only keep a folder that could have gone.
fn for_us(path: &Path, mounts: &[Mount]) -> Vec<PathBuf> {
    let mut paths = vec![path.to_path_buf()];
    for mount in mounts {
        if let Ok(inside) = path.strip_prefix(&mount.point) {
            let here = mount.here.iter().map(|folder| folder.join(inside));
            paths.extend(here.filter(|other| other != path));
        }
    }
    paths
}

/// The folders of this computer that somebody gave to a container (`docker run -v`).
fn given_folders<'a>(mounts: &'a [Mount], home: &Path) -> impl Iterator<Item = &'a PathBuf> {
    mounts.iter().filter(|mount| !is_whole_computer(mount, mounts, home)).flat_map(|mount| &mount.here)
}

/// Does a program see this folder only because it sees everything? Monitoring tools are given `/`,
/// and services of the system have a view of their own of all disks. If that counted as using
/// everything, nothing could ever be deleted.
fn is_whole_computer(mount: &Mount, mounts: &[Mount], home: &Path) -> bool {
    if shows(mount, home) {
        return true;
    }
    // Another disk that came along is where it is for us too, seen from the folder it lies in.
    let Some(parent) = mounts.iter().find(|m| m.id == mount.parent && m.id != mount.id) else {
        return false;
    };
    let Ok(inside) = mount.point.strip_prefix(&parent.point) else { return false };
    parent.here.iter().any(|folder| mount.here.contains(&folder.join(inside)))
        && is_whole_computer(parent, mounts, home)
}

/// Is the home folder in this mount?
fn shows(mount: &Mount, home: &Path) -> bool {
    mount.here.iter().any(|folder| home.starts_with(folder))
}

/// Is something mounted on this folder or below it? `mounts` is the text of /proc/self/mountinfo.
pub(super) fn mounted_inside(mounts: &[u8], path: &Path) -> bool {
    read_mounts(mounts).iter().any(|mount| mount.point.starts_with(path))
}

/// A path in a mountinfo file. The kernel writes blanks, line ends and backslashes as a backslash
/// and three octal digits there. Everything else is as it is on the disk, also when it isn't UTF-8.
fn mount_path(mut text: &[u8]) -> PathBuf {
    let mut path = Vec::new();
    while let Some((&first, rest)) = text.split_first() {
        let digits = rest.get(..3).filter(|_| first == b'\\').and_then(|d| std::str::from_utf8(d).ok());
        let byte = digits.and_then(|digits| u8::from_str_radix(digits, 8).ok());
        path.push(byte.unwrap_or(first));
        text = if byte.is_some() { &rest[3..] } else { rest };
    }
    PathBuf::from(OsString::from_vec(path))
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
    use super::super::node::{fake_web_project, write};
    use super::*;

    fn working_in(folder: &Path) -> Running {
        Running::default().working_in(HashSet::from([folder.to_path_buf()]))
    }

    fn using(places: impl IntoIterator<Item = PathBuf>) -> Running {
        Running { places: places.into_iter().collect(), ..Running::default() }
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
        let running = |program: PathBuf| using([program]);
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
        assert!(using(linked_commands(dir.join("bin").as_os_str())).uses(&target));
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
            assert_eq!(named_files(&words(word), &dir, &[]), std::slice::from_ref(&page), "{word}");
        }
        assert!(named_files(&words(page.to_str().unwrap()), Path::new("/"), &[]).contains(&page));
        assert_eq!(named_files(&words("app/missing.js"), &dir, &[]), [] as [PathBuf; 0]);
        // How a program that was deleted while it runs was started.
        assert_eq!(named_files(b"/gone/tool\0-v", &dir, &[]), [PathBuf::from("/gone/tool")]);
        assert_eq!(named_files(b"", &dir, &[]), [] as [PathBuf; 0]);
    }

    const OURS: &str = "29 1 259:3 / / rw shared:1 - ext4 /dev/nvme0n1p3 rw\n\
                        30 29 259:4 /@home /home rw shared:2 - btrfs /dev/nvme0n1p4 rw\n\
                        31 29 8:1 / /data rw shared:3 - ext4 /dev/sda1 rw\n\
                        broken line";
    const HOME: &str = "/home/someone";

    /// The mounts of another program, compared with `OURS`.
    fn seen(theirs: &str) -> Vec<Mount> {
        seen_from(&read_mounts(OURS.as_bytes()), read_mounts(theirs.as_bytes()))
    }

    fn given(theirs: &str) -> Vec<PathBuf> {
        given_folders(&seen(theirs), Path::new(HOME)).cloned().collect()
    }

    #[test]
    fn folders_given_to_a_container_are_found() {
        let theirs = "90 80 0:55 / / rw - overlay overlay rw\n\
                      91 90 259:4 /@home/someone/my\\040app /app rw - btrfs /dev/nvme0n1p4 rw\n\
                      92 90 259:3 /srv/data /data ro - ext4 /dev/nvme0n1p3 rw\n\
                      93 90 259:4 /@other /other rw - btrfs /dev/nvme0n1p4 rw";
        assert_eq!(given(theirs), [PathBuf::from("/home/someone/my app"), PathBuf::from("/srv/data")]);
    }

    #[test]
    fn seeing_the_whole_computer_is_not_using_all_of_it() {
        // A monitoring container that was given `/`, and a service with its own view of the disks.
        let monitor = "90 80 0:55 / / rw - overlay overlay rw\n\
                       91 90 259:3 / /host ro - ext4 /dev/nvme0n1p3 rw\n\
                       92 91 259:4 /@home /host/home ro - btrfs /dev/nvme0n1p4 rw\n\
                       93 91 8:1 / /host/data ro - ext4 /dev/sda1 rw";
        let service = "90 90 259:3 / / rw - ext4 /dev/nvme0n1p3 rw\n\
                       91 90 259:4 /@home /home rw - btrfs /dev/nvme0n1p4 rw\n\
                       92 90 8:1 / /data rw - ext4 /dev/sda1 rw";
        for theirs in [monitor, service, OURS] {
            assert_eq!(given(theirs), [] as [PathBuf; 0], "{theirs}");
        }
        // Here somebody chose the folder, and one of them is a whole disk.
        let chosen = "\n95 90 259:4 /@home/someone/Dev /srv/app rw - btrfs /dev/nvme0n1p4 rw";
        assert_eq!(given(&format!("{service}{chosen}")), [PathBuf::from("/home/someone/Dev")]);
        let disk = "90 80 0:55 / / rw - overlay overlay rw\n91 90 8:1 / /data rw - ext4 /dev/sda1 rw";
        assert_eq!(given(disk), [PathBuf::from("/data")]);
    }

    /// What a made-up /proc says, with this program and sehatop itself.
    fn read(dir: &Path, ours: &str, theirs: &str, line: &str, links: &[(&str, &str)]) -> Running {
        let proc = dir.join("proc");
        let _ = fs::remove_dir_all(&proc);
        for (id, mounts, line) in [("self", ours, ""), ("1", ours, "sehatop"), ("20", theirs, line)] {
            write(&proc.join(id).join("mountinfo"), mounts);
            write(&proc.join(id).join("cmdline"), line);
        }
        symlink("/", proc.join("1/cwd")).unwrap();
        for (name, to) in links {
            symlink(to, proc.join("20").join(name)).unwrap();
        }
        Running::read(&proc, Path::new(HOME)).unwrap()
    }

    /// It was given ~/Dev as /mnt.
    const CONTAINER: &str = "90 80 0:55 / / rw - overlay overlay rw\n\
                             91 90 259:4 /@home/someone/Dev /mnt rw - btrfs /dev/nvme0n1p4 rw";

    #[test]
    fn a_program_in_a_container_uses_the_project_it_works_in() {
        let (_keep, dir) = folder();
        let home = Path::new(HOME);
        let cases: [(&str, &[(&str, &str)]); 5] = [
            ("bash", &[("cwd", "/mnt/app/src")]),
            ("node\0/mnt/app/server.js", &[("cwd", "/")]),
            ("node\0--config=/mnt/app/a.js", &[("cwd", "/")]),
            ("server", &[("cwd", "/"), ("exe", "/mnt/app/target/debug/server")]),
            // Its `/` is a folder in there, and its mounts are named from that one.
            ("bash", &[("cwd", "/jail/mnt/app"), ("root", "/jail")]),
        ];
        for (line, links) in cases {
            let running = read(&dir, OURS, CONTAINER, line, links);
            assert!(running.uses(&home.join("Dev/app")), "{line:?} {links:?}");
            assert!(!running.uses(&home.join("Dev/other")), "{line:?} {links:?}");
        }
        // Docker's programs hide all of that, so everything they were given counts.
        let docker = read(&dir, OURS, CONTAINER, "node\0server.js", &[]);
        for path in ["Dev/app", "Dev/app/node_modules", "Dev/app/target"] {
            assert!(docker.uses(&home.join(path)), "{path}");
        }
        assert!(!docker.uses(&home.join("Code/app")));
    }

    #[test]
    fn a_folder_that_is_mounted_twice_is_used_under_both_names() {
        let (_keep, dir) = folder();
        let ours = format!("{OURS}\n32 29 259:4 /@home/someone/Dev /mnt rw - btrfs /dev/nvme0n1p4 rw");
        let running = read(&dir, &ours, &ours, "bash", &[("cwd", "/mnt/app/src")]);
        assert!(running.uses(Path::new("/mnt/app")) && running.uses(&Path::new(HOME).join("Dev/app")));
        assert!(!running.uses(&Path::new(HOME).join("Dev/other")));
    }

    #[test]
    fn a_file_that_is_not_where_the_program_works_can_be_in_any_project() {
        let (_keep, dir) = folder();
        let modules = fake_web_project(&dir.join("app"));
        write(&dir.join("app/server.js"), "");
        let other = fake_web_project(&dir.join("other"));
        let target = fake_project(&dir.join("other"));
        // It hides where it works, or it left that folder after the start.
        let away: [&[(&str, &str)]; 2] = [&[], &[("cwd", "/")]];
        for links in away {
            let service = read(&dir, OURS, OURS, "node\0--port=1.2\0server.js\0.\08080", links);
            assert!(service.uses(&modules) && service.uses(&dir.join("app")), "{links:?}");
            assert!(!service.uses(&other) && !service.uses(&target), "{links:?}");
            // It was started in the folder with all projects, and concerns only one of them.
            let above = read(&dir, OURS, OURS, "node\0app/server.js", links);
            assert!(above.uses(&dir.join("app")) && !above.uses(&dir.join("other")), "{links:?}");
            assert!(!above.uses(&other), "{links:?}");
            assert!(read(&dir, OURS, OURS, "target/debug/deps/app\0--quiet", links).uses(&target));
        }
        // Here the file is where it works, so it is that one.
        write(&dir.join("elsewhere/server.js"), "");
        let elsewhere = dir.join("elsewhere");
        let links = [("cwd", elsewhere.to_str().unwrap())];
        assert!(!read(&dir, OURS, OURS, "node\0server.js", &links).uses(&modules));
        // This one has a server.js of its own and can't see the project.
        let alone = "90 80 0:55 / / rw - overlay overlay rw";
        assert!(!read(&dir, OURS, alone, "node\0server.js", &[]).uses(&modules));
    }

    #[test]
    fn paths_that_are_not_utf_8_are_kept_as_they_are() {
        use std::os::unix::ffi::OsStrExt;
        let odd = Path::new(OsStr::from_bytes(b"/srv/caf\xe9 \\040/node_modules"));
        let text = b"40 1 8:1 / /srv/caf\xe9\\040\\134040/node_modules/data rw - ext4 /dev/sda1 rw";
        assert!(mounted_inside(text, odd));
        assert_eq!(mount_path(b"/a\\011b\\012c\\134"), Path::new("/a\tb\nc\\"));
        assert_eq!(mount_path(b"/a\\04"), Path::new("/a\\04"));
        let files = named_files(b"node\0/srv/caf\xe9 \\040/node_modules/tool.js", Path::new("/"), &[]);
        assert!(using(files).uses(odd));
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
