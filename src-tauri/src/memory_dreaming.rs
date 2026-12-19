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
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, Instant};
use tauri::{Emitter, Manager};

mod automatic;
mod paged;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SalienceTier {
    Hot,
    Warm,
    Cold,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum ClusterKind {
    Timeline = 0,
    ExactDuplicate = 1,
    HighSemantic = 2,
    Session = 3,
    MediumSemantic = 4,
    Lexical = 5,
    ColdArchive = 6,
}

struct DreamCluster {
    kind: ClusterKind,
    domain: String,
    batch: Vec<usize>,
    targets: Vec<usize>,
    max_cosine: f32,
}

struct LightSleepPlan {
    clusters: Vec<DreamCluster>,
    clean_skipped: Vec<(String, String, Option<i64>)>,
    cold_ids: HashSet<String>,
    high_sim_pairs: HashMap<(String, String), f32>,
    exact_duplicates_found: usize,
    semantic_clusters_found: usize,
    session_clusters_found: usize,
    cold_candidates_found: usize,
    hot_memories_count: usize,
}

fn exact_key(text: &str) -> &str {
    // Punctuation and case can carry facts (e.g. versions, paths and flags).
    text.trim()
}

fn dot_unit(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() {
        return 0.0;
    }
    a.iter().zip(b.iter()).map(|(x, y)| x * y).sum()
}

fn pair_key(left: &str, right: &str) -> (String, String) {
    if left < right {
        (left.to_string(), right.to_string())
    } else {
        (right.to_string(), left.to_string())
    }
}

pub(crate) fn dream_recheck_at(memory: &RefinementMemory, now: DateTime<Utc>, shallow: bool) -> Option<i64> {
    // Provisional shallow coverage can be revisited after the cache warms.
    let shallow_retry = shallow.then(|| (now + ChronoDuration::days(7)).timestamp());
    let cold_transition = (memory.durability == "session")
        .then(|| memory.event_time.as_deref().unwrap_or(&memory.updated_at))
        .and_then(|raw| DateTime::parse_from_rfc3339(raw).ok())
        .and_then(|ts| ts.checked_add_signed(ChronoDuration::days(COLD_SESSION_AGE_DAYS)))
        .map(|ts| ts.timestamp())
        .filter(|&ts| ts > now.timestamp());
    shallow_retry.into_iter().chain(cold_transition).min()
}

fn classify_salience(
    memory: &MemoryState,
    recall_count: i64,
    pinned: bool,
    now_utc: DateTime<Utc>,
) -> (f64, SalienceTier) {
    let ts_raw = memory.view.event_time.as_deref().unwrap_or(&memory.view.updated_at);
    let age_days = DateTime::parse_from_rfc3339(ts_raw)
        .map(|dt| (now_utc - dt.with_timezone(&Utc)).num_days().max(0))
        .unwrap_or(0);
    let decay = match memory.view.durability.as_str() {
        "long_term" => 1.0,
        "short_term" => (-(age_days as f64) / 45.0).exp(),
        _ => (-(age_days as f64) / 14.0).exp(),
    };
    let support = |field: &str| memory.importance.iter().filter_map(|row| row.get(field)?.as_u64()).max().unwrap_or(0);
    let sessions = support("supporting_sessions").max(memory.provenance.len() as u64).max(1);
    let agents = support("supporting_agents").max(1);
    let recall_term = ((1 + recall_count.max(0)) as f64).ln() / 3.0_f64.ln();
    let session_term = (1.0 + sessions as f64).ln() / 3.0_f64.ln();
    let score = (0.35 * recall_term.min(1.5)
        + 0.25 * session_term.min(1.5)
        + 0.25 * decay
        + if agents > 1 { 0.15 } else { 0.0 }
        + if pinned { 0.35 } else { 0.0 })
        .clamp(0.0, 1.5);
    let tier = if pinned || score >= 0.65 || recall_count >= 3 {
        SalienceTier::Hot
    } else if memory.view.durability == "session"
        && age_days >= COLD_SESSION_AGE_DAYS
        && recall_count == 0
        && sessions == 1 && agents == 1
    {
        SalienceTier::Cold
    } else {
        SalienceTier::Warm
    };
    (score, tier)
}

/// Re-evaluate the policy inside the writer transaction. Recall counters and
/// inherited provenance can change without changing the L1 content signature.
pub(crate) fn is_cold_session(memory: &MemoryState, recall_count: i64, pinned: bool) -> bool {
    !memory.protected && classify_salience(memory, recall_count, pinned, Utc::now()).1 == SalienceTier::Cold
}

/// Stage 1 (Light Sleep): Zero-LLM salience scoring, exact duplicate detection,
/// offline BGE vector clustering, same-session grouping, and clean skip filtering.
fn build_light_sleep_plan(
    inventory: &[MemoryState],
    targets: &HashSet<usize>,
    signals: &HashMap<String, (i64, bool)>,
    vectors: &HashMap<String, Vec<f32>>,
    now_utc: DateTime<Utc>,
    cancel: &AtomicBool,
) -> LightSleepPlan {
    let mut plan = LightSleepPlan {
        clusters: Vec::new(),
        clean_skipped: Vec::new(),
        cold_ids: HashSet::new(),
        high_sim_pairs: HashMap::new(),
        exact_duplicates_found: 0,
        semantic_clusters_found: 0,
        session_clusters_found: 0,
        cold_candidates_found: 0,
        hot_memories_count: 0,
    };

    let mut salience_tiers = vec![SalienceTier::Warm; inventory.len()];
    for (idx, mem) in inventory.iter().enumerate() {
        let (recall, pinned) = signals.get(&mem.view.id).copied().unwrap_or((0, false));
        let (_, tier) = classify_salience(mem, recall, pinned, now_utc);
        salience_tiers[idx] = tier;
        if tier == SalienceTier::Hot {
            plan.hot_memories_count += 1;
        } else if tier == SalienceTier::Cold && targets.contains(&idx) {
            plan.cold_ids.insert(mem.view.id.clone());
            plan.cold_candidates_found += 1;
        }
    }

    let vocabulary: Vec<_> = inventory
        .iter()
        .map(|m| memory_refinement::terms(&m.view.memory))
        .collect();
    let exact_keys: Vec<_> = inventory
        .iter()
        .map(|m| exact_key(&m.view.memory))
        .collect();

    let mut groups = BTreeMap::<String, Vec<usize>>::new();
    for (idx, mem) in inventory.iter().enumerate() {
        let labels: HashSet<_> = mem
            .view
            .domains
            .iter()
            .filter(|id| !id.is_empty() && id.as_str() != "unclassified")
            .collect();
        if labels.is_empty() {
            groups.entry("unclassified".into()).or_default().push(idx);
        } else {
            for label in labels {
                groups.entry(label.to_string()).or_default().push(idx);
            }
        }
    }

    let mut queued_targets = HashSet::<usize>::new();

    for (domain, members) in groups {
        let mut pending: HashSet<usize> = members
            .iter()
            .copied()
            .filter(|idx| targets.contains(idx))
            .collect();
        if pending.is_empty() {
            continue;
        }
        if domain == "unclassified" {
            for idx in members.into_iter().filter(|idx| targets.contains(idx)) {
                let text_len = inventory[idx].view.memory.chars().count();
                let is_cold = salience_tiers[idx] == SalienceTier::Cold;
                if is_cold || text_len < 16 || text_len > 1200 || memory_refinement::dream_local::needs_metadata_fix(&inventory[idx].view) {
                    queued_targets.insert(idx);
                    plan.clusters.push(DreamCluster {
                        kind: if is_cold { ClusterKind::ColdArchive } else { ClusterKind::Lexical },
                        domain: domain.clone(),
                        batch: vec![idx],
                        targets: vec![idx],
                        max_cosine: 0.0,
                    });
                }
            }
            continue;
        }

        // Timeline candidates take precedence over duplicate cleanup. Do not
        // let later channels retire an unresolved source in the same job.
        let mut timelines = BTreeMap::<String, Vec<usize>>::new();
        for &index in &members {
            let memory = &inventory[index];
            if memory.protected || memory_refinement::dream_local::event_at(&memory.view).is_none() { continue; }
            if let Some(key) = memory_refinement::dream_local::timeline_key(&memory.view.memory) {
                timelines.entry(key).or_default().push(index);
            }
        }
        for mut group in timelines.into_values() {
            if group.len() < 2 { continue; }
            group.sort_by_key(|&idx| memory_refinement::dream_local::event_at(&inventory[idx].view));
            // One human decision owns the whole timeline. Overlapping chunks
            // would retire the bridge ID and invalidate the next decision.
            if !group[1..].iter().any(|&i| inventory[i].view.memory != inventory[group[0]].view.memory) { continue; }
            let selected: Vec<_> = group.iter().copied().filter(|i| pending.remove(i)).collect();
            if selected.is_empty() { continue; }
            queued_targets.extend(selected.iter().copied());
            plan.clusters.push(DreamCluster { kind: ClusterKind::Timeline, domain: domain.clone(),
                batch: group, targets: selected, max_cosine: 0.0 });
        }

        // Channel A: Exact/normalized duplicates within the same domain.
        let mut by_exact: HashMap<&str, Vec<usize>> = HashMap::new();
        for &idx in &members {
            if exact_keys[idx].chars().count() >= 8 {
                by_exact.entry(exact_keys[idx]).or_default().push(idx);
            }
        }
        for (_, dupes) in by_exact {
            if dupes.len() < 2 || !dupes.iter().any(|idx| pending.contains(idx)) {
                continue;
            }
            let mut batch_targets = Vec::new();
            let mut context = Vec::new();
            for idx in dupes {
                if batch_targets.len() < MAX_CLUSTER_TARGETS && pending.remove(&idx) {
                    batch_targets.push(idx);
                } else if !batch_targets.contains(&idx) && context.len() < 1 {
                    context.push(idx);
                }
            }
            if !batch_targets.is_empty() && batch_targets.len() + context.len() >= 2 {
                let mut batch = batch_targets.clone();
                batch.extend(context);
                for &t in &batch_targets {
                    queued_targets.insert(t);
                }
                plan.exact_duplicates_found += 1;
                plan.clusters.push(DreamCluster {
                    kind: ClusterKind::ExactDuplicate,
                    domain: domain.clone(),
                    batch,
                    targets: batch_targets,
                    max_cosine: 1.0,
                });
            }
        }

        // Channel B: Offline BGE vector neighbours (zero network).
        let vectorized: Vec<(usize, &Vec<f32>)> = members
            .iter()
            .filter_map(|&idx| vectors.get(&inventory[idx].view.id).map(|v| (idx, v)))
            .collect();
        if vectorized.len() >= 2 {
            // Page through the entire label, not a fixed prefix of recent
            // context. Keep only the best alternatives across page boundaries.
            for &(anchor, anchor_vec) in &vectorized {
                if !pending.contains(&anchor) { continue; }
                let mut sims = Vec::<(usize, f32)>::with_capacity(MAX_CLUSTER_CANDIDATES);
                for page in vectorized.chunks(256) {
                    // The caller discards partial plans before any checkpoint writes.
                    if cancel.load(Ordering::Acquire) { return plan; }
                    for &(other, other_vec) in page {
                        if other == anchor || inventory[other].protected { continue; }
                        let sim = dot_unit(anchor_vec, other_vec);
                        if sim < MEDIUM_SEMANTIC_THRESHOLD { continue; }
                        let rank = sims.partition_point(|&(idx, score)| score > sim || (score == sim && idx < other));
                        if rank < MAX_CLUSTER_CANDIDATES - 1 {
                            sims.insert(rank, (other, sim));
                            sims.truncate(MAX_CLUSTER_CANDIDATES - 1);
                        }
                    }
                }
                if sims.is_empty() { continue; }
                let max_cosine = sims[0].1;
                pending.remove(&anchor);
                let mut batch_targets = vec![anchor];
                let mut context = Vec::new();
                for (other, _) in sims {
                    if batch_targets.len() < MAX_CLUSTER_TARGETS && pending.remove(&other) {
                        batch_targets.push(other);
                    } else if !batch_targets.contains(&other)
                        && batch_targets.len() + context.len() < MAX_CLUSTER_CANDIDATES
                    {
                        context.push(other);
                    }
                }
                let mut batch = batch_targets.clone();
                batch.extend(context);
                for &t in &batch_targets {
                    queued_targets.insert(t);
                }
                // Only persist similarities actually needed for proposals.
                // Include peer-to-peer pairs, not just anchor-to-peer scores.
                for (position, &left) in batch.iter().enumerate() {
                    for &right in &batch[position + 1..] {
                        let a = &inventory[left].view.id;
                        let b = &inventory[right].view.id;
                        let score = dot_unit(&vectors[a], &vectors[b]);
                        if score >= SAFE_AUTO_MERGE_COSINE { plan.high_sim_pairs.insert(pair_key(a, b), score); }
                    }
                }
                plan.semantic_clusters_found += 1;
                plan.clusters.push(DreamCluster {
                    kind: if max_cosine >= HIGH_SEMANTIC_THRESHOLD {
                        ClusterKind::HighSemantic
                    } else {
                        ClusterKind::MediumSemantic
                    },
                    domain: domain.clone(),
                    batch,
                    targets: batch_targets,
                    max_cosine,
                });
            }
        }

        // Channel C: Same conversation (session_id) continuity clusters.
        let mut session_groups: HashMap<&str, Vec<usize>> = HashMap::new();
        for &idx in &members {
            let sid = inventory[idx].view.session_id.as_str();
            if !sid.is_empty() {
                session_groups.entry(sid).or_default().push(idx);
            }
        }
        for indices in session_groups.values_mut() {
            if indices.len() < 2 {
                continue;
            }
            indices.sort_by(|&a, &b| {
                let left = &inventory[a].view;
                let right = &inventory[b].view;
                left.ordinal
                    .cmp(&right.ordinal)
                    .then_with(|| left.event_time.cmp(&right.event_time))
                    .then_with(|| a.cmp(&b))
            });
            for (pos, &anchor) in indices.iter().enumerate() {
                if !pending.contains(&anchor) {
                    continue;
                }
                pending.remove(&anchor);
                let mut batch_targets = vec![anchor];
                let mut context = Vec::new();
                let mut peers: Vec<_> = indices
                    .iter()
                    .enumerate()
                    .filter(|&(_, &idx)| idx != anchor)
                    .map(|(i, &idx)| (i.abs_diff(pos), i, idx))
                    .collect();
                peers.sort_by_key(|&(d, i, _)| (d, i));
                for (_, _, idx) in peers {
                    if batch_targets.len() < MAX_CLUSTER_TARGETS && pending.remove(&idx) {
                        batch_targets.push(idx);
                    } else if !batch_targets.contains(&idx) && context.len() < 1 {
                        context.push(idx);
                    }
                }
                let mut batch = batch_targets.clone();
                batch.extend(context);
                for &t in &batch_targets {
                    queued_targets.insert(t);
                }
                plan.session_clusters_found += 1;
                plan.clusters.push(DreamCluster {
                    kind: ClusterKind::Session,
                    domain: domain.clone(),
                    batch,
                    targets: batch_targets,
                    max_cosine: 0.0,
                });
            }
        }

        // Channel D: Strong lexical neighbours (score >= 3) for unvectorized/fallback items.
        let mut postings: HashMap<&str, Vec<usize>> = HashMap::new();
        for &idx in &members {
            for word in &vocabulary[idx] {
                postings.entry(word.as_str()).or_default().push(idx);
            }
        }
        for &anchor in &members {
            if !pending.contains(&anchor) {
                continue;
            }
            let mut scores = HashMap::<usize, usize>::new();
            for word in &vocabulary[anchor] {
                if let Some(indices) = postings.get(word.as_str()) {
                    if indices.len() > 256 {
                        continue;
                    }
                    for &idx in indices {
                        if idx != anchor {
                            *scores.entry(idx).or_default() += 1;
                        }
                    }
                }
            }
            let mut neighbours: Vec<_> = scores.into_iter().filter(|(_, s)| *s >= 3).collect();
            neighbours.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            if !neighbours.is_empty() {
                pending.remove(&anchor);
                let mut batch_targets = vec![anchor];
                let mut context = Vec::new();
                for (idx, _) in neighbours {
                    if batch_targets.len() < MAX_CLUSTER_TARGETS && pending.remove(&idx) {
                        batch_targets.push(idx);
                    } else if !batch_targets.contains(&idx) && context.len() < 1 {
                        context.push(idx);
                    }
                }
                let mut batch = batch_targets.clone();
                batch.extend(context);
                for &t in &batch_targets {
                    queued_targets.insert(t);
                }
                plan.clusters.push(DreamCluster {
                    kind: ClusterKind::Lexical,
                    domain: domain.clone(),
                    batch,
                    targets: batch_targets,
                    max_cosine: 0.0,
                });
            }
        }

        // Channel E: isolated session summaries with known metadata or retention issues.
        for idx in pending.into_iter().filter(|&idx| salience_tiers[idx] == SalienceTier::Cold
            || memory_refinement::dream_local::needs_metadata_fix(&inventory[idx].view)) {
            queued_targets.insert(idx);
            plan.clusters.push(DreamCluster {
                kind: if salience_tiers[idx] == SalienceTier::Cold { ClusterKind::ColdArchive } else { ClusterKind::Lexical },
                domain: domain.clone(),
                batch: vec![idx],
                targets: vec![idx],
                max_cosine: 0.0,
            });
        }
    }

    // Anything still in `targets` that was NOT queued in any cluster is an isolated
    // warm/hot memory with normal length -> zero-LLM clean skip!
    for &idx in targets {
        if !queued_targets.contains(&idx) {
            let mem = &inventory[idx];
            plan.clean_skipped
                .push((mem.view.id.clone(), mem.signature.clone(), dream_recheck_at(&mem.view, now_utc, true)));
        }
    }

    // Publish temporal conflicts before any overlapping cleanup proposals.
    plan.clusters.sort_by(|a, b| {
        a.kind
            .cmp(&b.kind)
            .then_with(|| {
                b.max_cosine
                    .partial_cmp(&a.max_cosine)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });

    plan
}

/// Extract critical technical identifiers (paths, ports, versions, ISO dates,
/// CLI flags, snake_case identifiers) that an automatic rewrite/merge must keep.
pub(crate) fn extract_critical_identifiers(text: &str) -> HashSet<String> {
    let mut ids = memory_refinement::dream_local::technical_ids(text);
    for raw in text.split(|c: char| {
        c.is_whitespace() || matches!(c, ',' | ';' | '(' | ')' | '[' | ']' | '{' | '}' | '"' | '\'' | '`' | '，' | '。' | '；' | '（' | '）')
    }) {
        let token = raw.trim_end_matches(['.', ':', '!', '?']);
        let has_path = token.contains('/') || token.contains('\\');
        let has_version = token.starts_with(['v', 'V'])
            && token.as_bytes().get(1).is_some_and(|b| b.is_ascii_digit())
            && token.contains('.');
        let has_flag = token.starts_with("--") && token.len() > 2;
        let has_iso_date = token.len() == 10
            && token.as_bytes()[4] == b'-'
            && token.as_bytes()[7] == b'-'
            && token.bytes().filter(u8::is_ascii_digit).count() == 8;
        let has_snake_case = token.contains('_') && token.bytes().any(|b| b.is_ascii_alphabetic())
            && token.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
        if let Some((_, port)) = token.rsplit_once(':') {
            if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) {
                ids.insert(format!(":{port}"));
            }
        }
        if has_path || has_version || has_flag || has_iso_date || has_snake_case {
            ids.insert(token.to_string());
        }
    }
    ids
}

/// Fact-Preservation Guard: verifies that automatic `merge`/`rewrite` proposals
/// do not silently drop critical technical identifiers from their source memories.
pub(crate) fn preserves_critical_facts(action: &RefinementAction) -> bool {
    let mut required = HashSet::new();
    for orig in &action.originals {
        required.extend(extract_critical_identifiers(&orig.memory));
    }
    let actual = extract_critical_identifiers(&action.content);
    // Appending a different port while keeping the old one is not a faithful rewrite either.
    required.is_subset(&actual) && memory_refinement::dream_local::technical_ids(&action.content).is_subset(&required)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AutoActionDecision {
    Skip,
    Apply,
    /// Apply merge to keep one refined L1, then purge unreferenced duplicate L0 bodies.
    ApplyMergeAndPurgeDupL0,
    /// Directly delete expired cold L1 and purge its unreferenced L0 body.
    DeleteExpiredL1L0,
}

/// Decide how a pending `RefinementAction` should be handled automatically
/// under the selected autonomy mode (`review_only` | `safe_auto` | `full_auto`).
/// In `full_auto`, deleting duplicate & expired L1/L0 is built in by default.
pub(crate) fn decide_auto_action(
    action: &RefinementAction,
    mode: &str,
    high_sim_pairs: &HashMap<(String, String), f32>,
    cold_ids: &HashSet<String>,
) -> AutoActionDecision {
    if action.status != "pending" || mode == "review_only" {
        return AutoActionDecision::Skip;
    }
    // Ordinary proposals are never enough to resolve conflicts: full-auto
    // adjudicates them separately after all groups have been published.
    if action.kind == "conflict" {
        return AutoActionDecision::Skip;
    }
    if action.durability == "long_term"
        && action.originals.iter().any(|m| m.durability != "long_term")
    {
        return AutoActionDecision::Skip;
    }

    let delete_l0_enabled = mode == "full_auto";

    match action.kind.as_str() {
        "metadata" => AutoActionDecision::Apply,
        "archive" => {
            if action.originals.len() == 1 && cold_ids.contains(&action.originals[0].id) {
                if delete_l0_enabled {
                    AutoActionDecision::DeleteExpiredL1L0
                } else {
                    AutoActionDecision::Apply
                }
            } else {
                AutoActionDecision::Skip
            }
        }
        "merge" => {
            if action.originals.len() < 2 || action.content.trim().is_empty() {
                return AutoActionDecision::Skip;
            }
            let mut settings = HashMap::new();
            for memory in &action.originals {
                if let Some(key) = memory_refinement::dream_local::timeline_key(&memory.memory) {
                    if settings.insert(key, &memory.memory).is_some_and(|prior| prior != &memory.memory) {
                        return AutoActionDecision::Skip;
                    }
                }
            }
            if !preserves_critical_facts(action) {
                return AutoActionDecision::Skip;
            }
            let primary = exact_key(&action.originals[0].memory);
            let all_exact = !primary.is_empty() && action.originals[1..]
                .iter().all(|m| exact_key(&m.memory) == primary);
            let all_high_sim = all_exact
                || action.originals.iter().enumerate().all(|(i, left)| {
                    action.originals[i + 1..].iter().all(|right| {
                        high_sim_pairs
                            .get(&pair_key(&left.id, &right.id))
                            .is_some_and(|&sim| sim >= SAFE_AUTO_MERGE_COSINE)
                    })
                });
            if !all_high_sim {
                return AutoActionDecision::Skip;
            }
            if delete_l0_enabled {
                AutoActionDecision::ApplyMergeAndPurgeDupL0
            } else {
                AutoActionDecision::Apply
            }
        }
        "rewrite" => {
            if mode == "full_auto"
                && !action.content.trim().is_empty()
                && preserves_critical_facts(action)
            {
                AutoActionDecision::Apply
            } else {
                AutoActionDecision::Skip
            }
        }
        _ => AutoActionDecision::Skip,
    }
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

#[tauri::command]
pub async fn memory_dreaming_failures(
    telemetry: tauri::State<'_, TelemetryStore>, dream_id: String, offset: usize, limit: usize,
) -> Result<DreamFailurePage, String> {
    let store = telemetry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || store.dream_failures(&dream_id, offset, limit))
        .await.map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn memory_dreaming_config_get(
    telemetry: tauri::State<'_, TelemetryStore>, defer_pending: Option<bool>,
) -> Result<DreamingStatusView, String> {
    let store = telemetry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || build_status_view(&store, !defer_pending.unwrap_or(false)))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn memory_dreaming_config_set(
    telemetry: tauri::State<'_, TelemetryStore>,
    config: DreamingConfig, defer_pending: Option<bool>,
) -> Result<DreamingStatusView, String> {
    let store = telemetry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        if !matches!(config.mode.as_str(), "review_only" | "safe_auto" | "full_auto") {
            return Err("无效的梦境自治级别".to_string());
        }
        let normalized = config.normalized();
        normalized.daily_budget.validate()?;
        store.app_setting_set(DREAMING_CONFIG_KEY, &normalized)?;
        // Clear any old failure backoff when the user explicitly updates settings.
        let mut state = read_state(&store);
        state.backoff_until = None;
        state.consecutive_failures = 0;
        save_state(&store, &state);
        build_status_view(&store, !defer_pending.unwrap_or(false))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn memory_dreaming_run_now(
    app: tauri::AppHandle,
    telemetry: tauri::State<'_, TelemetryStore>,
    retry: Option<DreamRetry>,
) -> Result<DreamRunRecord, String> {
    let store = telemetry.inner().clone();
    let prep_store = store.clone();
    let retry_cluster = retry.as_ref().map(|target| target.cluster_id);
    let (guard, cancel, config, record) = tauri::async_runtime::spawn_blocking(move || prepare_manual_slice(&prep_store, retry.as_ref()))
        .await.map_err(|error| error.to_string())??;
    let mut response = record.clone();
    response.status = "running".into();
    response.finished_at = None;
    tauri::async_runtime::spawn(async move {
        let _ = execute_dream_cycle(store, Some(app.clone()), config, true, record, cancel, retry_cluster).await;
        drop(guard);
        let _ = app.emit("memory-dreaming-updated", ());
    });
    Ok(response)
}

#[tauri::command]
pub async fn memory_dreaming_cancel(
    app: tauri::AppHandle, telemetry: tauri::State<'_, TelemetryStore>,
) -> Result<bool, String> {
    let store = telemetry.inner().clone();
    let paused = tauri::async_runtime::spawn_blocking(move || {
        let active = DREAMING_ACTIVE.lock().map_err(|_| "梦境任务锁不可用".to_string())?;
        // Persist before acknowledging, even during a model request or when
        // the worker belongs to another process. Only explicit admission clears it.
        let changed = store.dream_request_pause(active.as_ref().map(|(id, _)| id.as_str()))?;
        if let Some((_, flag)) = active.as_ref() { flag.store(true, Ordering::Release); }
        Ok::<_, String>(changed)
    }).await.map_err(|error| error.to_string())??;
    let _ = app.emit("memory-dreaming-updated", ());
    Ok(paused)
}

#[tauri::command]
pub async fn memory_dreaming_abandon(
    app: tauri::AppHandle, telemetry: tauri::State<'_, TelemetryStore>, dream_id: String,
) -> Result<bool, String> {
    let store = telemetry.inner().clone();
    let done = tauri::async_runtime::spawn_blocking(move || {
        let (_guard, _) = reserve_dream(&store, &dream_id)?;
        store.dream_job_abandon(&dream_id, &Utc::now().to_rfc3339())
    }).await.map_err(|error| error.to_string())??;
    let _ = app.emit("memory-dreaming-updated", ());
    Ok(done)
}

fn dream_work_id(store: &TelemetryStore, diary_id: &str) -> Result<String, String> {
    store.dream_run_get(diary_id)?.and_then(|record| record.refinement_run_id)
        .ok_or_else(|| "该梦境没有建议记录".into())
}

#[derive(Serialize)]
pub struct DreamReviewView {
    #[serde(flatten)]
    review: memory_refinement::RefinementRun,
    decision: memory_refinement::DecisionReceipt,
    manual_action_ids: Vec<String>,
    rejected_action_ids: Vec<String>,
    replacement_action_ids: Vec<String>,
}

fn dream_review_view(store: &TelemetryStore, id: &str, decision: memory_refinement::DecisionReceipt) -> Result<DreamReviewView, String> {
    let mut run = store.dream_work_progress(id)?;
    if store.dream_auto_decisions(id)? {
        run.view.actions.retain(|action| action.status != "pending");
    }
    store.dream_display_excerpts(&mut run.view.actions)?;
    let manual_action_ids = run.changes.into_iter().filter(|change| !change.automatic)
        .map(|change| change.action_id).collect();
    let (rejected_action_ids, replacement_action_ids) = store.dream_decision_ids(id)?;
    Ok(DreamReviewView { review: run.view, decision, manual_action_ids, rejected_action_ids, replacement_action_ids })
}

#[tauri::command]
pub async fn memory_dreaming_review_get(
    telemetry: tauri::State<'_, TelemetryStore>, dream_id: String,
) -> Result<DreamReviewView, String> {
    let store = telemetry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let id = dream_work_id(&store, &dream_id)?;
        dream_review_view(&store, &id, Default::default())
    }).await.map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn memory_dreaming_review_apply(
    app: tauri::AppHandle, telemetry: tauri::State<'_, TelemetryStore>, dream_id: String,
    selections: Vec<RefinementSelection>, replacement: Option<bool>,
) -> Result<DreamReviewView, String> {
    let store = telemetry.inner().clone();
    let view = tauri::async_runtime::spawn_blocking(move || {
        let id = dream_work_id(&store, &dream_id)?;
        let mut run = if replacement == Some(true) {
            if selections.len() != 1 { return Err("只能逐项确认替代".into()); }
            store.dream_confirm_replacement(&id, selections.into_iter().next().ok_or("缺少替代建议")?)?
        } else { store.dream_apply_reviewed(&id, selections)? };
        let decision = std::mem::take(&mut run.decision);
        if !decision.changed.is_empty() { memory_refinement::refresh_indexes(&store, run); }
        dream_review_view(&store, &id, decision)
    }).await.map_err(|error| error.to_string())??;
    let _ = app.emit("memory-dreaming-updated", ());
    if !view.decision.changed.is_empty() { let _ = app.emit("memory-vault-updated", ()); }
    Ok(view)
}

#[tauri::command]
pub async fn memory_dreaming_review_skip(
    app: tauri::AppHandle, telemetry: tauri::State<'_, TelemetryStore>, dream_id: String, action_ids: Vec<String>, remember: Option<bool>,
) -> Result<DreamReviewView, String> {
    let store = telemetry.inner().clone();
    let view = tauri::async_runtime::spawn_blocking(move || {
        let id = dream_work_id(&store, &dream_id)?;
        let run = if remember == Some(true) {
            if action_ids.len() != 1 { return Err("只能逐项拒绝后续建议".into()); }
            store.dream_reject(&id, action_ids.into_iter().next().ok_or("缺少拒绝的建议")?)?
        } else { store.dream_skip(&id, action_ids)? };
        dream_review_view(&store, &id, run.decision)
    }).await.map_err(|error| error.to_string())??;
    let _ = app.emit("memory-dreaming-updated", ());
    Ok(view)
}

#[tauri::command]
pub async fn memory_dreaming_reset_feedback(
    app: tauri::AppHandle, telemetry: tauri::State<'_, TelemetryStore>, expected_count: usize,
) -> Result<usize, String> {
    let store = telemetry.inner().clone();
    let count = tauri::async_runtime::spawn_blocking(move || {
        let (_guard, _) = reserve_dream(&store, "reset-feedback")?;
        store.dream_reset_feedback(expected_count)
    }).await.map_err(|e| e.to_string())??;
    let _ = app.emit("memory-dreaming-updated", ());
    Ok(count)
}

#[tauri::command]
pub async fn memory_dreaming_review_undo(
    app: tauri::AppHandle, telemetry: tauri::State<'_, TelemetryStore>, dream_id: String, action_id: String,
) -> Result<DreamReviewView, String> {
    let store = telemetry.inner().clone();
    let view = tauri::async_runtime::spawn_blocking(move || {
        let (_guard, _) = reserve_dream(&store, &dream_id)?;
        let id = dream_work_id(&store, &dream_id)?;
        let mut run = store.dream_undo_decision(&id, &action_id)?;
        let decision = std::mem::take(&mut run.decision);
        if !decision.changed.is_empty() { memory_refinement::refresh_indexes(&store, run); }
        dream_review_view(&store, &id, decision)
    }).await.map_err(|e| e.to_string())??;
    let _ = app.emit("memory-dreaming-updated", ());
    let _ = app.emit("memory-vault-updated", ());
    Ok(view)
}

#[tauri::command]
pub async fn memory_dreaming_scan_progress(
    telemetry: tauri::State<'_, TelemetryStore>, dream_id: String,
) -> Result<Option<crate::telemetry_store::dream_queue::DreamScanProgress>, String> {
    let store = telemetry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || store.dream_scan_progress(&dream_id))
        .await.map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn memory_dreaming_health(
    telemetry: tauri::State<'_, TelemetryStore>, dream_id: Option<String>, defer_pending: Option<bool>,
) -> Result<crate::telemetry_store::dream_health::DreamHealth, String> {
    let store = telemetry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        #[cfg(debug_assertions)]
        let _phase = crate::startup::phase("dreaming.results");
        if defer_pending.unwrap_or(false) { store.dream_health_snapshot(dream_id.as_deref(), false) }
        else { store.dream_health(dream_id.as_deref()) }
    }).await.map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn memory_dreaming_pending_count(
    telemetry: tauri::State<'_, TelemetryStore>,
) -> Result<usize, String> {
    let store = telemetry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        #[cfg(debug_assertions)]
        let _phase = crate::startup::phase("dreaming.pending_count");
        store.dream_unreviewed_l1_count()
    }).await.map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn memory_dreaming_history(
    telemetry: tauri::State<'_, TelemetryStore>,
    limit: Option<usize>, before: Option<String>,
) -> Result<Vec<DreamRunRecord>, String> {
    let store = telemetry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || store.dream_run_page(limit.unwrap_or(20), before.as_deref()))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn memory_dreaming_delete(
    app: tauri::AppHandle,
    telemetry: tauri::State<'_, TelemetryStore>,
    dream_id: String,
) -> Result<bool, String> {
    {
        let guard = DREAMING_ACTIVE
            .lock()
            .map_err(|_| "梦境任务锁不可用".to_string())?;
        if guard.as_ref().is_some_and(|(id, _)| id == &dream_id) {
            return Err("该次做梦仍在运行中，请先暂停后再删除记录".into());
        }
    }
    let store = telemetry.inner().clone();
    let deleted = tauri::async_runtime::spawn_blocking(move || {
        if store.dream_job_pending()?.is_some_and(|run| run.id == dream_id) {
            return Err("请先结束本轮，再删除简报".into());
        }
        store.dream_run_delete(&dream_id)
    })
        .await
        .map_err(|e| e.to_string())??;
    let _ = app.emit("memory-dreaming-updated", ());
    Ok(deleted)
}

#[tauri::command]
pub async fn memory_dreaming_clear(
    app: tauri::AppHandle,
    telemetry: tauri::State<'_, TelemetryStore>,
) -> Result<usize, String> {
    {
        let guard = DREAMING_ACTIVE
            .lock()
            .map_err(|_| "梦境任务锁不可用".to_string())?;
        if guard.is_some() {
            return Err("当前有做梦任务运行中，请先暂停后再清空历史".into());
        }
    }
    let store = telemetry.inner().clone();
    let deleted = tauri::async_runtime::spawn_blocking(move || store.dream_run_clear())
        .await
        .map_err(|e| e.to_string())??;
    let _ = app.emit("memory-dreaming-updated", ());
    Ok(deleted)
}

fn dream_undo_status(summary: &DreamRunSummary) -> &'static str {
    match (summary.undo_restored_count, summary.reversible_count) {
        (0, _) => "undo_blocked",
        (_, 0) => "reverted",
        _ => "partially_reverted",
    }
}

#[derive(Serialize)]
pub struct DreamUndoResult {
    #[serde(flatten)]
    record: DreamRunRecord,
    restored_now: usize,
}

#[tauri::command]
pub async fn memory_dreaming_undo(
    app: tauri::AppHandle,
    telemetry: tauri::State<'_, TelemetryStore>,
    dream_id: String,
) -> Result<DreamUndoResult, String> {
    let store = telemetry.inner().clone();
    let updated = tauri::async_runtime::spawn_blocking(move || {
        let mut record = store
            .dream_run_get(&dream_id)?
            .ok_or("未找到该次梦境记录")?;
        if record.status == "reverted" {
            return Ok(DreamUndoResult { record, restored_now: 0 });
        }
        let (_guard, _) = reserve_dream(&store, &dream_id)?;
        if store.dream_job_pending()?.is_some_and(|run| run.id == dream_id) {
            return Err("请先结束本轮梦境再回退，避免恢复结果后继续写入".into());
        }
        let ref_id = record.refinement_run_id.clone().ok_or("该次梦境未产生可回退的记忆修改")?;
        let undone = store.refinement_undo_automatic(&ref_id)?;
        update_dream_action_counts(&mut record, &undone);
        record.status = dream_undo_status(&record.summary).into();
        let restored_now = undone.decision.changed.len();
        if restored_now > 0 { memory_refinement::refresh_indexes(&store, undone); }
        store.dream_run_save(&record)?;
        Ok::<DreamUndoResult, String>(DreamUndoResult { record, restored_now })
    })
    .await
    .map_err(|e| e.to_string())??;
    let _ = app.emit("memory-dreaming-updated", ());
    if updated.restored_now > 0 { let _ = app.emit("memory-vault-updated", ()); }
    Ok(updated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn make_mem(id: &str, text: &str, domain: &str, session: &str, durability: &str, age_days: i64) -> MemoryState {
        let ts = (Utc::now() - ChronoDuration::days(age_days)).to_rfc3339();
        MemoryState {
            view: RefinementMemory {
                id: id.into(),
                memory: text.into(),
                memory_type: "fact".into(),
                durability: durability.into(),
                source: "claude".into(),
                session_id: session.into(),
                source_event_key: id.into(),
                ordinal: 0,
                event_time: Some(ts.clone()),
                updated_at: ts,
                domains: vec![domain.into()],
                source_excerpt: None,
            },
            row: json!({}),
            domains: Vec::new(),
            provenance: Vec::new(),
            layers: Vec::new(),
            importance: Vec::new(),
            signature: format!("sig-{id}"),
            protected: false,
        }
    }

    #[test]
    fn dream_timeline_precedes_duplicate_cleanup_and_multi_agent_support_prevents_expiry() {
        let mut old = make_mem("a", "Preview service :1420", "project", "s1", "session", 60);
        assert!(is_cold_session(&old, 0, false));
        old.importance.push(json!({"supporting_agents": 2}));
        assert!(!is_cold_session(&old, 0, false));
        let new = make_mem("b", "Preview service :1421", "project", "s2", "session", 1);
        let dup = make_mem("c", "Unrelated repeated fact", "project", "s3", "short_term", 1);
        let mut second = dup.clone();
        second.view.id = "d".into();
        let plan = build_light_sleep_plan(&[old, new, dup, second], &HashSet::from([0, 1, 2, 3]),
            &HashMap::new(), &HashMap::new(), Utc::now(), &AtomicBool::new(false));
        assert_eq!(plan.clusters[0].kind, ClusterKind::Timeline);
        assert_eq!(plan.clusters[1].kind, ClusterKind::ExactDuplicate);
    }

    #[test]
    fn sleep_gate_enforces_enabled_quiet_hours_backoff_and_idle() {
        let mut cfg = DreamingConfig::default();
        let state = DreamingState::default();
        let now = Utc::now();
        assert!(!is_schedule_due(&cfg, &state, now, 3), "opt-in disabled by default");

        cfg.enabled = true;
        cfg.quiet_hours_enabled = true;
        cfg.quiet_start_hour = 23;
        cfg.quiet_end_hour = 7;
        assert!(is_schedule_due(&cfg, &state, now, 23));
        assert!(is_schedule_due(&cfg, &state, now, 3));
        assert!(!is_schedule_due(&cfg, &state, now, 14));

        let recent_activity = (now - ChronoDuration::minutes(4)).to_rfc3339();
        let old_activity = (now - ChronoDuration::minutes(15)).to_rfc3339();
        assert!(!is_idle_enough(Some(&recent_activity), 10, now));
        assert!(is_idle_enough(Some(&old_activity), 10, now));

        let backed_off = DreamingState {
            backoff_until: Some((now + ChronoDuration::hours(2)).to_rfc3339()),
            ..Default::default()
        };
        assert!(!is_schedule_due(&cfg, &backed_off, now, 3));
    }

    #[test]
    fn light_sleep_clusters_duplicates_vectors_sessions_and_skips_isolated_clean_memories() {
        let inventory = vec![
            make_mem("d1", "Build script uses Vite v8.0.16 on :1420", "work", "s1", "short_term", 2),
            make_mem("d2", "Build script uses Vite v8.0.16 on :1420", "work", "s2", "short_term", 1),
            make_mem("v1", "Prefer dark theme in editor", "work", "s3", "short_term", 3),
            make_mem("v2", "Always enable dark mode UI", "work", "s4", "short_term", 2),
            make_mem("clean", "Standalone clean architectural note about Rust workspace", "work", "s5", "short_term", 2),
            make_mem("cold", "Temporary build log line from last month", "work", "s6", "session", 45),
        ];
        let targets: HashSet<usize> = (0..inventory.len()).collect();
        let signals = HashMap::new();
        let mut vectors = HashMap::new();
        vectors.insert("v1".into(), vec![1.0_f32, 0.0]);
        vectors.insert("v2".into(), vec![0.96_f32, 0.28]); // cosine = 0.96 >= 0.85
        vectors.insert("clean".into(), vec![0.0_f32, 1.0]);

        let plan = build_light_sleep_plan(&inventory, &targets, &signals, &vectors, Utc::now(), &AtomicBool::new(false));
        assert_eq!(plan.exact_duplicates_found, 1);
        assert_eq!(plan.semantic_clusters_found, 1);
        assert_eq!(plan.cold_candidates_found, 1);
        assert_eq!(plan.clean_skipped.len(), 1);
        assert_eq!(plan.clean_skipped[0].0, "clean");
        // ExactDuplicate comes before HighSemantic, which comes before ColdArchive.
        assert_eq!(plan.clusters[0].kind, ClusterKind::ExactDuplicate);
        assert_eq!(plan.clusters[1].kind, ClusterKind::HighSemantic);
        assert_eq!(plan.clusters.last().unwrap().kind, ClusterKind::ColdArchive);
    }

    #[test]
    fn fact_preservation_guard_and_autonomy_tiers_protect_facts_and_conflicts() {
        let orig_a = make_mem("a", "Deploy server at src-tauri/src/lib.rs on :9420 with v2.1.2", "work", "s1", "short_term", 1).view;
        let orig_b = make_mem("b", "Server listens on :9420 since 2026-12-09", "work", "s2", "short_term", 1).view;

        let good_merge = RefinementAction {
            id: "act-1".into(),
            kind: "merge".into(),
            originals: vec![orig_a.clone(), orig_b.clone()],
            content: "Deploy server at src-tauri/src/lib.rs on :9420 with v2.1.2 since 2026-12-09".into(),
            memory_type: "fact".into(),
            durability: "short_term".into(),
            reason: "exact merge".into(),
            evidence: vec!["a".into(), "b".into()],
            status: "pending".into(),
            message: None,
            recommended_source_id: None,
        };
        let lossy_merge = RefinementAction {
            content: "Deploy server on local port".into(), // dropped path, :9420, v2.1.2, date!
            ..good_merge.clone()
        };
        let conflict = RefinementAction {
            kind: "conflict".into(),
            ..good_merge.clone()
        };
        let promoted = RefinementAction {
            durability: "long_term".into(),
            ..good_merge.clone()
        };

        let cold_archive = RefinementAction {
            id: "act-cold".into(),
            kind: "archive".into(),
            originals: vec![make_mem("cold1", "Old session log", "work", "s9", "session", 45).view],
            content: "Old session log".into(),
            memory_type: "summary".into(),
            durability: "session".into(),
            reason: "expired noise".into(),
            evidence: vec!["cold1".into()],
            status: "pending".into(),
            message: None,
            recommended_source_id: None,
        };

        let high_sim = HashMap::from([(pair_key("a", "b"), 0.94)]);
        let cold = HashSet::from(["cold1".to_string()]);

        assert_eq!(decide_auto_action(&good_merge, "review_only", &high_sim, &cold), AutoActionDecision::Skip);
        assert_eq!(decide_auto_action(&good_merge, "safe_auto", &high_sim, &cold), AutoActionDecision::Apply);
        assert_eq!(decide_auto_action(&good_merge, "full_auto", &high_sim, &cold), AutoActionDecision::ApplyMergeAndPurgeDupL0);
        assert_eq!(decide_auto_action(&cold_archive, "safe_auto", &high_sim, &cold), AutoActionDecision::Apply);
        assert_eq!(decide_auto_action(&cold_archive, "full_auto", &high_sim, &cold), AutoActionDecision::DeleteExpiredL1L0);
        assert_eq!(decide_auto_action(&lossy_merge, "full_auto", &high_sim, &cold), AutoActionDecision::Skip, "must reject lossy merge");
        assert_eq!(decide_auto_action(&conflict, "full_auto", &high_sim, &cold), AutoActionDecision::Skip, "a draft cannot bypass independent conflict adjudication");
        assert_eq!(decide_auto_action(&promoted, "full_auto", &high_sim, &cold), AutoActionDecision::Skip, "never auto-promote to long_term");

        let unrelated = HashMap::from([(pair_key("a", "a-copy"), 1.0), (pair_key("b", "b-copy"), 1.0)]);
        assert_eq!(decide_auto_action(&good_merge, "safe_auto", &unrelated, &cold), AutoActionDecision::Skip);
        let mut exact = good_merge.clone();
        exact.originals[1].memory = exact.originals[0].memory.clone();
        assert_eq!(decide_auto_action(&exact, "safe_auto", &HashMap::new(), &cold), AutoActionDecision::Apply);
        exact.originals[1].memory.push('!');
        assert_eq!(decide_auto_action(&exact, "safe_auto", &HashMap::new(), &cold), AutoActionDecision::Skip);
    }

    #[test]
    fn dream_fact_guard_matches_complete_case_sensitive_identifiers() {
        let before = extract_critical_identifiers("Use `:9420`, `build_mode`, `--force` and `src/Config.rs`.");
        assert_eq!(before, HashSet::from([":9420", "build_mode", "--force", "src/Config.rs"].map(str::to_string)));
        assert!(before.is_subset(&extract_critical_identifiers("On localhost:9420 use `build_mode`, `--force` and `src/Config.rs`.")));
        for substituted in [
            "localhost:94201 build_mode --force src/Config.rs",
            ":9421 build_mode --force src/Config.rs",
            ":9420 my_build_mode --force src/Config.rs",
            ":9420 build_mode --forcefully src/Config.rs",
            ":9420 build_mode --force src/config.rs",
        ] {
            assert!(!before.is_subset(&extract_critical_identifiers(substituted)), "{substituted}");
        }
    }

    #[test]
    fn dream_policy_is_rechecked_after_admission() {
        let initial = DreamingConfig { enabled: true, quiet_hours_enabled: true, quiet_start_hour: 23, quiet_end_hour: 7, ..DreamingConfig::default() };
        assert_eq!(pause_for_policy(&initial, &initial, false, 6), None);
        assert_eq!(pause_for_policy(&initial, &initial, false, 7), Some("quiet_hours"));
        assert_eq!(pause_for_policy(&initial, &initial, true, 7), None);
        let disabled = DreamingConfig { enabled: false, ..initial.clone() };
        assert_eq!(pause_for_policy(&initial, &disabled, false, 6), Some("disabled"));
        let safer = DreamingConfig { mode: "review_only".into(), ..initial.clone() };
        assert_eq!(pause_for_policy(&initial, &safer, true, 6), Some("policy_changed"));
    }

    #[test]
    fn dream_invalid_saved_config_never_falls_back_to_automatic_writes() {
        let store = TelemetryStore::in_memory();
        assert!(store.dream_config().is_ok());
        for invalid in [json!({"mode":"review_only","daily_budget":{"tokens":"invalid"}}),
            json!({"mode":"unknown"}), json!({"enabled":true})] {
            store.app_setting_set(DREAMING_CONFIG_KEY, &invalid).unwrap();
            assert!(prepare_manual_slice(&store, None).is_err());
            assert!(prepare_automatic_slice(&store).is_err());
            assert!(store.dream_job_pending().unwrap().is_none());
        }
    }

    #[test]
    fn dream_disk_lease_and_pause_survive_worker_and_store_boundaries() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("isolated.sqlite3");
        let open = || TelemetryStore::isolated_for_retrieval_evaluation(&db).unwrap();
        let first = open();
        let other = open();
        let lease = execution_lease(&first).unwrap().unwrap();
        assert!(execution_lease(&other).is_err());
        let record = new_dream_record("paused".into(), "safe_auto".into());
        first.dream_job_start(&record).unwrap();
        first.dream_admit_slice(&record.id, false).unwrap();
        assert!(other.dream_request_pause(None).unwrap());
        first.dream_run_save(&record).unwrap(); // late progress update
        drop(lease);
        drop(first);
        drop(other);
        let reopened = open();
        let _lease = execution_lease(&reopened).unwrap().unwrap();
        let saved = reopened.dream_job_pending().unwrap().unwrap();
        assert_eq!(saved.status, "paused_user");
        assert_eq!(saved.summary.pause_reason.as_deref(), Some(USER_PAUSE));
        assert!(reopened.dream_admit_slice(&record.id, false).is_err());
        reopened.dream_admit_slice(&record.id, true).unwrap();
        assert!(!reopened.dream_pause_requested().unwrap());
    }

    #[test]
    fn dream_fact_guard_protects_port_and_version_notation() {
        for (source, changed) in [("Server port 8080", "Server port 8081"),
            ("Server port=8080", "Server"), ("服务默认端口 8080", "服务默认端口 9090"),
            ("服务端口：8080", "服务端口：9090"), ("服务版本v1.2", "服务版本v1.3")] {
            let mut action = RefinementAction { originals: vec![make_mem("x", source, "work", "s", "short_term", 1).view],
                id:"a".into(), kind:"rewrite".into(), content:changed.into(), memory_type:"fact".into(),
                durability:"short_term".into(), status:"pending".into(), reason:String::new(), evidence:vec![],
                recommended_source_id: None, message: None };
            assert_eq!(decide_auto_action(&action, "full_auto", &HashMap::new(), &HashSet::new()), AutoActionDecision::Skip);
            action.content = source.into();
            assert!(preserves_critical_facts(&action));
        }
    }

    #[test]
    fn dream_admission_is_released_when_initial_save_fails() {
        fn fail_before_spawn(store: &TelemetryStore) -> Result<(), String> {
            let (_guard, _) = reserve_dream(store, "init-failure")?;
            store.dream_run_save(&DreamRunRecord {
                id: "init-failure".into(), refinement_run_id: None, started_at: Utc::now().to_rfc3339(),
                finished_at: None, mode: "safe_auto".into(), status: "running".into(), scanned_count: 0,
                skipped_clean_count: 0, clusters_reviewed: 0, llm_calls: 0, auto_applied_count: 0,
                pending_review_count: 0, conflicts_count: 0, l3_draft_updated: false, summary: DreamRunSummary::default(),
            })
        }
        let store = TelemetryStore::in_memory();
        store.conn.lock().unwrap().execute_batch("PRAGMA query_only = ON").unwrap();
        assert!(fail_before_spawn(&store).is_err());
        assert!(reserve_dream(&store, "after-failure").is_ok());
    }

    #[test]
    fn dream_undo_status_only_reports_success_for_restored_changes() {
        let mut summary = DreamRunSummary { auto_deleted_l1: 1, auto_purged_l0: 1, ..Default::default() };
        assert_eq!(dream_undo_status(&summary), "undo_blocked");
        summary.reversible_count = 2;
        assert_eq!(dream_undo_status(&summary), "undo_blocked");
        summary.undo_restored_count = 1;
        assert_eq!(dream_undo_status(&summary), "partially_reverted");
        summary.reversible_count = 0;
        assert_eq!(dream_undo_status(&summary), "reverted");
    }

    #[test]
    fn dream_503_keeps_the_same_queue_and_completed_clusters_for_resume() {
        let store = TelemetryStore::in_memory();
        let mut record = new_dream_record("job".into(), "safe_auto".into());
        store.dream_job_start(&record).unwrap();
        assert!(store.dream_job_start(&new_dream_record("other".into(), "safe_auto".into())).is_err());
        let mut work = store.dream_prepare().unwrap();
        work.view.id = record.id.clone();
        work.tasks = vec![Vec::new(); 9];
        work.task_targets = vec![Vec::new(); 9];
        work.task_domains = vec!["work".into(); 9];
        work.cursor = 7;
        work.completed_tasks.extend(0..7);
        record.refinement_run_id = Some(record.id.clone());
        let plan = DreamPlanPolicy { cold_ids: HashSet::new(), high_sim_pairs: Vec::new() };
        store.create_dream_work(&work, &serde_json::to_string(&plan).unwrap(), &record).unwrap();
        let now = Utc::now();
        record.clusters_reviewed = 7;
        defer_provider_retry(&mut record, Some(90), now);
        store.dream_run_save(&record).unwrap();
        let saved = store.dream_job_pending().unwrap().unwrap();
        assert_eq!(saved.id, record.id);
        assert!(!can_continue_automatically(&store, &saved, &DreamingConfig::default(), now + ChronoDuration::seconds(89)));
        assert!(can_continue_automatically(&store, &saved, &DreamingConfig::default(), now + ChronoDuration::seconds(90)));
        let loaded = store.dream_work_load(&saved.id).unwrap();
        assert_eq!(loaded.cursor, 7);
        assert_eq!(loaded.completed_tasks.len(), 7);
        assert!(store.refinement_history(None).unwrap().is_empty());
        assert!(!store.dream_run_delete(&saved.id).unwrap());
        assert!(store.dream_job_abandon(&saved.id, &now.to_rfc3339()).unwrap());
        assert!(store.dream_job_pending().unwrap().is_none());
        assert!(store.dream_work_load(&saved.id).is_ok());
    }

    #[test]
    fn dream_uncapped_requests_continue_until_the_user_sets_a_daily_limit() {
        use crate::telemetry_store::dream_budget::Admission;
        let store = TelemetryStore::in_memory();
        let mut config = DreamingConfig::default();
        let run = new_dream_record("unlimited".into(), config.mode.clone());
        store.dream_job_start(&run).unwrap();
        store.dream_admit_slice(&run.id, true).unwrap();
        for _ in 0..31 {
            request_gate(&store, &run.id).unwrap();
            let (allowed, deadline) = review_limits(&config, true).unwrap();
            assert_eq!(allowed, memory_refinement::REVIEW_BATCH_LIMITS.0);
            assert!(deadline > Instant::now());
            // No transport: each retained reservation stands in for an unreported request.
            assert!(matches!(store.reserve_dream_attempt(&run.id, "test", "fixture", 2, 3, &[]).unwrap(), Admission::Granted(_)));
        }
        let saved = store.dream_job_pending().unwrap().unwrap();
        assert_eq!((saved.status.as_str(), saved.llm_calls), ("running", 31));
        assert_eq!(store.dream_daily_usage(config.daily_budget).unwrap().tokens, 155);
        config.daily_budget.calls = 31;
        store.app_setting_set(DREAMING_CONFIG_KEY, &config).unwrap();
        assert!(matches!(store.reserve_dream_attempt(&run.id, "test", "fixture", 2, 3, &[]).unwrap(), Admission::Paused(_)));
    }

    #[test]
    fn dream_idle_requirement_gates_automatic_start_not_manual_progress() {
        let store = TelemetryStore::in_memory();
        let config = DreamingConfig { enabled: true, ..Default::default() };
        store.app_setting_set(DREAMING_CONFIG_KEY, &config).unwrap();
        let run = new_dream_record("idle-gate".into(), config.mode.clone());
        store.dream_job_start(&run).unwrap();
        store.conn.lock().unwrap().execute(
            "INSERT INTO agent_events(event_key,source,session_id,event_type,occurred_at,payload_json)
             VALUES('foreground','test','session','Stop',?1,'{}')", [Utc::now().to_rfc3339()]
        ).unwrap();
        assert!(prepare_automatic_slice(&store).unwrap().is_none());
        store.dream_admit_slice(&run.id, true).unwrap();
        assert_eq!(request_gate(&store, &run.id), Ok(()));
    }

    #[tokio::test]
    async fn dream_full_auto_inbox_stays_empty_while_ambiguous_conflicts_are_retained() {
        let store = TelemetryStore::in_memory();
        let config = DreamingConfig { mode: "full_auto".into(), ..Default::default() };
        store.app_setting_set(DREAMING_CONFIG_KEY, &config).unwrap();
        let mut record = new_dream_record("autonomous".into(), config.mode.clone());
        store.dream_job_start(&record).unwrap();
        store.dream_admit_slice(&record.id, true).unwrap();
        record.refinement_run_id = Some(record.id.clone());
        let mut work = store.dream_prepare().unwrap();
        work.view.id = record.id.clone();
        work.inventory = vec![make_mem("one", "Server port 8080", "work", "s1", "short_term", 2),
            make_mem("two", "Server port 9090", "work", "s2", "short_term", 1)];
        work.inventory[0].view.event_time = None;
        work.view.actions.push(RefinementAction {
            id: "ambiguous".into(), kind: "conflict".into(), status: "pending".into(),
            originals: work.inventory.iter().map(|m| m.view.clone()).collect(),
            content: "Unverified draft".into(), memory_type: "fact".into(), durability: "short_term".into(),
            reason: "Conflicting sources".into(), evidence: vec![], message: None, recommended_source_id: Some("two".into()),
        });
        let plan = DreamPlanPolicy { cold_ids: HashSet::new(), high_sim_pairs: Vec::new() };
        store.create_dream_work(&work, &serde_json::to_string(&plan).unwrap(), &record).unwrap();
        assert!(dream_review_view(&store, &record.id, Default::default()).unwrap().review.actions.is_empty());
        let done = execute_dream_cycle(store.clone(), None, config, true, record,
            Arc::new(AtomicBool::new(false)), None).await;
        assert_eq!(done.status, "completed");
        assert_eq!((done.pending_review_count, done.conflicts_count, done.summary.auto_kept, done.llm_calls), (0, 0, 1, 0));
        let view = dream_review_view(&store, &done.id, Default::default()).unwrap();
        assert_eq!(view.review.actions[0].status, "kept");
    }

    #[test]
    fn dream_daily_pause_keeps_queue_and_resumes_only_after_change_or_rollover() {
        let store = TelemetryStore::in_memory();
        let config = DreamingConfig {
            enabled: true, daily_budget: DailyBudget { calls: 10, ..Default::default() }, ..Default::default()
        };
        store.app_setting_set(DREAMING_CONFIG_KEY, &config).unwrap();
        let mut record = new_dream_record("paused-daily".into(), config.mode.clone());
        store.dream_job_start(&record).unwrap();
        let now = Utc::now();
        let day = now.with_timezone(&Local).date_naive();
        pause_for_daily_budget(&mut record, DailyPause {
            day, reason: "calls".into(), limits: config.daily_budget, required_tokens: 100, required_micros: None,
            input_tokens: None,
        });
        store.dream_run_save(&record).unwrap();
        let saved = store.dream_job_pending().unwrap().unwrap();
        assert_eq!(saved.id, record.id);
        assert!(!can_continue_automatically(&store, &saved, &config, now));
        assert!(build_status_view(&store, false).unwrap().daily_blocked);
        assert!(!store.dream_run_delete(&record.id).unwrap());
        assert_eq!(store.dream_run_clear().unwrap(), 0);
        let mut raised = config.clone();
        raised.daily_budget.calls += 1;
        assert!(can_continue_automatically(&store, &saved, &raised, now));
        assert!(can_continue_automatically(&store, &saved, &config, now + ChronoDuration::hours(26)));
        set_dream_outcome(&mut record, Some("cancelled"));
        assert!(!can_continue_automatically(&store, &record, &raised, now + ChronoDuration::hours(26)));
    }

    #[test]
    fn dream_retry_persists_each_interval_and_reports_only_after_four_retries() {
        let store = TelemetryStore::in_memory();
        let mut record = new_dream_record("delays".into(), "safe_auto".into());
        store.dream_job_start(&record).unwrap();
        let start = Utc::now();
        let mut now = start;
        for (index, minutes) in [1, 5, 15, 30].into_iter().enumerate() {
            defer_provider_retry(&mut record, None, now);
            store.dream_run_save(&record).unwrap();
            record = store.dream_job_pending().unwrap().unwrap();
            assert_eq!(record.summary.transient_streak, index as u32 + 1);
            assert_eq!(record.status, "retry_wait");
            assert!(record.summary.error.is_none());
            now += ChronoDuration::minutes(minutes);
            assert!(!retry_ready(&record, now - ChronoDuration::milliseconds(1)));
            assert!(retry_ready(&record, now));
        }
        assert_eq!(now - start, ChronoDuration::minutes(51));
        defer_provider_retry(&mut record, None, now);
        assert_eq!(record.status, "paused_provider");
        assert_eq!(record.summary.error.as_deref(), Some(retry::EXHAUSTED));
        assert!(record.summary.retry_at.is_none());
        assert!(!can_continue_automatically(&store, &record, &DreamingConfig::default(), now));
    }

    #[test]
    fn dream_retry_success_resets_the_provider_and_next_group_starts_at_one_minute() {
        let store = TelemetryStore::in_memory();
        let mut record = new_dream_record("reset".into(), "safe_auto".into());
        defer_review(&store, "provider", &mut record, None).unwrap();
        assert!(provider_wait(&store, "provider", &mut record, true, Utc::now()));
        assert!(!provider_wait(&store, "provider", &mut record, true, Utc::now() + ChronoDuration::hours(1)));
        review_recovered(&store, "provider", &mut record).unwrap();
        assert_eq!(record.summary.transient_streak, 0);
        assert!(!provider_wait(&store, "provider", &mut record, false, Utc::now()));
        let now = Utc::now();
        defer_provider_retry(&mut record, None, now);
        assert!(!retry_ready(&record, now + ChronoDuration::seconds(59)));
        assert!(retry_ready(&record, now + ChronoDuration::seconds(60)));
    }

    #[tokio::test]
    async fn dream_manual_retry_keeps_single_target_even_without_idle_scheduling() {
        let store = TelemetryStore::in_memory();
        let config = DreamingConfig::default();
        let mut record = new_dream_record("single-wait".into(), config.mode.clone());
        store.dream_job_start(&record).unwrap();
        store.dream_admit_slice(&record.id, true).unwrap();
        record.summary.single_retry_cluster = Some(42);
        defer_provider_retry(&mut record, None, Utc::now() - ChronoDuration::minutes(2));
        store.dream_run_save(&record).unwrap();
        let cancel = AtomicBool::new(false);
        assert!(!can_continue_automatically(&store, &record, &config, Utc::now()));
        assert_eq!(wait_for_review(&store, &record, &config, true, &cancel).await.unwrap(), None);
        assert_eq!(store.dream_job_pending().unwrap().unwrap().summary.single_retry_cluster, Some(42));
        store.dream_request_pause(Some(&record.id)).unwrap();
        assert_eq!(wait_for_review(&store, &record, &config, true, &cancel).await.unwrap(), Some("cancelled"));
    }

    #[test]
    fn dream_user_pause_is_sticky_even_after_provider_retry_deadline() {
        let store = TelemetryStore::in_memory();
        let now = Utc::now();
        let mut record = new_dream_record("job".into(), "safe_auto".into());
        defer_provider_retry(&mut record, Some(90), now);
        set_dream_outcome(&mut record, Some("cancelled"));
        assert!(!retry_ready(&record, now));
        assert!(!can_continue_automatically(&store, &record, &DreamingConfig::default(), now + ChronoDuration::minutes(10)));
    }

    #[test]
    fn dream_retry_pass_visits_the_tail_before_rewinding_and_is_bounded() {
        let store = TelemetryStore::in_memory();
        let mut run = store.dream_prepare().unwrap();
        run.tasks = vec![vec![]; 100];
        run.retry_tasks.extend([1, 4]);
        run.cursor = 30;
        start_dream_pass(&mut run, false).unwrap();
        assert_eq!(run.cursor, 30);
        for pass in 1..=DREAM_MAX_RETRY_PASSES {
            run.cursor = 100;
            start_dream_pass(&mut run, false).unwrap();
            assert_eq!((run.cursor, run.dream_retry_pass), (1, pass));
            run.cursor = 4;
            start_dream_pass(&mut run, false).unwrap();
            assert_eq!(run.cursor, 4);
        }
        run.cursor = 100;
        assert!(start_dream_pass(&mut run, false).is_err());
        start_dream_pass(&mut run, true).unwrap();
        assert_eq!(run.cursor, 1);
    }

    #[test]
    fn dream_provider_throttle_persists_across_jobs_and_allows_only_manual_probe() {
        let store = TelemetryStore::in_memory();
        let now = Utc::now();
        let mut record = new_dream_record("old".into(), "safe_auto".into());
        for _ in 0..PROVIDER_FAILURE_LIMIT { defer_provider_retry(&mut record, Some(1800), now); }
        assert_eq!(record.status, "paused_provider");
        assert!(!retry_ready(&record, now + ChronoDuration::minutes(29)));
        assert!(retry_ready(&record, now + ChronoDuration::minutes(30)));
        let later = now + ChronoDuration::hours(1);
        assert!(!can_continue_automatically(&store, &record, &DreamingConfig::default(), later));
        store.app_setting_set(&backoff_key("p1"), &ProviderBackoff {
            failures: record.summary.transient_streak, until: record.summary.retry_at,
        }).unwrap();
        let mut next = new_dream_record("next".into(), "safe_auto".into());
        assert!(provider_wait(&store, "p1", &mut next, true, now));
        assert!(provider_wait(&store, "p1", &mut next, false, later));
        assert!(!provider_wait(&store, "p1", &mut next, true, later));
        assert!(!provider_wait(&store, "p2", &mut next, false, now));
    }

    #[test]
    fn dream_semantic_search_includes_older_anchors_and_context_beyond_1500() {
        let mut inventory = Vec::new();
        let mut vectors = HashMap::new();
        for n in 0..1702 {
            let id = format!("id-{n}");
            inventory.push(make_mem(&id, &format!("Note {n}"), "work", &id, "short_term", 2));
            vectors.insert(id, if n >= 1700 { vec![1.0, 0.0] } else { vec![0.0, 1.0] });
        }
        let plan = build_light_sleep_plan(&inventory, &HashSet::from([1701]), &HashMap::new(), &vectors, Utc::now(), &AtomicBool::new(false));
        assert_eq!(plan.semantic_clusters_found, 1);
        assert_eq!(plan.clusters[0].batch, vec![1701, 1700]);
        assert!(plan.clean_skipped.is_empty());
    }

    #[tokio::test]
    async fn dream_single_retry_stops_before_the_next_cluster_even_when_the_target_disappeared() {
        use crate::telemetry_store::dream_queue::Cluster;
        let store = TelemetryStore::in_memory();
        let config = DreamingConfig::default();
        let mut record = new_dream_record("single-job".into(), config.mode.clone());
        store.dream_job_start(&record).unwrap();
        let scan = store.dream_scan(&record.id).unwrap();
        // Deleted targets exercise the complete worker without sending a model request.
        let cluster = |id: &str| Cluster { timeline_topic: None, domain: "work".into(), members: vec![(id.into(), "old".into())],
            targets: vec![id.into()], cold: HashSet::new(), pairs: Vec::new() };
        record.scanned_count = 2;
        record.summary.total_clusters = 2;
        record.summary.queue_planned = true;
        store.dream_enqueue_page(&scan, scan.ceiling, true, &[(1, cluster("a")), (1, cluster("b"))], &[], &record).unwrap();
        record.refinement_run_id = Some(record.id.clone());
        store.create_paged_dream_work(&record, scan.version.clone()).unwrap();
        let first = store.dream_next_cluster(&scan, None).unwrap().unwrap();
        store.dream_note_failure(&record.id, first.id, "http_503").unwrap();
        let outcome = execute_dream_cycle(store.clone(), None, config, true, record,
            Arc::new(AtomicBool::new(false)), Some(first.id)).await;
        assert_eq!(outcome.status, "paused_user");
        assert_eq!((outcome.clusters_reviewed, outcome.llm_calls), (1, 0));
        let next = store.dream_next_cluster(&scan, None).unwrap().unwrap();
        assert_ne!(next.id, first.id);
        assert_eq!(next.cluster.targets, vec!["b".to_string()]);
    }

    #[test]
    fn dream_interrupted_single_retry_cannot_resume_the_whole_queue() {
        let store = TelemetryStore::in_memory();
        let mut record = new_dream_record("single".into(), "safe_auto".into());
        record.summary.single_retry_cluster = Some(123);
        for status in ["running", "retry_wait", "paused_budget", "yielded_busy"] {
            record.status = status.into();
            assert!(!can_continue_automatically(&store, &record, &DreamingConfig::default(), Utc::now()));
        }
    }

    #[test]
    fn dream_history_cursor_orders_equal_timestamps_without_duplicates() {
        let store = TelemetryStore::in_memory();
        for n in 0..53 {
            let mut record = new_dream_record(format!("run-{n:02}"), "review_only".into());
            record.started_at = "2026-12-13T10:00:00Z".into();
            record.status = "completed".into();
            store.dream_run_save(&record).unwrap();
        }
        let first = store.dream_run_page(50, None).unwrap();
        let rest = store.dream_run_page(50, Some(&first.last().unwrap().id)).unwrap();
        assert_eq!((first.len(), rest.len()), (50, 3));
        assert_eq!(first.into_iter().chain(rest).map(|run| run.id).collect::<HashSet<_>>().len(), 53);
    }

    #[test]
    fn dream_history_supports_save_get_delete_and_clear() {
        let store = TelemetryStore::in_memory();
        let make = |id: &str, started_at: &str| DreamRunRecord {
            id: id.into(),
            refinement_run_id: Some(format!("ref-{id}")),
            started_at: started_at.into(),
            finished_at: Some(started_at.into()),
            mode: "full_auto".into(),
            status: "completed".into(),
            scanned_count: 10,
            skipped_clean_count: 6,
            clusters_reviewed: 2,
            llm_calls: 2,
            auto_applied_count: 1,
            pending_review_count: 0,
            conflicts_count: 0,
            l3_draft_updated: false,
            summary: DreamRunSummary::default(),
        };
        store.dream_run_save(&make("d1", "2026-12-09T01:00:00Z")).unwrap();
        store.dream_run_save(&make("d2", "2026-12-09T02:00:00Z")).unwrap();
        assert_eq!(store.dream_run_list(10).unwrap().len(), 2);
        assert!(store.dream_run_get("d1").unwrap().is_some());
        assert!(store.dream_run_delete("d1").unwrap());
        assert!(store.dream_run_get("d1").unwrap().is_none());
        assert_eq!(store.dream_run_list(10).unwrap().len(), 1);
        assert_eq!(store.dream_run_clear().unwrap(), 1);
        assert!(store.dream_run_list(10).unwrap().is_empty());
    }
}
