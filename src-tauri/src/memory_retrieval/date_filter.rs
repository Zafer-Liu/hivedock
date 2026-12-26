//! Shared UTC date-range parsing and matching for local L1 retrieval.
//!
//! Accepts `YYYY-MM-DD` (inclusive whole UTC day) or RFC3339 timestamps with
//! explicit timezone offsets. Matching compares against `event_time` when
//! present and parseable, falling back to `updated_at`.

use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DateRange {
    pub from: Option<DateTime<Utc>>,
    pub to: Option<DateTime<Utc>>,
    pub raw_from: Option<String>,
    pub raw_to: Option<String>,
}

const INVALID_DATE_MSG: &str = "date_from/date_to 格式无效，请使用 YYYY-MM-DD 或 RFC3339 时间戳";

fn parse_optional_bound(
    arguments: &Value,
    key: &str,
    is_end: bool,
) -> Result<(Option<DateTime<Utc>>, Option<String>), String> {
    let Some(value) = arguments.get(key) else {
        return Ok((None, None));
    };
    if value.is_null() {
        return Ok((None, None));
    }
    let raw = value
        .as_str()
        .ok_or_else(|| format!("{key} 必须是字符串"))?
        .trim();
    if raw.is_empty() {
        return Ok((None, None));
    }
    let parsed = parse_bound(raw, is_end)?;
    Ok((Some(parsed), Some(raw.to_string())))
}

fn parse_bound(raw: &str, is_end: bool) -> Result<DateTime<Utc>, String> {
    if raw.len() == 10 {
        if let Ok(date) = NaiveDate::parse_from_str(raw, "%Y-%m-%d") {
            let time = if is_end {
                NaiveTime::from_hms_nano_opt(23, 59, 59, 999_999_999)
            } else {
                NaiveTime::from_hms_opt(0, 0, 0)
            }
            .ok_or_else(|| INVALID_DATE_MSG.to_string())?;
            return Ok(DateTime::<Utc>::from_naive_utc_and_offset(
                date.and_time(time),
                Utc,
            ));
        }
    }
    DateTime::parse_from_rfc3339(raw)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|_| INVALID_DATE_MSG.to_string())
}

fn parse_timestamp_interval(raw: &str) -> Option<(DateTime<Utc>, DateTime<Utc>)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        let utc = dt.with_timezone(&Utc);
        return Some((utc, utc));
    }
    if trimmed.len() == 10 {
        if let Ok(date) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d") {
            let start = date.and_hms_opt(0, 0, 0)?;
            let end = date.and_hms_nano_opt(23, 59, 59, 999_999_999)?;
            return Some((
                DateTime::<Utc>::from_naive_utc_and_offset(start, Utc),
                DateTime::<Utc>::from_naive_utc_and_offset(end, Utc),
            ));
        }
    }
    if let Ok(naive) = NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M:%S") {
        let utc = DateTime::<Utc>::from_naive_utc_and_offset(naive, Utc);
        return Some((utc, utc));
    }
    None
}

/// Resolve a memory's effective UTC time interval from `event_time` (preferred)
/// or `updated_at` (fallback when `event_time` is absent or unparseable).
pub(crate) fn parse_memory_interval(
    event_time: Option<&str>,
    updated_at: &str,
) -> Option<(DateTime<Utc>, DateTime<Utc>)> {
    if let Some(ev) = event_time.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(interval) = parse_timestamp_interval(ev) {
            return Some(interval);
        }
    }
    parse_timestamp_interval(updated_at)
}

/// Deterministic UTC sort key (epoch milliseconds) for newest-first date browsing.
pub(crate) fn effective_sort_key(event_time: Option<&str>, updated_at: &str) -> i64 {
    parse_memory_interval(event_time, updated_at)
        .map(|(start, _)| start.timestamp_millis())
        .unwrap_or(i64::MIN)
}

impl DateRange {
    pub(crate) fn from_arguments(arguments: &Value) -> Result<Option<Self>, String> {
        let (from, raw_from) = parse_optional_bound(arguments, "date_from", false)?;
        let (to, raw_to) = parse_optional_bound(arguments, "date_to", true)?;
        if from.is_none() && to.is_none() {
            return Ok(None);
        }
        if let (Some(f), Some(t)) = (from, to) {
            if f > t {
                return Err("date_from 不能晚于 date_to".into());
            }
        }
        Ok(Some(Self {
            from,
            to,
            raw_from,
            raw_to,
        }))
    }

    /// Wide SQL prefilter window (`>= from_sql`, `< to_sql`) to accommodate
    /// timezone offsets (`-12:00`..`+14:00`) and date-only strings without
    /// dropping valid rows before exact UTC Rust filtering.
    pub(crate) fn sql_window(&self) -> (Option<String>, Option<String>) {
        let from_sql = self
            .from
            .map(|f| (f - Duration::days(1)).format("%Y-%m-%d").to_string());
        let to_sql = self
            .to
            .map(|t| (t + Duration::days(2)).format("%Y-%m-%d").to_string());
        (from_sql, to_sql)
    }

    pub(crate) fn matches(&self, event_time: Option<&str>, updated_at: &str) -> bool {
        let Some((mem_start, mem_end)) = parse_memory_interval(event_time, updated_at) else {
            return false;
        };
        let after_from = self.from.is_none_or(|f| mem_end >= f);
        let before_to = self.to.is_none_or(|t| mem_start <= t);
        after_from && before_to
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_date_only_and_rfc3339_bounds_inclusively() {
        let range = DateRange::from_arguments(&json!({
            "date_from": "2026-12-20",
            "date_to": "2026-12-20"
        }))
        .unwrap()
        .unwrap();
        assert!(range.matches(Some("2026-12-20"), "2026-12-21T00:00:00Z"));
        assert!(range.matches(Some("2026-12-20T00:00:00Z"), "2026-12-21T00:00:00Z"));
        assert!(range.matches(Some("2026-12-20T23:59:59Z"), "2026-12-21T00:00:00Z"));
        // 2026-12-21T01:00:00+08:00 == 2026-12-20T17:00:00Z (still Dec 20 UTC!)
        assert!(range.matches(Some("2026-12-21T01:00:00+08:00"), "2026-12-21T01:00:00+08:00"));
        assert!(!range.matches(Some("2026-12-19T23:59:59Z"), "2026-12-20T12:00:00Z"));
        assert!(!range.matches(Some("2026-12-21T00:00:00Z"), "2026-12-20T12:00:00Z"));
    }

    #[test]
    fn falls_back_to_updated_at_when_event_time_missing_or_unparseable() {
        let range = DateRange::from_arguments(&json!({
            "date_from": "2026-12-10"
        }))
        .unwrap()
        .unwrap();
        assert!(range.matches(None, "2026-12-15T08:00:00Z"));
        assert!(range.matches(Some("invalid-ts"), "2026-12-15T08:00:00Z"));
        assert!(!range.matches(Some("invalid-ts"), "invalid-ts-2"));
    }

    #[test]
    fn rejects_invalid_or_inverted_ranges() {
        assert!(DateRange::from_arguments(&json!({ "date_from": "2026/12/01" })).is_err());
        assert!(DateRange::from_arguments(&json!({ "date_from": 123 })).is_err());
        assert!(DateRange::from_arguments(&json!({
            "date_from": "2026-12-21",
            "date_to": "2026-12-20"
        }))
        .is_err());
        assert!(DateRange::from_arguments(&json!({ "query": "hi" })).unwrap().is_none());
        assert!(DateRange::from_arguments(&json!({ "date_from": "   ", "date_to": null }))
            .unwrap()
            .is_none());
    }
}
