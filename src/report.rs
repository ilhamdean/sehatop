//! `sehatop report`: the Health page as plain text, for a terminal or a file.

use crate::checks::Check;
use crate::lang::Lang;
use crate::model::Data;

/// `color` adds ANSI colours; leave it off when the output is not a terminal.
pub fn render(_data: &Data, _checks: &[Check], _lang: Lang, _color: bool) -> String {
    todo!("lane B")
}
