//! Shared UTC date-range parsing and matching for cloud recall, mirroring
//! `src-tauri/src/memory_retrieval/date_filter.rs`.

use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DateRange {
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

pub fn parse_memory_interval(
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

pub fn effective_sort_key(event_time: Option<&str>, updated_at: &str) -> i64 {
    parse_memory_interval(event_time, updated_at)
        .map(|(start, _)| start.timestamp_millis())
        .unwrap_or(i64::MIN)
}

impl DateRange {
    pub fn from_arguments(arguments: &Value) -> Result<Option<Self>, String> {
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

    pub fn matches(&self, event_time: Option<&str>, updated_at: &str) -> bool {
        let Some((mem_start, mem_end)) = parse_memory_interval(event_time, updated_at) else {
            return false;
        };
        let after_from = self.from.is_none_or(|f| mem_end >= f);
        let before_to = self.to.is_none_or(|t| mem_start <= t);
        after_from && before_to
    }
}
