//! Small helpers: running commands, reading sysfs, formatting.

use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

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
    let fail = |code| Output { code, stdout: String::new() };
    let Some((program, args)) = cmd.split_first() else { return fail(126) };
    let child = Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .env("LANG", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return fail(127),
        Err(_) => return fail(126),
    };
    let mut pipe = child.stdout.take().expect("stdout is piped");
    // Read in a thread, or a command that fills the pipe would wait for us forever.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = pipe.read_to_end(&mut bytes);
        let _ = tx.send(bytes);
    });
    let deadline = Instant::now() + timeout;
    let Ok(bytes) = rx.recv_timeout(timeout) else {
        kill_group(&mut child);
        return fail(124);
    };
    // stdout is closed, so the command is finishing; still honour the deadline.
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let stdout = String::from_utf8_lossy(&bytes).into_owned();
                return Output { code: status.code().unwrap_or(126), stdout };
            }
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            _ => {
                kill_group(&mut child);
                return fail(124);
            }
        }
    }
}

/// Kill a child started with `process_group(0)` together with everything it started, and reap it.
pub fn kill_group(child: &mut std::process::Child) {
    use rustix::process::{Pid, Signal, kill_process_group};
    if matches!(child.try_wait(), Ok(Some(_))) {
        return;
    }
    if let Some(pid) = Pid::from_raw(child.id() as i32) {
        let _ = kill_process_group(pid, Signal::KILL);
    }
    let _ = child.wait();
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
