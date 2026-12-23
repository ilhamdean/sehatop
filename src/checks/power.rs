//! Power profile, the ASUS service that can override it, and the graphics mode.

use super::{Action, ActionKind, Check, Input, Level, Measurement, asks_password};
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

fn current(power: &Power) -> Option<Profile> {
    let name = power.profile.as_deref()?.to_lowercase();
    Some(match name.as_str() {
        "performance" => Profile::Performance,
        "balanced" => Profile::Balanced,
        "battery" | "power-saver" => Profile::Saver,
        _ => Profile::Other,
    })
}

fn command(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| w.to_string()).collect()
}

fn applies_now(label: &str, commands: Vec<Vec<String>>, lang: Lang) -> Action {
    Action {
        label: label.to_string(),
        hint: lang.t("applies right away", "langsung berlaku").to_string(),
        kind: ActionKind::Apply(commands),
    }
}

/// Switch to Balanced, if this laptop has a tool for it.
fn use_balanced(power: &Power, lang: Lang) -> Option<Action> {
    let commands = match power.tool? {
        ProfileTool::System76Power => {
            let mut all = vec![command(&["system76-power", "profile", "balanced"])];
            if power.has_asusctl {
                // asusd would otherwise go back to its own choice when the charger is plugged in.
                all.push(command(&["asusctl", "profile", "set", "-a", "Balanced"]));
            }
            all
        }
        ProfileTool::Powerprofilesctl => vec![command(&["powerprofilesctl", "set", "balanced"])],
    };
    Some(applies_now(lang.t("Use the Balanced power profile", "Pakai profil daya Balanced"), commands, lang))
}

/// Balanced as a way to less heat. Coming from a power saving profile it would do the opposite.
pub(super) fn cooler_profile(power: &Power, lang: Lang) -> Option<Action> {
    match current(power) {
        Some(Profile::Balanced | Profile::Saver) => None,
        _ => use_balanced(power, lang),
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
    let switches_back =
        asusd.on_ac.as_deref() == Some("Performance") && current(power) != Some(Profile::Performance);
    if !never_calm && !switches_back {
        return None;
    }
    let sentence = if never_calm {
        lang.t("Balanced does not save power", "Balanced tidak hemat daya")
    } else {
        lang.t("Goes to Performance on charger", "Jadi Performance saat dicas")
    };
    let name = lang.t("ASUS profile", "Profil ASUS");
    let mut check = Check::new("asus-power", Level::Suggestion, name, sentence, "Performance");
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
            let commands = vec![command(&["asusctl", "profile", "set", "-a", "Balanced"])];
            check.detail.actions.push(applies_now(label, commands, lang));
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
        return None;
    }
    let name = lang.t("Graphics", "Grafis");
    let sentence = lang.t("NVIDIA GPU is always on", "GPU NVIDIA selalu menyala");
    let mut check = Check::new("graphics", Level::Suggestion, name, sentence, "NVIDIA");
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

    #[test]
    fn balanced_is_set_with_the_tool_that_is_there() {
        let commands = |tool, has_asusctl| {
            let data = with(|p| (p.tool, p.has_asusctl) = (tool, has_asusctl));
            match line(&data, &[], "power-profile").detail.actions.pop().map(|a| a.kind) {
                Some(ActionKind::Apply(commands)) => commands.iter().map(|c| c.join(" ")).collect(),
                None => Vec::new(),
                other => panic!("not applied at once: {other:?}"),
            }
        };
        let s76 = "system76-power profile balanced";
        let tool = Some(ProfileTool::System76Power);
        assert_eq!(commands(tool, true), [s76, "asusctl profile set -a Balanced"]);
        assert_eq!(commands(tool, false), [s76]);
        assert_eq!(commands(Some(ProfileTool::Powerprofilesctl), true), ["powerprofilesctl set balanced"]);
        assert!(commands(None, true).is_empty());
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
                (p.profile, p.has_asusctl) = (Some(profile.to_string()), has_asusctl);
            })
        };
        assert_eq!(find(&on_ac("performance", true), &[], En, "asus-power"), None);
        let check = line(&on_ac("Balanced", true), &[], "asus-power");
        assert_eq!(check.sentence, "Goes to Performance on charger");
        let command = ["asusctl", "profile", "set", "-a", "Balanced"].map(String::from).to_vec();
        assert_eq!(check.detail.actions[0].kind, ActionKind::Apply(vec![command]));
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
