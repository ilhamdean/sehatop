//! Does the laptop get rid of its heat? Judged from the last load test, from how long heat slowed
//! the CPU down in everyday use, and from the temperature while there is nothing to do.

use serde_json::Value;

use super::{
    Action, ActionKind, Check, Finding, Input, Level, Measurement, degrees, filled, guides, power, reasons,
};
use crate::bench::StressResult;
use crate::history::{self, Entry};
use crate::lang::Lang;
use crate::model::Cpu;

/// CPUs start to protect themselves between 95 and 105°C. From 90°C on there is no room left for
/// a warm day or a bit more dust.
pub(crate) const HOT: f64 = 90.0;
/// A laptop that does nothing sits far below this, so the heat isn't getting out.
const HOT_IDLE: f64 = 70.0;
/// Below this load average not even one core is busy all the time.
const IDLE_LOAD: f64 = 1.0;
/// Every CPU drops a little once all cores are warm. A tenth is more than that, and noticeable.
const SLOWER: f64 = 0.9;
/// Cooling that can't take away 60 W is weak for a laptop with fans. Above that it is the power
/// that is high. Only for tests of the older tool, which did not store the speed at the start.
const WEAK_BELOW_WATTS: f64 = 60.0;
/// Below this share of its guaranteed speed something holds the CPU back. A thin laptop with a low
/// power limit runs below that speed too, but not nearly so far. A bit more than half, because
/// 1,600 MHz is a common guaranteed speed, and 800 MHz a common one to get stuck at.
const FAR_BELOW_BASE: f64 = 0.55;
/// The same as a share of the highest speed, for CPUs that don't tell the guaranteed one, such as
/// AMD's. In most laptops that is 40 to 70% of the highest, so this is around half of it.
const FAR_BELOW_TOP: f64 = 0.25;
/// Minutes that heat slowed the CPU down since the start. One long build or a few load tests stay
/// below this, and they say little about everyday use.
const OFTEN_MINUTES: f64 = 10.0;
/// The same as a share of the time awake: 5 minutes in a day of 8 hours. Nobody notices less, and a
/// laptop that has been on for weeks is not judged by a single hot afternoon.
const OFTEN_SHARE: f64 = 0.01;
/// Minutes awake, about 17 hours, after which heat that comes often enough has also lasted the
/// `OFTEN_MINUTES`. Before that, a count that is still low says nothing: it began at the last start.
const LONG_ENOUGH: f64 = OFTEN_MINUTES / OFTEN_SHARE;
/// Points of that share. Some weeks bring more heavy work than others, but this is three quarters of
/// an hour more in a day of 8 hours.
const MUCH_MORE: f64 = 10.0;
/// A warmer room alone moves the temperature by a degree or two.
const HOTTER: f64 = 3.0;
/// Two tests of the same laptop differ by about a tenth in speed. A loss of a fifth is more than a
/// warmer room or a fuller battery.
const MUCH_SLOWER: f64 = 0.8;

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
    /// Far too slow, and not because of heat.
    HeldBack,
    /// The same on battery or in a power saving profile, where it is meant to be slow. It makes too
    /// little heat then to say anything about the cooling.
    SlowOnPurpose,
}

/// The load test stores the speed at the start as `null` when it has none to trust: the CPU was hot
/// or braking before the first good reading, or the laptop doesn't report a speed. The next test
/// would be no different. The older tool left it out altogether.
fn no_start_to_trust(test: &Entry) -> bool {
    test.data.get("start_mhz").is_some_and(Value::is_null)
}

/// The speed under load and the one it should at least reach, when it is far too slow. `None` too
/// for tests of older versions, which did not store what the CPU can do.
fn far_below(test: &Entry) -> Option<(f64, f64)> {
    let known = |key| test.num(key).filter(|mhz| *mhz > 0.0);
    let (expected, limit) = match known("base_mhz") {
        Some(base) => (base, base * FAR_BELOW_BASE),
        None => known("top_mhz").map(|top| (top * FAR_BELOW_TOP, top * FAR_BELOW_TOP))?,
    };
    known("avg_mhz_late").filter(|speed| *speed < limit).map(|speed| (speed, expected))
}

/// Whether heat is the reason for a speed that is far too low. `None` when nothing tells.
fn slow_by_heat(test: &Entry, max: f64) -> Option<bool> {
    match (test.num("throttle_events"), test.num("throttle_ms")) {
        // Events that took no time came far below the temperature limit; see `throttled_ms`.
        (Some(0.0), _) | (_, Some(0.0)) => Some(false),
        (Some(_), _) => Some(true),
        // Without a counter, as on AMD, only the temperature is left.
        (None, _) if max >= HOT => Some(true),
        // Hot before the test, and cooler in it: that may still have been the end of the braking.
        (None, _) => test.num("start_temp_c").is_none_or(|start| start < HOT).then_some(false),
    }
}

fn on_battery(test: &Entry) -> bool {
    test.data.get("on_ac").and_then(Value::as_bool) == Some(false)
}

fn in_saving_profile(test: &Entry) -> bool {
    test.data.get("profile").and_then(Value::as_str).is_some_and(power::saves_power)
}

fn judge(test: &Entry, max: f64) -> Verdict {
    if far_below(test).is_none() {
        return judge_heat(test, max);
    }
    match slow_by_heat(test, max) {
        // At any temperature: some laptops begin to brake long before 90°C, and this one crawls.
        Some(true) => Verdict::SlowedByHeat,
        Some(false) if on_battery(test) || in_saving_profile(test) => Verdict::SlowOnPurpose,
        Some(false) => Verdict::HeldBack,
        None => Verdict::SpeedUnknown,
    }
}

/// Compares the CPU only with itself: how much of the speed at the start is left at the end.
fn judge_heat(test: &Entry, max: f64) -> Verdict {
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

/// How long heat slowed the CPU down since the start, in minutes. No test is needed to know this.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Everyday {
    slowed: f64,
    /// Without the time asleep. The counter stands still then, so counting that time would make a
    /// laptop that sleeps every night look cooler than it is.
    awake: f64,
}

impl Everyday {
    /// `None` without the counter, as on AMD.
    fn of(cpu: &Cpu) -> Option<Everyday> {
        Some(Everyday { slowed: cpu.pkg_throttle_ms? / 60_000.0, awake: cpu.awake_s? / 60.0 })
    }

    fn often(&self) -> bool {
        self.slowed >= OFTEN_MINUTES && self.slowed >= self.awake * OFTEN_SHARE
    }

    /// In percent of the time awake. Of `LONG_ENOUGH` at least, or one hot hour after a restart
    /// would look worse than weeks of the same.
    fn share(&self) -> f64 {
        self.slowed / self.awake.max(LONG_ENOUGH) * 100.0
    }
}

/// All that is known about the cooling.
struct Facts<'a> {
    /// The last load test and its highest temperature.
    test: Option<(&'a Entry, f64)>,
    verdict: Option<Verdict>,
    everyday: Option<Everyday>,
    /// Set only when that is too hot for a laptop that does nothing.
    hot_idle: Option<f64>,
}

impl Facts<'_> {
    /// The temperature before the last test, when that alone may have made its result worse. Where
    /// the speed was held back by something else it doesn't matter.
    fn started_hot(&self) -> Option<f64> {
        let (test, _) = self.test?;
        let matters = !matches!(self.verdict, Some(Verdict::HeldBack | Verdict::SlowOnPurpose));
        test.num("start_temp_c").filter(|start| matters && *start >= HOT)
    }

    /// Set only when it happens often enough to be a finding.
    fn often_slowed(&self) -> Option<Everyday> {
        self.everyday.filter(Everyday::often)
    }
}

pub(super) fn cooling(input: &Input) -> Option<Check> {
    let lang = input.lang;
    let cpu = input.data.cpu.as_ref()?;
    // Without a sensor a load test can't answer the question either.
    cpu.temp_c.or(cpu.temp_idle_c)?;
    let test = history::load_tests(input.history).pop();
    let load = input.data.system.as_ref().and_then(|s| s.load).map(|l| l[0]);
    let facts = Facts {
        test,
        verdict: test.map(|(entry, max)| judge(entry, max)),
        everyday: Everyday::of(cpu),
        hot_idle: cpu.temp_idle_c.filter(|t| *t >= HOT_IDLE && load.is_some_and(|l| l < IDLE_LOAD)),
    };
    let name = lang.t("Cooling", "Pendinginan");
    let mut check = Check::found("cooling", name, findings(&facts, lang))
        .unwrap_or_else(|| no_finding(&facts, name, lang));
    check.not_ruled_out = not_ruled_out(&facts, cpu);
    check.detail.temperature_limit = Some(HOT);
    check.detail.text = text(&facts, lang);
    check.detail.actions = actions(&facts, input);
    check.detail.measurements = measurements(&facts, cpu, input);
    Some(check)
}

/// A problem measured under full load comes first, then one from everyday use. The idle temperature is
/// last, because it changes with whatever else runs at the moment, and the sentence should not.
fn findings(facts: &Facts, lang: Lang) -> Vec<Finding> {
    let mut found = Vec::new();
    let mut add = |reason, sentence, value, meter, weight| {
        found.push(Finding { meter, weight, ..Finding::new(reason, Level::Attention, sentence, value) });
    };
    match (facts.verdict, facts.test) {
        (Some(Verdict::SlowedByHeat), Some((test, max))) => {
            let weight = [Some((max, HOTTER)), slowness(test)].into_iter().flatten().collect();
            let text = sentence(Verdict::SlowedByHeat, lang);
            add("slowed-by-heat", text, degrees(max, lang), filled(max), weight);
        }
        (Some(Verdict::HeldBack), Some((test, _))) => {
            let speed = far_below(test).map(|(speed, _)| mhz(speed, lang)).unwrap_or_default();
            let speed = lang.t(format!("only {speed}"), format!("cuma {speed}"));
            let weight = slowness(test).into_iter().collect();
            add("held-back", sentence(Verdict::HeldBack, lang), speed, None, weight);
        }
        _ => {}
    }
    if let Some(everyday) = facts.often_slowed() {
        let text = lang.t("Slowed by heat in daily use", "Sering kepanasan");
        let weight = vec![(everyday.share(), MUCH_MORE)];
        add("slowed-daily", text, slowed_for(everyday.slowed, lang), None, weight);
    }
    if let Some(idle) = facts.hot_idle {
        let text = lang.t("Runs hot even when idle", "Panas walau sedang santai");
        add("hot-when-idle", text, degrees(idle, lang), filled(idle), vec![(idle, HOTTER)]);
    }
    found
}

/// The speed under load as something that grows when it gets worse.
fn slowness(test: &Entry) -> Option<(f64, f64)> {
    let speed = test.num("avg_mhz_late").filter(|mhz| *mhz > 0.0)?;
    Some((-speed, speed / MUCH_SLOWER - speed))
}

/// The line when nothing is wrong, or nobody knows yet.
fn no_finding(facts: &Facts, name: &str, lang: Lang) -> Check {
    let line = |level, sentence, value| Check::new("cooling", level, name, sentence, value);
    match (facts.verdict, facts.test) {
        (Some(Verdict::SlowOnPurpose), _) => {
            let again = lang.t("test again", "tes ulang").to_string();
            line(Level::NotChecked, sentence(Verdict::SlowOnPurpose, lang), again)
        }
        (Some(verdict), Some((_, max))) => {
            let check = line(Level::Good, sentence(verdict, lang), degrees(max, lang));
            Check { meter: filled(max), ..check }
        }
        _ => line(
            Level::NotChecked,
            lang.t("Needs a 30-second test", "Perlu tes 30 detik"),
            lang.t("start test", "mulai tes").to_string(),
        ),
    }
}

/// The findings that may still be there although nothing shows them right now.
fn not_ruled_out(facts: &Facts, cpu: &Cpu) -> Vec<&'static str> {
    use Verdict::{Cool, HeatIsNoLimit, KeepsSpeed, SlowsToStayCool};
    // A CPU that is slow for another reason makes too little heat to tell.
    let heat_is_fine = matches!(facts.verdict, Some(Cool | SlowsToStayCool | KeepsSpeed | HeatIsNoLimit));
    // As slow as before, only this time heat may have been the reason.
    let still_slow = facts.test.is_none_or(|(test, _)| far_below(test).is_some());
    let too_early = facts.everyday.is_none_or(|everyday| everyday.awake < LONG_ENOUGH);
    // It is measured last, and a high one counts only while the laptop has nothing to do. Just below
    // the limit it is the same laptop in a cooler room.
    let idle_unclear = cpu.temp_idle_c.is_none_or(|temp| temp > HOT_IDLE - HOTTER);
    reasons([
        ("slowed-by-heat", !heat_is_fine),
        ("held-back", still_slow),
        ("slowed-daily", too_early),
        ("hot-when-idle", idle_unclear),
    ])
}

fn sentence(verdict: Verdict, lang: Lang) -> &'static str {
    match verdict {
        Verdict::Cool => lang.t("Stays cool under heavy work", "Tetap adem saat kerja berat"),
        Verdict::SlowsToStayCool => lang.t("Slows down to stay cool", "Melambat supaya tidak panas"),
        Verdict::KeepsSpeed => lang.t("Warm, but keeps its speed", "Hangat, tapi tidak melambat"),
        Verdict::HeatIsNoLimit => lang.t("Warm, but not slowed by heat", "Panas tidak membuatnya lambat"),
        Verdict::SpeedUnknown => lang.t("Hot, unclear if it gets slower", "Panas, belum tentu melambat"),
        Verdict::SlowedByHeat => lang.t("Gets hot under heavy work", "Cepat panas saat kerja berat"),
        Verdict::HeldBack => lang.t("Held back, but not by heat", "Lambat, bukan karena panas"),
        Verdict::SlowOnPurpose => lang.t("Needs a test at full speed", "Perlu tes dengan daya penuh"),
    }
}

fn text(facts: &Facts, lang: Lang) -> String {
    let mut parts = Vec::new();
    let tested = facts.verdict.zip(facts.test);
    if let Some((verdict, (entry, max))) = tested {
        parts.push(explain(entry, &degrees(max, lang), verdict, lang));
        // With no speed to compare with, that was the whole explanation.
        let start = facts.started_hot().filter(|_| verdict != Verdict::SpeedUnknown);
        parts.extend(start.map(|start| started_hot(start, lang)));
    }
    if let Some(everyday) = facts.often_slowed() {
        // Behind a test that found a problem it is one more fact, and the measurements tell how long.
        // Otherwise it is the finding.
        if matches!(facts.verdict, Some(Verdict::SlowedByHeat | Verdict::HeldBack)) {
            let too = lang.t(
                "Since the last start, heat slowed down everyday use too.",
                "Sejak menyala, pemakaian biasa pun melambat karena panas.",
            );
            parts.push(too.to_string());
        } else {
            let time = time(everyday.slowed, lang);
            let finding = lang.t(
                format!(
                    "In everyday use, heat slowed the CPU down for {time} since the laptop was started. \
                     Everything runs slower during that time. The count begins again at every restart."
                ),
                format!(
                    "Dalam pemakaian sehari-hari, CPU melambat karena panas selama {time} sejak laptop \
                     dinyalakan. Selama itu semuanya jadi lebih pelan. Hitungannya mulai lagi dari nol \
                     setiap laptop di-restart."
                ),
            );
            parts.insert(0, finding);
        }
    }
    if let Some(idle) = facts.hot_idle.map(|t| degrees(t, lang)) {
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
    // Everyday use has answered the question already.
    if facts.test.is_none() && facts.often_slowed().is_none() {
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

/// After a load test, and on the Health page for as long as that test is the last one.
pub(crate) fn started_hot(start: f64, lang: Lang) -> String {
    let start = degrees(start, lang);
    lang.t(
        format!(
            "The CPU was already at {start} before the test, so the result may look worse than it is. \
             Close heavy programs, let the laptop cool down, then test again."
        ),
        format!(
            "CPU sudah {start} sebelum tes, jadi hasilnya bisa terlihat lebih buruk dari yang \
             sebenarnya. Tutup program yang berat, tunggu laptop dingin, lalu tes lagi."
        ),
    )
}

fn explain(test: &Entry, max: &str, verdict: Verdict, lang: Lang) -> String {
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
        Verdict::HeldBack => held_back(test, lang),
        Verdict::SlowOnPurpose => slow_on_purpose(test, lang),
    }
}

/// Only root can read the exact reason, so none is named as certain.
fn held_back(test: &Entry, lang: Lang) -> String {
    let Some((speed, expected)) = far_below(test) else { return String::new() };
    let (speed, expected) = (mhz(speed, lang), mhz(expected, lang));
    lang.t(
        format!(
            "The CPU ran at only {speed} under load, although it should reach at least {expected}. Heat \
             was not the reason in this test. Something else holds it back, for example a charger that \
             is too weak."
        ),
        format!(
            "CPU cuma jalan di {speed} saat kerja berat, padahal seharusnya minimal {expected}. Di tes \
             ini penyebabnya bukan panas. Ada hal lain yang menahannya, misalnya charger yang dayanya \
             kurang."
        ),
    )
}

fn slow_on_purpose(test: &Entry, lang: Lang) -> String {
    let when = match (on_battery(test), in_saving_profile(test)) {
        (true, true) => {
            lang.t("on battery and in a power saving profile", "pakai baterai dan profil hemat daya")
        }
        (true, false) => lang.t("on battery", "pakai baterai"),
        (false, _) => lang.t("in a power saving profile", "pakai profil hemat daya"),
    };
    lang.t(
        format!(
            "The test ran {when}, where the CPU is slower on purpose. That says nothing about the \
             cooling. Plug in the charger, choose the Balanced power profile, then test again."
        ),
        format!(
            "Tesnya jalan {when}, dan di situ CPU memang sengaja dibuat lebih pelan. Jadi pendinginannya \
             belum bisa dinilai. Colok charger, pilih profil daya Balanced, lalu tes ulang."
        ),
    )
}

/// A load test in which the CPU was far too slow, and not because of heat.
pub(crate) struct SlowTest {
    pub mhz: f64,
    /// On battery or in a power saving profile.
    pub on_purpose: bool,
}

/// For the History page: such a test made too little heat to be compared with others.
pub(crate) fn slow_test(test: &Entry) -> Option<SlowTest> {
    let verdict = judge(test, test.num("max_temp_c")?);
    let (mhz, _) = far_below(test)?;
    matches!(verdict, Verdict::HeldBack | Verdict::SlowOnPurpose)
        .then_some(SlowTest { mhz, on_purpose: verdict == Verdict::SlowOnPurpose })
}

/// For the load test, which tells its result before it is in the history: the explanation of the
/// Health page when the CPU was far too slow and heat was not the reason, otherwise `None`.
pub(crate) fn too_slow(result: &StressResult, lang: Lang) -> Option<String> {
    match judge_result(result)? {
        (test, Verdict::HeldBack) => Some(held_back(&test, lang)),
        (test, Verdict::SlowOnPurpose) => Some(slow_on_purpose(&test, lang)),
        _ => None,
    }
}

/// Also for the load test: the Health page will say that heat makes this CPU slow.
pub(crate) fn slowed_by_heat(result: &StressResult) -> bool {
    judge_result(result).is_some_and(|(_, verdict)| verdict == Verdict::SlowedByHeat)
}

fn judge_result(result: &StressResult) -> Option<(Entry, Verdict)> {
    let data = serde_json::to_value(result).ok()?;
    let test = Entry { ts: String::new(), kind: "stress".into(), data, source: None };
    let verdict = judge(&test, result.max_temp_c?);
    Some((test, verdict))
}

fn actions(facts: &Facts, input: &Input) -> Vec<Action> {
    let lang = input.lang;
    let power = input.data.power.as_ref();
    let too_hot = facts.verdict == Some(Verdict::SlowedByHeat)
        || facts.often_slowed().is_some()
        || facts.hot_idle.is_some();
    let mut actions = Vec::new();
    if facts.verdict == Some(Verdict::HeldBack) {
        actions.push(guides::free_the_cpu(lang));
    }
    if too_hot {
        actions.extend(power.and_then(|p| power::cooler_profile(p, lang)));
        actions.push(guides::clean_dust(lang));
        actions.push(guides::thermal_paste(lang));
    }
    if facts.verdict == Some(Verdict::SlowOnPurpose) {
        actions.extend(power.and_then(|p| power::faster_profile(p, lang)));
    }
    // Before anything is cleaned or replaced, because the next test may find nothing.
    let place = if facts.started_hot().is_some() { 0 } else { actions.len() };
    let label = if facts.test.is_some() {
        lang.t("Test again", "Tes ulang")
    } else {
        lang.t("Start the load test", "Mulai tes beban")
    };
    let test = Action {
        label: label.to_string(),
        hint: lang.t("30 seconds", "30 detik").to_string(),
        kind: ActionKind::StressTest,
    };
    actions.insert(place, test);
    actions
}

fn measurements(facts: &Facts, cpu: &Cpu, input: &Input) -> Vec<Measurement> {
    let lang = input.lang;
    let mut all = Vec::new();
    if let Some((entry, max)) = facts.test {
        let limit = degrees(HOT, lang);
        all.push(
            Measurement::new(
                lang.t("Temperature under load", "Suhu saat kerja berat"),
                degrees(max, lang),
                lang.t(format!("should stay below {limit}"), format!("idealnya di bawah {limit}")),
            )
            .hot(max >= HOT),
        );
        all.extend(speed(entry, facts.verdict, lang));
        if let Some(watts) = entry.num("avg_w") {
            let name = lang.t("Power under load", "Daya saat kerja berat");
            all.push(Measurement::new(name, format!("{} W", lang.num(watts, 0)), ""));
        }
        // All of these are from one test. Its day stands next to the last one, if there is room.
        let day = input.day(&entry.ts);
        match all.last_mut().filter(|last| last.note.is_empty()) {
            Some(last) => last.note = lang.t(format!("tested on {day}"), format!("dites {day}")),
            None => all.push(Measurement::new(lang.t("Last tested", "Terakhir dites"), day, "")),
        }
    }
    if let Some(everyday) = facts.everyday.filter(|everyday| everyday.slowed > 0.0) {
        let awake = time(everyday.awake, lang);
        all.push(
            Measurement::new(
                lang.t("Slowed by heat", "Melambat karena panas"),
                time(everyday.slowed, lang),
                lang.t(format!("of {awake} turned on"), format!("dari {awake} menyala")),
            )
            .hot(everyday.often()),
        );
    }
    if let Some(idle) = facts.hot_idle {
        let limit = degrees(HOT_IDLE, lang);
        let note = lang.t(format!("should stay below {limit}"), format!("idealnya di bawah {limit}"));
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
    all
}

/// The speed under load, next to the one it should be compared with.
fn speed(test: &Entry, verdict: Option<Verdict>, lang: Lang) -> Option<Measurement> {
    let speed = test.num("avg_mhz_late").or(test.num("avg_mhz"))?;
    let too_slow = matches!(verdict, Some(Verdict::HeldBack | Verdict::SlowedByHeat));
    let note = match (far_below(test), test.num("start_mhz")) {
        (Some((_, expected)), _) if too_slow => {
            let expected = mhz(expected, lang);
            lang.t(format!("should be at least {expected}"), format!("seharusnya minimal {expected}"))
        }
        (_, Some(start)) => {
            let start = mhz(start, lang);
            lang.t(format!("started at {start}"), format!("awalnya {start}"))
        }
        _ => String::new(),
    };
    let name = lang.t("CPU speed under load", "Kecepatan CPU saat itu");
    Some(Measurement::new(name, mhz(speed, lang), note).hot(too_slow))
}

fn mhz(speed: f64, lang: Lang) -> String {
    format!("{} MHz", lang.num(speed, 0))
}

/// "< 1 min", "42 min", "3.4 hours" or "33 hours". Fits the last column of the Health page.
fn time(minutes: f64, lang: Lang) -> String {
    let unit = lang.t("min", "menit");
    if minutes < 1.0 {
        return format!("< 1 {unit}");
    }
    if minutes.round() < 60.0 {
        return format!("{} {unit}", lang.num(minutes, 0));
    }
    // One decimal below 10 hours, but not "2.0 hours".
    let tenths = (minutes / 6.0).round();
    let digits = usize::from(tenths < 100.0 && tenths % 10.0 != 0.0);
    let unit = lang.t(if tenths == 10.0 { "hour" } else { "hours" }, "jam");
    format!("{} {unit}", lang.num(minutes / 60.0, digits))
}

/// The same in the list, where it stands alone: "slowed 42 min", "slowed 3.4 h".
fn slowed_for(minutes: f64, lang: Lang) -> String {
    let time = time(minutes, lang);
    let (number, _) = time.split_once(' ').unwrap_or((&time, ""));
    let unit = if minutes.round() < 60.0 { lang.t("min", "mnt") } else { lang.t("h", "jam") };
    lang.t(format!("slowed {number} {unit}"), format!("lambat {number} {unit}"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::evaluate_at;
    use super::super::testing::{entry, find, gone, line, measured, now};
    use super::*;
    use crate::known::Known;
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

    /// A test of 0.4, which stores what the CPU can do. An Intel CPU with a guaranteed 2,700 MHz,
    /// plugged in, that runs at the same low speed from start to end and stays cool.
    fn stuck(changes: Value) -> Value {
        let mut test = json!({"seconds": 30, "max_temp_c": 62, "start_mhz": 400, "avg_mhz_late": 400,
            "throttle_events": 0, "throttle_ms": 0, "base_mhz": 2700, "top_mhz": 4500, "on_ac": true,
            "profile": "Balanced"});
        test.as_object_mut().unwrap().extend(changes.as_object().unwrap().clone());
        test
    }

    const HELD_BACK: (Level, &str) = (Level::Attention, "Held back, but not by heat");
    const NEEDS_POWER: (Level, &str) = (Level::NotChecked, "Needs a test at full speed");
    const COOL: (Level, &str) = (Level::Good, "Stays cool under heavy work");
    const HOT_AT_WORK: (Level, &str) = (Level::Attention, "Gets hot under heavy work");
    const DAILY: (Level, &str) = (Level::Attention, "Slowed by heat in daily use");

    #[test]
    fn a_cool_cpu_that_is_far_too_slow_is_held_back() {
        let cases = [
            (json!({}), HELD_BACK),
            // The limit is 55% of the guaranteed speed, 1,485 MHz.
            (json!({"start_mhz": 1484, "avg_mhz_late": 1484}), HELD_BACK),
            (json!({"start_mhz": 1486, "avg_mhz_late": 1486}), COOL),
            // Stuck at 800 MHz, which is exactly half.
            (json!({"base_mhz": 1600, "start_mhz": 800.4, "avg_mhz_late": 800.4}), HELD_BACK),
            // It began fast, and then something else took over.
            (json!({"start_mhz": 4000}), HELD_BACK),
            // A thin laptop at its power limit.
            (json!({"base_mhz": 1800, "start_mhz": 2600, "avg_mhz_late": 1500}), COOL),
            // No guaranteed speed, as on AMD: below a quarter of the highest one, 1,125 MHz.
            (json!({"base_mhz": null, "start_mhz": 1124, "avg_mhz_late": 1124}), HELD_BACK),
            (json!({"base_mhz": null, "start_mhz": 1125, "avg_mhz_late": 1125}), COOL),
            // Nothing to compare with, as in every test of an older version.
            (json!({"base_mhz": null, "top_mhz": null}), COOL),
            (json!({"base_mhz": 0, "top_mhz": 0}), COOL),
            (json!({"avg_mhz_late": null}), COOL),
            // A desktop has no charger, and not every laptop has a tool for the profile.
            (json!({"on_ac": null, "profile": null}), HELD_BACK),
            (json!({"profile": "Performance"}), HELD_BACK),
        ];
        for (changes, expected) in cases {
            let check = after_test(stuck(changes.clone()));
            assert_eq!((check.level, check.sentence.as_str()), expected, "{changes}");
        }
    }

    #[test]
    fn heat_must_be_ruled_out_as_the_reason() {
        let cases = [
            // Hot, but the counter says that heat did nothing.
            (json!({"max_temp_c": 92}), HELD_BACK),
            // Events that took no time came far below the limit.
            (json!({"throttle_events": 9, "start_mhz": null}), HELD_BACK),
            (
                json!({"throttle_events": 900, "throttle_ms": 9000, "start_mhz": 4000, "max_temp_c": 95}),
                HOT_AT_WORK,
            ),
            (
                json!({"throttle_events": 900, "throttle_ms": 9000, "start_mhz": null, "max_temp_c": 95}),
                HOT_AT_WORK,
            ),
            (
                json!({"throttle_events": 900, "throttle_ms": 9000, "start_mhz": 4000, "max_temp_c": 80}),
                HOT_AT_WORK,
            ),
            // The same from the start, so there is no speed to compare with.
            (json!({"throttle_events": 900, "throttle_ms": 9000, "max_temp_c": 85}), HOT_AT_WORK),
            // Far below its best speed, but not below what it should reach.
            (
                json!({"throttle_events": 900, "throttle_ms": 9000, "start_mhz": 4000, "max_temp_c": 85,
                    "avg_mhz_late": 1500}),
                (Level::Good, "Slows down to stay cool"),
            ),
            // Without a counter the temperature decides.
            (json!({"throttle_events": null, "throttle_ms": null}), HELD_BACK),
            (
                json!({"throttle_events": null, "throttle_ms": null, "max_temp_c": 90, "start_mhz": 4000}),
                HOT_AT_WORK,
            ),
            (
                json!({"throttle_events": null, "throttle_ms": null, "start_temp_c": 92}),
                (Level::Good, "Hot, unclear if it gets slower"),
            ),
        ];
        for (changes, expected) in cases {
            let check = after_test(stuck(changes.clone()));
            assert_eq!((check.level, check.sentence.as_str()), expected, "{changes}");
        }
    }

    #[test]
    fn slow_on_battery_or_to_save_power_is_no_finding() {
        for (changes, when) in [
            (json!({"on_ac": false}), "The test ran on battery, where"),
            (json!({"profile": "power-saver"}), "The test ran in a power saving profile, where"),
            (json!({"on_ac": false, "profile": "Battery"}), "ran on battery and in a power saving profile,"),
        ] {
            let check = after_test(stuck(changes.clone()));
            assert_eq!((check.level, check.sentence.as_str()), NEEDS_POWER, "{changes}");
            assert_eq!((check.value.as_str(), check.meter), ("test again", None));
            assert!(check.detail.text.contains(when), "{}", check.detail.text);
            assert_eq!(labels(&check), ["Test again"]);
            assert!(check.detail.measurements.iter().all(|m| !m.hot), "{:?}", check.detail.measurements);
        }
        // Fast enough or hot, so the test counts all the same.
        let fast = stuck(json!({"on_ac": false, "start_mhz": 3000, "avg_mhz_late": 2900}));
        assert_eq!(after_test(fast).sentence, COOL.1);
        let hot = stuck(json!({"on_ac": false, "profile": "Battery", "start_mhz": 3000, "max_temp_c": 95,
            "throttle_events": 900, "throttle_ms": 9000}));
        assert_eq!(after_test(hot).sentence, HOT_AT_WORK.1);
        // The profile is still on, so the next test would end the same way.
        let mut data = sample();
        data.power.as_mut().unwrap().profile = Some("Battery".into());
        let check =
            line(&data, &[entry("2026-12-20", "stress", stuck(json!({"profile": "Battery"})))], "cooling");
        assert_eq!(labels(&check), ["Use the Balanced power profile", "Test again"]);
    }

    fn labels(check: &Check) -> Vec<&str> {
        check.detail.actions.iter().map(|a| a.label.as_str()).collect()
    }

    #[test]
    fn a_held_back_cpu_is_explained_with_both_speeds() {
        let check = after_test(stuck(json!({})));
        assert_eq!((check.value.as_str(), check.meter), ("only 400 MHz", None));
        let text = "The CPU ran at only 400 MHz under load, although it should reach at least 2,700 MHz.";
        assert!(check.detail.text.starts_with(text), "{}", check.detail.text);
        assert_eq!(labels(&check), ["Find out what holds the CPU back", "Test again"]);
        let speed = measured(&check, "CPU speed under load").unwrap();
        assert_eq!((speed.value.as_str(), speed.note.as_str()), ("400 MHz", "should be at least 2,700 MHz"));
        assert!(speed.hot && !measured(&check, "Temperature under load").unwrap().hot);
        // Without a guaranteed speed it promises only what it judges by.
        let amd = after_test(stuck(json!({"base_mhz": null})));
        assert!(amd.detail.text.contains("at least 1,125 MHz"), "{}", amd.detail.text);
    }

    #[test]
    fn a_test_that_started_hot_is_repeated_before_anything_else() {
        let after = |start: f64, edit: Value| {
            let mut test = json!({"start_temp_c": start, "max_temp_c": 97, "start_mhz": 4000,
                "avg_mhz_late": 3000, "throttle_events": 900});
            test.as_object_mut().unwrap().extend(edit.as_object().unwrap().clone());
            after_test(test)
        };
        let warning = "already at 92°C before the test, so the result may look worse than it is.";
        let hot = after(92.0, json!({}));
        assert_eq!((hot.level, &*hot.sentence), HOT_AT_WORK);
        assert!(hot.detail.text.contains(warning), "{}", hot.detail.text);
        let first = "Use the Balanced power profile";
        let others = [first, "Clean the dust from the fans", "Replace the thermal paste"];
        assert_eq!(labels(&hot), [&["Test again"][..], &others].concat());
        let cool = after(89.0, json!({}));
        assert!(!cool.detail.text.contains("before the test"), "{}", cool.detail.text);
        assert_eq!(labels(&cool), [&others[..], &["Test again"]].concat());
        // This one says it in its own words already.
        let unclear = after(92.0, json!({"start_mhz": null, "throttle_events": null})).detail.text;
        assert!(unclear.contains("already hot at the start") && !unclear.contains("worse"), "{unclear}");
        // Not slow because of heat, so a cooler start would change nothing.
        let held_back = after_test(stuck(json!({"start_temp_c": 92})));
        assert!(!held_back.detail.text.contains("before the test"), "{}", held_back.detail.text);
        assert_eq!(labels(&held_back)[1], "Test again");
    }

    #[test]
    fn a_test_of_last_year_is_dated_with_its_year() {
        let note = |day| {
            let test = json!({"max_temp_c": 95, "avg_w": 47});
            let check = line(&sample(), &[entry(day, "stress", test)], "cooling");
            measured(&check, "Power under load").unwrap().note.clone()
        };
        assert_eq!(note("2026-12-09"), "tested on 9 Dec");
        assert_eq!(note("2025-12-09"), "tested on 9 Dec 2025");
    }

    /// The sample laptop, slowed down by heat for this long.
    fn slowed_for(minutes: f64, awake_minutes: f64) -> Data {
        let mut data = sample();
        let cpu = data.cpu.as_mut().unwrap();
        (cpu.pkg_throttle_ms, cpu.awake_s) = (Some(minutes * 60_000.0), Some(awake_minutes * 60.0));
        data
    }

    #[test]
    fn heat_in_everyday_use_needs_no_test() {
        let sentence = |data: &Data| line(data, &[], "cooling").sentence;
        let nothing = "Needs a 30-second test";
        assert_eq!(sentence(&slowed_for(10.0, 1000.0)), DAILY.1);
        assert_eq!(sentence(&slowed_for(9.9, 60.0)), nothing, "too short");
        assert_eq!(sentence(&slowed_for(10.0, 1001.0)), nothing, "too seldom");
        let check = line(&slowed_for(202.0, 2009.0), &[], "cooling");
        assert_eq!(
            (check.level, check.value.as_str(), check.meter),
            (Level::Attention, "slowed 3.4 h", None)
        );
        assert!(check.detail.text.contains("for 3.4 hours since the laptop was started"));
        assert!(!check.detail.text.contains("test"), "{}", check.detail.text);
        let actions = [
            "Use the Balanced power profile",
            "Clean the dust from the fans",
            "Replace the thermal paste",
            "Start the load test",
        ];
        assert_eq!(labels(&check), actions);
        let heat = measured(&check, "Slowed by heat").unwrap();
        assert_eq!(
            (heat.value.as_str(), heat.note.as_str(), heat.hot),
            ("3.4 hours", "of 33 hours turned on", true)
        );
        // Too little for a finding is still worth a line, and nothing at all is not.
        let check = line(&slowed_for(0.2, 2009.0), &[], "cooling");
        let heat = measured(&check, "Slowed by heat").unwrap();
        assert_eq!((heat.value.as_str(), heat.hot), ("< 1 min", false));
        assert_eq!(measured(&line(&slowed_for(0.0, 2009.0), &[], "cooling"), "Slowed by heat"), None);
        assert_eq!(measured(&line(&sample(), &[], "cooling"), "Slowed by heat"), None);
    }

    /// Every finding of a load test with and without heat in everyday use and while idle.
    #[test]
    fn one_verdict_wins_and_the_others_are_told() {
        let heat = json!({"max_temp_c": 95, "start_mhz": 4000, "avg_mhz_late": 3000, "throttle_events": 900,
            "throttle_ms": 9000});
        let warm = json!({"max_temp_c": 95, "start_mhz": 4000, "avg_mhz_late": 3900, "throttle_events": 9,
            "throttle_ms": 90});
        let limit = json!({"max_temp_c": 95, "start_mhz": 4000, "avg_mhz_late": 3000});
        let brakes = json!({"max_temp_c": 85, "start_mhz": 4000, "avg_mhz_late": 3000, "throttle_events": 900,
            "throttle_ms": 9000});
        let unknown = json!({"max_temp_c": 95, "start_mhz": null, "avg_mhz_late": 3000,
            "throttle_events": null, "throttle_ms": null});
        let cool = json!({"start_mhz": 4000, "avg_mhz_late": 4000});
        let idle = (Level::Attention, "Runs hot even when idle");
        let good = |sentence| (Level::Good, sentence);
        // The test, then the line alone, with heat in everyday use, and hot while idle.
        let cases = [
            (None, (Level::NotChecked, "Needs a 30-second test"), DAILY, idle),
            (Some(cool), COOL, DAILY, idle),
            (Some(brakes), good("Slows down to stay cool"), DAILY, idle),
            (Some(warm), good("Warm, but keeps its speed"), DAILY, idle),
            (Some(limit), good("Warm, but not slowed by heat"), DAILY, idle),
            (Some(unknown), good("Hot, unclear if it gets slower"), DAILY, idle),
            (Some(heat), HOT_AT_WORK, HOT_AT_WORK, HOT_AT_WORK),
            (Some(json!({})), HELD_BACK, HELD_BACK, HELD_BACK),
            (Some(json!({"on_ac": false})), NEEDS_POWER, DAILY, idle),
        ];
        for (changes, alone, daily, hot_idle) in cases {
            let history: Vec<Entry> =
                changes.iter().map(|c| entry("2026-12-20", "stress", stuck(c.clone()))).collect();
            let mut both = slowed_for(202.0, 2009.0);
            both.cpu.as_mut().unwrap().temp_idle_c = Some(75.0);
            for (data, expected) in [
                (sample(), alone),
                (slowed_for(9.0, 60.0), alone),
                (slowed_for(202.0, 2009.0), daily),
                (idle_at(75.0, 0.1), hot_idle),
                (both.clone(), daily),
            ] {
                let check = line(&data, &history, "cooling");
                assert_eq!((check.level, check.sentence.as_str()), expected, "{changes:?}");
                // Whichever wins, the page tells each fact once and offers the remedies once.
                let (cpu, text) = (data.cpu.as_ref().unwrap(), &check.detail.text);
                let slowed = cpu.pkg_throttle_ms == Some(202.0 * 60_000.0);
                let finding = usize::from(slowed && expected == DAILY);
                assert_eq!(text.matches("3.4 hours").count(), finding, "{text}");
                assert_eq!(text.matches("everyday use").count(), usize::from(slowed), "{text}");
                let time = measured(&check, "Slowed by heat").map(|m| m.value.as_str());
                assert_eq!(time == Some("3.4 hours"), slowed);
                let idle = cpu.temp_idle_c == Some(75.0);
                assert_eq!(text.matches("75°C").count(), usize::from(idle), "{text}");
                let labels = labels(&check);
                let hot = slowed || idle || alone == HOT_AT_WORK;
                assert_eq!(labels.contains(&"Clean the dust from the fans"), hot, "{labels:?}");
                let held_back = labels.first() == Some(&"Find out what holds the CPU back");
                assert_eq!(held_back, alone == HELD_BACK, "{labels:?}");
                assert_eq!(check.detail.actions.last().unwrap().kind, ActionKind::StressTest);
            }
        }
    }

    #[test]
    fn times_are_short_and_never_round_to_something_odd() {
        let cases = [
            (0.4, "< 1 min"),
            (1.0, "1 min"),
            (59.4, "59 min"),
            (59.6, "1 hour"),
            (66.0, "1.1 hours"),
            (120.0, "2 hours"),
            (202.0, "3.4 hours"),
            (597.5, "10 hours"),
            (2009.0, "33 hours"),
            (74_040.0, "1,234 hours"),
        ];
        for (minutes, text) in cases {
            assert_eq!(time(minutes, Lang::En), text);
        }
        assert_eq!((time(202.0, Id), time(42.0, Id)), ("3,4 jam".into(), "42 menit".into()));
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

    /// The level of the line for a user who knows about something, and what is forgotten now.
    fn seen(known: &Known, data: &Data, test: Option<Value>) -> (Level, Vec<String>) {
        let history: Vec<Entry> = test.into_iter().map(|t| entry("2026-12-20", "stress", t)).collect();
        let checks = evaluate_at(data, &history, known, Lang::En, now());
        (checks.iter().find(|c| c.id == "cooling").unwrap().level, gone(data, &history, known))
    }

    fn cool() -> Value {
        stuck(json!({"start_mhz": 4000, "avg_mhz_late": 4000}))
    }

    #[test]
    fn everyday_heat_stays_known_after_a_restart() {
        // 10% of the time, over some days.
        let known = Known::of(&[line(&slowed_for(202.0, 2009.0), &[], "cooling")]);
        let after_restart = |slowed, awake| seen(&known, &slowed_for(slowed, awake), Some(cool()));
        for (slowed, awake, level) in [
            // The count begins again, and it takes a while until it tells something.
            (0.0, 1.0, Level::Good),
            (9.9, 60.0, Level::Good),
            (0.0, 999.0, Level::Good),
            // Back again. Half of the time since the start, but that was only a short while.
            (10.0, 20.0, Level::Known),
            (180.0, 200.0, Level::Known),
            (200.0, 1000.0, Level::Known),
            // Much more than the user knows about.
            (202.0, 1000.0, Level::Attention),
        ] {
            assert_eq!(after_restart(slowed, awake), (level, vec![]), "{slowed} of {awake} minutes");
        }
        // Without a reading nobody knows either.
        assert_eq!(seen(&known, &sample(), Some(cool())), (Level::Good, vec![]));
        // It would have come back by now.
        for (slowed, awake) in [(0.0, 1000.0), (9.9, 1000.0), (19.0, 2000.0)] {
            assert_eq!(after_restart(slowed, awake).1, ["cooling/slowed-daily"], "{slowed} of {awake}");
        }
        // The line that asks for a test makes no promise about the cooling.
        let no_test = seen(&known, &slowed_for(0.0, 1000.0), None);
        assert_eq!(no_test, (Level::NotChecked, vec![]));
    }

    #[test]
    fn heat_while_idle_stays_known_until_it_is_really_gone() {
        let known = Known::of(&[line(&idle_at(75.0, 0.1), &[], "cooling")]);
        let mut pending = idle_at(75.0, 0.1);
        pending.cpu.as_mut().unwrap().temp_idle_c = None;
        assert_eq!(seen(&known, &pending, Some(cool())), (Level::Good, vec![]));
        for (temp, load, level) in [
            (75.0, 0.1, Level::Known),
            (77.9, 0.1, Level::Known),
            (78.0, 0.1, Level::Attention),
            // Too busy to tell.
            (75.0, 3.0, Level::Good),
            // A cooler room, not a better cooling.
            (67.1, 0.1, Level::Good),
        ] {
            assert_eq!(seen(&known, &idle_at(temp, load), Some(cool())), (level, vec![]), "{temp}°C");
        }
        assert_eq!(seen(&known, &idle_at(67.0, 0.1), Some(cool())).1, ["cooling/hot-when-idle"]);
        // Cool enough even with something to do.
        assert_eq!(seen(&known, &idle_at(60.0, 3.0), Some(cool())).1, ["cooling/hot-when-idle"]);
    }

    #[test]
    fn what_a_load_test_found_stays_known_until_one_finds_it_gone() {
        let hot = |max: f64| {
            json!({"seconds": 30, "max_temp_c": max, "start_mhz": 4000, "avg_mhz_late": 3000,
            "throttle_events": 900, "throttle_ms": 9000})
        };
        let on_battery = || stuck(json!({"on_ac": false}));
        let known = |test| Known::of(&[after_test(test)]);
        let check = |known: &Known, test| seen(known, &sample(), test);

        let heat = known(hot(92.0));
        assert_eq!(check(&heat, Some(hot(94.9))), (Level::Known, vec![]));
        assert_eq!(check(&heat, Some(hot(95.0))), (Level::Attention, vec![]));
        assert_eq!(check(&heat, Some(json!({"max_temp_c": 95}))), (Level::Good, vec![]), "speed unknown");
        assert_eq!(check(&heat, Some(on_battery())), (Level::NotChecked, vec![]));
        assert_eq!(check(&heat, None), (Level::NotChecked, vec![]));
        assert_eq!(check(&heat, Some(cool())).1, ["cooling/slowed-by-heat"]);
        // Slow for another reason, which is news.
        assert_eq!(check(&heat, Some(stuck(json!({})))), (Level::Attention, vec![]));

        let slow = known(stuck(json!({})));
        assert_eq!(check(&slow, Some(stuck(json!({"avg_mhz_late": 800})))), (Level::Known, vec![]));
        assert_eq!(check(&slow, Some(on_battery())), (Level::NotChecked, vec![]));
        let as_slow = stuck(json!({"start_mhz": 4000, "throttle_events": 900, "throttle_ms": 9000}));
        assert_eq!(check(&slow, Some(as_slow)), (Level::Attention, vec![]), "heat this time");
        assert_eq!(check(&slow, Some(cool())).1, ["cooling/held-back"]);
    }

    #[test]
    fn a_cpu_that_got_much_slower_is_news() {
        let known = |test: &Value| Known::of(&[after_test(test.clone())]);
        let level = |known: &Known, test: &Value| seen(known, &sample(), Some(test.clone())).0;
        let held = |speed| stuck(json!({"start_mhz": speed, "avg_mhz_late": speed}));
        // A little warmer than before, but a crawl.
        let hot = |max, speed| {
            stuck(json!({"max_temp_c": max, "start_mhz": 4000, "avg_mhz_late": speed, "throttle_events": 900,
                "throttle_ms": 9000}))
        };
        for (then, same, slower) in [
            (held(1400), held(1121), held(1120)),
            (hot(98, 3500), hot(100, 2801), hot(98, 2800)),
            (hot(98, 3500), hot(90, 3500), hot(100, 900)),
        ] {
            assert_eq!(level(&known(&then), &same), Level::Known, "{same}");
            assert_eq!(level(&known(&then), &slower), Level::Attention, "{slower}");
        }
    }

    /// The line tells the first problem that the user doesn't know about.
    #[test]
    fn a_known_problem_does_not_hide_the_others() {
        let history = [entry("2026-12-20", "stress", stuck(json!({"avg_mhz_late": 1400})))];
        let mut data = slowed_for(202.0, 2009.0);
        data.cpu.as_mut().unwrap().temp_idle_c = Some(96.0);
        let shown = |known: &[Check], data: &Data| {
            let checks = evaluate_at(data, &history, &Known::of(known), Lang::En, now());
            let check = checks.into_iter().find(|check| check.id == "cooling").unwrap();
            assert!(check.detail.title.ends_with(&check.sentence[1..]), "{}", check.detail.title);
            (check.level, check.sentence, check.value, check.detail.text)
        };
        let held_back = line(&sample(), &history, "cooling");
        let (level, sentence, value, text) = shown(std::slice::from_ref(&held_back), &data);
        assert_eq!((level, &*sentence, &*value), (DAILY.0, DAILY.1, "slowed 3.4 h"));
        assert!(text.ends_with(" You already know: held back, but not by heat."), "{text}");
        // What is known is still explained.
        assert!(text.contains("The CPU ran at only 1,400 MHz under load"), "{text}");

        let daily = line(&slowed_for(202.0, 2009.0), &[], "cooling");
        let (level, sentence, value, text) = shown(&[held_back, daily], &data);
        assert_eq!((level, &*sentence, &*value), (Level::Attention, "Runs hot even when idle", "96°C"));
        let both = "You already know: held back, but not by heat; slowed by heat in daily use.";
        assert!(text.ends_with(both), "{text}");
        // Everything on the page at once.
        let all = line(&data, &history, "cooling");
        assert_eq!(shown(&[all], &data).0, Level::Known);
    }

    /// After a restart the everyday heat needs a while to show, and the other problem is on the line
    /// until then.
    #[test]
    fn two_known_problems_take_turns_without_becoming_news() {
        let both = |slowed, awake| {
            let mut data = idle_at(75.0, 0.1);
            let cpu = data.cpu.as_mut().unwrap();
            (cpu.pkg_throttle_ms, cpu.awake_s) = (Some(slowed * 60_000.0), Some(awake * 60.0));
            data
        };
        let (idle, daily) = (both(1.0, 60.0), both(202.0, 2009.0));
        let known = Known::of(&[line(&idle, &[], "cooling"), line(&daily, &[], "cooling")]);
        for data in [idle, daily] {
            assert_eq!(seen(&known, &data, Some(cool())), (Level::Known, vec![]));
        }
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
        // The last number of the test says from which day they are, or a line of its own does.
        assert_eq!(measured(&check, "Power under load").unwrap().note, "tested on 9 Dec");
        assert_eq!(measured(&check, "Last tested"), None);
        assert_eq!(check.detail.temperature_limit, Some(90.0));
        let check = after_test(json!({"max_temp_c": 95}));
        assert_eq!(measured(&check, "CPU speed under load"), None);
        assert_eq!(measured(&check, "Power under load"), None);
        assert_eq!(measured(&check, "Last tested").unwrap().value, "9 Dec");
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
