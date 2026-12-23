//! What the system journal says about the last week. Each question is its own `journalctl`
//! run, filtered by journalctl itself, because reading whole logs takes seconds.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::LazyLock;
use std::time::Duration;

use chrono::{DateTime, FixedOffset, NaiveDateTime, TimeDelta};

use super::entries;
use crate::model::Logs;
use crate::util::{Output, run};

const DAYS: u32 = 7;
const TIMEOUT: Duration = Duration::from_secs(30);
/// One crash prints many lines within seconds; a driver retries for a few minutes at most.
const SAME_CRASH_S: i64 = 5 * 60;

/// Every kernel message that `parse_kernel` counts.
const KERNEL_PATTERN: &str = "Out of memory: Killed process|segfault at|\
    nvme\\S* .*(timeout|i/o error|reset controller)|EXT4-fs error|\\bI/O error\\b|\
    chip reset failed|Microcode SW error detected|firmware crashed";
const WIFI_CRASHES: [&str; 3] = ["chip reset failed", "Microcode SW error detected", "firmware crashed"];

pub(super) fn logs() -> Logs {
    let since = format!("{DAYS} days ago");
    let since = since.as_str();
    std::thread::scope(|scope| {
        let ask = |args: &'static [&'static str], recent: bool| {
            scope.spawn(move || {
                let mut all = args.to_vec();
                if recent {
                    all.extend(["--since", since]);
                }
                journal(&all)
            })
        };
        let probe = ask(&["_TRANSPORT=kernel", "-n", "1", "-o", "cat"], false);
        let kernel = ask(
            &["_TRANSPORT=kernel", "-o", "short-iso", "--case-sensitive=false", "-g", KERNEL_PATTERN],
            true,
        );
        let oomd = ask(&["-u", "systemd-oomd", "-o", "cat", "-g", "Killed .* due to"], true);
        // Not filtered: it matters whether the watchdog wrote anything at all.
        let watchdog = ask(&["-t", "mt7921-watchdog", "-o", "short-iso"], true);
        let efi = ask(&["_TRANSPORT=kernel", "-b", "0", "-o", "cat", "-g", "not properly unmounted"], false);
        let boots = scope.spawn(boot_history);
        let system_units = scope.spawn(|| failed_units(&[]));
        let user_units = scope.spawn(|| failed_units(&["--user"]));
        let efi_device = scope.spawn(efi_device);

        let text =
            |h: std::thread::ScopedJoinHandle<'_, Output>| h.join().map(|out| out.stdout).unwrap_or_default();
        // Without the right to read the system journal there are no kernel entries at all.
        // A query that failed or timed out leaves the counts meaningless too.
        let kernel = kernel.join().ok().filter(|out| answered(out.code));
        let readable = !text(probe).trim().is_empty() && kernel.is_some();
        let counts = parse_kernel(&kernel.map(|out| out.stdout).unwrap_or_default());
        let (journal_since, unclean) = boots.join().unwrap_or_default();
        let mut failed = system_units.join().unwrap_or_default();
        failed.extend(user_units.join().unwrap_or_default());
        Logs {
            days: DAYS,
            journal_since: journal_since.filter(|_| readable),
            readable,
            oom_kills: counts.oom_kills + count_oomd(&text(oomd)),
            nvme_errors: counts.nvme_errors,
            fs_errors: counts.fs_errors,
            segfault_by_proc: counts.segfault_by_proc,
            has_wifi: has_wifi(Path::new("/sys")),
            wifi_crashes: wifi_crashes(&text(watchdog), &counts.wifi_times),
            // A user's own journal never says "Journal stopped", so every boot would look unclean.
            unclean_shutdowns: if readable { unclean } else { Vec::new() },
            failed_units: failed,
            efi_dirty: text(efi).contains("not properly unmounted"),
            efi_device: efi_device.join().unwrap_or_default(),
        }
    })
}

fn journal(args: &[&str]) -> Output {
    let mut cmd = vec!["journalctl", "-q", "--no-pager"];
    cmd.extend(args);
    run(&cmd, TIMEOUT)
}

/// `journalctl -g` exits with 1 when nothing matches.
fn answered(code: i32) -> bool {
    matches!(code, 0 | 1)
}

#[derive(Debug, Default, PartialEq)]
struct KernelCounts {
    oom_kills: u32,
    nvme_errors: u32,
    fs_errors: u32,
    segfault_by_proc: BTreeMap<String, u32>,
    wifi_times: Vec<DateTime<FixedOffset>>,
}

static NVME_ERROR: LazyLock<Option<regex_lite::Regex>> =
    LazyLock::new(|| regex_lite::Regex::new(r"(?i)nvme\S* .*(timeout|i/o error|reset controller)").ok());

fn parse_kernel(log: &str) -> KernelCounts {
    let mut counts = KernelCounts::default();
    for line in log.lines() {
        let low = line.to_lowercase();
        // The capital O leaves out "Memory cgroup out of memory": a container hit its own limit.
        if line.contains("Out of memory: Killed process") {
            counts.oom_kills += 1;
        }
        if line.contains(" segfault at ")
            && let Some(name) = segfault_name(line)
        {
            *counts.segfault_by_proc.entry(name.to_string()).or_default() += 1;
        }
        if NVME_ERROR.as_ref().is_some_and(|re| re.is_match(line)) {
            counts.nvme_errors += 1;
        }
        if low.contains("ext4-fs error") || has_word(&low, "i/o error") {
            counts.fs_errors += 1;
        }
        if WIFI_CRASHES.iter().any(|m| line.contains(m))
            && let Some(at) = line_time(line)
        {
            counts.wifi_times.push(at);
        }
    }
    counts
}

fn has_word(text: &str, word: &str) -> bool {
    let is_part = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    text.match_indices(word).any(|(at, _)| {
        !is_part(text[..at].chars().next_back()) && !is_part(text[at + word.len()..].chars().next())
    })
}

/// The program's file name, as in "... in name[...]". Thread names may hold spaces, so the
/// name before "[pid]: segfault" is only the fallback.
fn segfault_name(line: &str) -> Option<&str> {
    let in_file = line.split(" in ").skip(1).find_map(|rest| {
        let (name, _) = rest.split_once('[')?;
        (!name.is_empty() && !name.contains(char::is_whitespace)).then_some(name)
    });
    in_file.or_else(|| {
        let (_, message) = line.split_once("kernel: ")?;
        let (name, _) = message.split_once("]: segfault")?;
        name.rsplit_once('[').map(|(name, _)| name)
    })
}

/// The time at the start of a `-o short-iso` line.
fn line_time(line: &str) -> Option<DateTime<FixedOffset>> {
    DateTime::parse_from_str(line.split_whitespace().next()?, "%Y-%m-%dT%H:%M:%S%z").ok()
}

fn count_oomd(log: &str) -> u32 {
    log.lines().filter(|l| l.contains("Killed ") && l.contains(" due to ")).count() as u32
}

/// Crashes per day. The watchdog, where installed, counts them itself; otherwise the kernel
/// messages are grouped, because one crash prints many of them.
fn wifi_crashes(watchdog: &str, kernel: &[DateTime<FixedOffset>]) -> BTreeMap<String, u32> {
    let days: Vec<String> = if watchdog.trim().is_empty() {
        let mut days = Vec::new();
        let mut last: Option<DateTime<FixedOffset>> = None;
        for &at in kernel {
            if last.is_none_or(|last| (at - last).num_seconds() >= SAME_CRASH_S) {
                days.push(at.date_naive().to_string());
            }
            last = Some(at);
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
            let mut times = words.windows(2).filter_map(|w| {
                NaiveDateTime::parse_from_str(&format!("{} {}", w[0], w[1].get(..8)?), "%Y-%m-%d %H:%M:%S")
                    .ok()
            });
            let first = times.next()?;
            let last = times.next()?;
            Some(Boot { index, first, last })
        })
        .collect()
}

/// Finished boots that ended after `since`.
fn recent_boots(boots: &[Boot], since: NaiveDateTime) -> Vec<&Boot> {
    boots.iter().filter(|b| b.index != 0 && b.last >= since).collect()
}

/// An empty answer means the boot's log could not be read, which proves nothing.
fn ended_uncleanly(last_lines: &str) -> bool {
    !last_lines.trim().is_empty() && !last_lines.contains("Journal stopped")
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
                            let index = boot.index.to_string();
                            let out = journal(&["-b", &index, "-n", "5", "-o", "cat"]);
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

fn has_wifi(sys: &Path) -> bool {
    entries(&sys.join("class/net")).iter().any(|d| d.join("wireless").exists() || d.join("phy80211").exists())
}

fn failed_units(scope: &[&str]) -> Vec<String> {
    let mut cmd = vec!["systemctl"];
    cmd.extend(scope);
    cmd.extend(["--failed", "--plain", "--no-legend", "--no-pager"]);
    let out = run(&cmd, Duration::from_secs(10));
    if out.ok() { parse_units(&out.stdout) } else { Vec::new() }
}

fn parse_units(list: &str) -> Vec<String> {
    list.lines().filter_map(|l| l.split_whitespace().next()).map(str::to_string).collect()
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

    fn at(time: &str) -> String {
        format!("2026-12-{time}+08:00 host kernel: mt7921e 0000:2d:00.0: chip reset failed")
    }

    #[test]
    fn driver_and_container_memory_messages_are_not_oom_kills() {
        let log = "\
2026-12-19T10:16:53+08:00 host kernel: NVRM: nvCheckOkFailedNoLog: Check failed: Out of memory [NV_ERR_NO_MEMORY] (0x00000051)
2026-12-19T10:16:54+08:00 host kernel: Memory cgroup out of memory: Killed process 77 (worker) total-vm:1kB
2026-12-19T10:16:55+08:00 host kernel: Out of memory: Killed process 123 (cc1plus) total-vm:1kB";
        assert_eq!(parse_kernel(log).oom_kills, 1);
    }

    #[test]
    fn oomd_counts_only_kills() {
        let log = "Started systemd-oomd.service.\n\
                   Considered 3 cgroups for killing, top candidates were:\n\
                   Killed /user.slice/app.scope due to memory pressure for /user.slice being 60% > 50%\n";
        assert_eq!(count_oomd(log), 1);
    }

    #[test]
    fn segfaults_are_counted_by_program() {
        let log = "\
2026-12-07T23:23:33+0800 host kernel: opt 63j1l3q[359760]: segfault at 0 ip 0 sp 0 error 4 in rustc[12065,561ccf6f3000+78000] likely on CPU 11
2026-12-08T22:51:23+0800 host kernel: antiword[1679618]: segfault at 60ac9c570001 ip 0 sp 0 error 4";
        let names = parse_kernel(log).segfault_by_proc;
        assert_eq!(names, BTreeMap::from([("rustc".to_string(), 1), ("antiword".to_string(), 1)]));
    }

    #[test]
    fn disk_errors() {
        let log = "\
2026-12-07T10:00:00+0800 host kernel: nvme nvme0: I/O 5 QID 3 timeout, reset controller
2026-12-07T10:00:01+0800 host kernel: blk_update_request: I/O error, dev sda, sector 1
2026-12-07T10:00:02+0800 host kernel: EXT4-fs error (device sda2): bad block
2026-12-07T10:00:03+0800 host kernel: nvme nvme0: pci function 0000:01:00.0";
        let k = parse_kernel(log);
        assert_eq!((k.nvme_errors, k.fs_errors), (1, 2));
        assert_eq!(parse_kernel(""), KernelCounts::default());
    }

    #[test]
    fn messages_close_together_are_one_wifi_crash() {
        let log =
            [at("08T10:00:00"), at("08T10:00:01"), at("08T10:04:00"), at("08T10:09:00"), at("09T01:00:00")];
        let times = parse_kernel(&log.join("\n")).wifi_times;
        let per_day = wifi_crashes("", &times);
        assert_eq!(per_day, BTreeMap::from([("2026-12-08".into(), 2), ("2026-12-09".into(), 1)]));
    }

    #[test]
    fn the_watchdog_count_wins_over_the_kernel_log() {
        let kernel = parse_kernel(&at("08T10:00:00")).wifi_times;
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
        let since = NaiveDateTime::parse_from_str("2026-12-05 00:00:00", "%Y-%m-%d %H:%M:%S").unwrap();
        assert_eq!(recent_boots(&boots, since).iter().map(|b| b.index).collect::<Vec<_>>(), [-1]);
        assert!(parse_boots("").is_empty());
    }

    #[test]
    fn a_boot_is_unclean_without_the_final_message() {
        assert!(!ended_uncleanly("Sending SIGTERM to remaining processes...\nJournal stopped\n"));
        assert!(ended_uncleanly("usb 1-1: new device\n"));
        assert!(!ended_uncleanly(""));
    }

    #[test]
    fn units_partitions_and_wifi_adapters() {
        assert_eq!(parse_units("a.service loaded failed failed A\n\n"), ["a.service"]);
        let auto = "systemd-1 autofs\n/dev/sda1 vfat\n";
        assert_eq!(parse_findmnt(auto).as_deref(), Some("/dev/sda1"));
        assert_eq!(parse_findmnt("/dev/sda2 ext4\n"), None);
        assert_eq!(parse_findmnt(""), None);
        let dir = tempfile::tempdir().unwrap();
        write_tree(dir.path(), &[("class/net/eth0/address", "x")]);
        assert!(!has_wifi(dir.path()));
        write_tree(dir.path(), &[("class/net/wlan0/phy80211/name", "phy0")]);
        assert!(has_wifi(dir.path()));
    }
}
