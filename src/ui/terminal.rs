//! Taking over the terminal, lending it to a command for a while, and always giving it back.

use std::fs::File;
use std::io::{self, Stdout, Write, stdout};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::crossterm::cursor::{MoveTo, Show};
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{
    Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use rustix::termios::{OptionalActions, Termios, tcgetattr, tcsetattr};

use crate::lang::Lang;

/// The app's own screen is showing. Leaving it twice would move the cursor over the text below.
static OPEN: AtomicBool = AtomicBool::new(false);

/// How the terminal was set when the app started. A command that was stopped at a password prompt
/// can leave it without echo, and what crossterm saves after that would be the broken state.
static MODE: OnceLock<Termios> = OnceLock::new();

fn tty() -> io::Result<File> {
    File::open("/dev/tty")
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
    // A console without a second screen would keep the old text between ours.
    execute!(stdout(), EnterAlternateScreen, Clear(ClearType::All))
}

/// Errors are ignored: this also runs when the terminal is already gone.
pub fn restore() {
    let _ = disable_raw_mode();
    if let (Some(mode), Ok(tty)) = (MODE.get(), tty()) {
        let _ = tcsetattr(tty, OptionalActions::Now, mode);
    }
    if OPEN.swap(false, Relaxed) {
        // The same console would otherwise mix what follows with the last frame.
        let _ = execute!(stdout(), Clear(ClearType::All), MoveTo(0, 0), LeaveAlternateScreen, Show);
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
    say(&format!("\n$ {command}\n"));
    let result = run_in_shell(command, lang);
    if let Err(why) = &result {
        say(&format!("\n{why}."));
    }
    result
}

fn run_in_shell(command: &str, lang: Lang) -> Result<(), String> {
    let status = Command::new("sh").arg("-c").arg(command).status();
    // Without a code it was stopped, for example with Ctrl+C.
    match status.ok().and_then(|s| s.code()) {
        Some(0) => Ok(()),
        // Saying no to apt's question ends with a code too.
        Some(_) => Err(lang.t("Stopped, or ended with an error", "Dibatalkan, atau ada kesalahan").into()),
        None => Err(lang.t("The command did not finish", "Perintahnya tidak selesai").into()),
    }
}

/// The same for a command whose output is for the app. What it says to the user stays visible.
pub fn read_visibly(command: &[&str]) -> Option<String> {
    say(&format!("\n$ {}\n", command.join(" ")));
    let (program, args) = command.split_first()?;
    let output = Command::new(program)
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

    #[test]
    fn an_error_is_not_called_unfinished() {
        assert_eq!(run_in_shell("true", En), Ok(()));
        assert_eq!(run_in_shell("exit 3", En), Err("Stopped, or ended with an error".into()));
        assert_eq!(run_in_shell("exit 3", Id), Err("Dibatalkan, atau ada kesalahan".into()));
        assert_eq!(run_in_shell("kill -KILL $$", En), Err("The command did not finish".into()));
    }
}
