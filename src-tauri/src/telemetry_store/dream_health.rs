//! Read-only health snapshots. Missing aggregate storage is repaired on the
//! writer, never on a pooled reader. Only aggregate values cross IPC.
use super::{dream_queue, dreaming, recall_traces, TelemetryStore};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub(super) fn effects_present(conn: &Connection) -> Result<bool, String> {
    conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM main.sqlite_schema
        WHERE type='table' AND name='memory_dream_effects')")
        .and_then(|mut stmt| stmt.query_row([], |row| row.get(0)))
        .map_err(|e| e.to_string())
}

// Also used inside the existing write transactions: a live restore can
// replace the database after startup, before the next report or model call.
pub(super) fn ensure_effects(conn: &Connection) -> Result<(), String> {
    if effects_present(conn)? { return Ok(()); }
    let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0)).map_err(|e| e.to_string())?;
    if version > super::schema::SCHEMA_VERSION { return Err("数据库版本过高，请更新应用".into()); }
    // These per-diary totals may be cleared with history. Budget admission only
    // reads the separate daily ledger, which deliberately outlives the diary.
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS memory_dream_effects (
            dream_id TEXT PRIMARY KEY REFERENCES memory_dream_runs(id) ON DELETE CASCADE,
            calls INTEGER NOT NULL DEFAULT 0, tokens INTEGER NOT NULL DEFAULT 0,
            cost_micros INTEGER NOT NULL DEFAULT 0, unpriced INTEGER NOT NULL DEFAULT 0,
            estimated INTEGER NOT NULL DEFAULT 0, purged INTEGER NOT NULL DEFAULT 0,
            purged_bytes INTEGER NOT NULL DEFAULT 0
         ) WITHOUT ROWID;"
    ).map_err(|e| e.to_string())
}

pub(super) fn record_purge(conn: &Connection, work_id: &str, stats: &super::conversation_purge::PurgeStats) -> Result<(), String> {
    if stats.count == 0 { return Ok(()); }
    ensure_effects(conn)?;
    conn.execute("INSERT INTO memory_dream_effects(dream_id,purged,purged_bytes)
        SELECT id,?2,?3 FROM memory_dream_runs WHERE refinement_run_id=?1
        ON CONFLICT(dream_id) DO UPDATE SET purged=purged+excluded.purged,
            purged_bytes=purged_bytes+excluded.purged_bytes", params![work_id, stats.count, stats.bytes])
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[derive(Default, Serialize)]
pub struct DreamHealth {
    pub live_l1: usize,
    pub pending_l1: Option<usize>,
    pub pending_actions: usize,
    pub active_replacements: usize,
    pub run: Option<RunHealth>,
}

#[derive(Default, Serialize)]
pub struct RunHealth {
    pub id: String,
    pub scanned: usize,
    pub skipped_clean: usize,
    pub clusters: usize,
    pub local_clusters: Option<usize>,
    pub local_only: Option<usize>,
    pub calls: usize,
    pub tokens: Option<u64>,
    pub cost_micros: Option<u64>,
    pub estimated_calls: usize,
    pub purged: usize,
    pub purged_bytes: Option<u64>,
    pub reduced_l1: usize,
    pub accepted: usize,
    pub decisions: usize,
    pub automatic: usize,
    pub reverted: usize,
    pub recall: Option<RecallComparison>,
}

#[derive(Serialize)]
pub struct RecallComparison {
    pub seconds: i64,
    pub before: RecallSample,
    pub after: RecallSample,
}

#[derive(Serialize)]
pub struct RecallSample {
    pub requests: usize,
    pub nonempty: usize,
    pub results: usize,
}

fn sample(conn: &Connection, start: DateTime<Utc>, end: DateTime<Utc>) -> Result<RecallSample, String> {
    // Same fixed-width UTC keys as recall_traces. Neither query nor result IDs
    // are selected. Invalid/older trace schemas cannot be treated as misses.
    conn.query_row("SELECT count(n),count(*) FILTER(WHERE n>0),coalesce(sum(n),0) FROM (
            SELECT CASE WHEN json_valid(trace_json) THEN CASE WHEN json_extract(trace_json,'$.schema_version')=1
                AND json_type(trace_json,'$.results')='array' THEN json_array_length(trace_json,'$.results') END END AS n
            FROM memory_recall_traces WHERE created_at>=?1 AND created_at<?2
        )", params![start.to_rfc3339_opts(SecondsFormat::Nanos,true), end.to_rfc3339_opts(SecondsFormat::Nanos,true)],
        |row| Ok(RecallSample { requests: row.get(0)?, nonempty: row.get(1)?, results: row.get(2)? }))
        .map_err(|e| e.to_string())
}

fn compare(conn: &Connection, record: &dreaming::DreamRunRecord, now: DateTime<Utc>) -> Result<Option<RecallComparison>, String> {
    if !matches!(record.status.as_str(), "completed" | "reverted" | "partially_reverted" | "undo_blocked") { return Ok(None); }
    let parse = |s: &str| DateTime::parse_from_rfc3339(s).ok().map(|t| t.with_timezone(&Utc));
    let (Some(start), Some(end)) = (parse(&record.started_at), record.finished_at.as_deref().and_then(parse)) else { return Ok(None) };
    if end < start || end >= now { return Ok(None); }
    // Compare equal windows on either side, excluding the possibly multi-day
    // run. Never compare a full week with a partial day or expired traces.
    let oldest = now - Duration::days(recall_traces::RETENTION_DAYS);
    let seconds = (start - oldest).min(now - end).min(Duration::days(7)).num_seconds();
    if seconds < 60 { return Ok(None); }
    let width = Duration::seconds(seconds);
    Ok(Some(RecallComparison { seconds, before: sample(conn, start - width, start)?, after: sample(conn, end, end + width)? }))
}

// Decode only decision metadata, not the full undo snapshots or memory bodies.
#[derive(Deserialize)]
struct Journal { view: Decisions, changes: Vec<Change> }
#[derive(Deserialize)]
struct Decisions { actions: Vec<Action> }
#[derive(Deserialize)]
struct Action { id: String, kind: String, status: String }
#[derive(Deserialize)]
struct Change {
    action_id: String,
    #[serde(default)] automatic: bool,
    #[serde(default)] purged_l0: usize,
    before: Vec<serde::de::IgnoredAny>,
    after: Vec<serde::de::IgnoredAny>,
}

fn decisions(conn: &Connection, work_id: &str, out: &mut RunHealth) -> Result<(), String> {
    let mut stmt = conn.prepare("SELECT payload FROM memory_dream_work WHERE id=?1").map_err(|e| e.to_string())?;
    let mut rows = stmt.query([work_id]).map_err(|e| e.to_string())?;
    let Some(row) = rows.next().map_err(|e| e.to_string())? else { return Err("该轮梦境的审阅记录不可用".into()) };
    let raw = row.get_ref(0).map_err(|e| e.to_string())?.as_str().map_err(|e| e.to_string())?;
    let journal: Journal = serde_json::from_str(raw).map_err(|e| format!("无法读取梦境操作记录：{e}"))?;
    out.purged = out.purged.max(journal.changes.iter().filter(|c| c.automatic).map(|c| c.purged_l0).sum());
    let changes: HashMap<_, _> = journal.changes.iter().map(|c| (c.action_id.as_str(), c)).collect();
    for a in journal.view.actions {
        if a.status == "skipped" { out.decisions += 1; continue; }
        if !matches!(a.status.as_str(), "applied" | "reverted") { continue; }
        let Some(change) = changes.get(a.id.as_str()) else { continue };
        if a.kind == "merge" && a.status == "applied" {
            out.reduced_l1 += change.before.len().saturating_sub(change.after.len());
        }
        if change.automatic {
            out.automatic += 1;
            out.reverted += usize::from(a.status == "reverted");
        } else {
            out.decisions += 1;
            out.accepted += usize::from(a.status == "applied");
        }
    }
    Ok(())
}

#[derive(Default)]
struct Totals { calls: usize, tokens: u64, cost: u64, unpriced: usize, estimated: usize, purged: usize, bytes: u64 }

fn report(conn: &Connection, id: &str) -> Result<RunHealth, String> {
    let record = dreaming::run_on(conn, id)?.ok_or("该轮梦境已删除，请刷新历史")?;
    let totals = conn.query_row("SELECT calls,tokens,cost_micros,unpriced,estimated,purged,purged_bytes
        FROM memory_dream_effects WHERE dream_id=?1", [id], |r| Ok(Totals {
        calls: r.get(0)?, tokens: r.get(1)?, cost: r.get(2)?, unpriced: r.get(3)?, estimated: r.get(4)?,
        purged: r.get(5)?, bytes: r.get(6)?,
    })).optional().map_err(|e| e.to_string())?.unwrap_or_default();
    let complete = totals.calls == record.llm_calls;
    let mut out = RunHealth {
        id: id.into(), scanned: record.scanned_count, skipped_clean: record.skipped_clean_count,
        clusters: record.clusters_reviewed,
        local_clusters: record.summary.local_tracking.then_some(record.summary.local_reviewed_clusters),
        local_only: record.summary.local_tracking.then_some(record.skipped_clean_count + record.summary.local_reviewed_targets),
        calls: record.llm_calls, tokens: complete.then_some(totals.tokens),
        cost_micros: (complete && totals.unpriced == 0).then_some(totals.cost), estimated_calls: totals.estimated,
        purged: record.summary.auto_purged_l0.max(totals.purged), recall: compare(conn, &record, Utc::now())?,
        ..Default::default()
    };
    if let Some(work) = record.refinement_run_id.as_deref() { decisions(conn, work, &mut out)?; }
    out.purged_bytes = (totals.purged == out.purged).then_some(totals.bytes);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory_dreaming::new_dream_record;

    #[test]
    fn dream_health_comparison_uses_equal_windows_and_excludes_active_period() {
        let store = TelemetryStore::in_memory();
        let conn = store.conn.lock().unwrap();
        let now = Utc::now();
        let mut run = new_dream_record("timed".into(), "safe_auto".into());
        run.started_at = (now - Duration::hours(4)).to_rfc3339();
        run.finished_at = Some((now - Duration::hours(2)).to_rfc3339());
        assert!(compare(&conn, &run, now).unwrap().is_none());
        run.status = "completed".into();
        for (index, hours, results) in [(0, 7, "[1]"), (1, 5, "[]"), (2, 3, "[1]"), (3, 1, "[1,2]")] {
            let at = (now - Duration::hours(hours)).to_rfc3339_opts(SecondsFormat::Nanos, true);
            let raw = format!(r#"{{"schema_version":1,"results":{results}}}"#);
            conn.execute("INSERT INTO memory_recall_traces(request_id,created_at,entrypoint,query,trace_json)
                VALUES(?1,?2,'fixture','private query',?3)", params![index.to_string(), at, raw]).unwrap();
        }
        let result = compare(&conn, &run, now).unwrap().unwrap();
        assert_eq!(result.seconds, 7200);
        assert_eq!((result.before.requests,result.before.nonempty,result.before.results), (1,0,0));
        assert_eq!((result.after.requests,result.after.nonempty,result.after.results), (1,1,2));
        assert!(!serde_json::to_string(&result).unwrap().contains("private query"));
        assert!(compare(&conn, &run, now + Duration::days(14)).unwrap().is_none());
    }

    #[test]
    fn dream_fast_results_never_require_the_inventory_backlog() {
        let store = TelemetryStore::in_memory();
        let mut run = new_dream_record("ongoing".into(), "full_auto".into());
        run.scanned_count = 9_529;
        run.clusters_reviewed = 11;
        run.llm_calls = 13;
        store.dream_job_start(&run).unwrap();
        assert_eq!(store.dream_health(None).unwrap().pending_l1, Some(0));
        // Make the count deliberately impossible. The fast report still works
        // and distinguishes a deferred number from a measured zero.
        store.conn.lock().unwrap().execute_batch("DROP TABLE memory_dream_inbox").unwrap();
        let snapshot = store.dream_health_snapshot(Some(&run.id), false).unwrap();
        assert_eq!(snapshot.pending_l1, None);
        let result = snapshot.run.unwrap();
        assert_eq!((result.scanned, result.clusters, result.calls), (9_529, 11, 13));
        assert!(store.dream_unreviewed_l1_count().is_err());
        assert!(store.dream_health(Some(&run.id)).is_err());
    }

    #[test]
    fn dream_health_repairs_live_table_loss_after_opening_readers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dream.db");
        let conn = super::super::schema::initialize_database(Connection::open(&path).unwrap()).unwrap();
        let store = TelemetryStore::from_connection(conn);
        let mut record = new_dream_record("live".into(), "review_only".into());
        record.llm_calls = 2;
        record.scanned_count = 5888;
        store.dream_job_start(&record).unwrap();
        for _ in 0..2 { store.dream_health(Some("live")).unwrap(); }
        store.conn.lock().unwrap().execute_batch("DROP TABLE memory_dream_effects").unwrap();
        assert!(store.dream_health(None).unwrap().run.is_none());
        assert!(!effects_present(&store.conn.lock().unwrap()).unwrap());
        let report = store.dream_health(Some("live")).unwrap().run.unwrap();
        assert_eq!((report.scanned, report.calls, report.tokens, report.cost_micros), (5888, 2, None, None));
        assert!(effects_present(&store.conn.lock().unwrap()).unwrap());
        assert_eq!(store.dream_job_pending().unwrap().unwrap().id, "live");
        assert!(store.dream_health(Some("absent")).is_err());
    }

    #[test]
    fn dream_health_never_estimates_legacy_bytes_or_prices_from_a_partial_ledger() {
        let store = TelemetryStore::in_memory();
        assert!(store.dream_health(None).unwrap().run.is_none());
        let mut diary = new_dream_record("history".into(), "full_auto".into());
        diary.refinement_run_id = Some("work".into());
        diary.summary.auto_purged_l0 = 2;
        diary.llm_calls = 2;
        store.dream_run_save(&diary).unwrap();
        {
            let conn = store.conn.lock().unwrap();
            conn.execute("INSERT INTO memory_dream_work(id,payload,view_json,updated_at) VALUES('work',?1,'{}','now')",
                [r#"{"view":{"actions":[{"id":"a","status":"reverted","kind":"merge"},{"id":"b","status":"deleted","kind":"archive"}]},"changes":[{"action_id":"a","automatic":true,"before":[{},{}],"after":[{}]},{"action_id":"b","automatic":true,"before":[{}],"after":[]}]}"#]).unwrap();
            record_purge(&conn, "work", &super::super::conversation_purge::PurgeStats { count: 1, bytes: 50 }).unwrap();
        }
        let report = store.dream_health(Some("history")).unwrap().run.unwrap();
        assert_eq!((report.purged, report.purged_bytes, report.cost_micros, report.tokens), (2,None,None,None));
        assert_eq!((report.automatic, report.reverted, report.reduced_l1, report.decisions), (1,1,0,0));
        assert!(store.dream_health(Some("absent")).is_err());
    }
}

impl TelemetryStore {
    pub(crate) fn dream_health(&self, id: Option<&str>) -> Result<DreamHealth, String> {
        self.dream_health_snapshot(id, true)
    }

    /// The live UI refreshes the run more often than the library-wide backlog.
    /// Existing callers can still request both in the same read transaction.
    pub(crate) fn dream_health_snapshot(&self, id: Option<&str>, include_pending: bool) -> Result<DreamHealth, String> {
        let read = |conn: &mut Connection| -> Result<Option<DreamHealth>, String> {
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            if id.is_some() && !effects_present(&tx)? { return Ok(None); }
            let (live_l1, pending_actions, active_replacements) = tx.query_row("SELECT
                (SELECT count(*) FROM local_memory_items),
                (SELECT coalesce(sum(pending_review_count),0) FROM memory_dream_runs),
                (SELECT count(DISTINCT current_id) FROM memory_dream_replacements)", [],
                |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).map_err(|e| e.to_string())?;
            let pending_l1 = include_pending.then(|| dream_queue::unreviewed_on(&tx)).transpose()?;
            Ok(Some(DreamHealth { live_l1, pending_l1, pending_actions, active_replacements,
                run: id.map(|id| report(&tx, id)).transpose()? }))
        };
        if let Some(report) = self.with_read_connection(read)? { return Ok(report); }
        // Never upgrade a read snapshot or take both locks at once. Retry only
        // a confirmed missing table, not a missing run or a corrupt journal.
        {
            let mut writer = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
            let tx = writer.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(|e| e.to_string())?;
            ensure_effects(&tx)?;
            tx.commit().map_err(|e| e.to_string())?;
        }
        self.with_read_connection(read)?.ok_or_else(|| "无法恢复梦境统计表，请重新打开应用".to_string())
    }
}
