//! Power profile, the ASUS service that can override it, and the graphics mode.

use super::{
    Action, Change, Check, Finding, Input, Level, Measurement, Setting, Step, applies_now, asks_password,
    reasons,
};
use crate::lang::Lang;
use crate::model::{Data, Gpu, Power, ProfileTool};

/// asusd has its own table of how hard the CPU works in each profile. This maps the two calm
/// profiles to calm settings again. asusd rewrites the file when it stops, so it has to stop first.
///
/// All in one root shell: asusd starts again whatever happened before, without asking for the
/// password a second time while it is stopped. The exit code still tells when a step failed.
const EPP_FIX: &str = "sudo sh -c 'systemctl stop asusd && sed -i \
    -e \"s/profile_quiet_epp: Performance/profile_quiet_epp: BalancePower/\" \
    -e \"s/profile_balanced_epp: Performance/profile_balanced_epp: BalancePerformance/\" \
    /etc/asusd/asusd.ron; result=$?; systemctl start asusd && exit $result'";

#[derive(Debug, Clone, Copy, PartialEq)]
enum Profile {
    Performance,
    Balanced,
    /// "Battery" in system76-power, "power-saver" in powerprofilesctl.
    Saver,
    Other,
}

fn named(profile: &str) -> Profile {
    match profile.to_lowercase().as_str() {
        "performance" => Profile::Performance,
        "balanced" => Profile::Balanced,
        "battery" | "power-saver" => Profile::Saver,
        _ => Profile::Other,
    }
}

fn current(power: &Power) -> Option<Profile> {
    power.profile.as_deref().map(named)
}

/// Whether the CPU is slower on purpose in the profile with this name.
pub(super) fn saves_power(profile: &str) -> bool {
    named(profile) == Profile::Saver
}

fn command(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| w.to_string()).collect()
}

/// The names of the profiles for setting them. `None` for a profile the tool doesn't know.
fn name_for(tool: ProfileTool, profile: Profile) -> Option<&'static str> {
    match (profile, tool) {
        (Profile::Performance, _) => Some("performance"),
        (Profile::Balanced, _) => Some("balanced"),
        (Profile::Saver, ProfileTool::System76Power) => Some("battery"),
        (Profile::Saver, ProfileTool::Powerprofilesctl) => Some("power-saver"),
        (Profile::Other, _) => None,
    }
}

fn set_profile(tool: ProfileTool, name: &str) -> Vec<String> {
    match tool {
        ProfileTool::System76Power => command(&["system76-power", "profile", name]),
        ProfileTool::Powerprofilesctl => command(&["powerprofilesctl", "set", name]),
    }
}

/// asusd's choice for the charger. It also switches to this profile at once, whether or not the
/// charger is plugged in.
fn set_on_charger(profile: &str) -> Vec<String> {
    command(&["asusctl", "profile", "set", "-a", profile])
}

/// A profile as asusctl lists it. Its settings file and the kernel know some more, which not every
/// version of asusctl accepts.
fn asus_name(profile: Option<&str>) -> Option<&'static str> {
    let names = ["Quiet", "Balanced", "Performance"];
    names.into_iter().find(|name| profile.is_some_and(|p| p.eq_ignore_ascii_case(name)))
}

/// Switch to Balanced, if this laptop has a tool for it.
fn use_balanced(power: &Power, lang: Lang) -> Option<Action> {
    let label = lang.t("Use the Balanced power profile", "Pakai profil daya Balanced");
    power.tool.map(|_| applies_now(label, Setting::BalancedProfile, lang))
}

/// asusd's choice for the charger.
fn on_charger(power: &Power) -> Option<&'static str> {
    asus_name(power.asusd.as_ref()?.on_ac.as_deref())
}

pub(super) fn to_balanced(power: &Power, lang: Lang) -> Option<Change> {
    let tool = power.tool?;
    let current = current(power);
    let earlier = capitalised(power.profile.as_deref().unwrap_or_default());
    let is_balanced = lang.t("The power profile is Balanced now.", "Profil daya sekarang Balanced.");
    if current == Some(Profile::Balanced) {
        return Some(Change::already(is_balanced));
    }
    let mut steps = vec![Step {
        command: set_profile(tool, "balanced"),
        back: current.and_then(|now| name_for(tool, now)).map(|name| vec![set_profile(tool, name)]),
    }];
    if tool == ProfileTool::System76Power && power.has_asusctl {
        // asusd would otherwise go back to its own choice when the charger is plugged in. It switches
        // the profile as well, so on the way back this has to be first.
        let back = on_charger(power).map(|name| vec![set_on_charger(name)]);
        steps.push(Step { command: set_on_charger("Balanced"), back });
    }
    let done = if earlier.is_empty() {
        is_balanced.to_string()
    } else {
        lang.t(
            format!("The power profile changed from {earlier} to Balanced."),
            format!("Profil daya berubah dari {earlier} ke Balanced."),
        )
    };
    let undone = lang
        .t(format!("The power profile is {earlier} again."), format!("Profil daya kembali ke {earlier}."));
    Some(Change { steps, done, undone })
}

/// Let asusd choose Balanced on the charger.
pub(super) fn to_balanced_on_charger(power: &Power, lang: Lang) -> Change {
    let earlier = on_charger(power);
    if earlier == Some("Balanced") {
        return Change::already(lang.t(
            "The laptop uses Balanced on the charger now.",
            "Saat dicas, laptop sekarang memakai Balanced.",
        ));
    }
    // The profile in use has to come back too. With asusctl, because system76-power does nothing when
    // it is told to use the profile that it set last.
    let back = earlier
        .zip(asus_name(power.platform_profile.as_deref()))
        .map(|(earlier, now)| vec![set_on_charger(earlier), command(&["asusctl", "profile", "set", now])]);
    let earlier = earlier.unwrap_or("Performance");
    Change {
        steps: vec![Step { command: set_on_charger("Balanced"), back }],
        done: lang.t(
            format!("The laptop uses Balanced on the charger now, not {earlier}."),
            format!("Saat dicas, laptop sekarang memakai Balanced, bukan {earlier}."),
        ),
        undone: lang.t(
            format!("The laptop uses {earlier} on the charger again."),
            format!("Saat dicas, laptop kembali memakai {earlier}."),
        ),
    }
}

/// Balanced as a way to less heat. Coming from a power saving profile it would do the opposite.
pub(super) fn cooler_profile(power: &Power, lang: Lang) -> Option<Action> {
    match current(power) {
        Some(Profile::Balanced | Profile::Saver) => None,
        _ => use_balanced(power, lang),
    }
}

/// Balanced as a way out of a power saving profile, where a load test says nothing.
pub(super) fn faster_profile(power: &Power, lang: Lang) -> Option<Action> {
    match current(power) {
        Some(Profile::Saver) => use_balanced(power, lang),
        _ => None,
    }
}

fn capitalised(name: &str) -> String {
    let mut chars = name.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

pub(super) fn profile(input: &Input) -> Option<Check> {
    let lang = input.lang;
    let power = input.data.power.as_ref()?;
    let current = current(power)?;
    let value = capitalised(power.profile.as_deref()?);
    let (sentence, text) = words(current, lang);
    let fast = current == Profile::Performance;
    let level = if fast { Level::Suggestion } else { Level::Good };
    let name = lang.t("Power profile", "Profil daya");
    let mut check = Check::new("power-profile", level, name, sentence, &value);
    check.detail.text = text.to_string();
    if fast {
        check.only("performance", Vec::new());
        check.detail.actions.extend(use_balanced(power, lang));
    }
    check.detail.measurements = vec![Measurement::new(lang.t("Profile", "Profil"), value, "").hot(fast)];
    check.detail.measurements.extend(cpu_settings(input.data, lang));
    check.detail.measurements.extend(input.data.gpu.as_ref().and_then(|g| awake_gpu(g, lang)));
    Some(check)
}

/// Sentence and explanation of a profile.
fn words(profile: Profile, lang: Lang) -> (&'static str, &'static str) {
    match profile {
        Profile::Performance => (
            lang.t("Makes the laptop hot and loud", "Bikin lebih panas dan bising"),
            lang.t(
                "This profile keeps the CPU fast all the time, so the laptop gets warmer and louder even \
                 with light work. Balanced still speeds up when it is needed.",
                "Profil ini membuat CPU selalu kencang, jadi laptop lebih panas dan bising walau \
                 kerjaannya ringan. Balanced tetap bisa kencang saat dibutuhkan.",
            ),
        ),
        Profile::Balanced => (
            lang.t("Right for everyday use", "Pas untuk sehari-hari"),
            lang.t(
                "The CPU speeds up when there is work and rests when there is none.",
                "CPU jadi kencang saat ada kerjaan, dan istirahat saat tidak ada.",
            ),
        ),
        Profile::Saver => (
            lang.t("Saves power, runs slower", "Hemat daya, sedikit lambat"),
            lang.t(
                "The CPU is held back, so a charge lasts longer. Balanced is faster for heavy work.",
                "CPU ditahan pelan supaya baterai lebih awet. Untuk kerja berat, Balanced lebih kencang.",
            ),
        ),
        Profile::Other => (
            lang.t("Not set to Performance", "Bukan mode Performance"),
            lang.t(
                "sehatop doesn't know this profile, so it can't tell what it does.",
                "sehatop tidak mengenal profil ini, jadi tidak bisa menjelaskan efeknya.",
            ),
        ),
    }
}

/// The two kernel settings behind the profile, for those who want to look them up.
fn cpu_settings(data: &Data, lang: Lang) -> Vec<Measurement> {
    let Some(cpu) = &data.cpu else { return Vec::new() };
    let settings = [
        (lang.t("CPU preference (EPP)", "Preferensi CPU (EPP)"), &cpu.epp),
        (lang.t("CPU governor", "Governor CPU"), &cpu.governor),
    ];
    settings
        .into_iter()
        .filter_map(|(name, value)| Some(Measurement::new(name, value.as_ref()?, "")))
        .collect()
}

/// `None` while the GPU sleeps, which costs next to nothing.
fn awake_gpu(gpu: &Gpu, lang: Lang) -> Option<Measurement> {
    if !gpu.present || gpu.runtime_status.as_deref() != Some("active") {
        return None;
    }
    let mut value = lang.t("awake", "menyala").to_string();
    if let Some(watts) = gpu.power_w {
        value += &format!(", {} W", lang.num(watts, 0));
    }
    if !gpu.compute_apps.is_empty() {
        let apps = gpu.compute_apps.join(", ");
        value += &lang.t(format!(", used by {apps}"), format!(", dipakai {apps}"));
    }
    Some(Measurement::new("NVIDIA GPU", value, ""))
}

pub(super) fn asus(input: &Input) -> Option<Check> {
    let lang = input.lang;
    let power = input.data.power.as_ref()?;
    let asusd = power.asusd.as_ref()?;
    let never_calm = asusd.epp_balanced.as_deref() == Some("Performance");
    let fast_on_charger = asusd.on_ac.as_deref() == Some("Performance");
    let switches_back = fast_on_charger && current(power) != Some(Profile::Performance);
    let mut findings = Vec::new();
    let mut add = |reason, sentence: &str| {
        findings.push(Finding::new(reason, Level::Suggestion, sentence, "Performance"));
    };
    if never_calm {
        add("balanced-not-calm", lang.t("Balanced does not save power", "Balanced tidak hemat daya"));
    }
    if switches_back {
        add("back-to-performance", lang.t("Goes to Performance on charger", "Jadi Performance saat dicas"));
    }
    let name = lang.t("ASUS profile", "Profil ASUS");
    // While Performance is in use there is nothing to go back to, but the setting is still the same.
    let not_ruled_out = reasons([("back-to-performance", fast_on_charger)]);
    let Some(mut check) = Check::found("asus-power", name, findings) else {
        return Some(Check { not_ruled_out, ..Check::fine("asus-power") });
    };
    check.not_ruled_out = not_ruled_out;
    let mut parts = Vec::new();
    if never_calm {
        parts.push(lang.t(
            "The ASUS service (asusd) is set to run the CPU at full speed in the Balanced profile too, so \
             that profile doesn't make the laptop cooler or quieter.",
            "Layanan ASUS (asusd) diatur supaya CPU tetap kencang di profil Balanced, jadi profil itu tidak \
             membuat laptop lebih adem atau lebih senyap.",
        ));
        check.detail.actions.push(Action::terminal(
            lang.t("Put back the normal setting", "Kembalikan ke setelan normal"),
            asks_password(lang),
            EPP_FIX,
            lang.t(
                "Stops the ASUS service, corrects its settings file, and starts it again.",
                "Menghentikan layanan ASUS, membetulkan file setelannya, lalu menjalankannya lagi.",
            ),
        ));
    }
    if switches_back {
        parts.push(lang.t(
            "The ASUS service (asusd) is set to use Performance when the charger is plugged in, whatever \
             you chose before.",
            "Layanan ASUS (asusd) diatur memakai Performance saat charger dicolok, apa pun pilihanmu \
             sebelumnya.",
        ));
        if power.has_asusctl {
            let label = lang.t("Use Balanced on the charger", "Pakai Balanced saat dicas");
            check.detail.actions.push(applies_now(label, Setting::BalancedOnCharger, lang));
        }
    }
    check.detail.text = parts.join(" ");
    let settings = [
        (lang.t("On the charger", "Saat dicas"), &asusd.on_ac, switches_back),
        (lang.t("On battery", "Saat pakai baterai"), &asusd.on_battery, false),
        (lang.t("CPU in Balanced", "CPU di Balanced"), &asusd.epp_balanced, never_calm),
        (lang.t("CPU in Quiet", "CPU di Quiet"), &asusd.epp_quiet, false),
    ];
    check.detail.measurements = settings
        .into_iter()
        .filter_map(|(name, value, hot)| Some(Measurement::new(name, value.as_ref()?, "").hot(hot)))
        .collect();
    Some(check)
}

pub(super) fn graphics(input: &Input) -> Option<Check> {
    let lang = input.lang;
    let mode = input.data.power.as_ref()?.graphics.as_deref()?;
    if !mode.eq_ignore_ascii_case("nvidia") {
        return Some(Check::fine("graphics"));
    }
    let name = lang.t("Graphics", "Grafis");
    let sentence = lang.t("NVIDIA GPU is always on", "GPU NVIDIA selalu menyala");
    let mut check = Check::new("graphics", Level::Suggestion, name, sentence, "NVIDIA");
    check.only("always-on", Vec::new());
    check.detail.text = lang
        .t(
            "In this mode the NVIDIA GPU never sleeps, which makes heat and uses more power. Hybrid wakes \
             it up only when a program asks for it.",
            "Di mode ini GPU NVIDIA tidak pernah tidur, jadi laptop lebih panas dan lebih boros daya. \
             Hybrid menyalakannya hanya saat ada program yang butuh.",
        )
        .to_string();
    check.detail.actions.push(Action::terminal(
        lang.t("Switch to hybrid graphics", "Pindah ke grafis hybrid"),
        lang.t("after a restart", "setelah restart"),
        "system76-power graphics hybrid",
        lang.t(
            "Changes the graphics mode. It takes effect after a restart.",
            "Mengubah mode grafis. Baru berlaku setelah laptop di-restart.",
        ),
    ));
    check.detail.measurements.extend(input.data.gpu.as_ref().and_then(|g| awake_gpu(g, lang)));
    Some(check)
}

#[cfg(test)]
mod tests {
    use super::super::ActionKind;
    use super::super::testing::{find, line, measured, terminal};
    use super::*;
    use crate::lang::Lang::{En, Id};
    use crate::model::sample;

    fn with(edit: impl Fn(&mut Power)) -> Data {
        let mut data = sample();
        edit(data.power.as_mut().unwrap());
        data
    }

    #[test]
    fn profiles_of_both_tools() {
        let result = |profile: &str| {
            let check = line(&with(|p| p.profile = Some(profile.to_string())), &[], "power-profile");
            (check.level, check.sentence, check.value)
        };
        let hot =
            |value: &str| (Level::Suggestion, "Makes the laptop hot and loud".to_string(), value.to_string());
        assert_eq!(result("Performance"), hot("Performance"));
        assert_eq!(result("performance"), hot("Performance"));
        let good = |sentence: &str, value: &str| (Level::Good, sentence.to_string(), value.to_string());
        assert_eq!(result("balanced"), good("Right for everyday use", "Balanced"));
        assert_eq!(result("Battery"), good("Saves power, runs slower", "Battery"));
        assert_eq!(result("power-saver"), good("Saves power, runs slower", "Power-saver"));
        // Nothing is claimed about a profile nobody has heard of.
        assert_eq!(result("turbo"), good("Not set to Performance", "Turbo"));
        assert_eq!(find(&with(|p| p.profile = None), &[], En, "power-profile"), None);
    }

    fn applied(action: Action, data: &Data) -> Option<Change> {
        let ActionKind::Apply(setting) = action.kind else { panic!("not applied at once: {action:?}") };
        super::super::change(setting, data.power.as_ref()?, data.battery.as_ref()?, En)
    }

    /// What the only action of this line changes.
    fn change(data: &Data, id: &str) -> Option<Change> {
        applied(line(data, &[], id).detail.actions.pop()?, data)
    }

    fn shown(change: &Change) -> Vec<String> {
        change.steps.iter().map(|step| step.command.join(" ")).collect()
    }

    /// The way back when the first so many steps worked.
    fn back(change: &Change, steps: usize) -> Option<(Vec<String>, String)> {
        let back = change.take_back(steps)?;
        Some((back.commands.iter().map(|command| command.join(" ")).collect(), back.done))
    }

    fn undo(change: Option<Change>) -> Option<(Vec<String>, String)> {
        change.and_then(|change| back(&change, change.steps.len()))
    }

    #[test]
    fn balanced_is_set_with_the_tool_that_is_there() {
        let commands = |tool, has_asusctl| {
            let data = with(|p| (p.tool, p.has_asusctl) = (tool, has_asusctl));
            change(&data, "power-profile").map_or(Vec::new(), |change| shown(&change))
        };
        let s76 = "system76-power profile balanced";
        let tool = Some(ProfileTool::System76Power);
        assert_eq!(commands(tool, true), [s76, "asusctl profile set -a Balanced"]);
        assert_eq!(commands(tool, false), [s76]);
        assert_eq!(commands(Some(ProfileTool::Powerprofilesctl), true), ["powerprofilesctl set balanced"]);
        assert!(commands(None, true).is_empty());
    }

    #[test]
    fn going_back_to_the_earlier_profile_leaves_nothing_changed() {
        let on_ac =
            |on_ac: Option<&str>| with(|p| p.asusd.as_mut().unwrap().on_ac = on_ac.map(str::to_string));
        let there = change(&on_ac(Some("Quiet")), "power-profile").unwrap();
        assert_eq!(there.done, "The power profile changed from Performance to Balanced.");
        // system76-power last: asusctl switches the profile too.
        let both = ["asusctl profile set -a Quiet", "system76-power profile performance"].map(String::from);
        let done = "The power profile is Performance again.".to_string();
        assert_eq!(back(&there, 2), Some((both.to_vec(), done.clone())));
        // Only what was changed: asusctl failed, and it would fail again.
        assert_eq!(back(&there, 1), Some((vec![both[1].clone()], done.clone())));
        assert_eq!(back(&there, 0), None);
        // Without asusd's earlier choice, or with one that asusctl may not take, there is no way back.
        for unknown in [None, Some("LowPower")] {
            let there = change(&on_ac(unknown), "power-profile").unwrap();
            assert_eq!(back(&there, 2), None, "{unknown:?}");
            assert!(back(&there, 1).is_some(), "{unknown:?}");
        }
        assert_eq!(undo(change(&with(|p| p.asusd = None), "power-profile")), None);
        // Where asusd isn't touched its choice doesn't matter.
        let only = |tool| {
            let data = with(|p| (p.tool, p.asusd, p.has_asusctl) = (Some(tool), None, false));
            undo(change(&data, "power-profile"))
        };
        let back = |command: &str| Some((vec![command.to_string()], done.clone()));
        assert_eq!(only(ProfileTool::System76Power), back("system76-power profile performance"));
        assert_eq!(only(ProfileTool::Powerprofilesctl), back("powerprofilesctl set performance"));
    }

    #[test]
    fn what_somebody_has_set_already_is_left_alone() {
        let data = with(|p| {
            p.profile = Some("balanced".into());
            p.asusd.as_mut().unwrap().on_ac = Some("Balanced".into());
        });
        for (setting, done) in [
            (Setting::BalancedProfile, "The power profile is Balanced now."),
            (Setting::BalancedOnCharger, "The laptop uses Balanced on the charger now."),
        ] {
            let (power, battery) = (data.power.as_ref().unwrap(), data.battery.as_ref().unwrap());
            let change = super::super::change(setting, power, battery, En).unwrap();
            assert_eq!((shown(&change), &*change.done, undo(Some(change.clone()))), (vec![], done, None));
        }
    }

    #[test]
    fn a_profile_nobody_knows_is_not_put_back() {
        let cooler = |profile: Option<&str>| {
            let data = with(|p| {
                (p.profile, p.tool) = (profile.map(str::to_string), Some(ProfileTool::Powerprofilesctl));
            });
            let change = applied(cooler_profile(data.power.as_ref().unwrap(), En)?, &data)?;
            Some((change.done.clone(), undo(Some(change))))
        };
        let done = "The power profile changed from Turbo to Balanced.".to_string();
        assert_eq!(cooler(Some("turbo")), Some((done, None)));
        assert_eq!(cooler(None), Some(("The power profile is Balanced now.".into(), None)));
        assert_eq!(cooler(Some("balanced")), None);
    }

    #[test]
    fn a_load_test_needs_more_than_a_power_saving_profile() {
        let faster = |profile: &str| {
            let data = with(|p| (p.profile, p.has_asusctl) = (Some(profile.to_string()), false));
            undo(applied(faster_profile(data.power.as_ref().unwrap(), En)?, &data))
        };
        let back = vec!["system76-power profile battery".to_string()];
        assert_eq!(faster("Battery"), Some((back, "The power profile is Battery again.".into())));
        for fast_enough in ["balanced", "performance", "turbo"] {
            assert_eq!(faster(fast_enough), None);
        }
    }

    #[test]
    fn an_awake_gpu_is_listed_with_its_programs() {
        let check = line(&sample(), &[], "power-profile");
        assert_eq!(measured(&check, "NVIDIA GPU").unwrap().value, "awake, 8 W, used by voxtype");
        let mut data = sample();
        data.gpu.as_mut().unwrap().runtime_status = Some("suspended".into());
        assert_eq!(measured(&line(&data, &[], "power-profile"), "NVIDIA GPU"), None);
    }

    #[test]
    fn asusd_that_overrides_the_profile() {
        assert_eq!(find(&sample(), &[], En, "asus-power"), None);
        assert_eq!(find(&with(|p| p.asusd = None), &[], En, "asus-power"), None);
        let epp = with(|p| p.asusd.as_mut().unwrap().epp_balanced = Some("Performance".into()));
        let check = line(&epp, &[], "asus-power");
        assert_eq!(check.sentence, "Balanced does not save power");
        let command = terminal(&check).unwrap();
        assert!(
            command.contains("s/profile_balanced_epp: Performance/profile_balanced_epp: BalancePerformance/")
        );
        assert_eq!(find(&epp, &[], Id, "asus-power").unwrap().sentence, "Balanced tidak hemat daya");
    }

    /// Runs the command with stand-ins for every program in it, so nothing real is touched.
    #[test]
    fn the_asus_service_always_starts_again() {
        let run = |broken: &str| {
            let stand_ins = r#"
                sudo() { "$@"; }
                sh() { eval "$2"; }
                systemctl() { echo "$1"; [ "$1" != "$BROKEN" ]; }
                sed() { echo sed; [ sed != "$BROKEN" ]; }
            "#;
            let mut shell = std::process::Command::new("/bin/sh");
            shell.args(["-c", &format!("{stand_ins}\n{EPP_FIX}")]);
            let output = shell.env("PATH", "/nowhere").env("BROKEN", broken).output().unwrap();
            let steps = String::from_utf8(output.stdout).unwrap();
            (steps.split_whitespace().collect::<Vec<_>>().join(" "), output.status.success())
        };
        assert_eq!(run("nothing"), ("stop sed start".to_string(), true));
        assert_eq!(run("sed"), ("stop sed start".to_string(), false));
        assert_eq!(run("start"), ("stop sed start".to_string(), false));
        // Not stopped, so the file must stay as it is: asusd would write over it.
        assert_eq!(run("stop"), ("stop start".to_string(), false));
    }

    #[test]
    fn going_back_to_performance_only_matters_on_another_profile() {
        let on_ac = |profile: &str, has_asusctl| {
            with(|p| {
                p.asusd.as_mut().unwrap().on_ac = Some("Performance".into());
                p.platform_profile = Some(profile.to_lowercase());
                (p.profile, p.has_asusctl) = (Some(profile.to_string()), has_asusctl);
            })
        };
        assert_eq!(find(&on_ac("performance", true), &[], En, "asus-power"), None);
        let check = line(&on_ac("Balanced", true), &[], "asus-power");
        assert_eq!(check.sentence, "Goes to Performance on charger");
        let there = change(&on_ac("Balanced", true), "asus-power").unwrap();
        assert_eq!(shown(&there), ["asusctl profile set -a Balanced"]);
        // asusctl switches the profile in use as well, so that one has to come back too.
        let back = ["asusctl profile set -a Performance", "asusctl profile set Balanced"].map(String::from);
        let done = "The laptop uses Performance on the charger again.".to_string();
        assert_eq!(undo(Some(there)), Some((back.to_vec(), done)));
        assert_eq!(undo(change(&on_ac("custom", true), "asus-power")), None);
        assert!(line(&on_ac("Balanced", false), &[], "asus-power").detail.actions.is_empty());
    }

    #[test]
    fn graphics_line_only_in_nvidia_mode() {
        let check = line(&with(|p| p.graphics = Some("nvidia".into())), &[], "graphics");
        assert_eq!(terminal(&check), Some("system76-power graphics hybrid"));
        for mode in [Some("hybrid"), Some("integrated"), None] {
            let data = with(|p| p.graphics = mode.map(str::to_string));
            assert_eq!(find(&data, &[], En, "graphics"), None);
        }
    }
}
