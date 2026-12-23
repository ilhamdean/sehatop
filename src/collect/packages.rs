//! Updates waiting in the system package manager and in Flatpak.

use std::time::Duration;

use crate::model::Updates;
use crate::util::{self, Output, run};

const APT_TIMEOUT: Duration = Duration::from_secs(30);
/// These may go over the network.
const SLOW_TIMEOUT: Duration = Duration::from_secs(60);

pub(super) fn updates() -> Updates {
    std::thread::scope(|scope| {
        let flatpak = scope.spawn(flatpak);
        let (packages, command) = packages();
        Updates {
            packages,
            packages_command: command.map(str::to_string),
            flatpak: flatpak.join().unwrap_or_default(),
        }
    })
}

fn packages() -> (Option<u32>, Option<&'static str>) {
    if util::has("apt") {
        let out = run(&["apt", "list", "--upgradable"], APT_TIMEOUT);
        (out.ok().then(|| count_apt(&out.stdout)), Some("sudo apt upgrade"))
    } else if util::has("dnf") {
        let out = run(&["dnf", "-q", "check-update", "--cacheonly"], SLOW_TIMEOUT);
        (dnf_updates(&out), Some("sudo dnf upgrade"))
    } else if util::has("pacman") {
        let count = util::has("checkupdates")
            .then(|| run(&["checkupdates"], SLOW_TIMEOUT))
            .and_then(|out| pacman_updates(&out));
        (count, Some("sudo pacman -Syu"))
    } else {
        (None, None)
    }
}

fn count_apt(output: &str) -> u32 {
    output.lines().filter(|l| l.contains("[upgradable")).count() as u32
}

/// Exit code 100 means "there are updates", 0 means none; anything else is a failure.
fn dnf_updates(out: &Output) -> Option<u32> {
    match out.code {
        0 => Some(0),
        100 => Some(count_dnf(&out.stdout)),
        _ => None,
    }
}

/// Lines of `name.arch  version  repository`, up to the list of replaced packages.
fn count_dnf(output: &str) -> u32 {
    output
        .lines()
        .take_while(|l| !l.starts_with("Obsoleting"))
        .filter(|l| {
            let fields: Vec<&str> = l.split_whitespace().collect();
            fields.len() == 3 && fields[0].contains('.')
        })
        .count() as u32
}

/// `checkupdates` exits with 2 when there is nothing to update.
fn pacman_updates(out: &Output) -> Option<u32> {
    match out.code {
        0 => Some(count_lines(&out.stdout)),
        2 => Some(0),
        _ => None,
    }
}

fn count_lines(output: &str) -> u32 {
    output.lines().filter(|l| !l.trim().is_empty()).count() as u32
}

/// `None` without Flatpak or when the remotes cannot be reached.
fn flatpak() -> Option<u32> {
    if !util::has("flatpak") {
        return None;
    }
    let out = run(&["flatpak", "remote-ls", "--updates", "--columns=application"], SLOW_TIMEOUT);
    out.ok().then(|| count_lines(&out.stdout))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output(code: i32, stdout: &str) -> Output {
        Output { code, stdout: stdout.to_string() }
    }

    #[test]
    fn apt_counts_only_upgradable_lines() {
        let out = "Listing...\nvim/noble 2:9.1 amd64 [upgradable from: 2:9.0]\n";
        assert_eq!(count_apt(out), 1);
        assert_eq!(count_apt("Listing...\n"), 0);
    }

    #[test]
    fn dnf_stops_at_replaced_packages() {
        let out = "\nkernel.x86_64    6.12.1-200.fc41    updates\nvim-minimal.x86_64  2:9.1  updates\n\
                   Obsoleting Packages\nold.noarch  1.0  updates\n    older.noarch  0.9  @System\n";
        assert_eq!(dnf_updates(&output(100, out)), Some(2));
        assert_eq!(dnf_updates(&output(0, "")), Some(0));
        assert_eq!(dnf_updates(&output(1, "Error: no cache")), None);
    }

    #[test]
    fn pacman_exit_codes() {
        assert_eq!(pacman_updates(&output(0, "linux 6.1-1 -> 6.2-1\n")), Some(1));
        assert_eq!(pacman_updates(&output(2, "")), Some(0));
        assert_eq!(pacman_updates(&output(1, "")), None);
    }
}
