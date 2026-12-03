//! 日期时间工具：与 JS `Date.parse` / `Date.prototype.toISOString` 对齐。

use chrono::{NaiveDate, NaiveDateTime, TimeZone};

/// `new Date(seconds * 1000).toISOString()`（毫秒精度，UTC，带 `Z`）。
pub fn to_iso(seconds: Option<f64>) -> Option<String> {
    let seconds = seconds?;
    if !seconds.is_finite() {
        return None;
    }
    let millis = (seconds * 1000.0) as i64;
    chrono::DateTime::from_timestamp_millis(millis)
        .map(|value| value.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
}

/// `Date.parse(text)`，返回 Unix 秒；无法解析时返回 `None`。
///
/// 与 JS 一致：带时区的按绝对值解析，不带时区的按本地时间解析，纯日期按 UTC。
pub fn date_parse(text: &str) -> Option<f64> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }

    if let Ok(value) = chrono::DateTime::parse_from_rfc3339(text) {
        return Some(value.timestamp_millis() as f64 / 1000.0);
    }

    for format in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M",
    ] {
        if let Ok(value) = NaiveDateTime::parse_from_str(text, format) {
            let local = chrono::Local.from_local_datetime(&value).earliest()?;
            return Some(local.timestamp_millis() as f64 / 1000.0);
        }
    }

    if let Ok(value) = NaiveDate::parse_from_str(text, "%Y-%m-%d") {
        let naive = value.and_hms_opt(0, 0, 0)?;
        return Some(naive.and_utc().timestamp_millis() as f64 / 1000.0);
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_iso_like_javascript() {
        assert_eq!(
            to_iso(Some(0.0)).as_deref(),
            Some("1970-01-01T00:00:00.000Z")
        );
        assert_eq!(
            to_iso(Some(1_767_323_045.0)).as_deref(),
            Some("2026-01-02T03:04:05.000Z")
        );
        assert_eq!(to_iso(None), None);
        assert_eq!(to_iso(Some(f64::NAN)), None);
    }

    #[test]
    fn parses_iso_timestamps() {
        let parsed = date_parse("2026-01-02T03:04:05.000Z").unwrap();
        assert!((parsed - 1_767_323_045.0).abs() < 1e-6);
        assert!(date_parse("not a date").is_none());
        assert!(date_parse("").is_none());
    }
}
