//! Updates that wait to be installed.

use super::{Action, ActionKind, Check, Input, Level, Measurement, asks_password, counted};
use crate::lang::Lang;
use crate::model::{Release, Updates};
use crate::update::RUNNING;

pub(super) fn updates(input: &Input) -> Option<Check> {
    let lang = input.lang;
    let updates = input.data.updates.as_ref()?;
    let release = input.data.release.as_ref();
    let newer = release.filter(|release| release.version > RUNNING);
    let total = match (updates.packages, updates.flatpak, newer) {
        (None, None, None) => return None,
        (packages, flatpak, newer) => {
            let system = packages.unwrap_or(0).saturating_add(flatpak.unwrap_or(0));
            system.saturating_add(u32::from(newer.is_some()))
        }
    };
    let held_back = updates.held_back.unwrap_or(0);
    let name = lang.t("Updates", "Pembaruan");
    let word = if total == 1 { "update" } else { "updates" };
    let value = counted(total, lang.t(word, "update"), lang);
    let (level, sentence, text) = if total > 0 {
        let text = lang.t(
            "Updates fix bugs and security holes, so don't leave them for long.",
            "Pembaruan memperbaiki bug dan celah keamanan, jadi jangan ditunda terlalu lama.",
        );
        (Level::Suggestion, waiting(updates, lang), text)
    } else if held_back > 0 {
        let text = lang.t(
            "Some packages have a newer version that the normal update doesn't install yet. Often it is \
             given out in steps and comes by itself in the next days.",
            "Beberapa paket punya versi baru yang belum dipasang oleh pembaruan biasa. Sering kali \
             versi itu dibagikan bertahap dan datang sendiri dalam beberapa hari.",
        );
        (Level::Good, lang.t("Nothing to install now", "Belum ada yang perlu dipasang"), text)
    } else {
        let text = lang.t(
            "Nothing new was waiting when the system last looked for updates.",
            "Tidak ada yang baru saat sistem terakhir kali memeriksa pembaruan.",
        );
        (Level::Good, up_to_date(updates, lang), text)
    };
    let mut check = Check::new("updates", level, name, sentence, value);
    check.detail.text = text.to_string();
    check.detail.actions.extend(install(updates, lang));
    check.detail.actions.extend(newer.map(|release| update_sehatop(release, lang)));
    let count = |n: Option<u32>| match n {
        Some(n) => lang.num(f64::from(n), 0),
        None => lang.t("not checked", "belum dicek").to_string(),
    };
    check.detail.measurements = vec![
        Measurement::new(lang.t("System packages", "Paket sistem"), count(updates.packages), ""),
        Measurement::new(lang.t("Flatpak apps", "Aplikasi Flatpak"), count(updates.flatpak), ""),
    ];
    if held_back > 0 {
        let name = lang.t("Held back", "Ditahan");
        check.detail.measurements.push(Measurement::new(name, count(Some(held_back)), ""));
    }
    let note = match (newer, release) {
        (Some(Release { version, .. }), _) => {
            lang.t(format!("{version} is out"), format!("sudah ada {version}"))
        }
        (None, Some(_)) => lang.t("the newest version", "versi terbaru").to_string(),
        (None, None) => String::new(),
    };
    check.detail.measurements.push(Measurement::new("sehatop", RUNNING.to_string(), note));
    Some(check)
}

/// System packages are more than apps, so "apps" is only right when they are all from Flatpak.
fn waiting(updates: &Updates, lang: Lang) -> &'static str {
    let some = |count: Option<u32>| count.is_some_and(|n| n > 0);
    match (some(updates.packages), some(updates.flatpak)) {
        (true, _) => lang.t("Some packages can be updated", "Ada yang bisa diperbarui"),
        (false, true) => lang.t("Some apps can be updated", "Ada yang bisa diperbarui"),
        (false, false) => lang.t("A new sehatop is out", "Ada sehatop versi baru"),
    }
}

/// Only speaks for what could be checked.
fn up_to_date(updates: &Updates, lang: Lang) -> &'static str {
    match (updates.packages, updates.flatpak) {
        (Some(_), Some(_)) => lang.t("Everything is up to date", "Semuanya sudah terbaru"),
        (Some(_), None) => lang.t("System packages are up to date", "Paket sistem sudah terbaru"),
        _ => lang.t("Flatpak apps are up to date", "Flatpak sudah versi terbaru"),
    }
}

/// Only what has updates waiting: `sudo` for nothing would be a password for nothing.
fn install(updates: &Updates, lang: Lang) -> Option<Action> {
    let packages = updates.packages_command.as_deref().filter(|_| updates.packages.is_some_and(|n| n > 0));
    let flatpak = updates.flatpak.filter(|n| *n > 0).map(|_| "flatpak update");
    let commands: Vec<&str> = packages.into_iter().chain(flatpak).collect();
    if commands.is_empty() {
        return None;
    }
    let terminal = lang.t("opens the terminal", "buka terminal");
    let hint = if packages.is_some() { asks_password(lang) } else { terminal };
    Some(Action::terminal(
        lang.t("Install the updates", "Pasang pembaruannya"),
        hint,
        commands.join(" && "),
        lang.t(
            "Shows what will be updated and asks you before it starts.",
            "Menampilkan apa saja yang akan diperbarui, lalu bertanya dulu sebelum mulai.",
        ),
    ))
}

fn update_sehatop(release: &Release, lang: Lang) -> Action {
    let version = release.version;
    Action {
        label: lang.t(format!("Update sehatop to {version}"), format!("Perbarui sehatop ke {version}")),
        hint: lang.t("from GitHub", "dari GitHub").to_string(),
        kind: ActionKind::UpdateSehatop(release.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::{find, line, measured, terminal};
    use super::*;
    use crate::lang::Lang::{En, Id};
    use crate::model::{Data, sample};
    use crate::update::Version;

    fn waiting(packages: Option<u32>, flatpak: Option<u32>) -> Data {
        let packages_command = Some("sudo dnf upgrade".to_string());
        Data { updates: Some(Updates { packages, packages_command, flatpak, held_back: None }), ..sample() }
    }

    #[test]
    fn held_back_packages_are_not_called_up_to_date() {
        let mut data = waiting(Some(0), Some(0));
        data.updates.as_mut().unwrap().held_back = Some(2);
        let check = line(&data, &[], "updates");
        assert_eq!((check.level, check.sentence.as_str()), (Level::Good, "Nothing to install now"));
        assert_eq!(measured(&check, "Held back").unwrap().value, "2");
        assert!(check.detail.actions.is_empty());
        data.updates.as_mut().unwrap().held_back = Some(0);
        assert_eq!(line(&data, &[], "updates").sentence, "Everything is up to date");
    }

    #[test]
    fn counts_and_commands() {
        let result = |packages, flatpak| {
            let check = line(&waiting(packages, flatpak), &[], "updates");
            let command = terminal(&check).map(str::to_string);
            (check.level, check.sentence, check.value, command)
        };
        let ready = |sentence: &str, value: &str, command: &str| {
            (Level::Suggestion, sentence.to_string(), value.to_string(), Some(command.to_string()))
        };
        let both = "sudo dnf upgrade && flatpak update";
        assert_eq!(result(Some(3), Some(2)), ready("Some packages can be updated", "5 updates", both));
        let one = ready("Some packages can be updated", "1 update", "sudo dnf upgrade");
        assert_eq!(result(Some(1), None), one);
        // Nobody should type a password for packages that have no updates.
        assert_eq!(
            result(Some(0), Some(2)),
            ready("Some apps can be updated", "2 updates", "flatpak update")
        );
        assert_eq!(result(None, Some(2)), ready("Some apps can be updated", "2 updates", "flatpak update"));
    }

    #[test]
    fn up_to_date_only_speaks_for_what_was_checked() {
        let good = |packages, flatpak| {
            let check = line(&waiting(packages, flatpak), &[], "updates");
            assert_eq!((check.level, check.value.as_str()), (Level::Good, "0 updates"));
            assert!(check.detail.actions.is_empty());
            check
        };
        assert_eq!(good(Some(0), Some(0)).sentence, "Everything is up to date");
        assert_eq!(good(Some(0), None).sentence, "System packages are up to date");
        let flatpak_only = good(None, Some(0));
        assert_eq!(flatpak_only.sentence, "Flatpak apps are up to date");
        assert_eq!(measured(&flatpak_only, "System packages").unwrap().value, "not checked");
        assert_eq!(find(&waiting(None, None), &[], En, "updates"), None);
        let id = find(&waiting(Some(0), Some(0)), &[], Id, "updates").unwrap();
        assert_eq!((id.sentence.as_str(), id.value.as_str()), ("Semuanya sudah terbaru", "0 update"));
    }

    /// GitHub has answered with this version.
    fn with_release(data: Data, version: Version) -> Data {
        Data { release: Some(Release { version, file: "/home/someone/.local/bin/sehatop".into() }), ..data }
    }

    fn newer() -> Version {
        Version::parse("999.0.1").unwrap()
    }

    #[test]
    fn a_new_sehatop_counts_as_one_update() {
        for (packages, flatpak, sentence, value) in [
            (Some(0), Some(0), "A new sehatop is out", "1 update"),
            (Some(0), None, "A new sehatop is out", "1 update"),
            // Neither a known package manager nor Flatpak.
            (None, None, "A new sehatop is out", "1 update"),
            (Some(0), Some(1), "Some apps can be updated", "2 updates"),
            (Some(41), Some(1), "Some packages can be updated", "43 updates"),
        ] {
            let data = with_release(waiting(packages, flatpak), newer());
            let check = line(&data, &[], "updates");
            assert_eq!((check.level, &*check.sentence, &*check.value), (Level::Suggestion, sentence, value));
            let action = check.detail.actions.last().unwrap();
            assert_eq!(action.label, "Update sehatop to 999.0.1");
            assert_eq!(action.kind, ActionKind::UpdateSehatop(data.release.clone().unwrap()));
            let others = packages.max(flatpak).is_some_and(|n| n > 0);
            assert_eq!(check.detail.actions.len(), 1 + usize::from(others));
            assert_eq!(measured(&check, "sehatop").unwrap().note, "999.0.1 is out");
        }
        let id = find(&with_release(waiting(None, None), newer()), &[], Id, "updates").unwrap();
        assert_eq!(id.sentence, "Ada sehatop versi baru");
    }

    #[test]
    fn without_a_newer_sehatop_only_the_measurement_tells() {
        let sehatop = |data: &Data| {
            let check = line(data, &[], "updates");
            assert_eq!((&*check.sentence, &*check.value), ("Everything is up to date", "0 updates"));
            assert!(check.detail.actions.is_empty());
            let row = measured(&check, "sehatop").unwrap();
            assert_eq!(row.value, env!("CARGO_PKG_VERSION"));
            row.note.clone()
        };
        let data = waiting(Some(0), Some(0));
        assert_eq!(sehatop(&data), "", "GitHub did not answer");
        // With 0.0.1 as the last release, this sehatop is newer than all releases.
        for version in [RUNNING, Version::parse("0.0.1").unwrap()] {
            assert_eq!(sehatop(&with_release(data.clone(), version)), "the newest version");
            assert_eq!(find(&with_release(waiting(None, None), version), &[], En, "updates"), None);
        }
        // Like every line, this one waits for its collector.
        let pending = Data { updates: None, ..with_release(data, newer()) };
        assert_eq!(find(&pending, &[], En, "updates"), None);
    }

    #[test]
    fn updates_without_a_known_command_have_no_action() {
        let mut data = waiting(Some(3), None);
        data.updates.as_mut().unwrap().packages_command = None;
        let check = line(&data, &[], "updates");
        assert_eq!((check.level, check.detail.actions.len()), (Level::Suggestion, 0));
    }
}
