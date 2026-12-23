//! The view of a running test, in place of the detail page it was started from. The result stays
//! on the screen until the user goes back.

use std::collections::VecDeque;

use ratatui::style::Style;

use super::canvas::{Canvas, Hint, NAME};
use super::chart::{self, CHART_ROWS};
use super::detail::{NOTE, columns, title};
use super::text::{fit, wrap};
use crate::bench::{DISK_TESTS, Sample, Speed};
use crate::checks::{Check, Level};
use crate::lang::Lang;

/// Long enough for a laptop to reach the temperature it stays at, short enough to wait for.
pub const STRESS_SECONDS: u64 = 30;

const TOP: u16 = 5;

#[derive(Debug, Clone, PartialEq)]
pub struct TestRun {
    title: String,
    level: Level,
    urgent: bool,
    kind: Kind,
    /// Limit line of the live temperature chart; without it there is no chart.
    pub limit: Option<f64>,
    pub stopping: bool,
    /// Set when the test is over: what came out of it.
    pub outcome: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
enum Kind {
    Stress(Option<Sample>),
    /// One entry per finished test; `None` inside when it failed.
    Disk([Option<Option<Speed>>; DISK_TESTS.len()]),
}

impl TestRun {
    pub fn stress(check: &Check) -> TestRun {
        TestRun::new(check, Kind::Stress(None), check.detail.temperature_limit)
    }

    pub fn disk(check: &Check) -> TestRun {
        TestRun::new(check, Kind::Disk([None; DISK_TESTS.len()]), None)
    }

    fn new(check: &Check, kind: Kind, limit: Option<f64>) -> TestRun {
        TestRun {
            title: check.detail.title.clone(),
            level: check.level,
            urgent: check.urgent,
            kind,
            limit,
            stopping: false,
            outcome: None,
        }
    }

    pub fn running(&self) -> bool {
        self.outcome.is_none()
    }

    pub fn on_sample(&mut self, sample: Sample) {
        if let Kind::Stress(last) = &mut self.kind {
            *last = Some(sample);
        }
    }

    pub fn on_speed(&mut self, index: usize, speed: Option<Speed>) {
        if let Kind::Disk(results) = &mut self.kind
            && let Some(result) = results.get_mut(index)
        {
            *result = Some(speed);
        }
    }

    pub fn hints(&self, lang: Lang) -> Vec<Hint> {
        match (self.running(), self.stopping) {
            (true, true) => Vec::new(),
            (true, false) => vec![("Esc", lang.t("stop", "hentikan"))],
            (false, _) => vec![("Esc", lang.t("back", "kembali"))],
        }
    }

    pub fn draw(&self, c: &mut Canvas, temperatures: &VecDeque<Option<f64>>) {
        title(c, &self.title, self.level, self.urgent);
        let mut y = TOP;
        if let Some(outcome) = &self.outcome {
            for line in wrap(outcome, c.right_edge().saturating_sub(NAME).into()) {
                if y < c.message_row() {
                    c.put(NAME, y, &line, Style::new());
                    y += 1;
                }
            }
            y += 1;
        }
        y = match &self.kind {
            Kind::Stress(_) if !self.running() => y,
            Kind::Stress(sample) => self.draw_stress(c, y, sample.as_ref()) + 1,
            Kind::Disk(results) => self.draw_disk(c, y, results) + 1,
        };
        if let Some(limit) = self.limit
            && y + 1 + CHART_ROWS <= c.message_row()
        {
            chart::temperature(c, y, temperatures, limit);
        }
    }

    fn heading(&self, c: &mut Canvas, y: u16, running: &str) {
        c.title(y, if self.stopping { c.lang.t("Stopping…", "Menghentikan…") } else { running });
    }

    fn draw_stress(&self, c: &mut Canvas, y: u16, sample: Option<&Sample>) -> u16 {
        let lang = c.lang;
        let done = sample.map_or(0, |s| s.t.max(0.0).round() as u64);
        let left = STRESS_SECONDS.saturating_sub(done);
        let running = if left > 0 {
            lang.t("Load test is running", "Tes beban sedang berjalan")
        } else {
            lang.t("Cooling down for a few seconds", "Mendinginkan sebentar")
        };
        self.heading(c, y, running);
        let show = |value: Option<f64>, unit: &str| {
            value.map_or("-".to_string(), |v| format!("{}{unit}", lang.num(v, 0)))
        };
        let seconds = lang.t(if left == 1 { "second" } else { "seconds" }, "detik");
        let temperature = sample.and_then(|s| s.temp_c);
        let hot = temperature.zip(self.limit).is_some_and(|(now, limit)| now > limit);
        let rows = [
            (lang.t("Time left", "Sisa waktu"), format!("{left} {seconds}"), false),
            (lang.t("Temperature", "Suhu"), show(temperature, "°C"), hot),
            (lang.t("CPU speed", "Kecepatan CPU"), show(sample.and_then(|s| s.mhz), " MHz"), false),
            (lang.t("Power", "Daya"), show(sample.and_then(|s| s.w), " W"), false),
        ];
        let mut y = y + 1;
        for (name, value, hot) in rows {
            columns(c, y, name, &value, "", if hot { c.theme.yellow() } else { Style::new() });
            y += 1;
        }
        y
    }

    fn draw_disk(&self, c: &mut Canvas, y: u16, results: &[Option<Option<Speed>>]) -> u16 {
        let lang = c.lang;
        if self.running() {
            self.heading(c, y, lang.t("Disk speed test is running", "Tes kecepatan disk sedang berjalan"));
        } else if results.iter().all(Option::is_none) {
            // It never started; the reason is all there is to say.
            return y;
        } else if y < c.message_row() {
            c.title(y, lang.t("Disk speed", "Kecepatan disk"));
        }
        let now = results.iter().position(Option::is_none).filter(|_| self.running());
        let mut y = y + 1;
        for (i, ((_, en, id), result)) in DISK_TESTS.iter().zip(results).enumerate() {
            let (value, style) = match result {
                Some(Some(speed)) => (format!("{} MB/s", lang.num(speed.mb_s, 0)), Style::new()),
                Some(None) => (lang.t("failed", "gagal").to_string(), c.theme.red()),
                None if now == Some(i) => (lang.t("testing…", "mengetes…").to_string(), c.theme.blue()),
                None => ("-".to_string(), c.theme.muted()),
            };
            if y >= c.message_row() {
                break;
            }
            // These names are longer than a measurement's, so the value goes to the third column.
            c.put(NAME, y, &fit(lang.t(en, id), (NOTE - NAME - 2).into()), Style::new());
            c.put_fit(NOTE, y, &value, c.right_edge(), style);
            y += 1;
        }
        y
    }
}

#[cfg(test)]
mod tests {
    use super::super::app::{App, Effect, Event};
    use super::super::fixtures::{app, checks, key, lines, open, render, with_checks};
    use crate::bench::{Sample, Speed, StressResult};
    use crate::lang::Lang::{En, Id};
    use crate::model::Sensors;
    use ratatui::crossterm::event::KeyCode;

    /// Open the first check, choose an action by its number, and confirm the dialog.
    fn started(number: char) -> App {
        let mut a = with_checks(app(En), checks());
        key(&mut a, KeyCode::Enter);
        assert!(key(&mut a, KeyCode::Char(number)).is_empty(), "a test always asks first");
        let page = lines(&render(&mut a, 100, 28)).join("\n");
        assert!(page.contains("The laptop will get hot and loud for 30 seconds."), "{page}");
        assert_eq!(key(&mut a, KeyCode::Enter), [Effect::StressTest]);
        a
    }

    fn sample(t: f64, temp: f64) -> Event {
        Event::StressSample(Sample { t, temp_c: Some(temp), mhz: Some(3400.0), w: None, fan: None })
    }

    #[test]
    fn a_running_stress_test_shows_what_happens() {
        let mut a = started('4');
        a.on_event(sample(7.0, 88.0));
        let page = lines(&render(&mut a, 100, 28));
        assert_eq!(page[3], "   ▲ Cooling: gets hot under heavy work");
        assert_eq!(page[5], "   Load test is running");
        assert_eq!(page[6], "     Time left                  23 seconds");
        assert_eq!(page[7], "     Temperature                88°C");
        assert_eq!(page[8], "     CPU speed                  3,400 MHz");
        assert_eq!(page[9], "     Power                      -");
        assert_eq!(page[11], "   Temperature, last 2 minutes");
        assert_eq!(page[27], "   Esc stop");
        // The chart fits a small terminal too, and is left out below that.
        assert_eq!(lines(&render(&mut a, 80, 24))[11], page[11]);
        assert_eq!(lines(&render(&mut a, 60, 16))[11], "");
    }

    #[test]
    fn the_live_chart_redraws_only_while_it_is_visible() {
        let sensors = Event::Sensors(Sensors {
            at: std::time::Instant::now(),
            temp_c: Some(60.0),
            mhz: None,
            fan_cpu: None,
            fan_gpu: None,
            energy_uj: None,
            energy_max: None,
            pkg_throttle: None,
        });
        let mut a = with_checks(app(En), checks());
        let redraws = |a: &mut App| {
            a.dirty = false;
            a.on_event(sensors.clone());
            a.dirty
        };
        assert!(!redraws(&mut a), "the Health page has nothing live");
        key(&mut a, KeyCode::Enter);
        assert!(redraws(&mut a));
        key(&mut a, KeyCode::Tab);
        assert!(!redraws(&mut a));
        for _ in 0..200 {
            redraws(&mut a);
        }
        assert_eq!(a.temperatures.len(), 120);
    }

    #[test]
    fn escape_stops_the_test_and_nothing_is_saved() {
        let mut a = started('4');
        // Other pages and actions wait until the test is over.
        assert!(key(&mut a, KeyCode::Tab).is_empty());
        assert!(key(&mut a, KeyCode::Char('1')).is_empty());
        assert_eq!(key(&mut a, KeyCode::Esc), [Effect::StopTest]);
        assert!(key(&mut a, KeyCode::Esc).is_empty(), "stop once");
        assert!(lines(&render(&mut a, 80, 24))[5].contains("Stopping…"));
        assert!(a.on_event(Event::StressDone(None)).is_empty());
        assert!(a.test.is_none());
        assert_eq!(a.message().map(|m| m.1), Some("Stopped, nothing was saved".into()));
    }

    #[test]
    fn a_finished_test_is_saved_and_its_verdict_stays_until_the_user_goes_back() {
        let mut a = started('4');
        let result = StressResult { seconds: 30.0, max_temp_c: Some(95.0), ..StressResult::default() };
        let verdict = "It reached 95°C. The CPU slowed itself down.".to_string();
        let effects = a.on_event(Event::StressDone(Some((result, verdict.clone()))));
        assert!(
            matches!(&effects[..], [Effect::Save { kind: "stress", data }] if data["max_temp_c"] == 95.0),
            "{effects:?}"
        );
        let page = lines(&render(&mut a, 80, 24));
        assert_eq!(page[5], format!("     {verdict}"));
        assert_eq!(page[23], "   Esc back");
        key(&mut a, KeyCode::Esc);
        assert!(a.test.is_none() && a.open.is_some());
    }

    #[test]
    fn disk_results_appear_as_they_come() {
        for lang in [En, Id] {
            let mut a = with_checks(app(lang), checks());
            open(&mut a, "ssd");
            key(&mut a, KeyCode::Char('1'));
            assert!(lines(&render(&mut a, 60, 16)).join("").contains(lang.t("3.5 GB", "3,5 GB")));
            assert_eq!(key(&mut a, KeyCode::Enter), [Effect::DiskTest]);
            a.on_event(Event::DiskResult(0, Some(Speed { mb_s: 1834.4, iops: 1749.0, lat_us: None })));
            a.on_event(Event::DiskResult(1, None));
            a.on_event(Event::DiskResult(99, None));
            let page = lines(&render(&mut a, 60, 16));
            assert!(page[6].ends_with(lang.t("1,834 MB/s", "1.834 MB/s")), "{page:#?}");
            assert!(page[7].ends_with(lang.t("failed", "gagal")));
            assert!(page[8].ends_with(lang.t("testing…", "mengetes…")));
            assert!(page[9].ends_with("  -"));
            // It can't run: the reason stays readable in full.
            a.on_event(Event::DiskDone(Some(Err("fio is missing. ".repeat(8)))));
            assert!(lines(&render(&mut a, 60, 16)).join("").matches("missing").count() == 8);
        }
    }
}
