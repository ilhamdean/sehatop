//! Does this version of Linux still get security updates?

use chrono::{Datelike, NaiveDate};

use super::{Action, Check, Input, Level, Measurement};
use crate::history;
use crate::lang::Lang;
use crate::model::UpgradeTool;

/// Time enough to find a free evening for the move, and too soon to leave it unsaid.
const SOON_DAYS: i64 = 60;

/// How long security updates still come.
pub(super) struct Supported {
    pub last: NaiveDate,
    /// Negative once it is over.
    pub days_left: i64,
    /// The normal support is over, and this is the smaller one that follows.
    pub extended: bool,
}

impl Supported {
    pub fn over(&self) -> bool {
        self.days_left < 0
    }
}

/// `None` when nobody says how long.
pub(super) fn supported(input: &Input) -> Option<Supported> {
    let support = input.data.system.as_ref()?.support.as_ref()?;
    let today = input.now.date();
    let last: NaiveDate = support.until.parse().ok()?;
    let normal = support.normal_until.as_ref().and_then(|day| day.parse::<NaiveDate>().ok());
    let days_left = (last - today).num_days();
    Some(Supported { last, days_left, extended: normal.is_some_and(|day| day < today) })
}

pub(super) fn release(input: &Input) -> Option<Check> {
    let lang = input.lang;
    let supported = supported(input)?;
    if supported.days_left > SOON_DAYS {
        return Some(Check::fine("release"));
    }
    let os = input.data.system.as_ref().and_then(|s| s.os.as_deref());
    let system = os.unwrap_or(lang.t("This version of Linux", "Versi Linux ini"));
    let last = full_day(supported.last, lang);
    let day = short_day(supported.last, input);
    let (level, sentence, value, reason, text) = if supported.over() {
        let text = lang.t(
            format!(
                "{system} got its last security updates on {last}. Holes that are found now stay open, so \
                 the laptop gets less safe with time. Moving to a newer version fixes that."
            ),
            format!(
                "{system} terakhir dapat pembaruan keamanan pada {last}. Celah yang ditemukan sekarang \
                 tidak ditutup lagi, jadi laptop makin lama makin tidak aman. Solusinya pindah ke versi \
                 yang lebih baru."
            ),
        );
        // Short enough for the smallest window, where a longer one would lose its last word.
        let sentence = lang.t("Support has ended", "Dukungan berakhir");
        let value = lang.t(format!("ended {day}"), format!("habis {day}"));
        (Level::Attention, sentence, value, "ended", text)
    } else {
        let text = lang.t(
            format!(
                "{system} gets security updates until {last}. After that, holes that are found stay open. \
                 Move to a newer version before then."
            ),
            format!(
                "{system} masih dapat pembaruan keamanan sampai {last}. Setelah itu, celah yang ditemukan \
                 tidak ditutup lagi. Pindah ke versi yang lebih baru sebelum tanggal itu."
            ),
        );
        let sentence = lang.t("Support ends soon", "Dukungan akan habis");
        let value = lang.t(format!("until {day}"), format!("sampai {day}"));
        (Level::Suggestion, sentence, value, "ends-soon", text)
    };
    let mut check = Check::new("release", level, lang.t("Linux version", "Versi Linux"), sentence, value);
    // Another version has another last day, so a note about this one never hides the next.
    check.only(reason, vec![(f64::from(supported.last.num_days_from_ce()), 1.0)]);
    check.detail.text = text;
    check.detail.actions.push(move_on(input));
    let left = match supported.days_left {
        days if days < 0 => String::new(),
        0 => lang.t("today", "hari ini").to_string(),
        1 => lang.t("tomorrow", "besok").to_string(),
        days => lang.t(format!("in {days} days"), format!("{days} hari lagi")),
    };
    let name = lang.t("Last security updates", "Pembaruan terakhir");
    check.detail.measurements.push(Measurement::new(name, last, left).hot(true));
    if let Some(os) = os {
        check.detail.measurements.push(Measurement::new(lang.t("Installed", "Terpasang"), os, ""));
    }
    Some(check)
}

/// "14 Nov", or "Nov 2025" when that is long ago: the list has no room for the day as well.
fn short_day(day: NaiveDate, input: &Input) -> String {
    let short = history::day_text(day, input.now.date(), input.lang);
    if short == full_day(day, input.lang) { month(&short) } else { short }
}

/// "May 2029" of "31 May 2029"
fn month(day: &str) -> String {
    day.split_once(' ').map_or(day, |(_, month)| month).to_string()
}

/// "31 May 2029"
fn full_day(day: NaiveDate, lang: Lang) -> String {
    format!("{} {}", lang.day(&day.to_string()), day.year())
}

/// The row on the page about updates: "until May 2029".
pub(super) fn measurement(supported: &Supported, lang: Lang) -> Measurement {
    let month = month(&full_day(supported.last, lang));
    let value = if supported.over() {
        lang.t(format!("ended in {month}"), format!("berakhir {month}"))
    } else {
        lang.t(format!("until {month}"), format!("sampai {month}"))
    };
    Measurement::new(lang.t("Linux support", "Dukungan Linux"), value, "").hot(supported.over())
}

/// Written for somebody who has never done this. The commands are the ones that Ubuntu and Fedora
/// give in their own documentation; for everybody else it is that documentation.
pub(super) fn move_on(input: &Input) -> Action {
    let lang = input.lang;
    let system = input.data.system.as_ref();
    let tool = system.and_then(|s| s.support.as_ref()).and_then(|s| s.upgrade_tool);
    let mut steps = vec![
        lang.t(
            "Copy what you can't lose to another disk or an online storage: documents, photos, projects, \
             and the passwords and bookmarks of your browser. Open a few of the copies to see that they \
             work.",
            "Salin yang tidak boleh hilang ke disk lain atau penyimpanan online: dokumen, foto, proyek, \
             juga kata sandi dan bookmark browser. Buka beberapa salinannya untuk memastikan isinya bagus.",
        )
        .to_string(),
        lang.t(
            "Take two hours in which you don't need the laptop. Plug in the charger and use a connection \
             that can download a few gigabytes.",
            "Sediakan waktu dua jam saat laptop tidak dipakai. Colok charger, dan pakai koneksi yang kuat \
             untuk mengunduh beberapa gigabyte.",
        )
        .to_string(),
        lang.t(
            "Install all updates that are waiting, then restart the laptop.",
            "Pasang semua pembaruan yang menunggu, lalu restart laptop.",
        )
        .to_string(),
    ];
    let way: &[(&str, &str)] = match tool {
        Some(UpgradeTool::DoReleaseUpgrade) => &[
            (
                "Open a terminal and run: sudo do-release-upgrade. It shows what will change and asks before \
                 it starts.",
                "Buka terminal dan jalankan: sudo do-release-upgrade. Perintah ini menampilkan apa saja yang \
                 berubah dan bertanya dulu sebelum mulai.",
            ),
            (
                "It goes one version at a time. Do it again until sehatop no longer shows this line. If it \
                 finds nothing or can't download, install the newest version from ubuntu.com instead. That \
                 clears the disk, so you need the copies from the first step.",
                "Naiknya satu versi setiap kali. Ulangi sampai baris ini hilang dari sehatop. Kalau tidak \
                 ada yang ditemukan atau gagal mengunduh, pasang versi terbaru dari ubuntu.com. Itu \
                 mengosongkan disk, jadi salinan dari langkah pertama wajib ada.",
            ),
        ],
        Some(UpgradeTool::DnfSystemUpgrade) => &[
            (
                "Open a terminal and run: sudo dnf system-upgrade download --releasever=NN. Put the number \
                 of the new version in the place of NN, at most two higher than yours.",
                "Buka terminal dan jalankan: sudo dnf system-upgrade download --releasever=NN. Ganti NN \
                 dengan nomor versi baru, paling jauh dua angka di atas versimu.",
            ),
            (
                "Then run: sudo dnf system-upgrade reboot. The laptop restarts and installs the new version \
                 by itself.",
                "Lalu jalankan: sudo dnf system-upgrade reboot. Laptop akan restart dan memasang versi baru \
                 dengan sendirinya.",
            ),
        ],
        None => &[(
            "Look for the upgrade guide on the website of your distribution and follow it. If there is none, \
             the way is a fresh installation, and then you need the copies from the first step.",
            "Cari panduan upgrade di situs resmi distribusimu, lalu ikuti. Kalau tidak ada, caranya pasang \
             ulang dari awal, dan di situ salinan dari langkah pertama dipakai.",
        )],
    };
    steps.extend(way.iter().map(|(en, id)| lang.t(*en, *id).to_string()));
    steps.push(
        lang.t(
            "Leave the charger in and don't switch the laptop off until the new version has started.",
            "Biarkan charger tercolok dan jangan matikan laptop sampai versi barunya menyala.",
        )
        .to_string(),
    );
    Action::guide(lang.t("Move to a newer version", "Pindah ke versi yang lebih baru"), lang, steps)
}

#[cfg(test)]
mod tests {
    use super::super::ActionKind;
    use super::super::testing::{find, line, measured, now};
    use super::*;
    use crate::lang::Lang::{En, Id};
    use crate::model::{Data, Support, sample};

    fn with(until: &str, edit: impl Fn(&mut Support)) -> Data {
        let mut data = sample();
        let support = data.system.as_mut().unwrap().support.as_mut().unwrap();
        support.until = until.to_string();
        edit(support);
        data
    }

    /// With the last security updates this many days after today.
    fn in_days(days: i64) -> Data {
        let day = now().date() + chrono::TimeDelta::days(days);
        with(&day.to_string(), |_| ())
    }

    #[test]
    fn the_last_day_still_counts() {
        let level = |days| find(&in_days(days), &[], En, "release").map(|c| c.level);
        assert_eq!(level(-1), Some(Level::Attention));
        assert_eq!(level(0), Some(Level::Suggestion));
        assert_eq!(level(60), Some(Level::Suggestion));
        assert_eq!(level(61), None);
    }

    #[test]
    fn the_line_names_the_day() {
        let check = line(&with("2026-07-09", |_| ()), &[], "release");
        assert_eq!((&*check.name, &*check.sentence), ("Linux version", "Support has ended"));
        assert_eq!(check.value, "ended 9 Jul");
        assert!(
            check.detail.text.starts_with("Pop!_OS 24.04 LTS got its last security updates on 9 Jul 2026.")
        );
        let check = find(&with("2027-01-15", |_| ()), &[], Id, "release").unwrap();
        assert_eq!((&*check.name, &*check.sentence), ("Versi Linux", "Dukungan akan habis"));
        assert_eq!(check.value, "sampai 15 Jan");
        assert_eq!(measured(&check, "Pembaruan terakhir").unwrap().note, "22 hari lagi");
    }

    #[test]
    fn the_end_of_support_long_ago_is_named_with_its_year() {
        let data = with("2025-11-14", |_| ());
        let value = |lang| find(&data, &[], lang, "release").unwrap().value;
        assert_eq!([value(En), value(Id)], ["ended Nov 2025", "habis Nov 2025"]);
        let check = line(&data, &[], "release");
        assert_eq!(measured(&check, "Last security updates").unwrap().value, "14 Nov 2025");
    }

    #[test]
    fn without_a_day_nothing_is_said() {
        let mut data = sample();
        data.system.as_mut().unwrap().support = None;
        assert_eq!(find(&data, &[], En, "release"), None);
        assert_eq!(measured(&line(&data, &[], "updates"), "Linux support"), None);
        assert_eq!(find(&with("someday", |_| ()), &[], En, "release"), None);
        data.system = None;
        assert_eq!(find(&data, &[], En, "release"), None);
    }

    #[test]
    fn every_distribution_gets_its_own_way() {
        let steps = |tool, lang| {
            let data = with("2026-07-09", |s| s.upgrade_tool = tool);
            match find(&data, &[], lang, "release").unwrap().detail.actions.remove(0).kind {
                ActionKind::Guide { steps, .. } => steps.join(" "),
                other => panic!("not a guide: {other:?}"),
            }
        };
        for lang in [En, Id] {
            let ubuntu = steps(Some(UpgradeTool::DoReleaseUpgrade), lang);
            assert!(ubuntu.contains("sudo do-release-upgrade") && !ubuntu.contains("dnf"));
            let fedora = steps(Some(UpgradeTool::DnfSystemUpgrade), lang);
            assert!(fedora.contains("sudo dnf system-upgrade download --releasever=NN"));
            assert!(fedora.contains("sudo dnf system-upgrade reboot") && !fedora.contains("do-release"));
            assert!(!steps(None, lang).contains("sudo"), "no command that might not exist there");
        }
    }

    #[test]
    fn an_extended_support_is_told_once_the_normal_one_is_over() {
        let text = |normal: &str| {
            let data = with("2028-06-30", |s| s.normal_until = Some(normal.into()));
            assert_eq!(find(&data, &[], En, "release"), None);
            let check = line(&data, &[], "updates");
            assert_eq!(measured(&check, "Linux support").unwrap().value, "until Jun 2028");
            check.detail.text
        };
        assert!(text("2026-07-11").contains("not for every package"));
        assert!(!text("2026-12-24").contains("not for every package"));
    }
}
