//! The load test: every thread busy, one reading per second, then a short look at the cooldown.

use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::{Sample, StressResult, round1, wait_until};
use crate::checks;
use crate::collect;
use crate::lang::Lang;
use crate::model::Sensors;
use crate::util::Group;

/// Load every thread for `seconds`, then watch it cool down for `cooldown` seconds. Both parts
/// stop when `cancel` is set. `on_sample` is called once per second in both.
pub fn cpu_stress(
    seconds: u64,
    cooldown: u64,
    cancel: &AtomicBool,
    mut on_sample: impl FnMut(&Sample),
) -> StressResult {
    let power = collect::power();
    let rated = collect::rated();
    let throttled = collect::throttled_ms();
    let start = collect::sensors();
    let mut samples = Vec::new();
    let mut before = start;
    let mut load = Load::start(seconds);
    let begin = Instant::now();
    let early = early_readings(begin, cancel);
    let mut first = Vec::new();
    for second in 1..=seconds {
        if !wait_until(begin + Duration::from_secs(second), cancel) {
            break;
        }
        load.keep_up();
        let now = collect::sensors();
        let sample = sample(begin, &before, &now);
        on_sample(&sample);
        samples.push(sample);
        if second <= BASELINE_SECONDS {
            first.push(now);
        }
        before = now;
    }
    drop(load);
    let end = collect::sensors();
    let throttle_ms = rise(throttled, collect::throttled_ms());
    let mut cooling = Vec::new();
    let load_over = Instant::now();
    for second in 1..=cooldown {
        if !wait_until(load_over + Duration::from_secs(second), cancel) {
            break;
        }
        let now = collect::sensors();
        on_sample(&sample(begin, &before, &now));
        cooling.push(now.temp_c);
        before = now;
    }
    let result = summarize(&samples, &start, &end, &cooling, cancel.load(Ordering::Relaxed));
    StressResult {
        start_mhz: start_speed(&start, &early, &first, result.avg_mhz_late),
        throttle_ms,
        base_mhz: rated.base_mhz.map(round1),
        top_mhz: rated.top_mhz.map(round1),
        on_ac: power.on_ac,
        profile: power.profile,
        ..result
    }
}

fn sample(begin: Instant, before: &Sensors, now: &Sensors) -> Sample {
    Sample {
        t: round1(now.at.saturating_duration_since(begin).as_secs_f64()),
        temp_c: now.temp_c,
        mhz: now.mhz,
        w: collect::watts(before, now),
        fan: now.fan_cpu,
    }
}

/// Long enough for a steady average, and most laptops need longer to get hot.
const BASELINE_SECONDS: u64 = 3;

/// Extra readings during the first second. Some laptops are at the limit before it is over, and
/// these are then the only ones that show the full speed. The first 0.3 seconds are left out,
/// because the load is still starting.
fn early_readings(begin: Instant, cancel: &AtomicBool) -> Vec<Sensors> {
    let times = (3..10).map(|tenth| begin + Duration::from_millis(tenth * 100));
    times.take_while(|time| wait_until(*time, cancel)).map(|_| collect::sensors()).collect()
}

/// Something that keeps every thread busy until it goes out of scope.
enum Load {
    Openssl(Group),
    /// Held only for its `Drop`.
    Own(#[allow(dead_code)] Spinners),
}

impl Load {
    fn start(seconds: u64) -> Load {
        openssl(seconds).map_or_else(|| Load::Own(Spinners::start(threads())), Load::Openssl)
    }

    /// An openssl that doesn't know this test ends at once. Our own threads take over then, or the
    /// test would report a cool laptop that did nothing.
    fn keep_up(&mut self) {
        if let Load::Openssl(group) = self
            && group.ended()
        {
            *self = Load::Own(Spinners::start(threads()));
        }
    }
}

fn threads() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get())
}

/// Encryption is a steady, realistic heater, and the older tool used it too, so old and new
/// results can be compared.
///
/// openssl spends `-seconds` on each of six block sizes. A little more than the test takes keeps it
/// on the first size throughout, as before, and we stop it there. If sehatop itself is killed and
/// can't do that, openssl still ends by itself after six rounds instead of running for hours.
fn openssl(seconds: u64) -> Option<Group> {
    let round = seconds.saturating_add(5).to_string();
    let mut command = Command::new("openssl");
    command
        .args(["speed", "-multi", &threads().to_string(), "-seconds", &round, "-evp", "aes-256-gcm"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Group::spawn(&mut command).ok()
}

/// Our own load, for laptops without openssl.
struct Spinners {
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl Spinners {
    fn start(count: usize) -> Spinners {
        let stop = Arc::new(AtomicBool::new(false));
        let spawn = |_| {
            let stop = stop.clone();
            std::thread::Builder::new().spawn(move || spin(&stop)).ok()
        };
        let threads = (0..count).filter_map(spawn).collect();
        Spinners { stop, threads }
    }
}

impl Drop for Spinners {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

fn spin(stop: &AtomicBool) {
    let (mut whole, mut real) = (1_u64, 1.0_f64);
    while !stop.load(Ordering::Relaxed) {
        for i in 0..10_000 {
            whole = whole.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(i);
            real = (real * 1.000_1 + (whole >> 40) as f64).sqrt();
        }
        // Nobody uses the results, and without this the compiler would drop the whole loop.
        std::hint::black_box((whole, real));
    }
}

/// The temperature from which a laptop counts as hot, as on the Health page.
const HOT_C: f64 = 90.0;
/// Losing less speed than this is normal movement between readings, as on the Health page.
const LOST_SPEED: f64 = 0.10;

/// `start_mhz`: the speed before the first sign of heat, which is 90°C or a rising throttle counter.
/// `early` comes before `first`; `late` is the speed in the second half.
fn start_speed(start: &Sensors, early: &[Sensors], first: &[Sensors], late: Option<f64>) -> Option<f64> {
    let free = |s: &&Sensors| s.temp_c.is_none_or(|t| t < HOT_C) && s.pkg_throttle <= start.pkg_throttle;
    let calm: Vec<&Sensors> = early.iter().chain(first).take_while(free).collect();
    let (early, first) = calm.split_at(calm.len().min(early.len()));
    average(first.iter().map(|s| s.mhz)).or_else(|| {
        // Hot within a second. The highest early reading counts, because the lower ones come from
        // the start of the load. A CPU that is slower now than later wasn't loaded yet.
        highest(early.iter().map(|s| s.mhz)).filter(|speed| late.is_some_and(|l| *speed >= l)).map(round1)
    })
}

/// What the sensors tell, except for `start_mhz`.
fn summarize(
    samples: &[Sample],
    start: &Sensors,
    end: &Sensors,
    cooling: &[Option<f64>],
    cancelled: bool,
) -> StressResult {
    let late = &samples[samples.len() / 2..];
    StressResult {
        seconds: samples.last().map_or(0.0, |s| s.t.round()),
        cancelled,
        start_temp_c: start.temp_c,
        max_temp_c: highest(samples.iter().map(|s| s.temp_c)),
        start_mhz: None,
        avg_mhz: average(samples.iter().map(|s| s.mhz)),
        avg_mhz_late: average(late.iter().map(|s| s.mhz)),
        avg_w: average(samples.iter().map(|s| s.w)),
        max_w: highest(samples.iter().map(|s| s.w)),
        max_fan: highest(samples.iter().map(|s| s.fan)),
        seconds_to_90c: samples.iter().find(|s| s.temp_c.is_some_and(|t| t >= HOT_C)).map(|s| s.t),
        throttle_events: rise(start.pkg_throttle, end.pkg_throttle),
        temp_after_cooldown: cooling.last().copied().flatten(),
        ..StressResult::default()
    }
}

/// A counter that went backwards was reset. How far it got is unknown, but not below 0.
fn rise(before: Option<f64>, after: Option<f64>) -> Option<f64> {
    before.zip(after).map(|(a, b)| (b - a).max(0.0))
}

/// Average of the readings that exist.
fn average(values: impl Iterator<Item = Option<f64>>) -> Option<f64> {
    let (sum, count) = values.flatten().fold((0.0, 0_u32), |(sum, count), v| (sum + v, count + 1));
    (count > 0).then(|| round1(sum / f64::from(count)))
}

fn highest(values: impl Iterator<Item = Option<f64>>) -> Option<f64> {
    values.flatten().reduce(f64::max)
}

/// The result in one or two plain sentences.
pub fn verdict(result: &StressResult, lang: Lang) -> String {
    let Some(max) = result.max_temp_c else {
        let text =
            ("This laptop does not report a CPU temperature.", "Laptop ini tidak melaporkan suhu CPU.");
        return lang.t(text.0, text.1).to_string();
    };
    let heat = heat(max, result.seconds_to_90c, lang);
    // First of all, because the numbers below only compare the CPU with itself. The words are those
    // of the Health page, so the two can't disagree.
    if let Some(slow) = checks::too_slow(result, lang) {
        return format!("{heat}. {slow}");
    }
    if let Some(start) = result.start_temp_c.filter(|t| *t >= HOT_C).map(|t| lang.num(t, 0)) {
        return lang.t(
            format!(
                "The CPU was already at {start}°C before the test, so the result may look worse than it is. \
                 Close heavy programs, let the laptop cool down, then test again."
            ),
            format!(
                "CPU sudah {start}°C sebelum tes, jadi hasilnya bisa terlihat lebih buruk dari yang \
                 sebenarnya. Tutup program yang berat, tunggu laptop dingin, lalu tes lagi."
            ),
        );
    }
    let by_heat = checks::slowed_by_heat(result);
    let lost_speed = |(from, to): &(f64, f64)| (from - to) / from >= LOST_SPEED;
    let speeds = result.start_mhz.zip(result.avg_mhz_late).filter(|(from, _)| *from > 0.0);
    // As slow at the start as later is no speed to compare with, when heat was the reason for both.
    let Some((from, to)) = speeds.filter(|speeds| lost_speed(speeds) || !by_heat) else {
        // Without a speed to compare with, the counter still tells that heat was the limit.
        return match by_heat || result.throttle_events.is_some_and(|n| n > 0.0) {
            true => lang.t(
                format!("{heat}. The CPU had to slow down to protect itself."),
                format!("{heat}. CPU harus melambat untuk melindungi diri."),
            ),
            false => format!("{heat}."),
        };
    };
    if !lost_speed(&(from, to)) {
        return match max >= HOT_C {
            true => {
                lang.t(format!("{heat}, but kept its speed."), format!("{heat}, tapi kecepatannya tetap."))
            }
            false => lang.t(format!("{heat} and kept its speed."), format!("{heat} dan kecepatannya tetap.")),
        };
    }
    let (from, to) = (lang.num(from, 0), lang.num(to, 0));
    let change = match result.throttle_events {
        Some(0.0) => lang.t(
            format!("The CPU went from {from} to {to} MHz, but not because of heat."),
            format!("CPU turun dari {from} ke {to} MHz, tapi bukan karena panas."),
        ),
        // A missing counter means that the temperature and the speed decide.
        _ if max >= HOT_C || by_heat => lang.t(
            format!("The CPU slowed down from {from} to {to} MHz to protect itself."),
            format!("CPU melambat dari {from} ke {to} MHz untuk melindungi diri."),
        ),
        _ => lang.t(
            format!("The CPU went from {from} to {to} MHz during the test."),
            format!("CPU turun dari {from} ke {to} MHz selama tes."),
        ),
    };
    format!("{heat}. {change}")
}

/// "Reached 78°C", or "Reached 90°C after 5 seconds and went up to 95°C": the time is only known
/// for 90°C, not for the highest temperature. Without a full stop.
fn heat(max: f64, seconds_to_90c: Option<f64>, lang: Lang) -> String {
    let peak = lang.num(max, 0);
    let Some(seconds) = seconds_to_90c.map(|s| lang.num(s, 0)) else {
        return lang.t(format!("Reached {peak}°C"), format!("Mencapai {peak}°C"));
    };
    let unit = if seconds == "1" { "second" } else { "seconds" };
    let first = lang
        .t(format!("Reached 90°C after {seconds} {unit}"), format!("Mencapai 90°C setelah {seconds} detik"));
    if peak == "90" {
        return first;
    }
    lang.t(format!("{first} and went up to {peak}°C"), format!("{first} dan naik sampai {peak}°C"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checks::{self, Level};
    use crate::history::Entry;
    use crate::known::Known;

    fn sensors(temp_c: Option<f64>, pkg_throttle: Option<f64>) -> Sensors {
        Sensors {
            at: Instant::now(),
            temp_c,
            mhz: None,
            fan_cpu: None,
            fan_gpu: None,
            energy_uj: None,
            energy_max: None,
            pkg_throttle,
        }
    }

    /// A reading while loaded. `events` is the throttle counter, which AMD doesn't have.
    fn loaded(temp_c: f64, mhz: f64, events: Option<f64>) -> Sensors {
        Sensors { mhz: Some(mhz), ..sensors(Some(temp_c), events) }
    }

    #[test]
    fn start_speed_is_the_average_of_three_cool_seconds() {
        let start = sensors(Some(50.0), Some(7.0));
        let early = [loaded(60.0, 2000.0, Some(7.0)), loaded(62.0, 4300.0, Some(7.0))];
        let first = [4200.0, 4100.0, 4000.0].map(|mhz| loaded(80.0, mhz, Some(7.0)));
        assert_eq!(start_speed(&start, &early, &first, Some(3900.0)), Some(4100.0));
        // Hot in the third second: only the two before it count.
        let first = [first[0], first[1], loaded(90.0, 3000.0, Some(7.0))];
        assert_eq!(start_speed(&start, &early, &first, Some(3000.0)), Some(4150.0));
    }

    #[test]
    fn a_cpu_that_is_hot_within_a_second_starts_from_its_early_readings() {
        let start = sensors(Some(55.0), Some(100.0));
        let early = [
            loaded(75.0, 3900.0, Some(100.0)),
            loaded(82.0, 4200.0, Some(100.0)),
            // Below 90°C, but the counter says that it is held back already.
            loaded(88.0, 3500.0, Some(160.0)),
        ];
        let first = [loaded(95.0, 3400.0, Some(300.0)); 3];
        assert_eq!(start_speed(&start, &early, &first, Some(3400.0)), Some(4200.0));
        // A moment below the limit doesn't make the readings after it count again.
        let first = [loaded(85.0, 3400.0, Some(100.0)); 3];
        assert_eq!(start_speed(&start, &early, &first, Some(3400.0)), Some(4200.0));
    }

    #[test]
    fn without_a_counter_the_temperature_decides_which_readings_count() {
        let start = sensors(Some(55.0), None);
        let early = [loaded(84.0, 4300.0, None), loaded(91.0, 3600.0, None)];
        let first = [loaded(95.0, 3500.0, None); 3];
        assert_eq!(start_speed(&start, &early, &first, Some(3500.0)), Some(4300.0));
    }

    #[test]
    fn no_start_speed_without_a_reading_to_trust() {
        let start = sensors(Some(85.0), Some(0.0));
        let hot = [loaded(95.0, 3400.0, Some(50.0)); 3];
        assert_eq!(start_speed(&start, &hot, &hot, Some(3400.0)), None);
        // Slower than later: the load had not begun yet.
        let waiting = [loaded(70.0, 1200.0, Some(0.0))];
        assert_eq!(start_speed(&start, &waiting, &hot, Some(3400.0)), None);
        // No speed is reported at all.
        let blind = [sensors(Some(60.0), None); 3];
        assert_eq!(start_speed(&blind[0], &blind, &blind, None), None);
        assert_eq!(start_speed(&start, &[], &[], None), None);
    }

    /// The Health line about cooling after a test with these readings.
    fn health_line(early: &[Sensors], first: &[Sensors], result: StressResult) -> (Level, String) {
        let start = sensors(Some(55.0), first[0].pkg_throttle.map(|_| 100.0));
        let start_mhz = start_speed(&start, early, first, result.avg_mhz_late);
        let data = serde_json::to_value(StressResult { start_mhz, ..result }).unwrap();
        let test =
            Entry { ts: "2026-12-09T09:00:00+07:00".into(), kind: "stress".into(), data, source: None };
        let checks = checks::evaluate(&crate::model::sample(), &[test], &Known::default(), Lang::En);
        let line = checks.into_iter().find(|c| c.id == "cooling").unwrap();
        (line.level, line.sentence)
    }

    #[test]
    fn a_laptop_that_is_held_back_from_the_first_second_is_not_called_fine() {
        let hot = (Level::Attention, "Gets hot under heavy work".to_string());
        let after = |events| StressResult {
            seconds: 30.0,
            max_temp_c: Some(97.0),
            avg_mhz_late: Some(3400.0),
            avg_w: Some(46.0),
            seconds_to_90c: Some(1.0),
            throttle_events: events,
            ..StressResult::default()
        };
        let first = [loaded(95.0, 3450.0, Some(900.0)); 3];
        let early = [loaded(80.0, 4200.0, Some(100.0))];
        assert_eq!(health_line(&early, &first, after(Some(37_000.0))), hot);
        // Hot before the first early reading: the counter and the power decide.
        assert_eq!(health_line(&first, &first, after(Some(37_000.0))), hot);
        // AMD, without a counter.
        let first = [loaded(95.0, 3450.0, None); 3];
        assert_eq!(health_line(&[loaded(80.0, 4200.0, None)], &first, after(None)), hot);
    }

    fn sample(t: f64, temp: f64, mhz: f64) -> Sample {
        Sample { t, temp_c: Some(temp), mhz: Some(mhz), w: Some(40.0 + t), fan: Some(3000.0 + t) }
    }

    #[test]
    fn summary_separates_the_second_half() {
        let samples = [
            sample(1.0, 70.0, 4200.0),
            sample(2.0, 80.0, 4100.0),
            sample(3.1, 89.9, 4000.0),
            sample(4.1, 90.0, 3500.0),
            sample(5.1, 95.0, 3400.0),
            sample(6.1, 94.0, 3300.0),
        ];
        let start = sensors(Some(55.0), Some(100.0));
        let end = sensors(Some(90.0), Some(368.0));
        let r = summarize(&samples, &start, &end, &[Some(80.0), Some(70.5)], false);
        assert_eq!((r.seconds, r.cancelled), (6.0, false));
        assert_eq!((r.start_temp_c, r.max_temp_c), (Some(55.0), Some(95.0)));
        assert_eq!((r.avg_mhz, r.avg_mhz_late), (Some(3750.0), Some(3400.0)));
        assert_eq!((r.avg_w, r.max_w, r.max_fan), (Some(43.6), Some(46.1), Some(3006.1)));
        assert_eq!(r.seconds_to_90c, Some(4.1));
        assert_eq!(r.throttle_events, Some(268.0));
        assert_eq!(r.temp_after_cooldown, Some(70.5));
    }

    #[test]
    fn summary_works_without_sensors_and_without_samples() {
        let none = sensors(None, None);
        let blind = Sample { t: 1.0, temp_c: None, mhz: None, w: None, fan: None };
        let r = summarize(&[blind; 3], &none, &sensors(None, Some(5.0)), &[None], false);
        assert_eq!(r, StressResult { seconds: 1.0, ..StressResult::default() });
        let r = summarize(&[], &none, &none, &[], true);
        assert_eq!(r, StressResult { cancelled: true, ..StressResult::default() });
        // One missing reading doesn't spoil the average of the others.
        let r = summarize(&[blind, sample(2.0, 70.0, 4000.0)], &none, &none, &[], false);
        assert_eq!((r.avg_mhz, r.max_temp_c), (Some(4000.0), Some(70.0)));
    }

    #[test]
    fn a_counter_that_started_again_is_not_negative() {
        let r = summarize(&[], &sensors(None, Some(500.0)), &sensors(None, Some(2.0)), &[], false);
        assert_eq!(r.throttle_events, Some(0.0));
        assert_eq!((rise(Some(5.0), Some(7.5)), rise(None, Some(7.5))), (Some(2.5), None));
    }

    fn result(max: f64, speeds: Option<(f64, f64)>, throttle: Option<f64>) -> StressResult {
        StressResult {
            max_temp_c: Some(max),
            seconds_to_90c: (max >= 90.0).then_some(5.1),
            start_mhz: speeds.map(|s| s.0),
            avg_mhz_late: speeds.map(|s| s.1),
            throttle_events: throttle,
            ..StressResult::default()
        }
    }

    #[test]
    fn verdict_blames_heat_only_when_hot_slower_and_not_ruled_out() {
        let slow = Some((4100.0, 3400.0));
        let hot = "Reached 90°C after 5 seconds and went up to 95°C. \
                   The CPU slowed down from 4,100 to 3,400 MHz to protect itself.";
        let cases = [
            (result(95.0, slow, Some(268.0)), hot),
            (result(95.0, slow, None), hot),
            (
                result(95.0, slow, Some(0.0)),
                "Reached 90°C after 5 seconds and went up to 95°C. \
                 The CPU went from 4,100 to 3,400 MHz, but not because of heat.",
            ),
            (
                result(89.0, slow, Some(268.0)),
                "Reached 89°C. The CPU went from 4,100 to 3,400 MHz during the test.",
            ),
            (
                result(90.0, Some((4000.0, 3600.0)), None),
                "Reached 90°C after 5 seconds. The CPU slowed down from 4,000 to 3,600 MHz to protect itself.",
            ),
            (
                result(93.0, Some((4000.0, 3601.0)), Some(268.0)),
                "Reached 90°C after 5 seconds and went up to 93°C, but kept its speed.",
            ),
            (result(78.0, Some((4000.0, 4050.0)), Some(0.0)), "Reached 78°C and kept its speed."),
            (
                result(95.0, None, Some(268.0)),
                "Reached 90°C after 5 seconds and went up to 95°C. \
                 The CPU had to slow down to protect itself.",
            ),
            (result(95.0, None, None), "Reached 90°C after 5 seconds and went up to 95°C."),
            (result(78.0, None, Some(0.0)), "Reached 78°C."),
            (result(78.0, Some((0.0, 0.0)), None), "Reached 78°C."),
        ];
        for (result, text) in cases {
            assert_eq!(verdict(&result, Lang::En), text);
        }
    }

    /// Both read the same rule, so what is printed after a test never contradicts the Health page.
    #[test]
    fn verdict_agrees_with_the_health_page_about_a_slow_cpu() {
        let slow = StressResult {
            seconds: 30.0,
            max_temp_c: Some(62.0),
            start_mhz: Some(400.0),
            avg_mhz_late: Some(400.0),
            throttle_events: Some(0.0),
            throttle_ms: Some(0.0),
            base_mhz: Some(2700.0),
            top_mhz: Some(4500.0),
            on_ac: Some(true),
            profile: Some("Balanced".into()),
            ..StressResult::default()
        };
        let held_back = "Reached 62°C. The CPU ran at only 400 MHz under load, although it should reach \
                         at least 2,700 MHz.";
        let on_purpose = "Reached 62°C. The test ran on battery, where the CPU is slower on purpose.";
        let heat = StressResult { throttle_events: Some(900.0), throttle_ms: Some(9000.0), ..slow.clone() };
        let from_the_start = "Reached 62°C. The CPU had to slow down to protect itself.";
        let later = "Reached 62°C. The CPU slowed down from 4,000 to 400 MHz to protect itself.";
        let cases = [
            (slow.clone(), held_back, Level::Attention),
            // Hot before the test, but the counter says that heat did nothing.
            (StressResult { start_temp_c: Some(92.0), ..slow.clone() }, held_back, Level::Attention),
            (StressResult { on_ac: Some(false), ..slow.clone() }, on_purpose, Level::NotChecked),
            // Far below 90°C, but the counter says that heat is what makes it crawl.
            (heat.clone(), from_the_start, Level::Attention),
            (StressResult { start_mhz: Some(4000.0), ..heat }, later, Level::Attention),
            (StressResult { base_mhz: None, top_mhz: None, ..slow }, "Reached 62°C and kept", Level::Good),
        ];
        for (result, text, level) in cases {
            let said = verdict(&result, Lang::En);
            assert!(said.starts_with(text), "{said}");
            let data = serde_json::to_value(&result).unwrap();
            let test =
                Entry { ts: "2026-12-09T09:00:00+07:00".into(), kind: "stress".into(), data, source: None };
            let checks = checks::evaluate(&crate::model::sample(), &[test], &Known::default(), Lang::En);
            let line = checks.into_iter().find(|c| c.id == "cooling").unwrap();
            assert_eq!(line.level, level, "{said}");
            let explained = said.strip_prefix("Reached 62°C. ").is_some_and(|s| line.detail.text == s);
            assert_eq!(explained, text == held_back || text == on_purpose, "{said}");
        }
    }

    #[test]
    fn verdict_in_indonesian_and_without_a_sensor() {
        assert_eq!(
            verdict(&result(95.0, Some((4100.0, 3400.0)), None), Lang::Id),
            "Mencapai 90°C setelah 5 detik dan naik sampai 95°C. \
             CPU melambat dari 4.100 ke 3.400 MHz untuk melindungi diri."
        );
        let blind = StressResult::default();
        assert_eq!(verdict(&blind, Lang::En), "This laptop does not report a CPU temperature.");
        let started_at = |temp| {
            verdict(&StressResult { start_temp_c: Some(temp), ..result(95.0, None, Some(900.0)) }, Lang::En)
        };
        assert!(started_at(95.0).starts_with("The CPU was already at 95°C before the test,"));
        assert!(started_at(70.0).ends_with("The CPU had to slow down to protect itself."));
        assert_eq!(verdict(&blind, Lang::Id), "Laptop ini tidak melaporkan suhu CPU.");
    }

    #[test]
    fn own_threads_stop_when_dropped() {
        let spinners = Spinners::start(1);
        let stop = Arc::downgrade(&spinners.stop);
        assert_eq!(spinners.threads.len(), 1);
        drop(spinners);
        // Joined, so the thread has given back its share of the flag.
        assert_eq!(stop.strong_count(), 0);
    }
}
