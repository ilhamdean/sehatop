//! Does the laptop get rid of its heat? Judged from the last load test, and from the temperature
//! while there is nothing to do.

use serde_json::Value;

use super::{Action, ActionKind, Check, Input, Level, Measurement, degrees, filled, guides, power};
use crate::history::{self, Entry};
use crate::model::Cpu;

/// CPUs start to protect themselves between 95 and 105°C. From 90°C on there is no room left for
/// a warm day or a bit more dust.
const HOT: f64 = 90.0;
/// A laptop that does nothing sits far below this, so the heat isn't getting out.
const HOT_IDLE: f64 = 70.0;
/// Below this load average not even one core is busy all the time.
const IDLE_LOAD: f64 = 1.0;
/// Every CPU drops a little once all cores are warm. A tenth is more than that, and noticeable.
const SLOWER: f64 = 0.9;
/// Cooling that can't take away 60 W is weak for a laptop with fans. Above that it is the power
/// that is high. Only for tests of the older tool, which did not store the speed at the start.
const WEAK_BELOW_WATTS: f64 = 60.0;
/// A warmer room alone moves the temperature by a degree or two.
const HOTTER: f64 = 3.0;

/// What a load test says about the cooling.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Verdict {
    Cool,
    /// Stays under 90°C, but only because the CPU protects itself earlier.
    SlowsToStayCool,
    KeepsSpeed,
    /// Hot, but not a single time slowed down by heat.
    HeatIsNoLimit,
    /// Hot, and nothing tells what that did to the speed.
    SpeedUnknown,
    SlowedByHeat,
}

/// The load test stores the speed at the start as `null` when it has none to trust: the CPU was hot
/// or braking before the first good reading, or the laptop doesn't report a speed. The next test
/// would be no different. The older tool left it out altogether.
fn no_start_to_trust(test: &Entry) -> bool {
    test.data.get("start_mhz").is_some_and(Value::is_null)
}

fn judge(test: &Entry, max: f64) -> Verdict {
    let events = test.num("throttle_events");
    let slower = match (test.num("start_mhz"), test.num("avg_mhz_late")) {
        (Some(start), Some(late)) if start > 0.0 => Some(late <= start * SLOWER),
        _ => None,
    };
    let throttled = events.is_some_and(|n| n > 0.0);
    let held_back = throttled && no_start_to_trust(test);
    if max < HOT {
        let limited = held_back || throttled && slower == Some(true);
        return if limited { Verdict::SlowsToStayCool } else { Verdict::Cool };
    }
    match slower {
        Some(false) => Verdict::KeepsSpeed,
        // Zero events means the drop came from the power limit. A missing counter proves nothing.
        _ if events == Some(0.0) => Verdict::HeatIsNoLimit,
        Some(true) => Verdict::SlowedByHeat,
        // At any power: the counter proves the braking, and it usually began within a second.
        None if held_back => Verdict::SlowedByHeat,
        None if throttled && test.num("avg_w").is_none_or(|w| w < WEAK_BELOW_WATTS) => Verdict::SlowedByHeat,
        None => Verdict::SpeedUnknown,
    }
}

pub(super) fn cooling(input: &Input) -> Option<Check> {
    let lang = input.lang;
    let cpu = input.data.cpu.as_ref()?;
    // Without a sensor a load test can't answer the question either.
    cpu.temp_c.or(cpu.temp_idle_c)?;
    let test = history::load_tests(input.history).pop();
    let verdict = test.map(|(entry, max)| judge(entry, max));
    let load = input.data.system.as_ref().and_then(|s| s.load).map(|l| l[0]);
    let hot_idle = cpu.temp_idle_c.filter(|t| *t >= HOT_IDLE && load.is_some_and(|l| l < IDLE_LOAD));

    let name = lang.t("Cooling", "Pendinginan");
    let line = |level, sentence: &str, value: String| Check::new("cooling", level, name, sentence, value);
    let mut check = match (verdict, test, hot_idle) {
        (Some(verdict), Some((_, max)), None) => {
            let level = if verdict == Verdict::SlowedByHeat { Level::Attention } else { Level::Good };
            line(level, sentence(verdict, input), degrees(max, lang))
        }
        (Some(Verdict::SlowedByHeat), Some((_, max)), _) => {
            line(Level::Attention, sentence(Verdict::SlowedByHeat, input), degrees(max, lang))
        }
        (_, _, Some(idle)) => {
            let text = lang.t("Runs hot even when idle", "Panas walau sedang santai");
            line(Level::Attention, text, degrees(idle, lang))
        }
        _ => line(
            Level::NotChecked,
            lang.t("Needs a 30-second test", "Perlu tes 30 detik"),
            lang.t("start test", "mulai tes").to_string(),
        ),
    };
    let slowed = verdict == Some(Verdict::SlowedByHeat);
    let shown = if slowed { test.map(|(_, max)| max) } else { hot_idle.or(test.map(|(_, max)| max)) };
    check.meter = shown.and_then(filled);
    // It is measured last and only counts while the laptop has nothing to do.
    let idle_unknown = cpu.temp_idle_c.is_none_or(|t| t >= HOT_IDLE);
    let reason = match check.level {
        _ if slowed => "slowed-by-heat",
        Level::Good if !idle_unknown => "",
        _ => "hot-when-idle",
    };
    (check.reason, check.weight) = (reason, shown.map(|temp| (temp, HOTTER)));
    check.detail.temperature_limit = Some(HOT);
    check.detail.text = text(test, verdict, hot_idle, input);
    check.detail.actions = actions(check.level, test.is_some(), input);
    check.detail.measurements = measurements(test, verdict, hot_idle, cpu, input);
    Some(check)
}

fn sentence(verdict: Verdict, input: &Input) -> &'static str {
    let lang = input.lang;
    match verdict {
        Verdict::Cool => lang.t("Stays cool under heavy work", "Tetap adem saat kerja berat"),
        Verdict::SlowsToStayCool => lang.t("Slows down to stay cool", "Melambat supaya tidak panas"),
        Verdict::KeepsSpeed => lang.t("Warm, but keeps its speed", "Hangat, tapi tidak melambat"),
        Verdict::HeatIsNoLimit => lang.t("Warm, but not slowed by heat", "Panas tidak membuatnya lambat"),
        Verdict::SpeedUnknown => lang.t("Hot, unclear if it gets slower", "Panas, belum tentu melambat"),
        Verdict::SlowedByHeat => lang.t("Gets hot under heavy work", "Cepat panas saat kerja berat"),
    }
}

fn text(
    test: Option<(&Entry, f64)>,
    verdict: Option<Verdict>,
    hot_idle: Option<f64>,
    input: &Input,
) -> String {
    let lang = input.lang;
    let mut parts = Vec::new();
    if let (Some((entry, max)), Some(verdict)) = (test, verdict) {
        parts.push(explain(entry, &degrees(max, lang), verdict, input));
    }
    if let Some(idle) = hot_idle.map(|t| degrees(t, lang)) {
        parts.push(lang.t(
            format!(
                "The CPU is at {idle} with almost nothing to do. Dust in the fans or a power profile \
                 that keeps the CPU fast are common reasons."
            ),
            format!(
                "Suhu CPU {idle} padahal laptop hampir tidak mengerjakan apa-apa. Penyebab yang umum: \
                 debu di kipas, atau profil daya yang membuat CPU selalu kencang."
            ),
        ));
    }
    if test.is_none() {
        parts.push(
            lang.t(
                "Needs a 30-second test, the laptop will get hot. After that you know if heat slows it down.",
                "Perlu tes 30 detik, laptop akan panas sebentar. Setelah itu kamu tahu apakah panas \
                 membuatnya lambat.",
            )
            .to_string(),
        );
    }
    parts.join(" ")
}

fn explain(test: &Entry, max: &str, verdict: Verdict, input: &Input) -> String {
    let lang = input.lang;
    match verdict {
        Verdict::Cool => lang.t(
            format!("The CPU got no hotter than {max} in the last test."),
            format!("Di tes terakhir, suhu CPU paling tinggi {max}."),
        ),
        Verdict::SlowsToStayCool => lang.t(
            format!("The CPU stays at {max} by slowing itself down. Heavy work such as builds takes longer."),
            format!("CPU bertahan di {max} dengan cara melambat. Kerja berat seperti build jadi lebih lama."),
        ),
        Verdict::KeepsSpeed => lang.t(
            format!("The CPU reaches {max} in the test, but hardly gets slower."),
            format!("CPU mencapai {max} saat dites, tapi hampir tidak melambat."),
        ),
        Verdict::HeatIsNoLimit => lang.t(
            format!("The CPU reaches {max} in the test, but it never had to slow down because of the heat."),
            format!("CPU mencapai {max} saat dites, tapi tidak pernah sampai melambat karena panas."),
        ),
        Verdict::SpeedUnknown if test.num("start_temp_c").is_some_and(|t| t >= HOT) => lang.t(
            format!(
                "The CPU reached {max} in the last test. It was already hot at the start, so the test \
                 can't tell if the heat makes it slower. Let it cool down first, then test again."
            ),
            format!(
                "CPU mencapai {max} di tes terakhir. CPU sudah panas sejak awal, jadi belum \
                 ketahuan apakah panas membuatnya lebih lambat. Tunggu dingin dulu, lalu tes ulang."
            ),
        ),
        Verdict::SpeedUnknown if no_start_to_trust(test) => lang.t(
            format!(
                "The CPU reached {max} in the last test. The test can't tell if the heat makes it slower: \
                 it got hot too quickly, or the laptop doesn't report the CPU speed."
            ),
            format!(
                "CPU mencapai {max} di tes terakhir. Belum ketahuan apakah panas membuatnya lebih \
                 lambat: panasnya naik terlalu cepat, atau laptop ini tidak melaporkan kecepatan CPU."
            ),
        ),
        Verdict::SpeedUnknown => lang.t(
            format!(
                "The CPU reached {max} in the last test. That test did not record how much speed the \
                 heat costs, so test again to find out."
            ),
            format!(
                "CPU mencapai {max} di tes terakhir. Tes itu tidak mencatat seberapa besar pengaruh \
                 panas ke kecepatan, jadi tes ulang untuk tahu."
            ),
        ),
        // Without the counter the heat is the likely reason, not a proven one.
        Verdict::SlowedByHeat if test.num("throttle_events").is_none() => lang.t(
            format!(
                "The CPU reaches {max} and then gets slower, most likely because of the heat. Heavy \
                 work such as builds takes longer."
            ),
            format!(
                "CPU mencapai {max} lalu melambat, kemungkinan besar karena panas. Kerja berat \
                 seperti build jadi lebih lama."
            ),
        ),
        Verdict::SlowedByHeat => lang.t(
            format!(
                "The CPU reaches {max}, then slows itself down so it won't get hotter. Heavy work \
                 such as builds takes longer."
            ),
            format!(
                "CPU mencapai {max}, lalu melambat sendiri supaya tidak makin panas. Kerja berat \
                 seperti build jadi lebih lama."
            ),
        ),
    }
}

fn actions(level: Level, tested: bool, input: &Input) -> Vec<Action> {
    let lang = input.lang;
    let mut actions = Vec::new();
    if level == Level::Attention {
        actions.extend(input.data.power.as_ref().and_then(|p| power::cooler_profile(p, lang)));
        actions.push(guides::clean_dust(lang));
        actions.push(guides::thermal_paste(lang));
    }
    let label = if tested {
        lang.t("Test again", "Tes ulang")
    } else {
        lang.t("Start the load test", "Mulai tes beban")
    };
    actions.push(Action {
        label: label.to_string(),
        hint: lang.t("30 seconds", "30 detik").to_string(),
        kind: ActionKind::StressTest,
    });
    actions
}

fn measurements(
    test: Option<(&Entry, f64)>,
    verdict: Option<Verdict>,
    hot_idle: Option<f64>,
    cpu: &Cpu,
    input: &Input,
) -> Vec<Measurement> {
    let lang = input.lang;
    let mhz = |v: f64| format!("{} MHz", lang.num(v, 0));
    let mut all = Vec::new();
    if let Some((entry, max)) = test {
        let limit = degrees(HOT, lang);
        all.push(
            Measurement::new(
                lang.t("Temperature under load", "Suhu saat kerja berat"),
                degrees(max, lang),
                lang.t(format!("should stay below {limit}"), format!("sebaiknya di bawah {limit}")),
            )
            .hot(max >= HOT),
        );
        if let Some(speed) = entry.num("avg_mhz_late").or(entry.num("avg_mhz")) {
            let note = entry
                .num("start_mhz")
                .map(|start| lang.t(format!("started at {}", mhz(start)), format!("awalnya {}", mhz(start))));
            all.push(
                Measurement::new(
                    lang.t("CPU speed under load", "Kecepatan CPU saat itu"),
                    mhz(speed),
                    note.unwrap_or_default(),
                )
                .hot(verdict == Some(Verdict::SlowedByHeat)),
            );
        }
        if let Some(watts) = entry.num("avg_w") {
            let name = lang.t("Power under load", "Daya saat kerja berat");
            all.push(Measurement::new(name, format!("{} W", lang.num(watts, 0)), ""));
        }
    }
    if let Some(idle) = hot_idle {
        let limit = degrees(HOT_IDLE, lang);
        let note = lang.t(format!("should stay below {limit}"), format!("sebaiknya di bawah {limit}"));
        let name = lang.t("Temperature when idle", "Suhu saat santai");
        all.push(Measurement::new(name, degrees(idle, lang), note).hot(true));
    }
    if let Some(now) = cpu.temp_c {
        // Above that it depends on what the laptop is doing right now.
        let note = if now < HOT_IDLE { "normal" } else { "" };
        all.push(Measurement::new(lang.t("Temperature now", "Suhu sekarang"), degrees(now, lang), note));
    }
    if let Some(fan) = cpu.fan_cpu {
        let name = lang.t("Fan speed", "Kecepatan kipas");
        all.push(Measurement::new(name, format!("{} rpm", lang.num(fan, 0)), ""));
    }
    if let Some((entry, _)) = test {
        all.push(Measurement::new(lang.t("Last tested", "Terakhir dites"), lang.day(&entry.ts), ""));
    }
    all
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::testing::{entry, find, line, measured};
    use super::*;
    use crate::lang::Lang::Id;
    use crate::model::{Data, ProfileTool, sample};

    fn after_test(data: Value) -> Check {
        line(&sample(), &[entry("2026-12-09", "stress", data)], "cooling")
    }

    /// Level and sentence after a test of sehatop, which stores the speed at the start.
    fn result(max: f64, late: f64, events: Option<f64>) -> (Level, String) {
        let check = after_test(
            json!({"max_temp_c": max, "start_mhz": 4000.0, "avg_mhz_late": late, "throttle_events": events}),
        );
        (check.level, check.sentence)
    }

    #[test]
    fn attention_needs_heat_and_lost_speed() {
        let hot = (Level::Attention, "Gets hot under heavy work".to_string());
        let warm = (Level::Good, "Warm, but keeps its speed".to_string());
        assert_eq!(result(90.0, 3600.0, Some(3.0)), hot);
        assert_eq!(result(90.0, 3601.0, Some(3.0)), warm);
        assert_eq!(result(89.0, 3700.0, Some(0.0)).1, "Stays cool under heavy work");
        // No counter, as on AMD: the speed decides.
        assert_eq!(result(95.0, 3000.0, None), hot);
        assert_eq!(result(95.0, 3900.0, None), warm);
    }

    #[test]
    fn a_drop_without_throttling_is_the_power_limit() {
        assert_eq!(result(95.0, 3000.0, Some(0.0)), (Level::Good, "Warm, but not slowed by heat".into()));
    }

    #[test]
    fn a_cpu_that_brakes_below_90_does_not_stay_cool_by_itself() {
        assert_eq!(result(85.0, 3000.0, Some(40.0)), (Level::Good, "Slows down to stay cool".into()));
        assert_eq!(result(85.0, 3000.0, Some(0.0)).1, "Stays cool under heavy work");
    }

    #[test]
    fn tests_of_the_older_tool_go_by_counter_and_power() {
        let old = |events: Value, watts: Value| {
            let check = after_test(
                json!({"max_temp_c": 95, "avg_mhz_late": 3400, "throttle_events": events, "avg_w": watts}),
            );
            (check.level, check.sentence)
        };
        let hot = (Level::Attention, "Gets hot under heavy work".to_string());
        assert_eq!(old(json!(855), json!(47.4)), hot);
        assert_eq!(old(json!(855), json!(null)), hot);
        // It ran at a high power, and nobody wrote down what the heat cost.
        assert_eq!(old(json!(855), json!(60)), (Level::Good, "Hot, unclear if it gets slower".into()));
        assert_eq!(old(json!(null), json!(47.4)), (Level::Good, "Hot, unclear if it gets slower".into()));
        assert_eq!(old(json!(0), json!(47.4)), (Level::Good, "Warm, but not slowed by heat".into()));
    }

    /// The load test stores an empty start speed when the CPU was hot or braking before the first
    /// reading that could be trusted.
    #[test]
    fn hot_from_the_first_second_is_never_called_fast() {
        let test = |max: f64, events: Option<f64>, watts: f64| {
            after_test(json!({"seconds": 30, "max_temp_c": max, "start_mhz": null, "avg_mhz_late": 3400,
                "throttle_events": events, "avg_w": watts}))
        };
        for max in [90.0, 95.0, 100.0] {
            for watts in [20.0, 46.0, 65.0, 130.0] {
                let check = test(max, Some(900.0), watts);
                let line = (check.level, check.sentence.as_str());
                assert_eq!(line, (Level::Attention, "Gets hot under heavy work"), "{max}°C, {watts} W");
            }
        }
        // No counter, as on AMD. A cool start only helps a laptop that was hot when the test began.
        let started_at = |temp: f64| {
            after_test(json!({"seconds": 30, "max_temp_c": 95, "start_mhz": null, "avg_mhz_late": 3400,
                "start_temp_c": temp, "avg_w": 46}))
        };
        assert!(!started_at(55.0).detail.text.contains("test again"));
        let check = started_at(92.0);
        assert_eq!((check.level, check.sentence.as_str()), (Level::Good, "Hot, unclear if it gets slower"));
        assert!(
            check.detail.text.contains("Let it cool down first, then test again."),
            "{}",
            check.detail.text
        );
        assert_eq!(test(95.0, Some(0.0), 46.0).sentence, "Warm, but not slowed by heat");
        // The counter rose at once, so it is the braking that keeps it below 90°C.
        assert_eq!(test(85.0, Some(900.0), 25.0).sentence, "Slows down to stay cool");
        assert_eq!(test(85.0, None, 25.0).sentence, "Stays cool under heavy work");
    }

    #[test]
    fn a_test_of_a_few_seconds_says_nothing_about_cooling() {
        let test = |day, seconds: Value, max| {
            entry(day, "stress", json!({"seconds": seconds, "max_temp_c": max, "throttle_events": 9}))
        };
        let full = test("2026-12-09", json!(30), 95);
        let short = test("2026-12-10", json!(5), 70);
        assert_eq!(line(&sample(), &[full, short.clone()], "cooling").value, "95°C");
        assert_eq!(line(&sample(), &[short], "cooling").level, Level::NotChecked);
        assert_eq!(line(&sample(), &[test("2026-12-10", json!(19), 70)], "cooling").level, Level::NotChecked);
        assert_eq!(line(&sample(), &[test("2026-12-10", json!(20), 70)], "cooling").level, Level::Good);
        // The older tool did not always store it.
        assert_eq!(line(&sample(), &[test("2026-12-10", json!(null), 70)], "cooling").level, Level::Good);
    }

    #[test]
    fn without_a_test_it_offers_one() {
        let check = line(&sample(), &[], "cooling");
        assert_eq!(check.level, Level::NotChecked);
        assert_eq!((check.sentence.as_str(), check.value.as_str()), ("Needs a 30-second test", "start test"));
        assert_eq!(check.detail.actions.len(), 1);
        assert_eq!(check.detail.actions[0].kind, ActionKind::StressTest);
        let check = find(&sample(), &[], Id, "cooling").unwrap();
        assert_eq!((check.sentence.as_str(), check.value.as_str()), ("Perlu tes 30 detik", "mulai tes"));
    }

    #[test]
    fn cancelled_tests_and_tests_without_a_temperature_do_not_count() {
        let good = entry("2026-12-09", "stress", json!({"max_temp_c": 80}));
        let cancelled = entry("2026-12-10", "stress", json!({"max_temp_c": 60, "cancelled": true}));
        let blind = entry("2026-12-11", "stress", json!({"max_temp_c": null}));
        assert_eq!(line(&sample(), &[good, cancelled.clone(), blind.clone()], "cooling").value, "80°C");
        assert_eq!(line(&sample(), &[cancelled, blind], "cooling").level, Level::NotChecked);
    }

    fn idle_at(temp: f64, load: f64) -> Data {
        let mut data = sample();
        data.cpu.as_mut().unwrap().temp_idle_c = Some(temp);
        data.system.as_mut().unwrap().load = Some([load, 5.0, 5.0]);
        data
    }

    #[test]
    fn hot_while_idle_needs_a_quiet_laptop() {
        let sentence = |data: &Data| line(data, &[], "cooling").sentence;
        assert_eq!(sentence(&idle_at(70.0, 0.9)), "Runs hot even when idle");
        assert_eq!(sentence(&idle_at(69.9, 0.9)), "Needs a 30-second test");
        assert_eq!(sentence(&idle_at(70.0, 1.0)), "Needs a 30-second test");
        let mut unknown_load = idle_at(80.0, 0.1);
        unknown_load.system = None;
        assert_eq!(sentence(&unknown_load), "Needs a 30-second test");
    }

    #[test]
    fn the_detail_page_tells_both_problems() {
        let stress = json!({"max_temp_c": 95, "throttle_events": 10, "avg_w": 45});
        let check = line(&idle_at(75.0, 0.1), &[entry("2026-12-09", "stress", stress)], "cooling");
        assert_eq!((check.sentence.as_str(), check.value.as_str()), ("Gets hot under heavy work", "95°C"));
        assert!(check.detail.text.contains("95°C") && check.detail.text.contains("75°C"));
        // A good test does not take back that it is hot while idle.
        let cool = [entry("2026-12-09", "stress", json!({"max_temp_c": 80}))];
        let check = line(&idle_at(75.0, 0.1), &cool, "cooling");
        assert_eq!((check.level, check.value.as_str(), check.meter), (Level::Attention, "75°C", Some(0.75)));
    }

    #[test]
    fn no_sensor_means_no_line() {
        let mut data = sample();
        let cpu = data.cpu.as_mut().unwrap();
        (cpu.temp_c, cpu.temp_idle_c) = (None, None);
        assert_eq!(find(&data, &[], Id, "cooling"), None);
    }

    #[test]
    fn measurements_show_what_was_known() {
        let check = after_test(json!({"max_temp_c": 95, "start_mhz": 4100, "avg_mhz_late": 3400,
            "throttle_events": 9, "avg_w": 47.4}));
        let speed = measured(&check, "CPU speed under load").unwrap();
        assert_eq!((speed.value.as_str(), speed.note.as_str()), ("3,400 MHz", "started at 4,100 MHz"));
        assert!(speed.hot);
        assert_eq!(measured(&check, "Last tested").unwrap().value, "9 Dec");
        assert_eq!(check.detail.temperature_limit, Some(90.0));
        let check = after_test(json!({"max_temp_c": 95}));
        assert_eq!(measured(&check, "CPU speed under load"), None);
        assert_eq!(measured(&check, "Power under load"), None);
    }

    #[test]
    fn balanced_is_only_offered_when_it_is_cooler() {
        let first = |profile: Option<&str>, tool| {
            let mut data = idle_at(80.0, 0.1);
            let power = data.power.as_mut().unwrap();
            (power.profile, power.tool) = (profile.map(str::to_string), tool);
            line(&data, &[], "cooling").detail.actions[0].label.clone()
        };
        let tool = Some(ProfileTool::Powerprofilesctl);
        assert_eq!(first(Some("performance"), tool), "Use the Balanced power profile");
        assert_eq!(first(Some("performance"), None), "Clean the dust from the fans");
        assert_eq!(first(Some("Balanced"), tool), "Clean the dust from the fans");
        assert_eq!(first(Some("power-saver"), tool), "Clean the dust from the fans");
    }
}
