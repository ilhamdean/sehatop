//! The root filesystem, the disk behind it and its trim timer.

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::{entries, round, text};
use crate::model::{Disk, Space, Trim};
use crate::util::{read_num, run};

pub(super) fn disk() -> Disk {
    let block = root_device(&text("/proc/self/mounts").unwrap_or_default())
        .and_then(|device| whole_disk(Path::new("/sys"), &device));
    Disk { root: root_space(), trim: trim(), ..disk_from(Path::new("/sys"), block) }
}

fn root_space() -> Option<Space> {
    let v = rustix::fs::statvfs("/").ok()?;
    space(v.f_frsize, v.f_blocks, v.f_bfree, v.f_bavail)
}

fn space(block_size: u64, blocks: u64, free: u64, available: u64) -> Option<Space> {
    let bytes = |n: u64| n.saturating_mul(block_size);
    let used = bytes(blocks.saturating_sub(free));
    let free = bytes(available);
    let usable = used.saturating_add(free);
    (usable > 0).then(|| Space {
        total: bytes(blocks),
        used,
        free,
        pct: round(used as f64 / usable as f64 * 100.0, 1),
    })
}

/// Kernel name of the device mounted at `/`, e.g. "nvme0n1p3" or "dm-0".
fn root_device(mounts: &str) -> Option<String> {
    // Later lines are mounted over earlier ones.
    let source = mounts.lines().rev().find_map(|line| {
        let mut fields = line.split_whitespace();
        let source = fields.next()?;
        (fields.next()? == "/").then_some(source)
    })?;
    if !source.starts_with("/dev/") {
        return None;
    }
    // /dev/mapper/name is a link to /dev/dm-N.
    let real = std::fs::canonicalize(source).unwrap_or_else(|_| PathBuf::from(source));
    real.file_name()?.to_str().map(str::to_string)
}

/// The disk under a partition or an encrypted or logical volume. `None` if there are several
/// (RAID, a volume over two disks) or the device is unknown (such as "/dev/root").
fn whole_disk(sys: &Path, name: &str) -> Option<String> {
    // A limit, so that a broken tree cannot loop forever.
    disk_below(sys, name, 8)
}

fn disk_below(sys: &Path, name: &str, steps: u8) -> Option<String> {
    let steps = steps.checked_sub(1)?;
    let dir = sys.join("class/block").join(name);
    // A link into the device tree, where a partition sits inside its disk.
    let real = std::fs::canonicalize(&dir).ok()?;
    let parent = real.parent()?;
    if dir.join("partition").exists() {
        return disk_below(sys, parent.file_name()?.to_str()?, steps);
    }
    let slaves = entries(&dir.join("slaves"));
    if slaves.is_empty() {
        // A virtual device on top of nothing: a loop or RAM disk, as on a live system.
        return (!parent.ends_with("virtual/block")).then(|| name.to_string());
    }
    // A thin volume has two parts below it, normally on the same disk.
    let mut disks = slaves.iter().map(|s| disk_below(sys, s.file_name()?.to_str()?, steps));
    let first = disks.next()??;
    disks.all(|disk| disk.as_ref() == Some(&first)).then_some(first)
}

fn disk_from(sys: &Path, block: Option<String>) -> Disk {
    let dir = block.as_ref().map(|b| sys.join("block").join(b));
    let file = |name: &str| text(dir.as_ref()?.join(name));
    // Field 7 of `stat` counts written sectors of 512 bytes.
    let written = file("stat").and_then(|s| s.split_whitespace().nth(6)?.parse::<u64>().ok());
    Disk {
        model: file("device/model"),
        rotational: file("queue/rotational").map(|r| r == "1"),
        written_since_boot: written.and_then(|s| s.checked_mul(512)),
        smart_device: block.as_deref().and_then(smart_device),
        temp_c: disk_temp(sys, block.as_deref()),
        block,
        ..Disk::default()
    }
}

/// "nvme0n1" is namespace 1 of the controller "/dev/nvme0".
fn smart_device(block: &str) -> Option<String> {
    let rest = block.strip_prefix("nvme")?;
    let (controller, namespace) = rest.split_once('n')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    (digits(controller) && digits(namespace)).then(|| format!("/dev/nvme{controller}"))
}

fn disk_temp(sys: &Path, block: Option<&str>) -> Option<f64> {
    let read = |dir: &PathBuf| read_num(dir.join("temp1_input")).map(|t| t / 1000.0);
    if let Some(block) = block {
        // The sensor is in `device/hwmonN` or `device/hwmon/hwmonN`, depending on the driver.
        let device = sys.join("block").join(block).join("device");
        let own = [device.join("hwmon"), device].iter().flat_map(|d| entries(d)).find_map(|d| read(&d));
        // Another NVMe's sensor says nothing about a SATA disk.
        if own.is_some() || !block.starts_with("nvme") {
            return own;
        }
    }
    // Older kernels don't link the sensor to its disk. With two of them it stays unclear.
    let hwmons = entries(&sys.join("class/hwmon"));
    let mut nvme = hwmons.iter().filter(|d| text(d.join("name")).as_deref() == Some("nvme"));
    let only = nvme.next()?;
    if nvme.next().is_some() { None } else { read(only) }
}

fn trim() -> Option<Trim> {
    let out = run(
        &[
            "systemctl",
            "show",
            "fstrim.timer",
            "-p",
            "UnitFileState",
            "-p",
            "ActiveState",
            "-p",
            "TimersCalendar",
        ],
        Duration::from_secs(5),
    );
    if out.ok() { parse_trim(&out.stdout) } else { None }
}

/// A timer that does not exist reads as inactive. In a container systemctl succeeds without
/// printing anything, which says nothing about the disk.
fn parse_trim(show: &str) -> Option<Trim> {
    let get = |key: &str| show.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix('='));
    let active = get("ActiveState")? == "active";
    Some(Trim {
        enabled: active && get("UnitFileState") == Some("enabled"),
        schedule: get("TimersCalendar").and_then(parse_schedule),
    })
}

/// `{ OnCalendar=*-*-* 00:00:00 ; next_elapse=... }`
fn parse_schedule(calendar: &str) -> Option<String> {
    let spec = match calendar.split_once("OnCalendar=") {
        Some((_, rest)) => rest.split(';').next().unwrap_or(rest),
        None => calendar,
    };
    let spec = spec.trim();
    Some(match spec {
        "" => return None,
        "*-*-* 00:00:00" | "daily" => "daily".to_string(),
        "Mon *-*-* 00:00:00" | "weekly" => "weekly".to_string(),
        other => other.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect::write_tree;
    use std::os::unix::fs::symlink;

    /// `class/block` holds links into the device tree, where a partition sits inside its disk.
    fn block_tree() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write_tree(
            root,
            &[
                ("devices/pci/nvme0n1/size", "1"),
                ("devices/pci/nvme0n1/nvme0n1p3/partition", "3"),
                ("devices/pci/nvme0n1/nvme0n1p4/partition", "4"),
                ("devices/pci/sda/size", "1"),
                ("devices/virtual/block/dm-0/slaves/nvme0n1p3", ""),
                ("devices/virtual/block/dm-1/slaves/dm-0", ""),
                ("devices/virtual/block/dm-2/slaves/nvme0n1p3", ""),
                ("devices/virtual/block/dm-2/slaves/sda", ""),
                ("devices/virtual/block/dm-3/size", "1"),
                ("devices/virtual/block/dm-4/slaves/dm-0", ""),
                ("devices/virtual/block/dm-4/slaves/nvme0n1p4", ""),
                ("devices/virtual/block/dm-5/slaves/dm-5", ""),
                ("devices/virtual/block/md0/slaves/sda", ""),
                ("devices/virtual/block/md0/md0p1/partition", "1"),
                ("devices/virtual/block/loop0/size", "1"),
            ],
        );
        std::fs::create_dir_all(root.join("class/block")).unwrap();
        for path in [
            "pci/nvme0n1",
            "pci/nvme0n1/nvme0n1p3",
            "pci/nvme0n1/nvme0n1p4",
            "pci/sda",
            "virtual/block/dm-0",
            "virtual/block/dm-1",
            "virtual/block/dm-2",
            "virtual/block/dm-3",
            "virtual/block/dm-4",
            "virtual/block/dm-5",
            "virtual/block/md0",
            "virtual/block/md0/md0p1",
            "virtual/block/loop0",
        ] {
            let target = root.join("devices").join(path);
            symlink(&target, root.join("class/block").join(target.file_name().unwrap())).unwrap();
        }
        dir
    }

    #[test]
    fn follows_partitions_and_volumes_to_one_disk() {
        let dir = block_tree();
        let disk = |name| whole_disk(dir.path(), name);
        assert_eq!(disk("sda").as_deref(), Some("sda"));
        assert_eq!(disk("nvme0n1p3").as_deref(), Some("nvme0n1"));
        // LUKS, then LVM on LUKS.
        assert_eq!(disk("dm-0").as_deref(), Some("nvme0n1"));
        assert_eq!(disk("dm-1").as_deref(), Some("nvme0n1"));
        // Two parts on the same disk, and a partition of a RAID with one disk left.
        assert_eq!(disk("dm-4").as_deref(), Some("nvme0n1"));
        assert_eq!(disk("md0p1").as_deref(), Some("sda"));
    }

    #[test]
    fn unclear_layouts_give_no_disk() {
        let dir = block_tree();
        // Two disks, nothing below, a loop, a live system, and names that sysfs does not know.
        for name in ["dm-2", "dm-3", "dm-5", "loop0", "root", "missing"] {
            assert_eq!(whole_disk(dir.path(), name), None, "{name}");
        }
    }

    #[test]
    fn root_device_is_the_last_mount_on_slash() {
        let mounts = "rootfs / rootfs rw 0 0\n/dev/nvme9n9p9 / btrfs rw,subvol=/root 0 0\n";
        assert_eq!(root_device(mounts).as_deref(), Some("nvme9n9p9"));
        assert_eq!(root_device("overlay / overlay rw 0 0"), None);
        assert_eq!(root_device(""), None);
    }

    #[test]
    fn space_counts_reserved_blocks_like_df() {
        let s = space(1000, 100, 30, 20).unwrap();
        assert_eq!((s.total, s.used, s.free, s.pct), (100_000, 70_000, 20_000, 77.8));
        assert_eq!(space(4096, 0, 0, 0), None);
    }

    #[test]
    fn smart_is_only_for_nvme() {
        assert_eq!(smart_device("nvme10n2").as_deref(), Some("/dev/nvme10"));
        assert_eq!(smart_device("sda"), None);
        assert_eq!(smart_device("nvme0"), None);
    }

    #[test]
    fn disk_details_and_temperature() {
        let dir = tempfile::tempdir().unwrap();
        write_tree(
            dir.path(),
            &[
                ("block/nvme0n1/device/model", "SOME SSD  "),
                ("block/nvme0n1/device/hwmon3/temp1_input", "39850"),
                ("block/nvme0n1/queue/rotational", "0"),
                ("block/nvme0n1/stat", "1 2 3 4 5 6 1000 8"),
                ("block/sda/queue/rotational", "1"),
                ("class/hwmon/hwmon0/name", "nvme"),
                ("class/hwmon/hwmon0/temp1_input", "50000"),
            ],
        );
        let d = disk_from(dir.path(), Some("nvme0n1".into()));
        assert_eq!(d.model.as_deref(), Some("SOME SSD"));
        assert_eq!((d.rotational, d.written_since_boot, d.temp_c), (Some(false), Some(512_000), Some(39.85)));
        let sata = disk_from(dir.path(), Some("sda".into()));
        assert_eq!((sata.rotational, sata.temp_c, sata.smart_device), (Some(true), None, None));
        write_tree(dir.path(), &[("block/sda/device/hwmon/hwmon4/temp1_input", "31000")]);
        assert_eq!(disk_temp(dir.path(), Some("sda")), Some(31.0));
    }

    #[test]
    fn a_sensor_without_a_link_counts_only_when_there_is_one() {
        let dir = tempfile::tempdir().unwrap();
        write_tree(
            dir.path(),
            &[("class/hwmon/hwmon0/name", "nvme"), ("class/hwmon/hwmon0/temp1_input", "50000")],
        );
        assert_eq!(disk_temp(dir.path(), Some("nvme0n1")), Some(50.0));
        write_tree(
            dir.path(),
            &[("class/hwmon/hwmon1/name", "nvme"), ("class/hwmon/hwmon1/temp1_input", "60000")],
        );
        assert_eq!(disk_temp(dir.path(), Some("nvme0n1")), None);
    }

    #[test]
    fn a_disk_that_was_not_found_has_no_details() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(disk_from(dir.path(), None), Disk::default());
        assert_eq!(
            disk_from(dir.path(), Some("vda".into())),
            Disk { block: Some("vda".into()), ..Disk::default() }
        );
    }

    #[test]
    fn trim_timer() {
        let weekly = "TimersCalendar={ OnCalendar=Mon *-*-* 00:00:00 ; next_elapse=Mon }\n\
                      ActiveState=active\nUnitFileState=enabled\n";
        let trim = |enabled, schedule: Option<&str>| Trim { enabled, schedule: schedule.map(str::to_string) };
        assert_eq!(parse_trim(weekly), Some(trim(true, Some("weekly"))));
        // What systemctl prints for a timer that does not exist.
        assert_eq!(parse_trim("ActiveState=inactive\nUnitFileState=\n"), Some(trim(false, None)));
        assert_eq!(parse_trim(""), None);
        assert_eq!(parse_schedule("{ OnCalendar=*-*-* 00:00:00 ; }").as_deref(), Some("daily"));
        assert_eq!(parse_schedule("{ OnCalendar=*-*-01 03:00:00 ; }").as_deref(), Some("*-*-01 03:00:00"));
    }
}
