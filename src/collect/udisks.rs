//! The NVMe health log without a password. udisks 2.10 and newer reads it by itself every few
//! minutes and tells it to every user. Older versions don't, and some systems have no udisks.

use std::time::Duration;

use serde_json::{Map, Value};

use super::round;
use crate::model::Smart;
use crate::util::run;

const SERVICE: &str = "org.freedesktop.UDisks2";
const CONTROLLER: &str = "org.freedesktop.UDisks2.NVMe.Controller";
/// udisks answers from memory, so more than this means that it hangs.
const LIMIT: Duration = Duration::from_secs(5);

/// The health of the SSD with this kernel name, e.g. "nvme0n1".
pub(super) fn smart(block: &str) -> Option<Smart> {
    let path = format!("/org/freedesktop/UDisks2/block_devices/{block}");
    let drive = busctl(&["get-property", SERVICE, &path, "org.freedesktop.UDisks2.Block", "Drive"])?;
    let drive = parse_text(&drive)?;
    let log = busctl(&["call", SERVICE, &drive, CONTROLLER, "SmartGetAttributes", "a{sv}", "0"])?;
    let properties = "org.freedesktop.DBus.Properties";
    let state = busctl(&["call", SERVICE, &drive, properties, "GetAll", "s", CONTROLLER])?;
    parse_smart(&log, &state)
}

fn busctl(args: &[&str]) -> Option<String> {
    // Reading needs no password. Should that change one day, nobody is asked for one.
    let base = ["busctl", "--system", "--json=short", "--allow-interactive-authorization=no"];
    let out = run(&[&base, args].concat(), LIMIT);
    out.ok().then_some(out.stdout)
}

/// `{"type":"o","data":"/a/path"}`
fn parse_text(json: &str) -> Option<String> {
    let answer: Value = serde_json::from_str(json).ok()?;
    Some(answer.get("data")?.as_str()?.to_string())
}

/// `{"type":"a{sv}","data":[{"name":{"type":"t","data":1}}]}`
fn parse_named_values(json: &str) -> Option<Map<String, Value>> {
    let mut answer: Value = serde_json::from_str(json).ok()?;
    match answer.get_mut("data")?.get_mut(0)?.take() {
        Value::Object(values) => Some(values),
        _ => None,
    }
}

/// `log` is the answer of `SmartGetAttributes`, `state` are the properties of the controller.
/// The units are those of `smartctl`, because the history compares both.
fn parse_smart(log: &str, state: &str) -> Option<Smart> {
    let (log, state) = (parse_named_values(log)?, parse_named_values(state)?);
    let num = |all: &Map<String, Value>, key: &str| all.get(key)?.get("data")?.as_f64();
    // The time of the last reading. 0 means that there was none, and then nothing else counts.
    num(&state, "SmartUpdated").filter(|time| *time > 0.0)?;
    let bytes_written = num(&log, "total_data_written");
    Some(Smart {
        model: None,
        critical_warning: state.get("SmartCriticalWarning").and_then(warning_bits),
        // In kelvin, so 0 can't be a temperature.
        temperature_c: num(&state, "SmartTemperature").filter(|kelvin| *kelvin > 0.0).map(|k| k - 273.0),
        available_spare: num(&log, "avail_spare"),
        available_spare_threshold: num(&log, "spare_thresh"),
        // The number this is all about. Without it, it is not the answer we know.
        percentage_used: Some(num(&log, "percent_used")?),
        data_units_written: bytes_written.map(|bytes| bytes / 512_000.0),
        tb_written: bytes_written.map(|bytes| round(bytes / 1e12, 2)),
        power_on_hours: num(&state, "SmartPowerOnHours"),
        unsafe_shutdowns: num(&log, "unsafe_shutdowns"),
        media_errors: num(&log, "media_errors"),
    })
}

/// udisks names the bits of the NVMe standard. These are the bits again, as `smartctl` has them.
fn warning_bits(property: &Value) -> Option<f64> {
    let words = property.get("data")?.as_array()?;
    let bit = |word: &Value| match word.as_str() {
        Some("spare") => 1,
        Some("temperature") => 2,
        Some("degraded") => 4,
        Some("readonly") => 8,
        Some("volatile_mem") => 16,
        Some("pmr_readonly") => 32,
        // Not used by the standard. A warning with a new name is still a warning.
        _ => 64,
    };
    Some(f64::from(words.iter().map(bit).fold(0, |all, bit| all | bit)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOG: &str = r#"{"type":"a{sv}","data":[{"avail_spare":{"type":"y","data":100},"spare_thresh":{"type":"y","data":10},"percent_used":{"type":"y","data":25},"total_data_read":{"type":"t","data":89865107968000},"total_data_written":{"type":"t","data":87536761856000},"ctrl_busy_time":{"type":"t","data":45974},"power_cycles":{"type":"t","data":4867},"unsafe_shutdowns":{"type":"t","data":365},"media_errors":{"type":"t","data":0},"num_err_log_entries":{"type":"t","data":0},"temp_sensors":{"type":"aq","data":[0,0,0,0,0,0,0,0]},"wctemp":{"type":"q","data":350}}]}"#;
    const STATE: &str = r#"{"type":"a{sv}","data":[{"State":{"type":"s","data":"live"},"SmartUpdated":{"type":"t","data":1798104090},"SmartCriticalWarning":{"type":"as","data":[]},"SmartPowerOnHours":{"type":"t","data":20198},"SmartTemperature":{"type":"q","data":311},"SmartSelftestPercentRemaining":{"type":"i","data":-1}}]}"#;

    #[test]
    fn reads_the_health_in_the_units_of_smartctl() {
        let expected = Smart {
            model: None,
            critical_warning: Some(0.0),
            temperature_c: Some(38.0),
            available_spare: Some(100.0),
            available_spare_threshold: Some(10.0),
            percentage_used: Some(25.0),
            data_units_written: Some(170_970_238.0),
            tb_written: Some(87.54),
            power_on_hours: Some(20198.0),
            unsafe_shutdowns: Some(365.0),
            media_errors: Some(0.0),
        };
        assert_eq!(parse_smart(LOG, STATE), Some(expected));
    }

    #[test]
    fn finds_the_drive() {
        let answer = r#"{"type":"o","data":"/org/freedesktop/UDisks2/drives/INTEL_SSDPEKNU512GZ_123"}"#;
        assert_eq!(
            parse_text(answer).as_deref(),
            Some("/org/freedesktop/UDisks2/drives/INTEL_SSDPEKNU512GZ_123")
        );
        for bad in ["", "{}", r#"{"type":"u","data":1}"#] {
            assert_eq!(parse_text(bad), None, "{bad}");
        }
    }

    #[test]
    fn what_is_missing_stays_unknown() {
        let log = r#"{"type":"a{sv}","data":[{"percent_used":{"type":"y","data":3}}]}"#;
        let state = r#"{"type":"a{sv}","data":[{"SmartUpdated":{"type":"t","data":1},"SmartTemperature":{"type":"q","data":0}}]}"#;
        assert_eq!(parse_smart(log, state), Some(Smart { percentage_used: Some(3.0), ..Smart::default() }));
    }

    #[test]
    fn an_answer_without_a_reading_is_none() {
        let never = STATE.replace("1798104090", "0");
        assert_eq!(parse_smart(LOG, &never), None);
        let empty = r#"{"type":"a{sv}","data":[{}]}"#;
        for bad in ["", "not json", "{}", "[]", r#"{"type":"a{sv}","data":[]}"#, empty] {
            assert_eq!(parse_smart(bad, STATE), None, "{bad}");
            assert_eq!(parse_smart(LOG, bad), None, "{bad}");
        }
        assert_eq!(parse_smart(&LOG.replace("percent_used", "something_else"), STATE), None);
    }

    #[test]
    fn warning_words_become_the_bits_of_the_standard() {
        let bits = |words: &str| {
            let state =
                STATE.replace(r#""type":"as","data":[]"#, &format!(r#""type":"as","data":[{words}]"#));
            parse_smart(LOG, &state).unwrap().critical_warning
        };
        let words = ["spare", "temperature", "degraded", "readonly", "volatile_mem", "pmr_readonly"];
        for (i, word) in words.iter().enumerate() {
            assert_eq!(bits(&format!("{word:?}")), Some(f64::from(1 << i)), "{word}");
        }
        assert_eq!(bits(r#""spare","readonly""#), Some(9.0));
        assert_eq!(bits(r#""a_new_word""#), Some(64.0));
        assert_eq!(
            parse_smart(LOG, &STATE.replace("SmartCriticalWarning", "X")).unwrap().critical_warning,
            None
        );
    }
}
