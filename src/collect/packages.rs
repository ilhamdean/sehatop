//! Updates waiting in the system package manager and in Flatpak.

use std::sync::mpsc::Sender;
use std::time::Duration;

use crate::model::Updates;
use crate::util::{self, Output, run};

/// For checks that only read this machine's own package lists.
const LOCAL_LIMIT: Duration = Duration::from_secs(30);
/// Architectures of RPM packages on machines that can be a laptop.
const RPM_ARCHES: [&str; 7] = ["x86_64", "noarch", "i686", "i386", "aarch64", "armv7hl", "riscv64"];

/// `busy` is dropped as soon as there is only the network to wait for, which costs no CPU time.
pub(super) fn updates(busy: Sender<()>, network_limit: Duration) -> Updates {
    std::thread::scope(|scope| {
        let flatpak = scope.spawn(move || flatpak(network_limit));
        let (packages, command) = packages(busy, network_limit);
        Updates {
            packages,
            packages_command: command.map(str::to_string),
            flatpak: flatpak.join().unwrap_or_default(),
        }
    })
}

fn packages(busy: Sender<()>, network_limit: Duration) -> (Option<u32>, Option<&'static str>) {
    if util::has("apt") {
        let out = run(&["apt", "list", "--upgradable"], LOCAL_LIMIT);
        (out.ok().then(|| count_apt(&out.stdout)), Some("sudo apt upgrade"))
    } else if util::has("dnf") {
        let out = run(&["dnf", "-q", "check-update", "--cacheonly"], LOCAL_LIMIT);
        (dnf_updates(&out), Some("sudo dnf upgrade"))
    } else if util::has("pacman") {
        // checkupdates downloads the package lists.
        drop(busy);
        let count = util::has("checkupdates")
            .then(|| run(&["checkupdates"], network_limit))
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
        // There are some, so a count of 0 means that the list was not understood.
        100 => Some(count_dnf(&out.stdout)).filter(|n| *n > 0),
        _ => None,
    }
}

/// Counts the words `name.arch` at the start of a line, up to the list of replaced packages.
/// dnf 5 prints headings too, and dnf 4 breaks the line after a long name.
fn count_dnf(output: &str) -> u32 {
    let is_package = |line: &&str| {
        let name = line.split_whitespace().next().and_then(|word| word.rsplit_once('.'));
        name.is_some_and(|(_, arch)| RPM_ARCHES.contains(&arch))
    };
    let replaced = |line: &&str| line.trim_start().to_lowercase().starts_with("obsoleting");
    output.lines().take_while(|l| !replaced(l)).filter(is_package).count() as u32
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
fn flatpak(limit: Duration) -> Option<u32> {
    if !util::has("flatpak") {
        return None;
    }
    let out = run(&["flatpak", "remote-ls", "--updates", "--columns=application"], limit);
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
    fn dnf_counts_packages_up_to_the_replaced_ones() {
        let dnf4 = "\nkernel.x86_64    6.12.1-200.fc41    updates\n\
                    python3-a-package-with-a-very-long-name.noarch\n        1.2.3-4.fc41    updates\n\
                    Obsoleting Packages\nold.noarch  1.0  updates\n    older.noarch  0.9  @System\n";
        assert_eq!(dnf_updates(&output(100, dnf4)), Some(2));
        let dnf5 = "Upgrades\nkernel.x86_64 6.12.1-200.fc41 updates\nvim-minimal.x86_64 2:9.1-1.fc41 updates\n\n\
                    Obsoleting packages\nnew.noarch 1.0-1.fc41 updates\n  old.noarch 0.9-1.fc41 @System\n";
        assert_eq!(dnf_updates(&output(100, dnf5)), Some(2));
    }

    #[test]
    fn dnf_exit_codes() {
        assert_eq!(dnf_updates(&output(0, "")), Some(0));
        assert_eq!(dnf_updates(&output(1, "Error: no cache")), None);
        assert_eq!(dnf_updates(&output(100, "a list in some new format\n")), None);
    }

    #[test]
    fn pacman_exit_codes() {
        assert_eq!(pacman_updates(&output(0, "linux 6.1-1 -> 6.2-1\n")), Some(1));
        assert_eq!(pacman_updates(&output(2, "")), Some(0));
        assert_eq!(pacman_updates(&output(1, "")), None);
    }
}
