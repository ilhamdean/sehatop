//! Read-only collectors. Nothing here writes, needs root, or wakes a sleeping GPU, so they are
//! safe to run at any time.

use std::sync::mpsc::Sender;

use crate::model::{Data, Reading, Sensors, Smart};

/// Start every collector in its own thread. Each sends its `Reading` as soon as it is done.
pub fn spawn_all(_tx: &Sender<Reading>) {
    todo!("lane A")
}

/// Run every collector at the same time and wait for all of them.
pub fn collect_all() -> Data {
    todo!("lane A")
}

/// Temperature, speed, fans and energy counter right now. Takes about a millisecond.
pub fn sensors() -> Sensors {
    todo!("lane A")
}

/// CPU package power between two readings.
pub fn watts(_before: &Sensors, _after: &Sensors) -> Option<f64> {
    todo!("lane A")
}

/// Parse `smartctl -j -a` for an NVMe disk.
pub fn parse_smart(_json: &str) -> Option<Smart> {
    todo!("lane A")
}
