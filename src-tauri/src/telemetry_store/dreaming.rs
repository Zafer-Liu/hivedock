//! Durable persistence for Memory Dreaming runs, idle-gate activity probes,
//! and zero-LLM clean-memory checkpoints.
use super::TelemetryStore;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", default)]
pub struct DreamRunSummary {
    pub auto_merged: usize,
    pub auto_metadata: usize,
    pub auto_archived: usize,
    pub auto_rewritten: usize,
    // Opt in per run. Historical full-auto diaries may still contain human
    // proposals from before autonomous decisions were supported.
    pub auto_decisions: bool,
    pub auto_resolved: usize,
    pub auto_kept: usize,
    pub auto_deleted_l1: usize,
    pub auto_purged_l0: usize,
    pub reversible_count: usize,
    pub undo_restored_count: usize,
    pub exact_duplicates_found: usize,
    pub semantic_clusters_found: usize,
    pub session_clusters_found: usize,
    pub cold_candidates_found: usize,
    pub hot_memories_count: usize,
    pub total_clusters: usize,
    pub local_reviewed_clusters: usize,
    pub local_tracking: bool,
    pub local_reviewed_targets: usize,
    pub queue_planned: bool,
    pub queue_pages: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_wait: Option<String>,
    pub scanning_with_review: bool,
    pub review_interleaved: bool,
    pub scan_progress_at_ms: Option<i64>,
    pub missing_vectors: usize,
    pub retry_at: Option<String>,
    pub transient_streak: u32,
    pub single_retry_cluster: Option<i64>,
    pub daily_pause: Option<super::dream_budget::DailyPause>,
    pub pause_reason: Option<String>,
    pub error: Option<String>,
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct DreamRunRecord {
    pub id: String,
    pub refinement_run_id: Option<String>,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub mode: String,
    pub status: String,
    pub scanned_count: usize,
    pub skipped_clean_count: usize,
    pub clusters_reviewed: usize,
    pub llm_calls: usize,
    pub auto_applied_count: usize,
    pub pending_review_count: usize,
    pub conflicts_count: usize,
    pub l3_draft_updated: bool,
    pub summary: DreamRunSummary,
}

pub(super) fn initialize(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS memory_dream_runs (
             id TEXT PRIMARY KEY,
             refinement_run_id TEXT,
             started_at TEXT NOT NULL,
             finished_at TEXT,
             mode TEXT NOT NULL,
             status TEXT NOT NULL,
             scanned_count INTEGER NOT NULL DEFAULT 0,
             skipped_clean_count INTEGER NOT NULL DEFAULT 0,
             clusters_reviewed INTEGER NOT NULL DEFAULT 0,
             llm_calls INTEGER NOT NULL DEFAULT 0,
             auto_applied_count INTEGER NOT NULL DEFAULT 0,
             pending_review_count INTEGER NOT NULL DEFAULT 0,
             conflicts_count INTEGER NOT NULL DEFAULT 0,
             l3_draft_updated INTEGER NOT NULL DEFAULT 0,
             summary_json TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_memory_dream_runs_started
             ON memory_dream_runs(started_at DESC);
         CREATE TABLE IF NOT EXISTS memory_dream_reviews (
             memory_id TEXT PRIMARY KEY REFERENCES local_memory_items(id) ON DELETE CASCADE,
             signature TEXT NOT NULL,
             rule_version TEXT NOT NULL,
             recheck_at INTEGER
         );",
    )
    .map_err(|error| error.to_string())
}

/// Keep Dreaming progress and inputs outside the manual refinement ledger.
/// Legacy diaries retain their original IDs and are not queued for execution.
pub(super) fn migrate_independent_jobs(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS memory_dream_work (
             id TEXT PRIMARY KEY, payload TEXT NOT NULL, view_json TEXT NOT NULL, updated_at TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS memory_dream_work_inputs (
             run_id TEXT PRIMARY KEY REFERENCES memory_dream_work(id) ON DELETE CASCADE,
             payload TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS memory_dream_jobs (
             dream_id TEXT PRIMARY KEY REFERENCES memory_dream_runs(id) ON DELETE CASCADE,
             plan_json TEXT
         );
         INSERT OR IGNORE INTO memory_dream_work(id, payload, view_json, updated_at)
         SELECT r.id, CASE WHEN json_valid(r.payload) THEN json_set(r.payload, '$.dreaming', json('true')) ELSE r.payload END, r.view_json, r.updated_at
         FROM memory_refinement_runs r
         WHERE CASE WHEN json_valid(r.payload) THEN json_extract(r.payload, '$.dreaming') ELSE 0 END = 1
            OR EXISTS(SELECT 1 FROM memory_dream_runs d WHERE d.refinement_run_id = r.id);
         INSERT OR IGNORE INTO memory_dream_work_inputs(run_id, payload)
         SELECT i.run_id, i.payload FROM memory_refinement_inputs i JOIN memory_dream_work w ON w.id = i.run_id;
         DELETE FROM memory_refinement_inputs WHERE run_id IN (SELECT id FROM memory_dream_work);
         DELETE FROM memory_refinement_runs WHERE id IN (SELECT id FROM memory_dream_work);
         UPDATE memory_dream_runs SET status = 'failed' WHERE status = 'running';
         UPDATE app_settings SET value_json = json_remove(value_json, '$.backoff_until', '$.consecutive_failures')
            WHERE setting_key = 'memory_dreaming_state' AND json_valid(value_json);"
    ).map_err(|error| error.to_string())
}

/// Finished jobs no longer need a resumable plan or the full library. Keep
/// only the pending originals for signature checks; undo uses AppliedChange.
fn compact_finished_work(conn: &Connection, work_id: &str) -> Result<(), String> {
    conn.execute(
        "UPDATE memory_dream_work_inputs AS i SET payload = (
             SELECT json_object('inventory', json_group_array(json(item.value)),
                        'tasks',json('[]'), 'targets',json('[]'), 'review_version','')
               FROM json_each(i.payload, '$.inventory') item
              WHERE json_extract(item.value,'$.view.id') IN (
                   SELECT json_extract(m.value,'$.id')
                     FROM memory_dream_work w, json_each(w.view_json,'$.actions') a,
                          json_each(a.value,'$.originals') m
                    WHERE w.id=?1 AND json_extract(a.value,'$.status')='pending'))
          WHERE i.run_id=?1 AND json_valid(i.payload)
            AND EXISTS(SELECT 1 FROM memory_dream_work WHERE id=?1 AND json_valid(view_json))",
        [work_id],
    ).map_err(|error| error.to_string())?;
    Ok(())
}

pub(super) fn migrate_review_storage(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_dream_diary_work ON memory_dream_runs(refinement_run_id);
         CREATE TRIGGER IF NOT EXISTS release_dream_history AFTER DELETE ON memory_dream_runs
         WHEN OLD.refinement_run_id IS NOT NULL
         BEGIN
             DELETE FROM memory_dream_work WHERE id=OLD.refinement_run_id
               AND NOT EXISTS(SELECT 1 FROM memory_dream_runs WHERE refinement_run_id=OLD.refinement_run_id);
         END;
         DELETE FROM memory_dream_work WHERE NOT EXISTS(
             SELECT 1 FROM memory_dream_runs d WHERE d.refinement_run_id=memory_dream_work.id);
         UPDATE memory_dream_runs AS d SET (pending_review_count, conflicts_count) = (
             SELECT count(*), count(*) FILTER (WHERE json_extract(a.value,'$.kind')='conflict')
               FROM memory_dream_work w, json_each(w.view_json,'$.actions') a
              WHERE w.id=d.refinement_run_id AND json_extract(a.value,'$.status')='pending')
          WHERE EXISTS(SELECT 1 FROM memory_dream_work w WHERE w.id=d.refinement_run_id AND json_valid(w.view_json));"
    ).map_err(|error| error.to_string())?;
    conn.execute(&format!("DELETE FROM memory_dream_jobs WHERE dream_id IN
        (SELECT id FROM memory_dream_runs WHERE status NOT IN ({OPEN_JOB_STATUSES}))"), [])
        .map_err(|error| error.to_string())?;
    let ids = {
        let mut stmt = conn.prepare("SELECT id FROM memory_dream_work w WHERE NOT EXISTS(
            SELECT 1 FROM memory_dream_runs d JOIN memory_dream_jobs j ON j.dream_id=d.id
             WHERE d.refinement_run_id=w.id)").map_err(|error| error.to_string())?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0)).map_err(|error| error.to_string())?;
        rows.collect::<Result<Vec<_>, _>>().map_err(|error| error.to_string())?
    };
    for id in ids { compact_finished_work(conn, &id)?; }
    Ok(())
}

fn finish_job_on(conn: &Connection, id: &str) -> Result<(), String> {
    let removed = conn.execute("DELETE FROM memory_dream_jobs WHERE dream_id=?1", [id])
        .map_err(|error| error.to_string())?;
    if removed != 0 {
        let work: Option<String> = conn.query_row("SELECT refinement_run_id FROM memory_dream_runs WHERE id=?1",
            [id], |row| row.get(0)).map_err(|error| error.to_string())?;
        if let Some(work) = work {
            super::refinement::close_automatic_work(conn, &work)?;
            compact_finished_work(conn, &work)?;
        }
    }
    Ok(())
}

fn table_exists(conn: &Connection) -> bool {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='memory_dream_runs')",
        [],
        |row| row.get::<_, bool>(0),
    )
    .unwrap_or(false)
}

pub(super) fn run_on(conn: &Connection, id: &str) -> Result<Option<DreamRunRecord>, String> {
    if !table_exists(conn) {
        return Ok(None);
    }
    conn.query_row(
        "SELECT id, refinement_run_id, started_at, finished_at, mode, status,
                scanned_count, skipped_clean_count, clusters_reviewed, llm_calls,
                auto_applied_count, pending_review_count, conflicts_count,
                l3_draft_updated, summary_json
         FROM memory_dream_runs WHERE id = ?1",
        [id],
        row_to_record,
    )
    .optional()
    .map_err(|error| error.to_string())
}

fn row_to_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<DreamRunRecord> {
    let summary_json: String = row.get(14)?;
    let summary: DreamRunSummary = serde_json::from_str(&summary_json).unwrap_or_default();
    Ok(DreamRunRecord {
        id: row.get(0)?,
        refinement_run_id: row.get(1)?,
        started_at: row.get(2)?,
        finished_at: row.get(3)?,
        mode: row.get(4)?,
        status: row.get(5)?,
        scanned_count: row.get::<_, i64>(6)?.max(0) as usize,
        skipped_clean_count: row.get::<_, i64>(7)?.max(0) as usize,
        clusters_reviewed: row.get::<_, i64>(8)?.max(0) as usize,
        llm_calls: row.get::<_, i64>(9)?.max(0) as usize,
        auto_applied_count: row.get::<_, i64>(10)?.max(0) as usize,
        pending_review_count: row.get::<_, i64>(11)?.max(0) as usize,
        conflicts_count: row.get::<_, i64>(12)?.max(0) as usize,
        l3_draft_updated: row.get::<_, i64>(13)? != 0,
        summary,
    })
}

pub(super) fn reviewed_on(
    conn: &Connection, id: &str, signature: &str, version: &str, now: i64,
) -> Result<bool, String> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM memory_dream_reviews
         WHERE memory_id = ?1 AND signature = ?2 AND rule_version = ?3
           AND (recheck_at IS NULL OR recheck_at > ?4))",
        params![id, signature, version, now], |row| row.get(0),
    ).map_err(|error| error.to_string())
}

pub(super) fn record_review(
    conn: &Connection, id: &str, signature: &str, version: &str, recheck_at: Option<i64>,
) -> Result<usize, String> {
    conn.execute(
        "INSERT OR REPLACE INTO memory_dream_reviews(memory_id, signature, rule_version, recheck_at)
         SELECT ?1, ?2, ?3, ?4 WHERE EXISTS(SELECT 1 FROM local_memory_items WHERE id = ?1)",
        params![id, signature, version, recheck_at],
    ).map_err(|error| error.to_string())
}

/// Full-auto duplicate cleanup runs inside the same transaction as the merge.
pub(super) fn purge_duplicate_sources(conn: &Connection, change: &crate::memory_refinement::AppliedChange) -> Result<super::conversation_purge::PurgeStats, String> {
    if change.before.len() < 2 { return Ok(Default::default()); }
    let mut purge_keys = HashSet::<String>::new();
    let primary_key = change.before[0].view.source_event_key.as_str();
    let keeper_ids: Vec<&str> = change.after.iter().map(|s| s.view.id.as_str()).collect();
    for redundant in &change.before[1..] {
        // Detach redundant source provenance from the kept refined L1 so
        // `purge_unreferenced_stats` can clean L0 if nothing else uses it.
        for keeper_id in &keeper_ids {
            conn.execute(
                "DELETE FROM memory_refinement_provenance WHERE memory_id = ?1 AND source_id = ?2",
                params![keeper_id, redundant.view.id],
            )
            .map_err(|error| error.to_string())?;
            for prov in &redundant.provenance {
                if let Some(src_id) = prov.get("source_id").and_then(|v| v.as_str()) {
                    if src_id != change.before[0].view.id {
                        conn.execute(
                            "DELETE FROM memory_refinement_provenance WHERE memory_id = ?1 AND source_id = ?2",
                            params![keeper_id, src_id],
                        )
                        .map_err(|error| error.to_string())?;
                    }
                }
            }
        }
        let payloads: Vec<String> = redundant
            .provenance
            .iter()
            .filter_map(|row| row.get("payload").and_then(|v| v.as_str()).map(str::to_string))
            .collect();
        for key in crate::memory_evidence::source::source_keys(
            &redundant.view.source_event_key,
            &payloads,
        )? {
            if !key.is_empty() && key != primary_key {
                purge_keys.insert(key);
            }
        }
    }
    super::conversation_purge::purge_unreferenced_stats(conn, &purge_keys)
}

const OPEN_JOB_STATUSES: &str = "'running','paused_budget','paused_daily','yielded_busy','retry_wait','paused_provider','paused_user','failed'";

fn pending_job_on(conn: &Connection) -> Result<Option<DreamRunRecord>, String> {
    conn.query_row(&format!("SELECT id, refinement_run_id, started_at, finished_at, mode, status,
        scanned_count, skipped_clean_count, clusters_reviewed, llm_calls, auto_applied_count, pending_review_count,
        conflicts_count, l3_draft_updated, summary_json FROM memory_dream_runs d
        JOIN memory_dream_jobs j ON j.dream_id = d.id
        WHERE d.status IN ({OPEN_JOB_STATUSES}) ORDER BY d.started_at, d.id LIMIT 1"), [], row_to_record)
        .optional().map_err(|error| error.to_string())
}

pub(super) fn autonomous_on(conn: &Connection, work: &str) -> Result<bool, String> {
    conn.query_row("SELECT EXISTS(SELECT 1 FROM memory_dream_runs WHERE refinement_run_id=?1
        AND mode='full_auto' AND json_extract(summary_json,'$.auto_decisions')=1)", [work], |r| r.get(0))
        .map_err(|e| e.to_string())
}

/// Called only inside the transaction which publishes or changes the work.
/// Worker snapshots must never overwrite these counters once a diary exists.
pub(super) fn update_review_counts_on(conn: &Connection, view: &crate::memory_refinement::RefinementRun) -> Result<(), String> {
    let pending = view.actions.iter().filter(|action| action.status == "pending").count();
    let conflicts = view.actions.iter().filter(|action| action.status == "pending" && action.kind == "conflict").count();
    // An in-flight full-auto proposal belongs to the worker's checkpoint,
    // not the human inbox. Keep the conflict index until a decision is saved.
    conn.execute("UPDATE memory_dream_runs SET pending_review_count=?2, conflicts_count=?3
        WHERE refinement_run_id=?1 AND NOT (mode='full_auto' AND coalesce(json_extract(summary_json,'$.auto_decisions'),0)=1)",
        params![view.id, pending as i64, conflicts as i64]).map_err(|e| e.to_string())?;
    Ok(())
}

pub(super) fn save_record_on(conn: &Connection, record: &DreamRunRecord) -> Result<(), String> {
    let summary_json = serde_json::to_string(&record.summary).map_err(|e| e.to_string())?;
    let autonomous = record.mode == "full_auto" && record.summary.auto_decisions;
    conn.execute(
        "INSERT INTO memory_dream_runs (
             id, refinement_run_id, started_at, finished_at, mode, status,
             scanned_count, skipped_clean_count, clusters_reviewed, llm_calls,
             auto_applied_count, pending_review_count, conflicts_count,
             l3_draft_updated, summary_json
         ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)
         ON CONFLICT(id) DO UPDATE SET
             refinement_run_id = excluded.refinement_run_id,
             finished_at = excluded.finished_at,
             mode = excluded.mode,
             status = CASE WHEN excluded.status<>'completed' AND EXISTS (
                 SELECT 1 FROM memory_dream_jobs WHERE dream_id=excluded.id AND pause_requested=1)
                 THEN 'paused_user' ELSE excluded.status END,
             scanned_count = excluded.scanned_count,
             skipped_clean_count = excluded.skipped_clean_count,
             clusters_reviewed = excluded.clusters_reviewed,
             llm_calls = max(memory_dream_runs.llm_calls, excluded.llm_calls),
             auto_applied_count = excluded.auto_applied_count,
             pending_review_count = CASE WHEN ?17 THEN 0 ELSE memory_dream_runs.pending_review_count END,
             conflicts_count = CASE WHEN ?17 THEN 0 ELSE memory_dream_runs.conflicts_count END,
             l3_draft_updated = excluded.l3_draft_updated,
             summary_json = CASE WHEN excluded.status<>'completed' AND EXISTS (
                 SELECT 1 FROM memory_dream_jobs WHERE dream_id=excluded.id AND pause_requested=1)
                 THEN json_set(excluded.summary_json,'$.pause_reason',?16) ELSE excluded.summary_json END",
        params![
            record.id,
            record.refinement_run_id,
            record.started_at,
            record.finished_at,
            record.mode,
            record.status,
            record.scanned_count as i64,
            record.skipped_clean_count as i64,
            record.clusters_reviewed as i64,
            record.llm_calls as i64,
            record.auto_applied_count as i64,
            if autonomous { 0 } else { record.pending_review_count as i64 },
            if autonomous { 0 } else { record.conflicts_count as i64 },
            i64::from(record.l3_draft_updated),
            summary_json,
            crate::memory_dreaming::USER_PAUSE,
            autonomous,
        ],
    )
    .map_err(|error| error.to_string())?;
    Ok(())
}

impl TelemetryStore {
    pub(crate) fn dream_auto_decisions(&self, work: &str) -> Result<bool, String> {
        self.with_read_connection(|conn| autonomous_on(conn, work))
    }

    pub(crate) fn dream_run_save(&self, record: &DreamRunRecord) -> Result<(), String> {
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        if record.status != "completed" { return save_record_on(&conn, record); }
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(|e| e.to_string())?;
        save_record_on(&tx, record)?;
        finish_job_on(&tx, &record.id)?;
        tx.commit().map_err(|e| e.to_string())
    }

    pub(crate) fn dream_job_start(&self, record: &DreamRunRecord) -> Result<(), String> {
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(|error| error.to_string())?;
        if pending_job_on(&tx)?.is_some() { return Err("还有一轮梦境可继续，请先继续或结束它".into()); }
        save_record_on(&tx, record)?;
        tx.execute("INSERT INTO memory_dream_jobs(dream_id) VALUES (?1)", [&record.id]).map_err(|error| error.to_string())?;
        tx.commit().map_err(|error| error.to_string())
    }

    pub(crate) fn dream_job_pending(&self) -> Result<Option<DreamRunRecord>, String> {
        self.with_read_connection(|conn| pending_job_on(conn))
    }

    pub(crate) fn dream_job_plan(&self, id: &str) -> Result<Option<String>, String> {
        self.with_read_connection(|conn| {
            conn.query_row("SELECT plan_json FROM memory_dream_jobs WHERE dream_id = ?1", [id], |row| row.get(0))
                .map_err(|error| error.to_string())
        })
    }

    pub(crate) fn dream_job_abandon(&self, id: &str, at: &str) -> Result<bool, String> {
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(|e| e.to_string())?;
        let changed = tx.execute(&format!("UPDATE memory_dream_runs SET status='abandoned', finished_at=?2
            WHERE id=?1 AND status IN ({OPEN_JOB_STATUSES}) AND EXISTS(SELECT 1 FROM memory_dream_jobs j WHERE j.dream_id=?1)"),
            params![id, at]).map_err(|error| error.to_string())?;
        if changed != 0 { finish_job_on(&tx, id)?; }
        tx.commit().map_err(|e| e.to_string())?;
        Ok(changed != 0)
    }

    pub(crate) fn dream_run_list(&self, limit: usize) -> Result<Vec<DreamRunRecord>, String> {
        self.dream_run_page(limit, None)
    }

    pub(crate) fn dream_run_page(&self, limit: usize, before: Option<&str>) -> Result<Vec<DreamRunRecord>, String> {
        self.with_read_connection(|conn| {
            if !table_exists(conn) {
                return Ok(Vec::new());
            }
            let mut stmt = conn
                .prepare(
                    "SELECT id, refinement_run_id, started_at, finished_at, mode, status,
                            scanned_count, skipped_clean_count, clusters_reviewed, llm_calls,
                            auto_applied_count, pending_review_count, conflicts_count,
                            l3_draft_updated, summary_json
                     FROM memory_dream_runs
                     WHERE ?2 IS NULL OR (started_at,id) < (SELECT started_at,id FROM memory_dream_runs WHERE id=?2)
                     ORDER BY started_at DESC, id DESC
                     LIMIT ?1",
                )
                .map_err(|error| error.to_string())?;
            let rows = stmt
                .query_map(params![limit.clamp(1, 50) as i64, before], row_to_record)
                .map_err(|error| error.to_string())?;
            rows.collect::<Result<Vec<_>, _>>().map_err(|error| error.to_string())
        })
    }

    pub(crate) fn dream_run_get(&self, id: &str) -> Result<Option<DreamRunRecord>, String> {
        self.with_read_connection(|conn| run_on(conn, id))
    }

    /// Returns the most recent foreground/hook activity timestamp so Dreaming
    /// can yield during active coding sessions.
    pub(crate) fn dream_last_activity_at(&self) -> Result<Option<String>, String> {
        self.with_read_connection(|conn| {
            let latest_event: Option<String> = conn
                .query_row("SELECT MAX(occurred_at) FROM agent_events", [], |row| row.get(0))
                .optional()
                .map_err(|e| e.to_string())?
                .flatten();
            let latest_ledger: Option<String> = conn
                .query_row("SELECT MAX(occurred_at) FROM activity_ledger", [], |row| row.get(0))
                .optional()
                .map_err(|e| e.to_string())?
                .flatten();
            Ok(match (latest_event, latest_ledger) {
                (Some(a), Some(b)) => Some(if a >= b { a } else { b }),
                (Some(a), None) | (None, Some(a)) => Some(a),
                (None, None) => None,
            })
        })
    }

    /// Batch-load `(recall_count, pinned)` for salience scoring on the read pool.
    pub(crate) fn dream_importance_signals(
        &self,
        ids: &[String],
    ) -> Result<HashMap<String, (i64, bool)>, String> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        self.with_read_connection(|conn| {
            let records = super::memory_queries::importance_records_on(conn, ids)?;
            Ok(records
                .into_iter()
                .map(|item| (item.memory_id, (item.recall_count, item.pinned)))
                .collect())
        })
    }

    /// Legacy checkpoint fixture. Paged jobs commit reviews with the page cursor.
    #[cfg(test)]
    pub(crate) fn dream_mark_clean_reviewed(
        &self,
        items: &[(String, String, Option<i64>)],
        review_version: &str,
    ) -> Result<usize, String> {
        if items.is_empty() {
            return Ok(0);
        }
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|error| error.to_string())?;
        let mut marked = 0usize;
        for (id, signature, recheck_at) in items {
            marked += record_review(&tx, id, signature, review_version, *recheck_at)?;
        }
        tx.commit().map_err(|error| error.to_string())?;
        Ok(marked)
    }

    pub(crate) fn dream_run_delete(&self, id: &str) -> Result<bool, String> {
        let conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        if !table_exists(&conn) {
            return Ok(false);
        }
        let deleted = conn
            .execute(&format!("DELETE FROM memory_dream_runs WHERE id = ?1 AND NOT (
                status IN ({OPEN_JOB_STATUSES}) AND EXISTS(SELECT 1 FROM memory_dream_jobs WHERE dream_id=?1))"), [id])
            .map_err(|error| error.to_string())?;
        Ok(deleted > 0)
    }

    pub(crate) fn dream_run_clear(&self) -> Result<usize, String> {
        let conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        if !table_exists(&conn) {
            return Ok(0);
        }
        let deleted = conn
            .execute(&format!("DELETE FROM memory_dream_runs WHERE NOT (
                status IN ({OPEN_JOB_STATUSES}) AND EXISTS(SELECT 1 FROM memory_dream_jobs WHERE dream_id=memory_dream_runs.id))"), [])
            .map_err(|error| error.to_string())?;
        Ok(deleted)
    }
}
