//! What a command in the real terminal did, in words. "Done" would leave the user guessing.

use super::text::sentence;
use crate::lang::Lang;
use crate::model::Smart;

/// `result` is what came out of the command, with a sentence if it didn't work.
pub fn of_command(command: &str, result: Result<(), String>, lang: Lang) -> Result<String, String> {
    let (done, not_done) = words(command, lang);
    match result {
        Ok(()) => Ok(done),
        Err(why) => Err(format!("{not_done} {}", sentence(&why)).trim_start().to_string()),
    }
}

/// What is true after this command when it worked, and what may still be as it was when it didn't.
fn words(command: &str, lang: Lang) -> (String, &'static str) {
    let has = |part: &str| command.contains(part);
    let (done, not_done) = if has("fsck.vfat") {
        (
            lang.t(
                "The boot partition is repaired. Its line goes away after the next restart.",
                "Partisi boot sudah diperbaiki. Barisnya hilang setelah restart berikutnya.",
            ),
            lang.t("The boot partition may not be repaired yet.", "Partisi boot mungkin belum diperbaiki."),
        )
    } else if has("fstrim.timer") {
        (
            lang.t("TRIM runs regularly from now on.", "Mulai sekarang TRIM berjalan berkala."),
            lang.t("TRIM is still off.", "TRIM masih mati."),
        )
    } else if has("usermod") {
        (
            lang.t(
                "You can read the system log once you have signed out and in again.",
                "Kamu bisa membaca log sistem setelah keluar lalu masuk lagi.",
            ),
            lang.t("You still can't read the system log.", "Kamu masih belum bisa membaca log sistem."),
        )
    } else if has("systemctl --failed") {
        (
            lang.t(
                "That was only the list, nothing has changed.",
                "Tadi cuma daftarnya, tidak ada yang berubah.",
            ),
            lang.t("The list may not be complete.", "Daftarnya mungkin tidak lengkap."),
        )
    } else if has("smartmontools") {
        (
            lang.t(
                "smartmontools is installed. Now the SSD's health can be read here.",
                "smartmontools sudah terpasang. Sekarang kondisi SSD bisa dibaca di sini.",
            ),
            lang.t("smartmontools was not installed.", "smartmontools belum terpasang."),
        )
    } else if has("charge_control_end_threshold") {
        let limit = command.split_whitespace().nth(1).unwrap_or_default();
        // Without a limit there is nothing to forget.
        let done = if limit == "100" {
            lang.t("The battery is charged to 100% again.", "Baterai diisi sampai 100% lagi.").to_string()
        } else {
            lang.t(
                format!("The charge limit is {limit}% now. Most laptops forget it after a restart."),
                format!("Batas isi daya sekarang {limit}%. Di kebanyakan laptop ini hilang setelah restart."),
            )
        };
        return (done, lang.t("The charge limit was not changed.", "Batas isi daya tidak berubah."));
    } else if has("asusd.ron") {
        (
            lang.t(
                "The ASUS service is back to its normal setting.",
                "Layanan ASUS sudah kembali ke setelan normal.",
            ),
            lang.t(
                "The setting of the ASUS service may be the same as before.",
                "Setelan layanan ASUS mungkin masih sama.",
            ),
        )
    } else if has("graphics hybrid") {
        (
            lang.t(
                "Hybrid graphics start with the next restart.",
                "Grafis hybrid mulai dipakai setelah restart.",
            ),
            lang.t("The graphics mode was not changed.", "Mode grafis tidak berubah."),
        )
    } else if ["upgrade", "update", "-Syu"].into_iter().any(has) {
        (
            // Saying no to a question of flatpak looks the same as saying yes.
            lang.t(
                "The update has run. sehatop counts again what is left.",
                "Pembaruan sudah dijalankan. sehatop menghitung lagi sisanya.",
            ),
            lang.t("Some updates may not be installed.", "Mungkin ada pembaruan yang belum terpasang."),
        )
    } else {
        (lang.t("The command ended without an error.", "Perintahnya berjalan tanpa kesalahan."), "")
    };
    (done.to_string(), not_done)
}

/// The health log of the SSD was read.
pub fn of_smart(smart: &Smart, lang: Lang) -> String {
    match smart.percentage_used.map(|used| lang.num(used, 0)) {
        Some(used) => lang.t(
            format!("The SSD's health is read: {used}% worn."),
            format!("Kondisi SSD sudah dibaca: aus {used}%."),
        ),
        None => lang
            .t(
                "The SSD's health is read, but not how worn it is.",
                "Kondisi SSD sudah dibaca, tapi tidak ada angka ausnya.",
            )
            .to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::checks::{ActionKind, evaluate};
    use crate::known::Known;
    use crate::lang::Lang::{En, Id};
    use crate::model::{Data, sample};

    /// The commands that the checks offer on different laptops.
    fn commands() -> BTreeSet<String> {
        let changes: [fn(&mut Data); 4] = [
            |data| {
                let logs = data.logs.as_mut().unwrap();
                (logs.efi_dirty, logs.efi_device) = (true, Some("/dev/nvme0n1p1".into()));
                logs.failed_units = vec!["a.service".into()];
                data.power.as_mut().unwrap().graphics = Some("nvidia".into());
            },
            |data| {
                data.logs.as_mut().unwrap().readable = false;
                data.logs.as_mut().unwrap().failed_units.clear();
                data.disk.as_mut().unwrap().trim.as_mut().unwrap().enabled = false;
            },
            |data| {
                let disk = data.disk.as_mut().unwrap();
                (disk.smart, disk.has_smartctl) = (None, false);
                disk.smartctl_install = Some("sudo apt install smartmontools".into());
            },
            |data| {
                let power = data.power.as_mut().unwrap();
                (power.on_ac, power.has_asusctl) = (Some(true), false);
                power.asusd.get_or_insert_default().epp_balanced = Some("Performance".into());
                data.battery.as_mut().unwrap().charge_limit = Some(100.0);
            },
        ];
        let mut commands = BTreeSet::new();
        for change in changes {
            let mut data = sample();
            change(&mut data);
            for check in evaluate(&data, &[], &Known::default(), En) {
                commands.extend(check.detail.actions.into_iter().filter_map(|action| match action.kind {
                    ActionKind::Terminal { command, .. } => Some(command),
                    _ => None,
                }));
            }
        }
        commands
    }

    #[test]
    fn every_command_ends_with_a_sentence_of_its_own() {
        let commands = commands();
        let mut endings = BTreeSet::new();
        for command in &commands {
            for lang in [En, Id] {
                let (done, not_done) = words(command, lang);
                assert!(!not_done.is_empty(), "nothing is said about {command}");
                for text in [&done[..], not_done] {
                    assert!(text.ends_with('.') && text.chars().count() <= 90, "{text}");
                    endings.insert(text.to_string());
                }
            }
        }
        assert_eq!((commands.len(), endings.len()), (9, 9 * 4), "{commands:#?}");
    }

    #[test]
    fn a_failed_command_tells_what_was_not_done() {
        let ending =
            |command: &str, lang| of_command(command, Err("The command did not finish".into()), lang);
        let trim = "sudo systemctl enable --now fstrim.timer";
        assert_eq!(ending(trim, En), Err("TRIM is still off. The command did not finish.".into()));
        assert_eq!(ending("true", En), Err("The command did not finish.".into()));
        let limit = "echo 100 | sudo tee /sys/class/power_supply/BAT*/charge_control_end_threshold";
        assert_eq!(of_command(limit, Ok(()), Id), Ok("Baterai diisi sampai 100% lagi.".into()));
    }
}
