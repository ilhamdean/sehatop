//! What the system journal says about the last week. Each question is its own `journalctl`
//! run, filtered by journalctl itself, because reading whole logs takes seconds.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::LazyLock;
use std::time::Duration;

use chrono::{DateTime, FixedOffset, NaiveDateTime, TimeDelta};
use regex_lite::Regex;

use super::disk::{nvme_controller, own_devices};
use super::entries;
use crate::model::Logs;
use crate::util::{Output, run};

const DAYS: u32 = 7;
/// A week of kernel messages takes 1 to 4 seconds from an SSD, but far longer from a hard disk.
const TIMEOUT: Duration = Duration::from_secs(60);
/// One crash prints many lines, while the driver tries again for up to a few minutes.
const SAME_CRASH_S: i64 = 5 * 60;
const ENDLESS_CRASH_S: i64 = 60 * 60;

const NVME_ERRORS: &str = r"nvme\S* .*(timeout|i/o error|reset controller|controller is down)";
/// ext4, any disk ("critical medium error" is a bad sector), btrfs and XFS.
const FS_ERRORS: &str = r"EXT4-fs error|\b(I/O|critical medium) error\b|BTRFS:? (error|critical)|XFS \(\S+\): .*(corruption|CRC error|internal error)";
/// Lines that match the patterns above on a healthy disk: what many NVMe disks print at every
/// start, btrfs messages below the level of an error, and its counters when nothing was counted.
const HARMLESS: [&str; 4] =
    ["Shutdown timeout set", "BTRFS warning", "BTRFS info", "errs: wr 0, rd 0, flush 0, corrupt 0, gen 0"];
/// What the drivers below write when the adapter's firmware crashes, in the same order.
const WIFI_CRASHES: [&str; 5] = [
    "chip reset failed",
    "Microcode SW error detected",
    "firmware crashed",
    "firmware crash, start reset and recover",
    "Firmware has halted or crashed",
];
/// How the names of those drivers start: MediaTek mt7921 and mt7925, Intel, Atheros, Realtek
/// rtw88 (two names, by kernel version) and Broadcom. Others crash without a message of their
/// own, or write the same one for small hiccups (rtw89), so for them "no crashes" means nothing.
const WIFI_DRIVERS: [&str; 7] = ["mt792", "iwl", "ath10k", "ath11k", "rtw88_", "rtw_8", "brcmfmac"];

/// Other services and mounts stop at the same time as the journal and write a few lines each.
const LAST_LINES: &str = "50";

/// Every kernel message that `parse_kernel` counts, for `journalctl -g`.
fn kernel_pattern() -> String {
    let wifi = WIFI_CRASHES.join("|");
    format!("Out of memory: Killed process|segfault at|{NVME_ERRORS}|{FS_ERRORS}|{wifi}")
}

/// systemd-oomd says "Killed <unit> due to memory pressure ..." or, in newer versions,
/// "Marked <unit> for killing due to memory pressure ...".
const OOMD_PATTERN: &str = "^(Killed|Marked) .* due to memory";

/// `None` if the kernel log could be read but the search in it failed or took too long. Neither
/// "no access" nor "no errors" would be true then.
pub(super) fn logs() -> Option<Logs> {
    let since = format!("{DAYS} days ago");
    let since = since.as_str();
    let pattern = kernel_pattern();
    std::thread::scope(|scope| {
        let ask = |mut args: Vec<_>, recent: bool| {
            if recent {
                args.extend(["--since", since]);
            }
            scope.spawn(move || journal(&args))
        };
        // With a pattern that matches anything, so it also fails where journalctl was built
        // without `-g`; every count below would silently be 0 there.
        let probe = ask(vec!["_TRANSPORT=kernel", "-n", "1", "-o", "cat", "-g", "."], false);
        let kernel =
            ask(vec!["_TRANSPORT=kernel", "-o", "short-iso", "--case-sensitive=false", "-g", &pattern], true);
        let oomd = ask(vec!["-u", "systemd-oomd", "-o", "cat", "-g", OOMD_PATTERN], true);
        // Not filtered: it matters whether the watchdog wrote anything at all.
        let watchdog = ask(vec!["-t", "mt7921-watchdog", "-o", "short-iso"], true);
        let dirty =
            ask(vec!["_TRANSPORT=kernel", "-b", "0", "-o", "cat", "-g", "not properly unmounted"], false);
        let boots = scope.spawn(boot_history);
        let system_units = scope.spawn(|| failed_units(&[]));
        let user_units = scope.spawn(|| failed_units(&["--user"]));
        let efi_device = scope.spawn(efi_device);

        let text =
            |h: std::thread::ScopedJoinHandle<'_, Output>| h.join().map(|out| out.stdout).unwrap_or_default();
        let (access, kernel) = kernel_log(&text(probe), kernel.join().ok()?);
        let readable = access == Access::Yes;
        let counts = parse_kernel(&kernel, &own_devices());
        let (journal_since, unclean) = boots.join().unwrap_or_default();
        let system_units = system_units.join().unwrap_or_default();
        let user_units = user_units.join().unwrap_or_default();
        let wifi_crashes = wifi_crashes(&text(watchdog), &counts.wifi_times);
        let efi_device = efi_device.join().unwrap_or_default();
        Some(Logs {
            days: DAYS,
            journal_since: journal_since.filter(|_| readable),
            readable,
            too_slow: access == Access::TooSlow,
            oom_kills: counts.oom_kills + count_oomd(&text(oomd)),
            nvme_errors: counts.nvme_errors,
            fs_errors: counts.fs_errors,
            segfault_by_proc: counts.segfault_by_proc,
            // An adapter that crashed badly enough disappears from the system until a cold start.
            has_wifi: has_wifi(Path::new("/sys")) || !wifi_crashes.is_empty(),
            wifi_crashes,
            // A user's own journal never says "Journal stopped", so every boot would look unclean.
            unclean_shutdowns: if readable { unclean } else { Vec::new() },
            system_units_unread: system_units.is_none(),
            user_units_unread: user_units.is_none(),
            failed_units: system_units.into_iter().chain(user_units).flatten().collect(),
            efi_dirty: is_dirty(&text(dirty), efi_device.as_deref()),
            efi_device,
        })
    })
}

fn journal(args: &[&str]) -> Output {
    let mut cmd = vec!["journalctl", "-q", "--no-pager"];
    cmd.extend(args);
    run(&cmd, TIMEOUT)
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Access {
    Yes,
    No,
    TooSlow,
}

/// Whether the kernel log could be searched, and what was found in it. Without the right to read
/// the system journal there are no kernel entries at all, so the probe is empty.
fn kernel_log(probe: &str, found: Output) -> (Access, String) {
    // `journalctl -g` exits with 1 when nothing matches.
    let answered = matches!(found.code, 0 | 1);
    match (probe.trim().is_empty(), answered) {
        (true, _) => (Access::No, String::new()),
        (false, true) => (Access::Yes, found.stdout),
        // Half an answer would look like a quiet week.
        (false, false) => (Access::TooSlow, String::new()),
    }
}

#[derive(Debug, Default, PartialEq)]
struct KernelCounts {
    oom_kills: u32,
    nvme_errors: u32,
    fs_errors: u32,
    segfault_by_proc: BTreeMap<String, u32>,
    wifi_times: Vec<DateTime<FixedOffset>>,
}

static NVME_ERROR: LazyLock<Regex> = LazyLock::new(|| ignoring_case(NVME_ERRORS));
static FS_ERROR: LazyLock<Regex> = LazyLock::new(|| ignoring_case(FS_ERRORS));

fn ignoring_case(pattern: &str) -> Regex {
    Regex::new(&format!("(?i){pattern}")).expect("a fixed pattern")
}

/// `own` holds the names of the laptop's own disk: a USB stick that was pulled out also leaves
/// errors behind, and those say nothing about the laptop.
fn parse_kernel(log: &str, own: &BTreeSet<String>) -> KernelCounts {
    let mut counts = KernelCounts::default();
    for line in log.lines() {
        // The capital O leaves out "Memory cgroup out of memory": a container hit its own limit.
        if line.contains("Out of memory: Killed process") {
            counts.oom_kills += 1;
        }
        if line.contains(" segfault at ")
            && let Some(name) = segfault_name(line)
        {
            *counts.segfault_by_proc.entry(name.to_string()).or_default() += 1;
        }
        // Without the start of the line, where the name of the laptop could look like a disk.
        let message = line.split_once("kernel: ").map_or(line, |(_, message)| message);
        if !HARMLESS.iter().any(|m| message.contains(m)) && names_one_of(message, own) {
            counts.nvme_errors += u32::from(NVME_ERROR.is_match(message));
            counts.fs_errors += u32::from(FS_ERROR.is_match(message));
        }
        if WIFI_CRASHES.iter().any(|m| line.contains(m))
            && let Some(at) = line_time(line)
        {
            counts.wifi_times.push(at);
        }
    }
    counts
}

/// Does the kernel message name one of these devices, as in "dev sda, sector 1",
/// "(device dm-0)" or "nvme0: "?
fn names_one_of(message: &str, devices: &BTreeSet<String>) -> bool {
    message.split(|c: char| !c.is_ascii_alphanumeric() && c != '-').any(|word| {
        devices.contains(word) || nvme_controller(word).is_some_and(|controller| devices.contains(controller))
    })
}

/// The kernel writes `thread[pid]: segfault ... in file[...]`. The file is the better name,
/// because threads are named freely, unless it is a library that many programs share.
fn segfault_name(line: &str) -> Option<&str> {
    let in_program = line.split(" in ").skip(1).find_map(|rest| {
        let (name, _) = rest.split_once('[')?;
        let is_program = !name.is_empty() && !name.contains(char::is_whitespace) && !name.contains(".so");
        is_program.then_some(name)
    });
    in_program.or_else(|| {
        let (_, message) = line.split_once("kernel: ")?;
        let (thread, _) = message.split_once("]: segfault")?;
        thread.rsplit_once('[').map(|(name, _)| name).filter(|name| !name.is_empty())
    })
}

/// The time at the start of a `-o short-iso` line.
fn line_time(line: &str) -> Option<DateTime<FixedOffset>> {
    DateTime::parse_from_str(line.split_whitespace().next()?, "%Y-%m-%dT%H:%M:%S%z").ok()
}

fn count_oomd(log: &str) -> u32 {
    let is_kill =
        |l: &&str| (l.starts_with("Killed ") || l.starts_with("Marked ")) && l.contains(" due to memory");
    log.lines().filter(is_kill).count() as u32
}

/// Crashes per day. The watchdog, where installed, counts them itself; otherwise the kernel
/// messages are grouped, because one crash prints many of them.
fn wifi_crashes(watchdog: &str, kernel: &[DateTime<FixedOffset>]) -> BTreeMap<String, u32> {
    let days: Vec<String> = if watchdog.trim().is_empty() {
        let mut days = Vec::new();
        let since = |at: DateTime<FixedOffset>, last: Option<DateTime<FixedOffset>>| {
            last.map_or(i64::MAX, |last| (at - last).num_seconds())
        };
        let (mut counted, mut previous) = (None, None);
        for &at in kernel {
            // Without a quiet moment in between it is either one dead adapter that repeats itself
            // or a new crash every few minutes. One an hour is fair to both.
            if since(at, previous) >= SAME_CRASH_S || since(at, counted) >= ENDLESS_CRASH_S {
                days.push(at.date_naive().to_string());
                counted = Some(at);
            }
            previous = Some(at);
        }
        days
    } else {
        watchdog
            .lines()
            .filter(|l| l.contains("running recovery"))
            .filter_map(|l| Some(line_time(l)?.date_naive().to_string()))
            .collect()
    };
    let mut per_day = BTreeMap::new();
    for day in days {
        *per_day.entry(day).or_default() += 1;
    }
    per_day
}

#[derive(Debug, PartialEq)]
struct Boot {
    index: i32,
    id: String,
    first: NaiveDateTime,
    last: NaiveDateTime,
}

/// The `--list-boots` table. Old systemd joins the two times with a dash, so only the date and
/// time words are picked out.
fn parse_boots(table: &str) -> Vec<Boot> {
    table
        .lines()
        .filter_map(|line| {
            let words: Vec<&str> = line.split_whitespace().collect();
            let index = words.first()?.parse().ok()?;
            let id = words.get(1).filter(|w| w.len() == 32 && w.bytes().all(|b| b.is_ascii_hexdigit()))?;
            let mut times = words.windows(2).filter_map(|w| {
                NaiveDateTime::parse_from_str(&format!("{} {}", w[0], w[1].get(..8)?), "%Y-%m-%d %H:%M:%S")
                    .ok()
            });
            Some(Boot { index, id: id.to_string(), first: times.next()?, last: times.next()? })
        })
        .collect()
}

/// Finished boots that ended after `since`.
fn recent_boots(boots: &[Boot], since: NaiveDateTime) -> Vec<&Boot> {
    boots.iter().filter(|b| b.index != 0 && b.last >= since).collect()
}

/// An empty answer means the boot's log could not be read, which proves nothing.
fn ended_uncleanly(last_lines: &str) -> bool {
    !last_lines.trim().is_empty() && !last_lines.lines().any(is_shutdown)
}

/// The journal's own last words. Where `/var` is a separate file system the journal leaves it
/// before it is unmounted, so there the last trace is the stopping of its flush service. (Its
/// "Starting" and "Finished" are written at every start.)
fn is_shutdown(line: &str) -> bool {
    let stops_flush = line.starts_with("Stopping ")
        && (line.contains("systemd-journal-flush") || line.contains("Flush Journal to Persistent Storage"));
    stops_flush || line.contains("Journal stopped")
}

/// The start of the journal and the boots that ended without a normal shutdown.
fn boot_history() -> (Option<String>, Vec<String>) {
    let boots = parse_boots(&journal(&["--list-boots"]).stdout);
    let since = chrono::Local::now().naive_local() - TimeDelta::days(DAYS.into());
    let oldest = boots.iter().map(|b| b.first).min().map(|t| t.to_string());
    // A few at a time: a week of a laptop that reboots often is dozens of boots.
    let unclean = recent_boots(&boots, since)
        .chunks(8)
        .flat_map(|chunk| {
            std::thread::scope(|scope| {
                let asked: Vec<_> = chunk
                    .iter()
                    .map(|boot| {
                        scope.spawn(move || {
                            // By id: the index of a boot can shift when old logs are removed.
                            let out = journal(&["-b", &boot.id, "-n", LAST_LINES, "-o", "cat"]);
                            (out.ok() && ended_uncleanly(&out.stdout)).then(|| boot.last.to_string())
                        })
                    })
                    .collect();
                asked.into_iter().filter_map(|h| h.join().ok().flatten()).collect::<Vec<_>>()
            })
        })
        .collect();
    (oldest, unclean)
}

/// Is there a WiFi adapter whose crashes would be noticed?
fn has_wifi(sys: &Path) -> bool {
    let is_known = |adapter: &Path| {
        let driver = std::fs::canonicalize(adapter.join("device/driver")).ok()?;
        let name = driver.file_name()?.to_str()?;
        Some(WIFI_DRIVERS.iter().any(|known| name.starts_with(known)))
    };
    entries(&sys.join("class/net"))
        .iter()
        .filter(|d| d.join("wireless").exists() || d.join("phy80211").exists())
        .any(|d| is_known(d).unwrap_or(false))
}

fn failed_units(scope: &[&str]) -> Option<Vec<String>> {
    let mut cmd = vec!["systemctl"];
    cmd.extend(scope);
    cmd.extend(["--failed", "--plain", "--no-legend", "--no-pager"]);
    parse_units(&run(&cmd, Duration::from_secs(10)))
}

/// `None` when there was no answer, which is not the same as no failed service.
fn parse_units(list: &Output) -> Option<Vec<String>> {
    let names = list.stdout.lines().filter_map(|l| l.split_whitespace().next());
    list.ok().then(|| names.map(str::to_string).collect())
}

/// Did the kernel find the boot partition dirty? It says the same about a USB stick that was
/// pulled out, so the device in "FAT-fs (sda1): ..." decides.
fn is_dirty(log: &str, device: Option<&str>) -> bool {
    let Some(name) = device.and_then(|d| d.strip_prefix("/dev/")) else { return false };
    let name = format!("({name})");
    log.lines().any(|l| l.contains(&name) && l.contains("not properly unmounted"))
}

/// The boot partition's device, wherever this distribution mounts it.
fn efi_device() -> Option<String> {
    ["/boot/efi", "/boot"].iter().find_map(|mount| {
        let out = run(&["findmnt", "-no", "SOURCE,FSTYPE", mount], Duration::from_secs(5));
        parse_findmnt(&out.stdout)
    })
}

/// An automounted partition is listed twice, so the vfat line is the one to take.
fn parse_findmnt(output: &str) -> Option<String> {
    output.lines().find_map(|line| {
        let mut fields = line.split_whitespace();
        let source = fields.next()?;
        (fields.next()? == "vfat" && source.starts_with("/dev/")).then(|| source.to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect::write_tree;

    /// journalctl only passes on what matches the pattern, so the parser never sees the rest.
    fn asked_for(log: &str) -> bool {
        let pattern = ignoring_case(&kernel_pattern());
        log.lines().all(|l| pattern.is_match(l))
    }

    /// The names of a laptop with one NVMe disk and an encrypted volume on it.
    fn own() -> BTreeSet<String> {
        ["nvme0", "nvme0n1", "nvme0n1p3", "dm-0"].map(String::from).into()
    }

    fn disk_errors(log: &str) -> (u32, u32) {
        let counts = parse_kernel(log, &own());
        (counts.nvme_errors, counts.fs_errors)
    }

    fn at(time: &str) -> String {
        format!("2026-12-{time}+08:00 host kernel: mt7921e 0000:2d:00.0: chip reset failed")
    }

    #[test]
    fn driver_and_container_memory_messages_are_not_oom_kills() {
        let log = "\
2026-12-19T10:16:53+08:00 host kernel: NVRM: nvCheckOkFailedNoLog: Check failed: Out of memory [NV_ERR_NO_MEMORY] (0x00000051)
2026-12-19T10:16:54+08:00 host kernel: Memory cgroup out of memory: Killed process 77 (worker) total-vm:1kB
2026-12-19T10:16:55+08:00 host kernel: Out of memory: Killed process 123 (cc1plus) total-vm:1kB";
        assert_eq!(parse_kernel(log, &own()).oom_kills, 1);
        assert!(asked_for(log.lines().last().unwrap()));
    }

    #[test]
    fn oomd_counts_only_kills() {
        let log = "Started systemd-oomd.service.\n\
                   Considered 3 cgroups for killing, top candidates were:\n\
                   systemd-oomd.service: Main process exited, code=killed, status=9/KILL\n\
                   Killed /user.slice/app.scope due to memory pressure for /user.slice being 60% > 50%\n\
                   Marked /user.slice/b.scope for killing due to memory used (9) / total (10) and swap used\n";
        assert_eq!(count_oomd(log), 2);
        let pattern = Regex::new(OOMD_PATTERN).unwrap();
        assert_eq!(log.lines().filter(|l| pattern.is_match(l)).count(), 2);
    }

    #[test]
    fn segfaults_are_counted_by_program() {
        let log = "\
2026-12-07T23:23:33+0800 host kernel: opt 63j1l3q[359760]: segfault at 0 ip 0 sp 0 error 4 in rustc[12065,561ccf6f3000+78000] likely on CPU 11
2026-12-08T22:51:23+0800 host kernel: antiword[1679618]: segfault at 60ac9c570001 ip 0 sp 0 error 4
2026-12-08T22:51:24+0800 host kernel: cc1plus[42]: segfault at 0 ip 0 sp 0 error 4 in libc.so.6[28000,7f0000000000+188000] likely on CPU 2
2026-12-08T22:51:25+0800 host kernel: cc1plus[43]: segfault at 0 ip 0 sp 0 error 4 in cc1plus[400000+1000]";
        let names = parse_kernel(log, &own()).segfault_by_proc;
        assert_eq!(
            names,
            BTreeMap::from([("rustc".into(), 1), ("antiword".into(), 1), ("cc1plus".into(), 2)])
        );
        assert!(asked_for(log));
    }

    #[test]
    fn errors_of_the_own_disk_count() {
        let log = "\
2026-12-07T10:00:00+0800 host kernel: nvme nvme0: I/O tag 5 (1005) opcode 0x2 (Read) QID 3 timeout, reset controller
2026-12-07T10:00:01+0800 host kernel: nvme nvme0: controller is down; will reset: CSTS=0xffffffff, PCI_STATUS=0x10
2026-12-07T10:00:02+0800 host kernel: I/O error, dev nvme0n1, sector 1 op 0x0:(READ) flags 0x0
2026-12-07T10:00:03+0800 host kernel: critical medium error, dev nvme0n1, sector 1 op 0x0:(READ) flags 0x0
2026-12-07T10:00:04+0800 host kernel: Buffer I/O error on dev dm-0, logical block 0, async page read
2026-12-07T10:00:05+0800 host kernel: EXT4-fs error (device nvme0n1p3): ext4_lookup:1: bad block";
        assert_eq!(disk_errors(log), (2, 4));
        assert!(asked_for(log));
        assert_eq!(disk_errors(""), (0, 0));
    }

    #[test]
    fn errors_of_a_usb_stick_or_cd_do_not_count() {
        let log = "\
2026-12-07T10:00:00+0800 host kernel: I/O error, dev sdb, sector 1 op 0x0:(READ) flags 0x0
2026-12-07T10:00:01+0800 host kernel: Buffer I/O error on dev sdb1, logical block 0, async page read
2026-12-07T10:00:02+0800 host kernel: EXT4-fs error (device sdb1): ext4_lookup:1: bad block
2026-12-07T10:00:03+0800 host kernel: BTRFS error (device dm-6): bdev /dev/mapper/x errs: wr 1, rd 0, flush 0, corrupt 0, gen 0
2026-12-07T10:00:04+0800 host kernel: I/O error, dev sr0, sector 0 op 0x0:(READ) flags 0x80700
2026-12-07T10:00:05+0800 host kernel: nvme nvme1: I/O tag 5 (1005) QID 3 timeout, reset controller";
        assert_eq!(disk_errors(log), (0, 0));
    }

    #[test]
    fn errors_need_a_known_device() {
        let log = "\
2026-12-07T10:00:00+0800 nvme0 kernel: I/O error, dev sda, sector 1 op 0x0:(READ) flags 0x0
2026-12-07T10:00:01+0800 nvme0 kernel: I/O error somewhere";
        let sees = |names: &[&str]| {
            let counts = parse_kernel(log, &names.iter().map(|n| n.to_string()).collect());
            (counts.nvme_errors, counts.fs_errors)
        };
        // The host name is not a device.
        assert_eq!(sees(&["nvme0"]), (0, 0));
        // With an unknown root disk every built-in disk is in the list, or none is.
        assert_eq!(sees(&["sda", "sda1"]), (0, 1));
        assert_eq!(sees(&[]), (0, 0));
    }

    #[test]
    fn btrfs_errors_count_but_warnings_and_empty_counters_do_not() {
        let errors = "\
2026-12-07T10:00:00+0800 host kernel: BTRFS error (device nvme0n1p3): bdev /dev/nvme0n1p3 errs: wr 0, rd 0, flush 0, corrupt 5, gen 0
2026-12-07T10:00:01+0800 host kernel: BTRFS critical (device dm-0 state EA): corrupt leaf: root=1 block=2 slot=3
2026-12-07T10:00:02+0800 host kernel: BTRFS: error (device dm-0) in btrfs_commit_transaction:2323: errno=-5 IO failure";
        assert_eq!(disk_errors(errors), (0, 3));
        assert!(asked_for(errors));
        let harmless = "\
2026-12-07T10:00:00+0800 host kernel: BTRFS warning (device nvme0n1p3): scrub: i/o error at logical 1 on dev /dev/nvme0n1p3
2026-12-07T10:00:01+0800 host kernel: BTRFS info (device nvme0n1p3): bdev /dev/nvme0n1p3 errs: wr 0, rd 0, flush 0, corrupt 5, gen 0
2026-12-07T10:00:02+0800 host kernel: BTRFS error (device nvme0n1p3): bdev /dev/nvme0n1p3 errs: wr 0, rd 0, flush 0, corrupt 0, gen 0";
        assert_eq!(disk_errors(harmless), (0, 0));
    }

    #[test]
    fn xfs_errors_count_but_a_normal_mount_does_not() {
        let errors = "\
2026-12-07T10:00:00+0800 host kernel: XFS (dm-0): Metadata CRC error detected at xfs_agi_read_verify+0xce/0x120 [xfs], xfs_agi block 0x2
2026-12-07T10:00:01+0800 host kernel: XFS (dm-0): Corruption detected. Unmount and run xfs_repair
2026-12-07T10:00:02+0800 host kernel: XFS (dm-0): metadata I/O error in \"xfs_trans_read_buf_map\" at daddr 0x2 len 1 error 74";
        assert_eq!(disk_errors(errors), (0, 3));
        assert!(asked_for(errors));
        let normal = "\
2026-12-07T10:00:00+0800 host kernel: XFS (dm-0): Mounting V5 Filesystem
2026-12-07T10:00:01+0800 host kernel: XFS (dm-0): Ending clean mount";
        assert_eq!(disk_errors(normal), (0, 0));
    }

    #[test]
    fn normal_start_messages_are_not_disk_errors() {
        let log = "\
2026-12-07T10:00:00+0800 host kernel: nvme nvme0: Shutdown timeout set to 8 seconds
2026-12-07T10:00:01+0800 host kernel: nvme nvme0: pci function 0000:01:00.0
2026-12-07T10:00:02+0800 host kernel: nvme nvme0: 8/0/0 default/read/poll queues";
        assert_eq!(disk_errors(log), (0, 0));
    }

    #[test]
    fn lines_cut_in_odd_places_are_no_trouble() {
        for line in [
            " segfault at ",
            "kernel: ]: segfault at ",
            " segfault at 0 in [",
            "chip reset failed",
            "\u{2014}",
        ] {
            assert_eq!(parse_kernel(line, &own()), KernelCounts::default(), "{line}");
        }
    }

    #[test]
    fn only_the_boot_partition_makes_it_dirty() {
        let log = "FAT-fs (nvme0n1p1): Volume was not properly unmounted. Some data may be corrupt.\n";
        assert!(is_dirty(log, Some("/dev/nvme0n1p1")));
        assert!(!is_dirty(log, Some("/dev/nvme0n1p11")));
        assert!(!is_dirty("exFAT-fs (sdb1): Volume was not properly unmounted.", Some("/dev/nvme0n1p1")));
        assert!(!is_dirty(log, None));
        assert!(!is_dirty("", Some("/dev/nvme0n1p1")));
    }

    #[test]
    fn messages_close_together_are_one_wifi_crash() {
        let log =
            [at("08T10:00:00"), at("08T10:00:01"), at("08T10:04:00"), at("08T10:09:00"), at("09T01:00:00")];
        let times = parse_kernel(&log.join("\n"), &own()).wifi_times;
        let per_day = wifi_crashes("", &times);
        assert_eq!(per_day, BTreeMap::from([("2026-12-08".into(), 2), ("2026-12-09".into(), 1)]));
        assert!(asked_for(&log.join("\n")));
    }

    #[test]
    fn an_adapter_that_crashes_all_day_is_not_one_crash() {
        let log: Vec<String> =
            (0..60).map(|i| at(&format!("08T{:02}:{:02}:00", 8 + i * 4 / 60, i * 4 % 60))).collect();
        let times = parse_kernel(&log.join("\n"), &own()).wifi_times;
        // Every 4 minutes for 4 hours, so never quiet: once an hour.
        assert_eq!(wifi_crashes("", &times), BTreeMap::from([("2026-12-08".into(), 4)]));
    }

    #[test]
    fn every_known_driver_message_is_a_crash() {
        for message in [
            "mt7921e 0000:2d:00.0: chip reset failed",
            "iwlwifi 0000:00:14.3: Microcode SW error detected. Restarting 0x0.",
            "ath10k_pci 0000:3a:00.0: firmware crashed! (guid 0-0-0-0-0)",
            "ath11k_pci 0000:03:00.0: firmware crashed: MHI_CB_EE_RDDM",
            "firmware crash, start reset and recover",
            "ieee80211 phy0: brcmf_fw_crashed: Firmware has halted or crashed",
        ] {
            let line = format!("2026-12-08T10:00:00+08:00 host kernel: {message}");
            assert_eq!(parse_kernel(&line, &own()).wifi_times.len(), 1, "{message}");
            assert!(asked_for(&line), "{message}");
        }
    }

    #[test]
    fn the_watchdog_count_wins_over_the_kernel_log() {
        let kernel = parse_kernel(&at("08T10:00:00"), &own()).wifi_times;
        let watchdog = "\
2026-12-07T16:46:28+08:00 host mt7921-watchdog[1]: chip reset failed seen, running recovery
2026-12-07T17:00:50+08:00 host mt7921-watchdog[2]: chip reset failed seen, running recovery
2026-12-07T17:03:45+08:00 host mt7921-watchdog[2]: OK: interface is back";
        assert_eq!(wifi_crashes(watchdog, &kernel), BTreeMap::from([("2026-12-07".into(), 2)]));
        let quiet = "2026-12-07T17:03:45+08:00 host mt7921-watchdog[2]: started";
        assert!(wifi_crashes(quiet, &kernel).is_empty());
    }

    #[test]
    fn boot_table_old_and_new_style() {
        let table = "\
IDX BOOT ID                          FIRST ENTRY                 LAST ENTRY
 -2 596bd0852e5049fba514c1aff597387a Tue 2026-12-01 16:08:52 +08 Wed 2026-12-02 09:12:49 +08
 -1 596bd0852e5049fba514c1aff597387b Tue 2026-12-08 16:08:52 +08\u{2014}Wed 2026-12-09 09:12:49 +08
  0 f2b2c83272f84c7ead379a37b8a428a3 Wed 2026-12-09 09:20:32 +08 Wed 2026-12-09 09:27:00 +08";
        let boots = parse_boots(table);
        assert_eq!(boots.iter().map(|b| b.index).collect::<Vec<_>>(), [-2, -1, 0]);
        assert_eq!(boots[1].last.to_string(), "2026-12-09 09:12:49");
        assert_eq!(boots[1].id, "596bd0852e5049fba514c1aff597387b");
        let since = NaiveDateTime::parse_from_str("2026-12-05 00:00:00", "%Y-%m-%d %H:%M:%S").unwrap();
        assert_eq!(recent_boots(&boots, since).iter().map(|b| b.index).collect::<Vec<_>>(), [-1]);
        for odd in
            ["", "-1", "-1 id Tue 2026-12-01 16:08:52 +08 Wed 2026-12-02 09:12:49 +08", "No journal files"]
        {
            assert!(parse_boots(odd).is_empty(), "{odd}");
        }
    }

    #[test]
    fn a_boot_is_unclean_without_the_final_message() {
        assert!(!ended_uncleanly("Sending SIGTERM to remaining processes...\nJournal stopped\n"));
        assert!(ended_uncleanly("usb 1-1: new device\n"));
        assert!(!ended_uncleanly(""));
    }

    #[test]
    fn with_a_separate_var_the_journal_ends_before_the_last_message() {
        let new = "\
Stopping systemd-journal-flush.service - Flush Journal to Persistent Storage...
Unmounted boot-efi.mount - /boot/efi.
systemd-random-seed.service: Deactivated successfully.";
        assert!(!ended_uncleanly(new));
        assert!(!ended_uncleanly("Stopping Flush Journal to Persistent Storage...\n"));
        // The power was cut soon after the start.
        let cut = "\
Starting systemd-journal-flush.service - Flush Journal to Persistent Storage...
Finished systemd-journal-flush.service - Flush Journal to Persistent Storage.
Stopping plymouth-start.service - Show Plymouth Boot Screen...";
        assert!(ended_uncleanly(cut));
    }

    #[test]
    fn a_failed_search_is_neither_no_access_nor_no_errors() {
        let found = |code| Output { code, stdout: String::new() };
        for (probe, code, access) in [
            ("Linux version 6.8", 124, Access::TooSlow),
            ("Linux version 6.8", 1, Access::Yes),
            ("Linux version 6.8", 0, Access::Yes),
            ("", 1, Access::No),
            ("", 127, Access::No),
        ] {
            assert_eq!(kernel_log(probe, found(code)).0, access, "{probe:?}, {code}");
        }
    }

    #[test]
    fn units_and_partitions() {
        let units = |code, text: &str| parse_units(&Output { code, stdout: text.into() });
        assert_eq!(units(0, "a.service loaded failed failed A\n\n"), Some(vec!["a.service".to_string()]));
        assert_eq!(units(0, ""), Some(vec![]));
        // Without a session of the user, and when it took too long.
        assert_eq!((units(1, ""), units(124, "")), (None, None));
        let auto = "systemd-1 autofs\n/dev/sda1 vfat\n";
        assert_eq!(parse_findmnt(auto).as_deref(), Some("/dev/sda1"));
        assert_eq!(parse_findmnt("/dev/sda2 ext4\n"), None);
        assert_eq!(parse_findmnt(""), None);
    }

    #[test]
    fn only_adapters_with_a_known_crash_message_are_judged() {
        let has = |driver: &str, is_wifi: bool| {
            let dir = tempfile::tempdir().unwrap();
            let (net, bus) = ("class/net/x0/device/vendor", format!("bus/pci/drivers/{driver}/bind"));
            write_tree(dir.path(), &[(net, "0x1"), (&bus, "")]);
            if is_wifi {
                write_tree(dir.path(), &[("class/net/x0/phy80211/name", "phy0")]);
            }
            let link = dir.path().join("class/net/x0/device/driver");
            std::os::unix::fs::symlink(dir.path().join("bus/pci/drivers").join(driver), link).unwrap();
            has_wifi(dir.path())
        };
        for driver in
            ["mt7921e", "mt7925e", "iwlwifi", "ath10k_pci", "rtw88_8822ce", "rtw_8822ce", "brcmfmac"]
        {
            assert!(has(driver, true), "{driver}");
        }
        for driver in ["rtw89_8852be", "mwifiex_pcie", "wl", "mt7615e", "ath12k_pci"] {
            assert!(!has(driver, true), "{driver}");
        }
        assert!(!has("iwlwifi", false));
        assert!(!has_wifi(tempfile::tempdir().unwrap().path()));
    }
}
