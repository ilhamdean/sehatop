//! Append-only history, one JSON object per line:
//! `{"ts": iso, "kind": "snapshot"|"stress"|"disk"|"smart", "data": {...}, "source"?: str}`.
//!
//! Lives in `$SEHATOP_HOME` or `~/.local/share/sehatop/history.jsonl`. The first use copies the
//! file of the older `sehat` tool, so its measurements carry on. Lines are never rewritten.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::lang::Lang;
use crate::model::Data;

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
}

/// All entries, oldest first. Lines that can't be read are skipped.
pub fn load() -> Vec<Entry> {
    todo!("lane B")
}

pub fn append(_kind: &str, _data: Value) -> std::io::Result<Entry> {
    todo!("lane B")
}

/// The last entry of this kind.
pub fn latest<'a>(_entries: &'a [Entry], _kind: &str) -> Option<&'a Entry> {
    todo!("lane B")
}

/// The numbers worth keeping from a full reading, under the same keys the older tool used.
pub fn snapshot(_data: &Data) -> Value {
    todo!("lane B")
}

/// No snapshot in the last 20 hours, so opening the app should save one.
pub fn snapshot_due(_entries: &[Entry]) -> bool {
    todo!("lane B")
}

/// One line of the History page with its chart.
#[derive(Debug, Clone, PartialEq)]
pub struct Trend {
    /// "Disk used"
    pub name: String,
    /// Value and day it is compared with: ("60%", "12 Dec").
    pub before: Option<(String, String)>,
    pub now: Option<String>,
    /// "up 16 points", "no change", "not checked since"
    pub change: String,
    /// The change is for the worse.
    pub hot: bool,
    /// "Disk used, 10 to 23 Dec"
    pub chart_title: String,
    /// One bar per day or per test, oldest first: label under the bar, and value (`None` = nothing
    /// was measured that day).
    pub bars: Vec<(String, Option<f64>)>,
    /// Bottom and top of the chart, with their labels: (0.0, "0%"), (100.0, "100%").
    pub low: (f64, String),
    pub high: (f64, String),
}

pub fn trends(_entries: &[Entry], _data: &Data, _lang: Lang) -> Vec<Trend> {
    todo!("lane B")
}

/// The most important change in one sentence: "Disk use is up since 12 Dec".
pub fn headline(_trends: &[Trend], _lang: Lang) -> String {
    todo!("lane B")
}

/// What happened when, newest first: ("9 Dec", "Load test reached 95°C").
pub fn notes(_entries: &[Entry], _lang: Lang) -> Vec<(String, String)> {
    todo!("lane B")
}
