//! The machine itself: names, memory, power settings, battery and the NVIDIA GPU.

use std::path::Path;
use std::time::Duration;

use super::{entries, release, round, text};
use crate::model::{Asusd, Battery, Gpu, Memory, Power, ProfileTool, System};
use crate::util::{self, read_num, run};

const POWER_TIMEOUT: Duration = Duration::from_secs(5);
const SMI_TIMEOUT: Duration = Duration::from_secs(8);

pub(super) fn system() -> System {
    system_from(Path::new("/"))
}

fn system_from(root: &Path) -> System {
    let dmi = |file: &str| text(root.join("sys/class/dmi/id").join(file));
    let cpuinfo = text(root.join("proc/cpuinfo")).unwrap_or_default();
    let os_release = text(root.join("etc/os-release"))
        .or_else(|| text(root.join("usr/lib/os-release")))
        .unwrap_or_default();
    System {
        vendor: dmi("sys_vendor"),
        model: dmi("product_name"),
        bios: dmi("bios_version"),
        cpu: parse_cpu_name(&cpuinfo),
        threads: thread_count(&cpuinfo),
        kernel: text(root.join("proc/sys/kernel/osrelease")),
        os: release::field(&os_release, "PRETTY_NAME"),
        uptime_s: text(root.join("proc/uptime")).and_then(|t| t.split_whitespace().next()?.parse().ok()),
        load: text(root.join("proc/loadavg")).and_then(|t| parse_load(&t)),
        support: release::support(root, &os_release),
    }
}

fn parse_cpu_name(cpuinfo: &str) -> Option<String> {
    let line = cpuinfo.lines().find(|l| l.starts_with("model name"))?;
    let name = line.split_once(':')?.1.trim();
    (!name.is_empty()).then(|| name.to_string())
}

fn thread_count(cpuinfo: &str) -> usize {
    match cpuinfo.lines().filter(|l| l.starts_with("processor")).count() {
        0 => std::thread::available_parallelism().map_or(0, |n| n.get()),
        n => n,
    }
}

fn parse_load(loadavg: &str) -> Option<[f64; 3]> {
    let mut fields = loadavg.split_whitespace().map(|f| f.parse().ok());
    Some([fields.next()??, fields.next()??, fields.next()??])
}

pub(super) fn memory() -> Memory {
    memory_from(Path::new("/proc"))
}

fn memory_from(proc: &Path) -> Memory {
    let meminfo = text(proc.join("meminfo")).unwrap_or_default();
    let bytes = |key: &str| parse_meminfo(&meminfo, key);
    Memory {
        total: bytes("MemTotal"),
        available: bytes("MemAvailable"),
        swap_total: bytes("SwapTotal"),
        swap_free: bytes("SwapFree"),
        psi_mem_avg300: text(proc.join("pressure/memory")).and_then(|t| parse_psi(&t)),
    }
}

/// One `Key:  123 kB` line, in bytes.
fn parse_meminfo(meminfo: &str, key: &str) -> Option<u64> {
    let rest = meminfo.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))?;
    let kib: u64 = rest.split_whitespace().next()?.parse().ok()?;
    kib.checked_mul(1024)
}

fn parse_psi(pressure: &str) -> Option<f64> {
    let some = pressure.lines().find_map(|l| l.strip_prefix("some "))?;
    some.split_whitespace().find_map(|f| f.strip_prefix("avg300="))?.parse().ok()
}

pub fn power() -> Power {
    let (tool, profile) = profile();
    Power {
        on_ac: on_ac_from(Path::new("/sys")),
        tool,
        profile,
        platform_profile: text("/sys/firmware/acpi/platform_profile"),
        graphics: graphics(),
        asusd: util::read("/etc/asusd/asusd.ron").and_then(|t| parse_asusd(&t)),
        has_asusctl: util::has("asusctl"),
    }
}

/// The active profile and the tool that answered.
fn profile() -> (Option<ProfileTool>, Option<String>) {
    if util::has("system76-power") {
        let out = run(&["system76-power", "profile"], POWER_TIMEOUT);
        if let Some(p) = parse_s76_profile(&out.stdout).filter(|_| out.ok()) {
            return (Some(ProfileTool::System76Power), Some(p));
        }
    }
    if util::has("powerprofilesctl") {
        let out = run(&["powerprofilesctl", "get"], POWER_TIMEOUT);
        let p = out.stdout.trim();
        if out.ok() && !p.is_empty() {
            return (Some(ProfileTool::Powerprofilesctl), Some(p.to_string()));
        }
    }
    (None, None)
}

fn parse_s76_profile(output: &str) -> Option<String> {
    let value = output.lines().find_map(|l| l.trim().strip_prefix("Power Profile:"))?;
    value.split_whitespace().next().map(str::to_string)
}

fn graphics() -> Option<String> {
    if !util::has("system76-power") {
        return None;
    }
    let out = run(&["system76-power", "graphics"], POWER_TIMEOUT);
    let last = out.stdout.lines().map(str::trim).rfind(|l| !l.is_empty())?;
    out.ok().then(|| last.to_string())
}

/// Top-level `key: Value,` pairs of asusd.ron. Deeper lines belong to nested tables.
fn parse_asusd(ron: &str) -> Option<Asusd> {
    let get = |key: &str| {
        ron.lines().find_map(|line| {
            let line = line.strip_prefix("    ").filter(|l| !l.starts_with(char::is_whitespace))?;
            let value = line.strip_prefix(key)?.strip_prefix(':')?;
            let value = value.trim().trim_end_matches(',').trim_matches('"');
            let is_word = !value.is_empty() && value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
            is_word.then(|| value.to_string())
        })
    };
    // asusd keeps a setting in the file while its switch is off. Reporting it would lead to advice
    // about something that has no effect. Older versions have no switches and always apply it.
    let get_if = |switch: &str, key: &str| get(key).filter(|_| get(switch).as_deref() != Some("false"));
    let linked = "platform_profile_linked_epp";
    let asusd = Asusd {
        on_ac: get_if("change_platform_profile_on_ac", "platform_profile_on_ac"),
        on_battery: get_if("change_platform_profile_on_battery", "platform_profile_on_battery"),
        epp_quiet: get_if(linked, "profile_quiet_epp"),
        epp_balanced: get_if(linked, "profile_balanced_epp"),
        epp_performance: get_if(linked, "profile_performance_epp"),
    };
    (asusd != Asusd::default()).then_some(asusd)
}

fn on_ac_from(sys: &Path) -> Option<bool> {
    let online: Vec<f64> = entries(&sys.join("class/power_supply"))
        .iter()
        .filter(|d| text(d.join("type")).as_deref() == Some("Mains"))
        .filter_map(|d| read_num(d.join("online")))
        .collect();
    if online.is_empty() { on_ac_from_battery(sys) } else { Some(online.contains(&1.0)) }
}

/// Some laptops have no "Mains", for example when they charge over USB-C. A battery says for sure
/// where the power comes from only while it is being emptied or filled.
fn on_ac_from_battery(sys: &Path) -> Option<bool> {
    let batteries = entries(&sys.join("class/power_supply")).into_iter().filter(|dir| is_laptop_battery(dir));
    let states: Vec<String> = batteries.filter_map(|dir| text(dir.join("status"))).collect();
    let any = |state: &str| states.iter().any(|s| s == state);
    match (any("Discharging"), any("Charging")) {
        (true, false) => Some(false),
        (false, true) => Some(true),
        _ => None,
    }
}

pub fn battery() -> Battery {
    battery_from(Path::new("/sys"))
}

/// Some laptops have two batteries. The most worn one is reported, because that is the one that
/// may need replacing.
fn battery_from(sys: &Path) -> Battery {
    let health = |b: &Battery| b.health_pct.unwrap_or(f64::INFINITY);
    entries(&sys.join("class/power_supply"))
        .iter()
        .filter(|dir| is_laptop_battery(dir))
        .map(|dir| read_battery(dir))
        .min_by(|a, b| health(a).total_cmp(&health(b)))
        .unwrap_or_default()
}

/// Scope "Device" is the battery of a mouse or headset; `present` is 0 for an empty battery bay.
fn is_laptop_battery(dir: &Path) -> bool {
    let is = |file: &str, value: &str| text(dir.join(file)).as_deref() == Some(value);
    is("type", "Battery") && !is("scope", "Device") && !is("present", "0")
}

fn read_battery(dir: &Path) -> Battery {
    let num = |file: &str| read_num(dir.join(file));
    Battery {
        present: true,
        model: text(dir.join("model_name")),
        health_pct: health(dir, "charge").or_else(|| health(dir, "energy")),
        capacity_pct: num("capacity"),
        status: text(dir.join("status")),
        // Firmware that does not count cycles reports 0.
        cycles: num("cycle_count").filter(|c| *c > 0.0),
        power_w: battery_watts(dir),
        charge_limit: num("charge_control_end_threshold"),
    }
}

/// Full capacity now against new, both in the same unit (`charge` or `energy`).
fn health(dir: &Path, unit: &str) -> Option<f64> {
    let full = read_num(dir.join(format!("{unit}_full")))?;
    let design = read_num(dir.join(format!("{unit}_full_design"))).filter(|d| *d > 0.0)?;
    (full > 0.0).then(|| round(full / design * 100.0, 1))
}

fn battery_watts(dir: &Path) -> Option<f64> {
    let num = |file: &str| read_num(dir.join(file));
    let micro = num("power_now").or_else(|| Some(num("current_now")? * num("voltage_now")? / 1e6))?;
    // Some drivers report a negative current while discharging.
    let watts = round(micro.abs() / 1e6, 1);
    (watts > 0.0).then_some(watts)
}

pub(super) fn gpu() -> Gpu {
    let mut gpu = gpu_from(Path::new("/sys"));
    // nvidia-smi would wake a sleeping GPU, so it is only asked when the GPU is already awake.
    if gpu.runtime_status.as_deref() == Some("active") && util::has("nvidia-smi") {
        query_smi(&mut gpu);
    }
    gpu
}

/// What sysfs says, which never wakes the GPU.
fn gpu_from(sys: &Path) -> Gpu {
    let found = entries(&sys.join("bus/pci/devices")).into_iter().find(|d| {
        text(d.join("vendor")).as_deref() == Some("0x10de")
            && text(d.join("class")).is_some_and(|c| c.starts_with("0x03"))
    });
    let Some(dir) = found else { return Gpu::default() };
    Gpu { present: true, runtime_status: text(dir.join("power/runtime_status")), ..Gpu::default() }
}

fn query_smi(gpu: &mut Gpu) {
    let out = run(
        &["nvidia-smi", "--query-gpu=name,temperature.gpu,power.draw", "--format=csv,noheader,nounits"],
        SMI_TIMEOUT,
    );
    if out.ok() {
        parse_smi_gpu(&out.stdout, gpu);
    }
    let out = run(&["nvidia-smi", "--query-compute-apps=process_name", "--format=csv,noheader"], SMI_TIMEOUT);
    if out.ok() {
        gpu.compute_apps = parse_smi_apps(&out.stdout);
    }
}

/// `name, temperature, watts`; a value the card lacks reads "[N/A]".
fn parse_smi_gpu(csv: &str, gpu: &mut Gpu) {
    let Some(line) = csv.lines().find(|l| !l.trim().is_empty()) else { return };
    let mut fields = line.split(',').map(str::trim);
    gpu.name = fields.next().filter(|n| !n.is_empty()).map(str::to_string);
    gpu.temp_c = fields.next().and_then(|f| f.parse().ok());
    gpu.power_w = fields.next().and_then(|f| f.parse().ok());
}

/// Program names without their folders, which may hold the user's name. Some programs put their
/// arguments in the name, and nvidia-smi writes "[Not Found]" for one inside a container.
fn parse_smi_apps(csv: &str) -> Vec<String> {
    let names = csv.lines().map(str::trim).filter(|l| !l.starts_with('['));
    names
        .filter_map(|l| Path::new(l.split(" --").next()?).file_name()?.to_str())
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect::write_tree;

    fn tree(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        write_tree(dir.path(), files);
        dir
    }

    #[test]
    fn laptop_battery_is_read_and_a_mouse_battery_is_skipped() {
        let dir = tree(&[
            ("class/power_supply/AAA_mouse/type", "Battery"),
            ("class/power_supply/AAA_mouse/scope", "Device"),
            ("class/power_supply/ACAD/type", "Mains"),
            ("class/power_supply/ACAD/online", "1"),
            ("class/power_supply/BAT1/type", "Battery"),
            ("class/power_supply/BAT1/charge_full", "2000000"),
            ("class/power_supply/BAT1/charge_full_design", "4000000"),
            ("class/power_supply/BAT1/cycle_count", "0"),
            ("class/power_supply/BAT1/current_now", "-1000000"),
            ("class/power_supply/BAT1/voltage_now", "12000000"),
        ]);
        let b = battery_from(dir.path());
        assert!(b.present);
        assert_eq!((b.health_pct, b.cycles, b.power_w), (Some(50.0), None, Some(12.0)));
        assert_eq!(on_ac_from(dir.path()), Some(true));
    }

    #[test]
    fn the_most_worn_of_two_batteries_is_reported() {
        let dir = tree(&[
            ("class/power_supply/BAT0/type", "Battery"),
            ("class/power_supply/BAT0/energy_full", "22000000"),
            ("class/power_supply/BAT0/energy_full_design", "24000000"),
            ("class/power_supply/BAT1/type", "Battery"),
            ("class/power_supply/BAT1/model_name", "worn"),
            ("class/power_supply/BAT1/energy_full", "12000000"),
            ("class/power_supply/BAT1/energy_full_design", "24000000"),
            ("class/power_supply/BAT2/type", "Battery"),
            ("class/power_supply/BAT2/present", "0"),
            ("class/power_supply/BAT3/type", "Battery"),
        ]);
        let b = battery_from(dir.path());
        assert_eq!((b.model.as_deref(), b.health_pct), (Some("worn"), Some(50.0)));
    }

    #[test]
    fn a_zero_design_capacity_gives_no_health() {
        let dir = tree(&[
            ("class/power_supply/BAT0/type", "Battery"),
            ("class/power_supply/BAT0/energy_full", "40000000"),
            ("class/power_supply/BAT0/energy_full_design", "0"),
        ]);
        let b = battery_from(dir.path());
        assert!(b.present);
        assert_eq!((b.health_pct, b.power_w, b.charge_limit), (None, None, None));
    }

    #[test]
    fn a_battery_tells_where_the_power_comes_from_when_no_charger_does() {
        let on_ac = |status: &str, more: &[(&str, &str)]| {
            let battery =
                [("class/power_supply/BAT0/type", "Battery"), ("class/power_supply/BAT0/status", status)];
            on_ac_from(tree(&[&battery[..], more].concat()).path())
        };
        assert_eq!(on_ac("Discharging", &[]), Some(false));
        assert_eq!(on_ac("Charging", &[]), Some(true));
        // Kept at its limit, or nobody knows.
        for unclear in ["Not charging", "Full", "Unknown"] {
            assert_eq!(on_ac(unclear, &[]), None, "{unclear}");
        }
        let mains = [("class/power_supply/AC/type", "Mains"), ("class/power_supply/AC/online", "1")];
        assert_eq!(on_ac("Discharging", &mains), Some(true), "a weak charger is a charger");
        let mouse = [
            ("class/power_supply/hid/type", "Battery"),
            ("class/power_supply/hid/scope", "Device"),
            ("class/power_supply/hid/status", "Discharging"),
        ];
        assert_eq!(on_ac("Full", &mouse), None);
        let second = |status| {
            [("class/power_supply/BAT1/type", "Battery"), ("class/power_supply/BAT1/status", status)]
        };
        assert_eq!(on_ac("Unknown", &second("Discharging")), Some(false));
        assert_eq!(on_ac("Charging", &second("Discharging")), None, "one battery fills the other");
    }

    #[test]
    fn a_machine_without_hardware_reads_as_absent() {
        let dir = tree(&[]);
        assert_eq!(battery_from(dir.path()), Battery::default());
        assert_eq!(on_ac_from(dir.path()), None);
        assert_eq!(gpu_from(dir.path()), Gpu::default());
        assert_eq!(memory_from(dir.path()), Memory::default());
        let system = system_from(dir.path());
        assert_eq!((system.vendor, system.cpu, system.load), (None, None, None));
        assert_eq!((system.os, system.support), (None, None));
    }

    #[test]
    fn only_an_nvidia_display_device_counts_as_the_gpu() {
        let dir = tree(&[
            ("bus/pci/devices/0000:01:00.1/vendor", "0x10de"),
            ("bus/pci/devices/0000:01:00.1/class", "0x040300"),
            ("bus/pci/devices/0000:01:00.2/vendor", "0x10de"),
            ("bus/pci/devices/0000:01:00.2/class", "0x030000"),
            ("bus/pci/devices/0000:01:00.2/power/runtime_status", "suspended"),
        ]);
        let gpu = gpu_from(dir.path());
        assert!(gpu.present);
        assert_eq!(gpu.runtime_status.as_deref(), Some("suspended"));
    }

    #[test]
    fn nvidia_smi_output() {
        let mut gpu = Gpu::default();
        parse_smi_gpu("NVIDIA GeForce RTX 3050 Laptop GPU, 53, [N/A]\n", &mut gpu);
        assert_eq!(gpu.name.as_deref(), Some("NVIDIA GeForce RTX 3050 Laptop GPU"));
        assert_eq!((gpu.temp_c, gpu.power_w), (Some(53.0), None));
        let apps = "/opt/tool/bin/trainer\n\n[Not Found]\n/opt/web/browser --type=gpu --data=/srv/x/dir\n";
        assert_eq!(parse_smi_apps(apps), ["trainer", "browser"]);
    }

    #[test]
    fn meminfo_pressure_and_system_files() {
        let meminfo = "MemTotal:       16087208 kB\nMemAvailable:   11145380 kB\n";
        assert_eq!(parse_meminfo(meminfo, "MemTotal"), Some(16_087_208 * 1024));
        assert_eq!(parse_meminfo(meminfo, "SwapTotal"), None);
        let psi = "some avg10=5.65 avg60=1.87 avg300=0.89 total=1\nfull avg10=0 avg60=0 avg300=0 total=0";
        assert_eq!(parse_psi(psi), Some(0.89));
        assert_eq!(parse_psi(""), None);
        assert_eq!(parse_load("0.30 0.40 0.20 1/900 123"), Some([0.3, 0.4, 0.2]));
        assert_eq!(parse_load("0.30"), None);
        assert_eq!(parse_cpu_name("processor\t: 0\nmodel name\t: Some CPU\n").as_deref(), Some("Some CPU"));
    }

    #[test]
    fn power_profile_output() {
        let out = "Power Profile: Balanced\nCPU: 17% - 100%, Turbo";
        assert_eq!(parse_s76_profile(out).as_deref(), Some("Balanced"));
        assert_eq!(parse_s76_profile(""), None);
    }

    #[test]
    fn asusd_settings_come_from_the_top_level_only() {
        let ron = "(\n    platform_profile_on_battery: Quiet,\n    platform_profile_on_ac: Balanced,\n    \
                   ac_profile_tunings: {\n        profile_quiet_epp: Nested,\n    },\n    \
                   profile_balanced_epp: BalancePerformance,\n)";
        let asusd = parse_asusd(ron).unwrap();
        assert_eq!(asusd.on_ac.as_deref(), Some("Balanced"));
        assert_eq!(asusd.on_battery.as_deref(), Some("Quiet"));
        assert_eq!(asusd.epp_balanced.as_deref(), Some("BalancePerformance"));
        assert_eq!(asusd.epp_quiet, None);
        assert_eq!(parse_asusd("garbage"), None);
    }

    #[test]
    fn asusd_settings_that_are_switched_off_are_left_out() {
        let ron = "(\n    platform_profile_linked_epp: false,\n    platform_profile_on_battery: Quiet,\n    \
                   change_platform_profile_on_battery: true,\n    platform_profile_on_ac: Performance,\n    \
                   change_platform_profile_on_ac: false,\n    profile_balanced_epp: Performance,\n)";
        let asusd = parse_asusd(ron).unwrap();
        assert_eq!(asusd.on_ac, None);
        assert_eq!(asusd.on_battery.as_deref(), Some("Quiet"));
        assert_eq!(asusd.epp_balanced, None);
    }
}
