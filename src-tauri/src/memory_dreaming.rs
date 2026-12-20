//! Memory Dreaming: opt-in, idle-gated, four-stage automatic memory
//! consolidation (Light Sleep -> Deep Sleep -> REM -> Wake Audit).
//!
//! Built directly on HiveDock's existing `memory_refinement` safety contract:
//! - Protected memories (`user_defined`, `pinned`, manual edits) are never touched.
//! - Every automatic mutation writes an `AppliedChange` recovery journal and
//!   cloud-sync tombstones (`local-l1:refined:` / `local-l1:restored:`).
//! - No `long_term` promotions. Only full-auto may resolve a conflict, via
//!   a separate evidence check against existing versions after scanning.
//! - Zero-LLM Light Sleep filters out isolated clean memories before LLM review.
use crate::memory_refinement::{
    self, retry, MemoryState, RefinementAction, RefinementDeleteSelection, RefinementMemory, RefinementSelection,
};
use crate::telemetry_store::dreaming::{DreamRunRecord, DreamRunSummary};
use crate::telemetry_store::dream_queue::{DreamFailurePage, DreamRetry};
use crate::telemetry_store::TelemetryStore;
use chrono::{DateTime, Duration as ChronoDuration, Local, Timelike, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, Instant};
use tauri::{Emitter, Manager};

mod automatic;
mod commands;
mod light_sleep;
mod paged;
mod policy;
#[cfg(test)]
mod tests;

pub use commands::*;
#[cfg(test)]
use commands::{dream_review_view, dream_undo_status};
use light_sleep::{
    build_light_sleep_plan, dot_unit, exact_key, pair_key, ClusterKind, DreamCluster, LightSleepPlan,
};
pub(crate) use light_sleep::{dream_recheck_at, is_cold_session};
pub(crate) use policy::{decide_auto_action, AutoActionDecision};
#[cfg(test)]
use policy::{extract_critical_identifiers, preserves_critical_facts};

pub(crate) use automatic::replacement_basis;

use crate::telemetry_store::dream_budget::{DailyBudget, DailyPause, DailyUsage};

pub(crate) const DREAMING_CONFIG_KEY: &str = "memory_dreaming_config";
const DREAMING_STATE_KEY: &str = "memory_dreaming_state";
pub(crate) const DREAM_RULE_VERSION: &str = "dream-cluster-v2";
const DREAM_MAX_RETRY_PASSES: u8 = 2;
const PROVIDER_FAILURE_LIMIT: u32 = retry::FAILURE_LIMIT;

const STARTUP_GRACE_DELAY: Duration = Duration::from_secs(30);
const CONTINUE_POLL_TICK: Duration = Duration::from_secs(30);

const HIGH_SEMANTIC_THRESHOLD: f32 = 0.85;
const SAFE_AUTO_MERGE_COSINE: f32 = 0.88;
const MEDIUM_SEMANTIC_THRESHOLD: f32 = 0.75;
const COLD_SESSION_AGE_DAYS: i64 = 30;
const MAX_CLUSTER_TARGETS: usize = 3;
const MAX_CLUSTER_CANDIDATES: usize = 4;

static DREAMING_ACTIVE: Mutex<Option<(String, Arc<AtomicBool>)>> = Mutex::new(None);

pub(crate) const USER_PAUSE: &str = "已手动暂停，只有点击继续才会恢复";

// Do not remove the lock file on drop: another process could acquire a new
// inode while a previous owner is still running. The OS releases it on exit.
struct DreamActiveGuard {
    id: String,
    _lease: Option<std::fs::File>,
}

fn execution_lease(store: &TelemetryStore) -> Result<Option<std::fs::File>, String> {
    let Some(path) = store.read_database_path() else { return Ok(None) };
    let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false)
        .open(path.with_extension("dreaming.lock")).map_err(|e| format!("无法打开梦境执行锁：{e}"))?;
    file.try_lock().map_err(|e| match e {
        std::fs::TryLockError::WouldBlock => "另一个应用实例正在执行梦境任务".to_string(),
        std::fs::TryLockError::Error(e) => format!("无法获得梦境执行锁：{e}"),
    })?;
    Ok(Some(file))
}

fn reserve_dream(store: &TelemetryStore, id: &str) -> Result<(DreamActiveGuard, Arc<AtomicBool>), String> {
    let cancel = Arc::new(AtomicBool::new(false));
    let mut active = DREAMING_ACTIVE.lock().map_err(|_| "梦境任务锁不可用".to_string())?;
    if active.is_some() { return Err("记忆做梦正在进行中，请等待完成或先暂停".into()); }
    let lease = execution_lease(store)?;
    *active = Some((id.to_string(), cancel.clone()));
    Ok((DreamActiveGuard { id: id.to_owned(), _lease: lease }, cancel))
}

impl Drop for DreamActiveGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = DREAMING_ACTIVE.lock() {
            if guard.as_ref().is_some_and(|(id, _)| id == &self.id) {
                *guard = None;
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", default)]
pub struct DreamingConfig {
    pub enabled: bool,
    /// `review_only` | `safe_auto` | `full_auto`
    pub mode: String,
    pub interval_hours: u32,
    pub min_new_memories: usize,
    pub idle_minutes: u32,
    pub quiet_hours_enabled: bool,
    pub quiet_start_hour: u8,
    pub quiet_end_hour: u8,
    pub daily_budget: DailyBudget,
}

impl Default for DreamingConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            mode: "safe_auto".into(),
            interval_hours: 24,
            min_new_memories: 20,
            idle_minutes: 10,
            quiet_hours_enabled: false,
            quiet_start_hour: 1,
            quiet_end_hour: 7,
            daily_budget: DailyBudget::default(),
        }
    }
}

impl DreamingConfig {
    pub(crate) fn normalized(mut self) -> Self {
        if !matches!(self.mode.as_str(), "review_only" | "safe_auto" | "full_auto") {
            self.mode = "review_only".into();
        }
        self.interval_hours = self.interval_hours.clamp(6, 168);
        self.min_new_memories = self.min_new_memories.clamp(5, 500);
        self.idle_minutes = self.idle_minutes.clamp(3, 60);
        self.quiet_start_hour = self.quiet_start_hour.min(23);
        self.quiet_end_hour = self.quiet_end_hour.min(23);
        self
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", default)]
pub(crate) struct DreamingState {
    pub last_run_at: Option<String>,
    pub last_error: Option<String>,
    pub last_yielded_at: Option<String>,
    pub consecutive_failures: u32,
    pub backoff_until: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct DreamingStatusView {
    pub config: DreamingConfig,
    pub daily_usage: DailyUsage,
    pub daily_blocked: bool,
    pub rejection_count: usize,
    pub running: bool,
    pub active_dream_id: Option<String>,
    pub queued_dream_id: Option<String>,
    pub pending_unreviewed: Option<usize>,
    pub last_run_at: Option<String>,
    pub last_error: Option<String>,
    pub last_yielded_at: Option<String>,
    pub latest_run: Option<DreamRunRecord>,
}

#[cfg(test)]
pub(crate) fn read_config(store: &TelemetryStore) -> DreamingConfig {
    store.dream_config().expect("valid test configuration")
}

pub(crate) fn within_window_now(config: &DreamingConfig) -> bool {
    is_within_quiet_hours(config, Local::now().hour() as u8)
}

pub(crate) fn read_state(store: &TelemetryStore) -> DreamingState {
    store
        .app_setting_get_readonly::<DreamingState>(DREAMING_STATE_KEY)
        .unwrap_or_default()
}

fn save_state(store: &TelemetryStore, state: &DreamingState) {
    if let Err(error) = store.app_setting_set(DREAMING_STATE_KEY, state) {
        eprintln!("[memory-dreaming] failed to save state: {error}");
    }
}

pub(crate) fn is_within_quiet_hours(config: &DreamingConfig, local_hour: u8) -> bool {
    if !config.quiet_hours_enabled {
        return true;
    }
    let start = config.quiet_start_hour;
    let end = config.quiet_end_hour;
    if start == end {
        return true;
    }
    if start < end {
        local_hour >= start && local_hour < end
    } else {
        // Cross-midnight window, e.g. 23:00 -> 07:00.
        local_hour >= start || local_hour < end
    }
}

pub(crate) fn is_schedule_due(
    config: &DreamingConfig,
    state: &DreamingState,
    now_utc: DateTime<Utc>,
    local_hour: u8,
) -> bool {
    if !config.enabled {
        return false;
    }
    if !is_within_quiet_hours(config, local_hour) {
        return false;
    }
    if let Some(backoff_raw) = state.backoff_until.as_deref() {
        if let Ok(backoff) = DateTime::parse_from_rfc3339(backoff_raw) {
            if now_utc < backoff.with_timezone(&Utc) {
                return false;
            }
        }
    }
    let Some(last_raw) = state.last_run_at.as_deref() else {
        return true;
    };
    let Ok(last) = DateTime::parse_from_rfc3339(last_raw) else {
        return true;
    };
    now_utc - last.with_timezone(&Utc) >= ChronoDuration::hours(i64::from(config.interval_hours))
}

pub(crate) fn is_idle_enough(
    last_activity_at: Option<&str>,
    idle_minutes: u32,
    now_utc: DateTime<Utc>,
) -> bool {
    let Some(raw) = last_activity_at else {
        return true;
    };
    let Ok(ts) = DateTime::parse_from_rfc3339(raw) else {
        return true;
    };
    now_utc - ts.with_timezone(&Utc) >= ChronoDuration::minutes(i64::from(idle_minutes))
}

fn update_dream_action_counts(record: &mut DreamRunRecord, run: &memory_refinement::StoredRun) {
    let actions: HashMap<_, _> = run.view.actions.iter().map(|a| (a.id.as_str(), a)).collect();
    let summary = &mut record.summary;
    summary.auto_merged = 0;
    summary.auto_metadata = 0;
    summary.auto_archived = 0;
    summary.auto_rewritten = 0;
    summary.auto_resolved = 0;
    summary.auto_kept = run.view.actions.iter().filter(|a| a.status == "kept").count();
    summary.auto_deleted_l1 = 0;
    summary.reversible_count = 0;
    summary.undo_restored_count = 0;
    let purged: usize = run.changes.iter().filter(|change| change.automatic).map(|change| change.purged_l0).sum();
    // Legacy diaries may predate the per-change L0 counter.
    summary.auto_purged_l0 = summary.auto_purged_l0.max(purged);
    record.auto_applied_count = 0;
    for change in run.changes.iter().filter(|change| change.automatic) {
        let Some(action) = actions.get(change.action_id.as_str()) else { continue };
        match action.status.as_str() {
            "applied" => summary.reversible_count += 1,
            "reverted" => summary.undo_restored_count += 1,
            "deleted" => {
                summary.auto_deleted_l1 += change.removed_ids.len();
                record.auto_applied_count += 1;
                continue;
            }
            _ => continue,
        }
        record.auto_applied_count += 1;
        match action.kind.as_str() {
            "merge" => {
                summary.auto_merged += 1;
                if record.mode == "full_auto" {
                    summary.auto_deleted_l1 += change.before.len().saturating_sub(change.after.len());
                }
            }
            "metadata" => summary.auto_metadata += 1,
            "archive" => summary.auto_archived += 1,
            "rewrite" => summary.auto_rewritten += 1,
            "conflict" => summary.auto_resolved += 1,
            _ => {}
        }
    }
    let pending = run.view.actions.iter().filter(|a| a.status == "pending");
    if record.mode == "full_auto" && summary.auto_decisions {
        // Completion closes any remaining internal proposals as kept, atomically
        // with the queue. Paused runs still need them for resumption.
        if record.status == "completed" { summary.auto_kept += pending.count(); }
        record.pending_review_count = 0;
        record.conflicts_count = 0;
    } else {
        record.pending_review_count = pending.clone().count();
        record.conflicts_count = pending.filter(|a| a.kind == "conflict").count();
    }
}

fn build_status_view(store: &TelemetryStore, include_pending: bool) -> Result<DreamingStatusView, String> {
    let config = store.dream_config()?;
    let state = read_state(store);
    let active_dream_id = DREAMING_ACTIVE
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|(id, _)| id.clone()));
    let latest_run = store.dream_run_list(1).ok().and_then(|mut list| list.pop());
    let queued = store.dream_job_pending()?;
    let active_dream_id = active_dream_id.or_else(|| queued.as_ref().and_then(|job| {
        execution_lease(store).is_err().then(|| job.id.clone())
    }));
    // Check for a worker in another process before considering an inventory count.
    let pending_unreviewed = if include_pending && active_dream_id.is_none() {
        store.dream_unreviewed_l1_count().ok()
    } else { None };
    let daily_usage = store.dream_daily_usage(config.daily_budget)?;
    let daily_blocked = queued.as_ref().is_some_and(|run| daily_blocked(store, run, &config, Utc::now()));
    Ok(DreamingStatusView {
        config,
        daily_usage,
        daily_blocked,
        rejection_count: store.dream_rejection_count()?,
        queued_dream_id: queued.map(|run| run.id),
        running: active_dream_id.is_some(),
        active_dream_id,
        pending_unreviewed,
        last_run_at: state.last_run_at,
        last_error: state.last_error,
        last_yielded_at: state.last_yielded_at,
        latest_run,
    })
}

fn pause_for_daily_budget(record: &mut DreamRunRecord, pause: DailyPause) {
    record.status = "paused_daily".into();
    record.summary.daily_pause = Some(pause);
    record.summary.pause_reason = None;
}

fn daily_blocked(store: &TelemetryStore, record: &DreamRunRecord, config: &DreamingConfig, now: DateTime<Utc>) -> bool {
    record.summary.daily_pause.as_ref().is_some_and(|pause|
        store.daily_pause_blocks(pause, config.daily_budget, now.with_timezone(&Local).date_naive()))
}

fn set_dream_outcome(record: &mut DreamRunRecord, reason: Option<&str>) {
    let (status, message) = match reason {
        Some("policy_unavailable") => ("paused_user", Some("无法确认当前梦境策略，请检查配置后继续")),
        Some("yielded_busy") => ("yielded_busy", Some("检测到前台繁忙，已保存可用结果并让步")),
        Some("quiet_hours") => ("paused_budget", Some("已到配置时间窗的结束时间，已保留结果和进度")),
        Some("policy_changed") => ("paused_user", Some("本轮自治级别已更改；恢复原级别后可继续，或结束本轮")),
        Some("disabled") => ("paused_budget", Some("已关闭自动做梦，已保留本轮进度")),
        Some("cancelled") => ("paused_user", Some(USER_PAUSE)),
        Some("single_done") => ("paused_user", Some("所选簇已处理，其余任务已保留。点击继续可恢复整轮。")),
        Some("single_failed") => ("paused_user", Some("所选簇仍未完成，已保留在失败队列中。")),
        _ => ("completed", None),
    };
    record.status = status.into();
    record.summary.pause_reason = message.map(str::to_string);
}

fn pause_for_policy(initial: &DreamingConfig, current: &DreamingConfig, manual: bool, hour: u8) -> Option<&'static str> {
    if initial.mode != current.mode { return Some("policy_changed"); }
    if !manual && !current.enabled { return Some("disabled"); }
    if !manual && !is_within_quiet_hours(current, hour) { return Some("quiet_hours"); }
    None
}

// Bound a single review by its own timeout and the user's automatic window.
// Neither elapsed run time nor cumulative calls determine whether to continue.
fn review_limits(current: &DreamingConfig, manual: bool) -> Option<(usize, Instant)> {
    let (calls, timeout) = memory_refinement::REVIEW_BATCH_LIMITS;
    let start = Instant::now();
    let remaining = window_budget(current, manual, Utc::now(), timeout);
    (!remaining.is_zero()).then_some((calls, start + remaining))
}

// Sample UTC minute boundaries within the short operation timeout, converting each
// back to local time so a daylight-saving jump cannot extend the configured window.
fn window_budget(config: &DreamingConfig, manual: bool, now: DateTime<Utc>, remaining: Duration) -> Duration {
    if manual || !config.quiet_hours_enabled || config.quiet_start_hour == config.quiet_end_hour {
        return remaining;
    }
    if !is_within_quiet_hours(config, now.with_timezone(&Local).hour() as u8) {
        return Duration::ZERO;
    }
    let next_minute = now.timestamp().div_euclid(60) * 60 + 60;
    let mut boundary = DateTime::<Utc>::from_timestamp(next_minute, 0).unwrap_or(now);
    loop {
        let until = (boundary - now).to_std().unwrap_or_default();
        if until >= remaining { return remaining; }
        if !is_within_quiet_hours(config, boundary.with_timezone(&Local).hour() as u8) { return until; }
        boundary += ChronoDuration::minutes(1);
    }
}

fn phase_policy(
    store: &TelemetryStore, initial: &DreamingConfig, manual: bool, cancel: &AtomicBool,
) -> Result<DreamingConfig, &'static str> {
    if cancel.load(Ordering::Acquire) { return Err("cancelled"); }
    if store.dream_pause_requested().map_err(|_| "policy_unavailable")? { return Err("cancelled"); }
    let current = store.dream_config().map_err(|_| "policy_unavailable")?;
    if let Some(reason) = pause_for_policy(initial, &current, manual, Local::now().hour() as u8) {
        return Err(reason);
    }
    if memory_refinement::is_active() || (!manual && store.is_foreground_busy()) { return Err("yielded_busy"); }
    Ok(current)
}

/// Re-evaluate at every transport boundary, including JSON repairs, smaller
/// groups and delayed retries; an admission at batch start is not authorization.
pub(crate) fn request_gate(store: &TelemetryStore, work_id: &str) -> Result<(), &'static str> {
    let (current, mode, manual, paused) = store.dream_request_policy(work_id).map_err(|_| "policy_unavailable")?;
    if paused { return Err("cancelled"); }
    if current.mode != mode { return Err("policy_changed"); }
    if !manual && !current.enabled { return Err("disabled"); }
    if !manual && !within_window_now(&current) { return Err("quiet_hours"); }
    if memory_refinement::is_active() || (!manual && store.is_foreground_busy()) { return Err("yielded_busy"); }
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct DreamPlanPolicy {
    cold_ids: HashSet<String>,
    high_sim_pairs: Vec<((String, String), f32)>,
}

pub(crate) fn new_dream_record(id: String, mode: String) -> DreamRunRecord {
    let auto_decisions = mode == "full_auto";
    DreamRunRecord {
        id, mode, refinement_run_id: None, started_at: Utc::now().to_rfc3339(), finished_at: None,
        status: "running".into(), scanned_count: 0, skipped_clean_count: 0, clusters_reviewed: 0,
        llm_calls: 0, auto_applied_count: 0, pending_review_count: 0, conflicts_count: 0,
        l3_draft_updated: false, summary: DreamRunSummary { auto_decisions, local_tracking: true, ..Default::default() },
    }
}

fn can_continue_automatically(store: &TelemetryStore, record: &DreamRunRecord, config: &DreamingConfig, now: DateTime<Utc>) -> bool {
    // A crash during a one-cluster retry is not permission to start a full slice.
    if record.summary.single_retry_cluster.is_some() { return false; }
    match record.status.as_str() {
        "paused_daily" => !daily_blocked(store, record, config, now),
        "running" | "paused_budget" | "yielded_busy" => true,
        "retry_wait" => retry_ready(record, now),
        _ => false,
    }
}

fn retry_ready(record: &DreamRunRecord, now: DateTime<Utc>) -> bool {
    record.summary.retry_at.as_deref().and_then(|at| DateTime::parse_from_rfc3339(at).ok())
        .is_none_or(|at| now >= at.with_timezone(&Utc))
}

#[derive(Default, Serialize, Deserialize)]
struct ProviderBackoff {
    failures: u32,
    until: Option<String>,
}

fn backoff_key(provider_id: &str) -> String {
    format!("memory_dream_provider_backoff:{provider_id}")
}

// Resolve only for groups that need a model. A long-running job must not
// keep using a provider after the user has changed or disabled it.
async fn review_provider(store: &TelemetryStore, record: &mut DreamRunRecord, manual: bool)
    -> Result<Option<crate::llm::LlmProvider>, String> {
    let selected = tauri::async_runtime::spawn_blocking(crate::llm::memory_extraction_provider)
        .await.map_err(|error| error.to_string())??;
    if provider_wait(store, &selected.id, record, manual, Utc::now()) { return Ok(None); }
    Ok(Some(selected))
}

// A new job must not bypass a provider throttle from an abandoned job.
fn provider_wait(store: &TelemetryStore, provider_id: &str, record: &mut DreamRunRecord, manual: bool, now: DateTime<Utc>) -> bool {
    let state = store.app_setting_get_readonly::<ProviderBackoff>(&backoff_key(provider_id)).unwrap_or_default();
    record.summary.transient_streak = state.failures;
    record.summary.retry_at = state.until;
    let open = state.failures >= PROVIDER_FAILURE_LIMIT;
    if (!open || manual) && retry_ready(record, now) {
        // Keep the old streak until a real request succeeds or fails. Checking
        // the gate alone must not clear a persisted circuit breaker.
        record.summary.retry_at = None;
        return false;
    }
    record.status = if open { "paused_provider" } else { "retry_wait" }.into();
    record.summary.pause_reason = Some(if open { "模型连续不可用，已停止自动重试。冷却后可手动继续。" }
        else { "模型仍在退避，已保留本轮进度。" }.into());
    true
}

fn defer_provider_retry(record: &mut DreamRunRecord, upstream_seconds: Option<u64>, now: DateTime<Utc>) {
    // An exhausted provider can only be probed by an explicit manual resume.
    let streak = &mut record.summary.transient_streak;
    *streak = if *streak >= PROVIDER_FAILURE_LIMIT { 1 } else { *streak + 1 };
    record.summary.pause_reason = None;
    record.summary.error = None;
    if let Some(next) = retry::schedule(*streak, upstream_seconds, now) {
        record.status = "retry_wait".into();
        record.summary.retry_at = Some(next.at.to_rfc3339());
    } else {
        record.status = "paused_provider".into();
        // No fifth automatic retry. Still respect a provider's explicit deadline.
        record.summary.retry_at = upstream_seconds.map(|s| retry::after(now, s).to_rfc3339());
        record.summary.error = Some(retry::EXHAUSTED.into());
    }
}

fn defer_review(store: &TelemetryStore, provider_id: &str, record: &mut DreamRunRecord,
    retry_after: Option<u64>) -> Result<(), String> {
    defer_provider_retry(record, retry_after, Utc::now());
    store.app_setting_set(&backoff_key(provider_id), &ProviderBackoff {
        failures: record.summary.transient_streak, until: record.summary.retry_at.clone(),
    })
}

fn review_recovered(store: &TelemetryStore, provider_id: &str, record: &mut DreamRunRecord) -> Result<(), String> {
    if record.summary.transient_streak > 0 {
        store.app_setting_set(&backoff_key(provider_id), &ProviderBackoff::default())?;
        record.summary.transient_streak = 0;
        record.summary.retry_at = None;
    }
    Ok(())
}

/// Retry unfinished groups only after visiting the tail of the legacy queue.
/// Persist the retry pass with the cursor so a restart cannot reset it.
fn start_dream_pass(run: &mut memory_refinement::StoredRun, manual: bool) -> Result<(), String> {
    if run.cursor < run.tasks.len() || run.retry_tasks.is_empty() { return Ok(()); }
    if run.dream_retry_pass >= DREAM_MAX_RETRY_PASSES {
        if !manual { return Err("重试次数已达上限，请手动继续或结束本轮".into()); }
        run.dream_retry_pass = 0;
    }
    run.dream_retry_pass += 1;
    run.cursor = *run.retry_tasks.iter().min().ok_or("没有待重试簇")?;
    run.view.cursor_batch = run.cursor;
    Ok(())
}

async fn apply_pending_dream_actions(
    store: &TelemetryStore, slot: &mut Option<memory_refinement::StoredRun>, config: &DreamingConfig,
    manual: bool, cancel: Arc<AtomicBool>, handled: &mut HashSet<String>,
    high_sim_pairs: &HashMap<(String, String), f32>, cold_ids: &HashSet<String>,
) -> Result<Option<&'static str>, String> {
    let run = slot.as_ref().ok_or("梦境状态不可用")?;
    let id = run.view.id.clone();
    let mut apply = Vec::new();
    let mut purge = Vec::new();
    let mut delete = Vec::new();
    let first = if run.dream_cluster.is_some() { run.dream_action_start } else { 0 };
    for action in run.view.actions.iter().skip(first).filter(|a| a.status == "pending") {
        if !handled.insert(action.id.clone()) { continue; }
        let decision = if run.dream_cluster.is_none() && !run.dream_deferred.is_empty() {
            let Some(evidence) = run.dream_deferred.get(&action.id) else { continue };
            let similarities = evidence.pairs.iter().cloned().collect();
            decide_auto_action(action, &config.mode, &similarities, &evidence.cold)
        } else {
            decide_auto_action(action, &config.mode, high_sim_pairs, cold_ids)
        };
        match decision {
            AutoActionDecision::Skip => {}
            decision @ (AutoActionDecision::Apply | AutoActionDecision::ApplyMergeAndPurgeDupL0) => {
                apply.push(RefinementSelection { action_id: action.id.clone(), content: None,
                    domain_ids: None, conflict_source_id: None });
                if decision == AutoActionDecision::ApplyMergeAndPurgeDupL0 { purge.push(action.id.clone()); }
            }
            AutoActionDecision::DeleteExpiredL1L0 => delete.push(RefinementDeleteSelection {
                action_id: action.id.clone(), expected_status: action.status.clone(),
            }),
        }
        if apply.len() + delete.len() >= 200 { break; }
    }
    if apply.is_empty() && delete.is_empty() { return Ok(None); }
    if let Err(reason) = phase_policy(store, config, manual, &cancel) { return Ok(Some(reason)); }
    let mutation_store = store.clone();
    let config = config.clone();
    let (run, pause) = tauri::async_runtime::spawn_blocking(move || {
        let mut run = None;
        if let Err(reason) = phase_policy(&mutation_store, &config, manual, &cancel) { return Ok((run, Some(reason))); }
        if !apply.is_empty() { run = Some(mutation_store.refinement_apply_automatic(&id, apply, &purge)?); }
        if !delete.is_empty() {
            if let Err(reason) = phase_policy(&mutation_store, &config, manual, &cancel) { return Ok((run, Some(reason))); }
            run = Some(mutation_store.refinement_delete_automatic(&id, delete)?.0);
        }
        Ok::<_, String>((run, None))
    }).await.map_err(|error| error.to_string())??;
    if let (Some(slot), Some(run)) = (slot.as_mut(), run) {
        slot.changes = run.changes;
        slot.view.actions = run.view.actions;
    }
    Ok(pause)
}

/// Continue the admitted job until completion or a real stop condition. The
/// same journal and cluster cursor survive policy yields and application restarts.
async fn execute_dream_cycle(
    store: TelemetryStore, app: Option<tauri::AppHandle>, config: DreamingConfig,
    manual: bool, mut record: DreamRunRecord, cancel: Arc<AtomicBool>, retry_cluster: Option<i64>,
) -> DreamRunRecord {
    // Keep the existing admission (including manual/single-group scope), not
    // the page, model, DB connection or batch budget, while the service rests.
    // A manually launched job must retry even with idle scheduling disabled.
    loop {
        record = run_dream_attempt(store.clone(), app.clone(), config.clone(), manual,
            record, cancel.clone(), retry_cluster).await;
        if record.status != "retry_wait" { return record; }
        if let Some(handle) = &app { let _ = handle.emit("memory-dreaming-updated", ()); }
        let wait = wait_for_review(&store, &record, &config, manual, &cancel).await;
        match wait {
            Ok(None) => continue,
            Ok(Some(reason)) => set_dream_outcome(&mut record, Some(reason)),
            Err(error) => {
                record.status = "failed".into();
                record.summary.error = Some(error);
            }
        }
        if retry_cluster.is_some() { record.status = "paused_user".into(); }
        record.summary.single_retry_cluster = None;
        record.finished_at = Some(Utc::now().to_rfc3339());
        if let Err(error) = store.dream_run_save(&record) { eprintln!("[memory-dreaming] retry pause: {error}"); }
        return record;
    }
}

async fn wait_for_review(store: &TelemetryStore, record: &DreamRunRecord, config: &DreamingConfig,
    manual: bool, cancel: &AtomicBool) -> Result<Option<&'static str>, String> {
    let at = record.summary.retry_at.as_deref().and_then(|raw| DateTime::parse_from_rfc3339(raw).ok())
        .ok_or("无法读取下次重试时间，请手动继续整理")?;
    if !retry::wait_until(at.with_timezone(&Utc), cancel, Some(store)).await? { return Ok(Some("cancelled")); }
    let current = match phase_policy(store, config, manual, cancel) {
        Ok(current) => current,
        Err(reason) => return Ok(Some(reason)),
    };
    if !manual && !is_idle_enough(store.dream_last_activity_at()?.as_deref(), current.idle_minutes, Utc::now()) {
        return Ok(Some("yielded_busy"));
    }
    Ok(None)
}

async fn run_dream_attempt(
    store: TelemetryStore, app: Option<tauri::AppHandle>, config: DreamingConfig,
    manual: bool, mut record: DreamRunRecord, cancel: Arc<AtomicBool>, retry_cluster: Option<i64>,
) -> DreamRunRecord {
    let reset_retries = manual && retry_cluster.is_none() && record.status == "failed";
    record.status = "running".into();
    record.finished_at = None;
    record.summary.scanning_with_review = false;
    record.summary.review_interleaved = false;
    record.summary.review_wait = None;
    // A legacy queued run adopts the current policy only on a full resume.
    // A one-group retry must not claim the rest of its manual decisions.
    if retry_cluster.is_none() { record.summary.auto_decisions = config.mode == "full_auto"; }
    record.summary.retry_at = None;
    record.summary.daily_pause = None;
    record.summary.single_retry_cluster = retry_cluster;
    if !record.summary.queue_planned && (record.refinement_run_id.is_none() || record.summary.queue_pages > 0) {
        record.summary.scan_progress_at_ms = Some(Utc::now().timestamp_millis());
    }
    record.summary.error = None;
    record.summary.pause_reason = None;
    let mut run_result: Result<(), String> = async {
        store.dream_run_save(&record)?;
        if let Some(handle) = &app { let _ = handle.emit("memory-dreaming-updated", ()); }
        let plan = store.dream_job_plan(&record.id)?;
        if plan.as_deref().is_none_or(|plan| plan == crate::telemetry_store::dream_queue::PLAN_MARKER) {
            return paged::execute(&store, &app, &config, manual, &mut record, &cancel, plan.is_some(), reset_retries, retry_cluster).await;
        }
        // Pre-v15 jobs keep their original plan and indices until completion.
        let policy: DreamPlanPolicy = serde_json::from_str(&plan.ok_or("缺少旧版计划")?).map_err(|e| e.to_string())?;
        let reader = store.clone();
        let id = record.id.clone();
        let mut run = tauri::async_runtime::spawn_blocking(move || reader.dream_work_load(&id))
            .await.map_err(|e| e.to_string())??;
        if run.tasks.is_empty() {
            set_dream_outcome(&mut record, None);
            return Ok(());
        }
        let high_sim_pairs = policy.high_sim_pairs.into_iter().collect::<HashMap<_, _>>();
        let last_tasks = memory_refinement::last_target_tasks(&run);
        start_dream_pass(&mut run, manual)?;
        run.view.status = "analyzing".into();
        let mut slot = Some(run);
        let mut handled = HashSet::<String>::new();
        let mut stopped_reason = None;
        let mut provider_paused = false;
        let mut compact = slot.as_ref().is_some_and(|run| run.dream_retry_pass > 0);
        loop {
            if let Err(reason) = phase_policy(&store, &config, manual, &cancel) { stopped_reason = Some(reason); break; }
            // Drain pending changes first. A crash after proposal publication but
            // before mutation must not lose the proposed write or repeat review.
            if let Some(reason) = apply_pending_dream_actions(&store, &mut slot, &config, manual, cancel.clone(),
                &mut handled, &high_sim_pairs, &policy.cold_ids).await? {
                stopped_reason = Some(reason);
                break;
            }
            if let Some(run) = slot.as_ref() {
                update_dream_action_counts(&mut record, run);
                record.clusters_reviewed = run.completed_tasks.len();
            }
            store.dream_run_save(&record)?;
            if let Some(handle) = &app { let _ = handle.emit("memory-dreaming-updated", ()); }
            let run = slot.as_mut().ok_or("梦境状态不可用")?;
            if run.cursor >= run.tasks.len() {
                if run.retry_tasks.is_empty() || run.dream_retry_pass >= DREAM_MAX_RETRY_PASSES { break; }
                // Only a new manual admission may reset exhausted retries.
                start_dream_pass(run, false)?;
                compact = true;
                memory_refinement::publish_run_io(&store, &mut slot, Vec::new()).await?;
                continue;
            }
            if run.completed_tasks.contains(&run.cursor) {
                let mut checked = Vec::new();
                while run.cursor < run.tasks.len() && run.completed_tasks.contains(&run.cursor) {
                    checked.extend(memory_refinement::finish_batch(run, &last_tasks, true));
                }
                memory_refinement::publish_run_io(&store, &mut slot, checked).await?;
                continue;
            }
            let domain = run.task_domains[run.cursor].clone();
            let quality_indices = run.task_targets[run.cursor].clone();
            let mut candidates: Vec<_> = run.tasks[run.cursor].iter().map(|&i| run.inventory[i].clone())
                .filter(|m| memory_refinement::in_domain(&m.view, &domain)).collect();
            let Some(selected) = review_provider(&store, &mut record, manual).await? else {
                provider_paused = true;
                break;
            };
            let excerpt_store = store.clone();
            candidates = tauri::async_runtime::spawn_blocking(move || {
                for state in &mut candidates { state.view.source_excerpt = excerpt_store.refinement_source_excerpt(state)?; }
                Ok::<_, String>(candidates)
            }).await.map_err(|error| error.to_string())??;
            let current = match phase_policy(&store, &config, manual, &cancel) {
                Ok(current) => current,
                Err(reason) => { stopped_reason = Some(reason); break; }
            };
            let Some(limits) = review_limits(&current, manual) else { stopped_reason = Some("quiet_hours"); break; };
            let (outcome, calls) = memory_refinement::review_batch_with_calls(&store, &mut slot,
                &selected, &candidates, &domain, &quality_indices, compact, &cancel, Some(limits)).await?;
            record.llm_calls = record.llm_calls.saturating_add(calls);
            let complete = match outcome {
                memory_refinement::BatchReviewOutcome::Reviewed(complete) => complete,
                memory_refinement::BatchReviewOutcome::InputRejected => false,
                memory_refinement::BatchReviewOutcome::Yield(reason) => { stopped_reason = Some(reason); break; }
                memory_refinement::BatchReviewOutcome::Daily(pause) => {
                    pause_for_daily_budget(&mut record, pause);
                    store.dream_run_save(&record)?;
                    provider_paused = true;
                    break;
                }
                memory_refinement::BatchReviewOutcome::Cancelled => { stopped_reason = Some("cancelled"); break; }
                memory_refinement::BatchReviewOutcome::Transient { retry_after_seconds, .. } => {
                    defer_review(&store, &selected.id, &mut record, retry_after_seconds)?;
                    store.dream_run_save(&record)?;
                    provider_paused = true;
                    break;
                }
            };
            if calls > 0 { review_recovered(&store, &selected.id, &mut record)?; }
            compact = !complete;
            let run = slot.as_mut().ok_or("梦境状态不可用")?;
            memory_refinement::record_task_result(run, complete);
            let checked = memory_refinement::finish_batch(run, &last_tasks, true);
            memory_refinement::publish_run_io(&store, &mut slot, checked).await?;
        }
        let run = slot.as_mut().ok_or("梦境状态不可用")?;
        let incomplete = stopped_reason.is_none() && !provider_paused && !run.retry_tasks.is_empty();
        run.view.status = if incomplete { "failed" } else { "ready" }.into();
        memory_refinement::publish_run_io(&store, &mut slot, Vec::new()).await?;
        if incomplete { return Err("有记忆簇超过自动重试上限，已保留结果，可手动继续本轮".into()); }
        if cancel.load(Ordering::Acquire) {
            set_dream_outcome(&mut record, Some("cancelled"));
        } else if !provider_paused {
            set_dream_outcome(&mut record, stopped_reason);
        }
        Ok(())
    }.await;
    // The ordinary passes finish first, including deferred cross-page writes.
    // Keep the job lease and the same daily ledger through AI adjudication.
    if run_result.is_ok() && record.status == "completed" && record.mode == "full_auto"
        && record.summary.auto_decisions && record.refinement_run_id.is_some() {
        run_result = automatic::finish(&store, &app, &config, manual, &mut record, &cancel, retry_cluster.is_some()).await;
    }
    if let Some(id) = &record.refinement_run_id {
        if let Ok(run) = store.dream_work_progress(id) {
            update_dream_action_counts(&mut record, &run);
            record.clusters_reviewed = run.view.completed_batches;
        }
    }
    // Persist the exact cursor and single-group scope before waiting. No
    // finished timestamp, failed notification or repeated index refresh here.
    if run_result.is_ok() && record.status == "retry_wait" {
        if cancel.load(Ordering::Acquire) {
            set_dream_outcome(&mut record, Some("cancelled"));
        } else {
            match store.dream_run_save(&record) {
                Ok(()) => return record,
                Err(error) => run_result = Err(error),
            }
        }
    }
    // A user selecting one cluster never authorizes resuming the rest of a
    // paused run, even if the request hits a provider or daily budget gate.
    if retry_cluster.is_some() && run_result.is_ok() && record.status != "completed" {
        record.status = "paused_user".into();
    }
    record.summary.single_retry_cluster = None;
    record.summary.scanning_with_review = false;
    record.summary.review_interleaved = false;
    record.summary.review_wait = None;
    record.finished_at = Some(Utc::now().to_rfc3339());
    let mut state = read_state(&store);
    if let Err(error) = run_result {
        record.status = "failed".into();
        record.summary.error = Some(error.clone());
        state.last_error = Some(error);
    } else if record.status == "completed" {
        state.last_run_at = record.finished_at.clone();
        state.last_error = None;
        state.backoff_until = None;
        state.consecutive_failures = 0;
    } else if record.status == "yielded_busy" {
        state.last_yielded_at = record.finished_at.clone();
    }
    save_state(&store, &state);
    if let Err(error) = store.dream_run_save(&record) { eprintln!("[memory-dreaming] failed to save final diary: {error}"); }
    if record.auto_applied_count > 0 {
        let _ = crate::memory_backend::queue_refined_l1_index(store.clone());
        if let Some(handle) = &app { let _ = handle.emit("memory-vault-updated", ()); }
    }
    record
}

/// Start the single opt-in, low-priority idle background Memory Dreaming scheduler.
pub fn start_memory_dreaming_scheduler(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(STARTUP_GRACE_DELAY).await;
        loop {
            let store = app.state::<TelemetryStore>().inner().clone();
            let scheduler_store = store.clone();
            let admission = tauri::async_runtime::spawn_blocking(move || {
                let admission = prepare_automatic_slice(&scheduler_store);
                let queued = scheduler_store.dream_job_pending().ok().flatten().is_some();
                (admission, queued)
            }).await;
            let mut tick = Duration::from_secs(600);
            match admission {
                Ok((Ok(Some((guard, cancel, config, record))), _)) => {
                    tick = CONTINUE_POLL_TICK;
                    let _ = execute_dream_cycle(store, Some(app.clone()), config, false, record, cancel, None).await;
                    drop(guard);
                    let _ = app.emit("memory-dreaming-updated", ());
                }
                Ok((Err(error), _)) => eprintln!("[memory-dreaming] scheduler: {error}"),
                Err(error) => eprintln!("[memory-dreaming] scheduler worker: {error}"),
                Ok((Ok(None), true)) => tick = CONTINUE_POLL_TICK,
                Ok((Ok(None), false)) => {}
            }
            tokio::time::sleep(tick).await;
        }
    });
}

type DreamAdmission = (DreamActiveGuard, Arc<AtomicBool>, DreamingConfig, DreamRunRecord);

fn prepare_automatic_slice(store: &TelemetryStore) -> Result<Option<DreamAdmission>, String> {
    let config = store.dream_config()?;
    let now = Utc::now();
    let hour = Local::now().hour() as u8;
    if !config.enabled || !is_within_quiet_hours(&config, hour) { return Ok(None); }
    let queued = store.dream_job_pending()?;
    if let Some(record) = &queued {
        if record.mode != config.mode || !can_continue_automatically(store, record, &config, now) { return Ok(None); }
    } else if !is_schedule_due(&config, &read_state(store), now, hour) {
        return Ok(None);
    }
    if memory_refinement::is_active() || store.is_foreground_busy()
        || !is_idle_enough(store.dream_last_activity_at()?.as_deref(), config.idle_minutes, now) {
        return Ok(None);
    }
    let record = match queued {
        Some(record) => record,
        None if store.dream_unreviewed_l1_count()? >= config.min_new_memories => {
            new_dream_record(uuid::Uuid::new_v4().to_string(), config.mode.clone())
        }
        None => return Ok(None),
    };
    let Ok((guard, cancel)) = reserve_dream(store, &record.id) else { return Ok(None) };
    // Recheck after claiming the admission lock: a manual start, completion or
    // abandonment can win the race with the scheduler's earlier read.
    let record = match store.dream_job_pending()? {
        Some(live) if live.id == record.id && live.mode == config.mode && can_continue_automatically(store, &live, &config, Utc::now()) => live,
        Some(_) => return Ok(None),
        None if store.dream_run_get(&record.id)?.is_none() => {
            store.dream_job_start(&record)?;
            record
        }
        None => return Ok(None),
    };
    store.dream_admit_slice(&record.id, false)?;
    Ok(Some((guard, cancel, config, record)))
}

fn prepare_manual_slice(store: &TelemetryStore, retry: Option<&DreamRetry>) -> Result<DreamAdmission, String> {
    if memory_refinement::is_active() { return Err("手动清洗正在使用模型，请等当前分析停下再继续做梦".into()); }
    let config = store.dream_config()?;
    let queued = store.dream_job_pending()?;
    if let Some(target) = retry {
        if queued.as_ref().is_none_or(|job| job.id != target.dream_id) {
            return Err("该轮任务已结束或已切换，未启动新的梦境".into());
        }
    }
    let id = queued.as_ref().map(|run| run.id.clone()).unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let (guard, cancel) = reserve_dream(store, &id)?;
    let record = match store.dream_job_pending()? {
        Some(live) if live.id == id => live,
        Some(_) => return Err("梦境队列已更新，请刷新后重试".into()),
        None if queued.is_none() => {
            let record = new_dream_record(id, config.mode.clone());
            store.dream_job_start(&record)?;
            record
        }
        None => return Err("本轮已完成或结束，请刷新后重试".into()),
    };
    if record.mode != config.mode { return Err("本轮自治级别已更改；请恢复原级别后继续，或结束本轮".into()); }
    if !retry_ready(&record, Utc::now()) { return Err("模型仍在退避，请到简报显示的时间后继续".into()); }
    if daily_blocked(store, &record, &config, Utc::now()) { return Err("今日梦境预算不足，请调整预算或次日继续".into()); }
    if let Some(target) = retry { store.dream_validate_retry(target)?; }
    store.dream_admit_slice(&record.id, true)?;
    Ok((guard, cancel, config, record))
}

