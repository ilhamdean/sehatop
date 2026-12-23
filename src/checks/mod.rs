//! Turns readings into the lines of the Health page. Pure: everything comes in as arguments,
//! so every rule can be tested without hardware. No rule lives in the UI.

use crate::history::Entry;
use crate::lang::Lang;
use crate::model::Data;

/// The four groups of the Health page, in the order they are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    Attention,
    Suggestion,
    /// Needs something from the user first, such as a load test.
    NotChecked,
    Good,
}

/// One line of the Health page and the page behind it.
#[derive(Debug, Clone, PartialEq)]
pub struct Check {
    /// Stable id, used to keep the selection when lines move: "cooling", "battery", ...
    pub id: &'static str,
    pub level: Level,
    /// Data loss or a full disk is near. Sorted first in its group and shown in red.
    pub urgent: bool,
    /// At most 14 characters, so it fits its column.
    pub name: String,
    /// A plain sentence without a full stop, at most 30 characters.
    pub sentence: String,
    /// Shown at the right edge, at most 11 characters: "95°C", "56%", "5 updates".
    pub value: String,
    /// 0.0 to 1.0 when a thin meter helps.
    pub meter: Option<f64>,
    pub detail: Detail,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Detail {
    /// "Cooling: gets hot under heavy work"
    pub title: String,
    /// What it means, one or two sentences. The UI wraps it.
    pub text: String,
    pub actions: Vec<Action>,
    pub measurements: Vec<Measurement>,
    /// Draw the live temperature of the last two minutes, with this line as the limit.
    pub temperature_limit: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Measurement {
    pub name: String,
    pub value: String,
    /// What it should be or why it matters. May be empty.
    pub note: String,
    /// This number is the reason for the finding.
    pub hot: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Action {
    /// "Use the Balanced power profile"
    pub label: String,
    /// "applies right away", "open guide", "30 seconds", "asks for your password"
    pub hint: String,
    pub kind: ActionKind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ActionKind {
    /// Runs at once without root. Only for settings that the same key can put back.
    Apply(Vec<Vec<String>>),
    /// Shown in a dialog first, then run with `sh -c` in the real terminal, where `sudo` can
    /// ask for the password itself. `note` says what it does.
    Terminal { command: String, note: String },
    /// Steps the user does by hand.
    Guide { title: String, steps: Vec<String> },
    /// The 30-second load test.
    StressTest,
    /// The disk speed test. Asks first, because it writes about 3.5 GB.
    DiskTest,
    /// Read the SSD's health log with `sudo smartctl` and store it in the history.
    ReadSmart { device: String },
    /// Go to the Clean up page.
    OpenCleanUp,
}

/// Every line that applies to this laptop, sorted by level, urgent ones first. Lines whose
/// readings have not arrived yet are left out, and so is hardware that isn't there.
/// `history` is oldest first.
pub fn evaluate(_data: &Data, _history: &[Entry], _lang: Lang) -> Vec<Check> {
    todo!("lane B")
}

/// "2 things need attention", or that nothing does.
pub fn headline(_checks: &[Check], _lang: Lang) -> String {
    todo!("lane B")
}
