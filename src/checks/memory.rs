//! Is there enough memory for what is running?

use super::{Check, Finding, Input, Level, Measurement, filled, logs, percent, reasons};

/// Below a tenth the system starts to throw out what it keeps ready for programs.
const LOW: f64 = 0.10;
/// Percent of the last 5 minutes in which something waited for memory. Zero is normal, and from
/// 5 on it can be felt.
const WAITING: f64 = 5.0;
/// Swap is the reserve. Linux leaves unused things there for days, so a well filled swap alone is
/// no problem. When it and the memory are both over 90% full, systemd starts to close programs.
const SWAP_USED: f64 = 90.0;
/// All of these go up and down by some points all day.
const MUCH_MORE: f64 = 10.0;

pub(super) fn memory(input: &Input) -> Option<Check> {
    let lang = input.lang;
    let memory = input.data.memory.as_ref()?;
    let total = memory.total.filter(|t| *t > 0)?;
    let available = memory.available?.min(total);
    let free = lang.size(available);
    let used = (total - available) as f64 / total as f64 * 100.0;
    let swap = memory.swap_total.filter(|t| *t > 0).zip(memory.swap_free).map(|(swap, free)| {
        let used = swap.saturating_sub(free) as f64;
        used / swap as f64 * 100.0
    });
    let waiting = memory.psi_mem_avg300;
    let logs = input.data.logs.as_ref().filter(|l| l.readable);
    let kills = logs.map(|l| l.oom_kills);
    let window = logs.map(|l| logs::window(l, input)).unwrap_or_default();

    let is_low = (available as f64) < total as f64 * LOW;
    let is_waiting = waiting.is_some_and(|w| w > WAITING);
    let is_swapping = swap.is_some_and(|s| s > SWAP_USED);
    let was_out = kills.is_some_and(|n| n > 0);

    // Worst first. The detail page explains all of them.
    let (mut findings, mut texts) = (Vec::new(), Vec::new());
    let mut add = |reason, weight, sentence: String, text: String| {
        let finding = Finding::new(reason, Level::Attention, sentence, percent(used, lang));
        findings.push(Finding { meter: filled(used), weight: vec![weight], ..finding });
        texts.push(text);
    };
    if let Some(kills) = kills.filter(|_| was_out) {
        add(
            "ran-out",
            // Every program that is closed is one too many.
            (f64::from(kills), 1.0),
            lang.t("Ran out, programs were closed", "Pernah habis, program ditutup").to_string(),
            lang.t(
                format!("Memory ran out {window}, and the system closed programs to go on."),
                format!("Memori sempat habis {window}, dan sistem terpaksa menutup program."),
            ),
        );
    }
    if is_low {
        add(
            "almost-full",
            (used, MUCH_MORE),
            lang.t(format!("Almost full, {free} free"), format!("Hampir penuh, {free} bebas")),
            lang.t(
                format!("Only {free} of {} is free, so the laptop can get slow.", lang.size(total)),
                format!("Tinggal {free} dari {} yang bebas, jadi laptop bisa melambat.", lang.size(total)),
            ),
        );
    }
    if let Some(waiting) = waiting.filter(|_| is_waiting) {
        add(
            "waiting",
            (waiting, MUCH_MORE),
            lang.t("Programs wait for memory", "Program menunggu memori").to_string(),
            lang.t(
                "Programs had to wait for memory in the last 5 minutes, which feels like stuttering.",
                "Dalam 5 menit terakhir program harus menunggu memori. Rasanya laptop tersendat.",
            )
            .to_string(),
        );
    }
    if let Some(swap) = swap.filter(|_| is_swapping) {
        add(
            "swap-full",
            (swap, MUCH_MORE),
            lang.t("Swap is almost full", "Swap hampir penuh").to_string(),
            lang.t(
                // Nothing about its speed or its place: it can be on the disk or, as zram, in memory.
                "Swap is the reserve for when memory runs short. Once both are full, programs get closed.",
                "Swap adalah cadangan saat memori kurang. Kalau keduanya penuh, program akan ditutup.",
            )
            .to_string(),
        );
    }

    let name = lang.t("Memory", "Memori");
    let mut check = Check::found("memory", name, findings).unwrap_or_else(|| {
        let sentence = lang.t(format!("Enough room, {free} free"), format!("Masih lega, {free} bebas"));
        let check = Check::new("memory", Level::Good, name, sentence, percent(used, lang));
        Check { meter: filled(used), ..check }
    });
    // The log takes longer than the rest, and some users may not read it.
    check.not_ruled_out = reasons([("ran-out", kills.is_none())]);
    check.detail.text = if texts.is_empty() {
        lang.t("Programs have enough memory right now.", "Saat ini memori cukup untuk semua program.")
            .to_string()
    } else {
        let advice = lang.t(
            "Close programs and browser tabs you don't need. If it happens often, the laptop needs more \
             memory for this work.",
            "Tutup program dan tab browser yang tidak dipakai. Kalau sering terjadi, laptop butuh memori \
             lebih besar untuk pekerjaan ini.",
        );
        texts.push(advice.to_string());
        texts.join(" ")
    };

    let of_total = lang.t(format!("of {}", lang.size(total)), format!("dari {}", lang.size(total)));
    let all = &mut check.detail.measurements;
    all.push(Measurement::new(lang.t("In use", "Terpakai"), lang.size(total - available), of_total));
    all.push(Measurement::new(lang.t("Free", "Bebas"), free, "").hot(is_low));
    if let Some(swap) = swap {
        let note = lang.t("for when memory runs short", "cadangan saat memori kurang");
        let name = lang.t("Swap in use", "Swap terpakai");
        all.push(Measurement::new(name, percent(swap, lang), note).hot(is_swapping));
    }
    if let Some(waiting) = waiting {
        let name = lang.t("Waiting for memory", "Menunggu memori");
        let note = lang.t("of the last 5 minutes", "dari 5 menit terakhir");
        all.push(Measurement::new(name, format!("{}%", lang.num(waiting, 1)), note).hot(is_waiting));
    }
    if let Some(kills) = kills {
        let name = lang.t("Programs closed", "Program yang ditutup");
        all.push(Measurement::new(name, lang.num(f64::from(kills), 0), window).hot(was_out));
    }
    Some(check)
}

#[cfg(test)]
mod tests {
    use super::super::testing::{find, line, measured};
    use super::*;
    use crate::lang::Lang::{En, Id};
    use crate::model::{Data, Logs, Memory, sample};

    fn with(edit: impl Fn(&mut Memory)) -> Data {
        let mut data = sample();
        let mut memory = Memory {
            total: Some(16_000_000_000),
            available: Some(8_000_000_000),
            swap_total: Some(1000),
            swap_free: Some(1000),
            psi_mem_avg300: Some(0.0),
        };
        edit(&mut memory);
        data.memory = Some(memory);
        data
    }

    fn result(data: &Data) -> (Level, String) {
        let check = line(data, &[], "memory");
        (check.level, check.sentence)
    }

    #[test]
    fn every_limit_from_both_sides() {
        let good = |free: &str| (Level::Good, format!("Enough room, {free} free"));
        let bad = |sentence: &str| (Level::Attention, sentence.to_string());
        assert_eq!(result(&with(|m| m.available = Some(1_600_000_000))), good("1.6 GB"));
        assert_eq!(result(&with(|m| m.available = Some(1_599_999_999))), bad("Almost full, 1.6 GB free"));
        assert_eq!(result(&with(|m| m.psi_mem_avg300 = Some(5.0))), good("8.0 GB"));
        assert_eq!(result(&with(|m| m.psi_mem_avg300 = Some(5.1))), bad("Programs wait for memory"));
        assert_eq!(result(&with(|m| m.swap_free = Some(100))), good("8.0 GB"));
        assert_eq!(result(&with(|m| m.swap_free = Some(99))), bad("Swap is almost full"));
    }

    /// On Fedora and Pop!_OS swap is compressed memory (zram), elsewhere it is space on the disk.
    #[test]
    fn what_swap_is_holds_for_both_kinds() {
        let data = with(|m| m.swap_free = Some(99));
        for (lang, swap) in [
            (En, "Swap is the reserve for when memory runs short. Once both are full, programs get closed."),
            (Id, "Swap adalah cadangan saat memori kurang. Kalau keduanya penuh, program akan ditutup."),
        ] {
            let check = find(&data, &[], lang, "memory").unwrap();
            assert!(check.detail.text.starts_with(swap), "{}", check.detail.text);
        }
        assert_eq!(
            measured(&line(&data, &[], "memory"), "Swap in use").unwrap().note,
            "for when memory runs short"
        );
    }

    #[test]
    fn missing_readings_are_no_problem() {
        let data = with(|m| {
            (m.swap_total, m.swap_free, m.psi_mem_avg300) = (Some(0), Some(0), None);
        });
        let check = line(&data, &[], "memory");
        assert_eq!((check.level, check.value.as_str(), check.meter), (Level::Good, "50%", Some(0.5)));
        assert_eq!(measured(&check, "Swap in use"), None);
        assert_eq!(find(&with(|m| m.available = None), &[], En, "memory"), None);
        assert_eq!(find(&with(|m| m.total = Some(0)), &[], En, "memory"), None);
    }

    #[test]
    fn closed_programs_come_first_and_the_rest_is_in_the_detail() {
        let mut data = with(|m| m.available = Some(100_000_000));
        data.logs.as_mut().unwrap().oom_kills = 2;
        let check = line(&data, &[], "memory");
        assert_eq!(check.sentence, "Ran out, programs were closed");
        assert!(check.detail.text.contains("in the last 7 days") && check.detail.text.contains("100 MB"));
        assert_eq!(find(&data, &[], Id, "memory").unwrap().sentence, "Pernah habis, program ditutup");
        // A log that can't be read says nothing, whatever its counters hold.
        data = with(|_| {});
        data.logs = Some(Logs { oom_kills: 2, readable: false, ..Logs::default() });
        assert_eq!(result(&data).0, Level::Good);
    }
}
