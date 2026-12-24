//! The root filesystem, the disk behind it and its trim timer.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::{entries, packages, round, smart, text, udisks};
use crate::model::{Disk, Smart, Space, Trim};
use crate::util::{self, read_num, run};

pub(super) fn disk() -> Disk {
    let sys = Path::new("/sys");
    let mounts = mounts();
    let system = system_mount(&parse_mounts(&mounts), &home());
    let block = system.as_ref().and_then(|s| whole_disk(sys, &device_name(s.mount.source)?));
    let has_smartctl = smart::installed("smartctl");
    let mut disk = Disk {
        root: system.as_ref().and_then(|s| space_in(&s.folder)),
        trim: with_discard(trim_timer(), system.is_some_and(|s| s.mount.discards())),
        has_smartctl,
        smartctl_install: if has_smartctl { None } else { packages::install_command("smartmontools") },
        ..disk_from(sys, block)
    };
    // Only an NVMe disk has this device. The model is the kernel's, which the history looks for.
    if let (Some(block), Some(_)) = (&disk.block, &disk.smart_device) {
        disk.smart = udisks::smart(block).map(|smart| Smart { model: disk.model.clone(), ..smart });
    }
    disk
}

/// Not `util::read`: one mounted folder with an odd name must not hide all the others.
fn mounts() -> String {
    std::fs::read("/proc/self/mounts").map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default()
}

/// `/home` itself is a link on some systems.
fn home() -> PathBuf {
    let home = util::home();
    std::fs::canonicalize(&home).unwrap_or(home)
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Mount<'a> {
    source: &'a str,
    folder: &'a str,
    kind: &'a str,
    options: &'a str,
}

impl Mount<'_> {
    /// Room for files on a disk, not an image or a folder in memory.
    fn is_on_disk(&self) -> bool {
        let is_image = matches!(self.kind, "squashfs" | "erofs" | "iso9660");
        let is_pool = matches!(self.kind, "zfs" | "btrfs" | "bcachefs");
        !is_image && (is_pool || self.source.starts_with("/dev/"))
    }

    fn is_read_only(&self) -> bool {
        self.options.split(',').any(|o| o == "ro")
    }

    /// The file system itself tells the SSD which blocks are free ("discard", "discard=async").
    fn discards(&self) -> bool {
        self.options.split(',').any(|o| o == "discard" || o.starts_with("discard="))
    }
}

fn parse_mounts(mounts: &str) -> Vec<Mount<'_>> {
    let parse = |line| {
        let mut fields = str::split_whitespace(line);
        Some(Mount {
            source: fields.next()?,
            folder: fields.next()?,
            kind: fields.next()?,
            options: fields.next()?,
        })
    };
    mounts.lines().filter_map(parse).collect()
}

/// The file system that fills up when the laptop is used, and a folder on it.
#[derive(Debug, PartialEq)]
struct System<'a> {
    folder: PathBuf,
    mount: Mount<'a>,
}

/// Normally `/`. Where the system is a read-only image (Fedora Atomic, SteamOS) `/` is always
/// full and nobody can change that, so the home folder counts there, or else `/var`.
fn system_mount<'a>(mounts: &[Mount<'a>], home: &Path) -> Option<System<'a>> {
    let at = |folder: &Path| {
        // The deepest mount holds the folder, and of several on one folder the last.
        let holds = mounts.iter().filter(|m| folder.starts_with(m.folder));
        let mount = *holds.max_by_key(|m| m.folder.len())?;
        Some(System { folder: folder.to_path_buf(), mount })
    };
    let fills_up = |s: &System| s.mount.is_on_disk() && !s.mount.is_read_only();
    let root = at(Path::new("/"))?;
    if fills_up(&root) {
        return Some(root);
    }
    let other = [home, Path::new("/var")].into_iter().filter_map(at).find(fills_up);
    // Left are a disk that turned read-only after an error and a live system in memory, which
    // are still worth showing, and images, which are not.
    other.or_else(|| Some(root).filter(|r| r.mount.is_on_disk() || !r.mount.is_read_only()))
}

fn space_in(folder: &Path) -> Option<Space> {
    let v = rustix::fs::statvfs(folder).ok()?;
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

/// Kernel name of a mounted device, e.g. "nvme0n1p3" or "dm-0".
fn device_name(source: &str) -> Option<String> {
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
    let mut disks = disks_below(sys, name)?.into_iter();
    disks.next().filter(|_| disks.next().is_none())
}

/// Every disk that a device is made of. `None` if that can't be followed.
fn disks_below(sys: &Path, name: &str) -> Option<BTreeSet<String>> {
    fn follow(sys: &Path, name: &str, steps: u8) -> Option<BTreeSet<String>> {
        let steps = steps.checked_sub(1)?;
        let dir = sys.join("class/block").join(name);
        // A link into the device tree, where a partition sits inside its disk.
        let real = std::fs::canonicalize(&dir).ok()?;
        let parent = real.parent()?;
        if dir.join("partition").exists() {
            return follow(sys, parent.file_name()?.to_str()?, steps);
        }
        let slaves = entries(&dir.join("slaves"));
        if slaves.is_empty() {
            // A virtual device on top of nothing: a loop or RAM disk, as on a live system.
            return (!parent.ends_with("virtual/block")).then(|| BTreeSet::from([name.to_string()]));
        }
        // A thin volume has two parts below it, normally on the same disk.
        let mut disks = BTreeSet::new();
        for slave in &slaves {
            disks.extend(follow(sys, slave.file_name()?.to_str()?, steps)?);
        }
        Some(disks)
    }
    // A limit, so that a broken tree cannot loop forever.
    follow(sys, name, 8)
}

/// Kernel names under which errors of the laptop's own disk appear in the log: the disk behind
/// `/`, its partitions and the volumes on it. Every built-in disk if that one is unknown.
pub(super) fn own_devices() -> BTreeSet<String> {
    let sys = Path::new("/sys");
    let mounts = mounts();
    let system = system_mount(&parse_mounts(&mounts), &home());
    let root = system.and_then(|s| whole_disk(sys, &device_name(s.mount.source)?));
    own_devices_in(sys, root.as_deref())
}

fn own_devices_in(sys: &Path, root: Option<&str>) -> BTreeSet<String> {
    let is_own = |name: &String| {
        disks_below(sys, name).is_some_and(|disks| {
            root.is_none_or(|root| disks.contains(root)) && disks.iter().all(|disk| is_built_in(sys, disk))
        })
    };
    let devices = entries(&sys.join("class/block"));
    let mut own: BTreeSet<String> =
        devices.iter().filter_map(|d| Some(d.file_name()?.to_str()?.to_string())).filter(is_own).collect();
    let controllers: Vec<String> =
        own.iter().filter_map(|n| nvme_controller(n)).map(str::to_string).collect();
    own.extend(controllers);
    own
}

/// Not a USB disk, SD card or CD drive. USB hard disks call themselves not removable, and so do
/// SD cards.
fn is_built_in(sys: &Path, disk: &str) -> bool {
    let dir = sys.join("class/block").join(disk);
    let on_usb = std::fs::canonicalize(&dir)
        .is_ok_and(|real| real.iter().any(|part| part.to_str().is_some_and(|p| p.starts_with("usb"))));
    let is_sd_card = text(dir.join("device/type")).is_some_and(|kind| kind.starts_with("SD"));
    text(dir.join("removable")).as_deref() == Some("0") && !on_usb && !is_sd_card
}

/// "nvme0" from "nvme0n1p3", from the path name "nvme0c0n1" and from "nvme0" itself.
pub(super) fn nvme_controller(name: &str) -> Option<&str> {
    let digits = name.strip_prefix("nvme")?.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 { None } else { name.get(.."nvme".len() + digits) }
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

/// A file system that discards by itself needs no timer.
fn with_discard(timer: Option<Trim>, discards: bool) -> Option<Trim> {
    if discards && !timer.as_ref().is_some_and(|t| t.enabled) {
        return Some(Trim { enabled: true, schedule: None });
    }
    timer
}

fn trim_timer() -> Option<Trim> {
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
                ("devices/virtual/block/loop0/removable", "0"),
                ("devices/pci/nvme0n1/removable", "0"),
                ("devices/pci/sda/removable", "0"),
                ("devices/pci/sr0/removable", "1"),
                ("devices/pci/usb2/2-1/sdb/removable", "0"),
                ("devices/pci/usb2/2-1/sdb/sdb1/partition", "1"),
                ("devices/virtual/block/dm-6/slaves/sdb1", ""),
                ("devices/pci/mmcblk0/removable", "0"),
                ("devices/pci/mmcblk0/device/type", "SD"),
                ("devices/pci/mmcblk1/removable", "0"),
                ("devices/pci/mmcblk1/device/type", "MMC"),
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
            "pci/sr0",
            "pci/usb2/2-1/sdb",
            "pci/usb2/2-1/sdb/sdb1",
            "virtual/block/dm-6",
            "pci/mmcblk0",
            "pci/mmcblk1",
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

    fn own(root: Option<&str>) -> Vec<String> {
        own_devices_in(block_tree().path(), root).into_iter().collect()
    }

    #[test]
    fn own_devices_are_those_on_the_root_disk() {
        let names = ["dm-0", "dm-1", "dm-2", "dm-4", "nvme0", "nvme0n1", "nvme0n1p3", "nvme0n1p4"];
        assert_eq!(own(Some("nvme0n1")), names);
        assert_eq!(own(Some("mmcblk1")), ["mmcblk1"]);
    }

    #[test]
    fn with_an_unknown_root_disk_every_built_in_disk_is_own() {
        let names = own(None);
        for built_in in ["nvme0", "nvme0n1p3", "dm-1", "sda", "md0p1", "mmcblk1"] {
            assert!(names.iter().any(|n| n == built_in), "{built_in}");
        }
        for other in ["sdb", "sdb1", "dm-6", "mmcblk0", "sr0", "loop0"] {
            assert!(!names.iter().any(|n| n == other), "{other}");
        }
    }

    #[test]
    fn nvme_controller_names() {
        for name in ["nvme0", "nvme0n1", "nvme0n1p3", "nvme0c0n1"] {
            assert_eq!(nvme_controller(name), Some("nvme0"), "{name}");
        }
        assert_eq!(nvme_controller("nvme12n1"), Some("nvme12"));
        for name in ["nvme", "nvme-pci", "sda", ""] {
            assert_eq!(nvme_controller(name), None, "{name}");
        }
    }

    /// The folder that is measured, and the source of its file system.
    fn measured(mounts: &str) -> Option<(String, String)> {
        let system = system_mount(&parse_mounts(mounts), Path::new("/var/home/x"))?;
        Some((system.folder.to_str()?.to_string(), system.mount.source.to_string()))
    }

    #[test]
    fn a_normal_root_is_measured_as_it_is() {
        for (root, source) in [
            ("/dev/nvme0n1p3 / ext4 rw,noatime,errors=remount-ro 0 0", "/dev/nvme0n1p3"),
            ("/dev/nvme0n1p3 / btrfs rw,compress=zstd:1,subvol=/root 0 0", "/dev/nvme0n1p3"),
            ("/dev/mapper/luks-1 / xfs rw 0 0", "/dev/mapper/luks-1"),
            ("rpool/ROOT/main / zfs rw,xattr,posixacl 0 0", "rpool/ROOT/main"),
            // Mounted over an earlier one.
            ("rootfs / rootfs rw 0 0\n/dev/sda2 / ext4 rw 0 0", "/dev/sda2"),
            // Turned read-only after an error, a container, and a live system in memory.
            ("/dev/sda2 / ext4 ro,errors=remount-ro 0 0", "/dev/sda2"),
            ("overlay / overlay rw,lowerdir=/a 0 0", "overlay"),
        ] {
            assert_eq!(measured(root), Some(("/".into(), source.into())), "{root}");
        }
        let home_apart = "/dev/sda2 / ext4 rw 0 0\n/dev/sdb1 /var/home ext4 rw 0 0";
        assert_eq!(measured(home_apart), Some(("/".into(), "/dev/sda2".into())));
    }

    #[test]
    fn a_read_only_image_is_not_measured() {
        let atomic = "\
composefs / overlay ro,relatime,lowerdir+=/run/ostree/.private/cfsroot-lower 0 0
/dev/dm-0 /sysroot btrfs ro,discard=async,subvol=/root 0 0
/dev/dm-0 /var btrfs rw,discard=async,subvol=/var 0 0
/dev/dm-0 /var/home btrfs rw,discard=async,subvol=/home 0 0
tmpfs /tmp tmpfs rw 0 0";
        assert_eq!(measured(atomic), Some(("/var/home/x".into(), "/dev/dm-0".into())));
        let two_systems =
            "/dev/sda4 / btrfs ro 0 0\n/dev/sda6 /var ext4 rw 0 0\n/dev/sda8 /var/home ext4 rw 0 0";
        assert_eq!(measured(two_systems), Some(("/var/home/x".into(), "/dev/sda8".into())));
        let home_on_a_server = "none / tmpfs rw 0 0\nnas:/h /var/home nfs rw 0 0\n/dev/sda6 /var ext4 rw 0 0";
        assert_eq!(measured(home_on_a_server), Some(("/var".into(), "/dev/sda6".into())));
        assert_eq!(measured("/dev/loop0 / squashfs ro 0 0"), None);
        assert_eq!(measured("composefs / overlay ro 0 0\ntmpfs /var tmpfs rw 0 0"), None);
        assert_eq!(measured(""), None);
        assert_eq!(measured("odd line\n\n"), None);
    }

    #[test]
    fn device_names() {
        assert_eq!(device_name("/dev/nvme9n9p9").as_deref(), Some("nvme9n9p9"));
        assert_eq!(device_name("rpool/ROOT/main"), None);
        assert_eq!(device_name("overlay"), None);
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

    #[test]
    fn a_file_system_that_discards_needs_no_timer() {
        let discards = |options| {
            let line = format!("/dev/sda2 / btrfs {options} 0 0");
            parse_mounts(&line)[0].discards()
        };
        assert!(discards("rw,discard=async,subvol=/") && discards("rw,discard") && !discards("rw,nodiscard"));
        let (on, off) = (Trim { enabled: true, schedule: Some("weekly".into()) }, Trim::default());
        assert_eq!(with_discard(Some(on.clone()), true), Some(on));
        assert_eq!(with_discard(Some(off.clone()), true), Some(Trim { enabled: true, schedule: None }));
        assert_eq!(with_discard(None, true), Some(Trim { enabled: true, schedule: None }));
        assert_eq!(with_discard(Some(off.clone()), false), Some(off));
        assert_eq!(with_discard(None, false), None);
    }
}
