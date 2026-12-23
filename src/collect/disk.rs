//! The root filesystem, the disk behind it and its trim timer.

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::{entries, round, text};
use crate::model::{Disk, Space, Trim};
use crate::util::{read_num, run};

pub(super) fn disk() -> Disk {
    let block = root_device(&text("/proc/self/mounts").unwrap_or_default())
        .and_then(|dev| whole_disk(Path::new("/sys"), &dev));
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

/// The disk under a partition or an encrypted or logical volume. `None` if there is more than
/// one disk or the device is unknown (such as "/dev/root").
fn whole_disk(sys: &Path, device: &str) -> Option<String> {
    let mut name = device.to_string();
    // A limit, so that a broken tree cannot loop forever.
    for _ in 0..8 {
        let dir = sys.join("class/block").join(&name);
        if !dir.exists() {
            return None;
        }
        match entries(&dir.join("slaves")).as_slice() {
            [] if name.starts_with("dm-") => return None,
            [] if dir.join("partition").exists() => {
                let real = std::fs::canonicalize(&dir).ok()?;
                return real.parent()?.file_name()?.to_str().map(str::to_string);
            }
            [] => return Some(name),
            [only] => name = only.file_name()?.to_str()?.to_string(),
            _ => return None,
        }
    }
    None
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
    let own = block.and_then(|b| {
        entries(&sys.join("block").join(b).join("device"))
            .iter()
            .find_map(|d| d.file_name()?.to_str()?.starts_with("hwmon").then(|| read(d))?)
    });
    // Another NVMe's sensor says nothing about a SATA disk.
    if own.is_some() || block.is_some_and(|b| !b.starts_with("nvme")) {
        return own;
    }
    let hwmons = entries(&sys.join("class/hwmon"));
    hwmons.iter().find(|d| text(d.join("name")).as_deref() == Some("nvme")).and_then(read)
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
    out.ok().then(|| parse_trim(&out.stdout))
}

fn parse_trim(show: &str) -> Trim {
    let get = |key: &str| show.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix('='));
    Trim {
        enabled: get("UnitFileState") == Some("enabled") && get("ActiveState") == Some("active"),
        schedule: get("TimersCalendar").and_then(parse_schedule),
    }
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
                ("devices/nvme0n1/size", "1"),
                ("devices/nvme0n1/nvme0n1p3/partition", "3"),
                ("devices/sda/size", "1"),
                ("devices/dm-0/slaves/nvme0n1p3", ""),
                ("devices/dm-1/slaves/dm-0", ""),
                ("devices/dm-2/slaves/nvme0n1p3", ""),
                ("devices/dm-2/slaves/sda", ""),
                ("devices/dm-3/size", "1"),
            ],
        );
        std::fs::create_dir_all(root.join("class/block")).unwrap();
        for (name, path) in [
            ("nvme0n1", "nvme0n1"),
            ("nvme0n1p3", "nvme0n1/nvme0n1p3"),
            ("sda", "sda"),
            ("dm-0", "dm-0"),
            ("dm-1", "dm-1"),
            ("dm-2", "dm-2"),
            ("dm-3", "dm-3"),
        ] {
            symlink(root.join("devices").join(path), root.join("class/block").join(name)).unwrap();
        }
        dir
    }

    #[test]
    fn follows_partitions_and_device_mapper_to_one_disk() {
        let dir = block_tree();
        let disk = |name| whole_disk(dir.path(), name);
        assert_eq!(disk("sda").as_deref(), Some("sda"));
        assert_eq!(disk("nvme0n1p3").as_deref(), Some("nvme0n1"));
        // LUKS, then LVM on LUKS.
        assert_eq!(disk("dm-0").as_deref(), Some("nvme0n1"));
        assert_eq!(disk("dm-1").as_deref(), Some("nvme0n1"));
    }

    #[test]
    fn unclear_layouts_give_no_disk() {
        let dir = block_tree();
        for name in ["dm-2", "dm-3", "root", "missing"] {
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
    }

    #[test]
    fn trim_timer() {
        let t = parse_trim(
            "TimersCalendar={ OnCalendar=Mon *-*-* 00:00:00 ; next_elapse=Mon }\nActiveState=active\n\
             UnitFileState=enabled\n",
        );
        assert_eq!((t.enabled, t.schedule.as_deref()), (true, Some("weekly")));
        let off = parse_trim("ActiveState=inactive\nUnitFileState=\n");
        assert_eq!((off.enabled, off.schedule), (false, None));
        assert_eq!(parse_schedule("{ OnCalendar=*-*-* 00:00:00 ; }").as_deref(), Some("daily"));
        assert_eq!(parse_schedule("{ OnCalendar=*-*-01 03:00:00 ; }").as_deref(), Some("*-*-01 03:00:00"));
    }
}
