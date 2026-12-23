//! The interactive app: three pages (Health, Clean up, History) on one column grid.
//!
//! `app` holds the state and decides what a key or an event does, the page modules draw it, and
//! `runtime` owns the terminal and the threads. Only `runtime` touches the outside world.

mod app;
mod canvas;
mod chart;
mod cleanup;
mod detail;
mod dialog;
#[cfg(test)]
mod fixtures;
mod health;
mod history;
mod runtime;
mod scroll;
mod sheet;
mod terminal;
mod test_run;
mod text;
mod theme;

use crate::lang::Lang;

/// Open the app and return when the user quits.
pub fn run(lang: Lang) -> std::io::Result<()> {
    runtime::run(lang)
}
