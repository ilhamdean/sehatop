//! Updates that wait to be installed.

use super::{
    Action, ActionKind, Check, Finding, Input, Level, Measurement, asks_password, counted, reasons, release,
    rest_not_read,
};
use crate::lang::Lang;
use crate::model::{Release, Updates};
use crate::update::RUNNING;

/// Some updates always wait, so only a good many more than before are news.
const MANY_MORE: f64 = 20.0;

pub(super) fn updates(input: &Input) -> Option<Check> {
    let lang = input.lang;
    let updates = input.data.updates.as_ref()?;
    let latest = input.data.release.as_ref();
    let newer = latest.filter(|release| release.version > RUNNING);
    let supported = release::supported(input);
    let dead = supported.as_ref().is_some_and(|s| s.over());
    if updates.packages.is_none() && updates.flatpak.is_none() && newer.is_none() {
        return None;
    }
    let packages_unread = updates.packages.is_none();
    let flatpak_unread = updates.flatpak.is_none() && updates.has_flatpak;
    let system = updates.packages.unwrap_or(0).saturating_add(updates.flatpak.unwrap_or(0));
    let total = system.saturating_add(u32::from(newer.is_some()));
    let held_back = updates.held_back.unwrap_or(0);
    let name = lang.t("Updates", "Pembaruan");
    let word = if total == 1 { "update" } else { "updates" };
    let value = counted(total, lang.t(word, "update"), lang);
    let mut findings = Vec::new();
    let mut add = |reason, sentence: &str, weight| {
        findings.push(Finding { weight, ..Finding::new(reason, Level::Suggestion, sentence, &*value) });
    };
    if system > 0 {
        add("waiting", waiting(updates, lang), vec![(f64::from(system), MANY_MORE)]);
    }
    if let Some(release) = newer {
        // Every newer version is news.
        let sentence = lang.t("A new sehatop is out", "Ada sehatop versi baru");
        add("sehatop", sentence, vec![(release.version.number(), 1.0)]);
    }
    if dead {
        // Not good news, but the line about the Linux version already asks for attention.
        add("no-more", lang.t("The system gets no more", "Sistem sudah tidak dapat lagi"), Vec::new());
    }
    let (good, text) = if total > 0 {
        let text = lang.t(
            "Updates fix bugs and security holes, so don't leave them for long.",
            "Pembaruan memperbaiki bug dan celah keamanan, jadi jangan ditunda terlalu lama.",
        );
        ("", text)
    } else if dead && packages_unread {
        let text = lang.t(
            "This version of Linux no longer gets security updates.",
            "Versi Linux ini sudah tidak dapat pembaruan keamanan.",
        );
        ("", text)
    } else if dead {
        let text = lang.t(
            "There is nothing to install, because this version of Linux no longer gets security updates.",
            "Tidak ada yang perlu dipasang, karena versi Linux ini sudah tidak dapat pembaruan keamanan.",
        );
        ("", text)
    } else if held_back > 0 {
        let text = lang.t(
            "Some packages have a newer version that the normal update doesn't install yet. Often it is \
             given out in steps and comes by itself in the next days.",
            "Beberapa paket punya versi baru yang belum dipasang oleh pembaruan biasa. Sering kali \
             versi itu dibagikan bertahap dan datang sendiri dalam beberapa hari.",
        );
        (lang.t("Nothing to install now", "Belum ada yang perlu dipasang"), text)
    } else if packages_unread {
        let text = lang
            .t("No updates are waiting for the Flatpak apps.", "Tidak ada pembaruan untuk aplikasi Flatpak.");
        (up_to_date(updates, lang), text)
    } else {
        let text = lang.t(
            "Nothing new was waiting when the system last looked for updates.",
            "Tidak ada yang baru saat sistem terakhir kali memeriksa pembaruan.",
        );
        (up_to_date(updates, lang), text)
    };
    let mut check = Check::found("updates", name, findings).unwrap_or_else(|| {
        // The packages are the bigger half, with everything that keeps the laptop safe.
        let (level, value) =
            if packages_unread { (Level::NotChecked, rest_not_read(lang)) } else { (Level::Good, &*value) };
        Check::new("updates", level, name, good, value)
    });
    // GitHub may not have answered yet, so there may still be a new sehatop.
    check.not_ruled_out = reasons([
        ("waiting", packages_unread || flatpak_unread),
        ("sehatop", latest.is_none()),
        ("no-more", supported.is_none()),
    ]);
    check.detail.text = text.to_string() + unread(packages_unread, flatpak_unread, lang);
    if dead && (total > 0 || newer.is_some()) {
        check.detail.text += lang.t(
            " But this version of Linux itself no longer gets security updates.",
            " Tapi versi Linux ini sendiri sudah tidak dapat pembaruan keamanan.",
        );
    } else if !dead && supported.as_ref().is_some_and(|s| s.extended) {
        check.detail.text += lang.t(
            " The normal support for this version of Linux is over. The extended one still brings security \
             updates, but not for every package.",
            " Dukungan biasa untuk versi Linux ini sudah berakhir. Dukungan perpanjangannya masih memberi \
             pembaruan keamanan, tapi tidak untuk semua paket.",
        );
    }
    check.detail.actions.extend(install(updates, lang));
    check.detail.actions.extend(newer.map(|release| update_sehatop(release, lang)));
    if dead {
        check.detail.actions.push(release::move_on(input));
    }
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
    check.detail.measurements.extend(supported.map(|s| release::measurement(&s, lang)));
    let note = match (newer, latest) {
        (Some(Release { version, .. }), _) => {
            lang.t(format!("{version} is out"), format!("sudah ada {version}"))
        }
        (None, Some(_)) => lang.t("the newest version", "versi terbaru").to_string(),
        (None, None) => String::new(),
    };
    check.detail.measurements.push(Measurement::new("sehatop", RUNNING.to_string(), note));
    Some(check)
}

/// What the numbers leave out, because nobody could count it.
fn unread(packages: bool, flatpak: bool, lang: Lang) -> &'static str {
    match (packages, flatpak) {
        (true, true) => lang.t(
            " The system packages and the Flatpak apps could not be checked, so updates may be waiting there.",
            " Paket sistem dan aplikasi Flatpak tidak bisa dicek, jadi mungkin ada pembaruan di situ.",
        ),
        (true, false) => lang.t(
            " The system packages could not be checked, so updates may be waiting there.",
            " Paket sistem tidak bisa dicek, jadi mungkin ada pembaruan di situ.",
        ),
        (false, true) => lang.t(
            " The Flatpak apps could not be checked, so updates may be waiting there.",
            " Aplikasi Flatpak tidak bisa dicek, jadi mungkin ada pembaruan di situ.",
        ),
        (false, false) => "",
    }
}

/// System packages are more than apps, so "apps" is only right when they are all from Flatpak.
fn waiting(updates: &Updates, lang: Lang) -> &'static str {
    match updates.packages.is_some_and(|n| n > 0) {
        true => lang.t("Some packages can be updated", "Ada yang bisa diperbarui"),
        false => lang.t("Some apps can be updated", "Ada yang bisa diperbarui"),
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
        let updates = Updates { packages, packages_command, flatpak, ..Updates::default() };
        Data { updates: Some(updates), ..sample() }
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
        assert!(!good(Some(0), None).detail.text.contains("could not"), "there is no Flatpak");
        assert_eq!(find(&waiting(None, None), &[], En, "updates"), None);
        let id = find(&waiting(Some(0), Some(0)), &[], Id, "updates").unwrap();
        assert_eq!((id.sentence.as_str(), id.value.as_str()), ("Semuanya sudah terbaru", "0 update"));
    }

    #[test]
    fn what_could_not_be_checked_is_not_up_to_date() {
        // Without the packages it is no good news, however many apps there are.
        let check = line(&waiting(None, Some(0)), &[], "updates");
        let shown = (check.level, &*check.sentence, &*check.value);
        assert_eq!(shown, (Level::NotChecked, "Flatpak apps are up to date", "rest not read"));
        assert_eq!(measured(&check, "System packages").unwrap().value, "not checked");
        let packages = "The system packages could not be checked, so updates may be waiting there.";
        let text = |data: &Data| line(data, &[], "updates").detail.text;
        let nothing = format!("No updates are waiting for the Flatpak apps. {packages}");
        assert_eq!(text(&waiting(None, Some(0))), nothing);
        assert!(text(&waiting(None, Some(2))).ends_with(packages));
        let dead = text(&on_a_dead_release(waiting(None, Some(0))));
        assert!(dead.contains(packages) && !dead.contains("nothing to install"), "{dead}");
        // Without a network only Flatpak is missing.
        let mut offline = waiting(Some(0), None);
        offline.updates.as_mut().unwrap().has_flatpak = true;
        let check = line(&offline, &[], "updates");
        assert_eq!((check.level, &*check.sentence), (Level::Good, "System packages are up to date"));
        assert!(check.detail.text.contains("The Flatpak apps could not be checked"), "{}", check.detail.text);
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

    /// The last security updates came in July.
    fn on_a_dead_release(mut data: Data) -> Data {
        data.system.as_mut().unwrap().support.as_mut().unwrap().until = "2026-07-09".into();
        data
    }

    #[test]
    fn nothing_is_up_to_date_on_a_dead_release() {
        for (packages, flatpak) in [(Some(0), Some(0)), (Some(0), None), (None, Some(0))] {
            for held_back in [None, Some(3)] {
                let mut data = on_a_dead_release(waiting(packages, flatpak));
                data.updates.as_mut().unwrap().held_back = held_back;
                let check = line(&data, &[], "updates");
                let result = (check.level, &*check.sentence, &*check.value);
                assert_eq!(result, (Level::Suggestion, "The system gets no more", "0 updates"));
                assert_eq!(check.detail.actions[0].label, "Move to a newer version");
            }
        }
        // What waits can still be installed, and that is what the line is about then.
        let check = line(&on_a_dead_release(waiting(Some(2), None)), &[], "updates");
        assert_eq!((check.level, &*check.sentence), (Level::Suggestion, "Some packages can be updated"));
        assert!(check.detail.text.ends_with("no longer gets security updates."), "{}", check.detail.text);
        let row = measured(&check, "Linux support").unwrap();
        assert_eq!((&*row.value, row.hot), ("ended in Jul 2026", true));
        let mut data = on_a_dead_release(waiting(Some(0), None));
        let version = Version::parse("999.0.0").unwrap();
        data.release = Some(Release { version, file: "/usr/local/bin/sehatop".into() });
        let text = line(&data, &[], "updates").detail.text;
        assert!(text.ends_with("no longer gets security updates."), "{text}");
        let id = find(&on_a_dead_release(waiting(Some(0), None)), &[], Id, "updates").unwrap();
        assert_eq!(id.sentence, "Sistem sudah tidak dapat lagi");
        assert_eq!(measured(&id, "Dukungan Linux").unwrap().value, "berakhir Jul 2026");
    }

    #[test]
    fn a_living_release_only_has_a_row_with_its_last_month() {
        let check = line(&waiting(Some(0), Some(0)), &[], "updates");
        assert_eq!((check.level, &*check.sentence), (Level::Good, "Everything is up to date"));
        let row = measured(&check, "Linux support").unwrap();
        assert_eq!((&*row.value, row.hot), ("until May 2029", false));
        let id = find(&waiting(Some(0), Some(0)), &[], Id, "updates").unwrap();
        assert_eq!(measured(&id, "Dukungan Linux").unwrap().value, "sampai Mei 2029");
    }

    #[test]
    fn updates_without_a_known_command_have_no_action() {
        let mut data = waiting(Some(3), None);
        data.updates.as_mut().unwrap().packages_command = None;
        let check = line(&data, &[], "updates");
        assert_eq!((check.level, check.detail.actions.len()), (Level::Suggestion, 0));
    }
}
