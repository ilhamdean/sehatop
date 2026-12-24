//! What the system journal tells: WiFi crashes, failed services, disk errors, unclean shutdowns
//! and a dirty boot partition. Nothing here is guessed when the journal can't be read.

use std::collections::BTreeSet;

use chrono::NaiveDateTime;

use super::{
    Action, Check, Finding, Input, Level, Measurement, asks_password, counted, guides, reasons, rest_not_read,
};
use crate::history::recent_crashes;
use crate::lang::Lang;
use crate::model::Logs;

/// Programs that crash at random when the memory is bad, because they use a lot of it.
const COMPILERS: [&str; 9] = ["rustc", "cc1", "cc1plus", "ld", "go", "node", "python3", "cargo", "clang"];
/// More than one a day. Below that it is a nuisance.
const CRASHES_A_WEEK: u32 = 10;
/// The detail page has room for about this many lines of one kind.
const LISTED: usize = 5;

/// Full days the journal reaches back, at most the days that were asked for. `None` if unknown.
fn covered_days(logs: &Logs, now: NaiveDateTime) -> Option<i64> {
    let since = logs.journal_since.as_deref()?;
    let since = NaiveDateTime::parse_from_str(since, "%Y-%m-%d %H:%M:%S").ok()?;
    Some((now - since).num_days().clamp(0, i64::from(logs.days)))
}

/// "in the last 7 days", or less when the journal is younger than that.
pub(super) fn window(logs: &Logs, input: &Input) -> String {
    match covered_days(logs, input.now) {
        Some(0) | None => input.lang.t("recently", "belakangan ini").to_string(),
        Some(1) => input.lang.t("in the last day", "dalam sehari terakhir").to_string(),
        Some(n) => input.lang.t(format!("in the last {n} days"), format!("dalam {n} hari terakhir")),
    }
}

pub(super) fn wifi(input: &Input) -> Option<Check> {
    let lang = input.lang;
    let logs = input.data.logs.as_ref().filter(|l| l.has_wifi && l.readable)?;
    let days = recent_crashes(logs, input.now.date());
    let crashes = days.iter().fold(0u32, |sum, (_, n)| sum.saturating_add(*n));
    let (level, sentence) = match crashes {
        0 => (Level::Good, steady(logs, input)),
        1 => (Level::Suggestion, lang.t("The adapter crashed once", "Adapternya macet 1 kali").to_string()),
        n if n < CRASHES_A_WEEK => (
            Level::Suggestion,
            lang.t(format!("The adapter crashed {n} times"), format!("Adapternya macet {n} kali")),
        ),
        _ => (Level::Attention, lang.t("The adapter keeps crashing", "Adapternya sering macet").to_string()),
    };
    let word = if crashes == 1 { "crash" } else { "crashes" };
    let value = counted(crashes, lang.t(word, "macet"), lang);
    let mut check = Check::new("wifi", level, "WiFi", sentence, value);
    if crashes == 0 {
        check.detail.text = lang
            .t(
                "The log shows no crash of the WiFi adapter. If the connection is still bad, look at the \
                 router or the distance to it.",
                "Di log, adapter WiFi tidak pernah macet. Kalau koneksi tetap jelek, cek router atau \
                 jaraknya.",
            )
            .to_string();
        return Some(check);
    }
    check.detail.text = lang
        .t(
            "The software inside the WiFi adapter stops working, and the connection drops until the \
             adapter is started again.",
            "Program di dalam adapter WiFi berhenti bekerja, dan koneksi putus sampai adapternya \
             dinyalakan ulang.",
        )
        .to_string();
    check.only("crashes", vec![(f64::from(crashes), 1.0)]);
    check.detail.actions.push(guides::steady_wifi(lang));
    check.detail.measurements = days
        .iter()
        .rev()
        .map(|(day, n)| {
            let word = if *n == 1 { "crash" } else { "crashes" };
            let value = counted(*n, lang.t(word, "macet"), lang);
            Measurement::new(lang.day(&day.to_string()), value, "")
        })
        .collect();
    Some(check)
}

/// Only claims the days that the journal covers.
fn steady(logs: &Logs, input: &Input) -> String {
    match covered_days(logs, input.now) {
        Some(0) | None => input.lang.t("No crashes in the log", "Tidak ada yang macet di log").to_string(),
        Some(1) => input.lang.t("Stable for the last day", "Stabil dalam sehari terakhir").to_string(),
        Some(n) => {
            input.lang.t(format!("Stable for the last {n} days"), format!("Stabil dalam {n} hari terakhir"))
        }
    }
}

pub(super) fn system(input: &Input) -> Option<Check> {
    let lang = input.lang;
    let logs = input.data.logs.as_ref()?;
    let name = lang.t("System", "Sistem");
    // Failed services are known even without the log.
    if !logs.readable && logs.failed_units.is_empty() {
        return Some(if logs.too_slow { too_slow(name, lang) } else { unreadable(name, lang) });
    }
    let disk_errors = logs.nvme_errors.saturating_add(logs.fs_errors);
    let failed = u32::try_from(logs.failed_units.len()).unwrap_or(u32::MAX);
    let unclean = u32::try_from(logs.unclean_shutdowns.len()).unwrap_or(u32::MAX);

    let failed_value = counted(failed, lang.t("failed", "gagal"), lang);
    let mut findings = Vec::new();
    if disk_errors > 0 {
        let word = if disk_errors == 1 { "error" } else { "errors" };
        let sentence = lang.t("The disk reports errors", "Disk melaporkan error");
        let value = counted(disk_errors, lang.t(word, "error"), lang);
        let finding = Finding::new("disk-errors", Level::Attention, sentence, value);
        findings.push(Finding { urgent: true, ..finding });
    }
    // One for each service: knowing about one says nothing about the next. The line counts them all.
    let services: BTreeSet<String> = logs.failed_units.iter().map(|unit| lasting_name(unit)).collect();
    for service in services {
        let sentence = if failed == 1 {
            lang.t("A service has failed", "Ada 1 layanan gagal").to_string()
        } else {
            lang.t(format!("{failed} services have failed"), format!("Ada {failed} layanan gagal"))
        };
        findings.push(Finding::new(format!("failed/{service}"), Level::Attention, sentence, &*failed_value));
    }
    if unclean > 0 {
        let sentence = lang.t("Was not shut down properly", "Pernah mati tidak normal");
        let word = if unclean == 1 { "time" } else { "times" };
        let value = counted(unclean, lang.t(word, "kali"), lang);
        let finding = Finding::new("unclean-shutdowns", Level::Attention, sentence, value);
        findings.push(Finding { weight: vec![(f64::from(unclean), 1.0)], ..finding });
    }
    // Only speaks for what could be read.
    let mut check = Check::found("system", name, findings).unwrap_or_else(|| {
        let (level, sentence, value) = if logs.system_units_unread {
            let sentence = lang.t("No disk errors in the log", "Tidak ada error disk di log");
            (Level::NotChecked, sentence, rest_not_read(lang))
        } else if logs.user_units_unread {
            let sentence = lang.t("System services are running", "Semua layanan sistem berjalan");
            (Level::Good, sentence, &*failed_value)
        } else {
            (Level::Good, lang.t("All services are running", "Semua layanan berjalan"), &*failed_value)
        };
        Check::new("system", level, name, sentence, value)
    });
    check.not_ruled_out = reasons([
        ("unclean-shutdowns", !logs.readable),
        ("failed", logs.system_units_unread || logs.user_units_unread),
    ]);
    check.detail.text = system_text(logs, disk_errors, input);
    if disk_errors > 0 {
        check.detail.actions.push(guides::save_data(lang));
    }
    if failed > 0 {
        check.detail.actions.push(Action::terminal(
            lang.t("Show the failed services", "Lihat layanan yang gagal"),
            lang.t("opens the terminal", "buka terminal"),
            "systemctl --failed --no-pager; systemctl --user --failed --no-pager",
            lang.t(
                "Lists them with a short description. It changes nothing.",
                "Menampilkan daftarnya dengan keterangan singkat. Tidak mengubah apa pun.",
            ),
        ));
    }
    check.detail.measurements = system_measurements(logs, disk_errors, input);
    Some(check)
}

/// The name of a service for the note about it. A template that starts for one event has a new name
/// each time, such as "drkonqi-coredump-processor@3-4711-0.service", so that part is left out.
/// "user@1000.service" and "getty@tty1.service" are still the same ones tomorrow.
fn lasting_name(unit: &str) -> String {
    let parts = unit.split_once('@').and_then(|(name, rest)| Some((name, rest.rsplit_once('.')?)));
    let Some((name, (instance, ending))) = parts else { return unit.to_string() };
    let is_digit = |b: u8| b.is_ascii_digit();
    let lasts = instance.bytes().all(is_digit) || instance.starts_with("tty");
    let has_number = instance.bytes().any(is_digit);
    if has_number && !lasts { format!("{name}@.{ending}") } else { unit.to_string() }
}

/// The log could be read, but not in time. A failing disk is one of the reasons, so this must not
/// look like good news.
fn too_slow(name: &str, lang: Lang) -> Check {
    let sentence = lang.t("The system log took too long", "Log sistem terlalu lama dibaca");
    let mut check =
        Check::new("system", Level::NotChecked, name, sentence, lang.t("not read", "belum dibaca"));
    check.detail.text = lang
        .t(
            "Crashes, disk errors and sudden shutdowns are in that log, but reading it took more than a \
             minute. Try again when the laptop has less to do. If it stays this slow, the disk may be \
             failing: save a copy of your files.",
            "Crash, error disk, dan mati mendadak tercatat di log itu, tapi membacanya lebih dari satu \
             menit. Coba lagi saat laptop tidak sibuk. Kalau tetap selambat ini, disknya mungkin mulai \
             rusak: salin dulu file-file pentingmu.",
        )
        .to_string();
    check
}

fn unreadable(name: &str, lang: Lang) -> Check {
    let sentence = lang.t("Can't read the system log", "Log sistem tidak bisa dibaca");
    let value = lang.t("no access", "tanpa izin");
    let mut check = Check::new("system", Level::NotChecked, name, sentence, value);
    check.detail.text = lang
        .t(
            "Crashes, disk errors and sudden shutdowns are in that log. Usually only administrators and \
             members of the systemd-journal group may read it. A system without systemd has no such log, \
             then you can ignore this line.",
            "Crash, error disk, dan mati mendadak tercatat di log itu. Biasanya cuma administrator dan \
             anggota grup systemd-journal yang boleh membacanya. Sistem tanpa systemd tidak punya log \
             ini, jadi baris ini boleh diabaikan.",
        )
        .to_string();
    check.detail.actions.push(Action::terminal(
        lang.t("Let your user read the log", "Izinkan akunmu membaca log"),
        asks_password(lang),
        "sudo usermod -aG systemd-journal \"$USER\"",
        lang.t(
            "Adds you to the group that may read the system log. It works after you sign out and in again.",
            "Menambahkan akunmu ke grup yang boleh membaca log sistem. Berlaku setelah kamu keluar lalu \
             masuk lagi.",
        ),
    ));
    check
}

/// How often known build tools crashed, by name.
fn compiler_crashes(logs: &Logs) -> Vec<(&str, u32)> {
    let crashes = logs.segfault_by_proc.iter().map(|(name, n)| (name.as_str(), *n));
    crashes.filter(|(name, n)| *n > 0 && COMPILERS.contains(name)).collect()
}

fn system_text(logs: &Logs, disk_errors: u32, input: &Input) -> String {
    let lang = input.lang;
    let when = window(logs, input);
    let mut parts = Vec::new();
    if disk_errors > 0 {
        parts.push(lang.t(
            format!(
                "The system could not read or write the laptop's disk {when}. Your files may be at risk."
            ),
            format!("Sistem gagal membaca atau menulis disk laptop {when}. File-filemu bisa terancam."),
        ));
    }
    if !logs.failed_units.is_empty() {
        parts.push(
            lang.t(
                "A background service stopped with an error, so what it does may not work until it runs \
                 again.",
                "Ada layanan latar belakang yang berhenti karena error, jadi fungsinya mungkin tidak jalan \
                 sampai dihidupkan lagi.",
            )
            .to_string(),
        );
    }
    if !logs.unclean_shutdowns.is_empty() {
        parts.push(
            lang.t(
                "The laptop went off without shutting down. An empty battery, a freeze, or holding the \
                 power button does that, and it can damage files.",
                "Laptop pernah mati tanpa proses shutdown. Penyebabnya bisa baterai habis, laptop \
                 membeku, atau tombol power ditahan, dan itu bisa merusak file.",
            )
            .to_string(),
        );
    }
    let crashed = !compiler_crashes(logs).is_empty();
    if parts.is_empty() {
        let running = match (logs.system_units_unread, logs.user_units_unread) {
            (true, _) => "",
            (false, true) => {
                lang.t("The services of the system are running. ", "Semua layanan sistem berjalan. ")
            }
            (false, false) => lang.t("All services are running. ", "Semua layanan berjalan. "),
        };
        let but = lang.t(", but a programming tool crashed", ", tapi ada alat pemrograman yang crash");
        let but = if crashed { but } else { "" };
        parts.push(lang.t(
            format!("{running}There were no disk errors and no sudden shutdowns {when}{but}."),
            format!("{running}Tidak ada error disk atau mati mendadak {when}{but}."),
        ));
    } else if crashed {
        let too = lang.t("A programming tool crashed too.", "Ada juga alat pemrograman yang crash.");
        parts.push(too.to_string());
    }
    if crashed {
        parts.push(
            lang.t(
                "Now and then that is harmless. If it happens often, the memory may be bad; memtest86+ \
                 can test it.",
                "Sesekali itu wajar. Kalau sering, mungkin memorinya bermasalah; memtest86+ bisa \
                 mengetesnya.",
            )
            .to_string(),
        );
    }
    let unread = match (logs.system_units_unread, logs.user_units_unread) {
        (true, true) => lang.t("The services could not be checked.", "Layanannya tidak bisa dicek."),
        (true, false) => {
            lang.t("The services of the system could not be checked.", "Layanan sistem tidak bisa dicek.")
        }
        (false, true) => lang.t(
            "The services of your own account could not be checked.",
            "Layanan di akunmu sendiri tidak bisa dicek.",
        ),
        (false, false) => "",
    };
    if !unread.is_empty() {
        parts.push(unread.to_string());
    }
    parts.join(" ")
}

fn system_measurements(logs: &Logs, disk_errors: u32, input: &Input) -> Vec<Measurement> {
    let lang = input.lang;
    let mut all = Vec::new();
    if disk_errors > 0 {
        let name = lang.t("Disk errors", "Error disk");
        all.push(Measurement::new(name, lang.num(f64::from(disk_errors), 0), window(logs, input)).hot(true));
    }
    let service = lang.t("Failed service", "Layanan gagal");
    for unit in logs.failed_units.iter().take(LISTED) {
        all.push(Measurement::new(service, unit, "").hot(true));
    }
    let more = logs.failed_units.len().saturating_sub(LISTED);
    if more > 0 {
        let value = lang.t(format!("{more} more"), format!("{more} lagi"));
        all.push(Measurement::new(service, value, "").hot(true));
    }
    if !logs.unclean_shutdowns.is_empty() {
        let mut days: Vec<String> = logs.unclean_shutdowns.iter().map(|at| lang.day(at)).collect();
        days.dedup();
        // The last ones, because those are the ones the user remembers.
        let days = days.split_off(days.len().saturating_sub(LISTED)).join(", ");
        let name = lang.t("Not shut down properly", "Mati tidak normal");
        all.push(Measurement::new(name, days, "").hot(true));
    }
    for (tool, n) in compiler_crashes(logs) {
        let name = lang.t(format!("Crashes of {tool}"), format!("Crash di {tool}"));
        all.push(Measurement::new(name, lang.num(f64::from(n), 0), window(logs, input)));
    }
    let short = covered_days(logs, input.now).is_some_and(|days| days < i64::from(logs.days));
    if let Some(since) = logs.journal_since.as_deref().filter(|_| short) {
        let name = lang.t("Log goes back to", "Log dimulai dari");
        let note = lang.t("nothing is known before that", "sebelumnya tidak diketahui");
        all.push(Measurement::new(name, lang.day(since), note));
    }
    all
}

pub(super) fn boot_partition(input: &Input) -> Option<Check> {
    let lang = input.lang;
    let logs = input.data.logs.as_ref().filter(|l| l.readable)?;
    if !logs.efi_dirty {
        return Some(Check::fine("boot-partition"));
    }
    // The name ends up in a command that runs as root, so nothing but a plain device path.
    let plain = |d: &&str| {
        d.starts_with("/dev/") && d.bytes().all(|b| b.is_ascii_alphanumeric() || b"/_-.:".contains(&b))
    };
    let device = logs.efi_device.as_deref().filter(plain)?;
    let name = lang.t("Boot partition", "Partisi boot");
    let sentence = lang.t("Needs a one-time repair", "Cukup 1 kali perbaikan");
    let value = lang.t("not clean", "perlu dicek");
    let mut check = Check::new("boot-partition", Level::Suggestion, name, sentence, value);
    check.only("dirty", Vec::new());
    // The message stays in the log of this boot, so the line can't know about the repair.
    check.detail.text = lang
        .t(
            "The small partition that starts the laptop was not closed properly, usually because the \
             laptop went off suddenly. A quick check fixes it. This line stays until the next restart, \
             also after the repair.",
            "Partisi kecil untuk menyalakan laptop tidak ditutup dengan benar, biasanya karena laptop mati \
             mendadak. Pemeriksaan singkat akan memperbaikinya. Baris ini baru hilang setelah restart \
             berikutnya, walaupun sudah diperbaiki.",
        )
        .to_string();
    // By device and not by folder: some distributions mount it at /boot instead of /boot/efi.
    check.detail.actions.push(Action::terminal(
        lang.t("Check and repair it", "Periksa dan perbaiki"),
        asks_password(lang),
        format!("sudo umount {device} && sudo fsck.vfat -a {device}; sudo mount {device}"),
        lang.t(
            "Takes the partition offline, repairs it, and puts it back. It takes a few seconds. Don't \
             switch the laptop off meanwhile.",
            "Melepas partisinya sebentar, memperbaiki, lalu memasangnya lagi. Cuma beberapa detik. Jangan \
             matikan laptop selama proses ini.",
        ),
    ));
    check.detail.measurements.push(Measurement::new(lang.t("Partition", "Partisi"), device, ""));
    Some(check)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::super::evaluate_at;
    use super::super::testing::{find, gone, line, measured, now, terminal};
    use super::super::{ActionKind, Level};
    use super::*;
    use crate::known::Known;
    use crate::lang::Lang::{En, Id};
    use crate::model::{Data, sample};

    fn with(edit: impl Fn(&mut Logs)) -> Data {
        let mut data = sample();
        edit(data.logs.as_mut().unwrap());
        data
    }

    fn crashes(days: &[(&str, u32)]) -> Data {
        with(|l| l.wifi_crashes = days.iter().map(|(day, n)| (day.to_string(), *n)).collect())
    }

    #[test]
    fn wifi_crashes_of_the_last_seven_days() {
        let result = |days: &[(&str, u32)]| {
            let check = line(&crashes(days), &[], "wifi");
            (check.level, check.sentence, check.value)
        };
        let lines = |level, sentence: &str, value: &str| (level, sentence.to_string(), value.to_string());
        // Today and the six days before it count, so the 18th is the first one.
        let old = ("2026-12-17", 50);
        assert_eq!(result(&[old]), lines(Level::Good, "Stable for the last 7 days", "0 crashes"));
        let one = [old, ("2026-12-18", 1)];
        assert_eq!(result(&one), lines(Level::Suggestion, "The adapter crashed once", "1 crash"));
        let nine = [("2026-12-20", 4), ("2026-12-24", 5)];
        assert_eq!(result(&nine), lines(Level::Suggestion, "The adapter crashed 9 times", "9 crashes"));
        let ten = [("2026-12-20", 5), ("2026-12-24", 5)];
        assert_eq!(result(&ten), lines(Level::Attention, "The adapter keeps crashing", "10 crashes"));
        assert_eq!(result(&[("not a day", 99)]).0, Level::Good);
        let result = |days: &[(&str, u32)]| {
            let check = find(&crashes(days), &[], Id, "wifi").unwrap();
            let days = check.detail.measurements.into_iter().map(|m| m.value).collect::<Vec<_>>();
            (check.sentence, check.value, days.join(", "))
        };
        let lines = |sentence: &str, value: &str, days: &str| (sentence.into(), value.into(), days.into());
        assert_eq!(result(&[old]), lines("Stabil dalam 7 hari terakhir", "0 macet", ""));
        assert_eq!(result(&one), lines("Adapternya macet 1 kali", "1 macet", "1 macet"));
        assert_eq!(result(&nine), lines("Adapternya macet 9 kali", "9 macet", "5 macet, 4 macet"));
    }

    #[test]
    fn a_young_journal_does_not_claim_a_week() {
        let sentence = |since: Option<&str>| {
            let data = with(|l| l.journal_since = since.map(str::to_string));
            line(&data, &[], "wifi").sentence
        };
        assert_eq!(sentence(Some("2026-12-17 09:59:59")), "Stable for the last 7 days");
        assert_eq!(sentence(Some("2026-12-17 10:00:01")), "Stable for the last 6 days");
        assert_eq!(sentence(Some("2026-12-23 09:00:00")), "Stable for the last day");
        assert_eq!(sentence(Some("2026-12-24 09:00:00")), "No crashes in the log");
        assert_eq!(sentence(None), "No crashes in the log");
        // How far the log goes back is only worth a line when it is less than asked for.
        let young = with(|l| l.journal_since = Some("2026-12-22 08:00:00".into()));
        let check = line(&young, &[], "system");
        assert_eq!(measured(&check, "Log goes back to").unwrap().value, "22 Dec");
        assert_eq!(measured(&line(&sample(), &[], "system"), "Log goes back to"), None);
    }

    #[test]
    fn an_unreadable_journal_is_said_and_nothing_is_guessed() {
        let data = with(|l| {
            l.readable = false;
            (l.nvme_errors, l.oom_kills) = (3, 3);
        });
        for id in ["wifi", "boot-partition"] {
            assert_eq!(find(&data, &[], En, id), None);
        }
        let check = line(&data, &[], "system");
        assert_eq!((check.level, check.sentence.as_str()), (Level::NotChecked, "Can't read the system log"));
        assert_eq!(terminal(&check), Some("sudo usermod -aG systemd-journal \"$USER\""));
        assert_eq!(find(&data, &[], Id, "system").unwrap().sentence, "Log sistem tidak bisa dibaca");

        // Asking for the right to read it would not help here.
        let slow = with(|l| (l.readable, l.too_slow) = (false, true));
        let check = line(&slow, &[], "system");
        assert_eq!(
            (check.level, check.sentence.as_str()),
            (Level::NotChecked, "The system log took too long")
        );
        assert_eq!(terminal(&check), None);

        for too_slow in [false, true] {
            let failed = with(|l| {
                (l.readable, l.too_slow, l.failed_units) = (false, too_slow, vec!["a.service".into()]);
            });
            let check = line(&failed, &[], "system");
            assert_eq!((check.level, check.sentence.as_str()), (Level::Attention, "A service has failed"));
            assert!(!check.detail.text.contains("no disk errors"), "{}", check.detail.text);
        }
    }

    #[test]
    fn no_wifi_adapter_no_line() {
        assert_eq!(find(&with(|l| l.has_wifi = false), &[], En, "wifi"), None);
    }

    #[test]
    fn system_problems_worst_first() {
        let result = |edit: &dyn Fn(&mut Logs)| {
            let check = line(&with(edit), &[], "system");
            (check.level, check.urgent, check.sentence, check.value)
        };
        let problem = |urgent, sentence: &str, value: &str| {
            (Level::Attention, urgent, sentence.to_string(), value.to_string())
        };
        let one: Vec<String> = vec!["cups.service".into()];
        let mark = |l: &mut Logs| l.failed_units = one.clone();
        assert_eq!(result(&mark), problem(false, "A service has failed", "1 failed"));
        assert_eq!(
            result(&|l| l.failed_units = vec!["a.service".into(); 3]),
            problem(false, "3 services have failed", "3 failed")
        );
        let unclean = |l: &mut Logs| l.unclean_shutdowns = vec!["2026-12-20 01:02:03".into()];
        assert_eq!(result(&unclean), problem(false, "Was not shut down properly", "1 time"));
        assert_eq!(result(&|l| l.nvme_errors = 1), problem(true, "The disk reports errors", "1 error"));
        let all = |l: &mut Logs| {
            mark(l);
            unclean(l);
            l.fs_errors = 2;
        };
        assert_eq!(result(&all), problem(true, "The disk reports errors", "2 errors"));
        let check = line(&with(all), &[], "system");
        assert!(matches!(check.detail.actions[0].kind, ActionKind::Guide { .. }));
        assert_eq!(measured(&check, "Failed service").unwrap().value, "cups.service");
        assert_eq!(measured(&check, "Not shut down properly").unwrap().value, "20 Dec");
    }

    #[test]
    fn services_that_could_not_be_read_are_not_called_running() {
        let read = |system_unread, user_unread| {
            let data = with(|l| (l.system_units_unread, l.user_units_unread) = (system_unread, user_unread));
            let check = line(&data, &[], "system");
            assert!(check.detail.text.contains("no disk errors"), "{}", check.detail.text);
            check
        };
        let all = read(false, false);
        assert_eq!((all.level, &*all.sentence), (Level::Good, "All services are running"));
        let system = read(false, true);
        assert_eq!((system.level, &*system.sentence), (Level::Good, "System services are running"));
        assert!(system.detail.text.starts_with("The services of the system are running."));
        assert!(system.detail.text.ends_with("The services of your own account could not be checked."));
        for user_unread in [false, true] {
            let none = read(true, user_unread);
            let line = (none.level, &*none.sentence, &*none.value);
            assert_eq!(line, (Level::NotChecked, "No disk errors in the log", "rest not read"));
            assert!(!none.detail.text.contains("running"), "{}", none.detail.text);
            assert!(none.detail.text.ends_with(" could not be checked."), "{}", none.detail.text);
        }
    }

    /// Its number is another one each time, and then the note would never fit again.
    #[test]
    fn a_service_with_a_new_number_each_time_is_the_same_problem() {
        for (unit, name) in [
            ("drkonqi-coredump-processor@3-4711-0.service", "drkonqi-coredump-processor@.service"),
            ("app-org.kde.konsole@1f2e3d4c.service", "app-org.kde.konsole@.service"),
            ("user@1000.service", "user@1000.service"),
            ("getty@tty1.service", "getty@tty1.service"),
            ("serial-getty@ttyS0.service", "serial-getty@ttyS0.service"),
            ("app-gnome@autostart.service", "app-gnome@autostart.service"),
            ("cups2.service", "cups2.service"),
        ] {
            assert_eq!(lasting_name(unit), name);
        }
        let crashed = |numbers: &[&str]| {
            let unit = |n: &&str| format!("drkonqi-coredump-processor@{n}.service");
            with(|l| l.failed_units = numbers.iter().map(unit).collect())
        };
        let known = Known::of(&[line(&crashed(&["3-4711-0"]), &[], "system")]);
        let later = crashed(&["4-5822-0", "5-6933-0"]);
        assert_eq!(gone(&later, &[], &known), [""; 0]);
        let checks = evaluate_at(&later, &[], &known, En, now());
        let check = checks.iter().find(|check| check.id == "system").unwrap();
        assert_eq!((check.level, &*check.sentence), (Level::Known, "2 services have failed"));
        // The page shows them as they are.
        let shown = measured(check, "Failed service").unwrap();
        assert_eq!(shown.value, "drkonqi-coredump-processor@4-5822-0.service");
    }

    #[test]
    fn long_lists_are_cut() {
        let data = with(|l| {
            l.failed_units = (0..8).map(|i| format!("unit{i}.service")).collect();
            l.unclean_shutdowns = (10..18).flat_map(|d| vec![format!("2026-12-{d} 01:02:03"); 2]).collect();
        });
        let check = line(&data, &[], "system");
        let units: Vec<_> = check.detail.measurements.iter().filter(|m| m.name == "Failed service").collect();
        assert_eq!((units.len(), units[5].value.as_str()), (6, "3 more"));
        let days = &measured(&check, "Not shut down properly").unwrap().value;
        assert_eq!(days, "13 Dec, 14 Dec, 15 Dec, 16 Dec, 17 Dec");
    }

    #[test]
    fn only_compilers_hint_at_bad_memory() {
        let crashed = |name: &str| {
            let data = with(|l| l.segfault_by_proc = BTreeMap::from([(name.to_string(), 5)]));
            line(&data, &[], "system")
        };
        let check = crashed("rustc");
        assert_eq!(check.level, Level::Good);
        assert_eq!(measured(&check, "Crashes of rustc").unwrap().value, "5");
        assert!(
            check.detail.text.contains("in the last 7 days, but a programming tool crashed. Now and then")
        );
        assert!(check.detail.text.contains("memtest86+"));
        let check = crashed("antiword");
        assert!(check.detail.measurements.is_empty() && !check.detail.text.contains("memtest86+"));
        assert!(
            check.detail.text.ends_with("no sudden shutdowns in the last 7 days."),
            "{}",
            check.detail.text
        );
        // Next to something worse it is one more fact.
        let both = with(|l| {
            l.segfault_by_proc = BTreeMap::from([("rustc".into(), 5)]);
            l.failed_units = vec!["cups.service".into()];
        });
        let text = line(&both, &[], "system").detail.text;
        assert!(
            text.contains(" A programming tool crashed too. Now and then") && !text.contains("All services")
        );
    }

    #[test]
    fn the_boot_partition_is_repaired_by_its_device() {
        let check = line(&sample(), &[], "boot-partition");
        let command =
            "sudo umount /dev/nvme0n1p1 && sudo fsck.vfat -a /dev/nvme0n1p1; sudo mount /dev/nvme0n1p1";
        assert_eq!(terminal(&check), Some(command));
        assert!(check.detail.text.contains("until the next restart"));
        for device in [None, Some("/dev/sda1; reboot"), Some("sda1"), Some("/dev/$(id)")] {
            let data = with(|l| l.efi_device = device.map(str::to_string));
            assert_eq!(find(&data, &[], En, "boot-partition"), None, "{device:?}");
        }
        assert_eq!(find(&with(|l| l.efi_dirty = false), &[], En, "boot-partition"), None);
    }
}
