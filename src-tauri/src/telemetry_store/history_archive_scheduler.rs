//! Opt-in, low-priority throttled background scheduler for history archival.
//!
//! Design contract (see docs/34-history-detail-archival-proposal.md §5):
//! - Strictly opt-in (`enabled = false` by default); never runs on upgrade or
//!   during the startup critical path.
//! - Runs as one independent background loop with bounded batches and short
//!   per-shard transactions; never consumes LLM extraction concurrency budget.
//! - Yields immediately when foreground readers, writers, or manual maintenance
//!   are busy.
//! - Never runs `VACUUM` automatically; database compaction remains an explicit
//!   manual action with disk free-space verification.

use super::{
    run_archive_on_store_with_options, HistoryArchiveRunReport, MaintenanceGuard,
    DEFAULT_RETENTION_DAYS,
};
use crate::telemetry_store::TelemetryStore;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;
use tauri::Emitter;

const HISTORY_ARCHIVE_AUTO_CONFIG_KEY: &str = "history_archive_auto_config";
const HISTORY_ARCHIVE_AUTO_STATE_KEY: &str = "history_archive_auto_state";

const DEFAULT_INTERVAL_HOURS: u32 = 24;
const DEFAULT_BG_BATCH_ROWS: u32 = 500;
const MIN_BG_BATCH_ROWS: u32 = 50;
const MAX_BG_BATCH_ROWS: u32 = 2000;

/// Startup grace delay after frontend readiness so archival never competes with
/// startup hydration, transcript backfill, or initial usage calculation.
const HISTORY_ARCHIVE_STARTUP_DELAY: Duration = Duration::from_secs(900);
/// Idle wake cadence when waiting for the next scheduled interval.
const HISTORY_ARCHIVE_IDLE_TICK: Duration = Duration::from_secs(1800);
/// Gentle delay before continuing a multi-batch backlog.
const HISTORY_ARCHIVE_CONTINUE_DELAY: Duration = Duration::from_secs(30);
/// Backoff when foreground reads/writes or manual maintenance are active.
const HISTORY_ARCHIVE_BUSY_BACKOFF: Duration = Duration::from_secs(60);
/// Brief inter-shard disk I/O throttle pause during background execution.
const HISTORY_ARCHIVE_SHARD_PAUSE: Duration = Duration::from_millis(50);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", default)]
pub struct HistoryArchiveAutoConfig {
    pub enabled: bool,
    pub retention_days: u32,
    pub interval_hours: u32,
    pub batch_rows: u32,
}

impl Default for HistoryArchiveAutoConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            retention_days: DEFAULT_RETENTION_DAYS,
            interval_hours: DEFAULT_INTERVAL_HOURS,
            batch_rows: DEFAULT_BG_BATCH_ROWS,
        }
    }
}

impl HistoryArchiveAutoConfig {
    pub(crate) fn normalized(mut self) -> Self {
        self.retention_days = self.retention_days.clamp(1, 3650);
        self.interval_hours = self.interval_hours.clamp(1, 168);
        self.batch_rows = self.batch_rows.clamp(MIN_BG_BATCH_ROWS, MAX_BG_BATCH_ROWS);
        self
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", default)]
pub(crate) struct HistoryArchiveAutoState {
    pub last_run_at: Option<String>,
    pub last_archived_events: u64,
    pub last_archived_mcp_logs: u64,
    pub last_raw_bytes: u64,
    pub last_error: Option<String>,
    pub last_yielded_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct HistoryArchiveScheduleSettings {
    pub enabled: bool,
    pub retention_days: u32,
    pub interval_hours: u32,
    pub batch_rows: u32,
    pub last_run_at: Option<String>,
    pub last_archived_events: u64,
    pub last_archived_mcp_logs: u64,
    pub last_raw_bytes: u64,
    pub last_error: Option<String>,
    pub last_yielded_at: Option<String>,
}

impl HistoryArchiveScheduleSettings {
    fn combine(config: HistoryArchiveAutoConfig, state: HistoryArchiveAutoState) -> Self {
        let config = config.normalized();
        Self {
            enabled: config.enabled,
            retention_days: config.retention_days,
            interval_hours: config.interval_hours,
            batch_rows: config.batch_rows,
            last_run_at: state.last_run_at,
            last_archived_events: state.last_archived_events,
            last_archived_mcp_logs: state.last_archived_mcp_logs,
            last_raw_bytes: state.last_raw_bytes,
            last_error: state.last_error,
            last_yielded_at: state.last_yielded_at,
        }
    }
}

pub(crate) fn parse_auto_config(raw: Option<Value>) -> HistoryArchiveAutoConfig {
    let mut config = HistoryArchiveAutoConfig::default();
    match raw {
        Some(Value::Bool(enabled)) => config.enabled = enabled,
        Some(value) => {
            if let Ok(parsed) = serde_json::from_value::<HistoryArchiveAutoConfig>(value) {
                config = parsed;
            }
        }
        None => {}
    }
    config.normalized()
}

pub(crate) fn read_auto_config(store: &TelemetryStore) -> HistoryArchiveAutoConfig {
    parse_auto_config(store.app_setting_get_readonly::<Value>(HISTORY_ARCHIVE_AUTO_CONFIG_KEY))
}

pub(crate) fn read_auto_state(store: &TelemetryStore) -> HistoryArchiveAutoState {
    store
        .app_setting_get_readonly::<HistoryArchiveAutoState>(HISTORY_ARCHIVE_AUTO_STATE_KEY)
        .unwrap_or_default()
}

pub(crate) fn is_schedule_due(
    config: &HistoryArchiveAutoConfig,
    state: &HistoryArchiveAutoState,
    now: DateTime<Utc>,
) -> bool {
    if !config.enabled {
        return false;
    }
    let Some(last_raw) = state.last_run_at.as_deref() else {
        return true;
    };
    let Ok(last) = DateTime::parse_from_rfc3339(last_raw) else {
        return true;
    };
    now - last.with_timezone(&Utc) >= ChronoDuration::hours(i64::from(config.interval_hours))
}

#[derive(Debug)]
pub(crate) enum BackgroundArchiveStep {
    SkippedDisabled,
    YieldedBusy,
    Completed {
        report: HistoryArchiveRunReport,
        yielded_early: bool,
    },
}

/// Run one bounded, foreground-yielding background archive step.
/// Never invokes `VACUUM` and never blocks behind active foreground queries.
pub(crate) fn run_archive_background_step(
    store: &TelemetryStore,
    config: &HistoryArchiveAutoConfig,
    now: DateTime<Utc>,
    inter_shard_pause: Duration,
) -> Result<BackgroundArchiveStep, String> {
    let config = config.clone().normalized();
    if !config.enabled {
        return Ok(BackgroundArchiveStep::SkippedDisabled);
    }
    if store.is_foreground_busy() {
        return Ok(BackgroundArchiveStep::YieldedBusy);
    }
    let Ok(_guard) = MaintenanceGuard::try_acquire() else {
        return Ok(BackgroundArchiveStep::YieldedBusy);
    };
    // Double-check foreground activity after acquiring the maintenance gate.
    if store.is_foreground_busy() {
        return Ok(BackgroundArchiveStep::YieldedBusy);
    }

    let (report, yielded_early) = run_archive_on_store_with_options(
        store,
        config.retention_days,
        config.batch_rows,
        now,
        true,
        inter_shard_pause,
    )?;
    Ok(BackgroundArchiveStep::Completed {
        report,
        yielded_early,
    })
}

#[tauri::command]
pub fn telemetry_history_archive_schedule_get(
    state: tauri::State<'_, TelemetryStore>,
) -> Result<HistoryArchiveScheduleSettings, String> {
    let config = read_auto_config(state.inner());
    let runtime_state = read_auto_state(state.inner());
    Ok(HistoryArchiveScheduleSettings::combine(config, runtime_state))
}

#[tauri::command]
pub fn telemetry_history_archive_schedule_set(
    state: tauri::State<'_, TelemetryStore>,
    enabled: bool,
    retention_days: Option<u32>,
    interval_hours: Option<u32>,
    batch_rows: Option<u32>,
) -> Result<HistoryArchiveScheduleSettings, String> {
    let previous = read_auto_config(state.inner());
    let config = HistoryArchiveAutoConfig {
        enabled,
        retention_days: retention_days.unwrap_or(previous.retention_days),
        interval_hours: interval_hours.unwrap_or(previous.interval_hours),
        batch_rows: batch_rows.unwrap_or(previous.batch_rows),
    }
    .normalized();
    state
        .inner()
        .app_setting_set(HISTORY_ARCHIVE_AUTO_CONFIG_KEY, &config)?;
    let runtime_state = read_auto_state(state.inner());
    Ok(HistoryArchiveScheduleSettings::combine(config, runtime_state))
}

/// Start the single opt-in low-priority background archive scheduler.
/// Waits for frontend readiness plus a generous grace period so it never enters
/// the startup critical path.
pub fn start_history_archive_scheduler(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        crate::startup::wait_for_frontend_ready().await;
        tokio::time::sleep(HISTORY_ARCHIVE_STARTUP_DELAY).await;
        loop {
            let mut next_tick = HISTORY_ARCHIVE_IDLE_TICK;
            if let Some(store) = crate::telemetry_store::shared_store() {
                let config = read_auto_config(&store);
                let mut state = read_auto_state(&store);
                let now = Utc::now();
                if is_schedule_due(&config, &state, now) {
                    let store_for_step = store.clone();
                    let config_for_step = config.clone();
                    let step = tokio::task::spawn_blocking(move || {
                        run_archive_background_step(
                            &store_for_step,
                            &config_for_step,
                            now,
                            HISTORY_ARCHIVE_SHARD_PAUSE,
                        )
                    })
                    .await;
                    match step {
                        Ok(Ok(BackgroundArchiveStep::SkippedDisabled)) => {}
                        Ok(Ok(BackgroundArchiveStep::YieldedBusy)) => {
                            // Never acquire the writer mutex just to persist a yield marker
                            // while foreground work is active.
                            next_tick = HISTORY_ARCHIVE_BUSY_BACKOFF;
                        }
                        Ok(Ok(BackgroundArchiveStep::Completed {
                            report,
                            yielded_early,
                        })) => {
                            let archived_total =
                                report.archived_events + report.archived_mcp_logs;
                            if archived_total > 0 {
                                state.last_archived_events = report.archived_events;
                                state.last_archived_mcp_logs = report.archived_mcp_logs;
                                state.last_raw_bytes = report.raw_bytes_archived;
                                let _ = app.emit("telemetry-updated", ());
                            }
                            state.last_error = None;
                            if yielded_early {
                                next_tick = HISTORY_ARCHIVE_BUSY_BACKOFF;
                            } else if report.has_more {
                                next_tick = HISTORY_ARCHIVE_CONTINUE_DELAY;
                                let _ = store.app_setting_set(HISTORY_ARCHIVE_AUTO_STATE_KEY, &state);
                            } else {
                                state.last_run_at = Some(now.to_rfc3339());
                                let _ = store.app_setting_set(HISTORY_ARCHIVE_AUTO_STATE_KEY, &state);
                            }
                        }
                        Ok(Err(error)) => {
                            eprintln!("[history-archive] background run failed: {error}");
                            state.last_error = Some(error);
                            state.last_run_at = Some(now.to_rfc3339());
                            let _ = store.app_setting_set(HISTORY_ARCHIVE_AUTO_STATE_KEY, &state);
                        }
                        Err(error) => {
                            eprintln!("[history-archive] background task panicked: {error}");
                            state.last_error = Some(error.to_string());
                            state.last_run_at = Some(now.to_rfc3339());
                            let _ = store.app_setting_set(HISTORY_ARCHIVE_AUTO_STATE_KEY, &state);
                        }
                    }
                }
            }
            tokio::time::sleep(next_tick).await;
        }
    });
}
