//! The interactive app: three pages (Health, Clean up, History) on one column grid.
//!
//! `app` holds the state and `input` and `actions` decide what a key or a click does. `layout` says
//! where everything goes, `frame` and the page modules draw it on a `canvas`, and `runtime` owns the
//! terminal and the threads. Only `runtime` touches the outside world.

mod actions;
mod app;
mod canvas;
mod chart;
mod clean_pane;
mod cleanup;
mod detail;
mod dialog;
mod drawn;
mod ending;
#[cfg(test)]
mod fixtures;
mod frame;
mod health;
mod help;
mod hint;
mod history;
mod input;
mod layout;
mod message;
mod runtime;
mod scroll;
mod selection;
mod sheet;
mod table;
mod terminal;
mod test_run;
mod text;
mod theme;

use crate::lang::Lang;

/// Open the app and return when the user quits.
pub fn run(lang: Lang) -> std::io::Result<()> {
    runtime::run(lang)
}
