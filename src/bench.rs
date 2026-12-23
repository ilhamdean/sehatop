//! The 30-second CPU load test and the disk speed test.
//!
//! Both stop soon after `cancel` is set, and neither leaves a process or a file behind, also
//! when the caller panics.

use std::sync::atomic::AtomicBool;

use serde::Serialize;

use crate::lang::Lang;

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
    /// Average speed in the first three seconds, before heat can matter. New in sehatop.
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
}

pub fn cpu_stress(
    _seconds: u64,
    _cooldown: u64,
    _cancel: &AtomicBool,
    _on_sample: impl FnMut(&Sample),
) -> StressResult {
    todo!("lane C")
}

/// The result in one or two plain sentences.
pub fn verdict(_result: &StressResult, _lang: Lang) -> String {
    todo!("lane C")
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Speed {
    pub mb_s: f64,
    pub iops: f64,
    pub lat_us: Option<f64>,
}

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

/// Run the six `fio` tests. `on_result` gets the index into `DISK_TESTS`. Returns the `data` of
/// a `disk` history entry, or a sentence for the user when it can't run.
pub fn disk_speed(
    _cancel: &AtomicBool,
    _lang: Lang,
    _on_result: impl FnMut(usize, Option<Speed>),
) -> Result<serde_json::Value, String> {
    todo!("lane C")
}
