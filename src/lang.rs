//! English by default, Indonesian on request. Both texts sit side by side at the call site,
//! so a sentence can't exist in one language only.

use crate::util;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, clap::ValueEnum)]
pub enum Lang {
    #[default]
    En,
    Id,
}

const MONTHS_EN: [&str; 12] =
    ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const MONTHS_ID: [&str; 12] =
    ["Jan", "Feb", "Mar", "Apr", "Mei", "Jun", "Jul", "Agu", "Sep", "Okt", "Nov", "Des"];

impl Lang {
    /// Pick the text for this language: `lang.t("Battery", "Baterai")`. Works for `&str` and
    /// for `String` built with `format!`.
    pub fn t<T>(self, en: T, id: T) -> T {
        match self {
            Lang::En => en,
            Lang::Id => id,
        }
    }

    /// A number with this language's separators: 3400 -> "3,400" / "3.400", 14.1 -> "14.1" / "14,1".
    pub fn num(self, value: f64, digits: usize) -> String {
        let plain = format!("{:.*}", digits, value.abs());
        let (whole, frac) = plain.split_once('.').unwrap_or((&plain, ""));
        let (group, point) = self.t((',', '.'), ('.', ','));
        let mut out = String::new();
        if value < 0.0 && plain.bytes().any(|b| (b'1'..=b'9').contains(&b)) {
            out.push('-');
        }
        for (i, c) in whole.chars().enumerate() {
            if i > 0 && (whole.len() - i).is_multiple_of(3) {
                out.push(group);
            }
            out.push(c);
        }
        if !frac.is_empty() {
            out.push(point);
            out.push_str(frac);
        }
        out
    }

    /// Bytes in decimal units, the way disks are sold: "14.1 GB", "109 GB", "340 MB".
    pub fn size(self, bytes: u64) -> String {
        let (value, unit) = util::scale(bytes);
        // One decimal under 100 keeps small sizes readable; above that it is noise.
        let digits = usize::from(unit != "B" && value < 99.95);
        format!("{} {unit}", self.num(value, digits))
    }

    /// "9 Dec" / "9 Des" from an ISO date or timestamp. The text comes back unchanged if it isn't one.
    pub fn day(self, iso: &str) -> String {
        let mut parts = iso.get(..10).unwrap_or(iso).split('-').skip(1);
        let month = parts.next().and_then(|m| m.parse::<usize>().ok()).filter(|m| (1..=12).contains(m));
        let day = parts.next().and_then(|d| d.parse::<u32>().ok());
        match (month, day) {
            (Some(m), Some(d)) => format!("{d} {}", self.t(MONTHS_EN, MONTHS_ID)[m - 1]),
            _ => iso.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Lang::{En, Id};

    #[test]
    fn numbers_follow_the_language() {
        assert_eq!(En.num(3400.0, 0), "3,400");
        assert_eq!(Id.num(3400.0, 0), "3.400");
        assert_eq!(En.num(37283.0, 0), "37,283");
        assert_eq!(Id.num(55.7, 1), "55,7");
        assert_eq!(En.num(-0.04, 1), "0.0");
        assert_eq!(En.num(-1234.5, 1), "-1,234.5");
    }

    #[test]
    fn sizes_are_decimal() {
        assert_eq!(En.size(14_100_000_000), "14.1 GB");
        assert_eq!(Id.size(14_100_000_000), "14,1 GB");
        assert_eq!(En.size(109_400_000_000), "109 GB");
        assert_eq!(En.size(99_960_000_000), "100 GB");
        assert_eq!(En.size(512), "512 B");
    }

    #[test]
    fn days_are_short() {
        assert_eq!(En.day("2026-12-09T09:30:00+08:00"), "9 Dec");
        assert_eq!(Id.day("2026-12-09"), "9 Des");
        assert_eq!(En.day("not a date"), "not a date");
        assert_eq!(En.day("2026-13-09"), "2026-13-09");
    }
}
