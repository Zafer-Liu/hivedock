//! An ordered inbox of live L1 identities and a durable, bounded Dreaming scan.
//! New mutations get a new sequence, so they cannot move behind a saved cursor.
use super::{dreaming, refinement, TelemetryStore};
use crate::memory_refinement::{MemoryState, StoredRun};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

pub(crate) const PAGE_SIZE: usize = 256;
pub(crate) const PLAN_MARKER: &str = r#"{"queue_version":1}"#;

pub(super) fn initialize(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS memory_dream_inbox (
            seq INTEGER PRIMARY KEY AUTOINCREMENT,
            memory_id TEXT UNIQUE NOT NULL REFERENCES local_memory_items(id) ON DELETE CASCADE ON UPDATE CASCADE
         );
         CREATE TABLE IF NOT EXISTS memory_dream_scans (
            dream_id TEXT PRIMARY KEY REFERENCES memory_dream_jobs(dream_id) ON DELETE CASCADE,
            ceiling INTEGER NOT NULL, after_seq INTEGER NOT NULL DEFAULT 0, as_of INTEGER NOT NULL,
            rule_version TEXT NOT NULL, planned INTEGER NOT NULL DEFAULT 0
         );
         CREATE TABLE IF NOT EXISTS memory_dream_clusters (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            dream_id TEXT NOT NULL REFERENCES memory_dream_scans(dream_id) ON DELETE CASCADE,
            priority INTEGER NOT NULL, attempts INTEGER NOT NULL DEFAULT 0, payload TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_dream_cluster_next ON memory_dream_clusters(dream_id,attempts,priority,id);
         CREATE TABLE IF NOT EXISTS memory_dream_outstanding (
            dream_id TEXT NOT NULL REFERENCES memory_dream_scans(dream_id) ON DELETE CASCADE,
            memory_id TEXT NOT NULL, remaining INTEGER NOT NULL, PRIMARY KEY(dream_id,memory_id)
         ) WITHOUT ROWID;
         INSERT OR IGNORE INTO memory_dream_inbox(memory_id)
            SELECT id FROM local_memory_items ORDER BY updated_at DESC,id;
         CREATE TRIGGER IF NOT EXISTS dream_inbox_insert AFTER INSERT ON local_memory_items BEGIN
             INSERT INTO memory_dream_inbox(memory_id) VALUES(NEW.id)
                ON CONFLICT(memory_id) DO UPDATE SET seq=excluded.seq;
             DELETE FROM memory_dream_reviews WHERE memory_id=NEW.id;
         END;
         CREATE TRIGGER IF NOT EXISTS dream_inbox_update AFTER UPDATE ON local_memory_items
         WHEN OLD.id IS NOT NEW.id OR OLD.source_event_key IS NOT NEW.source_event_key
           OR OLD.ordinal IS NOT NEW.ordinal OR OLD.memory IS NOT NEW.memory
           OR OLD.memory_type IS NOT NEW.memory_type OR OLD.durability IS NOT NEW.durability
           OR OLD.source IS NOT NEW.source OR OLD.session_id IS NOT NEW.session_id
           OR OLD.user_defined IS NOT NEW.user_defined OR OLD.origin_device IS NOT NEW.origin_device
           OR OLD.event_time IS NOT NEW.event_time OR OLD.created_at IS NOT NEW.created_at
           OR OLD.updated_at IS NOT NEW.updated_at BEGIN
             INSERT INTO memory_dream_inbox(memory_id) VALUES(NEW.id)
                ON CONFLICT(memory_id) DO UPDATE SET seq=excluded.seq;
             DELETE FROM memory_dream_reviews WHERE memory_id=NEW.id;
         END;"
    ).map_err(|e| e.to_string())?;
    // A linked row can be deleted by a parent cascade. Never reinsert an ID
    // unless the authoritative L1 still exists.
    for table in ["local_memory_domains", "memory_refinement_edits"] {
        for (suffix, event, keys) in [
            ("insert", "INSERT", "NEW.memory_id"), ("delete", "DELETE", "OLD.memory_id"),
            ("update", "UPDATE", "NEW.memory_id,OLD.memory_id"),
        ] {
            conn.execute_batch(&format!(
                "CREATE TRIGGER IF NOT EXISTS dream_inbox_{table}_{suffix} AFTER {event} ON {table} BEGIN
                     INSERT INTO memory_dream_inbox(memory_id) SELECT id FROM local_memory_items WHERE id IN ({keys})
                        ON CONFLICT(memory_id) DO UPDATE SET seq=excluded.seq;
                     DELETE FROM memory_dream_reviews WHERE memory_id IN ({keys});
                 END;"
            )).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

pub(super) fn upgrade_v18(conn: &Connection) -> Result<(), String> {
    use super::schema::add_column_if_missing_in;
    add_column_if_missing_in(conn, "memory_dream_scans", "shortlist_json", "TEXT")?;
    // Pre-v18 outstanding targets have no record of semantic coverage. Give
    // them a provisional checkpoint. New pages always supply the actual flag.
    add_column_if_missing_in(conn, "memory_dream_outstanding", "shallow", "INTEGER NOT NULL DEFAULT 1")
}

fn review_version(conn: &Connection) -> Result<String, String> {
    version_for_rules(conn, crate::memory_dreaming::DREAM_RULE_VERSION)
}

fn version_for_rules(conn: &Connection, rules: &str) -> Result<String, String> {
    let embedding: Option<String> = conn.query_row(
        "SELECT value_json FROM app_settings WHERE setting_key='memory_semantic_embedding'", [], |row| row.get(0),
    ).optional().map_err(|e| e.to_string())?;
    refinement::digest(&(rules, embedding))
}

// Finish a v1 queue under its original checkpoint version. A change of embedding
// configuration still invalidates it; the next fresh scan uses the new rules.
fn compatible_scan(conn: &Connection, saved: &str, current: &str) -> Result<bool, String> {
    Ok(saved == current || saved == version_for_rules(conn, "dream-cluster-v1")?.as_str())
}

// One predicate for the admission count and the keyset scan. Content and
// domain changes invalidate checkpoints in the same transaction as the write.
const ELIGIBLE: &str = "FROM memory_dream_inbox q JOIN local_memory_items m ON m.id=q.memory_id
    LEFT JOIN memory_dream_reviews r ON r.memory_id=m.id
    LEFT JOIN memory_importance i ON i.memory_id=m.id
    WHERE (r.memory_id IS NULL OR r.rule_version<>?1 OR r.recheck_at<=?2)
      AND m.user_defined=0 AND m.created_at=m.updated_at
      AND m.id NOT GLOB 'local-l1:refined:*' AND m.id NOT GLOB 'local-l1:restored:*'
      AND NOT EXISTS (SELECT 1 FROM memory_refinement_edits e WHERE e.memory_id=m.id)
      AND (coalesce(i.pinned,0)=0 OR EXISTS(SELECT 1 FROM memory_user_state_peer p WHERE p.memory_id=m.id))";

#[derive(Clone, Debug)]
pub(crate) struct Scan {
    pub id: String,
    pub ceiling: i64,
    pub after: i64,
    pub as_of: i64,
    pub version: String,
    pub planned: bool,
}

pub(crate) struct Page {
    pub targets: Vec<MemoryState>,
    pub through: i64,
    pub last: bool,
    pub semantic: bool,
    pub shortlist: Option<String>,
}

impl Page {
    // Anchor indices are meaningful only for this exact ordered snapshot.
    pub(crate) fn shortlist_key(&self) -> Result<String, String> {
        let sources: Vec<_> = self.targets.iter().map(|m| (&m.view.id, &m.signature)).collect();
        refinement::digest(&(self.through, self.semantic, sources))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClusterOutcome {
    Complete,
    Incomplete,
    InputRejected,
}

impl From<bool> for ClusterOutcome {
    fn from(complete: bool) -> Self {
        if complete { Self::Complete } else { Self::Incomplete }
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Cluster {
    // Used only while enqueueing. The index stores a digest, not source text.
    #[serde(skip)]
    pub timeline_topic: Option<String>,
    pub domain: String,
    pub members: Vec<(String, String)>,
    pub targets: Vec<String>,
    pub cold: HashSet<String>,
    pub pairs: Vec<((String, String), f32)>,
}

/// A lightweight projection of a saved context scan. Never expose the cursor,
/// source IDs, embeddings, or candidate list to the webview.
#[derive(Serialize)]
pub struct DreamScanProgress {
    pub scanned_count: usize,
    pub compared: usize,
    pub updated_at_ms: i64,
}

#[derive(Serialize)]
pub struct DreamFailure {
    pub cluster_id: i64,
    pub domain: String,
    pub targets: usize,
    pub failures: u32,
    pub reason: String,
    pub failed_at: Option<String>,
}

#[derive(Serialize)]
pub struct DreamFailurePage {
    pub rows: Vec<DreamFailure>,
    pub total: usize,
    pub active_cluster_id: Option<i64>,
    pub legacy: bool,
}

#[derive(Deserialize)]
pub struct DreamRetry {
    pub dream_id: String,
    pub cluster_id: i64,
    pub failures: u32,
}

pub(crate) struct ActiveCluster {
    pub id: i64,
    pub attempts: u8,
    pub cluster: Cluster,
    pub live: Vec<MemoryState>,
}

pub(crate) struct ContextItem {
    pub id: String,
    pub text: String,
    pub session: String,
    pub domains: Vec<String>,
}

pub(super) fn unreviewed_on(conn: &Connection) -> Result<usize, String> {
    // SQL can cheaply reject local-only pins. Peer timestamps may use different
    // offsets or precision, so never order them as text here or in the scan.
    // A peer with only recall history cannot pin a memory. Only materialize IDs
    // with a positive pin on either side, then resolve all their timestamps as
    // before (including a newer unpin). Local-only pins already fail ELIGIBLE.
    let mut stmt = conn.prepare_cached(&format!("SELECT count(*),json_group_array(m.id) FILTER (
        WHERE coalesce(i.pinned,0)<>0 OR EXISTS(SELECT 1 FROM memory_user_state_peer p
            WHERE p.memory_id=m.id AND p.pinned<>0)) {ELIGIBLE}"))
        .map_err(|e| e.to_string())?;
    let (total, peers): (usize, String) = stmt.query_row(params![review_version(conn)?, chrono::Utc::now().timestamp()],
        |row| Ok((row.get(0)?,row.get(1)?))).map_err(|e| e.to_string())?;
    let ids: Vec<String> = serde_json::from_str(&peers).map_err(|e| e.to_string())?;
    let mut pending = total;
    for batch in ids.chunks(PAGE_SIZE) { pending -= refinement::pinned_memory_ids(conn, batch)?.len(); }
    Ok(pending)
}

impl TelemetryStore {
    pub(crate) fn dream_unreviewed_l1_count(&self) -> Result<usize, String> {
        self.with_dream_count_connection(|conn| {
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            unreviewed_on(&tx)
        })
    }

    pub(crate) fn dream_scan(&self, id: &str) -> Result<Scan, String> {
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(|e| e.to_string())?;
        let version = review_version(&tx)?;
        tx.execute("INSERT OR IGNORE INTO memory_dream_scans(dream_id,ceiling,as_of,rule_version)
            VALUES(?1, (SELECT COALESCE(MAX(seq),0) FROM memory_dream_inbox), ?2, ?3)",
            params![id, chrono::Utc::now().timestamp(), version]).map_err(|e| e.to_string())?;
        let scan = tx.query_row("SELECT ceiling,after_seq,as_of,rule_version,planned FROM memory_dream_scans WHERE dream_id=?1",
            [id], |row| Ok(Scan { id: id.into(), ceiling: row.get(0)?, after: row.get(1)?, as_of: row.get(2)?,
                version: row.get(3)?, planned: row.get(4)? })).map_err(|e| e.to_string())?;
        if !compatible_scan(&tx, &scan.version, &version)? { return Err("语义配置或整理规则已变化，请结束本轮并重新建队".into()); }
        tx.commit().map_err(|e| e.to_string())?;
        Ok(scan)
    }

    pub(crate) fn dream_scan_page(&self, scan: &Scan) -> Result<Page, String> {
        self.with_read_connection(|conn| {
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            let mut stmt = tx.prepare(&format!("SELECT q.seq, q.memory_id {ELIGIBLE}
                AND q.seq>?3 AND q.seq<=?4 ORDER BY q.seq LIMIT ?5")).map_err(|e| e.to_string())?;
            let rows = stmt.query_map(params![scan.version, scan.as_of, scan.after, scan.ceiling, PAGE_SIZE + 1],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))).map_err(|e| e.to_string())?;
            let (shortlist, semantic) = tx.query_row(
                "SELECT shortlist_json, EXISTS(SELECT 1 FROM app_settings
                     WHERE setting_key='memory_semantic_embedding' AND trim(value_json)<>'null')
                 FROM memory_dream_scans WHERE dream_id=?1 AND after_seq=?2 AND planned=0",
                params![scan.id, scan.after], |row| Ok((row.get(0)?, row.get(1)?)),
            ).map_err(|e| e.to_string())?;
            let mut page = Page { targets: vec![], through: scan.after, last: true, semantic, shortlist };
            for (position, row) in rows.enumerate() {
                let (seq, id) = row.map_err(|e| e.to_string())?;
                if position == PAGE_SIZE { page.last = false; break; }
                page.through = seq;
                if let Some(state) = refinement::snapshot(&tx, &id)?.filter(|state| !state.protected) {
                    page.targets.push(state);
                }
            }
            Ok(page)
        })
    }

    /// Cross-page comparison reads text and labels only. Full snapshots are
    /// loaded for the short-listed neighbours, never for the whole label.
    pub(crate) fn dream_context_page(&self, scan: &Scan, labels: &str, after: &str) -> Result<Vec<ContextItem>, String> {
        self.with_read_connection(|conn| {
            let mut stmt = conn.prepare(
                "SELECT m.id,m.memory,m.session_id,json_group_array(DISTINCT d.domain_id)
                 FROM local_memory_items m JOIN memory_dream_inbox q ON q.memory_id=m.id
                 JOIN local_memory_domains d ON d.memory_id=m.id
                 WHERE m.id>?1 AND q.seq<=?2 AND d.domain_id IN (SELECT value FROM json_each(?3))
                   AND m.user_defined=0 AND m.created_at=m.updated_at
                   AND m.id NOT GLOB 'local-l1:refined:*' AND m.id NOT GLOB 'local-l1:restored:*'
                   AND NOT EXISTS (SELECT 1 FROM memory_refinement_edits e WHERE e.memory_id=m.id)
                 GROUP BY m.id ORDER BY m.id LIMIT ?4"
            ).map_err(|e| e.to_string())?;
            let rows = stmt.query_map(params![after, scan.ceiling, labels, PAGE_SIZE], |row| {
                let json: String = row.get(3)?;
                Ok(ContextItem { id: row.get(0)?, text: row.get(1)?, session: row.get(2)?,
                    domains: serde_json::from_str(&json).unwrap_or_default() })
            }).map_err(|e| e.to_string())?;
            rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
        })
    }

    pub(crate) fn dream_context_states(&self, scan: &Scan, ids: &[String]) -> Result<Vec<MemoryState>, String> {
        self.with_read_connection(|conn| {
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            let mut result = Vec::new();
            for id in ids {
                if in_scan(&tx, scan, id)? {
                    if let Some(state) = refinement::snapshot(&tx, id)?.filter(|m| !m.protected) { result.push(state); }
                }
            }
            Ok(result)
        })
    }

    pub(crate) fn dream_scan_progress(&self, id: &str) -> Result<Option<DreamScanProgress>, String> {
        self.with_read_connection(|conn| {
            conn.query_row(
                "SELECT d.scanned_count, coalesce(json_extract(s.shortlist_json,'$.compared'),0),
                        json_extract(s.shortlist_json,'$.updated_at_ms')
                 FROM memory_dream_scans s JOIN memory_dream_runs d ON d.id=s.dream_id
                 WHERE s.dream_id=?1 AND d.status='running' AND s.planned=0
                   AND json_type(s.shortlist_json,'$.updated_at_ms')='integer'",
                [id], |row| Ok(DreamScanProgress {
                    scanned_count: row.get(0)?, compared: row.get(1)?, updated_at_ms: row.get(2)?,
                }),
            ).optional().map_err(|e| e.to_string())
        })
    }

    /// Only the shortlist advances within a target page. A late worker cannot
    /// restore it after the page has committed or the job has been abandoned.
    pub(crate) fn dream_save_shortlist(&self, scan: &Scan, progress: &impl Serialize) -> Result<(), String> {
        let json = serde_json::to_string(progress).map_err(|e| e.to_string())?;
        let conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let changed = conn.execute("UPDATE memory_dream_scans SET shortlist_json=?3
            WHERE dream_id=?1 AND after_seq=?2 AND planned=0 AND rule_version=?4",
            params![scan.id, scan.after, json, scan.version]).map_err(|e| e.to_string())?;
        if changed != 1 { return Err("梦境建队进度已变化，未覆盖候选列表".into()); }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn dream_enqueue_page(&self, scan: &Scan, through: i64, last: bool, clusters: &[(u8, Cluster)],
        clean: &[(String, String, Option<i64>)], record: &dreaming::DreamRunRecord) -> Result<(), String> {
        self.dream_enqueue_page_with_coverage(scan, through, last, clusters, clean, &HashSet::new(), &mut record.clone())
    }

    /// The page cursor, queued clusters, clean checkpoints and counters commit
    /// together. Retrying a stale page cannot append duplicate work.
    pub(crate) fn dream_enqueue_page_with_coverage(&self, scan: &Scan, through: i64, last: bool, clusters: &[(u8, Cluster)],
        clean: &[(String, String, Option<i64>)], shallow: &HashSet<String>, record: &mut dreaming::DreamRunRecord) -> Result<(), String> {
        let serialized: Vec<_> = clusters.iter().map(|(_, item)| serde_json::to_string(item))
            .collect::<Result<_, _>>().map_err(|e| e.to_string())?;
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(|e| e.to_string())?;
        if !compatible_scan(&tx, &scan.version, &review_version(&tx)?)? { return Err("整理规则已变更，请结束本轮并重新建队".into()); }
        let claimed = tx.execute("UPDATE memory_dream_scans SET after_seq=?3, planned=?4, shortlist_json=NULL
            WHERE dream_id=?1 AND after_seq=?2 AND planned=0", params![scan.id, scan.after, through, last])
            .map_err(|e| e.to_string())?;
        if claimed != 1 { return Err("梦境建队进度已变化，未重复提交".into()); }
        let mut outstanding = HashMap::<&str, usize>::new();
        for ((priority, cluster), payload) in clusters.iter().zip(serialized) {
            // The same timeline can straddle target pages. Queue exactly one
            // decision per label and subject; a context ID can later be a target.
            let topic = cluster.timeline_topic.as_ref().map(|key| refinement::digest(&(&cluster.domain, key))).transpose()?;
            let existing: Option<(i64, String)> = if let Some(key) = &topic {
                tx.query_row("SELECT c.id,c.payload FROM memory_dream_timelines t
                    JOIN memory_dream_clusters c ON c.id=t.cluster_id AND c.dream_id=t.dream_id
                    WHERE t.dream_id=?1 AND t.topic=?2", params![scan.id, key], |r| Ok((r.get(0)?,r.get(1)?)))
                    .optional().map_err(|e| e.to_string())?
            } else { None };
            if let Some((id, old)) = existing {
                let mut merged: Cluster = serde_json::from_str(&old).map_err(|e| e.to_string())?;
                let mut seen: HashSet<_> = merged.members.iter().map(|m| m.0.clone()).collect();
                merged.members.extend(cluster.members.iter().filter(|m| seen.insert(m.0.clone())).cloned());
                merged.targets.extend_from_slice(&cluster.targets);
                merged.cold.extend(cluster.cold.iter().cloned());
                tx.execute("UPDATE memory_dream_clusters SET payload=?2 WHERE id=?1",
                    params![id,serde_json::to_string(&merged).map_err(|e| e.to_string())?]).map_err(|e| e.to_string())?;
                record.summary.total_clusters = record.summary.total_clusters.saturating_sub(1);
            } else {
                tx.execute("INSERT INTO memory_dream_clusters(dream_id,priority,payload) VALUES (?1,?2,?3)",
                    params![scan.id, priority, payload]).map_err(|e| e.to_string())?;
                if let Some(key) = topic {
                    tx.execute("INSERT INTO memory_dream_timelines(dream_id,topic,cluster_id) VALUES(?1,?2,?3)",
                        params![scan.id,key,tx.last_insert_rowid()]).map_err(|e| e.to_string())?;
                }
            }
            for target in &cluster.targets { *outstanding.entry(target.as_str()).or_default() += 1; }
        }
        for (id, count) in outstanding {
            tx.execute("INSERT INTO memory_dream_outstanding(dream_id,memory_id,remaining,shallow) VALUES (?1,?2,?3,?4)",
                params![scan.id, id, count, shallow.contains(id)]).map_err(|e| e.to_string())?;
        }
        for (id, signature, due) in clean {
            // Inbox edits move beyond this scan's ceiling while review is in flight.
            if in_scan(&tx, scan, id)? { dreaming::record_review(&tx, id, signature, &scan.version, *due)?; }
        }
        dreaming::save_record_on(&tx, record)?;
        tx.commit().map_err(|e| e.to_string())
    }

    // The scanner uses its own connections so its reads and shortlist writes
    // cannot be mistaken for foreground contention by the review lane.
    pub(crate) fn dream_scanner(&self) -> Result<Self, String> {
        let Some(path) = self.read_database_path() else { return Ok(self.clone()) };
        let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE
            | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(|e| e.to_string())?;
        conn.busy_timeout(std::time::Duration::from_secs(8)).map_err(|e| e.to_string())?;
        conn.pragma_update(None, "foreign_keys", true).map_err(|e| e.to_string())?;
        Ok(Self::from_connection(conn))
    }

    pub(crate) fn dream_completed_targets(&self, id: &str) -> Result<usize, String> {
        self.with_read_connection(|conn| conn.query_row(
            "SELECT count(*) FROM memory_dream_outstanding WHERE dream_id=?1 AND remaining=0",
            [id], |row| row.get(0)).map_err(|e| e.to_string()))
    }

    pub(crate) fn dream_has_ready_group(&self, id: &str) -> Result<bool, String> {
        self.with_read_connection(|conn| conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM memory_dream_clusters WHERE dream_id=?1 AND attempts=0 AND priority>0)",
            [id], |row| row.get(0)).map_err(|e| e.to_string()))
    }

    pub(crate) fn dream_next_cluster(&self, scan: &Scan, active: Option<i64>) -> Result<Option<ActiveCluster>, String> {
        self.dream_select_cluster(scan, active, false)
    }

    pub(crate) fn dream_select_cluster(&self, scan: &Scan, active: Option<i64>, screening: bool) -> Result<Option<ActiveCluster>, String> {
        self.with_read_connection(|conn| {
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            let row: Option<(i64, u8, String)> = tx.query_row(
                "SELECT id,attempts,payload FROM memory_dream_clusters WHERE dream_id=?1 AND (?2 IS NULL OR id=?2)
                   AND (NOT ?3 OR ((attempts=0 OR ?2 IS NOT NULL) AND priority>0 AND NOT EXISTS (
                       SELECT 1 FROM memory_dream_timelines t WHERE t.dream_id=?1 AND t.cluster_id=memory_dream_clusters.id)))
                 ORDER BY attempts,priority,id LIMIT 1", params![scan.id, active, screening],
                |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?))).optional().map_err(|e| e.to_string())?;
            let Some((id, attempts, payload)) = row else {
                if active.is_some() { return Err("当前簇记录已丢失，未跳过未确认的进度".into()); }
                return Ok(None);
            };
            let cluster: Cluster = serde_json::from_str(&payload).map_err(|e| e.to_string())?;
            let mut live = Vec::new();
            for (source, signature) in &cluster.members {
                if let Some(state) = refinement::snapshot(&tx, source)?.filter(|m| !m.protected && m.signature == *signature) {
                    live.push(state);
                }
            }
            Ok(Some(ActiveCluster { id, attempts, cluster, live }))
        })
    }

    /// Only store diagnostic categories, never the model response or memory text.
    pub(crate) fn dream_note_failure(&self, id: &str, cluster_id: i64, reason: &str) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let changed = conn.execute("UPDATE memory_dream_clusters SET payload=json_set(payload,
            '$.failure_count',coalesce(json_extract(payload,'$.failure_count'),attempts)+1,
            '$.last_failure',?3,'$.failed_at',?4) WHERE dream_id=?1 AND id=?2",
            params![id, cluster_id, reason, chrono::Utc::now().to_rfc3339()]).map_err(|e| e.to_string())?;
        if changed != 1 { return Err("失败簇已不存在，请刷新队列".into()); }
        Ok(())
    }

    pub(crate) fn dream_failures(&self, id: &str, offset: usize, limit: usize) -> Result<DreamFailurePage, String> {
        self.with_read_connection(|conn| {
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            let (legacy, active_cluster_id): (bool, Option<i64>) = tx.query_row(
                "SELECT coalesce(j.plan_json<>?2,0),json_extract(w.payload,'$.dream_cluster')
                 FROM memory_dream_jobs j JOIN memory_dream_runs d ON d.id=j.dream_id
                 LEFT JOIN memory_dream_work w ON w.id=d.refinement_run_id WHERE j.dream_id=?1",
                params![id, PLAN_MARKER], |row| Ok((row.get(0)?, row.get(1)?)))
                .optional().map_err(|e| e.to_string())?.ok_or("该轮已结束，请刷新队列")?;
            let total = tx.query_row("SELECT count(*) FROM memory_dream_clusters WHERE dream_id=?1
                AND (attempts>0 OR json_extract(payload,'$.failure_count')>0)", [id], |row| row.get(0))
                .map_err(|e| e.to_string())?;
            let mut stmt = tx.prepare("SELECT id,json_extract(payload,'$.domain'),json_array_length(payload,'$.targets'),
                coalesce(json_extract(payload,'$.failure_count'),attempts),coalesce(json_extract(payload,'$.last_failure'),'incomplete'),
                json_extract(payload,'$.failed_at') FROM memory_dream_clusters WHERE dream_id=?1
                AND (attempts>0 OR json_extract(payload,'$.failure_count')>0)
                ORDER BY (id=?2) DESC,id LIMIT ?3 OFFSET ?4").map_err(|e| e.to_string())?;
            let rows = stmt.query_map(params![id, active_cluster_id, limit.clamp(1, 50), offset], |row| Ok(DreamFailure {
                cluster_id: row.get(0)?, domain: row.get(1)?, targets: row.get(2)?, failures: row.get(3)?,
                reason: row.get(4)?, failed_at: row.get(5)?,
            })).map_err(|e| e.to_string())?.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())?;
            Ok(DreamFailurePage { total, rows, active_cluster_id, legacy })
        })
    }

    pub(crate) fn dream_validate_retry(&self, retry: &DreamRetry) -> Result<(), String> {
        self.with_read_connection(|conn| {
            let eligible = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM memory_dream_clusters c
                    JOIN memory_dream_jobs j ON j.dream_id=c.dream_id
                    JOIN memory_dream_work w ON w.id=c.dream_id
                    WHERE c.dream_id=?1 AND c.id=?2 AND j.plan_json=?3
                      AND coalesce(json_extract(c.payload,'$.failure_count'),c.attempts)=?4 AND ?4>0
                      AND coalesce(json_extract(w.payload,'$.dream_cluster'),c.id)=c.id)",
                params![retry.dream_id, retry.cluster_id, PLAN_MARKER, retry.failures], |row| row.get::<_, bool>(0))
                .map_err(|e| e.to_string())?;
            if !eligible { return Err("簇已处理、失败次数已变或另有中断中的簇，请刷新后重试".into()); }
            Ok(())
        })
    }

    pub(crate) fn dream_reset_retries(&self, id: &str) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        conn.execute("UPDATE memory_dream_clusters SET payload=json_set(payload,'$.failure_count',
            coalesce(json_extract(payload,'$.failure_count'),attempts)),attempts=0 WHERE dream_id=?1 AND attempts>0", [id])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub(crate) fn dream_finish_cluster(&self, scan: &Scan, active: &ActiveCluster, outcome: impl Into<ClusterOutcome>,
        run: &mut StoredRun, record: &mut dreaming::DreamRunRecord) -> Result<(), String> {
        let outcome = outcome.into();
        let complete = outcome == ClusterOutcome::Complete;
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(|e| e.to_string())?;
        let changed = if complete {
            tx.execute("DELETE FROM memory_dream_clusters WHERE id=?1 AND dream_id=?2 AND attempts=?3",
                params![active.id, scan.id, active.attempts])
        } else {
            let reason = if outcome == ClusterOutcome::InputRejected { "review" } else { "incomplete" };
            tx.execute("UPDATE memory_dream_clusters SET attempts=min(255,attempts+1),payload=json_set(payload,
                '$.failure_count',coalesce(json_extract(payload,'$.failure_count'),attempts)+1,
                '$.last_failure',?4,'$.failed_at',?5) WHERE id=?1 AND dream_id=?2 AND attempts=?3",
                params![active.id, scan.id, active.attempts, reason, chrono::Utc::now().to_rfc3339()])
        }.map_err(|e| e.to_string())?;
        if changed != 1 { return Err("该簇已被处理，未重复计数".into()); }
        if complete {
            for target in &active.cluster.targets {
                // A multi-label target counts once, only when every assigned
                // cluster completed by rule and the target was actually live.
                let local = run.local_reviewed_cluster == Some(active.id) && active.attempts == 0
                    && active.live.iter().any(|s| &s.view.id == target);
                let (remaining, only_local, shallow): (i64, bool, bool) = tx.query_row(
                    "UPDATE memory_dream_outstanding SET remaining=remaining-1, only_local=(only_local AND ?3)
                     WHERE dream_id=?1 AND memory_id=?2 AND remaining>0 RETURNING remaining,only_local,shallow",
                    params![scan.id, target, local], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?))).map_err(|e| e.to_string())?;
                if remaining != 0 { continue; }
                if only_local { record.summary.local_reviewed_targets += 1; }
                run.view.processed += 1;
                if !in_scan(&tx, scan, target)? { continue; }
                if let Some(source) = active.live.iter().find(|s| &s.view.id == target) {
                    dreaming::record_review(&tx, target, &source.signature, &scan.version,
                        crate::memory_dreaming::dream_recheck_at(&source.view, chrono::Utc::now(), shallow))?;
                }
            }
            record.clusters_reviewed += 1;
            if run.local_reviewed_cluster == Some(active.id) { record.summary.local_reviewed_clusters += 1; }
        }
        run.local_reviewed_cluster = None;
        run.view.activity = None;
        run.view.remaining = run.view.total.saturating_sub(run.view.processed);
        run.view.completed_batches = record.clusters_reviewed;
        run.view.cursor_batch = record.clusters_reviewed;
        run.dream_cluster = None;
        run.quality_reviewed.clear();
        refinement::publish_background(&tx, run, &[])?;
        dreaming::save_record_on(&tx, record)?;
        tx.commit().map_err(|e| e.to_string())
    }
}

fn in_scan(conn: &Connection, scan: &Scan, id: &str) -> Result<bool, String> {
    conn.query_row("SELECT EXISTS(SELECT 1 FROM memory_dream_inbox WHERE memory_id=?1 AND seq<=?2)",
        params![id, scan.ceiling], |row| row.get(0)).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory_dreaming::new_dream_record;
    use super::super::schema;

    fn insert(store: &TelemetryStore, count: usize) {
        store.conn.lock().unwrap().execute(
            "WITH RECURSIVE ids(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM ids WHERE n<?1)
             INSERT INTO local_memory_items(id,source_event_key,ordinal,memory,memory_type,durability,source,session_id,created_at,updated_at)
             SELECT 'm:'||n,'event:'||n,0,'A unique standalone memory number '||n,'fact','short_term','test','s:'||n,'now','now' FROM ids",
            [count],
        ).unwrap();
    }

    fn job(store: &TelemetryStore, id: &str) -> dreaming::DreamRunRecord {
        let record = new_dream_record(id.into(), "review_only".into());
        store.dream_job_start(&record).unwrap();
        record
    }

    #[test]
    fn dream_large_backlog_ignores_recall_only_peers_but_resolves_competing_pins() {
        let store = TelemetryStore::in_memory();
        insert(&store, 18_628);
        store.conn.lock().unwrap().execute_batch(
            "INSERT INTO memory_user_state_peer(device,memory_id,recall_count)
                SELECT 'recalls',id,1 FROM local_memory_items;
             INSERT INTO memory_importance(memory_id,pinned,pinned_updated_at,updated_at) VALUES
                ('m:1',1,'2026-01-01T00:00:00Z','now'), ('m:2',0,'2026-01-01T00:00:02Z','now');
             INSERT INTO memory_user_state_peer(device,memory_id,pinned,pinned_updated_at) VALUES
                ('peer','m:1',0,'2026-01-01T08:00:00.001+08:00'),
                ('peer','m:2',1,'2026-01-01T08:00:01+08:00'),
                ('peer','m:3',1,'2026-01-01T00:00:01Z');"
        ).unwrap();
        assert_eq!(store.dream_unreviewed_l1_count().unwrap(), 18_627);
        let report = store.dream_health(None).unwrap();
        assert_eq!((report.live_l1, report.pending_l1), (18_628, Some(18_627)));
    }

    #[test]
    fn dream_queue_v18_upgrade_preserves_pending_work_and_unknown_coverage() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE memory_dream_scans(after_seq INTEGER);
             CREATE TABLE memory_dream_outstanding(remaining INTEGER, only_local INTEGER);
             INSERT INTO memory_dream_scans VALUES(42);
             INSERT INTO memory_dream_outstanding VALUES(2,0);"
        ).unwrap();
        upgrade_v18(&conn).unwrap();
        upgrade_v18(&conn).unwrap();
        assert!(conn.query_row("SELECT after_seq=42 AND shortlist_json IS NULL FROM memory_dream_scans",
            [], |r| r.get::<_, bool>(0)).unwrap());
        assert!(conn.query_row("SELECT remaining=2 AND only_local=0 AND shallow=1 FROM memory_dream_outstanding",
            [], |r| r.get::<_, bool>(0)).unwrap());
    }

    #[test]
    fn dream_queue_preserves_prior_rule_cursor_but_not_a_changed_embedding() {
        let store = TelemetryStore::in_memory();
        insert(&store, 1);
        let diary = job(&store, "older");
        let current = store.dream_scan(&diary.id).unwrap();
        let legacy = {
            let conn = store.conn.lock().unwrap();
            let key = version_for_rules(&conn, "dream-cluster-v1").unwrap();
            conn.execute("UPDATE memory_dream_scans SET rule_version=?1 WHERE dream_id=?2",params![key, diary.id]).unwrap();
            key
        };
        let saved = store.dream_scan(&diary.id).unwrap();
        assert_eq!(saved.version, legacy);
        assert_ne!(saved.version, current.version);
        let page = store.dream_scan_page(&saved).unwrap();
        store.dream_enqueue_page(&saved, page.through, true, &[], &[], &diary).unwrap();
        store.app_setting_set("memory_semantic_embedding", &serde_json::json!({"model":"changed"})).unwrap();
        assert!(store.dream_scan(&diary.id).is_err());
    }

    #[test]
    fn dream_queue_v14_upgrade_seeds_existing_memory_and_keeps_legacy_plan() {
        let conn = schema::initialize_database(Connection::open_in_memory().unwrap()).unwrap();
        conn.execute_batch(
            "INSERT INTO local_memory_items(id,source_event_key,ordinal,memory,source,session_id,created_at,updated_at)
                 VALUES('older','event',0,'Legacy note','test','s','now','now');
             INSERT INTO memory_dream_runs(id,started_at,mode,status,summary_json)
                 VALUES('legacy','now','safe_auto','paused_user','{}');
             INSERT INTO memory_dream_jobs(dream_id,plan_json) VALUES('legacy','legacy-plan');
             DELETE FROM memory_dream_inbox;
             PRAGMA user_version=14;"
        ).unwrap();
        let store = TelemetryStore::from_connection(schema::initialize_database(conn).unwrap());
        assert_eq!(store.dream_unreviewed_l1_count().unwrap(), 1);
        assert_eq!(store.dream_job_plan("legacy").unwrap().as_deref(), Some("legacy-plan"));
        assert_eq!(store.dream_job_pending().unwrap().unwrap().status, "paused_user");
    }

    #[test]
    fn dream_queue_manual_decision_and_undo_need_no_full_inventory_snapshot() {
        use crate::memory_refinement::{RefinementAction, RefinementSelection};
        let store = TelemetryStore::in_memory();
        insert(&store, 1);
        let mut diary = job(&store, "page-review");
        let scan = store.dream_scan(&diary.id).unwrap();
        let page = store.dream_scan_page(&scan).unwrap();
        let memory = &page.targets[0];
        let cluster = Cluster { timeline_topic: None, domain: "unclassified".into(), members: vec![(memory.view.id.clone(), memory.signature.clone())],
            targets: vec![memory.view.id.clone()], cold: HashSet::new(), pairs: vec![] };
        diary.scanned_count = 1;
        diary.summary.total_clusters = 1;
        store.dream_enqueue_page(&scan, page.through, true, &[(1, cluster)], &[], &diary).unwrap();
        diary.refinement_run_id = Some(diary.id.clone());
        let mut run = store.create_paged_dream_work(&diary, scan.version.clone()).unwrap();
        let active = store.dream_next_cluster(&scan, None).unwrap().unwrap();
        run.dream_cluster = Some(active.id);
        run.inventory = active.live.clone();
        run.view.actions.push(RefinementAction {
            id: "decision".into(), kind: "rewrite".into(), originals: vec![memory.view.clone()],
            content: "A clearer fact".into(), memory_type: "fact".into(), durability: "short_term".into(),
            reason: "clarity".into(), evidence: vec!["source".into()], status: "pending".into(),
            message: None, recommended_source_id: None,
        });
        store.refinement_publish(&mut run, &[]).unwrap();
        store.dream_finish_cluster(&scan, &active, true, &mut run, &mut diary).unwrap();
        diary.status = "completed".into();
        store.dream_run_save(&diary).unwrap();
        assert!(store.dream_work_load(&diary.id).unwrap().inventory.is_empty());
        assert_eq!(store.dream_run_get(&diary.id).unwrap().unwrap().pending_review_count, 1);
        let applied = store.dream_apply_reviewed(&diary.id, vec![RefinementSelection {
            action_id: "decision".into(), content: None, domain_ids: None, conflict_source_id: None,
        }]).unwrap();
        assert_eq!(applied.view.actions[0].status, "applied");
        assert_eq!(store.dream_run_get(&diary.id).unwrap().unwrap().pending_review_count, 0);
        let undone = store.dream_undo_decision(&diary.id, "decision").unwrap();
        assert_eq!(undone.view.actions[0].status, "reverted");
        assert_eq!(store.local_l1_memory_snapshot().unwrap()[0].memory, memory.view.memory);
        assert!(store.refinement_history(None).unwrap().is_empty());
    }

    #[test]
    fn dream_queue_resumes_after_database_reopen_and_rejects_duplicate_page() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dream-queue.sqlite3");
        let open = || TelemetryStore::from_connection(schema::initialize_database(Connection::open(&path).unwrap()).unwrap());
        let store = open();
        insert(&store, PAGE_SIZE + 3);
        let mut diary = job(&store, "first");
        let scan = store.dream_scan(&diary.id).unwrap();
        let page = store.dream_scan_page(&scan).unwrap();
        assert_eq!(page.targets.len(), PAGE_SIZE);
        assert!(!page.last);
        let clean: Vec<_> = page.targets.iter().map(|m| (m.view.id.clone(), m.signature.clone(), None)).collect();
        diary.scanned_count = clean.len();
        store.dream_enqueue_page(&scan, page.through, false, &[], &clean, &diary).unwrap();
        assert!(store.dream_enqueue_page(&scan, page.through, false, &[], &clean, &diary).is_err());
        drop(store);
        let store = open();
        let resumed = store.dream_scan(&diary.id).unwrap();
        assert_eq!(resumed.after, page.through);
        assert_eq!(store.dream_job_pending().unwrap().unwrap().scanned_count, PAGE_SIZE);
        let rest = store.dream_scan_page(&resumed).unwrap();
        assert_eq!(rest.targets.len(), 3);
        assert!(rest.last);
        assert!(rest.targets.iter().all(|t| !clean.iter().any(|(id, _, _)| *id == t.view.id)));
    }

    #[test]
    fn dream_queue_new_changed_and_deleted_sources_do_not_move_into_an_active_window() {
        let store = TelemetryStore::in_memory();
        insert(&store, 3);
        let mut diary = job(&store, "first");
        let scan = store.dream_scan(&diary.id).unwrap();
        let page = store.dream_scan_page(&scan).unwrap();
        let clean: Vec<_> = page.targets.iter().map(|m| (m.view.id.clone(), m.signature.clone(), None)).collect();
        store.conn.lock().unwrap().execute_batch(
            "UPDATE local_memory_items SET memory='new version' WHERE id='m:1';
             DELETE FROM local_memory_items WHERE id='m:2';
             INSERT INTO local_memory_items(id,source_event_key,ordinal,memory,source,session_id,created_at,updated_at)
                VALUES('new','event:new',0,'another fact','test','new','now','now');"
        ).unwrap();
        store.dream_enqueue_page(&scan, page.through, true, &[], &clean, &diary).unwrap();
        diary.status = "completed".into();
        store.dream_run_save(&diary).unwrap();
        assert_eq!(store.dream_unreviewed_l1_count().unwrap(), 2);
        let next = job(&store, "second");
        let next_page = store.dream_scan_page(&store.dream_scan(&next.id).unwrap()).unwrap();
        let ids: HashSet<_> = next_page.targets.iter().map(|state| state.view.id.as_str()).collect();
        assert_eq!(ids, HashSet::from(["m:1", "new"]));
        assert_eq!(store.conn.lock().unwrap().query_row("SELECT count(*) FROM memory_dream_inbox", [], |row| row.get::<_,usize>(0)).unwrap(), 3);
    }

    #[test]
    fn dream_failed_clusters_are_scoped_and_reject_stale_retry_requests() {
        let store = TelemetryStore::in_memory();
        insert(&store, 2);
        let mut diary = job(&store, "failures");
        let scan = store.dream_scan(&diary.id).unwrap();
        let page = store.dream_scan_page(&scan).unwrap();
        let clusters: Vec<_> = page.targets.iter().map(|source| (1, Cluster {
            timeline_topic: None,
            domain: "work".into(), members: vec![(source.view.id.clone(), source.signature.clone())],
            targets: vec![source.view.id.clone()], cold: HashSet::new(), pairs: vec![],
        })).collect();
        diary.scanned_count = 2;
        diary.summary.total_clusters = 2;
        store.dream_enqueue_page(&scan, page.through, true, &clusters, &[], &diary).unwrap();
        diary.refinement_run_id = Some(diary.id.clone());
        let mut run = store.create_paged_dream_work(&diary, scan.version.clone()).unwrap();
        let first = store.dream_next_cluster(&scan, None).unwrap().unwrap();
        let mut target = DreamRetry { dream_id: diary.id.clone(), cluster_id: first.id, failures: 1 };
        assert!(store.dream_validate_retry(&target).is_err());
        store.dream_note_failure(&diary.id, first.id, "http_503").unwrap();
        let list = store.dream_failures(&diary.id, 0, 12).unwrap();
        assert_eq!((list.total, list.rows[0].failures, list.rows[0].targets), (1, 1, 1));
        assert_eq!(list.rows[0].reason, "http_503");
        assert!(store.dream_validate_retry(&target).is_ok());
        store.dream_finish_cluster(&scan, &first, false, &mut run, &mut diary).unwrap();
        assert!(store.dream_validate_retry(&target).is_err());
        target.failures = 2;
        assert!(store.dream_validate_retry(&target).is_ok());
        let other = store.dream_next_cluster(&scan, None).unwrap().unwrap();
        assert_ne!(other.id, first.id);
        run.dream_cluster = Some(other.id);
        store.refinement_publish(&mut run, &[]).unwrap();
        assert!(store.dream_validate_retry(&target).is_err());
        run.dream_cluster = None;
        store.refinement_publish(&mut run, &[]).unwrap();
        let retried = store.dream_next_cluster(&scan, Some(first.id)).unwrap().unwrap();
        store.dream_finish_cluster(&scan, &retried, true, &mut run, &mut diary).unwrap();
        assert_eq!(store.dream_failures(&diary.id, 0, 12).unwrap().total, 0);
        assert_eq!(store.dream_next_cluster(&scan, None).unwrap().unwrap().id, other.id);
        assert!(store.dream_validate_retry(&target).is_err());
    }

    #[test]
    fn dream_input_rejection_releases_cursor_and_retries_after_unvisited_clusters() {
        let store = TelemetryStore::in_memory();
        insert(&store, 2);
        let mut diary = job(&store, "input");
        let scan = store.dream_scan(&diary.id).unwrap();
        let page = store.dream_scan_page(&scan).unwrap();
        let clusters: Vec<_> = page.targets.iter().enumerate().map(|(index, source)| (index as u8, Cluster {
            timeline_topic: None,
            domain: "work".into(), members: vec![(source.view.id.clone(), source.signature.clone())],
            targets: vec![source.view.id.clone()], cold: HashSet::new(), pairs: vec![],
        })).collect();
        diary.scanned_count = 2;
        diary.summary.total_clusters = 2;
        store.dream_enqueue_page(&scan, page.through, true, &clusters, &[], &diary).unwrap();
        diary.refinement_run_id = Some(diary.id.clone());
        let mut run = store.create_paged_dream_work(&diary, scan.version.clone()).unwrap();
        let first = store.dream_next_cluster(&scan, None).unwrap().unwrap();
        run.dream_cluster = Some(first.id);
        run.view.activity = Some("review".into());
        store.refinement_publish(&mut run, &[]).unwrap();
        store.dream_finish_cluster(&scan, &first, ClusterOutcome::InputRejected, &mut run, &mut diary).unwrap();
        let mut resumed = store.dream_work_progress(&diary.id).unwrap();
        assert!(resumed.dream_cluster.is_none() && resumed.view.activity.is_none());
        assert_eq!((diary.clusters_reviewed, resumed.view.processed), (0, 0));
        assert_eq!(store.dream_unreviewed_l1_count().unwrap(), 2);
        let failures = store.dream_failures(&diary.id, 0, 10).unwrap();
        assert_eq!(failures.active_cluster_id, None);
        assert_eq!((failures.rows[0].reason.as_str(), failures.rows[0].failures), ("review", 1));
        let next = store.dream_next_cluster(&scan, resumed.dream_cluster).unwrap().unwrap();
        assert_ne!(next.id, first.id);
        let retry = DreamRetry { dream_id: diary.id.clone(), cluster_id: first.id, failures: 1 };
        store.dream_validate_retry(&retry).unwrap();
        let single = store.dream_next_cluster(&scan, Some(first.id)).unwrap().unwrap();
        assert_eq!(single.attempts, 1);
        resumed.dream_cluster = Some(single.id);
        store.dream_finish_cluster(&scan, &single, ClusterOutcome::InputRejected, &mut resumed, &mut diary).unwrap();
        assert!(store.dream_validate_retry(&retry).is_err());
        assert_eq!(store.dream_next_cluster(&scan, None).unwrap().unwrap().id, next.id);
        store.dream_finish_cluster(&scan, &next, true, &mut resumed, &mut diary).unwrap();
        let pending = store.dream_next_cluster(&scan, None).unwrap().unwrap();
        assert_eq!((pending.id, pending.attempts), (first.id, 2));
        assert_eq!(store.dream_unreviewed_l1_count().unwrap(), 1);
    }

    #[test]
    fn dream_queued_coverage_rechecks_only_degraded_targets_after_the_last_domain() {
        let store = TelemetryStore::in_memory();
        insert(&store, 2);
        let mut diary = job(&store, "coverage");
        let scan = store.dream_scan(&diary.id).unwrap();
        let page = store.dream_scan_page(&scan).unwrap();
        let cluster = |domain: &str, sources: &[MemoryState]| Cluster {
            timeline_topic: None,
            domain: domain.into(), members: sources.iter().map(|s| (s.view.id.clone(), s.signature.clone())).collect(),
            targets: sources.iter().map(|s| s.view.id.clone()).collect(), cold: HashSet::new(), pairs: vec![],
        };
        let clusters = [(0, cluster("first", &page.targets[..1])), (1, cluster("shared", &page.targets))];
        let shallow = HashSet::from([page.targets[0].view.id.clone()]);
        diary.scanned_count = 2;
        diary.summary.total_clusters = 2;
        store.dream_enqueue_page_with_coverage(&scan, page.through, true, &clusters, &[], &shallow, &mut diary).unwrap();
        diary.refinement_run_id = Some(diary.id.clone());
        let mut run = store.create_paged_dream_work(&diary, scan.version.clone()).unwrap();
        let first = store.dream_next_cluster(&scan, None).unwrap().unwrap();
        store.dream_finish_cluster(&scan, &first, true, &mut run, &mut diary).unwrap();
        assert_eq!(store.dream_unreviewed_l1_count().unwrap(), 2);
        let last = store.dream_next_cluster(&scan, None).unwrap().unwrap();
        let before = chrono::Utc::now();
        store.dream_finish_cluster(&scan, &last, true, &mut run, &mut diary).unwrap();
        let due = |id: &str| store.conn.lock().unwrap().query_row(
            "SELECT recheck_at FROM memory_dream_reviews WHERE memory_id=?1", [id], |r| r.get::<_, Option<i64>>(0),
        ).unwrap();
        let source = &page.targets[0].view;
        let check = due(&source.id).unwrap();
        assert!(check >= crate::memory_dreaming::dream_recheck_at(source, before, true).unwrap());
        assert!(check <= crate::memory_dreaming::dream_recheck_at(source, chrono::Utc::now(), true).unwrap());
        assert_eq!(due(&page.targets[1].view.id), None);
    }

    #[test]
    fn dream_queue_retry_orders_unvisited_clusters_first_and_only_checkpoints_last_domain() {
        let store = TelemetryStore::in_memory();
        insert(&store, 1);
        let mut diary = job(&store, "retry");
        let scan = store.dream_scan(&diary.id).unwrap();
        let page = store.dream_scan_page(&scan).unwrap();
        let source = &page.targets[0];
        let cluster = |domain: &str| Cluster {
            timeline_topic: None,
            domain: domain.into(), members: vec![(source.view.id.clone(), source.signature.clone())],
            targets: vec![source.view.id.clone()], cold: HashSet::new(), pairs: vec![],
        };
        diary.scanned_count = 1;
        diary.summary.total_clusters = 2;
        store.dream_enqueue_page(&scan, page.through, true, &[(0, cluster("first")), (1, cluster("second"))], &[], &diary).unwrap();
        diary.refinement_run_id = Some(diary.id.clone());
        let mut run = store.create_paged_dream_work(&diary, scan.version.clone()).unwrap();
        let first = store.dream_next_cluster(&scan, None).unwrap().unwrap();
        store.dream_finish_cluster(&scan, &first, false, &mut run, &mut diary).unwrap();
        let second = store.dream_next_cluster(&scan, None).unwrap().unwrap();
        assert_eq!(second.cluster.domain, "second");
        store.dream_finish_cluster(&scan, &second, true, &mut run, &mut diary).unwrap();
        assert_eq!(store.dream_unreviewed_l1_count().unwrap(), 1);
        let retry = store.dream_next_cluster(&scan, None).unwrap().unwrap();
        assert_eq!((retry.id, retry.attempts), (first.id, 1));
        store.dream_finish_cluster(&scan, &retry, true, &mut run, &mut diary).unwrap();
        assert_eq!(store.dream_unreviewed_l1_count().unwrap(), 0);
        assert!(store.dream_finish_cluster(&scan, &retry, true, &mut run, &mut diary).is_err());
        assert_eq!(diary.clusters_reviewed, 2);
        assert!(store.dream_next_cluster(&scan, None).unwrap().is_none());
    }
}
