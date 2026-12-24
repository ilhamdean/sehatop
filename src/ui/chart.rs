//! The two charts: the live temperature as a filled area, and one bar per day or test.

use std::collections::VecDeque;

use chrono::{Datelike, NaiveDate};
use ratatui::style::{Modifier, Style};

use super::app::CHART_SECONDS;
use super::canvas::Canvas;
use super::text::width;
use crate::history::Chart;

/// The live temperature takes the space that is left, within these limits.
const LEAST_ROWS: u16 = 4;
const MOST_ROWS: u16 = 8;

/// The range a laptop CPU moves in: it idles above 40° and protects itself at about 100°.
const LOW: f64 = 40.0;
const HIGH: f64 = 100.0;

/// Bars start here, two columns after the labels of the scale: "100%".
const BARS_X: u16 = 6;
/// At the right of the bars: two blank columns and the label of the limit, "80%".
const LIMIT_WIDTH: u16 = 5;
/// Rows of the bars. Less shows no difference between two of them. With more they turn into towers,
/// unless there are many of them in a wide window.
const LEAST_BAR_ROWS: u16 = 4;
const MOST_BAR_ROWS: u16 = 14;
const ROWS_PER_COLUMN: f64 = 0.25;
/// With fewer rows every one of them counts.
const ROOMY_BAR_ROWS: u16 = 6;
/// The line below the bars, and the days.
const BELOW_BARS: u16 = 2;
/// Rows of the smallest chart.
pub const LEAST_HEIGHT: u16 = LEAST_BAR_ROWS + BELOW_BARS;
/// Wider bars look like blocks.
const MOST_BAR: u16 = 3;
/// About two weeks. The bars get wider only when this many days are in view.
const LEAST_DAYS: usize = 12;
/// From one test to the next, when there are only a few: enough for a day and its month.
const MOST_STEP: u16 = 8;
/// One or two readings are no chart. The sentence above it says it better.
const LEAST_READINGS: usize = 3;
/// Between the days below the bars, counted from one start to the next.
const LEAST_LABEL_STEP: u16 = 5;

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

/// How wide the bars are, how far apart, and how many of the newest are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Spacing {
    bar: u16,
    gap: u16,
    shown: usize,
}

impl Spacing {
    fn new(chart: &Chart, room: u16) -> Spacing {
        let fits = |step: u16| usize::from((room + 1) / step);
        let count = chart.bars.len();
        if let Some(days) = chart.days {
            // Every day of the change should be in view. When that is hopeless, more days than
            // that don't help, and wider bars look better.
            let needed = days.max(LEAST_DAYS);
            let bar = (1..=MOST_BAR).rev().find(|bar| fits(bar + 1) >= needed).unwrap_or(2);
            return Spacing { bar, gap: 1, shown: fits(bar + 1).min(count) };
        }
        let shown = fits(3).min(count);
        let step = ((room + 1) / (shown as u16).max(1)).min(MOST_STEP);
        let bar = (step - 1).min(MOST_BAR);
        Spacing { bar, gap: step - bar, shown }
    }

    fn step(self) -> u16 {
        self.bar + self.gap
    }

    /// Left edge of this bar. The newest one always ends at the right.
    fn x(self, i: usize, room: u16) -> u16 {
        BARS_X + room - self.bar - (self.shown - 1 - i) as u16 * self.step()
    }
}

/// What a value looks like in a chart of this many rows.
struct Scale<'a> {
    chart: &'a Chart,
    rows: u16,
}

impl Scale<'_> {
    fn share(&self, value: f64) -> f64 {
        ((value - self.chart.low) / (self.chart.high - self.chart.low)).clamp(0.0, 1.0)
    }

    /// The row with the line at the limit, from the bottom up.
    fn limit(&self) -> u16 {
        ((self.share(self.chart.limit) * f64::from(self.rows)) as u16).min(self.rows - 1)
    }

    /// Height of a bar in eighths of a cell, or in whole cells of eight. It reaches the line only
    /// when the value does.
    fn height(&self, value: f64, whole: bool) -> u32 {
        let height = eighths(self.share(value), self.rows);
        let (height, least) = if whole { (((height + 4) / 8).max(1) * 8, 8) } else { (height, 1) };
        let limit = u32::from(self.limit()) * 8;
        if value < self.chart.limit { height.min(limit) } else { height.max(limit + least) }
    }

    /// Is this row of a bar on the wrong side of the limit?
    fn is_hot(&self, row: u16, value: f64) -> bool {
        self.chart.worse_above && value >= self.chart.limit && row >= self.limit()
    }
}

/// One bar per day or test, the newest one at the right and bright, with a scale, the days, and a
/// dotted line where the Health page starts to warn. It has the rows from `y` to `end` (not
/// included). `false`: there are too few readings for a chart.
pub fn bars(c: &mut Canvas, y: u16, end: u16, chart: &Chart) -> bool {
    let room = c.width().saturating_sub(BARS_X + LIMIT_WIDTH);
    let spacing = Spacing::new(chart, room);
    let bars = &chart.bars[chart.bars.len() - spacing.shown..];
    if bars.iter().filter(|(_, value)| value.is_some()).count() < LEAST_READINGS {
        return false;
    }
    let space = end.saturating_sub(y + BELOW_BARS);
    if space < LEAST_BAR_ROWS {
        return true;
    }
    let most = MOST_BAR_ROWS.max((f64::from(room) * ROWS_PER_COLUMN) as u16);
    // Blank rows above it are nice to have, but not in place of the chart.
    let air = if space >= most + 2 { 2 } else { u16::from(space > ROOMY_BAR_ROWS) };
    let (y, rows) = (y + air, (space - air).min(most));
    let theme = c.theme;
    let scale = Scale { chart, rows };
    let bottom = y + rows - 1;
    let label = |value: f64| format!("{}{}", value.round(), chart.unit);
    let middle = (chart.low + chart.high) / 2.0;
    c.put_right(BARS_X - 2, y, &label(chart.high), theme.muted());
    c.put_right(BARS_X - 2, bottom, &label(chart.low), theme.muted());
    // In a lower chart it would stand right above the lowest one.
    if rows >= ROOMY_BAR_ROWS {
        c.put_right(BARS_X - 2, bottom + 1 - rows / 2, &label(middle), theme.muted());
    }
    let limit = bottom - scale.limit();
    c.put_times(BARS_X, limit, "╌", room, theme.quiet(theme.yellow()));
    c.put(BARS_X + room + 2, limit, &label(chart.limit), theme.quiet(theme.yellow()));

    for (i, (_, value)) in bars.iter().enumerate() {
        let Some(value) = *value else { continue };
        let newest = i + 1 == bars.len();
        // Without colours only a shape tells the newest one from the others.
        let shaded = !newest && !theme.coloured();
        for (row, block) in (0..).zip(blocks(scale.height(value, shaded))) {
            let colour = if scale.is_hot(row, value) { theme.yellow() } else { theme.blue() };
            let style = if newest { colour } else { theme.quiet(colour) };
            let block = if shaded { "▒" } else { block };
            c.put_times(spacing.x(i, room), bottom - row, block, spacing.bar, style);
        }
    }
    c.put_times(BARS_X, bottom + 1, "─", room, theme.rest());
    days(c, bottom + 2, chart, spacing, room);
    true
}

/// The days below the bars. The newest one is always there, another one only where it doesn't touch
/// its neighbours. The first one of a month has its name.
fn days(c: &mut Canvas, y: u16, chart: &Chart, spacing: Spacing, room: u16) {
    let every = if chart.days.is_some() { LEAST_LABEL_STEP.div_ceil(spacing.step()).into() } else { 1 };
    let bars = chart.bars[chart.bars.len() - spacing.shown..].iter().enumerate().rev();
    let mut days: Vec<(u16, NaiveDate)> =
        bars.step_by(every).map(|(i, (day, _))| (spacing.x(i, room), *day)).collect();
    // Several tests of one day need its name only once.
    days.dedup_by_key(|(_, day)| *day);
    let Some((newest, _)) = days.first().copied() else { return };

    let mut last: Option<(u16, NaiveDate)> = None;
    for (x, day) in days.into_iter().rev() {
        let same_month = |last: NaiveDate| (day.year(), day.month()) == (last.year(), last.month());
        let label = match last {
            Some((_, last)) if same_month(last) => day.day().to_string(),
            _ => c.lang.day(&day.to_string()),
        };
        let after = x + width(&label) as u16 + 2;
        let free = last.is_none_or(|(end, _)| end <= x) && after <= newest;
        if x == newest {
            c.put(x, y, &label, Style::new().add_modifier(Modifier::BOLD));
        } else if free {
            c.put(x, y, &label, c.theme.muted());
            last = Some((after, day));
        }
    }
}

#[cfg(test)]
mod tests {
    use ratatui::buffer::Buffer;
    use ratatui::layout::Rect;

    use super::super::drawn::Drawn;
    use super::super::theme::Theme;
    use super::*;
    use crate::lang::Lang::{self, En, Id};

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

    /// A chart with this many days or tests, the newest on 24 December.
    fn chart(values: &[Option<f64>], days: Option<usize>) -> Chart {
        let today = NaiveDate::from_ymd_opt(2026, 12, 24).unwrap();
        let back = (0..values.len() as u64).rev().map(|back| today - chrono::Days::new(back));
        Chart {
            bars: back.zip(values.iter().copied()).collect(),
            days,
            low: 0.0,
            high: 100.0,
            limit: 80.0,
            worse_above: true,
            unit: "%",
            wait: "",
        }
    }

    #[test]
    fn the_name_of_a_month_stands_at_its_first_day() {
        let row = |days: &[(u32, u32)], lang: Lang| {
            let chart = Chart {
                bars: (days.iter())
                    .map(|(day, month)| (NaiveDate::from_ymd_opt(2026, *month, *day).unwrap(), Some(1.0)))
                    .collect(),
                ..chart(&[], None)
            };
            let mut buffer = Buffer::empty(Rect::new(0, 0, 60, 1));
            let mut drawn = Drawn::default();
            let theme = Theme::mixed((30, 30, 46), (205, 214, 244));
            let room = 60 - BARS_X - LIMIT_WIDTH;
            super::days(
                &mut Canvas::new(&mut buffer, &mut drawn, theme, lang),
                0,
                &chart,
                Spacing::new(&chart, room),
                room,
            );
            let row = buffer.content.iter().map(|cell| cell.symbol()).collect::<String>();
            row.split_whitespace().collect::<Vec<_>>().join(" ")
        };
        assert_eq!(row(&[(8, 1), (26, 5), (27, 5)], En), "8 Jan 26 May 27");
        assert_eq!(row(&[(29, 4), (30, 4), (2, 5)], En), "29 Apr 30 2 May");
        assert_eq!(row(&[(29, 4), (30, 4), (2, 5)], Id), "29 Apr 30 2 Mei");
    }

    #[test]
    fn bars_are_as_wide_as_the_days_of_the_change_allow() {
        let spacing = |days: usize, room: u16| {
            let s = Spacing::new(&chart(&[Some(1.0); 45], Some(days)), room);
            assert_eq!(
                (s.gap, s.x(s.shown - 1, room) + s.bar),
                (1, BARS_X + room),
                "the newest at the right"
            );
            assert!(s.x(0, room) >= BARS_X);
            (s.bar, s.shown)
        };
        // Beside the pane of 100, 113 and 150 columns.
        assert_eq!([38, 46, 76].map(|room| spacing(0, room)), [(2, 13), (2, 15), (3, 19)]);
        // Thinner, so that the day of the comparison is in view.
        assert_eq!([38, 46, 76].map(|room| spacing(17, room)), [(1, 19), (1, 23), (3, 19)]);
        // It can't be in view anyway.
        assert_eq!([38, 46, 76].map(|room| spacing(31, room)), [(2, 13), (2, 15), (1, 38)]);
    }

    #[test]
    fn a_handful_of_tests_stays_apart_and_many_move_together() {
        let spacing = |count: usize, room: u16| {
            let s = Spacing::new(&chart(&vec![Some(1.0); count], None), room);
            assert_eq!(s.x(count.min(s.shown) - 1, room) + s.bar, BARS_X + room);
            assert!(s.x(0, room) >= BARS_X);
            (s.bar, s.gap, s.shown)
        };
        assert_eq!(spacing(3, 76), (3, 5, 3));
        assert_eq!(spacing(6, 46), (3, 4, 6));
        assert_eq!(spacing(12, 46), (2, 1, 12));
        assert_eq!(spacing(45, 46), (2, 1, 15), "the newest ones");
        assert_eq!(Spacing::new(&chart(&[], None), 46).shown, 0);
    }

    #[test]
    fn a_bar_reaches_the_line_only_when_its_value_does() {
        for worse_above in [true, false] {
            let chart = Chart { worse_above, ..chart(&[], None) };
            for rows in LEAST_BAR_ROWS..=20 {
                let scale = Scale { chart: &chart, rows };
                let line = u32::from(scale.limit());
                assert!(line < rows.into());
                for whole in [true, false] {
                    let cells = |value| scale.height(value, whole).div_ceil(8);
                    assert!(cells(79.9) <= line && cells(80.0) > line, "{rows} rows");
                    assert_eq!((cells(0.0), cells(100.0), cells(500.0)), (1, rows.into(), rows.into()));
                }
                let hot = |value| (0..rows).filter(|row| scale.is_hot(*row, value)).count();
                assert_eq!((hot(79.9), hot(80.0) > 0), (0, worse_above));
            }
        }
    }

    #[test]
    fn heights_follow_the_scale() {
        let chart = chart(&[], None);
        let scale = Scale { chart: &chart, rows: 10 };
        assert_eq!([0.0, 25.0, 50.0, 100.0].map(|v| scale.height(v, false)), [1, 20, 40, 80]);
        assert_eq!([0.0, 25.0, 50.0, 100.0].map(|v| scale.height(v, true)), [8, 24, 40, 80]);
    }
}
