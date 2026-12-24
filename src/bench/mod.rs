//! The 30-second CPU load test and the disk speed test.
//!
//! Both stop soon after `cancel` is set, and neither leaves a process or a file behind, also
//! when the caller panics.

mod cpu;
mod disk;

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::Serialize;

pub use cpu::{cpu_stress, verdict};
pub use disk::{disk_speed, disk_verdict};

/// One second of the load test.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Sample {
    /// Seconds since the start.
    pub t: f64,
    pub temp_c: Option<f64>,
    pub mhz: Option<f64>,
    pub w: Option<f64>,
    pub fan: Option<f64>,
}

/// Stored in the history as `stress`, under the keys the older tool used.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct StressResult {
    pub seconds: f64,
    pub cancelled: bool,
    pub start_temp_c: Option<f64>,
    pub max_temp_c: Option<f64>,
    /// Speed before heat mattered: the average of the first three seconds, or of the part before
    /// the first sign of heat. `None` when the CPU was hot from the start, because a speed that
    /// is already held back would make a hot laptop look fine. New in sehatop.
    pub start_mhz: Option<f64>,
    pub avg_mhz: Option<f64>,
    /// Average speed in the second half.
    pub avg_mhz_late: Option<f64>,
    pub avg_w: Option<f64>,
    pub max_w: Option<f64>,
    pub max_fan: Option<f64>,
    pub seconds_to_90c: Option<f64>,
    /// Times the CPU slowed itself down because of heat (Intel only).
    pub throttle_events: Option<f64>,
    pub temp_after_cooldown: Option<f64>,
    /// The rest is new in 0.4. It tells whether the CPU was far too slow, and whether heat, the
    /// battery or the power profile explains that, also long after the test.
    ///
    /// How long heat slowed the CPU down (Intel only).
    pub throttle_ms: Option<f64>,
    /// Guaranteed and highest speed, averaged over all CPUs like the speeds above.
    pub base_mhz: Option<f64>,
    pub top_mhz: Option<f64>,
    /// Charger and power profile at the start.
    pub on_ac: Option<bool>,
    pub profile: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Speed {
    pub mb_s: f64,
    pub iops: f64,
    pub lat_us: Option<f64>,
}

/// How long the load test watches the laptop cool down, in the app and in `sehatop stress`, so that both
/// save comparable results.
pub const COOLDOWN_SECONDS: u64 = 10;

/// What the disk test writes in total. Shown before it starts.
pub const DISK_TEST_WRITES_GB: f64 = 3.5;

/// (key in the history file, English label, Indonesian label). The keys are the older tool's.
pub const DISK_TESTS: [(&str, &str, &str); 6] = [
    ("Baca berurutan 1M Q8", "Read, large files", "Baca, file besar"),
    ("Baca acak 4K Q32T4", "Read, many small files", "Baca, banyak file kecil"),
    ("Baca acak 4K Q1", "Read, one small file at a time", "Baca, file kecil satu per satu"),
    ("Tulis berurutan 1M Q8", "Write, large files", "Tulis, file besar"),
    ("Tulis acak 4K Q32T4", "Write, many small files", "Tulis, banyak file kecil"),
    ("Tulis acak 4K Q1", "Write, one small file at a time", "Tulis, file kecil satu per satu"),
];

/// Sleep until `end`. `false` as soon as `cancel` is set.
fn wait_until(end: Instant, cancel: &AtomicBool) -> bool {
    // Short enough that stopping feels immediate.
    const STEP: Duration = Duration::from_millis(100);
    while !cancel.load(Ordering::Relaxed) {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return true;
        }
        std::thread::sleep(left.min(STEP));
    }
    false
}

/// One decimal, as the older tool stored its numbers.
fn round1(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waiting_ends_early_when_cancelled() {
        let start = Instant::now();
        let end = start + Duration::from_secs(30);
        assert!(!wait_until(end, &AtomicBool::new(true)));
        let cancel = AtomicBool::new(false);
        std::thread::scope(|threads| {
            threads.spawn(|| {
                std::thread::sleep(Duration::from_millis(50));
                cancel.store(true, Ordering::Relaxed);
            });
            assert!(!wait_until(end, &cancel));
        });
        assert!(start.elapsed() < Duration::from_secs(10));
        assert!(wait_until(start, &AtomicBool::new(false)));
    }
}
