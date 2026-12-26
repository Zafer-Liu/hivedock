//! Durable, local-first event ledger for external agent adapters.
//!
//! Raw events are retained before they are projected into memories or usage
//! charts.  This makes ingestion auditable, retryable and independent from a
//! particular memory backend.

use crate::thinking::strip_thinking_blocks;
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use tauri::Emitter;

static SHARED: OnceLock<Arc<TelemetryStore>> = OnceLock::new();

pub fn init_shared(store: TelemetryStore) {
    let _ = SHARED.set(Arc::new(store));
}

pub fn shared_store() -> Option<Arc<TelemetryStore>> {
    SHARED.get().cloned()
}

#[derive(Clone)]
pub struct TelemetryStore {
    pub(crate) conn: Arc<Mutex<Connection>>,
    mcp_dashboard_cache: Arc<Mutex<Option<McpDashboardCache>>>,
    usage_query_cache: Arc<Mutex<Option<UsageQueryCache>>>,
    read_connections: Arc<read_access::ReadConnections>,
    usage_refresh_lock: Arc<Mutex<()>>,
}

struct UsageQueryCache {
    usage_revision: i64,
}

struct McpDashboardCache {
    data_version: i64,
    total_changes: i64,
    captured_at: std::time::Instant,
    stats: McpDashboardStats,
}

mod cloud_domains;
mod cloud_sync_store;
mod mcp_telemetry;
mod memory_store;
mod usage_analytics;
mod conversation_purge;
pub(crate) mod history_archive;
mod domain_merge;
mod cloud_usage;
pub(crate) mod usage_pricing;
mod l1_sync;
mod plaza_memory;
pub(crate) use plaza_memory::{PlazaCardInstall, PlazaInstallation, PlazaMemoryDraft};
#[cfg(test)]
mod importance_evidence_tests;
mod refinement;
pub(crate) mod dreaming;
pub(crate) mod dream_queue;
pub(crate) mod dream_budget;
mod dream_feedback;
mod dream_control;
pub(crate) mod dream_health;
pub(crate) mod recall_traces;
pub(crate) mod memory_evidence;
mod read_access;
mod projections;
pub(crate) mod memory_queries;
pub(crate) mod annual_letter;
pub(crate) mod mcp_write;
mod schema;
mod transcripts;

pub(crate) fn supported_schema_version() -> i64 {
    schema::supported_schema_version()
}
mod transcript_inventory;
mod transcript_checkpoints;
mod types;

pub(crate) use l1_sync::ExtractedL1Snapshot;
pub(crate) use transcript_inventory::{native_transcript_inventory, TranscriptFile};

pub use transcripts::discover_all_native_transcripts;
pub(crate) use transcripts::{discover_native_transcripts, hex};
use transcripts::*;
pub(crate) use types::{
    is_plaza_memory_id, normalize_l1_memory_type, user_defined_memory_scope, validate_l1_durability,
    PLAZA_DOMAIN_ID, PLAZA_MEMORY_ID_PREFIX,
};

/// Expand canonical L1 memory types into all legacy lowercase SQL values stored
/// in `local_memory_items.memory_type` so prefiltering and Rust checks agree.
pub(crate) fn expand_memory_type_sql_values(types: &[String]) -> Vec<&'static str> {
    let mut out: Vec<&'static str> = Vec::new();
    for raw in types {
        let values: &[&'static str] = match normalize_l1_memory_type(raw) {
            "fact" => &["fact", "conversation"],
            "decision" => &["decision"],
            "constraint" => &["constraint"],
            "preference_candidate" => &["preference_candidate", "preference", "profile"],
            "open_item" => &["open_item"],
            "summary" => &["summary"],
            _ => &["fact"],
        };
        for &v in values {
            if !out.contains(&v) {
                out.push(v);
            }
        }
    }
    out
}
pub use annual_letter::{
    AnnualLetterCorpus, AnnualLetterDialogueRhythm, AnnualLetterEvidenceSummary,
    AnnualLetterMemoryCandidate, AnnualLetterMonthCount, AnnualLetterNamedCount,
    AnnualLetterRecord, AnnualLetterSummary, AnnualLetterYearOption,
};
pub use memory_store::{BatchDeleteResult, FilterDeletePreview};
pub use types::{
    CloudDomainCatalog, CloudDomainTombstone, CloudLayerProvenance, CloudLayerSourceRef,
    CloudL1Memory, CloudMemoryDomain, CloudMemoryDomainLink, CloudTagOverride, CloudUserStateEntry,
    CloudSyncConflict, CloudUsageLedger, CloudUsageRecord, L1MemoryCandidate, L1ResetResult, LocalMemory,
    LocalMemorySnapshot, LocalMemoryStats, McpAccessLog, McpCallCoverage, McpCallGroup,
    MemoryDomain, MemoryDomainAssignment,
    McpCallObservation, McpCallRefresh, McpCallStats, McpDashboardStats, McpToolHealth, McpFailedCallPage, McpFailureCategoryCount,
    MemoryConversationDetail, MemoryImportance, MemoryImportanceCandidate,
    MemoryImportanceEvidence, MemoryInjectionStats, MemoryLayerDocument, MemoryMcpActivity,
    PendingConversation, PendingMemorySession, TelemetryEvent, TelemetryLiveStatus,
    TelemetrySummary, TelemetryUsageAnalytics, TelemetryUsageBucket, TelemetryUsageCostGroup,
    TelemetryUsageHeatCell, TelemetryUsageRecord, TelemetryUsageRefresh, UsageDayAggregate, UsageTurnTiming,
};
use types::TranscriptUsage;
#[cfg(test)]
use types::TranscriptUsageRecord;
#[cfg(test)]
use mcp_telemetry::replace_transcript_mcp_calls;
#[cfg(test)]
use usage_analytics::TranscriptUsageUpdate;

// The decision model consumes these three fields. Content changes invalidate a
// checkpoint; pin/recall counters and unrelated timestamps do not.
fn memory_domain_content_hash(memory: &str, memory_type: &str, durability: &str) -> String {
    let payload = serde_json::to_vec(&(memory, memory_type, durability))
        .expect("memory classification input serializes");
    hex(&Sha256::digest(&payload))
}

/// Compact metadata envelope persisted for `PostToolUse` hook receipts.
/// Preserves locator, deduplication, and lightweight usage/tool metadata while
/// dropping bulky `tool_input` / `tool_response` blobs (which otherwise account
/// for ~89% of SQLite growth and are not used for L1 memory extraction).
fn compact_post_tool_use_payload(payload: &Value, raw_bytes: usize) -> String {
    let mut out = serde_json::Map::new();
    out.insert("__hivedock_compacted__".into(), Value::Bool(true));
    out.insert("raw_bytes".into(), Value::from(raw_bytes as u64));
    if let Some(map) = payload.as_object() {
        for key in [
            "hook_event_name",
            "event",
            "type",
            "session_id",
            "conversation_id",
            "thread_id",
            "cwd",
            "project_path",
            "workspace_path",
            "transcript_path",
            "tool_name",
            "tool_use_id",
            "timestamp",
            "occurred_at",
            "time",
            "model",
        ] {
            if let Some(value) = map.get(key).filter(|v| v.is_string()) {
                out.insert(key.into(), value.clone());
            }
        }
        if let Some(usage) = map.get("usage").filter(|v| v.is_object()) {
            out.insert("usage".into(), usage.clone());
        }
    }
    Value::Object(out).to_string()
}

fn insert_memory_domain_assignments(
    transaction: &Transaction,
    memory_id: &str,
    assignments: &[MemoryDomainAssignment],
    source: &str,
    now: &str,
) -> Result<(), String> {
    if assignments.is_empty() {
        let has_unclassified = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM memory_domains WHERE id = 'unclassified')",
            [],
            |row| row.get::<_, i64>(0),
        ).map_err(|e| e.to_string())? != 0;
        if has_unclassified {
            transaction.execute(
                "INSERT OR REPLACE INTO local_memory_domains
                 (memory_id, domain_id, weight, source, created_at, updated_at)
                 VALUES (?1, 'unclassified', 0, ?2, ?3, ?3)",
                params![memory_id, source, now],
            ).map_err(|e| e.to_string())?;
        }
        return Ok(());
    }
    let mut accepted = HashSet::new();
    for assignment in assignments {
        let domain_id = match domain_merge::resolve(transaction, &assignment.domain_id)? {
            Some(id) => id,
            None => {
                if domain_merge::explicitly_deleted(transaction,&assignment.domain_id)? { continue; }
                return Err("标签不存在，分类结果未保存".into());
            }
        };
        if !accepted.contains(&domain_id) && accepted.len()>=3 { continue; }
        accepted.insert(domain_id.clone());
        let weight = if assignment.weight.is_finite() {
            assignment.weight.clamp(0.0, 1.0)
        } else {
            0.0
        };
        transaction.execute(
            "INSERT INTO local_memory_domains
             (memory_id, domain_id, weight, source, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5)
             ON CONFLICT(memory_id,domain_id,source) DO UPDATE SET weight=MAX(weight,excluded.weight),updated_at=excluded.updated_at",
            params![memory_id, domain_id, weight, source, now],
        ).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// 旧版 ZCode 来源读取的是 `~/.zcode/v2/agent-config/claude` 下的 JSONL；
/// 新版只读 SQLite 会话库（虚拟路径 `<db>/<sess_id>`，不以 .jsonl 结尾）。
fn is_legacy_zcode_mirror(payload: &str) -> bool {
    serde_json::from_str::<Value>(payload)
        .ok()
        .and_then(|value| value.get("transcript_path").and_then(Value::as_str).map(str::to_ascii_lowercase))
        .is_some_and(|path| path.ends_with(".jsonl"))
}

impl TelemetryStore {
    pub fn new() -> Result<Self, String> {
        let mut conn = schema::open_database()?;
        crate::llm_trace::recover_interrupted(&mut conn)?;
        Ok(Self::from_connection(conn))
    }

    pub(crate) fn existing_for_mcp_relay() -> Result<Self, String> {
        schema::open_existing_for_mcp_relay().map(Self::from_connection)
    }

    #[cfg(test)]
    pub(crate) fn existing_for_live_test() -> Result<Self, String> {
        schema::open_existing_for_live_test().map(Self::from_connection)
    }

    /// The caller supplies a fresh evaluation path. Never copies the live ledger
    /// or starts its schedulers; all migrations and settings remain isolated.
    pub(crate) fn isolated_for_retrieval_evaluation(path: &Path) -> Result<Self, String> {
        let conn = Connection::open(path).map_err(|_| "evaluation database unavailable".to_string())?;
        let conn = schema::initialize_database(conn)?;
        Ok(Self::from_connection(conn))
    }

    pub(crate) fn existing_for_evidence(budget: &crate::memory_retrieval::RecallBudget) -> Result<Self, String> {
        schema::open_existing_for_evidence(budget).map(Self::from_connection)
    }

    pub(crate) fn from_connection(conn: Connection) -> Self {
        let readers = read_access::ReadConnections::new(&conn);
        Self {
            conn: Arc::new(Mutex::new(conn)),
            mcp_dashboard_cache: Default::default(),
            usage_query_cache: Default::default(),
            read_connections: Arc::new(readers),
            usage_refresh_lock: Default::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn in_memory() -> Self {
        Self::from_connection(schema::initialize_database(Connection::open_in_memory().expect("open test database")).expect("initialize production schema"))
    }

    /// Read an application setting stored in the primary SQLite database.
    /// Returning `None` deliberately distinguishes a missing setting from a
    /// valid JSON value such as an empty list.
    pub fn app_setting_get<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        let value: Option<String> = self
            .conn
            .lock()
            .ok()?
            .query_row(
                "SELECT value_json FROM app_settings WHERE setting_key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()
            .ok()?;
        value.and_then(|json| serde_json::from_str(&json).ok())
    }

    /// Save one application setting into the primary SQLite database.
    pub fn app_setting_set<T: Serialize>(&self, key: &str, value: &T) -> Result<(), String> {
        let json = serde_json::to_string(value).map_err(|error| error.to_string())?;
        self.conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?
            .execute(
                "INSERT INTO app_settings (setting_key, value_json, updated_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(setting_key) DO UPDATE SET
                   value_json = excluded.value_json,
                   updated_at = excluded.updated_at",
                params![key, json, chrono::Utc::now().to_rfc3339()],
            )
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    /// A native transcript is immutable for our purposes until its size or
    /// mtime changes. Failed reads are retained separately and retried only by
    /// an explicit user scan (unless the file itself has changed).
    pub fn should_scan_transcript(&self, source: &str, path: &Path, retry_failed: bool) -> bool {
        TranscriptFile::inspect(source, path)
            .map(|file| !self.conversation_checkpoint_matches(&file, retry_failed))
            .unwrap_or(true)
    }

    /// 读取器清洗规则升级后，旧扫描状态会让已污染的 L0 行永远不被重读；
    /// 清空全部扫描状态可强制一次全量重扫（内容寻址保证幂等）。
    pub fn reset_transcript_scan_states(&self) -> Result<(), String> {
        self.conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?
            .execute("DELETE FROM transcript_scan_states", [])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn record_transcript_scan(
        &self,
        source: &str,
        path: &Path,
        session_id: Option<&str>,
        result: Result<(), &str>,
    ) {
        if let Some(mut file) = TranscriptFile::inspect(source, path) {
            if let Some(session_id) = session_id { file.session_id = session_id.to_string(); }
            self.record_transcript_scan_snapshot(&file, result);
        }
    }

    /// Store the incoming event before asynchronous memory extraction.  A
    /// stable key makes duplicate delivery by a hook harmless.
    pub fn record_hook(&self, source: &str, payload: &Value) -> Result<(), String> {
        let session_id =
            get_str(payload, &["session_id", "conversation_id", "thread_id", "sessionId"]).unwrap_or("unknown");
        let event_type =
            get_str(payload, &["hook_event_name", "event", "type"]).unwrap_or("unknown");
        let project_path = get_str(payload, &["cwd", "project_path", "workspace_path"]);
        let occurred_at = get_str(payload, &["timestamp", "occurred_at", "time"])
            .map(canonical_timestamp)
            .unwrap_or_else(|| chrono::Utc::now().to_rfc3339());
        let usage = extract_usage(payload);
        let serialized = serde_json::to_string(payload).map_err(|e| e.to_string())?;
        let digest = Sha256::digest(serialized.as_bytes());
        let event_key = if event_type == "TranscriptSync" {
            // Native transcript revisions replace one durable conversation;
            // they must never become an ever-growing chain of memory rows.
            format!("native:{source}:{session_id}:TranscriptSync")
        } else {
            format!("{source}:{session_id}:{event_type}:{}", hex(&digest))
        };

        let insert = |conn: &Connection, purged: bool| -> Result<(), String> {
            let compacted = if purged {
                Some(conversation_purge::receipt_metadata(payload))
            } else if event_type == "PostToolUse" {
                Some(compact_post_tool_use_payload(payload, serialized.len()))
            } else {
                None
            };
            let body = compacted.as_deref().unwrap_or(&serialized);
            conn.execute(
                "INSERT OR IGNORE INTO agent_events
                 (event_key, source, session_id, project_path, event_type, occurred_at, token_source, input_tokens, output_tokens, cached_tokens, payload_json, conversation_state)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![event_key, source, session_id, project_path, event_type, occurred_at,
                    usage.0, usage.1, usage.2, usage.3, body, if purged { "purged" } else { "unavailable" }],
            ).map_err(|error| error.to_string())?;
            Ok(())
        };
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        if event_type == "Stop" {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(|error| error.to_string())?;
            let purged = conversation_purge::suppress_hook_l0(&tx, source, session_id, &event_key, payload)?;
            insert(&tx, purged)?;
            tx.commit().map_err(|error| error.to_string())
        } else {
            insert(&conn, false)
        }
    }

    /// Accept an adapter's *final session total* as an authoritative usage
    /// record. This is intentionally separate from `record_hook`: lifecycle
    /// Hooks can be emitted many times for one response and may contain a
    /// cumulative counter, neither of which is safe to sum.
    pub fn record_final_session_usage(
        &self,
        source: &str,
        payload: &Value,
    ) -> Result<bool, String> {
        let is_final = matches!(
            get_str(payload, &["event", "type", "hook_event_name"]),
            Some("session_usage" | "session_end")
        ) || payload.get("usage_scope").and_then(Value::as_str) == Some("session");
        if !is_final {
            return Ok(false);
        }
        let session_id = get_str(payload, &["session_id", "conversation_id", "thread_id", "sessionId"])
            .filter(|id| !id.trim().is_empty() && *id != "unknown")
            .ok_or("final session usage requires a stable session_id")?;
        let (provenance, input_tokens, output_tokens, cached_tokens) = extract_usage(payload);
        if provenance != "reported" {
            return Err(
                "final session usage requires usage.input_tokens or usage.output_tokens".into(),
            );
        }
        self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?.execute(
            "INSERT INTO session_token_usage (source, session_id, input_tokens, output_tokens, cached_tokens, origin, refreshed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 'adapter_session_report', ?6)
             ON CONFLICT(source, session_id) DO UPDATE SET
               input_tokens=excluded.input_tokens, output_tokens=excluded.output_tokens,
               cached_tokens=excluded.cached_tokens, origin=excluded.origin, refreshed_at=excluded.refreshed_at",
            params![source, session_id, input_tokens, output_tokens, cached_tokens, chrono::Utc::now().to_rfc3339()],
        ).map_err(|e| e.to_string())?;
        Ok(true)
    }

    /// Attach the completed conversation to the exact Stop receipt already
    /// written by `record_hook`.  Keeping it in the local event ledger makes
    /// it visible even when the memory engine is unavailable or rejects the
    /// later extraction request.  Returns the anchored `event_key` so the
    /// extraction pipeline can write memories against this exact row instead
    /// of re-querying by session_id. The flag skips queueing for a previously
    /// captured or purged turn.
    pub fn record_conversation(
        &self,
        source: &str,
        payload: &Value,
        state: &str,
        messages: &[(String, String)],
    ) -> Result<(String, bool), String> {
        let serialized = serde_json::to_string(payload).map_err(|e| e.to_string())?;
        let session_id =
            get_str(payload, &["session_id", "conversation_id", "thread_id", "sessionId"]).unwrap_or("unknown");
        let event_type =
            get_str(payload, &["hook_event_name", "event", "type"]).unwrap_or("unknown");
        let digest = Sha256::digest(serialized.as_bytes());
        let event_key = format!("{source}:{session_id}:{event_type}:{}", hex(&digest));
        let conversation_text = format_conversation(messages);
        let estimated_usage = (state == "full")
            .then(|| estimate_ledger_conversation_usage(&conversation_text))
            .flatten();
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        if conversation_purge::suppress_hook_l0(&tx, source, session_id, &event_key, payload)? {
            conversation_purge::clear_unprocessed_hook(&tx, &event_key, payload)?;
            tx.commit().map_err(|e| e.to_string())?;
            return Ok((event_key, true));
        }
        // A later Stop may replay a turn already captured by a native scan.
        // Keep the Hook receipt, but never enqueue the same L0 dialogue twice.
        let covered_by_native = state == "full" && !conversation_text.is_empty() && tx.query_row(
                "SELECT 1 FROM agent_events WHERE source = ?1 AND session_id = ?2
                   AND event_type = 'TranscriptSync' AND conversation_state = 'full'
                   AND instr(conversation_text, ?3) > 0 LIMIT 1",
                params![source, session_id, &conversation_text], |_| Ok(()),
            ).optional().map_err(|e| e.to_string())?.is_some();
        let ledger_state = if covered_by_native { "covered" } else { state };
        tx.execute(
                "UPDATE agent_events
                    SET conversation_state = ?1,
                        conversation_message_count = ?2,
                        conversation_text = ?3,
                        l1_state = CASE
                          WHEN ?1 = 'full' AND l1_state != 'stored' THEN 'pending'
                          ELSE l1_state
                        END
                  WHERE event_key = ?4",
                params![
                    ledger_state,
                    messages.len() as i64,
                    (!covered_by_native && !conversation_text.is_empty()).then_some(conversation_text),
                    event_key,
                ],
            )
            .map_err(|e| e.to_string())?;
        // Do not leave a captured conversation without any Token value. Native
        // transcript reconciliation may later overwrite this fallback with a
        // provider-reported total; an existing real report is never replaced.
        if session_id != "unknown" {
            if let Some(usage) = estimated_usage {
                upsert_estimated_conversation_usage(&tx, source, session_id, &usage)?;
            }
        }
        tx.commit().map_err(|e| e.to_string())?;
        Ok((event_key, covered_by_native))
    }

    /// Retain a conversation discovered directly from a local transcript, so
    /// native scans can feed the same L1 queue as Hooks. The fingerprint is
    /// content-addressed: unchanged files are idempotent, while a new Qoder
    /// transcript revision becomes a new pending memory candidate.
    pub fn record_native_conversation(
        &self,
        source: &str,
        session_id: &str,
        transcript_path: &Path,
        occurred_at: &str,
        messages: &[(String, String)],
    ) -> Result<bool, String> {
        if session_id.trim().is_empty() || messages.is_empty() {
            return Ok(false);
        }
        let digest_input = messages
            .iter()
            .map(|(role, content)| format!("{role}\n{content}\n"))
            .collect::<String>();
        let digest = Sha256::digest(digest_input.as_bytes());
        let full_text = format_conversation(messages);
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let transaction = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        if conversation_purge::suppress_native_l0(&transaction, source, session_id)? {
            return Ok(false);
        }
        // Check the purge fence, read Hook coverage and write L0 in one
        // transaction, so a concurrent purge can't slip in between them.
        let hook_turns = {
            let mut statement = transaction.prepare(
                "SELECT conversation_text, conversation_message_count FROM agent_events WHERE source = ?1 AND session_id = ?2
                   AND event_type = 'Stop' AND conversation_state = 'full'
                   AND conversation_text IS NOT NULL ORDER BY id ASC",
            ).map_err(|e| e.to_string())?;
            let rows = statement.query_map(params![source, session_id], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)))
                .map_err(|e| e.to_string())?;
            rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())?
        };
        let mut uncovered_text = full_text.clone();
        let mut uncovered_message_count = messages.len() as i64;
        for (turn, turn_message_count) in hook_turns {
            if !turn.is_empty() && uncovered_text.contains(&turn) {
                uncovered_text = uncovered_text.replacen(&turn, "", 1);
                uncovered_message_count = (uncovered_message_count - turn_message_count).max(0);
            }
        }
        let uncovered_text = uncovered_text.trim_matches('\n').to_string();
        let l0_hash = hex(&Sha256::digest(uncovered_text.as_bytes()));
        let payload = serde_json::json!({
            "event": "TranscriptSync",
            "session_id": session_id,
            "timestamp": occurred_at,
            "transcript_path": transcript_path,
            "content_hash": hex(&digest),
            "l0_content_hash": l0_hash.clone(),
        });
        let event_key = format!("native:{source}:{session_id}:TranscriptSync");
        // Native scans may revisit the same immutable transcript whenever the
        // app opens.  Compare the content fingerprint before touching the L0
        // event so a successfully extracted conversation is never re-queued.
        let previous_hashes = transaction.query_row(
                "SELECT payload_json FROM agent_events WHERE event_key = ?1",
                [&event_key],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|e| e.to_string())?
            .and_then(|existing| serde_json::from_str::<Value>(&existing).ok())
            .map(|existing| (
                existing.get("content_hash").and_then(Value::as_str).map(str::to_string),
                existing.get("l0_content_hash").and_then(Value::as_str).map(str::to_string),
            ));
        let raw_hash = hex(&digest);
        let occurred_at = canonical_timestamp(occurred_at);
        if previous_hashes.as_ref().is_some_and(|(raw, l0)| raw.as_deref() == Some(raw_hash.as_str()) && l0.as_deref() == Some(l0_hash.as_str())) {
            // The dialogue text is unchanged (e.g. this turn only appended tool
            // calls) but the transcript is still being written. Advance only its
            // activity time so live status sees the session; never re-queue L1.
            let advanced = transaction.execute(
                "UPDATE agent_events SET occurred_at = ?1 WHERE event_key = ?2 AND occurred_at < ?1",
                params![occurred_at, event_key],
            ).map_err(|e| e.to_string())?;
            if advanced > 0 {
                transaction.commit().map_err(|e| e.to_string())?;
            }
            return Ok(false);
        }
        let serialized = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
        if previous_hashes.as_ref().is_some_and(|(_, l0)| l0.as_deref() == Some(l0_hash.as_str())) {
            // A newly scanned turn was already captured by Hook. Update the
            // transcript fingerprint without invalidating its L1 memories.
            transaction.execute("UPDATE agent_events SET payload_json = ?1, occurred_at = ?2 WHERE event_key = ?3",
                params![serialized, occurred_at, event_key]).map_err(|e| e.to_string())?;
            transaction.commit().map_err(|e| e.to_string())?;
            return Ok(false);
        }
        transaction.execute(
            "INSERT OR IGNORE INTO agent_events (event_key, source, session_id, event_type, occurred_at, payload_json)
             VALUES (?1, ?2, ?3, 'TranscriptSync', ?4, ?5)",
            params![event_key, source, session_id, occurred_at, serialized],
        ).map_err(|e| e.to_string())?;
        let conversation_text = uncovered_text;
        let has_uncovered_text = !conversation_text.is_empty();
        transaction
            .execute(
                "DELETE FROM local_memory_items WHERE source_event_key = ?1 AND user_defined = 0
                   AND NOT EXISTS (SELECT 1 FROM memory_refinement_edits e WHERE e.memory_id = local_memory_items.id)",
                [&event_key],
            )
            .map_err(|e| e.to_string())?;
        transaction.execute(
            "UPDATE agent_events SET payload_json = ?1, occurred_at = ?2,
                 conversation_state = ?3, conversation_message_count = ?4,
                 conversation_text = ?5, l1_state = ?6 WHERE event_key = ?7",
            params![serialized, occurred_at,
                if has_uncovered_text { "full" } else { "covered" },
                uncovered_message_count,
                has_uncovered_text.then_some(conversation_text),
                if has_uncovered_text { "pending" } else { "unavailable" }, event_key],
        ).map_err(|e| e.to_string())?;
        transaction.commit().map_err(|e| e.to_string())?;
        drop(conn);
        if let Some(usage) = estimate_ledger_conversation_usage(&full_text) {
            let conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
            upsert_estimated_conversation_usage(&conn, source, session_id, &usage)?;
        }
        Ok(has_uncovered_text)
    }

    /// 该会话是否已由其他来源录入原生转录。ZCode 的 Claude 引擎会把会话
    /// 镜像到 ~/.claude/projects（同一 UUID 文件名），双份扫描若都记账会
    /// 重复对话与用量；扫描侧据此跳过后到的镜像副本。
    pub fn native_session_recorded_by_other_source(
        &self,
        source: &str,
        session_id: &str,
    ) -> Result<bool, String> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        for other in crate::agent_sources::AGENT_SOURCE_IDS {
            if other == source {
                continue;
            }
            let event_key = format!("native:{other}:{session_id}:TranscriptSync");
            let payload = conn
                .query_row(
                    "SELECT payload_json FROM agent_events WHERE event_key = ?1",
                    [&event_key],
                    |row| row.get::<_, String>(0),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            let Some(payload) = payload else {
                continue;
            };
            // 旧版 ZCode 来源扫描的是 ZCode 导入的 Claude 历史（JSONL），这些行
            // 不代表 ZCode 自有会话，不能挡住 Claude 来源继续采集同一会话。
            if source == "claude" && other == "zcode" && is_legacy_zcode_mirror(&payload) {
                continue;
            }
            return Ok(true);
        }
        Ok(false)
    }

    pub fn unannotated_stop_payloads(&self, limit: u32) -> Result<Vec<(String, Value)>, String> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        let mut statement = conn
            .prepare(
                "SELECT source, payload_json FROM agent_events
                  WHERE event_type = 'Stop' AND conversation_state = 'unavailable'
                  ORDER BY id DESC LIMIT ?1",
            )
            .map_err(|e| e.to_string())?;
        let rows = statement
            .query_map([limit.min(100)], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|e| e.to_string())?;
        rows.filter_map(|row| match row {
            Ok((source, payload)) => serde_json::from_str(&payload)
                .ok()
                .map(|payload| Ok((source, payload))),
            Err(error) => Some(Err(error.to_string())),
        })
        .collect()
    }

    pub fn pending_l1_conversations(&self, limit: u32) -> Result<Vec<PendingConversation>, String> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        let mut statement = conn.prepare(
            "SELECT event_key, conversation_text FROM agent_events
              WHERE conversation_state = 'full'
                AND l1_state IN ('failed', 'retrying', 'pending')
                AND conversation_text IS NOT NULL AND conversation_text != ''
              ORDER BY CASE l1_state WHEN 'failed' THEN 0 WHEN 'retrying' THEN 1 ELSE 2 END, id ASC LIMIT ?1",
        ).map_err(|e| e.to_string())?;
        let pending = statement
            .query_map([limit.min(100)], |row| {
                Ok(PendingConversation {
                    event_key: row.get(0)?,
                    conversation_text: row.get(1)?,
                })
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        Ok(pending)
    }

    pub fn set_l1_failure(&self, event_key: &str, error: &str) -> Result<(), String> {
        self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?
            .execute("UPDATE agent_events SET l1_state = 'failed', l1_error_detail = ?1 WHERE event_key = ?2 AND conversation_state != 'purged'",
                params![truncate_chars(error, 600), event_key])
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    /// List complete conversations still waiting for memory extraction, for
    /// the「待提取记忆」面板。Failed sessions sort first so users see what
    /// needs attention; only a short sanitized excerpt leaves the ledger.
    pub fn pending_memory_session_list(
        &self,
        limit: u32,
    ) -> Result<Vec<PendingMemorySession>, String> {
        self.memory_session_list(&["failed", "retrying", "pending"], limit)
    }

    /// List complete conversations already organized into L1 memories, for
    /// the「已整理对话」面板。Newest first; only a short sanitized excerpt
    /// leaves the ledger, same as the pending list.
    pub fn organized_memory_session_list(
        &self,
        limit: u32,
    ) -> Result<Vec<PendingMemorySession>, String> {
        self.memory_session_list(&["stored"], limit)
    }

    fn memory_session_list(
        &self,
        states: &[&str],
        limit: u32,
    ) -> Result<Vec<PendingMemorySession>, String> {
        let limit = limit.min(500) as usize;
        self.with_read_connection(|conn| {
            // One snapshot across states: a concurrent extraction must not
            // move a row between queries. Each state can seek into the partial
            // (l1_state, id DESC) index instead of sorting all agent events.
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            let mut sessions = Vec::with_capacity(limit);
            {
                let mut statement = tx.prepare(
                    "SELECT event_key, source, session_id, occurred_at, conversation_message_count,
                            l1_state, l1_error_detail, substr(conversation_text, 1, 160)
                       FROM agent_events
                      WHERE conversation_state = 'full' AND l1_state = ?1
                        AND conversation_text IS NOT NULL AND conversation_text != ''
                      ORDER BY id DESC LIMIT ?2",
                ).map_err(|e| e.to_string())?;
                for &state in states {
                    let remaining = limit - sessions.len();
                    if remaining == 0 { break; }
                    let rows = statement.query_map(params![state, remaining as u32], |row| {
                        Ok(PendingMemorySession {
                            event_key: row.get(0)?,
                            source: row.get(1)?,
                            session_id: row.get(2)?,
                            occurred_at: row.get(3)?,
                            message_count: row.get(4)?,
                            l1_state: row.get(5)?,
                            error: row.get(6)?,
                            excerpt: row.get(7)?,
                        })
                    }).map_err(|e| e.to_string())?;
                    for row in rows {
                        sessions.push(row.map_err(|e| e.to_string())?);
                    }
                }
            }
            tx.commit().map_err(|e| e.to_string())?;
            Ok(sessions)
        })
    }

    /// Load one staged conversation for a single-session organize action.
    pub fn conversation_by_event_key(
        &self,
        event_key: &str,
    ) -> Result<Option<PendingConversation>, String> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        conn.query_row(
            "SELECT event_key, conversation_text FROM agent_events
              WHERE event_key = ?1 AND conversation_state = 'full'
                AND l1_state IN ('failed', 'retrying', 'pending')
                AND conversation_text IS NOT NULL AND conversation_text != ''",
            [event_key],
            |row| {
                Ok(PendingConversation {
                    event_key: row.get(0)?,
                    conversation_text: row.get(1)?,
                })
            },
        )
        .optional()
        .map_err(|e| e.to_string())
    }

    /// Full sanitized conversation for the pending panel's detail dialog.
    /// Any completed conversation may be viewed, including rows already
    /// organized, so an open dialog never breaks when extraction succeeds.
    pub fn conversation_detail_by_event_key(
        &self,
        event_key: &str,
    ) -> Result<Option<MemoryConversationDetail>, String> {
        self.with_read_connection(|conn| {
            conn.query_row(
                "SELECT event_key, source, session_id, occurred_at, conversation_message_count,
                        l1_state, l1_error_detail, conversation_text
                   FROM agent_events
                  WHERE event_key = ?1 AND conversation_state = 'full'
                    AND conversation_text IS NOT NULL AND conversation_text != ''",
                [event_key],
                |row| {
                    Ok(MemoryConversationDetail {
                        event_key: row.get(0)?,
                        source: row.get(1)?,
                        session_id: row.get(2)?,
                        occurred_at: row.get(3)?,
                        message_count: row.get(4)?,
                        l1_state: row.get(5)?,
                        error: row.get(6)?,
                        conversation_text: row.get(7)?,
                    })
                },
            )
            .optional()
            .map_err(|e| e.to_string())
        })
    }

    pub fn set_l1_failure_for_session(&self, session_id: &str, error: &str) -> Result<(), String> {
        let event_key = self.latest_full_event_key_for_session(session_id)?;
        if let Some(event_key) = event_key {
            self.set_l1_failure(&event_key, error)?;
        }
        Ok(())
    }

    /// 找到该会话最近一次完整会话记录的锚点。提取结果必须锚定到这一行，
    /// 而不是按 session_id 盲查后直接报错。
    pub fn latest_full_event_key_for_session(
        &self,
        session_id: &str,
    ) -> Result<Option<String>, String> {
        self.conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?
            .query_row(
                "SELECT event_key FROM agent_events WHERE session_id = ?1 AND conversation_state = 'full' ORDER BY id DESC LIMIT 1",
                [session_id],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|error| error.to_string())
    }

    pub fn importance_records(
        &self,
        memory_ids: &[String],
    ) -> Result<Vec<MemoryImportance>, String> {
        if memory_ids.is_empty() { return Ok(Vec::new()); }
        self.with_read_connection(|conn| {
            let tx = conn.transaction().map_err(|error| error.to_string())?;
            let records = memory_queries::importance_records_on(&tx, memory_ids)?;
            tx.commit().map_err(|error| error.to_string())?;
            Ok(records)
        })
    }

    pub fn save_importance_records(&self, records: &[MemoryImportance]) -> Result<(), String> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        let transaction = conn.transaction().map_err(|e| e.to_string())?;
        for record in records {
            transaction.execute(
                "INSERT INTO memory_importance (memory_id, score, supporting_sessions, supporting_agents, duplicate_count, recall_count, pinned, updated_at, pinned_updated_at, recall_updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, COALESCE((SELECT recall_count FROM memory_importance WHERE memory_id = ?1), 0),
                         COALESCE((SELECT pinned FROM memory_importance WHERE memory_id = ?1), 0), ?6,
                         (SELECT pinned_updated_at FROM memory_importance WHERE memory_id = ?1),
                         (SELECT recall_updated_at FROM memory_importance WHERE memory_id = ?1))
                 ON CONFLICT(memory_id) DO UPDATE SET score=excluded.score, supporting_sessions=excluded.supporting_sessions,
                   supporting_agents=excluded.supporting_agents, duplicate_count=excluded.duplicate_count, updated_at=excluded.updated_at",
                params![record.memory_id, record.score, record.supporting_sessions, record.supporting_agents, record.duplicate_count, record.updated_at],
            ).map_err(|e| e.to_string())?;
        }
        transaction.commit().map_err(|e| e.to_string())
    }

    pub fn set_memory_pinned(&self, memory_id: &str, pinned: bool) -> Result<(), String> {
        let now = chrono::Utc::now().to_rfc3339();
        self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?.execute(
            "INSERT INTO memory_importance (memory_id, pinned, updated_at, pinned_updated_at) VALUES (?1, ?2, ?3, ?3)
             ON CONFLICT(memory_id) DO UPDATE SET pinned=excluded.pinned, updated_at=excluded.updated_at,
               pinned_updated_at=excluded.pinned_updated_at",
            params![memory_id, pinned as i64, now],
        ).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn record_memory_recall(&self, memory_ids: &[String]) -> Result<(), String> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        for memory_id in memory_ids.iter().filter(|id| !id.is_empty()) {
            let now = chrono::Utc::now().to_rfc3339();
            conn.execute(
                "INSERT INTO memory_importance (memory_id, recall_count, updated_at, recall_updated_at) VALUES (?1, 1, ?2, ?2)
                 ON CONFLICT(memory_id) DO UPDATE SET recall_count=recall_count + 1, updated_at=excluded.updated_at,
                   recall_updated_at=excluded.recall_updated_at",
                params![memory_id, now],
            ).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Best-effort recall telemetry for MCP child processes.  The desktop app
    /// can briefly hold the SQLite writer while persisting a Hook; never make
    /// an Agent wait behind that write just to increment a quality metric.
    pub fn try_record_memory_recall(&self, memory_ids: &[String]) -> Result<(), String> {
        let conn = self
            .conn
            .try_lock()
            .map_err(|_| "recall counter writer is busy".to_string())?;
        conn.busy_timeout(std::time::Duration::from_millis(50))
            .map_err(|e| e.to_string())?;
        let result = (|| {
            for memory_id in memory_ids.iter().filter(|id| !id.is_empty()) {
                let now = chrono::Utc::now().to_rfc3339();
                conn.execute(
                    "INSERT INTO memory_importance (memory_id, recall_count, updated_at, recall_updated_at) VALUES (?1, 1, ?2, ?2)
                     ON CONFLICT(memory_id) DO UPDATE SET recall_count=recall_count + 1, updated_at=excluded.updated_at,
                       recall_updated_at=excluded.recall_updated_at",
                    params![memory_id, now],
                ).map_err(|e| e.to_string())?;
            }
            Ok(())
        })();
        let _ = conn.busy_timeout(std::time::Duration::from_secs(5));
        result
    }

    pub fn importance_evidence(
        &self,
        candidates: &[MemoryImportanceCandidate],
    ) -> Result<HashMap<String, MemoryImportanceEvidence>, String> {
        if candidates.is_empty() {
            return Ok(HashMap::new());
        }
        let conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        let mut statement = conn
            .prepare(
                "SELECT source, session_id, conversation_text FROM agent_events
              WHERE conversation_state = 'full' AND conversation_text IS NOT NULL
              ORDER BY id DESC LIMIT 500",
            )
            .map_err(|e| e.to_string())?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        // Database ownership ends with the snapshot, not with the CPU scan.
        drop(statement);
        drop(conn);
        let rows: Vec<_> = rows.into_iter()
            .map(|(source, session_id, conversation)| (source, session_id, conversation.to_lowercase())).collect();
        let mut matches: HashMap<
            String,
            (
                std::collections::HashSet<String>,
                std::collections::HashSet<String>,
            ),
        > = HashMap::new();
        for candidate in candidates {
            let terms = keyword_terms(&candidate.content);
            if terms.len() < 2 {
                continue;
            }
            for (source, session_id, conversation) in &rows {
                let required = if terms.len() >= 8 { 3 } else { 2 };
                let hit_count = terms.iter().filter(|term| conversation.contains(term.as_str()))
                    .take(required).count();
                if hit_count == required {
                    let entry = matches.entry(candidate.memory_id.clone()).or_default();
                    entry.0.insert(format!("{source}:{session_id}"));
                    entry.1.insert(source.clone());
                }
            }
        }
        // A merged sentence may no longer appear verbatim in any transcript.
        // Preserve independent source support from the refinement provenance.
        for (id, (sessions, agents)) in self.refinement_support(
            &candidates.iter().map(|candidate| candidate.memory_id.clone()).collect::<Vec<_>>(),
        )? {
            let entry = matches.entry(id).or_default();
            entry.0.extend(sessions);
            entry.1.extend(agents);
        }
        Ok(matches
            .into_iter()
            .map(|(memory_id, (sessions, agents))| {
                (
                    memory_id,
                    MemoryImportanceEvidence {
                        supporting_sessions: sessions.len() as i64,
                        supporting_agents: agents.len() as i64,
                    },
                )
            })
            .collect())
    }

    fn summary(&self) -> Result<TelemetrySummary, String> {
        self.with_usage_connection(|conn| {
        self.prepare_usage_query_feed(conn)?;
        conn.query_row(
                // Totals come from the same detail-first feed as the usage
                // dashboard, so the Memory Center panel and the analytics
                // page can never show different numbers for one ledger.
                &format!("{}, sessions AS (
                   SELECT source, session_id FROM session_latest_events WHERE session_id != 'unknown'
                   UNION
                   SELECT source, session_id FROM session_token_usage
                 ), usage AS (
                   SELECT source, session_id, input_tokens, output_tokens, cached_tokens, origin, refreshed_at
                     FROM session_token_usage
                 ), feed_totals AS (
                   SELECT COALESCE(SUM(input_tokens), 0) AS input_tokens,
                          COALESCE(SUM(output_tokens), 0) AS output_tokens,
                          COALESCE(SUM(cached_tokens), 0) AS cached_tokens
                     FROM usage_feed
                 )
                 SELECT
                   (SELECT total_events FROM event_counts WHERE singleton = 1),
                   (SELECT COUNT(*) FROM sessions),
                   (SELECT input_tokens FROM feed_totals),
                   (SELECT output_tokens FROM feed_totals),
                   (SELECT cached_tokens FROM feed_totals),
                   COUNT(usage.session_id),
                   COALESCE(SUM(CASE WHEN usage.origin LIKE 'estimated%' THEN 1 ELSE 0 END), 0),
                   (SELECT MAX(refreshed_at) FROM session_token_usage)
                 FROM sessions
                 LEFT JOIN usage ON usage.source = sessions.source AND usage.session_id = sessions.session_id", cloud_usage::QUERY_FEED),
                [],
                |row| {
                    let input: i64 = row.get(2)?;
                    let output: i64 = row.get(3)?;
                    let cached: i64 = row.get(4)?;
                    let usage_sessions: i64 = row.get(5)?;
                    let sessions: i64 = row.get(1)?;
                    let estimated_sessions: i64 = row.get(6)?;
                    Ok(TelemetrySummary {
                        events: row.get(0)?,
                        sessions,
                        input_tokens: input,
                        output_tokens: output,
                        cached_tokens: cached,
                        // Cache reads are a subset of the input for Codex and
                        // are shown separately. Adding them again inflated the
                        // old "total" counter.
                        total_tokens: input + output,
                        reported_events: usage_sessions - estimated_sessions,
                        estimated_events: estimated_sessions,
                        usage_sessions,
                        unavailable_usage_sessions: (sessions - usage_sessions).max(0),
                        usage_refreshed_at: row.get(7)?,
                    })
                },
            )
            .map_err(|e| e.to_string())
        })
    }

    pub(crate) fn live_status_summary(&self) -> Result<TelemetryLiveStatus, String> {
        self.live_status()
    }

    fn live_status(&self) -> Result<TelemetryLiveStatus, String> {
        let recent_cutoff = (chrono::Utc::now() - chrono::Duration::minutes(5)).to_rfc3339();
        let now = chrono::Utc::now().to_rfc3339();
        self.with_read_connection(|conn| {
            let tx = conn.transaction().map_err(|error| error.to_string())?;
            let status = projections::live_status(&tx, &recent_cutoff, &now)?;
            tx.commit().map_err(|error| error.to_string())?;
            Ok(status)
        })
    }

    fn recent_events(&self, limit: u32) -> Result<Vec<TelemetryEvent>, String> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        let mut statement = conn
            .prepare(
                "SELECT id, source, session_id, event_type, occurred_at, token_source, input_tokens, output_tokens, cached_tokens,
                        conversation_state, conversation_message_count, conversation_text, l1_state
                   FROM agent_events ORDER BY id DESC LIMIT ?1",
            )
            .map_err(|e| e.to_string())?;
        let rows = statement
            .query_map([limit.min(200)], |row| {
                Ok(TelemetryEvent {
                    id: row.get(0)?,
                    source: row.get(1)?,
                    session_id: row.get(2)?,
                    event_type: row.get(3)?,
                    occurred_at: row.get(4)?,
                    token_source: row.get(5)?,
                    input_tokens: row.get(6)?,
                    output_tokens: row.get(7)?,
                    cached_tokens: row.get(8)?,
                    conversation_state: row.get(9)?,
                    conversation_message_count: row.get(10)?,
                    conversation_text: row.get(11)?,
                    l1_state: row.get(12)?,
                })
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())
    }

    /// Usage dashboard feed. Native response rows are preferred; sessions
    /// without request-level provider counters are exposed as one explicit
    /// session-total fallback instead of zero-valued Hook rows.
    fn usage_records(&self, limit: u32) -> Result<Vec<TelemetryUsageRecord>, String> {
        self.with_usage_connection(|conn| {
        self.prepare_usage_query_feed(conn)?;
        let mut statement = conn.prepare(&format!(
            "{} SELECT record_id, source, session_id, occurred_at, model, record_kind,
                    input_tokens, output_tokens, cached_tokens, origin, decode_ms, turn_timing_json
               FROM usage_feed WHERE day_only IS NULL
              ORDER BY occurred_at DESC, record_id LIMIT ?1", cloud_usage::QUERY_FEED,
        )).map_err(|e| e.to_string())?;
        let rows = statement
            .query_map([limit.clamp(1, 1000)], cloud_usage::read_usage_record)
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())
        })
    }
}

fn mark_cloud_sync_dirty_tx(tx: &Transaction, layer: &str, now: &str) {
    let _ = tx.execute(
        "INSERT INTO cloud_sync_meta (object_key, revision, content_hash, sync_state, updated_at)
         VALUES (?1, 0, NULL, 'dirty', ?2)
         ON CONFLICT(object_key) DO UPDATE SET sync_state = 'dirty', updated_at = ?2",
        params![format!("{layer}:published"), now],
    );
}

fn upsert_estimated_conversation_usage(
    conn: &Connection, source: &str, session_id: &str, usage: &TranscriptUsage,
) -> Result<(), String> {
    conn.execute(
        "INSERT INTO session_token_usage (source, session_id, input_tokens, output_tokens, cached_tokens, origin, refreshed_at)
         VALUES (?1, ?2, ?3, ?4, 0, 'estimated_ledger', ?5)
         ON CONFLICT(source, session_id) DO UPDATE SET
           input_tokens=excluded.input_tokens, output_tokens=excluded.output_tokens,
           cached_tokens=0, origin=excluded.origin, refreshed_at=excluded.refreshed_at
         WHERE session_token_usage.origin LIKE 'estimated%'",
        params![source, session_id, usage.input_tokens, usage.output_tokens, chrono::Utc::now().to_rfc3339()],
    ).map_err(|error| error.to_string())?;
    Ok(())
}

fn format_conversation(messages: &[(String, String)]) -> String {
    const MAX_CONVERSATION_CHARS: usize = 48_000;
    let text = messages
        .iter()
        .filter(|(role, _)| matches!(role.as_str(), "user" | "assistant"))
        .filter_map(|(role, content)| {
            // L0 清洗：先剥离宿主注入的上下文包裹（system-reminder/meta 等），
            // 再按角色剔除助手思考块；两个角色都只保留人说的话和 Agent 的回复。
            let cleaned = strip_injected_context(content);
            let content = if role == "assistant" {
                strip_thinking_blocks(&cleaned).trim().to_string()
            } else {
                cleaned.trim().to_string()
            };
            (!content.is_empty()).then(|| {
                format!(
                    "[{}]\n{}",
                    if role == "user" { "用户" } else { "助手" },
                    content
                )
            })
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    if text.chars().count() <= MAX_CONVERSATION_CHARS {
        text
    } else {
        format!(
            "{}\n\n[对话过长，已截断]",
            text.chars()
                .take(MAX_CONVERSATION_CHARS)
                .collect::<String>()
        )
    }
}

/// 宿主环境注入的上下文包裹（Kimi 的 `<meta/>`、各 Agent 的
/// `<system-reminder>` / `<agent-context>` 等）是 harness 对模型说的话，
/// 不是用户对 Agent 说的话，一律不得进入 L0。只剥离成对闭合或自闭合的
/// 完整块；未闭合的标签保留原文，避免误删用户刻意引用的内容。
///
/// pub(crate)：转录读取器在计算内容指纹前就要应用同一规则，否则
/// 「指纹未变」的旧行永远不会被新清洗规则重录。
pub(crate) fn strip_injected_context(text: &str) -> String {
    const PAIRED_TAGS: [&str; 7] = [
        "system-reminder",
        "agent-context",
        "user_info",
        "identity_context",
        "environment_context",
        "relevant_memory_details",
        "relevant_memories",
    ];
    let mut cleaned = text.to_string();
    // 自闭合 <meta ... /> 注入。
    while let Some(start) = cleaned.find("<meta") {
        let boundary = cleaned[start + 5..].chars().next();
        if !matches!(boundary, Some(' ' | '\t' | '\n' | '\r' | '/')) {
            break;
        }
        let Some(end) = cleaned[start..].find("/>") else {
            break;
        };
        cleaned.replace_range(start..start + end + 2, "");
    }
    for tag in PAIRED_TAGS {
        let open = format!("<{tag}");
        let close = format!("</{tag}>");
        while let Some(start) = cleaned.find(&open) {
            let boundary = cleaned[start + open.len()..].chars().next();
            if !matches!(boundary, Some(' ' | '\t' | '\n' | '\r' | '>' | '/')) {
                break;
            }
            let Some(end) = cleaned[start..].find(&close) else {
                break;
            };
            cleaned.replace_range(start..start + end + close.len(), "");
        }
    }
    // 折叠剥离后残留的连续空行。
    let mut out = String::with_capacity(cleaned.len());
    let mut blank_lines = 0u32;
    for line in cleaned.lines() {
        if line.trim().is_empty() {
            blank_lines += 1;
            if blank_lines > 1 {
                continue;
            }
        } else {
            blank_lines = 0;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(line);
    }
    out.trim().to_string()
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    format!(
        "{}\n[内容已截断]",
        text.chars().take(max_chars).collect::<String>()
    )
}

/// Escape LIKE wildcards in a prefilter term; '%'/'_'/'\\' can legitimately
/// appear in latin terms ('_' survives the keyword_terms filter).
fn like_escape(term: &str) -> String {
    term.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

fn keyword_terms(query: &str) -> Vec<String> {
    let lower = query.to_lowercase();
    let mut terms = Vec::new();
    let mut latin = String::new();
    let mut cjk = Vec::new();
    for character in lower.chars() {
        if character.is_ascii_alphanumeric() || character == '_' || character == '-' {
            latin.push(character);
            continue;
        }
        if latin.len() >= 2 {
            terms.push(std::mem::take(&mut latin));
        } else {
            latin.clear();
        }
        if ('\u{4e00}'..='\u{9fff}').contains(&character) {
            cjk.push(character);
        }
    }
    if latin.len() >= 2 {
        terms.push(latin);
    }
    for pair in cjk.windows(2) {
        terms.push(pair.iter().collect());
    }
    terms.sort();
    terms.dedup();
    terms
}

/// Reuse query normalization and aliases across the bounded candidate set.
fn keyword_score_prepared(text: &str, normalized_query: &str, terms: &[String], aliases: &[String]) -> f64 {
    let haystack = text.to_lowercase();
    let matches = terms.iter().filter(|term| haystack.contains(term.as_str())).count();
    let coverage = if terms.is_empty() { 0.0 } else { matches as f64 / terms.len() as f64 };
    let exact_bonus = haystack.contains(normalized_query).then_some(0.35).unwrap_or(0.0);
    // Keep phrase matches dominant, with the same bounded offline alias boost.
    let alias_matches = aliases.iter().filter(|term| haystack.contains(term.as_str())).count();
    let alias_score = if aliases.is_empty() { 0.0 } else { alias_matches as f64 / aliases.len() as f64 * 0.42 };
    if matches == 0 && alias_matches == 0 { return 0.0; }
    coverage + exact_bonus + alias_score
}

/// Small, transparent local equivalence set for the vocabulary users actually
/// use in HiveDock. It is deliberately not a remote embedding service:
/// all matching happens against the SQLite ledger and never leaves the device.
fn local_search_aliases(query: &str) -> Vec<String> {
    let normalized = query.to_lowercase();
    let groups: [(&[&str], &[&str]); 7] = [
        (
            &["记忆", "memory", "上下文"],
            &["长期记忆", "共享记忆", "会话要点", "上下文"],
        ),
        (
            &["偏好", "约束", "习惯", "profile"],
            &["用户偏好", "长期偏好", "约束", "用户习惯"],
        ),
        (
            &["skill", "技能", "skill库"],
            &["共享 skill", "技能库", "skill library", "已发布 skill"],
        ),
        (
            &["mcp", "共享记忆", "注入"],
            &["模型上下文协议", "共享记忆", "recall_memory", "agent 注入"],
        ),
        (
            &["hook", "监听", "会话", "对话"],
            &["hook", "完整对话", "会话记录", "自动沉淀"],
        ),
        (
            &["token", "用量", "消耗"],
            &["token", "输入", "输出", "用量统计"],
        ),
        (&["检索", "搜索", "查找"], &["检索", "搜索", "召回", "匹配"]),
    ];
    let mut aliases = groups
        .into_iter()
        .filter(|(triggers, _)| {
            triggers
                .iter()
                .any(|trigger| normalized.contains(&trigger.to_lowercase()))
        })
        .flat_map(|(_, aliases)| aliases.iter().map(|alias| alias.to_lowercase()))
        .filter(|alias| !normalized.contains(alias))
        .collect::<Vec<_>>();
    aliases.sort();
    aliases.dedup();
    aliases
}

/// Persist every parseable external timestamp in one sortable UTC format.
/// The UI deliberately renders this instant in the user's local time zone;
/// raw `+00:00` values are never shown as if they were local wall-clock time.
fn canonical_timestamp(value: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(value)
        .map(|time| {
            time.with_timezone(&chrono::Utc)
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
        })
        .unwrap_or_else(|_| chrono::Utc::now().to_rfc3339())
}

/// Returns (provenance, input, output, cached).  Only values supplied by an
/// adapter are labelled reported; absent values remain unavailable rather than
/// being presented as a misleading estimate.
fn extract_usage(payload: &Value) -> (&'static str, i64, i64, i64) {
    let usage = payload.get("usage").unwrap_or(payload);
    let input = get_i64(usage, &["input_tokens", "prompt_tokens"]);
    let output = get_i64(usage, &["output_tokens", "completion_tokens"]);
    let cached = get_i64(usage, &["cached_tokens", "cache_read_input_tokens"]);
    if input.is_some() || output.is_some() || cached.is_some() {
        (
            "reported",
            input.unwrap_or(0),
            output.unwrap_or(0),
            cached.unwrap_or(0),
        )
    } else {
        ("unavailable", 0, 0, 0)
    }
}

/// Hash relay identifiers so client-supplied keys and connection ids are not
/// persisted. A call key is `session-id:sequence`; its session portion is
/// hashed separately to group observations without exposing a raw id.
#[tauri::command]
pub async fn telemetry_summary(
    state: tauri::State<'_, TelemetryStore>,
) -> Result<TelemetrySummary, String> {
    let store = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || store.summary())
        .await.map_err(|error| error.to_string())?
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct LocalLedgerScanResult {
    pub conversations_imported: u32,
    pub usage_updated: i64,
}

static LOCAL_LEDGER_SCAN_RUNNING: AtomicBool = AtomicBool::new(false);
static LOCAL_LEDGER_SCAN_RERUN: AtomicBool = AtomicBool::new(false);

struct LocalScanGuard;

impl Drop for LocalScanGuard {
    fn drop(&mut self) {
        LOCAL_LEDGER_SCAN_RUNNING.store(false, Ordering::Release);
    }
}

pub(crate) fn scan_local_ledger_once(store: &TelemetryStore) -> Result<LocalLedgerScanResult, String> {
    let conversations_imported = crate::memory_ingest::backfill_conversations_with_store(store, true)?;
    let mut usage_updated = 0i64;
    if store.reconcile_transcript_usage(true, &mut usage_updated).is_err() {
        eprintln!("[usage] local ledger scan failed after {usage_updated} committed sessions");
    }
    let _ = store.recalculate_costs(false);
    Ok(LocalLedgerScanResult {
        conversations_imported,
        usage_updated,
    })
}

/// Trigger an immediate, coalesced background scan of local Agent transcripts
/// into the conversation ledger and Token usage projections.
pub(crate) fn trigger_local_ledger_scan(app: tauri::AppHandle) {
    if LOCAL_LEDGER_SCAN_RUNNING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        LOCAL_LEDGER_SCAN_RERUN.store(true, Ordering::Release);
        return;
    }
    tauri::async_runtime::spawn(async move {
        let _guard = LocalScanGuard;
        loop {
            LOCAL_LEDGER_SCAN_RERUN.store(false, Ordering::Release);
            let Some(store) = shared_store() else {
                break;
            };
            let handle = app.clone();
            let store_conv = store.clone();
            let _ = tauri::async_runtime::spawn_blocking(move || {
                if let Err(error) = crate::memory_ingest::backfill_conversations_with_store(&store_conv, true) {
                    eprintln!("[memory-ingest] immediate local ledger scan failed: {error}");
                }
            })
            .await;
            let _ = handle.emit("telemetry-updated", ());

            let _ = tauri::async_runtime::spawn_blocking(move || {
                let mut usage = 0i64;
                if store.reconcile_transcript_usage(true, &mut usage).is_err() {
                    eprintln!("[usage] immediate local ledger scan failed after {usage} committed sessions");
                }
                let _ = store.recalculate_costs(false);
            })
            .await;
            let _ = handle.emit("telemetry-updated", ());
            let _ = handle.emit("memory-vault-updated", ());

            if !LOCAL_LEDGER_SCAN_RERUN.swap(false, Ordering::AcqRel) {
                break;
            }
        }
    });
}

#[tauri::command]
pub async fn telemetry_scan_local_ledger(
    app: tauri::AppHandle,
    state: tauri::State<'_, TelemetryStore>,
) -> Result<LocalLedgerScanResult, String> {
    let store = state.inner().clone();
    let result = tauri::async_runtime::spawn_blocking(move || scan_local_ledger_once(&store))
        .await
        .map_err(|error| error.to_string())?;
    let _ = app.emit("telemetry-updated", ());
    let _ = app.emit("memory-vault-updated", ());
    result
}

#[tauri::command]
pub async fn telemetry_refresh_usage(
    app: tauri::AppHandle,
    state: tauri::State<'_, TelemetryStore>,
) -> Result<TelemetryUsageRefresh, String> {
    let store = state.inner().clone();
    let result = tauri::async_runtime::spawn_blocking(move || store.refresh_transcript_usage_with_inventory(true))
        .await.map_err(|error| error.to_string())?;
    // Notify open dashboards even when the scan reports failures: the
    // ledger may still have been partially refreshed.
    let _ = app.emit("telemetry-updated", ());
    result
}

/// 常开应用的用量采集：周期性重扫转录（metadata walk 很轻，仅变化文件
/// 会重新解析）。启动时 lib.rs 已同步跑过一次，这里首次延迟一个周期，
/// 之后每当有会话更新就广播 telemetry-updated，让已打开的使用统计页
/// 自动补上新数据，而不需要用户手动点「重新扫描」。
pub fn start_usage_refresh_scheduler(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        // Start the interval after the startup scan finishes, including its
        // failure path, so a slow first scan cannot overlap this scheduler.
        crate::startup::wait_for_initial_usage_ready().await;
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(90)).await;
            let Some(store) = shared_store() else {
                continue;
            };
            let handle = app.clone();
            let refreshed = tauri::async_runtime::spawn_blocking(move || {
                // Both consumers reuse the same incremental metadata inventory;
                // non-Hook agents also continue staging conversations while open.
                let conversations = crate::memory_ingest::backfill_conversations_impl()
                    .unwrap_or_else(|error| {
                        eprintln!("[memory-ingest] background transcript refresh failed: {error}");
                        0
                    });
                let mut usage = 0;
                if store.reconcile_transcript_usage(false, &mut usage).is_err() {
                    eprintln!("[usage] background refresh failed after {usage} committed sessions");
                }
                // 定价回填断点续跑：全部完成后是零成本空查询。
                let _ = store.recalculate_costs(false);
                usage + i64::from(conversations)
            })
            .await
            .unwrap_or(0);
            if refreshed > 0 {
                let _ = handle.emit("telemetry-updated", ());
            }
        }
    });
}

#[tauri::command]
pub async fn telemetry_live_status(
    state: tauri::State<'_, TelemetryStore>,
) -> Result<TelemetryLiveStatus, String> {
    let store = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || store.live_status())
        .await.map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn telemetry_recent_events(
    state: tauri::State<'_, TelemetryStore>,
    limit: Option<u32>,
) -> Result<Vec<TelemetryEvent>, String> {
    state.recent_events(limit.unwrap_or(50))
}

#[tauri::command]
pub async fn telemetry_usage_records(
    state: tauri::State<'_, TelemetryStore>,
    limit: Option<u32>,
) -> Result<Vec<TelemetryUsageRecord>, String> {
    let store = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || store.usage_records(limit.unwrap_or(200)))
        .await.map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn telemetry_usage_analytics(
    state: tauri::State<'_, TelemetryStore>,
    start_at: Option<String>,
    end_at: Option<String>,
    source: Option<String>,
    model: Option<String>,
    bucket: Option<String>,
    record_limit: Option<u32>,
) -> Result<TelemetryUsageAnalytics, String> {
    let store = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || store.usage_analytics(
        start_at.as_deref(),
        end_at.as_deref(),
        source.as_deref().filter(|value| !value.trim().is_empty() && *value != "all"),
        model.as_deref().map(str::trim).filter(|value| !value.is_empty()),
        bucket.as_deref().unwrap_or("day"),
        record_limit.unwrap_or(500),
    )).await.map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn telemetry_usage_calendar(
    state: tauri::State<'_, TelemetryStore>,
    start_at: Option<String>,
    end_at: Option<String>,
    source: Option<String>,
    model: Option<String>,
) -> Result<Vec<TelemetryUsageBucket>, String> {
    let store = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || store.usage_calendar(
        start_at.as_deref(), end_at.as_deref(),
        source.as_deref().filter(|value| !value.trim().is_empty() && *value != "all"),
        model.as_deref().map(str::trim).filter(|value| !value.is_empty()),
    )).await.map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn memory_mcp_access_logs(
    state: tauri::State<'_, TelemetryStore>,
    limit: Option<u32>,
    kind: Option<String>,
) -> Result<Vec<McpAccessLog>, String> {
    let store = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || store.memory_activity_logs(limit.unwrap_or(30), kind.as_deref()))
        .await.map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn telemetry_refresh_mcp_calls(
    app: tauri::AppHandle,
    state: tauri::State<'_, TelemetryStore>,
) -> Result<McpCallRefresh, String> {
    let store = state.inner().clone();
    let result = tauri::async_runtime::spawn_blocking(move || store.refresh_mcp_calls())
        .await.map_err(|error| error.to_string())?;
    let _ = app.emit("telemetry-updated", ());
    result
}

#[tauri::command]
pub async fn telemetry_mcp_dashboard(state: tauri::State<'_, TelemetryStore>) -> Result<McpDashboardStats, String> {
    let store = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || store.mcp_dashboard_stats())
        .await.map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn telemetry_mcp_stats(
    state: tauri::State<'_, TelemetryStore>,
    start_at: Option<String>,
    end_at: Option<String>,
    source: Option<String>,
    server: Option<String>,
    tool: Option<String>,
    recent_limit: Option<u32>,
) -> Result<McpCallStats, String> {
    let store = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        store.mcp_call_stats(start_at.as_deref(), end_at.as_deref(), source.as_deref(), server.as_deref(), tool.as_deref(), recent_limit.unwrap_or(50))
    }).await.map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn telemetry_mcp_failed_calls(
    state: tauri::State<'_, TelemetryStore>,
    offset: Option<u32>,
    limit: Option<u32>,
    server: Option<String>,
    origin: Option<String>,
    tool: Option<String>,
    start_at: Option<String>,
    end_at: Option<String>,
    snapshot_id: Option<i64>,
    before_at: Option<String>,
    before_id: Option<i64>,
) -> Result<McpFailedCallPage, String> {
    let store = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        store.mcp_failed_calls_scoped(offset.unwrap_or(0), limit.unwrap_or(25), server.as_deref(), origin.as_deref(),
            tool.as_deref(), start_at.as_deref(), end_at.as_deref(), snapshot_id, before_at.as_deref(), before_id)
    }).await.map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn memory_injection_stats(
    state: tauri::State<'_, TelemetryStore>,
    days: Option<u32>,
) -> Result<Vec<MemoryInjectionStats>, String> {
    let store = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || store.memory_injection_stats(days.unwrap_or(30)))
        .await.map_err(|error| error.to_string())?
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod local_ledger_scan_tests {
    use super::*;

    #[test]
    fn scan_local_ledger_guard_resets_running_flag_and_live_status_works() {
        LOCAL_LEDGER_SCAN_RUNNING.store(true, Ordering::Release);
        {
            let _guard = LocalScanGuard;
            assert!(LOCAL_LEDGER_SCAN_RUNNING.load(Ordering::Acquire));
        }
        assert!(!LOCAL_LEDGER_SCAN_RUNNING.load(Ordering::Acquire));

        let store = TelemetryStore::in_memory();
        let summary = store.live_status_summary().unwrap();
        assert_eq!(summary.pending_memory_sessions, 0);
        let result = LocalLedgerScanResult {
            conversations_imported: 2,
            usage_updated: 3,
        };
        let json = serde_json::to_value(&result).unwrap();
        assert_eq!(json["conversations_imported"], 2);
        assert_eq!(json["usage_updated"], 3);
    }
}
