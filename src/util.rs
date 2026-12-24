//! Small helpers: running commands, reading sysfs, formatting.

use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, WaitIdStatus, kill_process_group, waitid};

use crate::checks;

pub struct Output {
    /// Exit code. 127 = command missing, 124 = timed out, 126 = could not run.
    pub code: i32,
    pub stdout: String,
}

impl Output {
    pub fn ok(&self) -> bool {
        self.code == 0
    }
}

/// Run a command and return its output. Never panics and never waits longer than `timeout`:
/// the whole process group is killed then. stderr is dropped, and the locale is C.
pub fn run(cmd: &[&str], timeout: Duration) -> Output {
    let Some((program, args)) = cmd.split_first() else { return Output { code: 126, stdout: String::new() } };
    let (code, bytes) = run_until(Command::new(program).args(args), timeout, &AtomicBool::new(false));
    Output { code, stdout: String::from_utf8_lossy(&bytes).into_owned() }
}

/// Why a command that should change something did not do it.
#[derive(Debug, PartialEq)]
pub enum Failure {
    Missing,
    TimedOut,
    /// It ended with an error. This is what it said about it, if anything.
    Error(Option<String>),
}

/// Run a command that changes something, and find out why when it fails.
pub fn attempt(cmd: &[&str], timeout: Duration) -> Result<(), Failure> {
    // Nobody reads what it prints when it works, so the errors take the place of the output.
    let errors_only = ["sh", "-c", "exec \"$0\" \"$@\" 2>&1 >/dev/null"];
    let out = run(&[&errors_only, cmd].concat(), timeout);
    match out.code {
        0 => Ok(()),
        127 => Err(Failure::Missing),
        124 => Err(Failure::TimedOut),
        _ => Err(Failure::Error(last_words(&out.stdout))),
    }
}

/// These lines come last but only point to something else: the help, a log, a new version.
const POINTERS: [&str; 3] = ["--help", "complete log of this run", "[notice]"];
/// As much of a message as still reads like a part of a sentence.
const LONGEST_WORDS: usize = 100;

/// The last line that says something. Those before it are often only the way to the error.
fn last_words(text: &str) -> Option<String> {
    let says_something = |line: &String| {
        line.contains(char::is_alphabetic) && !POINTERS.iter().any(|pointer| line.contains(pointer))
    };
    let line = text.split(['\n', '\r']).rev().map(plain).find(says_something)?;
    Some(checks::fit(line.trim_end_matches('.'), LONGEST_WORDS))
}

/// The text without colours, control characters, and invisible ones that could turn it around.
/// Nobody knows what a command prints.
fn plain(line: &str) -> String {
    let mut text = String::new();
    let mut letters = line.chars();
    while let Some(letter) = letters.next() {
        match letter {
            // Colours and movements end with a letter, the name of the window with a control character.
            '\x1b' => match letters.next() {
                Some('[') => drop(letters.find(|c| ('@'..='~').contains(c))),
                Some(']') => drop(letters.find(|c| c.is_control())),
                _ => {}
            },
            '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' => {}
            letter if letter.is_control() => text.push(' '),
            letter => text.push(letter),
        }
    }
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The same as `run` for output that isn't text, and it also ends soon after `cancel` is set, with 130.
pub fn run_until(command: &mut Command, timeout: Duration, cancel: &AtomicBool) -> (i32, Vec<u8>) {
    // Short enough that stopping feels immediate.
    const STEP: Duration = Duration::from_millis(50);
    let fail = |code| (code, Vec::new());
    let group = Group::spawn(
        command
            .env("LC_ALL", "C")
            .env("LANG", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null()),
    );
    let mut group = match group {
        Ok(g) => g,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return fail(127),
        Err(_) => return fail(126),
    };
    let mut pipe = group.stdout().expect("stdout is piped");
    // Read in a thread, or a command that fills the pipe would wait for us forever.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = pipe.read_to_end(&mut bytes);
        let _ = tx.send(bytes);
    });
    let deadline = Instant::now() + timeout;
    let over = || match deadline.saturating_duration_since(Instant::now()) {
        _ if cancel.load(Ordering::Relaxed) => Err(130),
        Duration::ZERO => Err(124),
        left => Ok(left),
    };
    let bytes = loop {
        // Returning early drops the group, which kills it.
        let left = match over() {
            Ok(left) => left,
            Err(code) => return fail(code),
        };
        if let Ok(bytes) = rx.recv_timeout(left.min(STEP)) {
            break bytes;
        }
    };
    // stdout is closed, so the command is finishing; still honour the deadline.
    while !group.ended() {
        if let Err(code) = over() {
            return fail(code);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    (group.finish().and_then(|status| status.code()).unwrap_or(126), bytes)
}

/// A command and everything it starts, as one process group. The whole group is killed when this
/// goes out of scope, so also after a panic, unless `finish` was called.
///
/// The number of a process is free for others once its exit status was collected, and a signal
/// could then reach a stranger. So the status is only looked at until the last signal was sent,
/// and `Child::try_wait`, which collects it, is not used here.
pub struct Group {
    child: Child,
    collected: bool,
}

impl Group {
    pub fn spawn(command: &mut Command) -> std::io::Result<Group> {
        Ok(Group { child: command.process_group(0).spawn()?, collected: false })
    }

    pub fn stdout(&mut self) -> Option<ChildStdout> {
        self.child.stdout.take()
    }

    /// Has the command itself ended? What it started may still run.
    pub fn ended(&self) -> bool {
        !matches!(self.look(), Ok(None))
    }

    /// Wait for the command and return its status. What it left running stays.
    pub fn finish(mut self) -> Option<ExitStatus> {
        self.collected = true;
        self.child.wait().ok()
    }

    /// The status if the command has ended, without collecting it. An error means that somebody
    /// else collected it, as the kernel does when SIGCHLD is ignored.
    fn look(&self) -> rustix::io::Result<Option<WaitIdStatus>> {
        let only_look = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
        waitid(WaitId::Pid(Pid::from_child(&self.child)), only_look)
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        if self.collected || self.look().is_err() {
            return;
        }
        let _ = kill_process_group(Pid::from_child(&self.child), Signal::KILL);
        let _ = self.child.wait();
    }
}

/// Is this command on `$PATH`?
pub fn has(cmd: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path).any(|dir| {
            dir.join(cmd).metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
    })
}

/// Trimmed text of a small file, or `None` if it is missing or unreadable.
pub fn read(path: impl AsRef<Path>) -> Option<String> {
    std::fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

pub fn read_num(path: impl AsRef<Path>) -> Option<f64> {
    read(path)?.parse().ok()
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// Shorten the home folder to `~` for display.
pub fn tilde(path: &Path) -> String {
    match path.strip_prefix(home()) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

/// Bytes scaled to a decimal unit.
pub fn scale(bytes: u64) -> (f64, &'static str) {
    let mut value = bytes as f64;
    for unit in ["B", "kB", "MB", "GB"] {
        // 999.95 would print as "1,000.0", so move up a unit just before that.
        if value < 999.95 {
            return (value, unit);
        }
        value /= 1000.0;
    }
    (value, "TB")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_reports_missing_commands_and_timeouts() {
        assert_eq!(run(&["definitely-not-a-command"], Duration::from_secs(1)).code, 127);
        assert_eq!(run(&[], Duration::from_secs(1)).code, 126);
        let start = Instant::now();
        // The child of the shell keeps the pipe open, so only a group kill ends this in time.
        assert_eq!(run(&["sh", "-c", "sleep 20 & sleep 20"], Duration::from_millis(200)).code, 124);
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn a_failed_attempt_tells_why() {
        const LONG: Duration = Duration::from_secs(10);
        let shell = |script: &str| attempt(&["sh", "-c", script], LONG);
        let error = |text: &str| Err(Failure::Error(Some(text.to_string())));
        assert_eq!(shell("echo fine; echo careful >&2"), Ok(()));
        let full = "echo 'half of it'; echo Reading >&2; echo 'No room left.' >&2; exit 3";
        assert_eq!(shell(full), error("No room left"));
        assert_eq!(shell("echo 'not about the error'; exit 1"), Err(Failure::Error(None)));
        assert_eq!(attempt(&["definitely-not-a-command"], LONG), Err(Failure::Missing));
        assert_eq!(attempt(&["sleep", "20"], Duration::from_millis(100)), Err(Failure::TimedOut));
        // A command gets its words as they are, whatever a shell would make of them.
        assert_eq!(attempt(&["test", "a  $HOME *", "=", "a  $HOME *"], LONG), Ok(()));
    }

    #[test]
    fn the_last_words_of_a_command_are_safe_to_show() {
        let last = |text: &str| last_words(text).unwrap_or_default();
        assert_eq!(last("Reading\nERROR: no such profile.\n\n  \n"), "ERROR: no such profile");
        let npm = "npm error code EACCES\nnpm error A complete log of this run can be found in: /x";
        assert_eq!(last(npm), "npm error code EACCES");
        assert_eq!(last("unknown flag: --all\nSee 'docker builder prune --help'.\n"), "unknown flag: --all");
        assert_eq!(last("10%\r20%\rDisk is full\r\n----\n"), "Disk is full");
        // Colours, the name of the window, a bell, and text that runs from right to left.
        let wild = "\x1b[1;31mError:\x1b[0m\x1b]0;evil\x07 it\x07 \u{202e}failed\u{202c}\tnow\x1b[2K";
        assert_eq!(last(wild), "Error: it failed now");
        assert_eq!(last_words("\x1b[2J\n \n"), None);
        let long = last(&"very ".repeat(5000));
        assert!(long.chars().count() <= LONGEST_WORDS && long.ends_with("very…"), "{long}");
    }

    /// Not there any more, or dead and waiting to be collected by its parent.
    fn gone(id: &str) -> bool {
        let stat = Path::new("/proc").join(id).join("stat");
        let ended = || read(&stat).is_none_or(|s| s.contains(") Z ") || s.contains(") X "));
        let start = Instant::now();
        while !ended() && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        ended()
    }

    /// A shell that starts a second process. Returns the id of the second one.
    fn group(script: &str) -> (Group, String) {
        use std::io::{BufRead, BufReader};
        let mut group = Group::spawn(Command::new("sh").args(["-c", script]).stdout(Stdio::piped())).unwrap();
        let mut id = String::new();
        BufReader::new(group.stdout().unwrap()).read_line(&mut id).unwrap();
        (group, id.trim().to_string())
    }

    #[test]
    fn a_group_ends_with_everything_it_started() {
        let (running, id) = group("sleep 60 & echo $!; wait");
        assert!(!running.ended());
        drop(running);
        assert!(gone(&id));
    }

    #[test]
    fn a_group_ends_also_when_its_first_process_is_gone_already() {
        let (left, id) = group("sleep 60 & echo $!");
        while !left.ended() {
            std::thread::sleep(Duration::from_millis(5));
        }
        // Looking twice must not collect the status, or the group could not be killed any more.
        assert!(left.ended());
        assert!(Path::new("/proc").join(&id).exists());
        drop(left);
        assert!(gone(&id));
    }

    #[test]
    fn a_group_ends_when_its_owner_panics() {
        let (group, id) = group("sleep 60 & echo $!; wait");
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _group = group;
            panic!("on purpose");
        }));
        assert!(result.is_err());
        assert!(gone(&id));
    }

    #[test]
    fn a_finished_group_leaves_its_background_processes_alone() {
        let (group, id) = group("sleep 20 & echo $!; exit 3");
        assert_eq!(group.finish().and_then(|s| s.code()), Some(3));
        assert!(Path::new("/proc").join(&id).exists());
    }

    #[test]
    fn a_timeout_also_ends_what_an_ended_command_left_behind() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("id");
        // The shell ends at once. Its child keeps the pipe open.
        let script = "sleep 60 & echo $! > \"$0\"; exit 0";
        let out = run(&["sh", "-c", script, file.to_str().unwrap()], Duration::from_secs(2));
        assert_eq!(out.code, 124);
        assert!(gone(&read(&file).unwrap()));
    }

    #[test]
    fn a_command_ends_soon_after_it_was_cancelled() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("id");
        let cancel = AtomicBool::new(false);
        let start = Instant::now();
        std::thread::scope(|threads| {
            threads.spawn(|| {
                while read(&file).is_none_or(|id| id.is_empty()) && start.elapsed() < Duration::from_secs(20)
                {
                    std::thread::sleep(Duration::from_millis(5));
                }
                cancel.store(true, Ordering::Relaxed);
            });
            let mut command = Command::new("sh");
            command.args(["-c", "sleep 60 & echo $! > \"$0\"; wait"]).arg(&file);
            assert_eq!(run_until(&mut command, Duration::from_secs(30), &cancel), (130, Vec::new()));
        });
        assert!(start.elapsed() < Duration::from_secs(25));
        assert!(gone(&read(&file).unwrap()));
    }

    #[test]
    fn run_returns_output_larger_than_a_pipe() {
        let out =
            run(&["sh", "-c", "head -c 300000 /dev/zero | tr '\\0' x; exit 3"], Duration::from_secs(10));
        assert_eq!((out.code, out.stdout.len()), (3, 300_000));
    }

    #[test]
    fn units_change_before_four_digits() {
        assert_eq!(scale(999), (999.0, "B"));
        assert_eq!(scale(999_960_000).1, "GB");
        assert_eq!(scale(2_000_000_000_000).1, "TB");
    }
}
