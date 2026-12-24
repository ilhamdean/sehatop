//! The two charts: the live temperature as a filled area, and one bar per day or test.

use std::collections::VecDeque;

use ratatui::style::{Modifier, Style};

use super::app::CHART_SECONDS;
use super::canvas::Canvas;
use super::text::width;
use crate::history::Trend;

/// Height of the bars, without the title and the labels below.
pub const CHART_ROWS: u16 = 6;
/// The live temperature takes the space that is left, within these limits.
const LEAST_ROWS: u16 = 4;
const MOST_ROWS: u16 = 8;

/// The range a laptop CPU moves in: it idles above 40° and protects itself at about 100°.
const LOW: f64 = 40.0;
const HIGH: f64 = 100.0;

/// Left edge of the bars. The labels end two columns before.
const BARS_X: u16 = 7;
const BAR: u16 = 3;

/// The last two minutes, newest at the right, with a dashed line at the limit. Starts with its
/// title in row `y` and ends before row `end`, or is left out when there is too little space.
pub fn temperature(c: &mut Canvas, y: u16, end: u16, samples: &VecDeque<Option<f64>>, limit: f64) {
    let rows = end.saturating_sub(y + 1).min(MOST_ROWS);
    if rows < LEAST_ROWS {
        return;
    }
    c.live();
    let (theme, right) = (c.theme, c.width());
    c.title(y, c.lang.t("Temperature, last 2 minutes", "Suhu 2 menit terakhir"));
    let degrees = c.lang.num(limit, 0);
    let note = c.lang.t(format!("limit {degrees}°C"), format!("batas {degrees}°C"));
    c.put_right(right, y, &note, theme.quiet(theme.yellow()));

    let bottom = y + rows;
    let limit_row = bottom - (share(limit) * f64::from(rows)).ceil().max(1.0) as u16 + 1;
    c.put_times(0, limit_row, "╌", right, theme.quiet(theme.yellow()));
    let samples: Vec<Option<f64>> = samples.iter().copied().collect();
    for (x, value) in (0..).zip(per_column(&samples, right.into())) {
        let Some(value) = value else { continue };
        let filled = eighths(share(value), rows);
        for (row, block) in (y + 1..=bottom).rev().zip(blocks(filled)) {
            let hot = value > limit && is_hot(bottom - row, rows, filled, limit);
            let colour = if hot { theme.yellow() } else { theme.blue() };
            c.put(x, row, block, theme.quiet(colour));
            if row == limit_row && block == "█" && !theme.coloured() {
                // Nothing but this line would tell where the limit is.
                c.put(x, row, "╌", Style::new().add_modifier(Modifier::REVERSED | Modifier::DIM));
            }
        }
    }
}

/// Is this cell of a column above the limit? The highest one always is when the value is, however
/// little it is above.
fn is_hot(row: u16, rows: u16, filled: u32, limit: f64) -> bool {
    let middle = LOW + (f64::from(row) + 0.5) * (HIGH - LOW) / f64::from(rows);
    middle > limit || u32::from(row) == filled.div_ceil(8) - 1
}

fn share(temperature: f64) -> f64 {
    ((temperature - LOW) / (HIGH - LOW)).clamp(0.0, 1.0)
}

/// Height in eighths of a cell. A measured value always shows, however small.
fn eighths(share: f64, rows: u16) -> u32 {
    ((share * f64::from(rows * 8)).round() as u32).max(1)
}

/// The cells of a column of this height, from the bottom up.
fn blocks(eighths: u32) -> impl Iterator<Item = &'static str> {
    const BLOCKS: [&str; 8] = ["▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];
    (0..eighths.div_ceil(8)).map(move |row| BLOCKS[(eighths - row * 8).min(8) as usize - 1])
}

/// One value per column. Two minutes always fill the whole width, so the chart starts further
/// right while the app is still young.
fn per_column(samples: &[Option<f64>], columns: usize) -> Vec<Option<f64>> {
    let missing = CHART_SECONDS.saturating_sub(samples.len());
    let value = |column: usize| {
        let from = column * CHART_SECONDS / columns;
        let to = ((column + 1) * CHART_SECONDS / columns).max(from + 1);
        // When several seconds share a column the hottest one counts, so no peak is lost.
        let seconds = (from..to).filter_map(|second| samples.get(second.checked_sub(missing)?).copied());
        seconds.flatten().reduce(f64::max)
    };
    (0..columns).map(value).collect()
}

/// One bar per day or test, the last one bright. Needs `CHART_ROWS` and two rows below them.
pub fn bars(c: &mut Canvas, top: u16, trend: &Trend) {
    let theme = c.theme;
    let bottom = top + CHART_ROWS - 1;
    c.put_right(BARS_X - 2, top, &trend.high.1, theme.muted());
    c.put_right(BARS_X - 2, bottom, &trend.low.1, theme.muted());
    let room = c.width().saturating_sub(BARS_X);
    let (shown, gap) = spacing(&trend.bars, room);
    let bars = &trend.bars[trend.bars.len() - shown..];
    let Some(last) = shown.checked_sub(1) else { return };
    let x = |i: usize| BARS_X + i as u16 * (BAR + gap);
    c.put_times(BARS_X, bottom + 1, "─", x(last) + BAR - BARS_X, theme.rest());
    for (i, (_, value)) in bars.iter().enumerate() {
        let style = if i == last { theme.blue() } else { theme.quiet(theme.blue()) };
        let Some(value) = value else { continue };
        let filled = height(*value, trend.low.0, trend.high.0);
        for (row, block) in (top..=bottom).rev().zip(blocks(filled)) {
            c.put_times(x(i), row, block, BAR, style);
        }
    }
    labels(c, bottom + 2, bars, x);
}

/// Height of a bar in eighths of a cell.
fn height(value: f64, low: f64, high: f64) -> u32 {
    let share = if high > low { ((value - low) / (high - low)).clamp(0.0, 1.0) } else { 0.0 };
    eighths(share, CHART_ROWS)
}

/// How many of the newest bars fit, and the gap between them. Wide labels get wider gaps.
fn spacing(bars: &[(String, Option<f64>)], room: u16) -> (usize, u16) {
    let label = bars.iter().map(|(text, _)| width(text) as u16).max().unwrap_or(0);
    let wanted = (label + 1).saturating_sub(BAR).max(3);
    let fits = |gap: u16| usize::from((room + gap) / (BAR + gap));
    match (1..=wanted).rev().find(|gap| fits(*gap) >= bars.len()) {
        Some(gap) => (bars.len(), gap),
        None => (fits(1).min(bars.len()), 1),
    }
}

/// From the newest to the oldest; a label that would touch its neighbour is left out.
fn labels(c: &mut Canvas, y: u16, bars: &[(String, Option<f64>)], x: impl Fn(usize) -> u16) {
    let mut end = c.width();
    for (i, (label, _)) in bars.iter().enumerate().rev() {
        let last = i + 1 == bars.len();
        let wide = width(label) as u16;
        let at = if last { x(i).min(end.saturating_sub(wide)) } else { x(i) };
        if label.is_empty() || at + wide > end {
            continue;
        }
        c.put(at, y, label, if last { Style::new() } else { c.theme.muted() });
        end = at.saturating_sub(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_area_covers_two_minutes_with_the_newest_at_the_right() {
        let columns = per_column(&[Some(100.0), Some(40.0)], 60);
        assert!(columns[..59].iter().all(Option::is_none));
        assert_eq!(columns[59], Some(100.0), "the hottest of the two seconds");
        // Wider than one column per second.
        let columns = per_column(&[Some(70.0)], 240);
        assert_eq!(columns.iter().flatten().count(), 2);
    }

    #[test]
    fn missing_readings_leave_a_gap() {
        let mut samples = vec![Some(70.0); 120];
        samples[10..20].fill(None);
        let columns = per_column(&samples, 60);
        assert!(columns[4].is_some() && columns[5..10].iter().all(Option::is_none) && columns[10].is_some());
        assert!(per_column(&[], 60).iter().all(Option::is_none));
    }

    #[test]
    fn columns_are_as_high_as_their_value() {
        let column = |value, rows| blocks(eighths(share(value), rows)).collect::<String>();
        assert_eq!(column(100.0, 6), "██████");
        assert_eq!(column(140.0, 6), "██████");
        assert_eq!(column(65.0, 6), "██▄");
        assert_eq!(column(-5.0, 6), "▁", "a measured value always shows");
    }

    #[test]
    fn only_the_part_above_the_limit_is_hot() {
        let hot = |value: f64, rows: u16| -> Vec<u16> {
            let filled = eighths(share(value), rows);
            (0..filled.div_ceil(8) as u16).filter(|row| is_hot(*row, rows, filled, 90.0)).collect()
        };
        assert_eq!(hot(95.0, 6), [5]);
        assert_eq!(hot(95.0, 8), [7]);
        assert_eq!(hot(91.0, 8), [6], "a little above still shows");
        assert_eq!(hot(100.0, 4), [3]);
    }

    #[test]
    fn bars_shrink_their_gaps_before_old_ones_are_dropped() {
        let days = |n: usize, label: &str| vec![(label.to_string(), Some(1.0)); n];
        assert_eq!(spacing(&days(14, "23"), 86), (14, 3));
        assert_eq!(spacing(&days(14, "23"), 66), (14, 1));
        assert_eq!(spacing(&days(14, "23"), 46), (11, 1));
        assert_eq!(spacing(&days(3, "12 Dec"), 86), (3, 4));
        assert_eq!(spacing(&[], 86).0, 0);
    }

    #[test]
    fn bar_heights_follow_the_scale() {
        assert_eq!(height(76.0, 0.0, 100.0), 36);
        assert_eq!(height(100.0, 0.0, 100.0), 48);
        assert_eq!(height(0.0, 0.0, 100.0), 1);
        assert_eq!(height(500.0, 0.0, 100.0), 48);
        assert_eq!(height(5.0, 5.0, 5.0), 1);
    }
}
