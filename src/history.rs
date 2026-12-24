//! Append-only history, one JSON object per line:
//! `{"ts": iso, "kind": "snapshot"|"stress"|"disk"|"smart", "data": {...}, "source"?: str}`.
//!
//! Lives in `$SEHATOP_HOME` or `~/.local/share/sehatop/history.jsonl`. The first use copies the
//! file of the older `sehat` tool, so its measurements carry on. Lines are never rewritten.

use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Datelike, Days, FixedOffset, Local, NaiveDate, SecondsFormat, TimeDelta};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::bench;
use crate::checks;
use crate::lang::Lang;
use crate::model::{Data, Logs, Space};
use crate::util;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// Local time with offset: "2026-12-09T09:30:00+08:00".
    pub ts: String,
    pub kind: String,
    #[serde(default)]
    pub data: Value,
    /// Set when somebody measured it by hand; kept as a baseline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

impl Entry {
    /// A number inside `data`.
    pub fn num(&self, key: &str) -> Option<f64> {
        self.data.get(key)?.as_f64()
    }

    /// `None` when `ts` is not a full timestamp. `load` leaves such entries out.
    pub(crate) fn time(&self) -> Option<DateTime<FixedOffset>> {
        DateTime::parse_from_rfc3339(&self.ts).ok()
    }

    /// The day on the user's clock when it was measured.
    pub(crate) fn date(&self) -> Option<NaiveDate> {
        Some(self.time()?.date_naive())
    }
}

// ---------------------------------------------------------------- the file

/// Where the history is, and the older tool's file it can start from.
#[derive(Debug, PartialEq)]
struct Place {
    file: PathBuf,
    older: Option<PathBuf>,
}

/// `custom` is `$SEHATOP_HOME`. Whoever sets it wants a separate history, so nothing is copied.
fn place(custom: Option<&OsStr>, home: &Path) -> Place {
    match custom.filter(|dir| !dir.is_empty()) {
        Some(dir) => Place { file: Path::new(dir).join("history.jsonl"), older: None },
        None => {
            let share = home.join(".local/share");
            Place {
                file: share.join("sehatop/history.jsonl"),
                older: Some(share.join("sehat/history.jsonl")),
            }
        }
    }
}

fn my_place() -> Place {
    place(std::env::var_os("SEHATOP_HOME").as_deref(), &util::home())
}

/// Everything sehatop remembers is in this folder. It may not exist yet.
pub(crate) fn folder() -> PathBuf {
    my_place().file.parent().map(Path::to_path_buf).unwrap_or_default()
}

/// Start with a copy of the older tool's history when there is none yet.
fn adopt(place: &Place) -> std::io::Result<()> {
    let Some(older) = place.older.as_ref().filter(|p| p.is_file()) else { return Ok(()) };
    // Not `exists`: a link counts too, even when the drive it points to is not there right now.
    if place.file.symlink_metadata().is_ok() {
        return Ok(());
    }
    if let Some(dir) = place.file.parent() {
        fs::create_dir_all(dir)?;
    }
    // Under a temporary name first, so an interrupted copy is never taken for the history.
    let copy = place.file.with_extension(format!("{}.tmp", std::process::id()));
    let copied = fs::copy(older, &copy)
        .and_then(|_| File::open(&copy)?.sync_all())
        .and_then(|()| put_in_place(&copy, &place.file));
    // Still there when something went wrong or when somebody else was faster.
    let _ = fs::remove_file(&copy);
    copied
}

/// Give the copy its real name, but never in the place of a history that another first start has
/// put there in the meantime.
fn put_in_place(copy: &Path, file: &Path) -> std::io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    if renameat_with(CWD, copy, CWD, file, RenameFlags::NOREPLACE).is_ok() {
        return Ok(());
    }
    // Either the name is taken, or this file system (NFS, for one) doesn't know the flag. A hard
    // link never replaces anything either, and it tells which of the two it was.
    match fs::hard_link(copy, file) {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        linked => linked,
    }
}

/// All entries, oldest first. Lines that can't be read are skipped, and so are entries from the
/// future.
pub fn load() -> Vec<Entry> {
    load_from(&my_place())
}

fn load_from(place: &Place) -> Vec<Entry> {
    let file = match (adopt(place), &place.older) {
        // The copy failed, for example on a full disk: still show what the older tool knows.
        (Err(_), Some(older)) => older,
        _ => &place.file,
    };
    parse(&fs::read(file).unwrap_or_default(), Local::now().fixed_offset())
}

/// An entry more than a day ahead was saved while the clock was wrong. It would count as the
/// latest one until that day comes and hide every test in between. A small difference between two
/// clocks does no harm.
fn parse(bytes: &[u8], now: DateTime<FixedOffset>) -> Vec<Entry> {
    let mut entries: Vec<(DateTime<FixedOffset>, Entry)> = String::from_utf8_lossy(bytes)
        .lines()
        .filter_map(|line| {
            let entry: Entry = serde_json::from_str(line).ok()?;
            let time = entry.time().filter(|time| *time - now <= TimeDelta::days(1))?;
            Some((time, entry))
        })
        .collect();
    // Compared as points in time: the text order is wrong after travelling to another time zone.
    entries.sort_by_key(|(time, _)| *time);
    entries.into_iter().map(|(_, entry)| entry).collect()
}

pub fn append(kind: &str, data: Value) -> std::io::Result<Entry> {
    append_to(&my_place(), kind, data)
}

fn append_to(place: &Place, kind: &str, data: Value) -> std::io::Result<Entry> {
    // Must come first: once the new file exists, the older one is never copied.
    adopt(place)?;
    if let Some(dir) = place.file.parent() {
        fs::create_dir_all(dir)?;
    }
    let ts = Local::now().to_rfc3339_opts(SecondsFormat::Secs, false);
    let entry = Entry { ts, kind: kind.to_string(), data, source: None };
    let mut file = OpenOptions::new().read(true).append(true).create(true).open(&place.file)?;
    let mut line = serde_json::to_string(&entry)?;
    line.push('\n');
    // After a power cut the last line can be cut off. Leave it alone and start a fresh one.
    if !ends_with_newline(&mut file)? {
        line.insert(0, '\n');
    }
    // One write, so two copies of the app never mix their lines.
    file.write_all(line.as_bytes())?;
    Ok(entry)
}

/// Also true for an empty file.
fn ends_with_newline(file: &mut File) -> std::io::Result<bool> {
    if file.metadata()?.len() == 0 {
        return Ok(true);
    }
    let mut last = [0];
    file.seek(SeekFrom::End(-1))?;
    file.read_exact(&mut last)?;
    Ok(last == *b"\n")
}

/// The last entry of this kind.
pub fn latest<'a>(entries: &'a [Entry], kind: &str) -> Option<&'a Entry> {
    entries.iter().rfind(|e| e.kind == kind)
}

// ---------------------------------------------------------------- snapshots

/// The numbers worth keeping from a full reading, under the same keys the older tool used.
pub fn snapshot(data: &Data) -> Value {
    snapshot_on(data, Local::now().date_naive())
}

fn snapshot_on(data: &Data, today: NaiveDate) -> Value {
    let (system, cpu, power) = (data.system.as_ref(), data.cpu.as_ref(), data.power.as_ref());
    let battery = data.battery.as_ref().filter(|b| b.present);
    let disk = data.disk.as_ref();
    let root = disk.and_then(|d| d.root);
    json!({
        "battery_health_pct": battery.and_then(|b| b.health_pct),
        "charge_limit": battery.and_then(|b| b.charge_limit),
        "disk_used_pct": root.map(|r| r.pct),
        "disk_free": root.map(|r| r.free),
        // Also marks that `disk_used_pct` is counted like `df`; see `disk_share`.
        "disk_total": root.map(|r| r.total),
        "cpu_temp_c": cpu.and_then(|c| c.temp_idle_c.or(c.temp_c)),
        "load1": system.and_then(|s| s.load).map(|l| l[0]),
        "profile": power.and_then(|p| p.profile.as_deref()),
        "graphics": power.and_then(|p| p.graphics.as_deref()),
        "ram_available": data.memory.as_ref().and_then(|m| m.available),
        "uptime_s": system.and_then(|s| s.uptime_s),
        "written_since_boot": disk.and_then(|d| d.written_since_boot),
        "wifi_recoveries_7d": data.logs.as_ref().filter(|l| l.readable && l.has_wifi)
            .map(|l| recent_crashes(l, today).iter().map(|(_, n)| n).sum::<u32>()),
    })
}

/// WiFi crashes per day for today and the six days before, oldest first.
pub(crate) fn recent_crashes(logs: &Logs, today: NaiveDate) -> Vec<(NaiveDate, u32)> {
    logs.wifi_crashes
        .iter()
        .filter_map(|(day, n)| Some((day.parse::<NaiveDate>().ok()?, *n)))
        .filter(|(day, n)| *n > 0 && (0..7).contains(&(today - *day).num_days()))
        .collect()
}

/// No snapshot in the last 20 hours, so opening the app should save one.
pub fn snapshot_due(entries: &[Entry]) -> bool {
    snapshot_due_at(entries, Local::now().fixed_offset())
}

/// 20 and not 24 hours, so opening the app a bit earlier than yesterday still counts as a new
/// day. The distance is absolute: one entry from a wrong clock far in the future must not stop
/// snapshots until then.
fn snapshot_due_at(entries: &[Entry], now: DateTime<FixedOffset>) -> bool {
    !entries
        .iter()
        .filter(|e| e.kind == "snapshot")
        .filter_map(Entry::time)
        .any(|time| (now - time).abs() < TimeDelta::hours(20))
}

/// The life of an SSD is estimated from readings over weeks, so one per week is enough. More would
/// only fill the notes of the History page.
const SMART_EVERY_DAYS: i64 = 7;

/// The SSD's health as an entry to save, when it was read without a password and the newest entry
/// of this SSD is older than a week.
pub fn smart_due(entries: &[Entry], data: &Data) -> Option<Value> {
    smart_due_at(entries, data, Local::now().fixed_offset())
}

fn smart_due_at(entries: &[Entry], data: &Data, now: DateTime<FixedOffset>) -> Option<Value> {
    let smart = data.disk.as_ref()?.smart.as_ref()?;
    let recent = |time: DateTime<FixedOffset>| now - time <= TimeDelta::days(SMART_EVERY_DAYS);
    if ssd_checks(entries, data).iter().filter_map(|e| e.time()).any(recent) {
        return None;
    }
    serde_json::to_value(smart).ok()
}

// ---------------------------------------------------------------- picking entries

/// Below this many seconds a load test can end before the heatsink is warm, and then even a laptop
/// with blocked fans looks cool. `sehatop stress -s 5` stores such a test.
const FULL_TEST_S: f64 = 20.0;

/// Load tests that ran long enough and measured a temperature, with their highest one. An entry
/// that doesn't say how long it took counts as a full one.
pub(crate) fn load_tests(entries: &[Entry]) -> Vec<(&Entry, f64)> {
    entries
        .iter()
        .filter(|e| e.kind == "stress")
        .filter(|e| e.data.get("cancelled").and_then(Value::as_bool) != Some(true))
        .filter(|e| e.num("seconds").is_none_or(|s| s >= FULL_TEST_S))
        .filter_map(|e| Some((e, e.num("max_temp_c")?)))
        .collect()
}

/// Checks of the SSD that is in the laptop now. What an SSD that was replaced once reported says
/// nothing about this one.
pub(crate) fn ssd_checks<'a>(entries: &'a [Entry], data: &Data) -> Vec<&'a Entry> {
    let words = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    let mine = data.disk.as_ref().and_then(|d| d.model.as_deref()).map(words);
    entries
        .iter()
        .filter(|e| e.kind == "smart")
        .filter(|e| match (&mine, e.data.get("model").and_then(Value::as_str)) {
            (Some(mine), Some(model)) => *mine == words(model),
            _ => true,
        })
        .collect()
}

/// Share of the disk in use, counted like `df`. The older tool divided by the whole disk, with
/// the blocks that are reserved for the system, so its numbers are a few points too low.
/// `disk_total` is missing there.
fn disk_share(entry: &Entry, now: Option<&Space>) -> Option<f64> {
    let pct = entry.num("disk_used_pct")?;
    let usable = now.map_or(0, |s| s.used.saturating_add(s.free));
    match now {
        Some(space) if entry.num("disk_total").is_none() && usable > 0 => {
            Some((pct * space.total as f64 / usable as f64).min(100.0))
        }
        _ => Some(pct),
    }
}

// ---------------------------------------------------------------- the History page

/// One line of the History page, and everything about it.
#[derive(Debug, Clone, PartialEq)]
pub struct Trend {
    pub topic: Topic,
    /// "Disk used"
    pub name: &'static str,
    /// The earlier value and the one now. With only one of them there is nothing to compare.
    pub before: Option<String>,
    pub now: Option<String>,
    /// The day of the earlier value: "12 Dec".
    pub day: Option<String>,
    /// "+18", "same", or why there is nothing to compare: "tested once".
    pub change: String,
    pub verdict: Verdict,
    /// The latest value is one that the Health page warns about.
    pub alarming: bool,
    /// The change in a sentence, and what a good value is.
    pub about: [String; 2],
    pub chart: Chart,
}

/// What a change means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Worse,
    Better,
    /// No more than it moves by itself.
    Normal,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Chart {
    /// Oldest first. `None`: nothing was measured that day.
    pub bars: Vec<(NaiveDate, Option<f64>)>,
    /// How many of the newest days belong to the change. `None` when every bar is a test, however
    /// many days lie between two of them.
    pub days: Option<usize>,
    /// Bottom and top.
    pub low: f64,
    pub high: f64,
    /// Where the Health page starts to warn, and on which side of it.
    pub limit: f64,
    pub worse_above: bool,
    pub unit: &'static str,
    /// What to do while there are too few bars for a chart.
    pub wait: &'static str,
}

/// A measured value and its day.
type Point = (NaiveDate, f64);

/// Days or tests in one chart, which is more than the widest window has room for.
const BARS: usize = 45;
/// Compare with about a month ago. Longer hides what changed lately, shorter hides slow changes.
const COMPARE_DAYS: i64 = 30;
/// From here on "12 Dec" would be taken for the one of this year.
const OTHER_YEAR_DAYS: i64 = 330;

/// What a trend is about, in the order of the page, which is also the order of importance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Topic {
    Disk,
    Battery,
    Wear,
    Heat,
}

impl Topic {
    /// Keeps the selection on its line while others arrive.
    pub fn id(self) -> &'static str {
        match self {
            Topic::Disk => "disk",
            Topic::Battery => "battery",
            Topic::Wear => "wear",
            Topic::Heat => "heat",
        }
    }

    /// At most 16 characters, so a line fits beside the smallest pane.
    fn name(self, lang: Lang) -> &'static str {
        match self {
            Topic::Disk => lang.t("Disk used", "Disk terpakai"),
            Topic::Battery => lang.t("Battery capacity", "Kondisi baterai"),
            Topic::Wear => lang.t("SSD wear", "Keausan SSD"),
            Topic::Heat => lang.t("Heat under load", "Suhu tes beban"),
        }
    }

    /// The value as it is shown. A battery changes so slowly that a tenth counts; for the others it
    /// is noise.
    fn rounded(self, value: f64) -> f64 {
        if self == Topic::Battery { (value * 10.0).round() / 10.0 } else { value.round() }
    }

    fn number(self, value: f64, lang: Lang) -> String {
        let value = self.rounded(value);
        lang.num(value, usize::from(value.fract() != 0.0))
    }

    fn show(self, value: f64, lang: Lang) -> String {
        let unit = if self == Topic::Heat { "°C" } else { "%" };
        format!("{}{unit}", self.number(value, lang))
    }

    /// "+18", or "same".
    fn change(self, delta: f64, lang: Lang) -> String {
        if delta == 0.0 {
            return lang.t("same", "sama").to_string();
        }
        let sign = if delta > 0.0 { "+" } else { "−" };
        // Next to ten points or more a tenth is noise for a battery, too.
        let size = if delta.abs() >= 10.0 { delta.abs().round() } else { delta.abs() };
        format!("{sign}{}", self.number(size, lang))
    }

    /// The same as a sentence.
    fn change_since(self, delta: f64, day: &str, lang: Lang) -> String {
        let (up, size) = (delta > 0.0, self.number(delta.abs(), lang));
        if self == Topic::Heat {
            let than = lang.t("than in the test before, on", "dari tes sebelumnya,");
            return match (delta == 0.0, up) {
                (true, _) => lang.t(
                    format!("The same as in the test before, on {day}."),
                    format!("Sama seperti tes sebelumnya, {day}."),
                ),
                (_, true) => format!("{size}°C {} {than} {day}.", lang.t("hotter", "lebih panas")),
                (_, false) => format!("{size}°C {} {than} {day}.", lang.t("cooler", "lebih dingin")),
            };
        }
        if delta == 0.0 {
            return lang.t(format!("The same as on {day}."), format!("Masih sama seperti {day}."));
        }
        let direction = if up { lang.t("Up", "Naik") } else { lang.t("Down", "Turun") };
        let points = if size == "1" { "point" } else { "points" };
        lang.t(
            format!("{direction} {size} {points} since {day}."),
            format!("{direction} {size} poin sejak {day}."),
        )
    }

    /// Why there is nothing to compare, for the line and as a sentence. `earlier` is the day of the
    /// only value when that isn't today's.
    fn alone(self, earlier: Option<&str>, lang: Lang) -> (&'static str, String) {
        let Some(day) = earlier else {
            let sentence = lang.t("Read for the first time today.", "Baru dicatat pertama kali hari ini.");
            return (lang.t("first day", "hari pertama"), sentence.to_string());
        };
        match self {
            Topic::Heat => (
                lang.t("tested once", "sekali dites"),
                lang.t(format!("Tested once, on {day}."), format!("Baru sekali dites, {day}.")),
            ),
            Topic::Wear => (
                lang.t("checked once", "sekali dicek"),
                lang.t(format!("Checked once, on {day}."), format!("Baru sekali dicek, {day}.")),
            ),
            Topic::Disk | Topic::Battery => (
                lang.t("not read yet", "belum dibaca"),
                lang.t(format!("Last read on {day}."), format!("Terakhir dibaca {day}.")),
            ),
        }
    }

    /// The Health page warns from here on.
    fn limit(self) -> f64 {
        match self {
            Topic::Disk => checks::DISK_LIMIT,
            Topic::Battery => checks::BATTERY_LIMIT,
            Topic::Wear => checks::WEAR_LIMIT,
            Topic::Heat => checks::HEAT_LIMIT,
        }
    }

    /// Whether more of it is bad news.
    fn worse_above(self) -> bool {
        self != Topic::Battery
    }

    fn is_alarming(self, value: f64) -> bool {
        if self.worse_above() { value >= self.limit() } else { value < self.limit() }
    }

    fn good_value(self, lang: Lang) -> String {
        let limit = self.show(self.limit(), lang);
        match self {
            Topic::Disk => {
                lang.t(format!("Above {limit} it gets tight."), format!("Di atas {limit} mulai sempit."))
            }
            Topic::Battery => lang.t(
                format!("It was 100% when new. Below {limit} it runs out fast."),
                format!("Saat baru 100%. Di bawah {limit} jadi cepat habis."),
            ),
            Topic::Wear => lang.t(
                format!("From {limit} on, plan for a new SSD."),
                format!("Mulai {limit}, siapkan SSD pengganti."),
            ),
            Topic::Heat => {
                lang.t(format!("It should stay below {limit}."), format!("Sebaiknya di bawah {limit}."))
            }
        }
    }

    fn verdict(self, delta: f64) -> Verdict {
        let noise = match self {
            // Downloads and builds move the disk a few points within a normal day.
            Topic::Disk => 5.0,
            // The battery's own estimate wobbles by about a point.
            Topic::Battery => 2.0,
            // Wear counts in whole points and only ever goes up; one or two is normal use.
            Topic::Wear => 5.0,
            // A warmer room alone moves the result by a few degrees.
            Topic::Heat => 5.0,
        };
        let worse = if self.worse_above() { delta } else { -delta };
        if worse >= noise {
            Verdict::Worse
        } else if worse <= -noise {
            Verdict::Better
        } else {
            Verdict::Normal
        }
    }

    /// The headline when this is the most important change. At most 35 characters, which is what
    /// fits beside the smallest pane.
    fn news(self, worse: bool, day: &str, lang: Lang) -> String {
        let (en, id) = match (self, worse) {
            (Topic::Disk, true) => ("Disk use is up since", "Disk makin penuh sejak"),
            (Topic::Disk, false) => ("Disk use is down since", "Disk makin lega sejak"),
            (Topic::Battery, true) => ("The battery holds less since", "Kondisi baterai turun sejak"),
            (Topic::Battery, false) => ("The battery holds more since", "Kondisi baterai naik sejak"),
            (Topic::Wear, true) => ("The SSD is more worn than on", "SSD makin aus sejak"),
            (Topic::Wear, false) => ("The SSD is less worn than on", "Keausan SSD turun sejak"),
            (Topic::Heat, true) => ("Hotter under load than on", "Tes beban makin panas sejak"),
            (Topic::Heat, false) => ("Cooler under load than on", "Tes beban makin adem sejak"),
        };
        format!("{} {day}", lang.t(en, id))
    }

    fn wait(self, lang: Lang) -> &'static str {
        match self {
            Topic::Disk | Topic::Battery => lang.t(
                "A chart appears here once you have opened sehatop on three days.",
                "Grafiknya muncul di sini setelah kamu buka sehatop di tiga hari.",
            ),
            Topic::Wear => lang.t(
                "A chart appears here after three checks of the SSD.",
                "Grafiknya muncul di sini setelah SSD tiga kali dicek.",
            ),
            Topic::Heat => lang.t(
                "A chart appears here after three load tests. You find the test on the Health page, under \
                 Cooling.",
                "Grafiknya muncul di sini setelah tiga tes beban. Tesnya ada di halaman Kondisi, di baris \
                 Pendinginan.",
            ),
        }
    }

    fn chart(self, bars: Vec<(NaiveDate, Option<f64>)>, days: Option<usize>, lang: Lang) -> Chart {
        // Hardly any laptop stays below 40°C under load, and CPUs stop themselves around 100°C.
        let (low, unit) = if self == Topic::Heat { (40.0, "°") } else { (0.0, "%") };
        let (limit, worse_above, wait) = (self.limit(), self.worse_above(), self.wait(lang));
        Chart { bars, days, low, high: 100.0, limit, worse_above, unit, wait }
    }

    fn trend(
        self,
        before: Option<Point>,
        now: Option<f64>,
        chart: Chart,
        today: NaiveDate,
        lang: Lang,
    ) -> Trend {
        let day = before.map(|(day, _)| day_text(day, today, lang));
        // The difference between the numbers that are shown, or "56% → 57%" could be "same".
        let delta = before.zip(now).map(|((_, old), new)| {
            let delta = self.rounded(new) - self.rounded(old);
            (delta * 10.0).round() / 10.0
        });
        let (change, sentence) = match (delta, &day) {
            (Some(delta), Some(day)) => (self.change(delta, lang), self.change_since(delta, day, lang)),
            _ => {
                let (words, sentence) = self.alone(day.as_deref(), lang);
                (words.to_string(), sentence)
            }
        };
        Trend {
            topic: self,
            name: self.name(lang),
            before: before.map(|(_, value)| self.show(value, lang)),
            now: now.map(|value| self.show(value, lang)),
            day,
            change,
            verdict: delta.map_or(Verdict::Normal, |delta| self.verdict(delta)),
            alarming: now.or(before.map(|(_, value)| value)).is_some_and(|value| self.is_alarming(value)),
            about: [sentence, self.good_value(lang)],
            chart,
        }
    }
}

/// "12 Dec", with its year when it isn't the last 12 December.
fn day_text(day: NaiveDate, today: NaiveDate, lang: Lang) -> String {
    let short = lang.day(&day.to_string());
    if (today - day).num_days() > OTHER_YEAR_DAYS { format!("{short} {}", day.year()) } else { short }
}

pub fn trends(entries: &[Entry], data: &Data, lang: Lang) -> Vec<Trend> {
    trends_on(entries, data, lang, Local::now().date_naive())
}

pub(crate) fn trends_on(entries: &[Entry], data: &Data, lang: Lang, today: NaiveDate) -> Vec<Trend> {
    let root = data.disk.as_ref().and_then(|d| d.root);
    let health = data.battery.as_ref().filter(|b| b.present).and_then(|b| b.health_pct);
    let snapshots = |value: &dyn Fn(&Entry) -> Option<f64>| -> Vec<Point> {
        let all = entries.iter().filter(|e| e.kind == "snapshot");
        all.filter_map(|e| Some((e.date()?, value(e)?))).collect()
    };
    let disk = snapshots(&|e| disk_share(e, root.as_ref()));
    let battery = snapshots(&|e| e.num("battery_health_pct"));
    let mut wear: Vec<Point> = ssd_checks(entries, data)
        .iter()
        .filter_map(|e| Some((e.date()?, e.num("percentage_used")?)))
        .collect();
    // Saved once a week, but known now.
    let live_wear = data.disk.as_ref().and_then(|d| d.smart.as_ref()?.percentage_used);
    if let Some(now) = live_wear {
        wear.retain(|(day, _)| *day != today);
        wear.push((today, now));
    }
    // A CPU that was far too slow makes little heat, which would look like better cooling.
    let heat: Vec<Point> = load_tests(entries)
        .iter()
        .filter(|(e, _)| checks::slow_test(e).is_none())
        .filter_map(|(e, max)| Some((e.date()?, *max)))
        .collect();
    [
        per_day(Topic::Disk, &disk, root.map(|r| r.pct), today, lang),
        per_day(Topic::Battery, &battery, health, today, lang),
        ssd_wear(&wear, live_wear.is_some(), today, lang),
        per_test(Topic::Heat, &heat, today, lang),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// What to compare a value of this day with: the oldest point of the month before, or else the
/// newest of all that are older. `points` are oldest first, also below.
fn a_month_before(day: NaiveDate, points: &[Point]) -> Option<Point> {
    let mut past = points.iter().copied().filter(|(d, _)| *d < day);
    let recent = past.clone().find(|(d, _)| (day - *d).num_days() <= COMPARE_DAYS);
    recent.or(past.next_back())
}

/// `now` is the current reading.
fn per_day(topic: Topic, points: &[Point], now: Option<f64>, today: NaiveDate, lang: Lang) -> Option<Trend> {
    let last_of = |day: NaiveDate| points.iter().rfind(|(d, _)| *d == day).map(|(_, value)| *value);
    let now = now.or_else(|| last_of(today));
    let before = a_month_before(today, points);
    if before.is_none() && now.is_none() {
        return None;
    }
    let days = (0..BARS as u64).rev().filter_map(|back| today.checked_sub_days(Days::new(back)));
    let bars = days.map(|day| (day, if day == today { now } else { last_of(day) })).collect();
    let since = before.map_or(0, |(day, _)| (today - day).num_days());
    // What is older than a month doesn't have to be in view.
    let since = if since <= COMPARE_DAYS { since as usize + 1 } else { 0 };
    Some(topic.trend(before, now, topic.chart(bars, Some(since), lang), today, lang))
}

/// A single test is the thing to compare the next one with, so it stands under "before".
fn per_test(topic: Topic, points: &[Point], today: NaiveDate, lang: Lang) -> Option<Trend> {
    let (before, now) = match points {
        [] => return None,
        [only] => (*only, None),
        [.., before, now] => (*before, Some(now.1)),
    };
    Some(topic.trend(Some(before), now, bar_per_point(topic, points, lang), today, lang))
}

/// Readings of one week hardly differ, so unlike a test the last one is compared with a month
/// before. `live`: it is what the SSD says right now, and not the thing to compare the next one with.
fn ssd_wear(points: &[Point], live: bool, today: NaiveDate, lang: Lang) -> Option<Trend> {
    let last = *points.last()?;
    let (before, now) = match a_month_before(last.0, points) {
        None if !live => (Some(last), None),
        before => (before, Some(last.1)),
    };
    Some(Topic::Wear.trend(before, now, bar_per_point(Topic::Wear, points, lang), today, lang))
}

fn bar_per_point(topic: Topic, points: &[Point], lang: Lang) -> Chart {
    let shown = &points[points.len().saturating_sub(BARS)..];
    topic.chart(shown.iter().map(|(day, value)| (*day, Some(*value))).collect(), None, lang)
}

/// The most important change in one sentence: "Disk use is up since 12 Dec".
pub fn headline(trends: &[Trend], lang: Lang) -> String {
    let compared = || trends.iter().filter(|t| t.now.is_some()).filter_map(|t| Some((t, t.day.as_deref()?)));
    for (verdict, worse) in [(Verdict::Worse, true), (Verdict::Better, false)] {
        if let Some((trend, day)) = compared().find(|(t, _)| t.verdict == verdict) {
            return trend.topic.news(worse, day, lang);
        }
    }
    match compared().next() {
        Some((_, day)) => {
            lang.t(format!("Not much has changed since {day}"), format!("Belum banyak berubah sejak {day}"))
        }
        None => lang.t("Nothing to compare yet", "Belum ada yang bisa dibandingkan").to_string(),
    }
}

/// The user is here for the first time: what was read is all from today.
pub fn is_first_day(trends: &[Trend]) -> bool {
    let daily = |t: &&Trend| matches!(t.topic, Topic::Disk | Topic::Battery);
    trends.iter().all(|t| t.before.is_none() || t.now.is_none())
        && trends.iter().filter(daily).all(|t| t.before.is_none())
}

/// What happened when, newest first: ("9 Dec", "Load test reached 95°C"). A note says the main
/// thing before its first comma, for places without room for more.
pub fn notes(entries: &[Entry], lang: Lang) -> Vec<(String, String)> {
    let mut notes = Vec::new();
    let mut rest = entries.iter().rev().peekable();
    while let Some(entry) = rest.next() {
        let Some(mut text) = note(entry, lang) else { continue };
        if entry.kind == "snapshot" {
            // There is one for every day, which would bury everything else.
            let (mut times, mut first) = (1, entry);
            while let Some(older) = rest.next_if(|e| e.kind == "snapshot") {
                (times, first) = (times + 1, older);
            }
            if times > 1 {
                let day = lang.day(&first.ts);
                let times = lang.t(format!("{times} times since {day}"), format!("{times} kali sejak {day}"));
                text = format!("{text}, {times}");
            }
        }
        notes.push((lang.day(&entry.ts), text));
    }
    notes
}

/// `None` for a kind that a newer version may have written.
fn note(entry: &Entry, lang: Lang) -> Option<String> {
    Some(match entry.kind.as_str() {
        "snapshot" => lang.t("Health saved", "Kondisi disimpan").to_string(),
        "stress" => stress_note(entry, lang),
        "disk" => disk_note(entry, lang),
        "smart" => match entry.num("percentage_used").map(|v| lang.num(v, 0)) {
            Some(used) => lang.t(format!("SSD check: {used}% worn"), format!("Cek SSD: aus {used}%")),
            None => lang.t("SSD check", "Cek SSD").to_string(),
        },
        _ => return None,
    })
}

fn stress_note(entry: &Entry, lang: Lang) -> String {
    let max = entry.num("max_temp_c").map(|v| lang.num(v, 0));
    let stopped = entry.data.get("cancelled").and_then(Value::as_bool) == Some(true);
    if let Some(slow) = checks::slow_test(entry).filter(|_| !stopped) {
        let speed = format!("{} MHz", lang.num(slow.mhz, 0));
        return match slow.on_purpose {
            true => lang.t(
                format!("Load test: slow on purpose, only {speed} to save power"),
                format!("Tes beban: sengaja pelan, cuma {speed} karena hemat daya"),
            ),
            false => lang.t(
                format!("Load test: held back, only {speed}"),
                format!("Tes beban: tertahan, cuma {speed}"),
            ),
        };
    }
    match (max, stopped) {
        (_, true) => lang.t("Load test stopped early", "Tes beban dihentikan").to_string(),
        (Some(max), _) => lang.t(format!("Load test reached {max}°C"), format!("Tes beban mencapai {max}°C")),
        (None, _) => lang.t("Load test done", "Tes beban selesai").to_string(),
    }
}

/// The two tests with large files, which are what people know from the box.
fn disk_note(entry: &Entry, lang: Lang) -> String {
    let speed = |test: usize| {
        let (key, ..) = bench::DISK_TESTS[test];
        let mb_s = entry.data.get("tests")?.get(key)?.get("mb_s")?.as_f64()?;
        Some(format!("{} MB/s", lang.num(mb_s, 0)))
    };
    let parts: Vec<String> = [
        speed(0).map(|v| lang.t(format!("reads {v}"), format!("baca {v}"))),
        speed(3).map(|v| lang.t(format!("writes {v}"), format!("tulis {v}"))),
    ]
    .into_iter()
    .flatten()
    .collect();
    let name = lang.t("Disk test", "Tes disk");
    if parts.is_empty() { name.to_string() } else { format!("{name}: {}", parts.join(", ")) }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::lang::Lang::{En, Id};
    use crate::model::{Smart, sample};

    fn entry(ts: &str, kind: &str, data: Value) -> Entry {
        let ts = if ts.len() == 10 { format!("{ts}T09:30:00+08:00") } else { ts.to_string() };
        Entry { ts, kind: kind.to_string(), data, source: None }
    }

    fn today() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 24).unwrap()
    }

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    const OLD_LINE: &str = r#"{"ts": "2026-11-02T08:00:00+07:00", "kind": "smart", "data": {"percentage_used": 12}, "source": "by hand"}"#;

    // ------------------------------------------------------------ the file

    #[test]
    fn the_file_follows_the_environment() {
        let home = Path::new("/home/user");
        let normal = Place {
            file: "/home/user/.local/share/sehatop/history.jsonl".into(),
            older: Some("/home/user/.local/share/sehat/history.jsonl".into()),
        };
        assert_eq!(place(None, home), normal);
        assert_eq!(place(Some(OsStr::new("")), home), normal);
        let custom = place(Some(OsStr::new("/data")), home);
        assert_eq!(custom, Place { file: "/data/history.jsonl".into(), older: None });
    }

    #[test]
    fn the_older_history_is_copied_once_and_left_alone() {
        let home = tempfile::tempdir().unwrap();
        let place = place(None, home.path());
        let older = place.older.clone().unwrap();
        assert_eq!(load_from(&place), []);
        assert!(!place.file.exists(), "reading an empty history must not create one");

        write(&older, &format!("{OLD_LINE}\n"));
        let entries = load_from(&place);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].source.as_deref(), Some("by hand"));
        append_to(&place, "stress", json!({"max_temp_c": 80})).unwrap();
        write(&older, "");
        assert_eq!(load_from(&place).len(), 2, "copied only the first time");
        assert_eq!(fs::read_to_string(&older).unwrap(), "");
        let files = fs::read_dir(place.file.parent().unwrap()).unwrap().count();
        assert_eq!(files, 1, "no temporary file is left");
    }

    #[test]
    fn the_first_append_takes_the_older_history_along() {
        let home = tempfile::tempdir().unwrap();
        let place = place(None, home.path());
        write(place.older.as_ref().unwrap(), OLD_LINE);
        append_to(&place, "snapshot", json!({})).unwrap();
        let kinds: Vec<String> = load_from(&place).into_iter().map(|e| e.kind).collect();
        assert_eq!(kinds, ["smart", "snapshot"]);
    }

    /// Two first starts at once: the slower one must not take away what the faster one has saved.
    #[test]
    fn a_copy_never_replaces_a_history() {
        let home = tempfile::tempdir().unwrap();
        let (copy, file) = (home.path().join("copy"), home.path().join("history.jsonl"));
        write(&copy, "older");
        put_in_place(&copy, &file).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "older");
        write(&file, "older and newer");
        write(&copy, "older");
        put_in_place(&copy, &file).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "older and newer");
    }

    #[test]
    fn a_link_to_a_history_elsewhere_stays_a_link() {
        let home = tempfile::tempdir().unwrap();
        let place = place(None, home.path());
        write(place.older.as_ref().unwrap(), OLD_LINE);
        // Points to a drive that is not there right now.
        let elsewhere = home.path().join("drive.jsonl");
        fs::create_dir_all(place.file.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &place.file).unwrap();
        assert_eq!(load_from(&place), []);
        assert_eq!(fs::read_link(&place.file).unwrap(), elsewhere);
        append_to(&place, "snapshot", json!({})).unwrap();
        assert_eq!(fs::read_to_string(&elsewhere).unwrap().lines().count(), 1);
        assert_eq!(fs::read_dir(place.file.parent().unwrap()).unwrap().count(), 1, "no copy is left");
    }

    #[test]
    fn a_failed_copy_still_shows_the_older_history() {
        let home = tempfile::tempdir().unwrap();
        let place = place(None, home.path());
        write(place.older.as_ref().unwrap(), OLD_LINE);
        // A file where the folder should be, so nothing can be written there.
        write(&home.path().join(".local/share/sehatop"), "");
        assert_eq!(load_from(&place).len(), 1);
        assert!(append_to(&place, "snapshot", json!({})).is_err());
    }

    #[test]
    fn append_starts_a_new_line_after_a_broken_one() {
        let home = tempfile::tempdir().unwrap();
        let place = place(Some(home.path().join("new/folder").as_os_str()), home.path());
        let first = append_to(&place, "stress", json!({"max_temp_c": 80})).unwrap();
        let mut text = fs::read_to_string(&place.file).unwrap();
        text.push_str(r#"{"ts": "2026-12-0"#);
        fs::write(&place.file, &text).unwrap();
        let second = append_to(&place, "smart", json!({"percentage_used": 3})).unwrap();
        let after = fs::read_to_string(&place.file).unwrap();
        assert!(after.starts_with(&text) && after.ends_with('\n'), "{after}");
        assert_eq!(load_from(&place), [first, second]);
    }

    #[test]
    fn timestamps_have_an_offset_and_whole_seconds() {
        let home = tempfile::tempdir().unwrap();
        let place = place(Some(home.path().as_os_str()), home.path());
        let ts = append_to(&place, "snapshot", json!({})).unwrap().ts;
        assert_eq!(ts.len(), "2026-12-09T09:30:00+08:00".len(), "{ts}");
        assert!(DateTime::parse_from_rfc3339(&ts).is_ok());
    }

    #[test]
    fn entries_are_sorted_by_the_moment_and_broken_lines_skipped() {
        let text = [
            r#"{"ts": "2026-12-08T05:00:00+00:00", "kind": "second", "data": {}}"#,
            r#"{"ts": "2026-12-08T10:00:00+08:00", "kind": "first", "data": {"n": 4}}"#,
            r#"{"kind": "no time", "data": {}}"#,
            r#"{"ts": "yesterday", "kind": "bad time", "data": {}}"#,
            r#"{"ts": "2026-12-08T10:00:00+08:00", "data": {}}"#,
            "{broken",
            "",
            "[1, 2]",
            r#"{"ts": "2026-12-09T10:00:00+08:00", "kind": "third"}"#,
        ];
        let now = DateTime::parse_from_rfc3339("2026-12-24T10:00:00+08:00").unwrap();
        let entries = parse(text.join("\n").as_bytes(), now);
        let kinds: Vec<&str> = entries.iter().map(|e| e.kind.as_str()).collect();
        assert_eq!(kinds, ["first", "second", "third"]);
        assert_eq!((entries[0].num("n"), entries[2].num("n")), (Some(4.0), None));
        // A cut-off character must not take the other lines with it.
        let mut bytes = text[0].as_bytes().to_vec();
        bytes.extend(b"\n{\"ts\": \"\xc3\n");
        assert_eq!(parse(&bytes, now).len(), 1);
    }

    /// Saved while the clock was years ahead. Without care it would be the latest one until 2999.
    #[test]
    fn entries_from_a_wrong_clock_do_not_hide_later_ones() {
        let home = tempfile::tempdir().unwrap();
        let place = place(Some(home.path().as_os_str()), home.path());
        let lines = [
            r#"{"ts": "2999-01-01T10:00:00+08:00", "kind": "stress", "data": {"max_temp_c": 60}}"#,
            r#"{"ts": "2999-01-01T10:00:00+08:00", "kind": "smart", "data": {"percentage_used": 1}}"#,
            r#"{"ts": "2999-01-01T10:00:00+08:00", "kind": "snapshot", "data": {}}"#,
            r#"{"ts": "2026-12-09T10:00:00+08:00", "kind": "stress", "data": {"max_temp_c": 95}}"#,
            r#"{"ts": "2026-12-10T10:00:00+08:00", "kind": "smart", "data": {"percentage_used": 23}}"#,
        ];
        write(&place.file, &(lines.join("\n") + "\n"));
        let entries = load_from(&place);
        assert_eq!(latest(&entries, "smart").unwrap().num("percentage_used"), Some(23.0));
        assert_eq!(load_tests(&entries).last().unwrap().1, 95.0);
        assert_eq!(notes(&entries, En)[0], ("10 Dec".to_string(), "SSD check: 23% worn".to_string()));
        let heat = trend(&entries, Topic::Heat);
        assert_eq!((then(&heat), heat.now), (pair("95°C", "9 Dec"), None));
        assert_eq!(fs::read_to_string(&place.file).unwrap().lines().count(), 5, "the file keeps them");
    }

    #[test]
    fn a_clock_that_is_a_little_ahead_is_fine() {
        let now = DateTime::parse_from_rfc3339("2026-12-24T10:00:00+08:00").unwrap();
        let count = |ts: &str| parse(format!(r#"{{"ts": "{ts}", "kind": "smart"}}"#).as_bytes(), now).len();
        assert_eq!(count("2026-12-25T10:00:00+08:00"), 1);
        assert_eq!(count("2026-12-25T10:00:01+08:00"), 0);
        // The same moment, written in another time zone.
        assert_eq!(count("2026-12-25T02:00:00+00:00"), 1);
    }

    #[test]
    fn latest_is_the_last_of_its_kind() {
        let entries = [
            entry("2026-12-01", "smart", json!({"n": 1})),
            entry("2026-12-02", "smart", json!({"n": 2})),
            entry("2026-12-03", "stress", json!({"n": 3})),
        ];
        assert_eq!(latest(&entries, "smart").unwrap().num("n"), Some(2.0));
        assert_eq!(latest(&entries, "disk"), None);
    }

    // ------------------------------------------------------------ snapshots

    #[test]
    fn snapshot_keeps_the_keys_of_the_older_tool() {
        let mut data = sample();
        data.logs.as_mut().unwrap().wifi_crashes =
            BTreeMap::from([("2026-12-17".into(), 9), ("2026-12-18".into(), 2), ("2026-12-24".into(), 1)]);
        let expected = json!({
            "battery_health_pct": 55.7, "charge_limit": 60.0,
            "disk_used_pct": 76.3, "disk_free": 109_000_000_000u64, "disk_total": 493_408_342_016u64,
            "cpu_temp_c": 55.0, "load1": 0.3, "profile": "Performance", "graphics": "hybrid",
            "ram_available": 7_400_000_000u64, "uptime_s": 36_000.0,
            "written_since_boot": 300_000_000_000u64, "wifi_recoveries_7d": 3,
        });
        assert_eq!(snapshot_on(&data, today()), expected);
    }

    #[test]
    fn snapshot_of_missing_readings_is_empty_not_zero() {
        let Value::Object(empty) = snapshot_on(&Data::default(), today()) else { panic!("not an object") };
        assert_eq!(empty.len(), 13);
        assert!(empty.values().all(Value::is_null), "{empty:?}");
        let mut data = sample();
        data.cpu.as_mut().unwrap().temp_idle_c = None;
        data.logs.as_mut().unwrap().readable = false;
        let snapshot = snapshot_on(&data, today());
        assert_eq!(snapshot["cpu_temp_c"], json!(63.0));
        assert_eq!(snapshot["wifi_recoveries_7d"], Value::Null);
    }

    #[test]
    fn a_snapshot_is_due_after_20_hours() {
        let now = DateTime::parse_from_rfc3339("2026-12-24T10:00:00+08:00").unwrap();
        let due = |ts: &str, kind: &str| snapshot_due_at(&[entry(ts, kind, json!({}))], now);
        assert!(snapshot_due_at(&[], now));
        assert!(due("2026-12-23T14:00:00+08:00", "snapshot"));
        assert!(!due("2026-12-23T14:00:01+08:00", "snapshot"));
        assert!(!due("2026-12-24T01:00:00+00:00", "snapshot"));
        assert!(due("2026-12-24T09:00:00+08:00", "stress"));
        // Saved while the clock was wrong.
        assert!(due("2031-01-01T00:00:00+08:00", "snapshot"));
    }

    /// The sample laptop where udisks tells the health of the SSD.
    fn live() -> Data {
        let mut data = sample();
        let disk = data.disk.as_mut().unwrap();
        let (model, percentage_used) = (disk.model.clone(), Some(25.0));
        disk.smart = Some(Smart { model, percentage_used, ..Smart::default() });
        data
    }

    #[test]
    fn the_health_of_the_ssd_is_saved_once_a_week() {
        let now = DateTime::parse_from_rfc3339("2026-12-24T10:00:00+08:00").unwrap();
        let due = |entries: &[Entry]| smart_due_at(entries, &live(), now).is_some();
        let on = |ts: &str, model: &str| entry(ts, "smart", json!({"model": model}));
        let mine = "INTEL SSDPEKNU512GZ";
        assert!(due(&[]));
        assert!(due(&[on("2026-12-17T09:59:59+08:00", mine)]));
        assert!(!due(&[on("2026-12-17T10:00:00+08:00", mine)]));
        assert!(!due(&[on("2026-12-01", mine), on("2026-12-20", mine)]));
        assert!(due(&[on("2026-12-20", "OTHER 1TB")]), "that one says nothing about this SSD");
        assert!(due(&[entry("2026-12-24", "snapshot", json!({}))]));
        assert_eq!(smart_due_at(&[], &sample(), now), None, "nothing was read");
    }

    #[test]
    fn a_saved_health_is_not_saved_again() {
        let home = tempfile::tempdir().unwrap();
        let place = place(Some(home.path().as_os_str()), home.path());
        let smart = smart_due(&load_from(&place), &live()).unwrap();
        assert_eq!((&smart["percentage_used"], &smart["media_errors"]), (&json!(25.0), &Value::Null));
        append_to(&place, "smart", smart).unwrap();
        assert_eq!(smart_due(&load_from(&place), &live()), None);
    }

    // ------------------------------------------------------------ trends

    fn snapshot_entry(day: &str, disk: f64, battery: f64) -> Entry {
        let data = json!({"disk_used_pct": disk, "disk_total": 1, "battery_health_pct": battery});
        entry(day, "snapshot", data)
    }

    fn trend(entries: &[Entry], topic: Topic) -> Trend {
        let all = trends_on(entries, &sample(), En, today());
        all.into_iter().find(|t| t.name == topic.name(En)).unwrap()
    }

    fn pair(value: &str, day: &str) -> Option<(String, String)> {
        Some((value.to_string(), day.to_string()))
    }

    /// What the value is compared with.
    fn then(trend: &Trend) -> Option<(String, String)> {
        trend.before.clone().zip(trend.day.clone())
    }

    #[test]
    fn compares_with_the_oldest_snapshot_of_the_last_30_days() {
        let entries = [
            snapshot_entry("2026-11-23", 20.0, 60.0),
            snapshot_entry("2026-11-24", 60.3, 55.8),
            snapshot_entry("2026-12-20", 70.0, 55.7),
            snapshot_entry("2026-12-24", 76.0, 55.7),
        ];
        let disk = trend(&entries, Topic::Disk);
        assert_eq!((then(&disk), disk.now.as_deref()), (pair("60%", "24 Nov"), Some("76%")));
        assert_eq!((disk.change.as_str(), disk.verdict), ("+16", Verdict::Worse));
        assert_eq!(disk.chart.days, Some(31), "from that day to today");
        let battery = trend(&entries, Topic::Battery);
        assert_eq!((then(&battery), battery.now.as_deref()), (pair("55.8%", "24 Nov"), Some("55.7%")));
        assert_eq!((battery.change.as_str(), battery.verdict), ("−0.1", Verdict::Normal));
        // Without one in that time, the newest older one. The chart doesn't have to go back so far.
        let disk = trend(&entries[..1], Topic::Disk);
        assert_eq!((then(&disk), disk.chart.days), (pair("20%", "23 Nov"), Some(0)));
    }

    #[test]
    fn todays_snapshot_is_not_a_comparison() {
        let disk = trend(&[snapshot_entry("2026-12-24", 10.0, 50.0)], Topic::Disk);
        assert_eq!((then(&disk), disk.change.as_str(), disk.verdict), (None, "first day", Verdict::Normal));
        assert_eq!(disk.about[0], "Read for the first time today.");
    }

    #[test]
    fn old_disk_numbers_are_converted_to_the_way_df_counts() {
        // 493.4 GB in all, but only 351 + 109 = 460 GB for the user.
        let old = [entry("2026-12-12", "snapshot", json!({"disk_used_pct": 60}))];
        assert_eq!(then(&trend(&old, Topic::Disk)), pair("64%", "12 Dec"));
        let full = [entry("2026-12-12", "snapshot", json!({"disk_used_pct": 95}))];
        assert_eq!(then(&trend(&full, Topic::Disk)), pair("100%", "12 Dec"));
        let new = [entry("2026-12-12", "snapshot", json!({"disk_used_pct": 60, "disk_total": 5}))];
        assert_eq!(then(&trend(&new, Topic::Disk)), pair("60%", "12 Dec"));
    }

    #[test]
    fn only_a_change_that_matters_is_worse_or_better() {
        use Verdict::{Better, Normal, Worse};
        for (topic, deltas) in [
            (Topic::Disk, [(5.0, Worse), (4.0, Normal), (-4.0, Normal), (-5.0, Better)]),
            (Topic::Battery, [(-2.0, Worse), (-1.9, Normal), (1.9, Normal), (2.0, Better)]),
            (Topic::Wear, [(5.0, Worse), (4.0, Normal), (0.0, Normal), (-5.0, Better)]),
            (Topic::Heat, [(5.0, Worse), (4.0, Normal), (-4.0, Normal), (-5.0, Better)]),
        ] {
            for (delta, verdict) in deltas {
                assert_eq!(topic.verdict(delta), verdict, "{topic:?} {delta}");
            }
        }
    }

    #[test]
    fn changes_in_words() {
        assert_eq!(Topic::Disk.change(0.0, En), "same");
        assert_eq!(Topic::Disk.change(-22.0, En), "−22");
        assert_eq!(Topic::Battery.change(-6.3, Id), "−6,3");
        assert_eq!(Topic::Battery.change(-12.3, En), "−12", "a tenth is noise next to that");
        let said = |topic: Topic, delta, lang| topic.change_since(delta, "9 Dec", lang);
        assert_eq!(said(Topic::Disk, 1.0, En), "Up 1 point since 9 Dec.");
        assert_eq!(said(Topic::Battery, -6.3, Id), "Turun 6,3 poin sejak 9 Dec.");
        assert_eq!(said(Topic::Wear, 0.0, En), "The same as on 9 Dec.");
        assert_eq!(said(Topic::Heat, 7.0, En), "7°C hotter than in the test before, on 9 Dec.");
        assert_eq!(said(Topic::Heat, -7.0, Id), "7°C lebih dingin dari tes sebelumnya, 9 Dec.");
        assert_eq!(said(Topic::Heat, 0.0, En), "The same as in the test before, on 9 Dec.");
    }

    #[test]
    fn a_change_is_the_difference_between_the_numbers_on_the_screen() {
        // 76.3% now, so it is less than a point more than 75.6%, and both are shown as 76%.
        let change = |was: f64| {
            let disk = trend(&[snapshot_entry("2026-12-20", was, 55.7)], Topic::Disk);
            (disk.before.unwrap(), disk.change)
        };
        assert_eq!(change(75.6), ("76%".into(), "same".into()));
        assert_eq!(change(75.4), ("75%".into(), "+1".into()));
    }

    #[test]
    fn a_day_of_another_year_says_so() {
        let disk = |day: &str| trend(&[snapshot_entry(day, 50.0, 55.7)], Topic::Disk);
        assert_eq!(disk("2026-02-02").day.unwrap(), "2 Feb");
        assert_eq!(disk("2025-12-20").about[0], "Up 26 points since 20 Dec 2025.");
    }

    /// The Health page and this one must never disagree about what is too much.
    #[test]
    fn the_limits_are_those_of_the_health_page() {
        let warns = |data: &Data, history: &[Entry], id: &str| {
            let checks = checks::evaluate(data, history, &crate::known::Known::default(), En);
            checks.iter().find(|c| c.id == id).unwrap().level == checks::Level::Attention
        };
        let alarming = |data: &Data, history: &[Entry], topic: Topic| {
            let all = trends_on(history, data, En, today());
            all.iter().find(|t| t.topic == topic).unwrap().alarming
        };
        for (used, warn) in [(79.9, false), (80.0, true)] {
            let mut data = sample();
            data.disk.as_mut().unwrap().root.as_mut().unwrap().pct = used;
            assert_eq!((warns(&data, &[], "disk"), alarming(&data, &[], Topic::Disk)), (warn, warn));
        }
        for (health, warn) in [(59.9, true), (60.0, false)] {
            let mut data = sample();
            data.battery.as_mut().unwrap().health_pct = Some(health);
            assert_eq!((warns(&data, &[], "battery"), alarming(&data, &[], Topic::Battery)), (warn, warn));
        }
        for (used, warn) in [(69.0, false), (70.0, true)] {
            let mut data = live();
            data.disk.as_mut().unwrap().smart.as_mut().unwrap().percentage_used = Some(used);
            assert_eq!((warns(&data, &[], "ssd"), alarming(&data, &[], Topic::Wear)), (warn, warn));
        }
        for (max, warn) in [(89.0, false), (90.0, true)] {
            // Whether the CPU slowed down decides about the warning, too.
            let test = json!({"max_temp_c": max, "start_mhz": 4000, "avg_mhz_late": 4000});
            let history = [entry("2026-12-20", "stress", test)];
            assert_eq!(alarming(&sample(), &history, Topic::Heat), warn);
            let checks = checks::evaluate(&sample(), &history, &crate::known::Known::default(), En);
            let limit = checks.iter().find(|c| c.id == "cooling").unwrap().detail.temperature_limit;
            assert_eq!(limit, Some(Topic::Heat.limit()));
        }
    }

    #[test]
    fn one_bar_per_day_with_gaps() {
        let entries = [
            entry("2026-12-12T08:00:00+08:00", "snapshot", json!({"disk_used_pct": 50, "disk_total": 1})),
            entry("2026-12-12T20:00:00+08:00", "snapshot", json!({"disk_used_pct": 52, "disk_total": 1})),
            snapshot_entry("2026-12-24", 1.0, 1.0),
        ];
        let disk = trend(&entries, Topic::Disk);
        let bars = &disk.chart.bars[BARS - 14..];
        assert_eq!((bars[0].0, bars[13].0), (today() - Days::new(13), today()));
        assert_eq!((bars[0].1, bars[1].1), (None, Some(52.0)));
        assert_eq!(bars[13].1, Some(76.3), "today is the current reading");
        assert_eq!((disk.chart.low, disk.chart.high, disk.chart.days), (0.0, 100.0, Some(13)));
    }

    #[test]
    fn a_single_test_waits_for_the_next_one() {
        let one = [
            entry("2026-12-08", "smart", json!({"percentage_used": 23})),
            entry("2026-12-09", "stress", json!({"max_temp_c": 95})),
        ];
        let wear = trend(&one, Topic::Wear);
        assert_eq!((then(&wear), wear.now), (pair("23%", "8 Dec"), None));
        assert_eq!(
            (wear.change.as_str(), wear.about[0].as_str()),
            ("checked once", "Checked once, on 8 Dec.")
        );
        let heat = trend(&one, Topic::Heat);
        assert_eq!((then(&heat), heat.change.as_str()), (pair("95°C", "9 Dec"), "tested once"));
        assert_eq!((heat.chart.low, heat.chart.high, heat.chart.days), (40.0, 100.0, None));
        // The laptop has not been read yet, or the battery is gone.
        let all = trends_on(&[snapshot_entry("2026-12-20", 60.0, 55.7)], &Data::default(), En, today());
        assert_eq!(
            (all[1].change.as_str(), all[1].about[0].as_str()),
            ("not read yet", "Last read on 20 Dec.")
        );
    }

    fn wear(entries: &[Entry], data: &Data) -> Trend {
        let all = trends_on(entries, data, En, today());
        all.into_iter().find(|t| t.name == "SSD wear").unwrap()
    }

    fn wear_on(day: &str, used: u32) -> Entry {
        entry(day, "smart", json!({"percentage_used": used}))
    }

    #[test]
    fn wear_is_compared_with_about_a_month_ago() {
        let summary = |entries: &[Entry], data: &Data| {
            let trend = wear(entries, data);
            (then(&trend), trend.now, trend.change)
        };
        let up = |before, day, now: &str, change: &str| (pair(before, day), Some(now.into()), change.into());
        let weekly = [
            wear_on("2026-10-01", 15),
            wear_on("2026-11-27", 23),
            wear_on("2026-12-04", 24),
            wear_on("2026-12-11", 24),
            wear_on("2026-12-18", 25),
        ];
        assert_eq!(summary(&weekly, &live()), up("23%", "27 Nov", "25%", "+2"));
        assert_eq!(wear(&weekly, &live()).chart.bars.len(), 6);
        assert_eq!(summary(&weekly[..1], &live()), up("15%", "1 Oct", "25%", "+10"));
        let mut saved = weekly.to_vec();
        saved.push(wear_on("2026-12-24", 25));
        assert_eq!(wear(&saved, &live()), wear(&weekly, &live()));
        // Without a live value it looks back from the last reading, and not from today.
        let by_hand = [wear_on("2026-11-08", 21), wear_on("2026-11-15", 22), wear_on("2026-12-10", 24)];
        assert_eq!(summary(&by_hand, &sample()), up("22%", "15 Nov", "24%", "+2"));
        // Read twice on the first day: still nothing to compare with.
        let twice = [wear_on("2026-12-10", 24), wear_on("2026-12-10", 24)];
        let only = (pair("24%", "10 Dec"), None, "checked once".into());
        assert_eq!(summary(&twice, &sample()), only);
    }

    #[test]
    fn the_wear_that_is_known_now_is_the_last_bar() {
        let wear = |entries: &[Entry]| wear(entries, &live());
        let first = wear(&[]);
        assert_eq!((then(&first), first.now.as_deref()), (None, Some("25%")));
        assert_eq!(first.change, "first day");
        let (old, today) = (wear_on("2026-12-08", 23), wear_on("2026-12-24", 25));
        let since = wear(std::slice::from_ref(&old));
        assert_eq!((then(&since), since.now.as_deref()), (pair("23%", "8 Dec"), Some("25%")));
        assert_eq!(since.chart.bars.len(), 2);
        assert_eq!(wear(&[old, today]), since, "saving it adds no second bar");
    }

    #[test]
    fn tests_are_compared_with_the_one_before() {
        let mut entries: Vec<Entry> = (1..=20)
            .map(|day| entry(&format!("2026-12-{day:02}"), "stress", json!({"max_temp_c": 70 + day})))
            .collect();
        entries.push(entry("2026-12-21", "stress", json!({"max_temp_c": 99, "cancelled": true})));
        // Too short to get hot, so it would look like a big improvement.
        entries.push(entry("2026-12-22", "stress", json!({"max_temp_c": 60, "seconds": 5})));
        let heat = trend(&entries, Topic::Heat);
        assert_eq!((then(&heat), heat.now.as_deref()), (pair("89°C", "19 Dec"), Some("90°C")));
        assert_eq!(heat.chart.bars.len(), 20);
    }

    /// A test that ran at 400 of the guaranteed 2,700 MHz, and got no hotter than 62°C.
    fn slow_test(day: &str, on_ac: bool) -> Entry {
        let data = json!({"max_temp_c": 62, "start_mhz": 400, "avg_mhz_late": 400, "base_mhz": 2700,
            "throttle_events": 0, "on_ac": on_ac});
        entry(day, "stress", data)
    }

    #[test]
    fn a_cpu_that_was_far_too_slow_is_no_better_cooling() {
        let test = |day, max| entry(day, "stress", json!({"max_temp_c": max}));
        let summary = |entries: &[Entry]| {
            let heat = trend(entries, Topic::Heat);
            (then(&heat), heat.now, heat.chart.bars.len())
        };
        for on_ac in [true, false] {
            let slow = |day| slow_test(day, on_ac);
            // As the last one, between two others, and as the one to compare with.
            let last = [test("2026-12-01", 90), test("2026-12-09", 95), slow("2026-12-20")];
            assert_eq!(summary(&last), (pair("90°C", "1 Dec"), Some("95°C".into()), 2));
            let between = [test("2026-12-01", 90), slow("2026-12-05"), test("2026-12-09", 95)];
            assert_eq!(summary(&between), summary(&last));
            let first = [slow("2026-12-05"), test("2026-12-09", 95)];
            assert_eq!(summary(&first), (pair("95°C", "9 Dec"), None, 1));
            let said = |entries: &[Entry]| headline(&trends_on(entries, &sample(), En, today()), En);
            assert_eq!(said(&last), "Hotter under load than on 1 Dec");
            assert_eq!(said(&first), "Nothing to compare yet");
            let only = trends_on(&[slow("2026-12-05")], &sample(), En, today());
            assert!(only.iter().all(|t| t.name != Topic::Heat.name(En)), "{only:?}");
        }
        // Without what the CPU can do, as in older tests, nobody can tell that it was slow.
        let old = entry("2026-12-20", "stress", json!({"max_temp_c": 62, "avg_mhz_late": 400}));
        assert_eq!(summary(&[test("2026-12-09", 95), old]).1, Some("62°C".into()));
    }

    #[test]
    fn notes_say_why_a_load_test_was_slow() {
        let mut stopped = slow_test("2026-12-22", true);
        stopped.data["cancelled"] = json!(true);
        let entries = [slow_test("2026-12-20", true), slow_test("2026-12-21", false), stopped];
        let text =
            |lang| -> Vec<String> { notes(&entries, lang).into_iter().map(|(_, note)| note).collect() };
        assert_eq!(
            text(En),
            [
                "Load test stopped early",
                "Load test: slow on purpose, only 400 MHz to save power",
                "Load test: held back, only 400 MHz"
            ]
        );
        assert_eq!(text(Id)[1], "Tes beban: sengaja pelan, cuma 400 MHz karena hemat daya");
        assert_eq!(text(Id)[2], "Tes beban: tertahan, cuma 400 MHz");
    }

    #[test]
    fn what_nobody_knows_is_left_out() {
        assert_eq!(trends_on(&[], &Data::default(), En, today()), []);
        // The checks belong to an SSD that is not in the laptop any more.
        let other = [entry("2026-12-08", "smart", json!({"model": "OTHER", "percentage_used": 90}))];
        let names: Vec<_> = trends_on(&other, &sample(), Id, today()).iter().map(|t| t.name).collect();
        assert_eq!(names, ["Disk terpakai", "Kondisi baterai"]);
    }

    // ------------------------------------------------------------ sentences

    #[test]
    fn headlines() {
        let of = |entries: &[Entry], lang| headline(&trends_on(entries, &sample(), lang, today()), lang);
        // The sample has 76.3% of the disk in use and a battery of 55.7%.
        let fuller = [snapshot_entry("2026-12-12", 60.0, 62.0)];
        assert_eq!(of(&fuller, En), "Disk use is up since 12 Dec");
        assert_eq!(of(&fuller, Id), "Disk makin penuh sejak 12 Des");
        let weaker = [snapshot_entry("2026-12-08", 76.0, 62.0)];
        assert_eq!(of(&weaker, En), "The battery holds less since 8 Dec");
        let same = [snapshot_entry("2026-12-08", 74.0, 55.7)];
        assert_eq!(of(&same, En), "Not much has changed since 8 Dec");
        // Good news, as long as there is no bad news.
        let cleaned = [snapshot_entry("2026-12-08", 99.0, 55.7)];
        assert_eq!(of(&cleaned, En), "Disk use is down since 8 Dec");
        let cleaned_but_weaker = [snapshot_entry("2026-12-08", 99.0, 62.0)];
        assert_eq!(of(&cleaned_but_weaker, En), "The battery holds less since 8 Dec");
        assert_eq!(of(&[], En), "Nothing to compare yet");
        assert_eq!(headline(&[], Id), "Belum ada yang bisa dibandingkan");
        let one_test = [entry("2026-12-08", "stress", json!({"max_temp_c": 95}))];
        assert_eq!(of(&one_test, En), "Nothing to compare yet");
    }

    /// What stands beside the smallest pane has 35 columns for a headline and 27 for a note.
    #[test]
    fn the_short_texts_fit_beside_the_smallest_pane() {
        let fits = |text: &str, max| assert!(text.chars().count() <= max, "{text}");
        for (lang, day) in [(En, "28 Dec"), (Id, "28 Des")] {
            for topic in [Topic::Disk, Topic::Battery, Topic::Wear, Topic::Heat] {
                fits(topic.name(lang), 16);
                fits(&topic.news(true, day, lang), 35);
                fits(&topic.news(false, day, lang), 35);
                fits(topic.alone(Some(day), lang).0, 12);
                // Two sentences of one row each, so the chart stands still from line to line.
                fits(&topic.change_since(-12.0, day, lang), 49);
                fits(&topic.good_value(lang), 49);
            }
            let mut stopped = slow_test("2026-12-28", true);
            stopped.data["cancelled"] = json!(true);
            let entries = [
                entry("2026-12-28", "stress", json!({"max_temp_c": 100})),
                entry("2026-12-28", "stress", json!({})),
                entry("2026-12-28", "smart", json!({"percentage_used": 100})),
                entry("2026-12-28", "disk", json!({"tests": {bench::DISK_TESTS[0].0: {"mb_s": 9999}}})),
                entry("2026-12-28", "snapshot", json!({})),
                entry("2026-12-28", "snapshot", json!({})),
                slow_test("2026-12-28", true),
                slow_test("2026-12-28", false),
                stopped,
            ];
            for (_, note) in notes(&entries, lang) {
                fits(note.split(", ").next().unwrap(), 27);
            }
        }
    }

    #[test]
    fn snapshots_in_a_row_are_one_note() {
        let day = |day: &str| entry(day, "snapshot", json!({}));
        let entries = [
            day("2026-12-01"),
            entry("2026-12-02", "stress", json!({"max_temp_c": 95})),
            day("2026-12-03"),
            day("2026-12-04"),
            day("2026-12-07"),
        ];
        let text = |lang| -> Vec<String> {
            notes(&entries, lang).into_iter().map(|(day, note)| format!("{day}: {note}")).collect()
        };
        assert_eq!(
            text(En),
            [
                "7 Dec: Health saved, 3 times since 3 Dec",
                "2 Dec: Load test reached 95°C",
                "1 Dec: Health saved"
            ]
        );
        assert_eq!(text(Id)[0], "7 Des: Kondisi disimpan, 3 kali sejak 3 Des");
    }

    #[test]
    fn the_first_day_is_over_when_there_is_something_to_compare() {
        let first = |entries: &[Entry]| is_first_day(&trends_on(entries, &live(), En, today()));
        assert!(is_first_day(&[]) && first(&[]));
        assert!(first(&[snapshot_entry("2026-12-24", 76.0, 55.7), slow_test("2026-12-24", true)]));
        assert!(first(&[entry("2026-12-24", "stress", json!({"max_temp_c": 95}))]));
        assert!(!first(&[snapshot_entry("2026-12-23", 76.0, 55.7)]));
        // Not read yet after the start, but there is a history.
        let old = [snapshot_entry("2026-12-23", 76.0, 55.7)];
        assert!(!is_first_day(&trends_on(&old, &Data::default(), En, today())));
    }

    #[test]
    fn notes_in_plain_words() {
        let entries = [
            entry(
                "2026-12-08",
                "disk",
                json!({"tests": {"Baca berurutan 1M Q8": {"mb_s": 2136}, "Tulis berurutan 1M Q8": {"mb_s": 1200.4}}}),
            ),
            entry("2026-12-09", "disk", json!({"tests": {"Baca berurutan 1M Q8": null}})),
            entry("2026-12-10", "smart", json!({"percentage_used": 23})),
            entry("2026-12-11", "stress", json!({"max_temp_c": 95.0})),
            entry("2026-12-12", "from the future", json!({})),
            entry("2026-12-13", "snapshot", json!({})),
        ];
        let text = |lang| -> Vec<String> {
            notes(&entries, lang).into_iter().map(|(day, note)| format!("{day}: {note}")).collect()
        };
        assert_eq!(
            text(En),
            [
                "13 Dec: Health saved",
                "11 Dec: Load test reached 95°C",
                "10 Dec: SSD check: 23% worn",
                "9 Dec: Disk test",
                "8 Dec: Disk test: reads 2,136 MB/s, writes 1,200 MB/s",
            ]
        );
        assert_eq!(text(Id)[4], "8 Des: Tes disk: baca 2.136 MB/s, tulis 1.200 MB/s");
    }
}
