//! Room on the disk, TRIM, and what the SSD says about its own health.

use chrono::{Local, NaiveDateTime, SecondsFormat, TimeZone};

use super::{
    Action, ActionKind, Check, Finding, Input, Level, Measurement, asks_password, degrees, filled, guides,
    percent, reasons,
};
use crate::history::{self, Entry};
use crate::lang::Lang;
use crate::model::{Disk, Smart};

/// Updates and builds fail when the last tenth fills up, and SSDs write slowly without free room.
const ALMOST_FULL: f64 = 90.0;
/// Time enough to clean up before it gets that far.
pub(crate) const FILLING_UP: f64 = 80.0;
/// Downloads and builds move it a few points within a normal day.
const FULLER: f64 = 5.0;

pub(super) fn disk(input: &Input) -> Option<Check> {
    let lang = input.lang;
    let disk = input.data.disk.as_ref()?;
    let root = disk.root?;
    let free = lang.size(root.free);
    let (level, sentence) = if root.pct >= ALMOST_FULL {
        let text = lang.t(format!("Almost full, {free} free"), format!("Hampir penuh, sisa {free}"));
        (Level::Attention, text)
    } else if root.pct >= FILLING_UP {
        let text = lang.t(format!("Filling up, {free} free"), format!("Mulai penuh, sisa {free}"));
        (Level::Attention, text)
    } else {
        (Level::Good, lang.t(format!("Enough room, {free} free"), format!("Masih lega, sisa {free}")))
    };
    let full = level == Level::Attention;
    let mut check = Check::new("disk", level, "Disk", sentence, percent(root.pct, lang));
    check.urgent = root.pct >= ALMOST_FULL;
    check.meter = filled(root.pct);
    check.detail.text = disk_text(full, check.urgent, disk.rotational == Some(false), lang);
    if full {
        check.only("filling-up", vec![(root.pct, FULLER)]);
        check.detail.actions.push(Action {
            label: lang.t("See what can be cleaned", "Lihat yang bisa dibersihkan").to_string(),
            hint: lang.t("opens Clean up", "buka Bersihkan").to_string(),
            kind: ActionKind::OpenCleanUp,
        });
    }
    let of_total = lang.t(
        format!("of {}", lang.size(root.used.saturating_add(root.free))),
        format!("dari {}", lang.size(root.used.saturating_add(root.free))),
    );
    let all = &mut check.detail.measurements;
    all.push(Measurement::new(lang.t("In use", "Terpakai"), lang.size(root.used), of_total));
    all.push(Measurement::new(lang.t("Free", "Sisa"), free, "").hot(full));
    if let Some(written) = disk.written_since_boot {
        let name = lang.t("Written", "Sudah ditulis");
        let note = lang.t("since the laptop started", "sejak laptop dinyalakan");
        all.push(Measurement::new(name, lang.size(written), note));
    }
    if let Some(temp) = disk.temp_c {
        all.push(Measurement::new(lang.t("Temperature", "Suhu"), degrees(temp, lang), ""));
    }
    if let Some(model) = &disk.model {
        all.push(Measurement::new(lang.t("Model", "Model"), model, ""));
    }
    Some(check)
}

fn disk_text(full: bool, urgent: bool, ssd: bool, lang: Lang) -> String {
    let mut parts =
        vec![lang.t(
            "This is the part of the disk that holds the system.",
            "Ini bagian disk tempat sistem berada.",
        )];
    if urgent {
        parts.push(lang.t(
            "When it is full, updates fail and programs can't save their work.",
            "Kalau sampai penuh, pembaruan gagal dan program tidak bisa menyimpan.",
        ));
    } else if full {
        parts.push(lang.t(
            "Clean up now, while there is still room to work.",
            "Bersihkan sekarang, selagi masih ada ruang.",
        ));
    }
    if full && ssd {
        parts.push(lang.t(
            "An SSD also writes slower when it is nearly full.",
            "SSD juga makin lambat menulis kalau hampir penuh.",
        ));
    }
    parts.join(" ")
}

pub(super) fn trim(input: &Input) -> Option<Check> {
    let lang = input.lang;
    let disk = input.data.disk.as_ref()?;
    let trim = disk.trim.as_ref()?;
    if disk.rotational != Some(false) {
        return None;
    }
    if trim.enabled {
        return Some(Check::fine("trim"));
    }
    // "may": it depends on the SSD how much this matters.
    let sentence = lang.t("Off, the SSD may get slower", "Mati, SSD bisa jadi lambat");
    let value = lang.t("off", "mati");
    let mut check = Check::new("trim", Level::Suggestion, "TRIM", sentence, value);
    check.only("off", Vec::new());
    check.detail.text = lang
        .t(
            "TRIM tells the SSD which blocks are free again. Without it, writing gets slower over time.",
            "TRIM memberi tahu SSD blok mana yang sudah kosong. Tanpa itu, menulis makin lama makin \
             lambat.",
        )
        .to_string();
    check.detail.actions.push(Action::terminal(
        lang.t("Turn on regular TRIM", "Nyalakan TRIM berkala"),
        asks_password(lang),
        "sudo systemctl enable --now fstrim.timer",
        lang.t(
            "Turns on the timer that comes with your system. It runs TRIM regularly from now on.",
            "Menyalakan timer bawaan sistem, supaya TRIM berjalan berkala mulai sekarang.",
        ),
    ));
    Some(check)
}

// ---------------------------------------------------------------- the SSD's own health log

/// Makers rate an SSD up to 100%. The last tenth is the time to replace it.
const WORN_OUT: f64 = 90.0;
/// Time enough to plan a new one.
pub(crate) const WORN: f64 = 70.0;
/// Up to here the wear is hardly worth thinking about.
const LOW_WEAR: f64 = 30.0;
/// The limit most SSDs report themselves, for those that don't.
const SPARE_LIMIT: f64 = 10.0;
/// This many points above the limit is an early warning.
const SPARE_MARGIN: f64 = 10.0;
/// A single day of heavy or light work says nothing about the pace, a week does.
const PACE_DAYS: f64 = 7.0;
/// Time enough to save for a new one, and too soon to leave unsaid.
const SOON_MONTHS: f64 = 18.0;
/// Wear counts in whole points, and one or two more are normal use.
const MORE_WEAR: f64 = 5.0;
const DAYS_PER_MONTH: f64 = 30.4;

struct Problem {
    finding: Finding,
    text: String,
}

pub(super) fn ssd(input: &Input) -> Option<Check> {
    let lang = input.lang;
    let disk = input.data.disk.as_ref()?;
    if disk.smart_device.is_none() || disk.rotational != Some(false) {
        return None;
    }
    let mut checks = history::ssd_checks(input.history, input.data);
    let live = disk.smart.as_ref().and_then(|smart| live_entry(smart, input.now));
    if let Some(live) = &live {
        // It takes the place of the one saved today. Otherwise "3 more since 8 Dec" would be gone
        // as soon as it is saved.
        checks.retain(|e| e.date() != live.date());
        checks.push(live);
    }
    // An entry without any of the numbers that count is as good as none.
    let known = |e: &Entry| {
        ["percentage_used", "media_errors", "critical_warning", "available_spare"]
            .iter()
            .any(|key| e.num(key).is_some())
    };
    match checks.last() {
        Some(last) if known(last) => Some(ssd_result(&checks, last, disk, input)),
        _ => Some(ssd_unread(disk, lang)),
    }
}

/// What the SSD says right now, like a check that was just done.
fn live_entry(smart: &Smart, now: NaiveDateTime) -> Option<Entry> {
    let ts = Local.from_local_datetime(&now).earliest()?.to_rfc3339_opts(SecondsFormat::Secs, false);
    Some(Entry { ts, kind: "smart".to_string(), data: serde_json::to_value(smart).ok()?, source: None })
}

fn ssd_unread(disk: &Disk, lang: Lang) -> Check {
    let counts = lang.t(
        "The SSD counts how worn it is and whether it had errors.",
        "SSD mencatat sendiri seberapa aus dan apakah pernah ada error.",
    );
    let (sentence, value, how) = if disk.has_smartctl {
        (
            lang.t("Reading its wear needs sudo", "Baca keausannya perlu sudo"),
            lang.t("read now", "baca"),
            lang.t(
                "Only an administrator may read that. It takes a second and changes nothing.",
                "Cuma administrator yang boleh membacanya. Prosesnya sedetik dan tidak mengubah apa pun.",
            ),
        )
    } else if disk.smartctl_install.is_some() {
        (
            lang.t("Needs smartmontools first", "Perlu smartmontools dulu"),
            lang.t("install", "pasang"),
            lang.t(
                "The program that reads it, smartmontools, is not installed yet.",
                "Program untuk membacanya, smartmontools, belum terpasang.",
            ),
        )
    } else {
        (
            lang.t("Needs smartmontools first", "Perlu smartmontools dulu"),
            lang.t("not checked", "belum dicek"),
            install_by_hand(lang),
        )
    };
    let mut check = Check::new("ssd", Level::NotChecked, "SSD", sentence, value);
    check.detail.text = format!("{counts} {how}");
    let label = lang.t("Read the SSD's health", "Baca kondisi SSD");
    check.detail.actions.extend(read_smart(label, disk, lang));
    check.detail.actions.push(speed_test(lang));
    check
}

/// For a system with a package manager that sehatop doesn't know.
fn install_by_hand(lang: Lang) -> &'static str {
    lang.t(
        "Reading the SSD's health needs the package smartmontools. Install it with your package manager, \
         then open sehatop again.",
        "Untuk membaca kondisi SSD perlu paket smartmontools. Pasang lewat package manager, lalu buka \
         sehatop lagi.",
    )
}

/// Reads the health with a password, or installs what that needs. `None` when udisks tells it
/// anyway, and when nobody knows how to install a package here.
fn read_smart(label: &str, disk: &Disk, lang: Lang) -> Option<Action> {
    if disk.smart.is_some() {
        return None;
    }
    if !disk.has_smartctl {
        let install = lang.t("Install smartmontools", "Pasang smartmontools");
        let note = lang.t(
            format!(
                "This program reads what the SSD recorded about itself. After that, choose \"{label}\" here."
            ),
            format!(
                "Program ini membaca catatan kondisi dari SSD-nya sendiri. Setelah itu pilih \"{label}\" \
                 di sini."
            ),
        );
        let command = disk.smartctl_install.as_ref()?;
        return Some(Action::terminal(install, asks_password(lang), command, note));
    }
    Some(Action {
        label: label.to_string(),
        hint: asks_password(lang).to_string(),
        kind: ActionKind::ReadSmart { device: disk.smart_device.clone()? },
    })
}

fn speed_test(lang: Lang) -> Action {
    Action {
        label: lang.t("Test the disk speed", "Tes kecepatan disk").to_string(),
        hint: lang.t("about a minute", "sekitar semenit").to_string(),
        kind: ActionKind::DiskTest,
    }
}

fn ssd_result(checks: &[&Entry], last: &Entry, disk: &Disk, input: &Input) -> Check {
    let lang = input.lang;
    let used = last.num("percentage_used");
    let problems = ssd_problems(last, lang);
    let pace = pace(checks);
    let left = pace.map(|p| p.months_left);
    let worn = |used: String| lang.t(format!("{used} worn"), format!("{used} aus"));
    let value = used.map(|v| worn(percent(v, lang))).unwrap_or_default();
    let meter = used.and_then(filled);
    let mut findings: Vec<Finding> = problems.iter().map(|p| p.finding.clone()).collect();
    if let Some(months) = left.filter(|months| *months < SOON_MONTHS) {
        let weight = used.map(|used| (used, MORE_WEAR)).into_iter().collect();
        let sentence = ends_soon_sentence(months, lang);
        findings.push(Finding { weight, ..Finding::new("wears-fast", Level::Suggestion, sentence, "") });
    }
    // Whatever is wrong, the wear is the number that everybody understands.
    let findings = findings.into_iter().map(|f| Finding { value: value.clone(), meter, ..f }).collect();
    let mut check = Check::found("ssd", "SSD", findings).unwrap_or_else(|| {
        let sentence = good_sentence(used, lang);
        Check { meter, ..Check::new("ssd", Level::Good, "SSD", sentence, value.clone()) }
    });
    check.not_ruled_out = reasons([
        ("worn", used.is_none()),
        ("spare-low", last.num("available_spare").is_none()),
        ("wears-fast", pace.is_none()),
    ]);
    check.detail.text = ssd_text(&problems, used, pace.as_ref(), lang);
    if check.urgent {
        check.detail.actions.push(guides::save_data(lang));
    }
    let check_again = read_smart(lang.t("Check again", "Cek ulang"), disk, lang);
    if check_again.is_none() && disk.smart.is_none() {
        // Old numbers, and no action here gets new ones.
        check.detail.text = format!("{} {}", check.detail.text, install_by_hand(lang));
    }
    check.detail.actions.extend(check_again);
    // The test writes 3.5 GB, which an SSD that is worn, wears out fast or fails should be spared.
    if check.findings.is_empty() {
        check.detail.actions.push(speed_test(lang));
    }
    check.detail.measurements = ssd_measurements(checks, last, left, input);
    let checked = if disk.smart.is_some() { lang.t("today", "hari ini").into() } else { input.day(&last.ts) };
    let name = lang.t("Last checked", "Terakhir dicek");
    check.detail.measurements.push(Measurement::new(name, checked, ""));
    check
}

fn good_sentence(used: Option<f64>, lang: Lang) -> &'static str {
    match used {
        Some(used) if used < LOW_WEAR => lang.t("Wear is still low", "Keausan masih rendah"),
        Some(_) => lang.t("Wear is normal", "Keausan masih wajar"),
        None => lang.t("Reports no problems", "Tidak ada masalah tercatat"),
    }
}

fn ends_soon_sentence(months: f64, lang: Lang) -> String {
    let whole = months.round();
    if whole < 1.0 {
        lang.t("Worn out in under a month", "Kurang dari sebulan lagi habis").to_string()
    } else if whole < 2.0 {
        lang.t("Worn out in about a month", "Sekitar sebulan lagi habis").to_string()
    } else {
        lang.t(format!("Worn out in about {whole} months"), format!("Sekitar {whole} bulan lagi habis"))
    }
}

/// Spare blocks left and the SSD's own limit for them, when some have been used.
fn spare(last: &Entry) -> Option<(f64, f64)> {
    let limit = last.num("available_spare_threshold").filter(|t| *t > 0.0).unwrap_or(SPARE_LIMIT);
    last.num("available_spare").filter(|spare| *spare < 100.0).map(|spare| (spare, limit))
}

/// Worst first.
fn ssd_problems(last: &Entry, lang: Lang) -> Vec<Problem> {
    let mut found = Vec::new();
    let mut add = |reason, urgent, sentence: &str, weight, text: String| {
        let finding = Finding { urgent, weight, ..Finding::new(reason, Level::Attention, sentence, "") };
        found.push(Problem { finding, text });
    };
    if let Some(errors) = last.num("media_errors").filter(|n| *n > 0.0) {
        let n = lang.num(errors, 0);
        add(
            "errors",
            true,
            lang.t("Has errors, back up your data", "Ada error, cadangkan datamu"),
            Vec::new(),
            lang.t(
                format!("The SSD counted {n} errors where it could not read or store data correctly."),
                format!("SSD mencatat {n} error karena data gagal dibaca atau disimpan dengan benar."),
            ),
        );
    }
    if let Some(bits) = last.num("critical_warning").filter(|n| *n != 0.0) {
        add(
            "alarm",
            true,
            lang.t("Reports a serious problem", "Melaporkan masalah serius"),
            Vec::new(),
            warning_text(bits as u64, lang),
        );
    }
    if let Some((spare, limit)) = spare(last) {
        let (left, limit_text) = (percent(spare, lang), percent(limit, lang));
        let text = lang.t(
            format!(
                "It has {left} of its spare blocks left to replace broken ones. The maker's limit is \
                 {limit_text}."
            ),
            format!(
                "Blok cadangan untuk mengganti blok yang rusak tinggal {left}. Batas dari pabriknya \
                 {limit_text}."
            ),
        );
        let gone = vec![(100.0 - spare, MORE_WEAR)];
        if spare <= limit {
            let sentence = lang.t("Spare blocks are running out", "Blok cadangan hampir habis");
            add("no-spare", true, sentence, gone, text);
        } else if spare <= limit + SPARE_MARGIN {
            let sentence = lang.t("Spare blocks are getting low", "Blok cadangan mulai sedikit");
            add("spare-low", false, sentence, gone, text);
        }
    }
    if let Some(used) = last.num("percentage_used").filter(|used| *used >= WORN) {
        let sentence = if used >= 100.0 {
            lang.t("Past its rated life", "Sudah lewat masa pakainya")
        } else if used >= WORN_OUT {
            lang.t("Close to the end of its life", "Hampir habis masa pakainya")
        } else {
            lang.t("Much of its life is used up", "Sudah banyak aus")
        };
        let text = if used >= WORN_OUT {
            lang.t(
                "Replace it soon, and keep a copy of your files.",
                "Segera ganti, dan simpan salinan file-filemu.",
            )
        } else {
            lang.t("Start planning for a new one.", "Mulai rencanakan penggantinya.")
        };
        add("worn", used >= WORN_OUT, sentence, vec![(used, MORE_WEAR)], text.to_string());
    }
    // Stable, so the order above stays within urgent and not urgent.
    found.sort_by_key(|p| !p.finding.urgent);
    found
}

/// The flags of the NVMe standard. Only the first that is set, they come with the same advice.
fn warning_text(bits: u64, lang: Lang) -> String {
    let reason = match bits {
        b if b & 8 != 0 => lang.t("it only allows reading now", "sekarang cuma bisa dibaca"),
        b if b & 4 != 0 => lang.t("it is no longer reliable", "sudah tidak bisa diandalkan"),
        b if b & 1 != 0 => lang.t("its spare blocks are running out", "blok cadangannya hampir habis"),
        b if b & 2 != 0 => lang.t("it is too hot or too cold", "suhunya terlalu panas atau dingin"),
        b if b & 16 != 0 => {
            lang.t("its protection against power cuts failed", "pelindungnya saat listrik putus sudah rusak")
        }
        _ => lang.t("it gives no known reason", "alasannya tidak dikenal"),
    };
    lang.t(
        format!("The SSD itself raises an alarm: {reason}."),
        format!("SSD memberi peringatan sendiri: {reason}."),
    )
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Pace {
    months_left: f64,
    /// Days between the two checks it is measured from.
    days: f64,
}

/// How long until 100% wear if writing goes on like between the oldest and the newest check. The
/// amount written since the last restart is no good for this: it swings from day to day.
fn pace(checks: &[&Entry]) -> Option<Pace> {
    let mut written = checks.iter().filter_map(|e| Some((e.time()?, e.num("tb_written")?, *e)));
    let (start, tb_before, _) = written.next()?;
    let (end, tb, last) = written.next_back()?;
    let days = (end - start).num_seconds() as f64 / 86_400.0;
    let used = last.num("percentage_used")?;
    let per_day = (tb - tb_before) / days;
    // Less written than before means it is another SSD of the same model.
    if days < PACE_DAYS || per_day <= 0.0 || used <= 0.0 || used >= 100.0 {
        return None;
    }
    let tb_left = (100.0 - used) * tb / used;
    Some(Pace { months_left: tb_left / per_day / DAYS_PER_MONTH, days })
}

/// "about 4 years", "about 11 months"
fn how_long(months: f64, lang: Lang) -> String {
    let whole = months.round();
    let years = (months / 12.0).round();
    if whole < 1.0 {
        lang.t("under a month", "kurang dari sebulan").to_string()
    } else if whole < 2.0 {
        lang.t("about a month", "sekitar sebulan").to_string()
    } else if whole < 24.0 {
        lang.t(format!("about {whole} months"), format!("sekitar {whole} bulan"))
    } else if years <= 20.0 {
        lang.t(format!("about {years} years"), format!("sekitar {years} tahun"))
    } else {
        // Other parts of an SSD give up before that, so a bigger number would only look exact.
        lang.t("over 20 years", "lebih dari 20 tahun").to_string()
    }
}

fn ssd_text(problems: &[Problem], used: Option<f64>, pace: Option<&Pace>, lang: Lang) -> String {
    let mut parts: Vec<String> = problems.iter().map(|p| p.text.clone()).collect();
    if let Some(used) = used {
        let used = percent(used, lang);
        parts.push(lang.t(
            format!(
                "An SSD wears a little with everything that is written. {used} of its rated life is used."
            ),
            format!(
                "SSD aus sedikit demi sedikit setiap kali ditulisi. {used} masa pakainya sudah terpakai."
            ),
        ));
    }
    if parts.is_empty() {
        parts.push(
            lang.t(
                "The SSD reports no problems. It doesn't say how worn it is.",
                "SSD tidak melaporkan masalah. Tingkat keausannya tidak disebutkan.",
            )
            .to_string(),
        );
    }
    if let Some(pace) = pace {
        let (left, days) = (how_long(pace.months_left, lang), lang.num(pace.days.round(), 0));
        parts.push(lang.t(
            format!(
                "If you write as much as in the {days} days between the first and the last check, the \
                 rest lasts {left}. Many SSDs go on longer than that."
            ),
            format!(
                "Kalau pemakaiannya tetap seperti {days} hari antara cek pertama dan terakhir, sisanya \
                 cukup untuk {left}. Banyak SSD bertahan lebih lama dari itu."
            ),
        ));
    }
    parts.join(" ")
}

fn ssd_measurements(checks: &[&Entry], last: &Entry, left: Option<f64>, input: &Input) -> Vec<Measurement> {
    let lang = input.lang;
    let count = |key: &str| last.num(key).map(|n| lang.num(n, 0));
    let mut all = Vec::new();
    if let Some(used) = last.num("percentage_used") {
        let note = lang.t("100% is the rated life", "100% = batas dari pabrik");
        let name = lang.t("Wear", "Keausan");
        all.push(Measurement::new(name, percent(used, lang), note).hot(used >= WORN));
    }
    if let Some(months) = left {
        let name = lang.t("At this pace", "Kalau tetap begini");
        all.push(Measurement::new(name, how_long(months, lang), "").hot(months < SOON_MONTHS));
    }
    if let Some(tb) = last.num("tb_written") {
        let name = lang.t("Written in total", "Total ditulis");
        all.push(Measurement::new(name, format!("{} TB", lang.num(tb, 1)), ""));
    }
    if let Some(errors) = count("media_errors") {
        let hot = last.num("media_errors").is_some_and(|n| n > 0.0);
        let note = lang.t("should be 0", "seharusnya 0");
        all.push(Measurement::new(lang.t("Data errors", "Error data"), errors, note).hot(hot));
    }
    if let Some(left) = last.num("available_spare") {
        let low = spare(last).is_some_and(|(spare, limit)| spare <= limit + SPARE_MARGIN);
        let name = lang.t("Spare blocks left", "Sisa blok cadangan");
        all.push(Measurement::new(name, percent(left, lang), "").hot(low));
    }
    if let Some(total) = count("unsafe_shutdowns") {
        let name = lang.t("Sudden power losses", "Mati mendadak");
        all.push(Measurement::new(name, total, more_shutdowns(checks, input).unwrap_or_default()));
    }
    all
}

/// "3 more since 8 Dec", when the count went up since the check before.
fn more_shutdowns(checks: &[&Entry], input: &Input) -> Option<String> {
    let lang = input.lang;
    let [.., before, last] = checks else { return None };
    let more = last.num("unsafe_shutdowns")? - before.num("unsafe_shutdowns")?;
    let (n, day) = (lang.num(more, 0), input.day(&before.ts));
    (more > 0.0).then(|| lang.t(format!("{n} more since {day}"), format!("tambah {n} sejak {day}")))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::super::testing::{entry, find, line, measured, terminal};
    use super::*;
    use crate::lang::Lang::{En, Id};
    use crate::model::{Data, Trim, sample};

    fn with(edit: impl Fn(&mut Disk)) -> Data {
        let mut data = sample();
        edit(data.disk.as_mut().unwrap());
        data
    }

    #[test]
    fn room_on_the_disk() {
        let at = |pct| {
            let check = line(&with(|d| d.root.as_mut().unwrap().pct = pct), &[], "disk");
            let clean_up = check.detail.actions.iter().any(|a| a.kind == ActionKind::OpenCleanUp);
            (check.level, check.urgent, check.sentence, clean_up)
        };
        assert_eq!(at(79.9), (Level::Good, false, "Enough room, 109 GB free".into(), false));
        assert_eq!(at(80.0), (Level::Attention, false, "Filling up, 109 GB free".into(), true));
        assert_eq!(at(89.9), (Level::Attention, false, "Filling up, 109 GB free".into(), true));
        assert_eq!(at(90.0), (Level::Attention, true, "Almost full, 109 GB free".into(), true));
        assert_eq!(find(&sample(), &[], Id, "disk").unwrap().sentence, "Masih lega, sisa 109 GB");
        assert_eq!(find(&with(|d| d.root = None), &[], En, "disk"), None);
    }

    #[test]
    fn only_an_ssd_is_said_to_slow_down() {
        let text = |rotational| {
            let data = with(|d| {
                d.root.as_mut().unwrap().pct = 95.0;
                d.rotational = rotational;
            });
            line(&data, &[], "disk").detail.text
        };
        assert!(text(Some(false)).contains("SSD"));
        assert!(!text(Some(true)).contains("SSD") && !text(None).contains("SSD"));
    }

    #[test]
    fn trim_is_only_mentioned_when_an_ssd_lacks_it() {
        let has_line = |rotational, trim: Option<bool>| {
            let data = with(|d| {
                d.rotational = rotational;
                d.trim = trim.map(|enabled| Trim { enabled, schedule: None });
            });
            find(&data, &[], En, "trim").is_some()
        };
        assert!(has_line(Some(false), Some(false)));
        assert!(!has_line(Some(false), Some(true)));
        assert!(!has_line(Some(false), None));
        assert!(!has_line(Some(true), Some(false)));
        assert!(!has_line(None, Some(false)));
    }

    fn after_check(data: Value) -> Check {
        line(&sample(), &[entry("2026-12-08", "smart", data)], "ssd")
    }

    #[test]
    fn wear_levels() {
        let at = |used: u32| {
            let check = after_check(json!({"percentage_used": used}));
            (check.level, check.urgent, check.sentence)
        };
        assert_eq!(at(29), (Level::Good, false, "Wear is still low".into()));
        assert_eq!(at(30), (Level::Good, false, "Wear is normal".into()));
        assert_eq!(at(69), (Level::Good, false, "Wear is normal".into()));
        assert_eq!(at(70), (Level::Attention, false, "Much of its life is used up".into()));
        assert_eq!(at(89), (Level::Attention, false, "Much of its life is used up".into()));
        assert_eq!(at(90), (Level::Attention, true, "Close to the end of its life".into()));
        assert_eq!(at(120), (Level::Attention, true, "Past its rated life".into()));
    }

    #[test]
    fn spare_blocks_and_alarms() {
        let result = |data| {
            let check = after_check(data);
            (check.level, check.urgent, check.sentence)
        };
        let spare = |left: u32, limit: Value| {
            result(json!({"percentage_used": 5, "available_spare": left, "available_spare_threshold": limit}))
        };
        assert_eq!(spare(21, json!(10)), (Level::Good, false, "Wear is still low".into()));
        assert_eq!(spare(20, json!(10)), (Level::Attention, false, "Spare blocks are getting low".into()));
        assert_eq!(spare(10, json!(10)), (Level::Attention, true, "Spare blocks are running out".into()));
        assert_eq!(spare(11, json!(null)), (Level::Attention, false, "Spare blocks are getting low".into()));
        // Some SSDs report a strange limit. Nothing is used up while all of it is left.
        assert_eq!(spare(100, json!(95)).0, Level::Good);
        let errors = result(json!({"percentage_used": 75, "media_errors": 3, "critical_warning": 0}));
        assert_eq!(errors, (Level::Attention, true, "Has errors, back up your data".into()));
        let alarm = result(json!({"percentage_used": 5, "media_errors": 0, "critical_warning": 1}));
        assert_eq!(alarm, (Level::Attention, true, "Reports a serious problem".into()));
        assert!(after_check(json!({"critical_warning": 2})).detail.text.contains("too hot"));
    }

    #[test]
    fn a_failing_ssd_is_not_asked_to_write_more() {
        let kinds = |data| -> Vec<ActionKind> {
            after_check(data).detail.actions.into_iter().map(|a| a.kind).collect()
        };
        let healthy = kinds(json!({"percentage_used": 5}));
        assert_eq!(healthy, [ActionKind::ReadSmart { device: "/dev/nvme0".into() }, ActionKind::DiskTest]);
        let failing = kinds(json!({"percentage_used": 5, "media_errors": 1}));
        assert!(matches!(failing[0], ActionKind::Guide { .. }));
        assert!(!failing.contains(&ActionKind::DiskTest));
        assert!(!kinds(json!({"percentage_used": 75})).contains(&ActionKind::DiskTest), "worn");
    }

    #[test]
    fn unread_and_unreadable_ssds() {
        let check = line(&sample(), &[], "ssd");
        assert_eq!(
            (check.level, check.sentence.as_str()),
            (Level::NotChecked, "Reading its wear needs sudo")
        );
        assert_eq!(check.detail.actions[0].kind, ActionKind::ReadSmart { device: "/dev/nvme0".into() });
        // The log of an SSD that was replaced says nothing about the one in the laptop now.
        assert_eq!(
            after_check(json!({"model": "OTHER 1TB", "percentage_used": 99})).level,
            Level::NotChecked
        );
        let same = json!({"model": "INTEL  SSDPEKNU512GZ ", "percentage_used": 23});
        assert_eq!(after_check(same).value, "23% worn");
        assert_eq!(after_check(json!({"model": null})).level, Level::NotChecked);
        assert_eq!(find(&with(|d| d.smart_device = None), &[], En, "ssd"), None);
        assert_eq!(find(&with(|d| d.rotational = Some(true)), &[], En, "ssd"), None);
    }

    /// The sample laptop where udisks tells the health of the SSD.
    fn live(edit: impl Fn(&mut Smart)) -> Data {
        let mut smart = Smart {
            model: Some("INTEL SSDPEKNU512GZ".into()),
            critical_warning: Some(0.0),
            available_spare: Some(100.0),
            percentage_used: Some(25.0),
            tb_written: Some(87.5),
            unsafe_shutdowns: Some(365.0),
            media_errors: Some(0.0),
            ..Smart::default()
        };
        edit(&mut smart);
        with(|d| d.smart = Some(smart.clone()))
    }

    fn labels(check: &Check) -> Vec<&str> {
        check.detail.actions.iter().map(|a| a.label.as_str()).collect()
    }

    #[test]
    fn a_health_that_is_known_anyway_asks_for_nothing() {
        let check = line(&live(|_| ()), &[], "ssd");
        assert_eq!(
            (check.level, check.sentence.as_str(), &*check.value),
            (Level::Good, "Wear is still low", "25% worn")
        );
        assert_eq!(labels(&check), ["Test the disk speed"]);
        assert_eq!(measured(&check, "Last checked").unwrap().value, "today");
        let check = find(&live(|_| ()), &[], Id, "ssd").unwrap();
        assert_eq!(measured(&check, "Terakhir dicek").unwrap().value, "hari ini");
        assert_eq!(check.value, "25% aus");
        let failing = line(&live(|s| s.critical_warning = Some(8.0)), &[], "ssd");
        assert!(failing.urgent && failing.detail.text.contains("only allows reading"));
        assert_eq!(labels(&failing).len(), 1, "only the guide");
    }

    #[test]
    fn what_is_known_now_counts_more_than_the_history() {
        let old = |model: &str| {
            let data =
                json!({"model": model, "percentage_used": 90, "tb_written": 85.1, "unsafe_shutdowns": 360});
            entry("2026-12-14", "smart", data)
        };
        let check = line(&live(|_| ()), &[old("INTEL SSDPEKNU512GZ")], "ssd");
        assert_eq!(check.value, "25% worn");
        // 2.4 TB in 10 days, and 262.5 TB are left: 1,094 days.
        assert_eq!(measured(&check, "At this pace").unwrap().value, "about 3 years");
        assert_eq!(measured(&check, "Sudden power losses").unwrap().note, "5 more since 14 Dec");
        // Another SSD was in the laptop then.
        let check = line(&live(|_| ()), &[old("OTHER 1TB")], "ssd");
        assert_eq!((check.level, &*check.value), (Level::Good, "25% worn"));
        assert_eq!(measured(&check, "At this pace"), None);
        assert_eq!(measured(&check, "Sudden power losses").unwrap().note, "");
    }

    #[test]
    fn a_health_of_last_year_is_dated_with_its_year() {
        let old =
            |day, losses| entry(day, "smart", json!({"percentage_used": 4, "unsafe_shutdowns": losses}));
        let check = line(&with(|_| ()), &[old("2025-10-08", 3), old("2025-11-14", 5)], "ssd");
        assert_eq!(measured(&check, "Last checked").unwrap().value, "14 Nov 2025");
        assert_eq!(measured(&check, "Sudden power losses").unwrap().note, "2 more since 8 Oct 2025");
    }

    /// The app saves the live health while the page may be open.
    #[test]
    fn saving_the_health_changes_nothing_on_the_page() {
        let data = live(|_| ());
        let smart = data.disk.as_ref().unwrap().smart.as_ref();
        let old = entry("2026-12-08", "smart", json!({"tb_written": 80, "unsafe_shutdowns": 363}));
        let mut saved = live_entry(smart.unwrap(), super::super::testing::now()).unwrap();
        saved.ts = saved.ts.replace("10:00:00", "09:59:00");
        let before = line(&data, std::slice::from_ref(&old), "ssd");
        assert_eq!(measured(&before, "Sudden power losses").unwrap().note, "2 more since 8 Dec");
        assert_eq!(line(&data, &[old, saved], "ssd"), before);
    }

    #[test]
    fn a_missing_program_is_said_before_anything_is_chosen() {
        let without = |install: Option<&str>| {
            with(|d| (d.has_smartctl, d.smartctl_install) = (false, install.map(String::from)))
        };
        let apt = without(Some("sudo apt install smartmontools"));
        let check = line(&apt, &[], "ssd");
        assert_eq!((check.level, check.sentence.as_str()), (Level::NotChecked, "Needs smartmontools first"));
        assert_eq!(labels(&check), ["Install smartmontools", "Test the disk speed"]);
        assert_eq!(check.detail.actions[0].hint, "asks for your password");
        assert_eq!(terminal(&check), Some("sudo apt install smartmontools"));
        // It names the action that is there afterwards.
        let next = |history: &[Entry]| labels(&line(&sample(), history, "ssd"))[0].to_string();
        let note = |check: &Check| match &check.detail.actions[0].kind {
            ActionKind::Terminal { note, .. } => note.clone(),
            other => panic!("{other:?}"),
        };
        assert!(note(&check).contains(&format!("{:?}", next(&[]))), "{}", note(&check));
        // Checked once, and the program was removed later.
        let old = [entry("2026-12-08", "smart", json!({"percentage_used": 23}))];
        let check = line(&apt, &old, "ssd");
        assert_eq!((check.level, &*check.value), (Level::Good, "23% worn"));
        assert_eq!(labels(&check), ["Install smartmontools", "Test the disk speed"]);
        assert!(note(&check).contains(&format!("{:?}", next(&old))), "{}", note(&check));

        // Nobody knows how to install it here, so the text has to say what is needed.
        assert_eq!(line(&without(None), &[], "ssd").sentence, "Needs smartmontools first");
        let names_it = |data: &Data, history: &[Entry]| {
            line(data, history, "ssd").detail.text.contains("needs the package smartmontools")
        };
        for history in [&[][..], &old] {
            assert_eq!(labels(&line(&without(None), history, "ssd")), ["Test the disk speed"]);
            assert!(names_it(&without(None), history));
            assert!(!names_it(&apt, history) && !names_it(&sample(), history));
            assert!(!names_it(&live(|_| ()), history));
        }
    }

    /// Half used after 100 TB, so another 100 TB are left.
    fn after_two_checks(first_day: &str, first_tb: f64) -> Check {
        let first = json!({"percentage_used": 49, "tb_written": first_tb, "unsafe_shutdowns": 360});
        let last = json!({"percentage_used": 50, "tb_written": 100, "unsafe_shutdowns": 363});
        let history = [entry(first_day, "smart", first), entry("2026-12-20", "smart", last)];
        line(&sample(), &history, "ssd")
    }

    #[test]
    fn remaining_life_comes_from_two_checks() {
        // 1 TB in 10 days: 1,000 days left.
        let check = after_two_checks("2026-12-10", 99.0);
        assert_eq!(check.level, Level::Good);
        assert_eq!(measured(&check, "At this pace").unwrap().value, "about 3 years");
        assert!(labels(&check).contains(&"Test the disk speed"));
        assert_eq!(measured(&check, "Sudden power losses").unwrap().note, "3 more since 10 Dec");
        // 2 TB in 10 days: 500 days left.
        let check = after_two_checks("2026-12-10", 98.0);
        assert_eq!(
            (check.level, check.sentence.as_str()),
            (Level::Suggestion, "Worn out in about 16 months")
        );
        assert!(!labels(&check).contains(&"Test the disk speed"), "it wears out fast enough already");
        // Six days are too short to tell, seven are enough.
        assert_eq!(measured(&after_two_checks("2026-12-14", 98.0), "At this pace"), None);
        assert!(measured(&after_two_checks("2026-12-13", 98.0), "At this pace").is_some());
        // Nothing written, or less than before.
        assert_eq!(measured(&after_two_checks("2026-12-10", 100.0), "At this pace"), None);
        assert_eq!(measured(&after_two_checks("2026-12-10", 300.0), "At this pace"), None);
    }

    #[test]
    fn a_new_ssd_has_no_estimate() {
        let checks = [
            entry("2026-12-01", "smart", json!({"percentage_used": 0, "tb_written": 0.5})),
            entry("2026-12-20", "smart", json!({"percentage_used": 0, "tb_written": 1.5})),
        ];
        let check = line(&sample(), &checks, "ssd");
        assert_eq!((check.level, check.value.as_str()), (Level::Good, "0% worn"));
        assert_eq!(measured(&check, "At this pace"), None);
    }

    #[test]
    fn how_long_reads_naturally() {
        assert_eq!(how_long(0.3, En), "under a month");
        assert_eq!(how_long(1.2, En), "about a month");
        assert_eq!(how_long(23.4, En), "about 23 months");
        assert_eq!(how_long(47.0, Id), "sekitar 4 tahun");
        assert_eq!(how_long(900.0, En), "over 20 years");
    }

    #[test]
    fn trim_command() {
        let off = with(|d| d.trim = Some(Trim::default()));
        let check = line(&off, &[], "trim");
        assert_eq!(check.level, Level::Suggestion);
        assert_eq!(terminal(&check), Some("sudo systemctl enable --now fstrim.timer"));
    }
}
