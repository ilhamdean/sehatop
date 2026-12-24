//! What was read from the machine. Every reading that a laptop may lack is an `Option`:
//! missing hardware is `None`, never an error and never a made-up zero.
//!
//! Field names are also the JSON names of `sehatop json`, so renaming one breaks scripts.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::Serialize;

use crate::update::Version;

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct System {
    pub vendor: Option<String>,
    pub model: Option<String>,
    pub bios: Option<String>,
    pub cpu: Option<String>,
    pub threads: usize,
    pub kernel: Option<String>,
    pub os: Option<String>,
    pub uptime_s: Option<f64>,
    /// 1, 5 and 15 minute load averages.
    pub load: Option<[f64; 3]>,
    /// `None` when nobody says how long, and on distributions without versions.
    pub support: Option<Support>,
}

/// How long this version of Linux gets security updates, as days like "2029-05-31".
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Support {
    /// The last day with security updates.
    pub until: String,
    /// The last day of the normal support, where an extended one follows: Debian LTS, or Ubuntu Pro
    /// when this laptop has it.
    pub normal_until: Option<String>,
    /// `None` when sehatop doesn't know how this distribution moves to its next version.
    pub upgrade_tool: Option<UpgradeTool>,
}

/// The program that moves this Linux to a newer version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum UpgradeTool {
    DoReleaseUpgrade,
    DnfSystemUpgrade,
}

/// One cheap reading of the sensors, taken every second.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sensors {
    pub at: std::time::Instant,
    pub temp_c: Option<f64>,
    pub mhz: Option<f64>,
    pub fan_cpu: Option<f64>,
    pub fan_gpu: Option<f64>,
    /// RAPL energy counter; usually readable by root only.
    pub energy_uj: Option<f64>,
    pub energy_max: Option<f64>,
    pub pkg_throttle: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Cpu {
    pub temp_c: Option<f64>,
    /// Median of a few readings, so a short burst does not count. Set by the idle reading.
    pub temp_idle_c: Option<f64>,
    /// Temperature at which the CPU protects itself, when the driver reports it.
    pub temp_max_c: Option<f64>,
    pub mhz: Option<f64>,
    /// Highest speed of the fastest core.
    pub max_mhz: Option<f64>,
    /// Guaranteed speed, averaged over all CPUs like `mhz`. Only with the `intel_pstate` driver.
    pub base_mhz: Option<f64>,
    pub fan_cpu: Option<f64>,
    pub fan_gpu: Option<f64>,
    /// Times the CPU was slowed down by heat since the start (Intel only).
    pub pkg_throttle: Option<f64>,
    /// How long that was in all, in milliseconds (Intel only, since Linux 5.5).
    pub pkg_throttle_ms: Option<f64>,
    /// Seconds since the start without the time asleep, the clock that `pkg_throttle_ms` runs on.
    pub awake_s: Option<f64>,
    pub governor: Option<String>,
    pub epp: Option<String>,
}

/// Which tool can switch the power profile here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProfileTool {
    System76Power,
    Powerprofilesctl,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Power {
    pub on_ac: Option<bool>,
    pub tool: Option<ProfileTool>,
    /// As the tool reports it: "Balanced" (system76-power) or "balanced" (powerprofilesctl).
    pub profile: Option<String>,
    /// What the kernel reports: "quiet", "balanced", "performance". Other programs than the tool
    /// above can set it too, such as asusd.
    pub platform_profile: Option<String>,
    /// system76-power graphics mode: integrated, hybrid, nvidia, compute.
    pub graphics: Option<String>,
    pub asusd: Option<Asusd>,
    /// `asusctl` is installed, so the charge limit and the ASUS profile can be set without root.
    pub has_asusctl: bool,
}

/// Settings from /etc/asusd/asusd.ron.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Asusd {
    pub on_ac: Option<String>,
    pub on_battery: Option<String>,
    pub epp_quiet: Option<String>,
    pub epp_balanced: Option<String>,
    pub epp_performance: Option<String>,
}

/// The NVIDIA GPU. Read without ever waking it up.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Gpu {
    pub present: bool,
    pub runtime_status: Option<String>,
    pub name: Option<String>,
    pub temp_c: Option<f64>,
    pub power_w: Option<f64>,
    pub compute_apps: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Memory {
    pub total: Option<u64>,
    pub available: Option<u64>,
    pub swap_total: Option<u64>,
    pub swap_free: Option<u64>,
    /// Share of the last 5 minutes in which something waited for memory, in percent.
    pub psi_mem_avg300: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Battery {
    pub present: bool,
    pub model: Option<String>,
    /// Capacity now against capacity when new.
    pub health_pct: Option<f64>,
    pub capacity_pct: Option<f64>,
    pub status: Option<String>,
    pub cycles: Option<f64>,
    pub power_w: Option<f64>,
    pub charge_limit: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Disk {
    /// The file system of `/`, or of the home folder where `/` is a read-only image.
    pub root: Option<Space>,
    /// Whole disk behind `/`, e.g. "nvme0n1". `None` on LVM/LUKS layouts that can't be followed.
    pub block: Option<String>,
    pub model: Option<String>,
    pub rotational: Option<bool>,
    pub written_since_boot: Option<u64>,
    /// Device for `smartctl`, e.g. "/dev/nvme0". Only NVMe is supported.
    pub smart_device: Option<String>,
    /// The SSD's health now, where udisks tells it without a password.
    pub smart: Option<Smart>,
    /// `smartctl` is installed, which reads the same with a password.
    pub has_smartctl: bool,
    /// Command that installs it, e.g. "sudo apt install smartmontools". `None` when it is there or
    /// the package manager is unknown.
    pub smartctl_install: Option<String>,
    pub temp_c: Option<f64>,
    pub trim: Option<Trim>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct Space {
    pub total: u64,
    pub used: u64,
    /// Free for normal users.
    pub free: u64,
    /// Used, the way `df` counts it (reserved blocks are not free).
    pub pct: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Trim {
    pub enabled: bool,
    /// "daily", "weekly" or the raw systemd calendar text.
    pub schedule: Option<String>,
}

/// What the system journal says about the last `days` days.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Logs {
    /// Days asked for. The journal may reach back less far; see `journal_since`.
    pub days: u32,
    /// Local time of the oldest entry, "2026-12-18 17:24:33".
    pub journal_since: Option<String>,
    /// `false` when the system journal could not be read; the counts below mean nothing then.
    /// Failed units don't come from the journal, so they are right all the same.
    pub readable: bool,
    /// Why it could not: this user may read it, but searching it took too long.
    pub too_slow: bool,
    /// Programs killed because memory ran out (kernel or systemd-oomd). Driver messages that
    /// only mention "out of memory" and container limits do not count.
    pub oom_kills: u32,
    pub nvme_errors: u32,
    pub fs_errors: u32,
    pub segfault_by_proc: BTreeMap<String, u32>,
    /// `false` without a WiFi adapter, and when its driver writes no crash message we know.
    pub has_wifi: bool,
    /// Adapter firmware crashes per day ("2026-12-09").
    pub wifi_crashes: BTreeMap<String, u32>,
    /// Boots that ended without a normal shutdown ("2026-12-09 01:02:03"), oldest first.
    pub unclean_shutdowns: Vec<String>,
    pub failed_units: Vec<String>,
    /// systemctl could not say which services of the system failed, so none of them is in the list.
    pub system_units_unread: bool,
    /// The same for the services of the user.
    pub user_units_unread: bool,
    /// The boot partition was mounted dirty during this boot.
    pub efi_dirty: bool,
    pub efi_device: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Updates {
    /// System packages (apt, dnf or pacman); `None` when it could not be checked.
    pub packages: Option<u32>,
    /// Command that installs them, e.g. "sudo apt upgrade".
    pub packages_command: Option<String>,
    /// `None` without Flatpak, and when it could not be checked.
    pub flatpak: Option<u32>,
    pub has_flatpak: bool,
    /// System packages with a newer version that the command above leaves alone (apt only).
    pub held_back: Option<u32>,
}

/// One reading of the SSD's own health log, from udisks or from `smartctl` (needs root).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Smart {
    pub model: Option<String>,
    pub critical_warning: Option<f64>,
    pub temperature_c: Option<f64>,
    pub available_spare: Option<f64>,
    pub available_spare_threshold: Option<f64>,
    pub percentage_used: Option<f64>,
    pub data_units_written: Option<f64>,
    pub tb_written: Option<f64>,
    pub power_on_hours: Option<f64>,
    pub unsafe_shutdowns: Option<f64>,
    pub media_errors: Option<f64>,
}

/// The newest sehatop on GitHub, and the file that an update replaces: this running program.
#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub version: Version,
    pub file: PathBuf,
}

/// Everything read so far. Collectors finish at different times, so each part may be missing.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Data {
    pub system: Option<System>,
    pub cpu: Option<Cpu>,
    pub power: Option<Power>,
    pub gpu: Option<Gpu>,
    pub memory: Option<Memory>,
    pub battery: Option<Battery>,
    pub disk: Option<Disk>,
    pub logs: Option<Logs>,
    pub updates: Option<Updates>,
    /// Only the app asks GitHub, so this is never part of the JSON.
    #[serde(skip)]
    pub release: Option<Release>,
}

/// One finished collector.
#[derive(Debug, Clone, PartialEq)]
pub enum Reading {
    System(System),
    /// Sent twice: at once with `temp_idle_c: None`, then again when the median is in.
    Cpu(Cpu),
    Power(Power),
    Gpu(Gpu),
    Memory(Memory),
    Battery(Battery),
    Disk(Disk),
    Logs(Logs),
    Updates(Updates),
}

impl Data {
    pub fn apply(&mut self, reading: Reading) {
        match reading {
            Reading::System(v) => self.system = Some(v),
            Reading::Cpu(v) => self.cpu = Some(v),
            Reading::Power(v) => self.power = Some(v),
            Reading::Gpu(v) => self.gpu = Some(v),
            Reading::Memory(v) => self.memory = Some(v),
            Reading::Battery(v) => self.battery = Some(v),
            Reading::Disk(v) => self.disk = Some(v),
            Reading::Logs(v) => self.logs = Some(v),
            Reading::Updates(v) => self.updates = Some(v),
        }
    }

    /// Every collector has reported at least once.
    pub fn complete(&self) -> bool {
        self.system.is_some()
            && self.cpu.is_some()
            && self.power.is_some()
            && self.gpu.is_some()
            && self.memory.is_some()
            && self.battery.is_some()
            && self.disk.is_some()
            && self.logs.is_some()
            && self.updates.is_some()
    }
}

/// A laptop to test with: the readings of an ASUS TUF F15 in December 2026.
#[cfg(test)]
pub fn sample() -> Data {
    let some = |s: &str| Some(s.to_string());
    Data {
        system: Some(System {
            vendor: some("ASUSTeK COMPUTER INC."),
            model: some("ASUS TUF Gaming F15 FX506HC_FX506HC"),
            bios: some("FX506HC.316"),
            cpu: some("11th Gen Intel(R) Core(TM) i5-11400H @ 2.70GHz"),
            threads: 12,
            kernel: some("7.2.15-76070215-generic"),
            os: some("Pop!_OS 24.04 LTS"),
            uptime_s: Some(36_000.0),
            load: Some([0.3, 0.3, 0.2]),
            support: Some(Support { until: "2029-05-31".into(), ..Support::default() }),
        }),
        cpu: Some(Cpu {
            temp_c: Some(63.0),
            temp_idle_c: Some(55.0),
            temp_max_c: Some(100.0),
            mhz: Some(1993.5),
            max_mhz: Some(4500.0),
            base_mhz: Some(2700.0),
            fan_cpu: Some(2300.0),
            fan_gpu: Some(2400.0),
            pkg_throttle: Some(268.0),
            pkg_throttle_ms: None,
            awake_s: Some(36_000.0),
            governor: some("powersave"),
            epp: some("balance_performance"),
        }),
        power: Some(Power {
            on_ac: Some(true),
            tool: Some(ProfileTool::System76Power),
            profile: some("Performance"),
            platform_profile: some("performance"),
            graphics: some("hybrid"),
            asusd: Some(Asusd {
                on_ac: some("Balanced"),
                on_battery: some("Quiet"),
                epp_quiet: some("BalancePower"),
                epp_balanced: some("BalancePerformance"),
                epp_performance: some("Performance"),
            }),
            has_asusctl: true,
        }),
        gpu: Some(Gpu {
            present: true,
            runtime_status: some("active"),
            name: some("NVIDIA GeForce RTX 3050 Laptop GPU"),
            temp_c: Some(53.0),
            power_w: Some(8.1),
            compute_apps: vec!["voxtype".into()],
        }),
        memory: Some(Memory {
            total: Some(16_473_300_992),
            available: Some(7_400_000_000),
            swap_total: Some(12_530_995_200),
            swap_free: Some(12_000_000_000),
            psi_mem_avg300: Some(0.0),
        }),
        battery: Some(Battery {
            present: true,
            model: some("A32-K55"),
            health_pct: Some(55.7),
            capacity_pct: Some(60.0),
            status: some("Not charging"),
            cycles: None,
            power_w: None,
            charge_limit: Some(60.0),
        }),
        disk: Some(Disk {
            root: Some(Space {
                total: 493_408_342_016,
                used: 351_000_000_000,
                free: 109_000_000_000,
                pct: 76.3,
            }),
            block: some("nvme0n1"),
            model: some("INTEL SSDPEKNU512GZ"),
            rotational: Some(false),
            written_since_boot: Some(300_000_000_000),
            smart_device: some("/dev/nvme0"),
            smart: None,
            has_smartctl: true,
            smartctl_install: None,
            temp_c: Some(39.9),
            trim: Some(Trim { enabled: true, schedule: some("daily") }),
        }),
        logs: Some(Logs {
            days: 7,
            journal_since: some("2026-12-07 00:46:00"),
            readable: true,
            has_wifi: true,
            efi_dirty: true,
            efi_device: some("/dev/nvme0n1p1"),
            ..Logs::default()
        }),
        updates: Some(Updates {
            held_back: None,
            packages: Some(0),
            packages_command: some("sudo apt upgrade"),
            flatpak: Some(5),
            has_flatpak: true,
        }),
        release: None,
    }
}
