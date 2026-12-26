//! 本地语义索引、向量检索与 L1 记忆重要度计算。

use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::Emitter;

use crate::telemetry_store::{MemoryImportance, MemoryImportanceCandidate};

mod local_semantic;
pub(crate) use local_semantic::evaluation as evaluation_embedding;

/// A result returned by the configured local embedding index. The native L1
/// ledger remains authoritative; this is only the semantic retrieval layer
/// used to find an otherwise differently-worded L1 item.
#[derive(Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct SemanticMemory {
    pub id: String,
    pub memory: String,
    pub memory_type: String,
    pub score: Option<f64>,
}

/// Semantic-stage outcome; partial caches are visible rather than silently
/// triggering a full index build in an interactive request.
pub(crate) struct SemanticRecall {
    pub memories: Vec<SemanticMemory>,
    pub mode: &'static str,
    pub total: Option<usize>,
    pub cached: Option<usize>,
    pub pending: Option<usize>,
}

impl SemanticRecall {
    pub(crate) fn fallback(mode: &'static str) -> Self {
        Self { memories: Vec::new(), mode, total: None, cached: None, pending: None }
    }
}

#[derive(Clone)]
struct SnapshotMemory {
    id: String,
    memory: String,
    memory_type: Option<String>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct MemoryImportanceSummary {
    pub reviewed: usize,
    pub high: usize,
    pub medium: usize,
    pub low: usize,
    pub message: String,
}

/// Refinement must not trigger a cold whole-library vector build just to find
/// a few neighbours. Cold/changed indexes degrade to lexical review and retain
/// retryable semantic coverage instead.
pub(crate) const REFINEMENT_SEMANTIC_BUDGET: std::time::Duration = local_semantic::REFINEMENT_BUDGET;

pub(crate) fn refinement_semantic_neighbours(
    store: &crate::telemetry_store::TelemetryStore, memory_id: &str, query: &str,
    domains: Option<&[String]>, budget: &crate::memory_retrieval::RecallBudget,
) -> Result<SemanticRecall, String> {
    budget.remaining()?;
    let config = semantic_config_read_with_budget(store, Some(budget))?.ok_or("语义检索未配置")?;
    local_semantic::search_refinement(store, config, memory_id, query, 5, domains, budget)
}

/// Offline warm-vector reader for Memory Dreaming Light Sleep clustering.
/// Returns an empty map when semantic search is unconfigured or cold.
pub(crate) fn dream_cached_vectors(
    store: &crate::telemetry_store::TelemetryStore,
    items: &[(String, String)],
    budget: &crate::memory_retrieval::RecallBudget,
) -> std::collections::HashMap<String, Vec<f32>> {
    let Ok(Some(config)) = semantic_config_read_with_budget(store, Some(budget)) else {
        return std::collections::HashMap::new();
    };
    local_semantic::load_dream_cached_vectors(config, items, budget).unwrap_or_default()
}

/// Queue a bounded native refresh after an approved refinement mutation. The
/// cache is disposable; foreground retrieval always rechecks the L1 ledger.
pub(crate) fn queue_refined_l1_index(store: crate::telemetry_store::TelemetryStore) -> Result<(), String> {
    if let Some(config) = semantic_config_read_raw(&store)? {
        if let Some(guard) = try_begin_embed_build() {
            tauri::async_runtime::spawn_blocking(move || {
                let _guard = guard;
                if let Err(error) = local_semantic::build_index_background(&store, config) {
                    eprintln!("[memory-refinement] background index refresh: {error}");
                }
            });
        }
    }
    Ok(())
}

/// Unlike app_setting_get, propagate SQLite and JSON errors instead of
/// silently presenting a broken stored configuration as disabled.
///
/// Returns the raw stored value (including any API key). Callers that expose
/// the config to the frontend must pass it through
/// `local_semantic::public_config` first; internal consumers (search, embed)
/// need the key.
pub(crate) fn semantic_config_read_raw(telemetry: &crate::telemetry_store::TelemetryStore) -> Result<Option<Value>, String> {
    semantic_config_read_with_budget(telemetry, None)
}

fn semantic_config_read_with_budget(
    telemetry: &crate::telemetry_store::TelemetryStore, budget: Option<&crate::memory_retrieval::RecallBudget>,
) -> Result<Option<Value>, String> {
    use rusqlite::OptionalExtension;
    let read = |conn: &mut rusqlite::Connection| conn.query_row(
        "SELECT value_json FROM app_settings WHERE setting_key = ?1", ["memory_semantic_embedding"], |row| row.get(0),
    ).optional().map_err(|error| error.to_string());
    let raw: Option<String> = match budget {
        Some(budget) => {
            let raw = telemetry.with_budgeted_read_connection(budget, read);
            budget.remaining()?;
            raw?
        }
        None => telemetry.with_read_connection(read)?,
    };
    let Some(raw) = raw else { return Ok(None) };
    let value: Value = serde_json::from_str(&raw)
        .map_err(|_| "invalid stored memory_semantic_embedding JSON".to_string())?;
    if value.is_null() {
        return Ok(None);
    }
    local_semantic::validate_config(value).map(Some)
}

#[tauri::command]
pub fn memory_semantic_config_get(
    telemetry: tauri::State<'_, crate::telemetry_store::TelemetryStore>,
) -> Result<Option<Value>, String> {
    // The API key never leaves the native process; the UI only learns whether
    // one is stored so it can render the correct placeholder state.
    semantic_config_read_raw(&telemetry)?
        .map(local_semantic::public_config)
        .transpose()
}

#[tauri::command]
pub fn memory_semantic_config_set(
    telemetry: tauri::State<'_, crate::telemetry_store::TelemetryStore>,
    config: Option<Value>,
) -> Result<Option<Value>, String> {
    let config = config.filter(|value| !value.is_null());
    // api_key semantics: omitted keeps the stored key, "" clears it, any
    // other value replaces it. Merge against the raw stored config before
    // validation so the key is never required on every save.
    let stored = semantic_config_read_raw(&telemetry)?;
    let merged = config
        .map(|value| local_semantic::merge_api_key(value, stored.as_ref()))
        .map(|value| local_semantic::prepare_proxy_for_storage(value, stored.as_ref()))
        .transpose()?
        .map(local_semantic::validate_config)
        .transpose()?;
    // JSON null explicitly disables this route. No HTTP or process side effects.
    telemetry.app_setting_set("memory_semantic_embedding", &merged)?;
    merged.map(local_semantic::public_config).transpose()
}

#[tauri::command]
pub async fn memory_semantic_test(
    telemetry: tauri::State<'_, crate::telemetry_store::TelemetryStore>,
    config: Value,
) -> Result<Value, String> {
    // The UI draft never contains the stored API key; merge it (same rules as
    // config_set) so testing an authenticated remote service does not require
    // re-entering the key.
    let stored = semantic_config_read_raw(&telemetry)?;
    let config = local_semantic::merge_api_key(config, stored.as_ref());
    let config = local_semantic::resolve_proxy_for_request(config, stored.as_ref())?;
    tokio::task::spawn_blocking(move || local_semantic::test_config(config))
        .await.map_err(|_| "embedding connection test task failed".to_string())?
}

/// Embed texts with the saved embedding configuration for the memory center's
/// consolidation candidate selection and semantic search. Reads the stored
/// config (never a caller-supplied one) so the API key stays native-side;
/// writes nothing to the vector cache.
#[tauri::command]
pub async fn memory_semantic_embed_texts(
    telemetry: tauri::State<'_, crate::telemetry_store::TelemetryStore>,
    texts: Vec<String>,
) -> Result<Value, String> {
    let config = semantic_config_read_raw(&telemetry)?
        .ok_or_else(|| "语义检索未配置：请先在设置中启用并保存 embedding 服务".to_string())?;
    tokio::task::spawn_blocking(move || local_semantic::embed_texts(config, texts))
        .await.map_err(|_| "embedding task failed".to_string())?
}

// ---------------------------------------------------------------------------
// Vector index: progress status, manual build, and scheduled auto-build.
//
// Interactive recall reads cached document vectors without building the index.
// These commands and the scheduler below fill missing vectors proactively so
// newly consolidated memories become available to semantic retrieval.
// ---------------------------------------------------------------------------

/// Cheap cached/total/pending count for the settings page progress bar. Never
/// embeds, never starts the runtime; safe to poll while a build runs.
#[tauri::command]
pub async fn memory_semantic_index_status(
    telemetry: tauri::State<'_, crate::telemetry_store::TelemetryStore>,
) -> Result<Value, String> {
    let config = semantic_config_read_raw(&telemetry)?
        .ok_or_else(|| "语义检索未配置：请先在设置中启用并保存 embedding 服务".to_string())?;
    let store = telemetry.inner().clone();
    tokio::task::spawn_blocking(move || local_semantic::index_status(&store, config))
        .await.map_err(|_| "index status task failed".to_string())?
}

/// Manual incremental build from the settings page. Embeds only the missing
/// signatures and reports the resulting status plus how many were embedded.
#[tauri::command]
pub async fn memory_semantic_index_build(
    telemetry: tauri::State<'_, crate::telemetry_store::TelemetryStore>,
    app: tauri::AppHandle,
) -> Result<Value, String> {
    let config = semantic_config_read_raw(&telemetry)?
        .ok_or_else(|| "语义检索未配置：请先在设置中启用并保存 embedding 服务".to_string())?;
    let guard = try_begin_embed_build()
        .ok_or_else(|| "已有索引构建任务在进行中，请稍后再试".to_string())?;
    let store = telemetry.inner().clone();
    let result = tokio::task::spawn_blocking(move || {
        let _guard = guard;
        local_semantic::build_index(&store, config)
    }).await.map_err(|_| "index build task failed".to_string())?;
    match result {
        Ok(value) => {
            let embedded = value.get("embedded").and_then(Value::as_u64).unwrap_or(0);
            if embedded > 0 {
                let _ = app.emit("memory-embedding-index-updated", ());
            }
            Ok(value)
        }
        Err(error) => Err(error),
    }
}

/// 定时自动构建设置：开关 + 构建间隔（小时）。默认开、6 小时——比 L2/L3 的
/// 7/30 天频繁，因为新记忆需要尽快可被语义检索命中。
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case", default)]
pub struct EmbeddingAutoBuildConfig {
    pub enabled: bool,
    pub interval_hours: u32,
}

impl Default for EmbeddingAutoBuildConfig {
    fn default() -> Self {
        EmbeddingAutoBuildConfig { enabled: true, interval_hours: 6 }
    }
}

const EMBEDDING_AUTO_BUILD_SETTING_KEY: &str = "memory_semantic_embedding_auto_build";
/// 上次尝试构建的 RFC3339 时间戳：无论成败都盖，失败端点按间隔重试而非每 tick。
const EMBED_BUILD_LAST_KEY: &str = "memory_semantic_embedding_auto_build_last";
/// 检查周期：半小时醒一次看是否到期。
const EMBED_BUILD_TICK: Duration = Duration::from_secs(1800);
/// 未完成的后台批次短暂退让后续跑；完成或失败仍按用户配置的间隔调度。
const EMBED_BUILD_CONTINUE_DELAY: Duration = Duration::from_secs(5);
/// 启动延迟：让 L1 整理队列与遥测回补先跑完，避免与启动高峰抢资源。
const EMBED_BUILD_STARTUP_DELAY: Duration = Duration::from_secs(900);

/// 纯函数：兼容布尔旧值 / 部分字段 / 越界值，越界一律收敛到允许区间。
fn parse_embedding_auto_build_config(raw: Option<Value>) -> EmbeddingAutoBuildConfig {
    let mut config = EmbeddingAutoBuildConfig::default();
    match raw {
        Some(Value::Bool(enabled)) => config.enabled = enabled,
        Some(value) => {
            if let Ok(parsed) = serde_json::from_value::<EmbeddingAutoBuildConfig>(value) {
                config = parsed;
            }
        }
        None => {}
    }
    config.interval_hours = config.interval_hours.clamp(1, 168);
    config
}

#[tauri::command]
pub fn memory_embedding_auto_build_get(
    telemetry: tauri::State<'_, crate::telemetry_store::TelemetryStore>,
) -> Result<EmbeddingAutoBuildConfig, String> {
    Ok(parse_embedding_auto_build_config(
        telemetry.app_setting_get::<Value>(EMBEDDING_AUTO_BUILD_SETTING_KEY),
    ))
}

#[tauri::command]
pub fn memory_embedding_auto_build_set(
    telemetry: tauri::State<'_, crate::telemetry_store::TelemetryStore>,
    enabled: bool,
    interval_hours: u32,
) -> Result<EmbeddingAutoBuildConfig, String> {
    let config = EmbeddingAutoBuildConfig { enabled, interval_hours: interval_hours.clamp(1, 168) };
    telemetry.app_setting_set(EMBEDDING_AUTO_BUILD_SETTING_KEY, &config)?;
    Ok(config)
}

/// 手动构建与后台调度共用一把互斥闸，与 L2/L3 的 `LAYER_REFRESH_RUNNING` 独立，
/// 两类后台任务互不阻塞。
static EMBED_BUILD_RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

struct EmbedBuildGuard;

fn try_begin_embed_build() -> Option<EmbedBuildGuard> {
    EMBED_BUILD_RUNNING
        .compare_exchange(false, true, std::sync::atomic::Ordering::Acquire, std::sync::atomic::Ordering::Relaxed)
        .ok()
        .map(|_| EmbedBuildGuard)
}

impl Drop for EmbedBuildGuard {
    fn drop(&mut self) {
        EMBED_BUILD_RUNNING.store(false, std::sync::atomic::Ordering::Release);
    }
}

/// 后台按间隔增量构建向量索引：只算未缓存的新记忆，没有新内容时不启动运行时
/// 或获取构建租约。每轮只跑有限批次，释放跨进程租约并退让给前台查询，未完成时
/// 短暂等待后续跑。每轮现读配置；未配置语义检索时静默跳过。
pub fn start_embedding_auto_build_scheduler(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(EMBED_BUILD_STARTUP_DELAY).await;
        loop {
            let mut next_tick = EMBED_BUILD_TICK;
            if let Some(store) = crate::telemetry_store::shared_store() {
                let config = parse_embedding_auto_build_config(
                    store.app_setting_get::<Value>(EMBEDDING_AUTO_BUILD_SETTING_KEY),
                );
                let due = store
                    .app_setting_get::<Value>(EMBED_BUILD_LAST_KEY)
                    .and_then(|value| value.as_str().map(str::to_string))
                    .and_then(|raw| chrono::DateTime::parse_from_rfc3339(&raw).ok())
                    .map(|last| {
                        chrono::Utc::now() - last.with_timezone(&chrono::Utc)
                            >= chrono::Duration::hours(config.interval_hours as i64)
                    })
                    .unwrap_or(true);
                if config.enabled && due {
                    if let Some(guard) = try_begin_embed_build() {
                        // 未配置语义检索时静默跳过，不打扰用户。
                        if let Ok(Some(embedding_config)) = semantic_config_read_raw(&store) {
                            let store_for_build = store.clone();
                            let result = tokio::task::spawn_blocking(move || {
                                // The worker owns the guard even if its async caller
                                // is cancelled; a panic also releases the local gate.
                                let _guard = guard;
                                local_semantic::build_index_background(&store_for_build, embedding_config)
                            }).await;
                            let mut complete_or_failed = true;
                            match result {
                                Ok(Ok(value)) => {
                                    let embedded = value.get("embedded").and_then(Value::as_u64).unwrap_or(0);
                                    if embedded > 0 {
                                        let _ = app.emit("memory-embedding-index-updated", ());
                                    }
                                    if value.get("pending").and_then(Value::as_u64).unwrap_or(0) > 0 {
                                        complete_or_failed = false;
                                        next_tick = EMBED_BUILD_CONTINUE_DELAY;
                                    }
                                }
                                Ok(Err(error)) => eprintln!("[memory-semantic] auto build failed: {error}"),
                                Err(_) => eprintln!("[memory-semantic] auto build task failed"),
                            }
                            // A cooperative yield is not a completed attempt. Keep
                            // it due until all pending work is cached. Failures
                            // retain the configured interval rather than hot retry.
                            if complete_or_failed {
                                let _ = store.app_setting_set(EMBED_BUILD_LAST_KEY, &chrono::Utc::now().to_rfc3339());
                            }
                        }
                    } else {
                        next_tick = EMBED_BUILD_CONTINUE_DELAY;
                    }
                }
            }
            tokio::time::sleep(next_tick).await;
        }
    });
}

/// Interactive search never constructs the corpus index or starts a cold
/// runtime. The caller owns the deadline; missing vectors are queued separately.
pub(crate) fn search_semantic_l1_interactive(
    telemetry: &crate::telemetry_store::TelemetryStore,
    query: &str,
    limit: u32,
    domains: Option<&[String]>,
    date_range: Option<&crate::memory_retrieval::date_filter::DateRange>,
    memory_types: Option<&[String]>,
    soft_user_domain_bypass: bool,
    budget: &crate::memory_retrieval::RecallBudget,
) -> Result<SemanticRecall, String> {
    if let Some(config) = semantic_config_read_raw(telemetry)? {
        let result = local_semantic::search_interactive(
            telemetry, config, query, limit, domains, date_range, memory_types, soft_user_domain_bypass, budget,
        )?;
        if result.pending.unwrap_or(0) > 0 || result.mode == "local_fallback_runtime" {
            queue_interactive_index(telemetry.clone(), result.mode == "local_fallback_runtime");
        }
        return Ok(result);
    }
    Ok(SemanticRecall::fallback("local_fallback"))
}

static INTERACTIVE_INDEX_QUEUED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static INTERACTIVE_INDEX_LAST: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();

struct InteractiveIndexGuard;
impl Drop for InteractiveIndexGuard {
    fn drop(&mut self) { INTERACTIVE_INDEX_QUEUED.store(false, std::sync::atomic::Ordering::Release); }
}

/// Coalesce cold-search refreshes and honor the existing automatic-build switch.
/// Failures are cooled down instead of retried on every keystroke/search.
fn queue_interactive_index(store: crate::telemetry_store::TelemetryStore, warm_runtime: bool) {
    use std::sync::atomic::Ordering;
    let Ok(mut last) = INTERACTIVE_INDEX_LAST.get_or_init(|| Mutex::new(None)).try_lock() else { return };
    if last.is_some_and(|at| at.elapsed() < Duration::from_secs(60)) { return; }
    if INTERACTIVE_INDEX_QUEUED.compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed).is_err() { return; }
    *last = Some(Instant::now());
    drop(last);
    tauri::async_runtime::spawn(async move {
        let _queued = InteractiveIndexGuard;
        let mut warm = warm_runtime;
        loop {
            let automatic = parse_embedding_auto_build_config(store.app_setting_get_readonly::<Value>(EMBEDDING_AUTO_BUILD_SETTING_KEY));
            // Configured runtime auto-start supports a cached query even when
            // automatic corpus indexing is disabled; no vectors are built then.
            if !automatic.enabled && !warm { break; }
            let config = match semantic_config_read_raw(&store) { Ok(Some(config)) => config, _ => break };
            let Some(guard) = try_begin_embed_build() else { break };
            let worker_store = store.clone();
            let warm_this_pass = warm;
            warm = false;
            let result = tauri::async_runtime::spawn_blocking(move || {
                let _guard = guard;
                if warm_this_pass { local_semantic::warm_runtime(config.clone())?; }
                if automatic.enabled {
                    local_semantic::build_index_background(&worker_store, config)
                } else { Ok(serde_json::json!({ "pending": 0 })) }
            }).await;
            match result {
                Ok(Ok(status)) if status.get("pending").and_then(Value::as_u64).unwrap_or(0) > 0 => {
                    tokio::time::sleep(EMBED_BUILD_CONTINUE_DELAY).await;
                }
                Ok(Ok(_)) => break,
                _ => { eprintln!("[memory-semantic] deferred interactive index refresh failed"); break; }
            }
        }
    });
}

/// Importance is owned by HiveDock's local evidence ledger.
fn importance_memory_inventory(
    telemetry: &crate::telemetry_store::TelemetryStore,
) -> Result<Vec<SnapshotMemory>, String> {
    Ok(telemetry
        .local_l1_memories(500)?
        .into_iter()
        .map(|memory| SnapshotMemory {
            id: memory.id,
            memory: memory.memory,
            memory_type: Some(memory.memory_type),
        })
        .collect())
}

fn normalized_content_key(content: &str) -> String {
    content
        .chars()
        .filter(|character| !character.is_whitespace() && !character.is_ascii_punctuation())
        .flat_map(char::to_lowercase)
        .collect()
}

fn memory_type_weight(memory_type: Option<&str>) -> i64 {
    match memory_type.unwrap_or_default().to_lowercase().as_str() {
        "preference" | "pref" | "constraint" | "profile" => 28,
        "fact" => 22,
        "decision" | "rule" | "skill" => 26,
        _ => 16,
    }
}

fn importance_score(
    memory: &SnapshotMemory,
    supporting_sessions: i64,
    supporting_agents: i64,
    duplicate_count: i64,
    recall_count: i64,
    pinned: bool,
) -> i64 {
    let reinforcement = (supporting_sessions.saturating_sub(1) * 7).min(28);
    let cross_agent = (supporting_agents.saturating_sub(1) * 8).min(16);
    let recall = (recall_count * 4).min(16);
    let pin = if pinned { 18 } else { 0 };
    (memory_type_weight(memory.memory_type.as_deref()) + reinforcement + cross_agent + recall + pin
        - duplicate_count * 10)
        .clamp(0, 100)
}

#[tauri::command]
pub async fn memory_importance_refresh(
    telemetry: tauri::State<'_, crate::telemetry_store::TelemetryStore>,
) -> Result<MemoryImportanceSummary, String> {
    let telemetry = telemetry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let memories = importance_memory_inventory(&telemetry)?;
        refresh_importance_records(&telemetry, memories)
    })
    .await
    .map_err(|error| format!("重要度计算任务失败：{error}"))?
}

fn refresh_importance_records(
    telemetry: &crate::telemetry_store::TelemetryStore, memories: Vec<SnapshotMemory>,
) -> Result<MemoryImportanceSummary, String> {
    if memories.is_empty() {
        return Ok(MemoryImportanceSummary {
            reviewed: 0,
            high: 0,
            medium: 0,
            low: 0,
            message: "尚无可计算重要性的记忆；完成对话整理后再试".into(),
        });
    }
    let candidates = memories
        .iter()
        .map(|memory| MemoryImportanceCandidate {
            memory_id: memory.id.clone(),
            content: memory.memory.clone(),
        })
        .collect::<Vec<_>>();
    let evidence = telemetry.importance_evidence(&candidates)?;
    let existing = telemetry
        .importance_records(
            &memories
                .iter()
                .map(|memory| memory.id.clone())
                .collect::<Vec<_>>(),
        )?
        .into_iter()
        .map(|record| (record.memory_id.clone(), record))
        .collect::<HashMap<_, _>>();
    let mut content_counts = HashMap::<String, i64>::new();
    for memory in &memories {
        *content_counts
            .entry(normalized_content_key(&memory.memory))
            .or_default() += 1;
    }
    let now = chrono::Utc::now().to_rfc3339();
    let records = memories
        .iter()
        .map(|memory| {
            let support = evidence.get(&memory.id).cloned().unwrap_or_default();
            let current = existing.get(&memory.id);
            let duplicate_count = content_counts
                .get(&normalized_content_key(&memory.memory))
                .copied()
                .unwrap_or(1)
                .saturating_sub(1);
            let recall_count = current.map(|item| item.recall_count).unwrap_or(0);
            let pinned = current.map(|item| item.pinned).unwrap_or(false);
            MemoryImportance {
                memory_id: memory.id.clone(),
                score: importance_score(
                    memory,
                    support.supporting_sessions,
                    support.supporting_agents,
                    duplicate_count,
                    recall_count,
                    pinned,
                ),
                supporting_sessions: support.supporting_sessions,
                supporting_agents: support.supporting_agents,
                duplicate_count,
                recall_count,
                pinned,
                updated_at: now.clone(),
                pinned_updated_at: current.and_then(|item| item.pinned_updated_at.clone()),
            }
        })
        .collect::<Vec<_>>();
    let high = records.iter().filter(|record| record.score >= 70).count();
    let medium = records
        .iter()
        .filter(|record| (40..70).contains(&record.score))
        .count();
    let low = records.len().saturating_sub(high + medium);
    telemetry.save_importance_records(&records)?;
    Ok(MemoryImportanceSummary {
        reviewed: records.len(),
        high,
        medium,
        low,
        message: "已为本地 L1 重新计算重要性：类型、跨会话强化、跨 Agent 使用、检索反馈与重复项".into(),
    })
}

#[tauri::command]
pub async fn memory_importance_list(
    telemetry: tauri::State<'_, crate::telemetry_store::TelemetryStore>,
    memory_ids: Vec<String>,
) -> Result<Vec<MemoryImportance>, String> {
    telemetry.importance_records(&memory_ids)
}

#[tauri::command]
pub async fn memory_importance_set_pinned(
    telemetry: tauri::State<'_, crate::telemetry_store::TelemetryStore>,
    memory_id: String,
    pinned: bool,
) -> Result<(), String> {
    let store = telemetry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || store.set_memory_pinned(&memory_id, pinned))
        .await.map_err(|error| error.to_string())?
}

#[cfg(test)]
mod tests {
    use super::{importance_score, SnapshotMemory};

    #[test]
    fn local_conversation_memory_receives_an_importance_score() {
        let memory = SnapshotMemory {
            id: "local-l1:one".into(),
            memory: "完成会话摘要".into(),
            memory_type: Some("conversation".into()),
        };
        assert!(importance_score(&memory, 1, 1, 0, 0, false) > 0);
    }

    #[test]
    fn embedding_auto_build_config_tolerates_legacy_partial_and_out_of_range() {
        use super::{parse_embedding_auto_build_config, EmbeddingAutoBuildConfig};
        // 缺省：默认开、6 小时。
        assert_eq!(
            parse_embedding_auto_build_config(None),
            EmbeddingAutoBuildConfig { enabled: true, interval_hours: 6 }
        );
        // 旧版只存布尔开关：保留开关语义，间隔取默认。
        assert_eq!(
            parse_embedding_auto_build_config(Some(serde_json::json!(false))),
            EmbeddingAutoBuildConfig { enabled: false, interval_hours: 6 }
        );
        // 部分字段：缺省字段回落默认。
        assert_eq!(
            parse_embedding_auto_build_config(Some(serde_json::json!({ "enabled": false }))),
            EmbeddingAutoBuildConfig { enabled: false, interval_hours: 6 }
        );
        // 越界值收敛到 1..=168。
        assert_eq!(
            parse_embedding_auto_build_config(Some(serde_json::json!({ "enabled": true, "interval_hours": 0 }))),
            EmbeddingAutoBuildConfig { enabled: true, interval_hours: 1 }
        );
        assert_eq!(
            parse_embedding_auto_build_config(Some(serde_json::json!({ "enabled": true, "interval_hours": 999 }))),
            EmbeddingAutoBuildConfig { enabled: true, interval_hours: 168 }
        );
        // 非法 JSON 形状：整体回落默认。
        assert_eq!(
            parse_embedding_auto_build_config(Some(serde_json::json!("garbage"))),
            EmbeddingAutoBuildConfig { enabled: true, interval_hours: 6 }
        );
    }
}
