//! Local, version-specific user decisions. No prompts or source text in these tables.
use super::{refinement, TelemetryStore};
use crate::memory_refinement::{MemoryState, RefinementAction};
use rusqlite::{params, Connection, TransactionBehavior};
use std::collections::HashSet;

pub(super) fn initialize(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS memory_dream_rejections (
            fingerprint TEXT PRIMARY KEY, source_ids TEXT NOT NULL, rejected_at TEXT NOT NULL,
            run_id TEXT NOT NULL, action_id TEXT NOT NULL
         );"
    ).map_err(|e| e.to_string())?;
    // Early v17 records only carried a fingerprint and source IDs. Keep them
    // effective, but never attribute an old rejection to an unrelated run.
    for column in ["run_id", "action_id"] {
        super::schema::add_column_if_missing_in(conn, "memory_dream_rejections", column, "TEXT NOT NULL DEFAULT ''")?;
    }
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_dream_rejection_run ON memory_dream_rejections(run_id, action_id);
         CREATE TABLE IF NOT EXISTS memory_dream_replacements (
            current_id TEXT NOT NULL REFERENCES local_memory_items(id) ON DELETE CASCADE,
            prior_id TEXT NOT NULL, prior_at TEXT NOT NULL, basis_id TEXT NOT NULL,
            effective_at TEXT NOT NULL, run_id TEXT NOT NULL, action_id TEXT NOT NULL,
            PRIMARY KEY(current_id,prior_id)
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS idx_dream_replacement_run ON memory_dream_replacements(run_id, action_id);"
    ).map_err(|e| e.to_string())
}

/// Excerpts, proposed wording, arbitrary model ID order and rule upgrades must
/// not invalidate an explicit rejection. A source edit or retag must do so.
fn fingerprint(action: &RefinementAction) -> Result<String, String> {
    let mut originals = action.originals.clone();
    originals.sort_by(|a, b| a.id.cmp(&b.id));
    for original in &mut originals {
        original.source_excerpt = None;
        original.domains.sort();
        original.domains.dedup();
    }
    refinement::digest(&(&action.kind, originals))
}

pub(super) fn rejected(conn: &Connection, action: &RefinementAction) -> Result<bool, String> {
    conn.query_row("SELECT EXISTS(SELECT 1 FROM memory_dream_rejections WHERE fingerprint=?1)",
        [fingerprint(action)?], |row| row.get(0)).map_err(|e| e.to_string())
}

pub(super) fn reject(conn: &Connection, run_id: &str, action: &RefinementAction) -> Result<(), String> {
    let ids: Vec<_> = action.originals.iter().map(|m| &m.id).collect();
    let ids = serde_json::to_string(&ids).map_err(|e| e.to_string())?;
    conn.execute("INSERT INTO memory_dream_rejections(fingerprint,source_ids,rejected_at,run_id,action_id)
        VALUES(?1,?2,?3,?4,?5) ON CONFLICT(fingerprint) DO UPDATE SET rejected_at=excluded.rejected_at,
        run_id=excluded.run_id,action_id=excluded.action_id",
        params![fingerprint(action)?, ids, chrono::Utc::now().to_rfc3339(), run_id, action.id]).map_err(|e| e.to_string())?;
    Ok(())
}

/// `before[0]` is the validated basis for the replacement, not model order.
pub(super) fn confirm_replacement(conn: &Connection, run: &str, action: &str, current: &str, before: &[MemoryState]) -> Result<(), String> {
    let instant = |state: &MemoryState| state.view.event_time.as_deref()
        .and_then(|raw| chrono::DateTime::parse_from_rfc3339(raw).ok())
        .ok_or_else(|| "需要所有来源的有效事件时间才能确认替代".to_string());
    let basis = before.first().ok_or("缺少替代依据")?;
    let effective = instant(basis)?;
    for old in &before[1..] {
        let earlier = instant(old)?;
        if earlier >= effective { return Err("替代依据必须晚于全部旧版本；其他情况请使用普通冲突裁决".into()); }
        conn.execute("INSERT INTO memory_dream_replacements(current_id,prior_id,prior_at,basis_id,effective_at,run_id,action_id)
            VALUES(?1,?2,?3,?4,?5,?6,?7)", params![current, old.view.id, earlier.to_rfc3339(), basis.view.id,
                effective.to_rfc3339(), run, action]).map_err(|e| e.to_string())?;
    }
    Ok(())
}

impl TelemetryStore {
    pub(crate) fn dream_decision_ids(&self, id: &str) -> Result<(Vec<String>, Vec<String>), String> {
        self.with_read_connection(|conn| {
            let mut stmt = conn.prepare("SELECT DISTINCT action_id FROM memory_dream_replacements WHERE run_id=?1")
                .map_err(|e| e.to_string())?;
            let replacements = stmt.query_map([id], |row| row.get::<_,String>(0)).map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>,_>>().map_err(|e| e.to_string())?;
            // A regular skip in an earlier diary is not a remembered rejection.
            let mut stmt = conn.prepare("SELECT action_id FROM memory_dream_rejections WHERE run_id=?1")
                .map_err(|e| e.to_string())?;
            let skipped = stmt.query_map([id], |row| row.get::<_, String>(0)).map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())?;
            Ok((skipped, replacements))
        })
    }

    pub(crate) fn dream_rejection_count(&self) -> Result<usize, String> {
        self.with_read_connection(|conn| conn.query_row("SELECT count(*) FROM memory_dream_rejections", [],
            |row| row.get(0)).map_err(|e| e.to_string()))
    }

    pub(crate) fn dream_reset_feedback(&self, expected: usize) -> Result<usize, String> {
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(|e| e.to_string())?;
        if tx.query_row("SELECT EXISTS(SELECT 1 FROM memory_dream_jobs)", [], |row| row.get::<_,bool>(0))
            .map_err(|e| e.to_string())? { return Err("请先结束本轮梦境，再重置拒绝记录".into()); }
        let ids = {
            let mut stmt = tx.prepare("SELECT DISTINCT source.value FROM memory_dream_rejections r, json_each(r.source_ids) source")
                .map_err(|e| e.to_string())?;
            let rows = stmt.query_map([], |row| row.get::<_,String>(0)).map_err(|e| e.to_string())?;
            rows.collect::<Result<HashSet<_>, _>>().map_err(|e| e.to_string())?
        };
        let count = tx.execute("DELETE FROM memory_dream_rejections", []).map_err(|e| e.to_string())?;
        if count != expected { return Err("拒绝记录已更新，请重新确认".into()); }
        for id in ids {
            tx.execute("DELETE FROM memory_dream_reviews WHERE memory_id=?1", [id]).map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())?;
        Ok(count)
    }
}
