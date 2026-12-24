//! The NVMe health log as `smartctl -j -a` prints it.

use std::path::Path;

use serde_json::Value;

use super::round;
use crate::model::Smart;
use crate::util;

/// Administrator tools often live in folders that are not on a normal user's `$PATH`, but
/// `sudo` finds them there.
pub(super) fn installed(program: &str) -> bool {
    util::has(program)
        || ["/usr/sbin", "/usr/local/sbin", "/sbin"].iter().any(|dir| Path::new(dir).join(program).is_file())
}

/// Parse `smartctl -j -a` for an NVMe disk.
pub fn parse_smart(json: &str) -> Option<Smart> {
    let all: Value = serde_json::from_str(json).ok()?;
    let log = all.get("nvme_smart_health_information_log")?.as_object()?;
    if log.is_empty() {
        return None;
    }
    let num = |key: &str| log.get(key).and_then(Value::as_f64);
    let written = num("data_units_written");
    Some(Smart {
        model: all.get("model_name").and_then(Value::as_str).map(str::to_string),
        critical_warning: num("critical_warning"),
        temperature_c: num("temperature"),
        available_spare: num("available_spare"),
        available_spare_threshold: num("available_spare_threshold"),
        percentage_used: num("percentage_used"),
        data_units_written: written,
        // NVMe counts in units of 1000 blocks of 512 bytes.
        tb_written: written.map(|u| round(u * 512_000.0 / 1e12, 2)),
        power_on_hours: num("power_on_hours"),
        unsafe_shutdowns: num("unsafe_shutdowns"),
        media_errors: num("media_errors"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_health_log() {
        let s = parse_smart(
            r#"{"model_name":"INTEL SSDPEKNU512GZ","nvme_smart_health_information_log":{
                "critical_warning":0,"temperature":40,"percentage_used":23,
                "data_units_written":155085930,"unsafe_shutdowns":363}}"#,
        )
        .unwrap();
        assert_eq!(s.percentage_used, Some(23.0));
        assert_eq!(s.tb_written, Some(79.4));
        assert_eq!(s.unsafe_shutdowns, Some(363.0));
        assert_eq!(s.media_errors, None);
    }

    #[test]
    fn rejects_output_without_a_health_log() {
        for bad in ["", "not json", "{}", "[]", r#"{"nvme_smart_health_information_log":{}}"#] {
            assert_eq!(parse_smart(bad), None, "{bad}");
        }
    }
}
