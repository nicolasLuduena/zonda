use std::time::{SystemTime, UNIX_EPOCH};

/// Returns the current UTC timestamp formatted as RFC 3339 (`YYYY-MM-DDTHH:MM:SSZ`).
pub fn now_rfc3339() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    format_unix_seconds_utc(secs)
}

/// Converts Unix epoch seconds (UTC) into an RFC 3339 timestamp string (`YYYY-MM-DDTHH:MM:SSZ`).
///
/// Uses Howard Hinnant's proleptic Gregorian `civil_from_days` algorithm with pure integer math.
pub fn format_unix_seconds_utc(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let secs_of_day = unix_secs % 86_400;
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }

    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_known_utc_timestamps() {
        assert_eq!(format_unix_seconds_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_unix_seconds_utc(951_827_696), "2000-02-29T12:34:56Z");
        assert_eq!(
            format_unix_seconds_utc(1_709_251_199),
            "2024-02-29T23:59:59Z"
        );
        assert_eq!(
            format_unix_seconds_utc(1_797_319_200),
            "2026-12-15T07:20:00Z"
        );
    }
}
