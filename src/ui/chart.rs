//! The two charts: the live temperature as a thin line, and one bar per day or test.

use std::collections::VecDeque;

use ratatui::style::Style;

use super::app::CHART_SECONDS;
use super::canvas::Canvas;
use super::text::width;
use crate::history::Trend;

/// Height of a chart, without its title and labels below.
pub const CHART_ROWS: u16 = 6;

/// The range a laptop CPU moves in: it idles above 40° and protects itself at about 100°.
const LOW: f64 = 40.0;
const HIGH: f64 = 100.0;

/// Left edge of the temperature line and of the bars. The labels end two columns before.
const LINE_X: u16 = 10;
const BARS_X: u16 = 11;
const BAR: u16 = 3;

/// The last two minutes, newest at the right, with a dashed line at the limit.
pub fn temperature(c: &mut Canvas, y: u16, samples: &VecDeque<Option<f64>>, limit: f64) {
    c.title(y, c.lang.t("Temperature, last 2 minutes", "Suhu 2 menit terakhir"));
    let top = y + 1;
    // Room for "limit 100°C" at the right edge.
    let cells = c.right_edge().saturating_sub(25);
    let share = ((HIGH - limit) / (HIGH - LOW)).clamp(0.0, 1.0);
    let limit_row = top + ((f64::from(CHART_ROWS) * share) as u16).min(CHART_ROWS - 1);
    c.put_times(LINE_X, limit_row, "┄", cells, c.theme.quiet(c.theme.yellow()));
    let degrees = c.lang.num(limit, 0);
    let note = c.lang.t(format!("limit {degrees}°C"), format!("batas {degrees}°C"));
    c.put_right(c.right_edge(), limit_row, &note, c.theme.muted());
    c.put_right(LINE_X - 2, top, &format!("{HIGH}°"), c.theme.muted());
    c.put_right(LINE_X - 2, top + CHART_ROWS - 1, &format!("{LOW}°"), c.theme.muted());

    let samples: Vec<Option<f64>> = samples.iter().copied().collect();
    for (row, dots) in (top..).zip(trace(&samples, cells.into())) {
        for (x, mask) in (LINE_X..).zip(dots) {
            if let Some(dots) = char::from_u32(0x2800 + u32::from(mask)).filter(|_| mask != 0) {
                c.put(x, row, dots.encode_utf8(&mut [0; 4]), c.theme.blue());
            }
        }
    }
}

/// Braille dots of the line: one mask per cell, row by row. Two minutes always fill the whole
/// width, so the line starts further right while the app is still young.
fn trace(samples: &[Option<f64>], cells: usize) -> Vec<Vec<u8>> {
    const DOTS: [[u8; 4]; 2] = [[1, 2, 4, 64], [8, 16, 32, 128]];
    let rows = usize::from(CHART_ROWS);
    let last = rows * 4 - 1;
    let missing = CHART_SECONDS.saturating_sub(samples.len());
    let columns = cells * 2;
    let mut grid = vec![vec![0; cells]; rows];
    let mut before: Option<usize> = None;
    for column in 0..columns {
        let from = column * CHART_SECONDS / columns;
        let to = ((column + 1) * CHART_SECONDS / columns).max(from + 1);
        // When several seconds share a column the hottest one counts, so no peak is lost.
        let value = (from..to)
            .filter_map(|second| samples.get(second.checked_sub(missing)?).copied().flatten())
            .reduce(f64::max);
        let Some(value) = value else {
            before = None;
            continue;
        };
        let share = 1.0 - (value.clamp(LOW, HIGH) - LOW) / (HIGH - LOW);
        let dot = ((last as f64 * share).round() as usize).min(last);
        let other = before.unwrap_or(dot);
        for d in dot.min(other)..=dot.max(other) {
            grid[d / 4][column / 2] |= DOTS[column % 2][d % 4];
        }
        before = Some(dot);
    }
    grid
}

/// One bar per day or test, the last one bright. Needs `CHART_ROWS` and two rows below them.
pub fn bars(c: &mut Canvas, top: u16, trend: &Trend) {
    let theme = c.theme;
    let bottom = top + CHART_ROWS - 1;
    c.put_right(BARS_X - 2, top, &trend.high.1, theme.muted());
    c.put_right(BARS_X - 2, bottom, &trend.low.1, theme.muted());
    let room = c.right_edge().saturating_sub(BARS_X);
    let (shown, gap) = spacing(&trend.bars, room);
    let bars = &trend.bars[trend.bars.len() - shown..];
    let Some(last) = shown.checked_sub(1) else { return };
    let x = |i: usize| BARS_X + i as u16 * (BAR + gap);
    c.put_times(BARS_X, bottom + 1, "─", x(last) + BAR - BARS_X, theme.rest());
    for (i, (_, value)) in bars.iter().enumerate() {
        let style = if i == last { theme.blue() } else { theme.quiet(theme.blue()) };
        let mut eighths = value.map_or(0, |v| height(v, trend.low.0, trend.high.0));
        for row in (top..=bottom).rev() {
            let Some(block) = char::from_u32(0x2580 + eighths.min(8)).filter(|_| eighths > 0) else { break };
            c.put_times(x(i), row, block.encode_utf8(&mut [0; 4]), BAR, style);
            eighths = eighths.saturating_sub(8);
        }
    }
    labels(c, bottom + 2, bars, x);
}

/// Height of a bar in eighths of a cell. A measured value always shows, however small.
fn height(value: f64, low: f64, high: f64) -> u32 {
    let share = if high > low { ((value - low) / (high - low)).clamp(0.0, 1.0) } else { 0.0 };
    ((share * f64::from(CHART_ROWS * 8)).round() as u32).max(1)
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
    let mut end = c.right_edge();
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
    fn the_line_covers_two_minutes_with_the_newest_at_the_right() {
        // 60 cells have 120 dot columns, one per second.
        let grid = trace(&[Some(100.0), Some(40.0)], 60);
        assert!(grid.iter().all(|row| row[..59].iter().all(|m| *m == 0)));
        assert_eq!(grid[0][59], 1 | 8 | 16 | 32 | 128, "first at the top, then down");
        assert_eq!(grid[5][59], 8 | 16 | 32 | 128);
    }

    #[test]
    fn missing_readings_leave_a_gap() {
        let mut samples = vec![Some(70.0); 120];
        samples[10..20].fill(None);
        let grid = trace(&samples, 60);
        let has_dots = |x: usize| grid.iter().any(|row| row[x] != 0);
        assert!(has_dots(4) && !has_dots(5) && !has_dots(9) && has_dots(10));
        assert!(trace(&[], 60).iter().flatten().all(|m| *m == 0));
    }

    #[test]
    fn narrow_charts_keep_the_peak_and_values_outside_the_range_stay_inside() {
        let mut samples = vec![Some(60.0); 120];
        samples[61] = Some(140.0);
        samples[..4].fill(Some(-5.0));
        let grid = trace(&samples, 26);
        assert!(grid[0].iter().any(|m| *m != 0));
        assert!(grid[5][0] != 0);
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
