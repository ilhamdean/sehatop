//! The load test: every thread busy, one reading per second, then a short look at the cooldown.

use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::{Group, Sample, StressResult, round1, wait_until};
use crate::collect;
use crate::lang::Lang;
use crate::model::Sensors;

/// Load every thread for `seconds`, then watch it cool down for `cooldown` seconds. Both parts
/// stop when `cancel` is set. `on_sample` is called once per second during the load.
pub fn cpu_stress(
    seconds: u64,
    cooldown: u64,
    cancel: &AtomicBool,
    mut on_sample: impl FnMut(&Sample),
) -> StressResult {
    let start = collect::sensors();
    let mut samples = Vec::new();
    let mut before = start;
    let mut load = Load::start(seconds);
    let begin = Instant::now();
    for second in 1..=seconds {
        if !wait_until(begin + Duration::from_secs(second), cancel) {
            break;
        }
        load.keep_up();
        let now = collect::sensors();
        let sample = Sample {
            t: round1(now.at.saturating_duration_since(begin).as_secs_f64()),
            temp_c: now.temp_c,
            mhz: now.mhz,
            w: collect::watts(&before, &now),
            fan: now.fan_cpu,
        };
        on_sample(&sample);
        samples.push(sample);
        before = now;
    }
    drop(load);
    let end = collect::sensors();
    let mut cooling = Vec::new();
    let begin = Instant::now();
    for second in 1..=cooldown {
        if !wait_until(begin + Duration::from_secs(second), cancel) {
            break;
        }
        cooling.push(collect::sensors().temp_c);
    }
    summarize(&samples, &start, &end, &cooling, cancel.load(Ordering::Relaxed))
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
            && !group.running()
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
    let child = Command::new("openssl")
        .args(["speed", "-multi", &threads().to_string(), "-seconds", &round, "-evp", "aes-256-gcm"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn();
    child.ok().map(Group)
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

fn summarize(
    samples: &[Sample],
    start: &Sensors,
    end: &Sensors,
    cooling: &[Option<f64>],
    cancelled: bool,
) -> StressResult {
    let late = &samples[samples.len() / 2..];
    // The third reading comes a little after the third second.
    let early = samples.iter().filter(|s| s.t < 3.5);
    StressResult {
        seconds: samples.last().map_or(0.0, |s| s.t.round()),
        cancelled,
        start_temp_c: start.temp_c,
        max_temp_c: highest(samples.iter().map(|s| s.temp_c)),
        start_mhz: average(early.map(|s| s.mhz)),
        avg_mhz: average(samples.iter().map(|s| s.mhz)),
        avg_mhz_late: average(late.iter().map(|s| s.mhz)),
        avg_w: average(samples.iter().map(|s| s.w)),
        max_w: highest(samples.iter().map(|s| s.w)),
        max_fan: highest(samples.iter().map(|s| s.fan)),
        seconds_to_90c: samples.iter().find(|s| s.temp_c.is_some_and(|t| t >= HOT_C)).map(|s| s.t),
        // A counter that went backwards was reset. How often it counted is unknown, but not below 0.
        throttle_events: start.pkg_throttle.zip(end.pkg_throttle).map(|(a, b)| (b - a).max(0.0)),
        temp_after_cooldown: cooling.last().copied().flatten(),
    }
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
    let speeds = result.start_mhz.zip(result.avg_mhz_late).filter(|(from, _)| *from > 0.0);
    let heat = heat(max, result.seconds_to_90c, lang);
    let Some((from, to)) = speeds else { return format!("{heat}.") };
    if (from - to) / from < LOST_SPEED {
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
        _ if max >= HOT_C => lang.t(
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

    fn sample(t: f64, temp: f64, mhz: f64) -> Sample {
        Sample { t, temp_c: Some(temp), mhz: Some(mhz), w: Some(40.0 + t), fan: Some(3000.0 + t) }
    }

    #[test]
    fn summary_separates_the_start_from_the_second_half() {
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
        assert_eq!((r.start_mhz, r.avg_mhz_late), (Some(4100.0), Some(3400.0)));
        assert_eq!(r.avg_mhz, Some(3750.0));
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
        assert_eq!((r.start_mhz, r.avg_mhz_late, r.max_temp_c), (Some(4000.0), Some(4000.0), Some(70.0)));
    }

    #[test]
    fn a_counter_that_started_again_is_not_negative() {
        let r = summarize(&[], &sensors(None, Some(500.0)), &sensors(None, Some(2.0)), &[], false);
        assert_eq!(r.throttle_events, Some(0.0));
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
            (result(78.0, None, None), "Reached 78°C."),
            (result(78.0, Some((0.0, 0.0)), None), "Reached 78°C."),
        ];
        for (result, text) in cases {
            assert_eq!(verdict(&result, Lang::En), text);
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
