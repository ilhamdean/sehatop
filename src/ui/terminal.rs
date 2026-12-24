//! Taking over the terminal, lending it to a command for a while, and always giving it back.

use std::fmt;
use std::fs::File;
use std::io::{self, Stdout, Write, stdout};
use std::process::{self, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::crossterm::Command;
use ratatui::crossterm::cursor::{MoveTo, Show};
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{
    self, Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use rustix::termios::{OptionalActions, Termios, tcgetattr, tcsetattr};

use super::text::wrap;
use crate::lang::Lang;

/// The app's own screen is showing. Leaving it twice would move the cursor over the text below.
static OPEN: AtomicBool = AtomicBool::new(false);

/// How the terminal was set when the app started. A command that was stopped at a password prompt
/// can leave it without echo, and what crossterm saves after that would be the broken state.
static MODE: OnceLock<Termios> = OnceLock::new();

fn tty() -> io::Result<File> {
    File::open("/dev/tty")
}

/// Clicks and the wheel (1000), told in a form that has no limit on the size of the window (1006).
/// Crossterm's own command also asks for every movement of the pointer, which would wake the app
/// all the time.
struct MouseReports {
    on: bool,
}

impl Command for MouseReports {
    fn write_ansi(&self, f: &mut impl fmt::Write) -> fmt::Result {
        f.write_str(if self.on { "\x1b[?1000h\x1b[?1006h" } else { "\x1b[?1006l\x1b[?1000l" })
    }
}

/// The app's screen. The user's terminal comes back when this is dropped.
pub struct Screen {
    pub terminal: Terminal<CrosstermBackend<Stdout>>,
    /// A command has the terminal now, so Ctrl+C is meant for that command.
    pub lent: Arc<AtomicBool>,
}

impl Screen {
    pub fn open() -> io::Result<Screen> {
        restore_on_panic();
        if let Ok(mode) = tty().and_then(|tty| Ok(tcgetattr(tty)?)) {
            let _ = MODE.set(mode);
        }
        let opened = take_over().and_then(|()| Terminal::new(CrosstermBackend::new(stdout())));
        match opened {
            Ok(terminal) => Ok(Screen { terminal, lent: Arc::default() }),
            Err(e) => {
                restore();
                Err(e)
            }
        }
    }

    /// Give the terminal back, do `work` in it, and return to the app.
    pub fn lend<T>(&mut self, work: impl FnOnce() -> T) -> io::Result<T> {
        self.lent.store(true, Relaxed);
        restore();
        let result = work();
        take_over()?;
        forget_typed_keys()?;
        // Forget what was on the screen, so the next frame is drawn in full. `Terminal::clear`
        // would first ask the terminal for the cursor position, which not every one answers.
        let size = self.terminal.size()?;
        self.terminal.resize(size.into())?;
        self.lent.store(false, Relaxed);
        Ok(result)
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        restore();
    }
}

fn take_over() -> io::Result<()> {
    enable_raw_mode()?;
    OPEN.store(true, Relaxed);
    enter(&mut stdout())
}

fn enter(out: &mut impl Write) -> io::Result<()> {
    // A console without a second screen would keep the old text between ours.
    execute!(out, EnterAlternateScreen, Clear(ClearType::All), MouseReports { on: true })
}

fn leave(out: &mut impl Write) -> io::Result<()> {
    // The same console would otherwise mix what follows with the last frame.
    let clean = Clear(ClearType::All);
    execute!(out, MouseReports { on: false }, clean, MoveTo(0, 0), LeaveAlternateScreen, Show)
}

/// Errors are ignored: this also runs when the terminal is already gone.
pub fn restore() {
    let _ = disable_raw_mode();
    if let (Some(mode), Ok(tty)) = (MODE.get(), tty()) {
        let _ = tcsetattr(tty, OptionalActions::Now, mode);
    }
    if OPEN.swap(false, Relaxed) {
        let _ = leave(&mut stdout());
    }
}

/// A panic in the app gives the terminal back first, so its message can be read. A panic in a
/// background thread must not write into the running app; its work just ends.
fn restore_on_panic() {
    let ui = std::thread::current().id();
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if std::thread::current().id() == ui {
            restore();
            before(info);
        }
    }));
}

/// Run a command where the user can see it and type a password. Call this inside `Screen::lend`.
/// `Err` holds a sentence for the user.
pub fn run_visibly(command: &str, lang: Lang) -> Result<(), String> {
    introduce(command, lang);
    let result = run_in_shell(command, lang);
    if let Err(why) = &result {
        say(&format!("\n{why}."));
    }
    result
}

/// The app is gone from the screen now. Say what comes, and what a password prompt keeps to itself.
fn introduce(command: &str, lang: Lang) {
    let width = terminal::size().map_or(80, |(width, _)| width);
    let text = wrap(introduction(command, lang), width.into()).join("\n");
    say(&format!("\n{text}\n\n$ {command}\n"));
}

fn introduction(command: &str, lang: Lang) -> &'static str {
    if command.contains("sudo ") {
        lang.t(
            "This command needs your password. Nothing appears while you type it. Ctrl+C stops the command.",
            "Perintah ini butuh kata sandimu. Saat diketik memang tidak ada yang muncul. Tekan Ctrl+C \
             kalau mau berhenti.",
        )
    } else {
        lang.t(
            "sehatop runs this command for you. Ctrl+C stops it.",
            "sehatop menjalankan perintah ini untukmu. Tekan Ctrl+C kalau mau berhenti.",
        )
    }
}

fn run_in_shell(command: &str, lang: Lang) -> Result<(), String> {
    let status = process::Command::new("sh").arg("-c").arg(command).status();
    // Without a code it was stopped, for example with Ctrl+C.
    match status.ok().and_then(|s| s.code()) {
        Some(0) => Ok(()),
        // Saying no to apt's question ends with a code too.
        Some(_) => Err(lang
            .t("The command was stopped or ended with an error", "Perintahnya dibatalkan atau ada kesalahan")
            .into()),
        None => Err(lang.t("The command did not finish", "Perintahnya tidak selesai").into()),
    }
}

/// The same for a command whose output is for the app. What it says to the user stays visible.
pub fn read_visibly(command: &[&str], lang: Lang) -> Option<String> {
    introduce(&command.join(" "), lang);
    let (program, args) = command.split_first()?;
    let output = process::Command::new(program)
        .args(args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .output()
        .ok()?;
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

pub fn say(text: &str) {
    let mut out = stdout();
    let _ = writeln!(out, "{text}");
    let _ = out.flush();
}

/// Keep the command's output on the screen until the user has read it.
pub fn wait_for_enter(lang: Lang) {
    say(&format!("\n{}", lang.t("Press Enter to go back", "Tekan Enter untuk kembali")));
    // Raw mode, so Escape and Ctrl+C work here as well.
    let _ = enable_raw_mode();
    let _ = read_until_enter();
}

/// Keys typed while a command was running were not meant for what comes after it.
fn forget_typed_keys() -> io::Result<()> {
    while event::poll(Duration::ZERO)? {
        event::read()?;
    }
    Ok(())
}

fn read_until_enter() -> io::Result<()> {
    forget_typed_keys()?;
    loop {
        let Event::Key(key) = event::read()? else { continue };
        let ctrl_c = key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL);
        if key.kind != KeyEventKind::Release && (ctrl_c || matches!(key.code, KeyCode::Enter | KeyCode::Esc))
        {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::Lang::{En, Id};

    /// The private modes in this output, such as "1000h" for one that was turned on.
    fn modes(write: fn(&mut Vec<u8>) -> io::Result<()>) -> Vec<String> {
        let mut out = Vec::new();
        write(&mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        let end = |rest: &str| rest.find(['h', 'l']).unwrap() + 1;
        text.split("\x1b[?").skip(1).map(|rest| rest[..end(rest)].to_string()).collect()
    }

    #[test]
    fn the_terminal_gets_back_every_mode_that_was_turned_on() {
        let (on, off) = (modes(enter), modes(leave));
        assert_eq!(on, ["1049h", "1000h", "1006h"]);
        for mode in on {
            assert!(off.contains(&mode.replace('h', "l")), "{mode} stays on: {off:?}");
        }
        // 1002 and 1003 would report every movement.
        assert!(!off.iter().any(|mode| mode.starts_with("1002") || mode.starts_with("1003")));
    }

    #[test]
    fn only_a_command_with_sudo_is_said_to_need_a_password() {
        assert!(introduction("sudo dnf upgrade && flatpak update", En).contains("needs your password"));
        assert!(introduction("echo 80 | sudo tee /sys/x", Id).contains("kata sandimu"));
        assert!(!introduction("flatpak update", En).contains("password"));
    }

    #[test]
    fn an_error_is_not_called_unfinished() {
        assert_eq!(run_in_shell("true", En), Ok(()));
        assert_eq!(run_in_shell("exit 3", En), Err("The command was stopped or ended with an error".into()));
        assert_eq!(run_in_shell("exit 3", Id), Err("Perintahnya dibatalkan atau ada kesalahan".into()));
        assert_eq!(run_in_shell("kill -KILL $$", En), Err("The command did not finish".into()));
    }
}
