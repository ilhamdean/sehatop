//! How long this version of Linux gets security updates. It comes from files that are already on the
//! laptop, so it needs no network: os-release, or the calendar that Debian and Ubuntu maintain for
//! themselves and their relatives (package distro-info-data).

use std::path::Path;

use chrono::NaiveDate;
use serde_json::Value;

use super::{entries, text};
use crate::model::{Support, UpgradeTool};

/// One value of os-release without its quotes.
pub(super) fn field(os_release: &str, key: &str) -> Option<String> {
    let value = os_release.lines().find_map(|line| line.strip_prefix(key)?.strip_prefix('='))?;
    let value = value.trim().trim_matches(['"', '\'']);
    (!value.is_empty()).then(|| value.to_string())
}

pub(super) fn support(root: &Path, os_release: &str) -> Option<Support> {
    // SUPPORT_END is the first day without support.
    let told = field(os_release, "SUPPORT_END").and_then(|day| date(&day)?.pred_opt());
    let (until, normal_until) =
        told.map(|day| (day, None)).or_else(|| from_calendar(root, os_release, ubuntu_pro(root)))?;
    Some(Support {
        until: until.to_string(),
        normal_until: normal_until.map(|day| day.to_string()),
        upgrade_tool: field(os_release, "ID").and_then(|id| upgrade_tool(root, &id)),
    })
}

fn date(text: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()
}

/// The last day with security updates, and the last day of the normal support if that is another one.
type Days = (NaiveDate, Option<NaiveDate>);

fn from_calendar(root: &Path, os_release: &str, pro: Option<NaiveDate>) -> Option<Days> {
    let value = |key| field(os_release, key);
    let calendar = |name: &str| text(root.join("usr/share/distro-info").join(format!("{name}.csv")));
    // It becomes part of a path.
    let id = value("ID").filter(|id| !id.contains('/'))?;
    if let Some(own) = calendar(&id) {
        let (codename, version) = (value("VERSION_CODENAME"), value("VERSION_ID"));
        return last_day(&own, codename.as_deref(), version.as_deref(), pro);
    }
    let bases =
        [("ubuntu", "UBUNTU_CODENAME"), ("debian", "DEBIAN_CODENAME"), ("debian", "VERSION_CODENAME")];
    let (base, codename) = bases.into_iter().find_map(|(base, key)| Some((base, value(key)?)))?;
    if !takes_security_updates(root, &codename) {
        return None;
    }
    last_day(&calendar(base)?, Some(&codename), None, pro)
}

/// The day in the file counts as the last one with support. Being a day late is better than a false
/// alarm.
fn last_day(
    calendar: &str,
    codename: Option<&str>,
    version: Option<&str>,
    pro: Option<NaiveDate>,
) -> Option<Days> {
    let mut rows = calendar.lines().map(|line| line.split(',').map(str::trim).collect::<Vec<_>>());
    let titles = rows.next()?;
    let rows: Vec<_> = rows.collect();
    let cell = |row: &[&str], title: &str| {
        let column = titles.iter().position(|t| *t == title)?;
        row.get(column).map(|cell| cell.to_string())
    };
    // The version is "24.04 LTS" there and "24.04" in os-release.
    let find = |title, wanted: Option<&str>| {
        let first_word = |row: &[&str]| cell(row, title)?.split(' ').next().map(String::from);
        wanted.and_then(|wanted| rows.iter().find(|row| first_word(row).as_deref() == Some(wanted)))
    };
    let row = find("series", codename).or_else(|| find("version", version))?;
    let day = |title| cell(row, title).and_then(|text| date(&text));
    let normal = day("eol")?;
    // Debian LTS comes from the same address as the updates before it, so everybody gets it. Ubuntu's
    // extended one (esm) needs a subscription. What comes after these two is sold separately, and
    // nothing on the laptop tells whether it is there: "eol-elts" and "eol-legacy".
    let extended = day("eol-lts").or_else(|| Some(day("eol-esm")?.min(pro?)));
    Some(match extended.filter(|day| *day > normal) {
        Some(day) => (day, Some(normal)),
        None => (normal, None),
    })
}

/// The day the subscription ends, when Ubuntu Pro is on here. The Pro client keeps this file for
/// everybody to read, and writes it again whenever something about the subscription changes.
fn ubuntu_pro(root: &Path) -> Option<NaiveDate> {
    let status: Value =
        serde_json::from_str(&text(root.join("var/lib/ubuntu-advantage/status.json"))?).ok()?;
    let services = status["services"].as_array()?;
    let is_on = services.iter().any(|s| s["name"] == "esm-infra" && s["status"] == "enabled");
    if status["attached"] != true || !is_on {
        return None;
    }
    let end = status["expires"].as_str().and_then(|time| date(time.get(..10)?));
    Some(end.unwrap_or(NaiveDate::MAX))
}

/// Does this laptop get the security updates of the distribution that its own one is built on? A
/// codename alone doesn't tell: some build the packages again and publish them on their own terms.
fn takes_security_updates(root: &Path, codename: &str) -> bool {
    // The second form is the one of Debian 10 and older.
    let names = [format!("{codename}-security"), format!("{codename}/updates")];
    let mut files = entries(&root.join("etc/apt/sources.list.d"));
    files.push(root.join("etc/apt/sources.list"));
    files.iter().filter_map(text).any(|sources| has_suite(&sources, &names))
}

/// Understands both formats of APT: lines with `deb address suite part`, and blocks with `Suites:`.
fn has_suite(sources: &str, names: &[String]) -> bool {
    sources.split("\n\n").any(|block| {
        let words = |line: &str| line.split_whitespace().map(String::from).collect::<Vec<_>>();
        let lines: Vec<Vec<String>> = block.lines().map(words).collect();
        let starts = |line: &[String], word: &str| line.first().is_some_and(|w| w.eq_ignore_ascii_case(word));
        let is_off = lines.iter().any(|l| starts(l, "Enabled:") && l.get(1).is_some_and(|v| v != "yes"));
        let has_name = |line: &[String]| line.iter().any(|word| names.contains(word));
        !is_off && lines.iter().any(|l| (starts(l, "deb") || starts(l, "Suites:")) && has_name(l))
    })
}

fn upgrade_tool(root: &Path, id: &str) -> Option<UpgradeTool> {
    let has = |path: &str| root.join(path).exists();
    match id {
        "ubuntu" if has("usr/bin/do-release-upgrade") => Some(UpgradeTool::DoReleaseUpgrade),
        // Fedora systems that are one read-only image (Silverblue, Kinoite) move in another way.
        "fedora" if has("usr/bin/dnf") && !has("run/ostree-booted") => Some(UpgradeTool::DnfSystemUpgrade),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect::write_tree;

    /// The columns and some rows of the real files.
    const UBUNTU: &str = "version,codename,series,created,release,eol,eol-server,eol-esm,eol-legacy
22.04 LTS,Jammy Jellyfish,jammy,2021-10-14,2022-04-21,2027-06-01,2027-06-01,2032-04-21,2037-04-30
24.04 LTS,Noble Numbat,noble,2023-10-12,2024-04-25,2029-05-31,2029-05-31,2034-04-25,2039-04-28
25.10,Questing Quokka,questing,2025-04-17,2025-10-09,2026-07-09";
    const DEBIAN: &str = "version,codename,series,created,release,eol,eol-lts,eol-elts
10,Buster,buster,2017-06-17,2019-07-06,2022-09-10,2024-06-30,2029-06-30
12,Bookworm,bookworm,2021-08-14,2023-06-10,2026-07-11,2028-06-30,2033-06-30
14,Forky,forky,2025-08-09
,Sid,sid,1993-08-16";

    /// The last day, and the one of the normal support, on a laptop with these files and calendars.
    fn until(os_release: &str, files: &[(&str, &str)]) -> Option<(String, Option<String>)> {
        let dir = tempfile::tempdir().unwrap();
        write_tree(
            dir.path(),
            &[("usr/share/distro-info/ubuntu.csv", UBUNTU), ("usr/share/distro-info/debian.csv", DEBIAN)],
        );
        write_tree(dir.path(), files);
        support(dir.path(), os_release).map(|s| (s.until, s.normal_until))
    }

    fn only(day: &str) -> Option<(String, Option<String>)> {
        Some((day.to_string(), None))
    }

    fn extended(day: &str, normal: &str) -> Option<(String, Option<String>)> {
        Some((day.to_string(), Some(normal.to_string())))
    }

    #[test]
    fn values_of_os_release() {
        let text = "NAME=x\nPRETTY_NAME=\"Some Linux 1\"\nID='some'\nEMPTY=\"\"\nMY_ID=other";
        assert_eq!(field(text, "PRETTY_NAME").as_deref(), Some("Some Linux 1"));
        assert_eq!(field(text, "ID").as_deref(), Some("some"));
        assert_eq!((field(text, "EMPTY"), field(text, "NAM")), (None, None));
    }

    #[test]
    fn fedora_tells_the_first_day_without_support() {
        let fedora = |end: &str| until(&format!("ID=fedora\nVERSION_ID=43\nSUPPORT_END={end}"), &[]);
        assert_eq!(fedora("2027-01-01"), only("2026-12-31"));
        assert_eq!(fedora("\"2026-12-02\""), only("2026-12-01"));
        for unknown in ["soon", "2026-13-01", "2026-02-30", "\"\""] {
            assert_eq!(fedora(unknown), None, "{unknown}");
        }
    }

    #[test]
    fn the_row_is_found_by_codename_or_version() {
        assert_eq!(until("ID=ubuntu\nVERSION_CODENAME=noble", &[]), only("2029-05-31"));
        assert_eq!(until("ID=ubuntu\nVERSION_ID=\"25.10\"", &[]), only("2026-07-09"));
        assert_eq!(until("ID=ubuntu\nVERSION_ID=\"26.04\"\nVERSION_CODENAME=resolute", &[]), None);
        // Testing has a row without an end, and so has everything that rolls.
        assert_eq!(until("ID=debian\nVERSION_CODENAME=forky", &[]), None);
        for rolling in ["ID=arch\nBUILD_ID=rolling", "ID=opensuse-tumbleweed\nVERSION_ID=\"20261220\"", ""] {
            assert_eq!(until(rolling, &[]), None, "{rolling}");
        }
    }

    #[test]
    fn a_day_that_makes_no_sense_is_a_missing_one() {
        for eol in ["", "never", "2029-15-31"] {
            let row =
                format!("version,codename,series,created,release,eol\n1,One,one,2020-01-01,2020-01-01,{eol}");
            let files = [("usr/share/distro-info/some.csv", row.as_str())];
            assert_eq!(until("ID=some\nVERSION_CODENAME=one", &files), None, "{eol:?}");
        }
        assert_eq!(until("ID=some\nVERSION_CODENAME=one", &[("usr/share/distro-info/some.csv", "")]), None);
        assert_eq!(until("ID=../debian\nVERSION_ID=12", &[]), None);
    }

    #[test]
    fn debian_counts_with_its_lts_but_not_with_what_is_sold() {
        assert_eq!(until("ID=debian\nVERSION_ID=\"12\"", &[]), extended("2028-06-30", "2026-07-11"));
        assert_eq!(until("ID=debian\nVERSION_ID=\"10\"", &[]), extended("2024-06-30", "2022-09-10"));
    }

    #[test]
    fn ubuntu_pro_only_counts_when_it_is_on() {
        let with = |status: &str| {
            until("ID=ubuntu\nVERSION_ID=\"22.04\"", &[("var/lib/ubuntu-advantage/status.json", status)])
        };
        let status = |attached: bool, esm: &str, expires: &str| {
            format!(
                "{{\"attached\": {attached}, \"expires\": \"{expires}\", \"services\": [\
                 {{\"name\": \"livepatch\", \"status\": \"enabled\"}}, \
                 {{\"name\": \"esm-infra\", \"status\": \"{esm}\"}}]}}"
            )
        };
        let plain = only("2027-06-01");
        assert_eq!(
            with(&status(true, "enabled", "9999-12-31T00:00:00+00:00")),
            extended("2032-04-21", "2027-06-01")
        );
        assert_eq!(with(&status(true, "enabled", "n/a")), extended("2032-04-21", "2027-06-01"));
        assert_eq!(
            with(&status(true, "enabled", "2028-01-31T00:00:00+00:00")),
            extended("2028-01-31", "2027-06-01")
        );
        assert_eq!(with(&status(true, "enabled", "2026-01-31T00:00:00+00:00")), plain);
        assert_eq!(with(&status(true, "disabled", "n/a")), plain);
        assert_eq!(with(&status(false, "enabled", "n/a")), plain);
        for broken in ["", "{", "[]", "{\"attached\": true}"] {
            assert_eq!(with(broken), plain, "{broken}");
        }
    }

    #[test]
    fn a_derivative_goes_by_its_base_only_when_it_gets_the_updates_there() {
        let mint = "ID=linuxmint\nID_LIKE=\"ubuntu debian\"\nVERSION_ID=\"22\"\nVERSION_CODENAME=wilma\nUBUNTU_CODENAME=noble";
        let line = "deb http://archive.ubuntu.com/ubuntu noble main\n\
                    deb [arch=amd64] http://security.ubuntu.com/ubuntu noble-security main";
        let list = |content| [("etc/apt/sources.list.d/base.list", content)];
        assert_eq!(until(mint, &list(line)), only("2029-05-31"));
        assert_eq!(until(mint, &[("etc/apt/sources.list", line)]), only("2029-05-31"));
        assert_eq!(until(mint, &[]), None);
        for other in [
            "deb http://archive.ubuntu.com/ubuntu noble main",
            "# deb http://security.ubuntu.com/ubuntu noble-security main",
            "deb-src http://security.ubuntu.com/ubuntu noble-security main",
        ] {
            assert_eq!(until(mint, &list(other)), None, "{other}");
        }

        let block = "Types: deb\nURIs: http://security.ubuntu.com/ubuntu\nSuites: noble noble-security";
        let blocks = |content: &str| until(mint, &[("etc/apt/sources.list.d/base.sources", content)]);
        assert_eq!(blocks(block), only("2029-05-31"));
        assert_eq!(blocks(&format!("Enabled: no\n{block}")), None);
        assert_eq!(
            blocks(&format!("Enabled: no\nSuites: other\n\nEnabled: yes\n{block}")),
            only("2029-05-31")
        );

        // Built on Debian, with its own codename or with Debian's.
        let security = "deb https://deb.debian.org/debian-security bookworm-security main";
        let lts = extended("2028-06-30", "2026-07-11");
        let lmde = "ID=linuxmint\nVERSION_CODENAME=faye\nDEBIAN_CODENAME=bookworm";
        assert_eq!(until(lmde, &list(security)), lts);
        assert_eq!(until("ID=other\nVERSION_CODENAME=bookworm", &list(security)), lts);
        assert_eq!(until("ID=other\nVERSION_CODENAME=other-rolling", &list(security)), None);
        let old = "deb http://security.debian.org/debian-security buster/updates main";
        assert_eq!(
            until("ID=other\nVERSION_CODENAME=buster", &list(old)),
            extended("2024-06-30", "2022-09-10")
        );
    }

    #[test]
    fn the_way_to_the_next_version() {
        let tool = |id: &str, files: &[&str]| {
            let dir = tempfile::tempdir().unwrap();
            write_tree(dir.path(), &files.iter().map(|f| (*f, "")).collect::<Vec<_>>());
            upgrade_tool(dir.path(), id)
        };
        let (apt, dnf) = ("usr/bin/do-release-upgrade", "usr/bin/dnf");
        assert_eq!(tool("ubuntu", &[apt]), Some(UpgradeTool::DoReleaseUpgrade));
        assert_eq!(tool("ubuntu", &[]), None);
        // Pop!_OS has the program too, but it refuses to work there.
        assert_eq!(tool("pop", &[apt]), None);
        assert_eq!(tool("fedora", &[dnf]), Some(UpgradeTool::DnfSystemUpgrade));
        assert_eq!(tool("fedora", &[dnf, "run/ostree-booted"]), None);
    }
}
