//! A delayed retry is a fresh, authorized review of unfinished work. Never
//! sleep inside a transaction, an HTTP request or a batch's execution budget.
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

// Intervals since the previous failure, not offsets from the first attempt.
const DELAYS: [u64; 4] = [60, 5 * 60, 15 * 60, 30 * 60];
pub(crate) const FAILURE_LIMIT: u32 = DELAYS.len() as u32 + 1;
pub(crate) const EXHAUSTED: &str = "自动重试 4 次后仍未成功，请检查模型服务或网络后再试。";

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Pending {
    pub attempt: u32,
    pub at: DateTime<Utc>,
}

pub(crate) fn after(now: DateTime<Utc>, seconds: u64) -> DateTime<Utc> {
    // Keep even an overflowing Retry-After round-trippable as RFC 3339.
    let limit = DateTime::<Utc>::from_timestamp(253_402_300_799, 0).expect("end of year 9999");
    i64::try_from(seconds).ok().and_then(TimeDelta::try_seconds)
        .and_then(|delay| now.checked_add_signed(delay)).unwrap_or(limit).min(limit)
}

pub(crate) fn schedule(failures: u32, retry_after: Option<u64>, now: DateTime<Utc>) -> Option<Pending> {
    let delay = *DELAYS.get(failures.checked_sub(1)? as usize)?;
    Some(Pending { attempt: failures, at: after(now, delay.max(retry_after.unwrap_or(0))) })
}

/// Recheck wall time when waking from system sleep. A local pause is cheap to
/// observe; less frequent durable checks also catch pauses from another process.
pub(crate) async fn wait_until(at: DateTime<Utc>, cancel: &AtomicBool,
    dream: Option<&crate::telemetry_store::TelemetryStore>) -> Result<bool, String> {
    let mut next_check = tokio::time::Instant::now();
    loop {
        if cancel.load(Ordering::Acquire) { return Ok(false); }
        let left = (at - Utc::now()).to_std().unwrap_or_default();
        if let Some(store) = dream {
            if left.is_zero() || tokio::time::Instant::now() >= next_check {
                if store.dream_pause_requested()? { return Ok(false); }
                next_check = tokio::time::Instant::now() + Duration::from_secs(5);
            }
        }
        if left.is_zero() { return Ok(true); }
        tokio::time::sleep(left.min(Duration::from_secs(1))).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_schedule_uses_the_later_deadline_and_never_adds_a_fifth_retry() {
        let now = Utc::now();
        assert!(schedule(0, None, now).is_none());
        for (attempt, seconds) in [(1, 60), (2, 300), (3, 900), (4, 1800)] {
            let next = schedule(attempt, Some(10), now).unwrap();
            assert_eq!(next.attempt, attempt);
            assert_eq!(next.at - now, TimeDelta::seconds(seconds));
            assert_eq!(schedule(attempt, Some(3600), now).unwrap().at - now, TimeDelta::hours(1));
        }
        let far_future = schedule(1, Some(u64::MAX), now).unwrap().at;
        assert_eq!(DateTime::parse_from_rfc3339(&far_future.to_rfc3339()).unwrap().with_timezone(&Utc), far_future);
        assert!(schedule(5, Some(3600), now).is_none());
        assert!(schedule(u32::MAX, None, now).is_none());
    }

    #[tokio::test]
    async fn cancelled_wait_does_not_send_even_at_the_retry_boundary() {
        let now = Utc::now();
        let cancel = AtomicBool::new(true);
        assert!(!wait_until(now + TimeDelta::minutes(30), &cancel, None).await.unwrap());
        assert!(!wait_until(now, &cancel, None).await.unwrap());
        cancel.store(false, Ordering::Release);
        assert!(wait_until(now, &cancel, None).await.unwrap());
    }
}
