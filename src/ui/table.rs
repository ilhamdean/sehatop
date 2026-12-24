//! Lines with a name, a value and a note, in columns that fit their texts.

use ratatui::style::Style;

use super::canvas::Canvas;
use super::text::{width, wrap};

/// The columns as the design has them, as long as the texts are not longer.
const NAME: u16 = 24;
const VALUE: u16 = 11;
const GAP: u16 = 2;
/// Names are not made narrower than this: most single words are shorter.
const MIN_NAME: u16 = 14;

pub struct Line<'a> {
    pub name: &'a str,
    pub value: &'a str,
    pub note: &'a str,
}

/// Where the values and the notes start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Columns {
    value: u16,
    note: u16,
    end: u16,
}

/// One row on the screen. A long name or note goes on in the next one.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Row {
    name: String,
    value: String,
    note: String,
}

impl Columns {
    /// Columns for these lines in `room` cells.
    pub fn new(lines: &[Line], room: u16) -> Columns {
        let widest = |cells: &mut dyn Iterator<Item = &str>| cells.map(width).max().unwrap_or(0) as u16;
        let name = widest(&mut lines.iter().map(|l| l.name));
        let value = widest(&mut lines.iter().map(|l| l.value));
        let note = widest(&mut lines.iter().map(|l| l.note));
        // A long value without a note may run into the last column.
        let beside = widest(&mut lines.iter().filter(|l| !l.note.is_empty()).map(|l| l.value));

        let roomy = (NAME.max(name + GAP), VALUE.max(beside + GAP));
        if note > 0 && roomy.0 + roomy.1 + note <= room || note == 0 && roomy.0 + value <= room {
            return Columns { value: roomy.0, note: roomy.0 + roomy.1, end: room };
        }
        // Now names or notes take a second row. Whatever makes fewer rows is better, and whole names
        // are, too. Only values are never broken.
        let least = MIN_NAME.min(name);
        let most = name.min(room.saturating_sub(value + GAP)).max(least);
        let columns = |name| Columns { value: name + GAP, note: name + 2 * GAP + beside, end: room };
        let rows = |columns: &Columns| lines.iter().map(|line| columns.rows(line).len()).sum::<usize>();
        (least..=most).rev().map(columns).min_by_key(rows).unwrap_or(columns(least))
    }

    /// The rows of one line. Nothing is cut in the middle of a word.
    pub fn rows(&self, line: &Line) -> Vec<Row> {
        let names = wrap(line.name, self.value.saturating_sub(GAP).into());
        let notes = wrap(line.note, self.end.saturating_sub(self.note).into());
        let mut rows = vec![Row::default(); names.len().max(notes.len())];
        for (row, name) in rows.iter_mut().zip(names) {
            row.name = name;
        }
        for (row, note) in rows.iter_mut().zip(notes) {
            row.note = note;
        }
        rows[0].value = line.value.into();
        rows
    }

    pub fn draw(&self, c: &mut Canvas, y: u16, row: &Row, value: Style) {
        c.put(0, y, &row.name, Style::new());
        c.put_fit(self.value, y, &row.value, self.end, value);
        c.put(self.note, y, &row.note, c.theme.muted());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAT: Line = Line { name: "Temperature under load", value: "95°C", note: "should be below 90°C" };
    const SPEED: Line = Line { name: "Speed under load", value: "3,133 MHz", note: "" };

    fn text(columns: &Columns, line: &Line) -> Vec<String> {
        let (value, note) = (usize::from(columns.value), usize::from(columns.note));
        let row = |row: &Row| {
            let gap = note - value;
            format!("{:<value$}{:<gap$}{}", row.name, row.value, row.note).trim_end().to_string()
        };
        columns.rows(line).iter().map(row).collect()
    }

    #[test]
    fn with_enough_room_the_columns_are_those_of_the_design() {
        assert_eq!(Columns::new(&[HEAT, SPEED], 55), Columns { value: 24, note: 35, end: 55 });
        assert_eq!(Columns::new(&[SPEED], 200), Columns { value: 24, note: 35, end: 200 });
    }

    #[test]
    fn with_less_room_there_are_as_few_rows_as_possible_and_nothing_is_lost() {
        // First the free space goes, then the note takes a second row.
        assert_eq!(
            text(&Columns::new(&[HEAT], 50), &HEAT),
            ["Temperature under load  95°C  should be below 90°C"]
        );
        assert_eq!(
            text(&Columns::new(&[HEAT, SPEED], 49), &HEAT),
            ["Temperature under load  95°C  should be below", "                              90°C"]
        );
        // The names do when that is better for the whole table.
        let short = |name| Line { name, note: "should be below 90°C", ..HEAT };
        let columns = Columns::new(&[Line { note: "", ..HEAT }, short("Idle"), short("Now")], 45);
        assert_eq!(text(&columns, &Line { note: "", ..HEAT }), ["Temperature under  95°C", "load"]);
        assert_eq!(text(&columns, &short("Now")), ["Now                95°C  should be below 90°C"]);
    }

    #[test]
    fn a_long_value_without_a_note_may_use_the_whole_line() {
        let model = Line { name: "Model", value: "INTEL SSDPEKNU512GZ of 2021", note: "" };
        let columns = Columns::new(&[model, HEAT], 55);
        assert_eq!(columns, Columns { value: 24, note: 35, end: 55 });
        // In less space the names make room for it.
        let model = Line { name: "Model", value: "INTEL SSDPEKNU512GZ of 2021", note: "" };
        assert!(Columns::new(&[model, HEAT], 45).value + 27 <= 45);
    }
}
