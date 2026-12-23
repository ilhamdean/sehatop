//! Reading what other tools say about the room they take.

use std::path::{Path, PathBuf};

/// The socket Docker talks to, from the address of its current context. `None` for a Docker on
/// another computer: a developer may have a server selected, and that must never be cleaned.
pub(super) fn local_docker(address: &str) -> Option<&str> {
    Some(address.trim()).filter(|a| a.starts_with("unix:///"))
}

/// What Docker could free of one kind ("Images", "Containers", "Local Volumes", "Build Cache").
/// `output` has one JSON object per line, from `docker system df --format '{{json .}}'`.
pub(super) fn reclaimable(output: &str, kind: &str) -> Option<u64> {
    output
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find(|row| row["Type"] == kind)
        .and_then(|row| docker_size(row["Reclaimable"].as_str()?))
}

/// "7.135GB (81%)" -> 7,135,000,000. Docker counts in decimal units.
fn docker_size(text: &str) -> Option<u64> {
    let (number, unit) = split_unit(text.split_whitespace().next()?)?;
    let factor = match unit {
        "B" => 1.0,
        "kB" | "KB" => 1e3,
        "MB" => 1e6,
        "GB" => 1e9,
        "TB" => 1e12,
        _ => return None,
    };
    // Rounded, because 8.431 * 1e9 is a hair below the whole number.
    Some((number * factor).round() as u64)
}

/// `journalctl --disk-usage`: "Archived and active journals take up 975.6M in the file system."
/// systemd counts in binary units.
pub(super) fn journal_size(output: &str) -> Option<u64> {
    let (number, unit) = split_unit(output.split_once("take up ")?.1.split_whitespace().next()?)?;
    let power = match unit {
        "" | "B" => 0,
        "K" => 1,
        "M" => 2,
        "G" => 3,
        "T" => 4,
        _ => return None,
    };
    Some((number * 1024_f64.powi(power)).round() as u64)
}

fn split_unit(text: &str) -> Option<(f64, &str)> {
    let end = text.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(text.len());
    let (number, unit) = text.split_at(end);
    Some((number.parse().ok()?, unit))
}

/// The folder from `go env GOCACHE`, only to measure it: `go clean` finds and deletes its own
/// files. Go also answers "off", and a wrong setting may name the home folder or one above it,
/// whose size would say nothing about Go.
pub(super) fn go_cache(answer: &str, home: &Path) -> Option<PathBuf> {
    let path = Path::new(answer.trim());
    let real = path.is_absolute().then(|| path.canonicalize().ok())??;
    (real.is_dir() && !home.starts_with(&real)).then_some(real)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DF: &str = r#"{"Active":"24","Reclaimable":"8.431GB (52%)","Size":"16.1GB","TotalCount":"90","Type":"Images"}
{"Active":"7","Reclaimable":"0B (0%)","Size":"8.469MB","TotalCount":"30","Type":"Containers"}
{"Active":"0","Reclaimable":"10.68GB","Size":"13.1GB","TotalCount":"248","Type":"Build Cache"}
"#;

    #[test]
    fn docker_rows_are_found_by_type() {
        assert_eq!(reclaimable(DF, "Images"), Some(8_431_000_000));
        assert_eq!(reclaimable(DF, "Containers"), Some(0));
        assert_eq!(reclaimable(DF, "Build Cache"), Some(10_680_000_000));
        assert_eq!(reclaimable(DF, "Local Volumes"), None);
        assert_eq!(reclaimable("Cannot connect to the Docker daemon", "Images"), None);
        assert_eq!(reclaimable(r#"{"Type":"Images"}"#, "Images"), None);
    }

    #[test]
    fn docker_sizes_with_every_unit() {
        assert_eq!(docker_size("566B"), Some(566));
        assert_eq!(docker_size("1.5kB (3%)"), Some(1_500));
        assert_eq!(docker_size("2.031MB (23%)"), Some(2_031_000));
        assert_eq!(docker_size("1.2TB"), Some(1_200_000_000_000));
        for bad in ["", "   ", "GB", "N/A", "12 apples", "1.2.3GB", "5XB"] {
            assert_eq!(docker_size(bad), None, "{bad}");
        }
    }

    #[test]
    fn only_a_docker_on_this_computer_is_local() {
        assert_eq!(local_docker("unix:///var/run/docker.sock\n"), Some("unix:///var/run/docker.sock"));
        for other in ["ssh://user@server", "tcp://127.0.0.1:2375", "", "unix://"] {
            assert_eq!(local_docker(other), None, "{other}");
        }
    }

    #[test]
    fn journal_sizes_are_binary() {
        let text = |size: &str| format!("Archived and active journals take up {size} in the file system.\n");
        assert_eq!(journal_size(&text("200.0M")), Some(200 << 20));
        assert_eq!(journal_size(&text("4.0G")), Some(4 << 30));
        assert_eq!(journal_size(&text("0B")), Some(0));
        assert_eq!(journal_size(&text("many")), None);
        assert_eq!(journal_size("No journal files were found."), None);
        assert_eq!(journal_size("take up "), None);
    }

    #[test]
    fn a_strange_go_cache_is_not_measured() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap().join("home");
        let cache = home.join(".cache/go-build");
        std::fs::create_dir_all(&cache).unwrap();
        assert_eq!(go_cache(&format!("{}\n", cache.display()), &home), Some(cache));
        for answer in ["", "off", ".", "..", "/", home.to_str().unwrap(), "/definitely/not/there"] {
            assert_eq!(go_cache(answer, &home), None, "{answer}");
        }
    }
}
