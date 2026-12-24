//! sehatop: checks the health of a Linux laptop from the terminal.
//!
//! `collect` reads the machine, `checks` turns the readings into plain sentences, `clean` and
//! `bench` do the work the user asks for, `history` and `known` remember, and `ui` / `report` show it.
//! `update` replaces sehatop itself, and `brightness` keeps the screen from getting darker.

pub mod bench;
pub mod brightness;
pub mod checks;
pub mod clean;
pub mod collect;
pub mod history;
pub mod known;
pub mod lang;
pub mod model;
pub mod report;
pub mod ui;
pub mod update;
pub mod util;
