//! CPU temperature, speed, fans and energy counter.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use rustix::time::{ClockId, clock_gettime};

use super::{entries, text};
use crate::model::{Cpu, Sensors};
use crate::util::read_num;

/// Intel, AMD, AMD (out-of-tree driver), in this order.
const CPU_DRIVERS: [&str; 3] = ["coretemp", "k10temp", "zenpower"];
const FAN_DRIVERS: [&str; 5] = ["asus", "thinkpad", "dell_smm", "hp", "applesmc"];
/// Their fans belong to the graphics card, not the CPU.
const GPU_DRIVERS: [&str; 5] = ["amdgpu", "nouveau", "radeon", "i915", "xe"];

/// All bits set: some ThinkPads answer this when they can't tell how fast the fan turns.
const NO_FAN_SPEED: f64 = 65_535.0;

/// Where the readings live. Searched once, because `sensors()` runs every second.
struct Paths {
    /// The `tempN_input` of the whole CPU; its limits lie beside it.
    temp: Option<PathBuf>,
    fan: Option<PathBuf>,
    freqs: Vec<PathBuf>,
    rapl: PathBuf,
    cpu0: PathBuf,
    /// The `thermal_throttle` folder of every CPU, and the one that is sure to count.
    throttles: Vec<PathBuf>,
    throttle: PathBuf,
}

fn find_paths(sys: &Path) -> Paths {
    let hwmons: Vec<(String, PathBuf)> = entries(&sys.join("class/hwmon"))
        .into_iter()
        .map(|dir| (text(dir.join("name")).unwrap_or_default(), dir))
        .collect();
    let temp_driver = CPU_DRIVERS.iter().find_map(|n| hwmons.iter().find(|(name, _)| name == n));
    // `temp1` is the whole package. Intel chips from before 2011 only have one sensor per core,
    // and those start at `temp2`.
    let temp = temp_driver.and_then(|(_, dir)| {
        ["temp1_input", "temp2_input"].iter().map(|file| dir.join(file)).find(|p| p.exists())
    });
    // A driver known to run the CPU fan comes first, then any that is not the graphics card's.
    let rank = |name: &str| FAN_DRIVERS.iter().position(|n| *n == name).unwrap_or(FAN_DRIVERS.len());
    let fan = hwmons
        .iter()
        .filter(|(name, dir)| !GPU_DRIVERS.contains(&name.as_str()) && dir.join("fan1_input").exists())
        .min_by_key(|(name, _)| rank(name))
        .map(|(_, dir)| dir.clone());
    let cpus = cpu_dirs(sys);
    let cpu0 = sys.join("devices/system/cpu/cpu0");
    let throttles: Vec<PathBuf> = cpus.iter().map(|c| c.join("thermal_throttle")).collect();
    // The interrupt behind these counters reaches every CPU, or on newer kernels and chips a single
    // one. The counters of the others stand still then.
    let owner = throttles.iter().find(|dir| read_num(dir.join("package_interrupt_owner")) == Some(1.0));
    let throttle = owner.cloned().unwrap_or_else(|| cpu0.join("thermal_throttle"));
    Paths {
        temp,
        fan,
        freqs: cpus.iter().map(|c| c.join("cpufreq/scaling_cur_freq")).collect(),
        rapl: sys.join("class/powercap/intel-rapl:0"),
        cpu0,
        throttles,
        throttle,
    }
}

/// The `cpuN` folders, without neighbours such as `cpufreq` and `cpuidle`.
fn cpu_dirs(sys: &Path) -> Vec<PathBuf> {
    let is_cpu = |p: &PathBuf| {
        p.file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_prefix("cpu"))
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    };
    entries(&sys.join("devices/system/cpu")).into_iter().filter(is_cpu).collect()
}

fn read_sensors(paths: &Paths) -> Sensors {
    let fan = |file: &str| read_num(paths.fan.as_ref()?.join(file)).filter(|rpm| *rpm != NO_FAN_SPEED);
    Sensors {
        at: Instant::now(),
        temp_c: paths.temp.as_ref().and_then(read_num).map(|t| t / 1000.0),
        mhz: average_mhz(paths, "scaling_cur_freq"),
        fan_cpu: fan("fan1_input"),
        fan_gpu: fan("fan2_input"),
        energy_uj: read_num(paths.rapl.join("energy_uj")),
        energy_max: read_num(paths.rapl.join("max_energy_range_uj")),
        pkg_throttle: read_num(paths.throttle.join("package_throttle_count")),
    }
}

/// A speed file of `cpufreq`, averaged over all CPUs. In kHz there, so in MHz here.
fn average_mhz(paths: &Paths, file: &str) -> Option<f64> {
    let speeds = paths.freqs.iter().filter_map(|f| read_num(f.with_file_name(file))).filter(|f| *f > 0.0);
    let (sum, count) = speeds.fold((0.0, 0_u32), |(sum, count), f| (sum + f, count + 1));
    (count > 0).then(|| sum / f64::from(count) / 1000.0)
}

fn paths() -> &'static Paths {
    static PATHS: OnceLock<Paths> = OnceLock::new();
    PATHS.get_or_init(|| find_paths(Path::new("/sys")))
}

/// Temperature, speed, fans and energy counter right now. Takes about a millisecond.
pub fn sensors() -> Sensors {
    read_sensors(paths())
}

/// What the CPU can do by its own account, to compare with `Sensors::mhz`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rated {
    /// Guaranteed speed.
    pub base_mhz: Option<f64>,
    /// Highest speed.
    pub top_mhz: Option<f64>,
}

/// Averages over all CPUs like `Sensors::mhz`, because fast and slow cores have different ones.
pub fn rated() -> Rated {
    rated_from(paths())
}

fn rated_from(paths: &Paths) -> Rated {
    Rated {
        // Everything above it is turbo. Only the `intel_pstate` driver has this file, and only on
        // chips that choose their speed themselves (HWP, since 2015).
        base_mhz: average_mhz(paths, "base_frequency"),
        top_mhz: average_mhz(paths, "cpuinfo_max_freq"),
    }
}

/// CPU package power between two readings.
pub fn watts(before: &Sensors, after: &Sensors) -> Option<f64> {
    let seconds = after.at.checked_duration_since(before.at)?.as_secs_f64();
    let mut used = after.energy_uj? - before.energy_uj?;
    // The counter starts again at zero after `energy_max`.
    if used < 0.0 {
        used += before.energy_max?;
    }
    (seconds > 0.0 && used > 0.0).then_some(used / seconds / 1e6)
}

/// Everything about the CPU except the idle temperature.
pub(super) fn cpu() -> Cpu {
    cpu_from(paths())
}

fn cpu_from(paths: &Paths) -> Cpu {
    let s = read_sensors(paths);
    let limit = |kind: &str| {
        let input = paths.temp.as_ref()?;
        let file = input.file_name()?.to_str()?.replace("input", kind);
        read_num(input.with_file_name(file)).filter(|t| *t > 0.0).map(|t| t / 1000.0)
    };
    // The highest of all cores: on hybrid chips the first one need not be the fastest.
    let max_khz =
        paths.freqs.iter().filter_map(|f| read_num(f.with_file_name("cpuinfo_max_freq"))).fold(0.0, f64::max);
    Cpu {
        temp_c: s.temp_c,
        temp_idle_c: None,
        // `crit` is where the chip slows itself down. `max` is only a target for the fans on
        // Intel, and a fixed 70 degrees on older AMD chips.
        temp_max_c: limit("crit").or_else(|| limit("max")),
        mhz: s.mhz,
        max_mhz: (max_khz > 0.0).then_some(max_khz / 1000.0),
        base_mhz: rated_from(paths).base_mhz,
        fan_cpu: s.fan_cpu,
        fan_gpu: s.fan_gpu,
        pkg_throttle: s.pkg_throttle,
        pkg_throttle_ms: throttled_since_start(paths),
        awake_s: Some(awake_s()),
        governor: text(paths.cpu0.join("cpufreq/scaling_governor")),
        epp: text(paths.cpu0.join("cpufreq/energy_performance_preference")),
    }
}

/// The kernel adds up the time from each thermal interrupt to the one that ends it, in milliseconds.
/// It leaves out those that came more than 10°C below the limit. `package_throttle_count` counts
/// these too.
const THROTTLE_TIME: &str = "package_throttle_total_time_ms";

/// How far this time is now, on the same CPU as `Sensors::pkg_throttle`. For the difference between
/// two moments.
pub fn throttled_ms() -> Option<f64> {
    read_num(paths().throttle.join(THROTTLE_TIME))
}

/// How long heat has slowed the CPU down since the start. Every CPU measures the same, except one
/// that misses the end of an event, for example because deep sleep switches it off: that one adds all
/// the time until its next event. So the lowest is right, without the zeros of CPUs that never get
/// the interrupt.
fn throttled_since_start(paths: &Paths) -> Option<f64> {
    let all = paths.throttles.iter().filter_map(|dir| read_num(dir.join(THROTTLE_TIME)));
    all.reduce(|a, b| if a.min(b) > 0.0 { a.min(b) } else { a.max(b) })
}

/// Seconds since the start without the time asleep. `/proc/uptime` counts sleep too, and the kernel's
/// throttle time does not: it is measured in ticks, and those stop while the laptop sleeps.
fn awake_s() -> f64 {
    clock_gettime(ClockId::Monotonic).tv_sec as f64
}

/// Median CPU temperature over two seconds. The pause comes before each reading, because the
/// chip is still warm from the collectors when this starts.
pub(super) fn idle_temp() -> Option<f64> {
    let samples = (0..5).filter_map(|_| {
        std::thread::sleep(Duration::from_millis(400));
        sensors().temp_c
    });
    median(samples.collect())
}

fn median(mut values: Vec<f64>) -> Option<f64> {
    values.sort_by(f64::total_cmp);
    values.get(values.len() / 2).copied()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect::write_tree;

    fn sensors_in(files: &[(&str, &str)]) -> (Sensors, Cpu) {
        let dir = tempfile::tempdir().unwrap();
        write_tree(dir.path(), files);
        let paths = find_paths(dir.path());
        (read_sensors(&paths), cpu_from(&paths))
    }

    #[test]
    fn amd_temperature_and_a_gpu_fan_is_not_the_cpu_fan() {
        let (s, _) = sensors_in(&[
            ("class/hwmon/hwmon0/name", "amdgpu"),
            ("class/hwmon/hwmon0/fan1_input", "1800"),
            ("class/hwmon/hwmon0/temp1_input", "48000"),
            ("class/hwmon/hwmon1/name", "k10temp"),
            ("class/hwmon/hwmon1/temp1_input", "61250"),
            ("class/hwmon/hwmon2/name", "thinkpad"),
            ("class/hwmon/hwmon2/fan1_input", "3100"),
        ]);
        assert_eq!((s.temp_c, s.fan_cpu, s.fan_gpu), (Some(61.25), Some(3100.0), None));
    }

    #[test]
    fn missing_fans_and_sensors_are_none_not_zero() {
        let (s, cpu) = sensors_in(&[
            ("class/hwmon/hwmon0/name", "nouveau"),
            ("class/hwmon/hwmon0/fan1_input", "2000"),
            ("class/hwmon/hwmon1/name", "acpitz"),
            ("class/hwmon/hwmon1/temp1_input", "40000"),
        ]);
        assert_eq!((s.temp_c, s.mhz, s.fan_cpu, s.energy_uj), (None, None, None, None));
        assert_eq!((cpu.temp_max_c, cpu.max_mhz, cpu.governor), (None, None, None));
        assert_eq!((cpu.base_mhz, cpu.pkg_throttle_ms), (None, None));
    }

    #[test]
    fn old_intel_chips_have_a_sensor_per_core_only() {
        let (s, cpu) = sensors_in(&[
            ("class/hwmon/hwmon0/name", "coretemp"),
            ("class/hwmon/hwmon0/temp2_input", "47000"),
            ("class/hwmon/hwmon0/temp2_max", "85000"),
            ("class/hwmon/hwmon0/temp2_crit", "105000"),
            ("class/hwmon/hwmon0/temp3_input", "49000"),
        ]);
        assert_eq!((s.temp_c, cpu.temp_max_c), (Some(47.0), Some(105.0)));
    }

    #[test]
    fn the_limit_is_the_critical_temperature_when_there_is_one() {
        let files = [
            ("class/hwmon/hwmon0/name", "coretemp"),
            ("class/hwmon/hwmon0/temp1_input", "55000"),
            ("class/hwmon/hwmon0/temp1_max", "80000"),
            ("class/hwmon/hwmon0/temp1_crit", "100000"),
        ];
        assert_eq!(sensors_in(&files).1.temp_max_c, Some(100.0));
        assert_eq!(sensors_in(&files[..3]).1.temp_max_c, Some(80.0));
        assert_eq!(sensors_in(&files[..2]).1.temp_max_c, None);
    }

    #[test]
    fn a_known_driver_without_fans_does_not_hide_another_one() {
        let (s, _) = sensors_in(&[
            ("class/hwmon/hwmon0/name", "some_ec"),
            ("class/hwmon/hwmon0/fan1_input", "2500"),
            ("class/hwmon/hwmon1/name", "asus"),
        ]);
        assert_eq!(s.fan_cpu, Some(2500.0));
    }

    #[test]
    fn a_fan_speed_with_all_bits_set_is_missing() {
        let (s, _) = sensors_in(&[
            ("class/hwmon/hwmon0/name", "thinkpad"),
            ("class/hwmon/hwmon0/fan1_input", "65535"),
            ("class/hwmon/hwmon0/fan2_input", "3400"),
        ]);
        assert_eq!((s.fan_cpu, s.fan_gpu), (None, Some(3400.0)));
    }

    #[test]
    fn unknown_fan_driver_is_used_and_cores_are_averaged() {
        let (s, cpu) = sensors_in(&[
            ("class/hwmon/hwmon0/name", "coretemp"),
            ("class/hwmon/hwmon0/temp1_input", "55000"),
            ("class/hwmon/hwmon0/temp1_crit", "100000"),
            ("class/hwmon/hwmon1/name", "some_ec"),
            ("class/hwmon/hwmon1/fan1_input", "0"),
            ("devices/system/cpu/cpu0/cpufreq/scaling_cur_freq", "1000000"),
            ("devices/system/cpu/cpu0/cpufreq/cpuinfo_max_freq", "3000000"),
            ("devices/system/cpu/cpu1/cpufreq/scaling_cur_freq", "2000000"),
            ("devices/system/cpu/cpu1/cpufreq/cpuinfo_max_freq", "4500000"),
            ("devices/system/cpu/cpufreq/scaling_cur_freq", "9000000"),
        ]);
        assert_eq!((s.mhz, s.fan_cpu), (Some(1500.0), Some(0.0)));
        assert_eq!((cpu.temp_max_c, cpu.max_mhz), (Some(100.0), Some(4500.0)));
    }

    #[test]
    fn rated_speeds_are_averaged_like_the_speed_now() {
        let rated = |files: &[(&str, &str)]| {
            let dir = tempfile::tempdir().unwrap();
            write_tree(dir.path(), files);
            rated_from(&find_paths(dir.path()))
        };
        // Two fast and two slow cores.
        let intel = [
            ("devices/system/cpu/cpu0/cpufreq/base_frequency", "2200000"),
            ("devices/system/cpu/cpu0/cpufreq/cpuinfo_max_freq", "5000000"),
            ("devices/system/cpu/cpu1/cpufreq/base_frequency", "2200000"),
            ("devices/system/cpu/cpu1/cpufreq/cpuinfo_max_freq", "5000000"),
            ("devices/system/cpu/cpu2/cpufreq/base_frequency", "1600000"),
            ("devices/system/cpu/cpu2/cpufreq/cpuinfo_max_freq", "3700000"),
            ("devices/system/cpu/cpu3/cpufreq/base_frequency", "1600000"),
            ("devices/system/cpu/cpu3/cpufreq/cpuinfo_max_freq", "3700000"),
        ];
        assert_eq!(rated(&intel), Rated { base_mhz: Some(1900.0), top_mhz: Some(4350.0) });
        assert_eq!(sensors_in(&intel).1.base_mhz, Some(1900.0));
        // AMD and acpi-cpufreq have no guaranteed speed, and a zero is not one either.
        let amd = [
            ("devices/system/cpu/cpu0/cpufreq/cpuinfo_max_freq", "4400000"),
            ("devices/system/cpu/cpu0/cpufreq/base_frequency", "0"),
        ];
        assert_eq!(rated(&amd), Rated { base_mhz: None, top_mhz: Some(4400.0) });
        assert_eq!(rated(&[]), Rated::default());
    }

    #[test]
    fn the_time_slowed_by_heat_is_the_one_no_cpu_exaggerates() {
        let slowed = |times: [&str; 3]| {
            let file =
                |cpu| format!("devices/system/cpu/cpu{cpu}/thermal_throttle/package_throttle_total_time_ms");
            let files = [0, 1, 2].map(file);
            let files: Vec<_> = files.iter().map(String::as_str).zip(times).collect();
            let (_, cpu) = sensors_in(&files);
            assert!(cpu.awake_s.is_some_and(|s| s > 0.0));
            cpu.pkg_throttle_ms
        };
        assert_eq!(slowed(["12592608", "12593733", "12595212"]), Some(12_592_608.0));
        // Switched off in the middle of an event, once and twice, and the first CPU too.
        assert_eq!(slowed(["500", "501", "7200500"]), Some(500.0));
        assert_eq!(slowed(["500", "7200400", "7200500"]), Some(500.0));
        assert_eq!(slowed(["7200500", "502", "501"]), Some(501.0));
        // Only one of them gets the interrupt, whichever it is.
        for times in [["640", "0", "0"], ["0", "640", "0"], ["0", "0", "640"]] {
            assert_eq!(slowed(times), Some(640.0));
        }
        assert_eq!(slowed(["0", "0", "0"]), Some(0.0), "the counter is there, and nothing happened");
    }

    #[test]
    fn events_are_read_from_the_cpu_that_gets_the_interrupt() {
        let count = |owners: [&str; 2]| {
            let [first, second] = owners;
            let (s, _) = sensors_in(&[
                ("devices/system/cpu/cpu0/thermal_throttle/package_throttle_count", "3"),
                ("devices/system/cpu/cpu0/thermal_throttle/package_interrupt_owner", first),
                ("devices/system/cpu/cpu1/thermal_throttle/package_throttle_count", "900"),
                ("devices/system/cpu/cpu1/thermal_throttle/package_interrupt_owner", second),
            ]);
            s.pkg_throttle
        };
        assert_eq!((count(["1", "0"]), count(["0", "1"])), (Some(3.0), Some(900.0)));
        // Nobody owns it: then every CPU gets it.
        assert_eq!(count(["0", "0"]), Some(3.0));
        let (s, _) = sensors_in(&[("devices/system/cpu/cpu0/thermal_throttle/package_throttle_count", "3")]);
        assert_eq!(s.pkg_throttle, Some(3.0), "a kernel without that file");
    }

    #[test]
    fn median_ignores_a_short_burst() {
        assert_eq!(median(vec![50.0, 95.0, 51.0, 52.0, 50.0]), Some(51.0));
        assert_eq!(median(Vec::new()), None);
    }

    #[test]
    fn watts_handles_the_counter_wrapping_around() {
        let at = Instant::now();
        let sample = |after_s: u64, energy_uj: Option<f64>| Sensors {
            at: at + Duration::from_secs(after_s),
            temp_c: None,
            mhz: None,
            fan_cpu: None,
            fan_gpu: None,
            energy_uj,
            energy_max: Some(262_143_328_850.0),
            pkg_throttle: None,
        };
        let start = sample(0, Some(262_143_328_850.0 - 10_000_000.0));
        assert_eq!(watts(&start, &sample(1, Some(40_000_000.0))), Some(50.0));
        assert_eq!(watts(&start, &sample(1, None)), None);
        assert_eq!(watts(&start, &sample(0, Some(40_000_000.0))), None);
        assert_eq!(watts(&start, &sample(1, start.energy_uj)), None);
    }
}
