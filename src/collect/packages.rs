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
        let has_flatpak = util::has("flatpak");
        let flatpak = scope.spawn(move || if has_flatpak { flatpak(network_limit) } else { None });
        let (packages, held_back, command) = packages(busy, network_limit);
        Updates {
            held_back,
            packages,
            packages_command: command.map(str::to_string),
            flatpak: flatpak.join().unwrap_or_default(),
            has_flatpak,
        }
    })
}

/// How many wait, how many are held back (only apt tells), and the command that installs them.
fn packages(busy: Sender<()>, network_limit: Duration) -> (Option<u32>, Option<u32>, Option<&'static str>) {
    if util::has("apt-get") {
        // Only simulated. `apt list --upgradable` would also name what `apt upgrade` holds back,
        // such as updates that Ubuntu gives to a few people first.
        let upgrade = ["apt-get", "-s", "-o", "Debug::NoLocking=1", "--with-new-pkgs", "upgrade"];
        let out = run(&upgrade, LOCAL_LIMIT);
        let count = out.ok().then(|| count_apt(&out.stdout));
        (count, count.and_then(|_| held_back(&out.stdout)), Some("sudo apt upgrade"))
    } else if util::has("dnf") {
        let out = run(&["dnf", "-q", "check-update", "--cacheonly"], LOCAL_LIMIT);
        (dnf_updates(&out), None, Some("sudo dnf upgrade"))
    } else if util::has("pacman") {
        // checkupdates downloads the package lists.
        drop(busy);
        let count = util::has("checkupdates")
            .then(|| run(&["checkupdates"], network_limit))
            .and_then(|out| pacman_updates(&out));
        (count, None, Some("sudo pacman -Syu"))
    } else {
        (None, None, None)
    }
}

/// Command that installs a package which has the same name everywhere.
pub(super) fn install_command(package: &str) -> Option<String> {
    install_with(package, util::has)
}

fn install_with(package: &str, has: impl Fn(&str) -> bool) -> Option<String> {
    let managers = [
        ("apt-get", "sudo apt install"),
        ("dnf", "sudo dnf install"),
        ("pacman", "sudo pacman -S"),
        ("zypper", "sudo zypper install"),
    ];
    let (_, install) = managers.into_iter().find(|(program, _)| has(program))?;
    Some(format!("{install} {package}"))
}

/// Lines of `Inst name [old version] (new version ...)`. Without the old version it is a package
/// that an update brings along, not an update.
fn count_apt(output: &str) -> u32 {
    let is_update = |line: &&str| {
        let mut words = line.split_whitespace();
        words.next() == Some("Inst") && words.nth(1).is_some_and(|word| word.starts_with('['))
    };
    output.lines().filter(is_update).count() as u32
}

/// "0 upgraded, 0 newly installed, 0 to remove and 2 not upgraded."
fn held_back(output: &str) -> Option<u32> {
    let summary = output.lines().find_map(|line| line.trim_end().strip_suffix(" not upgraded."))?;
    summary.rsplit(' ').next()?.parse().ok()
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

/// `None` when the remotes cannot be reached.
fn flatpak(limit: Duration) -> Option<u32> {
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
    fn installing_a_package() {
        let on = |manager: &'static str| install_with("smartmontools", |program| program == manager);
        assert_eq!(on("apt-get").as_deref(), Some("sudo apt install smartmontools"));
        assert_eq!(on("dnf").as_deref(), Some("sudo dnf install smartmontools"));
        assert_eq!(on("pacman").as_deref(), Some("sudo pacman -S smartmontools"));
        assert_eq!(on("zypper").as_deref(), Some("sudo zypper install smartmontools"));
        assert_eq!(on("something-else"), None);
    }

    #[test]
    fn apt_tells_what_it_holds_back() {
        let log = "Calculating upgrade...\nThe following packages have been kept back:\n  a b\n\
                   0 upgraded, 0 newly installed, 0 to remove and 2 not upgraded.\n";
        assert_eq!((count_apt(log), held_back(log)), (0, Some(2)));
        assert_eq!(held_back("3 upgraded, 1 newly installed, 0 to remove and 0 not upgraded."), Some(0));
        assert_eq!(held_back(""), None);
    }

    #[test]
    fn apt_counts_only_what_an_upgrade_would_replace() {
        let out = "\
Reading package lists...
The following upgrades have been deferred due to phasing:
  libheld
The following packages have been kept back:
  kept
The following NEW packages will be installed:
  linux-image-6.8.0-51-generic
The following packages will be upgraded:
  linux-image-generic vim
2 upgraded, 1 newly installed, 0 to remove and 2 not upgraded.
Inst linux-image-6.8.0-51-generic (6.8.0-51.52 Ubuntu:24.04/noble-updates [amd64])
Inst linux-image-generic [6.8.0-50.51] (6.8.0-51.52 Ubuntu:24.04/noble-updates [amd64])
Inst vim [2:9.0] (2:9.1 Ubuntu:24.04/noble-updates [amd64])
Conf vim (2:9.1 Ubuntu:24.04/noble-updates [amd64])
";
        assert_eq!(count_apt(out), 2);
        assert_eq!(count_apt("0 upgraded, 0 newly installed, 0 to remove and 2 not upgraded.\n"), 0);
        assert_eq!(count_apt("Inst\nInst x\n"), 0);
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
