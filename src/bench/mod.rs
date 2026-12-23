//! The 30-second CPU load test and the disk speed test.
//!
//! Both stop soon after `cancel` is set, and neither leaves a process or a file behind, also
//! when the caller panics.

mod cpu;
mod disk;

use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::util;

pub use cpu::{cpu_stress, verdict};
pub use disk::disk_speed;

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

/// A command in its own process group that is killed when this goes out of scope, so also after a
/// panic, together with everything it started.
struct Group(Child);

impl Group {
    fn running(&mut self) -> bool {
        matches!(self.0.try_wait(), Ok(None))
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        util::kill_group(&mut self.0);
    }
}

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
    use std::os::unix::process::CommandExt;
    use std::path::Path;
    use std::process::{Command, Stdio};

    use super::*;

    /// A shell that starts a second process, both in one group. Returns the id of the second one.
    fn group() -> (Group, String) {
        use std::io::{BufRead, BufReader};
        let mut shell = Command::new("sh");
        shell.args(["-c", "sleep 60 & echo $!; wait"]).stdout(Stdio::piped()).process_group(0);
        let mut child = shell.spawn().unwrap();
        let mut id = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut id).unwrap();
        (Group(child), id.trim().to_string())
    }

    /// Not there any more, or dead and waiting to be collected by its parent.
    fn gone(id: &str) -> bool {
        let stat = Path::new("/proc").join(id).join("stat");
        let ended = || util::read(&stat).is_none_or(|s| s.contains(") Z ") || s.contains(") X "));
        let start = Instant::now();
        while !ended() && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        ended()
    }

    #[test]
    fn a_group_ends_with_everything_it_started() {
        let (mut group, id) = group();
        assert!(group.running());
        drop(group);
        assert!(gone(&id));
    }

    #[test]
    fn a_group_ends_when_its_owner_panics() {
        let (group, id) = group();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _group = group;
            panic!("on purpose");
        }));
        assert!(result.is_err());
        assert!(gone(&id));
    }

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
