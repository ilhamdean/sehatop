//! Replaces sehatop with the newest release from GitHub. `curl` or `wget` downloads it and
//! `sha256sum` checks it: they are already there on nearly every system.
//!
//! Every release has a file `version` with its number. The API of GitHub would tell it too, but only
//! 60 times per hour for everybody behind the same address, such as an office.
//!
//! Only a `Version`, which is three numbers, ever goes into an address. The old file stays until
//! the new one is complete, checked and has been started once.

use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::lang::Lang;
use crate::util::{has, run_until, tilde};

const NEWEST: &str = "https://github.com/ilhamdean/sehatop/releases/latest/download/version";
const DOWNLOADS: &str = "https://github.com/ilhamdean/sehatop/releases/download";
/// The only processor that a release has a file for.
const BUILT_FOR: &str = "x86_64";

/// The number of the newest release is small, so this only cuts off a connection that hangs.
const ANSWER_LIMIT: Duration = Duration::from_secs(20);
/// Enough for the 2.4 MB of a release at 10 kB/s. A connection that stands still ends sooner.
const DOWNLOAD_LIMIT: Duration = Duration::from_secs(300);
/// `sha256sum` and asking a file for its version take a fraction of a second.
const CHECK_LIMIT: Duration = Duration::from_secs(30);
/// The code of `run_until` for a file that is there and doesn't start.
const COULD_NOT_RUN: i32 = 126;
/// No update takes this long, so what is older was left behind.
const LEFT_BEHIND: Duration = Duration::from_secs(3600);

/// The version of this program.
pub const RUNNING: Version = Version([
    number(env!("CARGO_PKG_VERSION_MAJOR")),
    number(env!("CARGO_PKG_VERSION_MINOR")),
    number(env!("CARGO_PKG_VERSION_PATCH")),
]);

const fn number(digits: &str) -> u32 {
    match u32::from_str_radix(digits, 10) {
        Ok(number) => number,
        Err(_) => panic!("Cargo only allows numbers here"),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version([u32; 3]);

impl Version {
    /// "v0.3.1" or "0.3.1", and nothing else.
    pub fn parse(text: &str) -> Option<Version> {
        let text = text.strip_prefix('v').unwrap_or(text);
        let mut parts = text.split('.').map(|part| part.parse().ok());
        let version = Version([parts.next()??, parts.next()??, parts.next()??]);
        // Not the same text again: a fourth part, a sign or a leading zero.
        (version.to_string() == text).then_some(version)
    }

    /// Larger for every newer version: 0.3.1 is 3001.
    pub(crate) fn number(self) -> f64 {
        self.0.iter().fold(0.0, |sum, part| sum * 1000.0 + f64::from(*part))
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let [major, minor, patch] = self.0;
        write!(f, "{major}.{minor}.{patch}")
    }
}

/// Why there is no update.
#[derive(Debug)]
pub enum Trouble {
    NoDownloader,
    NoConnection,
    /// An error from GitHub, or something that isn't what a release has.
    BadAnswer,
    /// No release has a file for this processor.
    NoFileFor(&'static str),
    /// The running program is no longer where it was started.
    Gone,
    /// The file is in a folder of the system.
    NeedsRoot(PathBuf),
    /// Nobody can write to this folder, or it belongs to somebody else.
    Closed(PathBuf),
    NotChecked,
    Damaged,
    DoesNotStart,
    Failed(io::Error),
    Stopped,
}

impl From<io::Error> for Trouble {
    fn from(error: io::Error) -> Self {
        Trouble::Failed(error)
    }
}

impl Trouble {
    /// What happened and what to do about it.
    pub fn text(&self, lang: Lang) -> String {
        let (en, id) = match self {
            Trouble::NoDownloader => (
                "The update needs curl or wget. Install one with your package manager.",
                "Pembaruan butuh curl atau wget. Pasang salah satunya dulu.",
            ),
            Trouble::NoConnection => (
                "GitHub can't be reached. Check your internet connection.",
                "GitHub tidak bisa dihubungi. Cek koneksi internetmu.",
            ),
            Trouble::BadAnswer => (
                "GitHub didn't send what was expected. Try again later.",
                "Jawaban GitHub tidak sesuai harapan. Coba lagi nanti.",
            ),
            Trouble::NoFileFor(processor) => {
                return lang.t(
                    format!("There is no download for {processor}. Build sehatop with cargo instead."),
                    format!("Belum ada unduhan untuk {processor}. Build sendiri lewat cargo."),
                );
            }
            Trouble::Gone => (
                "The file of this sehatop was moved or deleted. Open it again.",
                "File sehatop ini sudah dipindah atau dihapus. Buka lagi dulu.",
            ),
            Trouble::NeedsRoot(file) => {
                let file = file.display();
                return lang.t(
                    format!("This needs administrator rights. Run `sudo {file} update`."),
                    format!("Butuh hak administrator. Jalankan `sudo {file} update`."),
                );
            }
            Trouble::Closed(folder) => {
                let folder = tilde(folder);
                return lang.t(
                    format!("{folder} can't be changed. Update sehatop the way you installed it."),
                    format!("{folder} tidak bisa diubah. Perbarui lewat cara kamu memasangnya."),
                );
            }
            Trouble::NotChecked => (
                "sha256sum could not check the download. Nothing was changed, try again.",
                "sha256sum gagal mengecek unduhannya. Tidak ada yang diubah, coba lagi.",
            ),
            Trouble::Damaged => (
                "The download was damaged. Nothing was changed, try again.",
                "Unduhannya rusak. Tidak ada yang diubah, coba lagi.",
            ),
            Trouble::DoesNotStart => (
                "The new version doesn't start here. Nothing was changed, please report it.",
                "Versi baru gagal dijalankan. Tidak ada yang diubah, tolong laporkan.",
            ),
            Trouble::Failed(error) => {
                return lang.t(
                    format!("The new version could not be saved: {error}. Nothing was changed."),
                    format!("Versi baru tidak bisa disimpan: {error}. Tidak ada yang diubah."),
                );
            }
            Trouble::Stopped => ("Stopped, nothing was changed.", "Dihentikan, tidak ada yang diubah."),
        };
        lang.t(en, id).to_string()
    }
}

/// The version of the newest release.
pub fn newest(cancel: &AtomicBool) -> Result<Version, Trouble> {
    parse_newest(&download(NEWEST, ANSWER_LIMIT, cancel)?).ok_or(Trouble::BadAnswer)
}

fn parse_newest(answer: &[u8]) -> Option<Version> {
    Version::parse(std::str::from_utf8(answer).ok()?.trim_end_matches(['\r', '\n']))
}

/// Can this computer use the file of a release at all?
pub fn fits_here() -> bool {
    std::env::consts::ARCH == BUILT_FOR
}

/// Put the release `version` in the place of `file`, which is this program. Returns the version that
/// is there now: a newer one if somebody else has updated it already.
pub fn install(version: Version, file: &Path, cancel: &AtomicBool) -> Result<Version, Trouble> {
    let download = |address: &str| download(address, DOWNLOAD_LIMIT, cancel);
    replace(version, file, std::env::consts::ARCH, cancel, download)
}

fn replace(
    version: Version,
    file: &Path,
    processor: &'static str,
    cancel: &AtomicBool,
    download: impl Fn(&str) -> Result<Vec<u8>, Trouble>,
) -> Result<Version, Trouble> {
    if processor != BUILT_FOR {
        return Err(Trouble::NoFileFor(processor));
    }
    // A symlink stays and leads to the new file.
    let file = file.canonicalize().map_err(|_| Trouble::Gone)?;
    // An app that is open for a week knows an old release, and the file may be newer by now.
    if let Some(current) = version_of(&file, cancel).filter(|current| *current >= version) {
        return Ok(current);
    }
    let folder = file.parent().ok_or(Trouble::Gone)?;
    // Before the download, which would be for nothing in a folder that can't be written to.
    let (new, mut content) = NewFile::create(folder).map_err(|error| {
        let owner = folder.metadata().ok().map(|m| m.uid());
        cannot_write(error, &file, folder, owner, rustix::process::geteuid().as_raw())
    })?;
    let address = format!("{DOWNLOADS}/v{version}/sehatop");
    let expected = download(&format!("{address}.sha256"))?;
    let expected = parse_checksum(&expected).ok_or(Trouble::BadAnswer)?;
    content.write_all(&download(&address)?)?;
    // As before, but always something that its owner can start and replace again.
    let mode = file.metadata()?.permissions().mode() & 0o777 | 0o700;
    content.set_permissions(Permissions::from_mode(mode))?;
    // On the disk before it takes the place of the old one, so a power cut can't leave half a file.
    content.sync_all()?;
    // Nothing can be started while it is open for writing.
    drop(content);
    let checked = new.check(&expected, version, cancel);
    // A check that was stopped has failed too, but not because of the file.
    if cancel.load(Ordering::Relaxed) {
        return Err(Trouble::Stopped);
    }
    checked?;
    fs::rename(&new.0, &file)?;
    Ok(version)
}

/// What this file says about itself, if it is a sehatop that starts.
fn version_of(file: &Path, cancel: &AtomicBool) -> Option<Version> {
    let ask = || run_until(Command::new(file).arg("--version"), CHECK_LIMIT, cancel);
    let (mut code, mut output) = ask();
    // Linux doesn't start a file that is open for writing. A command that another thread started
    // while we wrote this one may still have it open for a moment.
    for _ in 0..10 {
        if code != COULD_NOT_RUN {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
        (code, output) = ask();
    }
    let text = std::str::from_utf8(&output).ok().filter(|_| code == 0)?;
    Version::parse(text.trim_end().strip_prefix("sehatop ")?)
}

/// `owner` is who the folder belongs to, `user` who runs this program.
fn cannot_write(error: io::Error, file: &Path, folder: &Path, owner: Option<u32>, user: u32) -> Trouble {
    let sudo_helps = owner == Some(0) && user != 0;
    match error.kind() {
        io::ErrorKind::PermissionDenied if sudo_helps => Trouble::NeedsRoot(file.into()),
        io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => Trouble::Closed(folder.into()),
        _ => Trouble::Failed(error),
    }
}

/// What `sha256sum sehatop` wrote when the release was made: 64 digits, two blanks and the name.
fn parse_checksum(text: &[u8]) -> Option<String> {
    let (sum, name) = std::str::from_utf8(text).ok()?.trim_end().split_once("  ")?;
    let valid = name == "sehatop" && sum.len() == 64 && sum.bytes().all(|b| b.is_ascii_hexdigit());
    valid.then(|| sum.to_lowercase())
}

/// The new version next to the old one, so that a rename can put it in its place. Removed when it
/// goes out of scope, so also after a panic. After the rename there is nothing left to remove.
struct NewFile(PathBuf);

impl NewFile {
    fn create(folder: &Path) -> io::Result<(NewFile, File)> {
        remove_left_behind(folder, SystemTime::now());
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
        let path = folder.join(format!(".sehatop-{}-{now}", std::process::id()));
        let file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path)?;
        Ok((NewFile(path), file))
    }

    /// Is it what was published, and does it start as this version?
    fn check(&self, checksum: &str, version: Version, cancel: &AtomicBool) -> Result<(), Trouble> {
        let (code, output) = run_until(Command::new("sha256sum").arg(&self.0), CHECK_LIMIT, cancel);
        if code != 0 {
            return Err(Trouble::NotChecked);
        }
        // A backslash in front means that the path has unusual characters.
        if !output.strip_prefix(b"\\").unwrap_or(&output).starts_with(checksum.as_bytes()) {
            return Err(Trouble::Damaged);
        }
        if version_of(&self.0, cancel) == Some(version) { Ok(()) } else { Err(Trouble::DoesNotStart) }
    }
}

impl Drop for NewFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// After a power cut or a `kill -9` the new file is still there. One that is not old may belong to
/// an update that is running in another window.
fn remove_left_behind(folder: &Path, now: SystemTime) {
    let user = rustix::process::geteuid().as_raw();
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        // This doesn't follow a symlink.
        let Ok(file) = entry.metadata() else { continue };
        let age = file.modified().ok().and_then(|time| now.duration_since(time).ok());
        if file.is_file()
            && file.uid() == user
            && age.is_some_and(|age| age > LEFT_BEHIND)
            && entry.file_name().to_str().is_some_and(is_name_of_new_file)
        {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// As `NewFile::create` builds it: ".sehatop-", a number, "-" and a number.
fn is_name_of_new_file(name: &str) -> bool {
    let number = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let numbers = name.strip_prefix(".sehatop-").and_then(|rest| rest.split_once('-'));
    numbers.is_some_and(|(process, time)| number(process) && number(time))
}

/// Without the settings of the user (`-q`, `--no-config`): they could add something to the output
/// or switch off the check of the certificate. A connection that stands still ends after 30 seconds.
const CURL: &[&str] = &[
    "-q",
    "--silent",
    "--fail",
    "--location",
    "--proto",
    "=https",
    "--connect-timeout",
    "15",
    "--speed-time",
    "30",
    "--speed-limit",
    "1",
];
const WGET: &[&str] = &[
    "--no-config",
    // Otherwise it writes the file ~/.wget-hsts.
    "--no-hsts",
    "--quiet",
    "--https-only",
    "--tries=1",
    "--timeout=30",
    "--output-document=-",
];

/// Only over HTTPS, also after a redirect.
fn download(address: &str, limit: Duration, cancel: &AtomicBool) -> Result<Vec<u8>, Trouble> {
    // `refused` is the exit code for an answer that is an error, such as "not found".
    let (mut command, refused) = if has("curl") {
        let mut curl = Command::new("curl");
        curl.args(CURL);
        (curl, 22)
    } else if has("wget") {
        let mut wget = Command::new("wget");
        // wget 1 ignores `--https-only` when it follows a redirect. So requests without HTTPS are
        // sent to a proxy that isn't there, where they fail.
        wget.args(WGET).env("http_proxy", "http://127.0.0.1:1").env_remove("no_proxy");
        (wget, 8)
    } else {
        return Err(Trouble::NoDownloader);
    };
    match run_until(command.arg(address), limit, cancel) {
        _ if cancel.load(Ordering::Relaxed) => Err(Trouble::Stopped),
        (0, answer) => Ok(answer),
        (code, _) if code == refused => Err(Trouble::BadAnswer),
        _ => Err(Trouble::NoConnection),
    }
}

/// One of each, for the tests of the texts and of the app that shows them.
#[cfg(test)]
pub fn troubles() -> Vec<Trouble> {
    vec![
        Trouble::NoDownloader,
        Trouble::NoConnection,
        Trouble::BadAnswer,
        Trouble::NoFileFor("aarch64"),
        Trouble::Gone,
        Trouble::NeedsRoot("/usr/local/bin/sehatop".into()),
        Trouble::Closed("/usr/local/bin".into()),
        Trouble::NotChecked,
        Trouble::Damaged,
        Trouble::DoesNotStart,
        // "No space left on device (os error 28)", as the system words it.
        Trouble::Failed(rustix::io::Errno::NOSPC.into()),
        Trouble::Stopped,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::Lang::{En, Id};
    use std::cell::RefCell;

    const NEW: Version = Version([0, 3, 1]);
    const ANSWERS: &str = "#!/bin/sh\necho sehatop 0.3.1\n";

    /// A folder with an old sehatop in it.
    struct Place {
        folder: tempfile::TempDir,
        file: PathBuf,
    }

    impl Place {
        fn new() -> Place {
            let folder = tempfile::tempdir().unwrap();
            let file = folder.path().join("sehatop");
            fs::write(&file, "old").unwrap();
            fs::set_permissions(&file, Permissions::from_mode(0o755)).unwrap();
            Place { folder, file }
        }

        fn names(&self) -> Vec<String> {
            let entries = fs::read_dir(self.folder.path()).unwrap();
            let mut names: Vec<_> = entries.map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
            names.sort();
            names
        }

        /// The old file is still the only one.
        fn untouched(&self) -> bool {
            fs::read(&self.file).unwrap() == b"old" && self.names() == ["sehatop"]
        }
    }

    fn sha256(content: &str) -> String {
        let file = tempfile::NamedTempFile::new().unwrap();
        fs::write(file.path(), content).unwrap();
        let output = crate::util::run(&["sha256sum", file.path().to_str().unwrap()], CHECK_LIMIT);
        output.stdout[..64].to_string()
    }

    /// A release with this program and this checksum file.
    fn release(program: &str, checksum: String) -> impl Fn(&str) -> Result<Vec<u8>, Trouble> {
        move |address| {
            assert!(address.starts_with("https://") && address.contains("/v0.3.1/"), "{address}");
            Ok(if address.ends_with(".sha256") { checksum.clone() } else { program.to_string() }.into_bytes())
        }
    }

    fn good_release(program: &str) -> impl Fn(&str) -> Result<Vec<u8>, Trouble> {
        release(program, format!("{}  sehatop\n", sha256(program)))
    }

    fn update(file: &Path, download: impl Fn(&str) -> Result<Vec<u8>, Trouble>) -> Result<Version, Trouble> {
        replace(NEW, file, BUILT_FOR, &AtomicBool::new(false), download)
    }

    #[test]
    fn only_three_plain_numbers_are_a_version() {
        let version = |text| Version::parse(text).map(|v| v.to_string());
        assert_eq!(version("v0.3.1").as_deref(), Some("0.3.1"));
        assert_eq!(version("10.20.30").as_deref(), Some("10.20.30"));
        for text in [
            "",
            "v",
            "vv0.3.1",
            "0.3",
            "0.3.1.4",
            "0.3.1-rc1",
            "0.3.x",
            "0..1",
            "+0.3.1",
            "0.03.1",
            " 0.3.1",
            "0.3.1\n",
            "0.3.4294967296",
            "../0.3.1",
            "0.3.1/../x",
        ] {
            assert_eq!(version(text), None, "{text:?}");
        }
        assert_eq!(RUNNING.to_string(), env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn versions_are_compared_as_numbers() {
        let sorted = ["0.2.9", "0.2.10", "0.3.0", "0.10.0", "1.0.0"].map(|v| Version::parse(v).unwrap());
        assert!(sorted.is_sorted());
    }

    #[test]
    fn only_a_line_with_a_version_is_an_answer() {
        for answer in ["0.3.1\n", "0.3.1", "0.3.1\r\n"] {
            assert_eq!(parse_newest(answer.as_bytes()), Some(NEW), "{answer:?}");
        }
        for answer in
            ["", "\n", "Not Found", "<!DOCTYPE html>\n<html>0.3.1</html>\n", "0.3.1\n0.3.2\n", "0.3"]
        {
            assert_eq!(parse_newest(answer.as_bytes()), None, "{answer:?}");
        }
        assert_eq!(parse_newest(&[0xff, b'\n']), None);
    }

    #[test]
    fn only_the_line_of_sha256sum_is_a_checksum() {
        let sum = "0123456789abcdef".repeat(4);
        assert_eq!(parse_checksum(format!("{sum}  sehatop\n").as_bytes()), Some(sum.clone()));
        assert_eq!(parse_checksum(format!("{}  sehatop", sum.to_uppercase()).as_bytes()), Some(sum.clone()));
        for text in [
            String::new(),
            sum.clone(),
            format!("{sum}  other"),
            format!("{}  sehatop", &sum[1..]),
            format!("{sum}0  sehatop"),
            format!("g{}  sehatop", &sum[1..]),
            format!("{sum}  sehatop\n{sum}  sehatop"),
        ] {
            assert_eq!(parse_checksum(text.as_bytes()), None, "{text:?}");
        }
        assert_eq!(parse_checksum(&[0xff; 80]), None);
    }

    #[test]
    fn a_new_version_takes_the_place_of_the_old_one() {
        let place = Place::new();
        fs::set_permissions(&place.file, Permissions::from_mode(0o4555)).unwrap();
        assert_eq!(update(&place.file, good_release(ANSWERS)).unwrap(), NEW);
        assert_eq!(fs::read_to_string(&place.file).unwrap(), ANSWERS);
        assert_eq!(place.names(), ["sehatop"]);
        let mode = place.file.metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o7777, 0o755, "as before, and its owner may write");
    }

    /// The app was open while the file was updated from another window.
    #[test]
    fn a_file_that_is_as_new_or_newer_stays() {
        for (current, stays) in
            [("0.3.1", true), ("0.4.0", true), ("0.10.0", true), ("0.3.0", false), ("nonsense", false)]
        {
            let place = Place::new();
            let program = format!("#!/bin/sh\n[ \"$1\" = --version ] && echo sehatop {current}\n");
            fs::write(&place.file, &program).unwrap();
            let result = update(&place.file, |address| {
                assert!(!stays, "nothing to download for {current}");
                good_release(ANSWERS)(address)
            });
            let (version, content) = if stays { (current, &*program) } else { ("0.3.1", ANSWERS) };
            assert_eq!(result.unwrap().to_string(), version);
            assert_eq!(fs::read_to_string(&place.file).unwrap(), content);
            assert_eq!(place.names(), ["sehatop"]);
        }
    }

    #[test]
    fn only_old_files_of_an_update_are_removed() {
        let place = Place::new();
        let folder = place.folder.path();
        let others = [
            ".sehatop-12-34.bak",
            ".sehatop-12-",
            ".sehatop--34",
            ".sehatop-12",
            ".sehatop-1a-34",
            ".sehatop-12-34-56",
            "sehatop-12-34",
        ];
        for name in others {
            fs::write(folder.join(name), "").unwrap();
        }
        std::os::unix::fs::symlink(&place.file, folder.join(".sehatop-1-1")).unwrap();
        fs::create_dir(folder.join(".sehatop-2-2")).unwrap();
        fs::write(folder.join(".sehatop-12-34"), "").unwrap();
        let all = place.names();
        remove_left_behind(folder, SystemTime::now() + LEFT_BEHIND / 2);
        assert_eq!(place.names(), all, "it may still be needed");
        remove_left_behind(folder, SystemTime::now() + LEFT_BEHIND * 2);
        let left: Vec<_> = all.into_iter().filter(|name| name != ".sehatop-12-34").collect();
        assert_eq!(place.names(), left);
    }

    #[test]
    fn an_update_first_removes_what_another_one_left_behind() {
        let place = Place::new();
        let old = File::create(place.folder.path().join(".sehatop-12-34")).unwrap();
        old.set_modified(SystemTime::now() - LEFT_BEHIND * 2).unwrap();
        assert!(update(&place.file, good_release(ANSWERS)).is_ok());
        assert_eq!(place.names(), ["sehatop"]);
    }

    #[test]
    fn a_folder_with_an_unusual_name_works_too() {
        let place = Place::new();
        let folder = place.folder.path().join("back\\slash and\nmore");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("sehatop"), "old").unwrap();
        assert!(update(&folder.join("sehatop"), good_release(ANSWERS)).is_ok());
        assert_eq!(fs::read_to_string(folder.join("sehatop")).unwrap(), ANSWERS);
    }

    #[test]
    fn a_symlink_stays_and_leads_to_the_new_version() {
        let (place, other) = (Place::new(), tempfile::tempdir().unwrap());
        let link = other.path().join("link");
        std::os::unix::fs::symlink(&place.file, &link).unwrap();
        assert!(update(&link, good_release(ANSWERS)).is_ok());
        assert_eq!(fs::read_link(&link).unwrap(), place.file);
        assert_eq!(fs::read_to_string(&place.file).unwrap(), ANSWERS);
        assert_eq!((place.names().len(), fs::read_dir(other.path()).unwrap().count()), (1, 1));
    }

    #[test]
    fn a_wrong_download_changes_nothing() {
        let place = Place::new();
        let other = format!("{}  sehatop\n", sha256("something else"));
        assert!(matches!(update(&place.file, release(ANSWERS, other)), Err(Trouble::Damaged)));
        let broken = release(ANSWERS, "not a checksum".into());
        assert!(matches!(update(&place.file, broken), Err(Trouble::BadAnswer)));
        for program in ["#!/bin/sh\necho sehatop 0.3.0\n", "#!/bin/sh\nexit 1\n", "not a program at all", ""]
        {
            let result = update(&place.file, good_release(program));
            assert!(matches!(result, Err(Trouble::DoesNotStart)), "{program:?}: {result:?}");
        }
        assert!(place.untouched());
    }

    #[test]
    fn a_failed_download_changes_nothing() {
        let place = Place::new();
        assert!(matches!(update(&place.file, |_| Err(Trouble::NoConnection)), Err(Trouble::NoConnection)));
        // The checksum arrives, the program doesn't. The old file is there all the time.
        let result = update(&place.file, |address| {
            assert_eq!(fs::read(&place.file).unwrap(), b"old");
            assert_eq!(place.names().len(), 2);
            if address.ends_with(".sha256") {
                good_release(ANSWERS)(address)
            } else {
                Err(Trouble::NoConnection)
            }
        });
        assert!(matches!(result, Err(Trouble::NoConnection)));
        assert!(place.untouched());
    }

    #[test]
    fn a_panic_leaves_no_file_behind() {
        let place = Place::new();
        let result = std::panic::catch_unwind(|| update(&place.file, |_| panic!("on purpose")));
        assert!(result.is_err());
        assert!(place.untouched());
    }

    #[test]
    fn stopping_changes_nothing() {
        let place = Place::new();
        let cancel = AtomicBool::new(false);
        // Stopped when everything has been downloaded, and later, while the new version starts.
        let result = replace(NEW, &place.file, BUILT_FOR, &cancel, |address| {
            cancel.store(!address.ends_with(".sha256"), Ordering::Relaxed);
            good_release(ANSWERS)(address)
        });
        assert!(matches!(result, Err(Trouble::Stopped)), "{result:?}");
        let cancel = AtomicBool::new(false);
        let started = place.folder.path().join("started");
        let slow = format!("#!/bin/sh\ntouch '{}'\nsleep 60\n", started.display());
        std::thread::scope(|threads| {
            threads.spawn(|| {
                let start = std::time::Instant::now();
                while !started.exists() && start.elapsed() < Duration::from_secs(20) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                cancel.store(true, Ordering::Relaxed);
            });
            let result = replace(NEW, &place.file, BUILT_FOR, &cancel, good_release(&slow));
            assert!(matches!(result, Err(Trouble::Stopped)), "{result:?}");
        });
        fs::remove_file(&started).unwrap();
        assert!(place.untouched());
    }

    #[test]
    fn what_makes_an_update_impossible_is_said_before_the_download() {
        let asked = RefCell::new(0);
        let count = |_: &str| {
            *asked.borrow_mut() += 1;
            Err(Trouble::NoConnection)
        };
        let place = Place::new();
        let result = replace(NEW, &place.file, "aarch64", &AtomicBool::new(false), count);
        assert!(matches!(result, Err(Trouble::NoFileFor("aarch64"))), "{result:?}");
        let result = update(&place.folder.path().join("sehatop (deleted)"), count);
        assert!(matches!(result, Err(Trouble::Gone)), "{result:?}");
        // Root may write everywhere, so there is nothing to see then.
        if !rustix::process::geteuid().is_root() {
            let folder = place.folder.path();
            fs::set_permissions(folder, Permissions::from_mode(0o555)).unwrap();
            let result = update(&place.file, count);
            fs::set_permissions(folder, Permissions::from_mode(0o755)).unwrap();
            assert!(
                matches!(&result, Err(Trouble::Closed(f)) if *f == folder.canonicalize().unwrap()),
                "{result:?}"
            );
        }
        assert_eq!(asked.take(), 0);
        assert!(place.untouched());
    }

    #[test]
    fn a_folder_of_the_system_needs_sudo() {
        use io::ErrorKind::{PermissionDenied, ReadOnlyFilesystem, StorageFull};
        let (file, folder) = (Path::new("/some/folder/sehatop"), Path::new("/some/folder"));
        let trouble = |kind: io::ErrorKind, owner, user| cannot_write(kind.into(), file, folder, owner, user);
        assert!(matches!(trouble(PermissionDenied, Some(0), 1000), Trouble::NeedsRoot(f) if f == file));
        // `sudo` can't help with the folder of somebody else, with a system that is an image, or when
        // this is root already.
        for (kind, owner, user) in [
            (PermissionDenied, Some(1000), 1000),
            (PermissionDenied, None, 1000),
            (PermissionDenied, Some(0), 0),
            (ReadOnlyFilesystem, Some(0), 1000),
        ] {
            assert!(matches!(trouble(kind, owner, user), Trouble::Closed(f) if f == folder));
        }
        assert!(matches!(trouble(StorageFull, Some(0), 1000), Trouble::Failed(_)));
    }

    #[test]
    fn every_trouble_is_a_sentence_in_both_languages() {
        for trouble in troubles() {
            let (en, id) = (trouble.text(En), trouble.text(Id));
            assert!(en != id && en.ends_with('.') && id.ends_with('.'), "{en} {id}");
        }
        let needs_root = Trouble::NeedsRoot("/usr/local/bin/sehatop".into()).text(En);
        assert!(needs_root.contains("`sudo /usr/local/bin/sehatop update`"), "{needs_root}");
    }
}
