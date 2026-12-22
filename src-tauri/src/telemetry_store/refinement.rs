//! Transactional refinement plans and per-action recovery. Only an explicit
//! deletion can clear unreferenced source text; apply/undo retain it.
#[cfg(test)]
#[path = "refinement_tests.rs"]
mod tests;
use super::{MemoryImportance, TelemetryStore};
use crate::memory_refinement::{self, AppliedChange, MemoryState, RefinementAction, RefinementDeleteSelection, RefinementHistorySnapshot, RefinementMemory, RefinementRun, RefinementSelection, StoredRun};
use rusqlite::{params, types::ValueRef, Connection, OptionalExtension};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

pub(super) fn initialize(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS memory_refinement_runs (
             id TEXT PRIMARY KEY, payload TEXT NOT NULL, view_json TEXT NOT NULL, updated_at TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS memory_refinement_inputs (
             run_id TEXT PRIMARY KEY REFERENCES memory_refinement_runs(id) ON DELETE CASCADE,
             payload TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS memory_refinement_reviews (
             memory_id TEXT PRIMARY KEY, signature TEXT NOT NULL,
             rule_version TEXT NOT NULL, reviewed_at TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS memory_refinement_edits (
             memory_id TEXT PRIMARY KEY, edited_at TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS memory_refinement_provenance (
             memory_id TEXT NOT NULL REFERENCES local_memory_items(id) ON DELETE CASCADE,
             source_id TEXT NOT NULL, payload TEXT NOT NULL,
             PRIMARY KEY(memory_id, source_id)
         );
         CREATE INDEX IF NOT EXISTS idx_memory_refinement_history
             ON memory_refinement_runs(updated_at DESC);",
    ).map_err(|error| error.to_string())
}

/// Index only pending sources, not whole run snapshots. Both reviewers share
/// this protection even though their history and review controls are separate.
pub(super) fn initialize_conflict_index(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS memory_review_conflict_sources (
            dreaming INTEGER NOT NULL, run_id TEXT NOT NULL, action_id TEXT NOT NULL,
            memory_id TEXT NOT NULL, signature TEXT NOT NULL,
            PRIMARY KEY(dreaming, run_id, action_id, memory_id)
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS idx_review_conflict_source ON memory_review_conflict_sources(memory_id, signature);"
    ).map_err(|e| e.to_string())?;
    for dreaming in [false, true] {
        let (work, inputs) = work_tables(dreaming);
        let owner = i64::from(dreaming);
        conn.execute_batch(&format!(
            "CREATE TRIGGER IF NOT EXISTS clear_{work}_conflicts AFTER DELETE ON {work}
             BEGIN DELETE FROM memory_review_conflict_sources WHERE dreaming={owner} AND run_id=OLD.id; END;
             INSERT OR IGNORE INTO memory_review_conflict_sources(dreaming,run_id,action_id,memory_id,signature)
             WITH pending AS MATERIALIZED (
                 SELECT w.id AS run_id, json_extract(a.value,'$.id') AS action_id,
                        json_extract(m.value,'$.id') AS memory_id
                   FROM {work} w, json_each(CASE WHEN json_valid(w.view_json) THEN w.view_json END,'$.actions') a,
                        json_each(a.value,'$.originals') m
                  WHERE json_extract(a.value,'$.kind')='conflict' AND json_extract(a.value,'$.status')='pending'
             )
             SELECT {owner}, p.run_id, p.action_id, p.memory_id, json_extract(item.value,'$.signature')
               FROM {inputs} i JOIN (SELECT DISTINCT run_id FROM pending) ids ON ids.run_id=i.run_id
               JOIN json_each(CASE WHEN json_valid(i.payload) THEN i.payload END,'$.inventory') item
               JOIN pending p ON p.run_id=i.run_id AND p.memory_id=json_extract(item.value,'$.view.id');"
        )).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn rows(conn: &Connection, sql: &str, id: &str) -> Result<Vec<Value>, String> {
    let mut statement = conn.prepare(sql).map_err(|error| error.to_string())?;
    let names: Vec<_> = statement.column_names().iter().map(|name| name.to_string()).collect();
    let mut cursor = statement.query([id]).map_err(|error| error.to_string())?;
    let mut result = Vec::new();
    while let Some(row) = cursor.next().map_err(|error| error.to_string())? {
        let mut object = Map::new();
        for (index, name) in names.iter().enumerate() {
            let value = match row.get_ref(index).map_err(|error| error.to_string())? {
                ValueRef::Null => Value::Null,
                ValueRef::Integer(value) => json!(value),
                ValueRef::Real(value) => json!(value),
                ValueRef::Text(value) => json!(std::str::from_utf8(value).map_err(|error| error.to_string())?),
                ValueRef::Blob(_) => return Err("精炼记录不支持二进制字段".into()),
            };
            object.insert(name.clone(), value);
        }
        result.push(Value::Object(object));
    }
    Ok(result)
}

fn string(row: &Value, field: &str) -> String {
    row.get(field).and_then(Value::as_str).unwrap_or_default().to_string()
}

pub(super) fn digest(value: &impl serde::Serialize) -> Result<String, String> {
    Ok(super::hex(&Sha256::digest(serde_json::to_vec(value).map_err(|error| error.to_string())?)))
}

pub(super) fn snapshot(conn: &Connection, id: &str) -> Result<Option<MemoryState>, String> {
    snapshot_with_details(conn, id, true)
}

fn snapshot_with_details(conn: &Connection, id: &str, details: bool) -> Result<Option<MemoryState>, String> {
    let Some(row) = rows(conn, "SELECT * FROM local_memory_items WHERE id = ?1", id)?.pop() else { return Ok(None) };
    let domains = rows(conn, "SELECT * FROM local_memory_domains WHERE memory_id = ?1 ORDER BY domain_id, source", id)?;
    let importance = if details { rows(conn, "SELECT * FROM memory_importance WHERE memory_id = ?1", id)? } else { Vec::new() };
    let manual: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM memory_refinement_edits WHERE memory_id = ?1)", [id], |row| row.get(0))
        .map_err(|error| error.to_string())?;
    // Peer-only pins have no local score row. Use the same instant-based
    // decision for context, publication and transactional apply as for delete.
    let protected = row["user_defined"].as_i64().unwrap_or(0) != 0 || manual
        || pinned_memory_ids(conn, &[id.to_owned()])?.contains(id)
        // Before explicit edit tracking existed, conservative protection of
        // locally modified rows is preferable to rewriting a user's edit.
        || row["created_at"] != row["updated_at"]
        || id.starts_with("local-l1:refined:") || id.starts_with("local-l1:restored:");
    let signature = digest(&(&row, &domains, manual, protected))?;
    let domain_ids = domains.iter().map(|domain| string(domain, "domain_id")).collect::<HashSet<_>>().into_iter().collect();
    Ok(Some(MemoryState {
        view: RefinementMemory {
            id: id.to_string(), memory: string(&row, "memory"), memory_type: string(&row, "memory_type"),
            durability: string(&row, "durability"), source: string(&row, "source"), session_id: string(&row, "session_id"),
            source_event_key: string(&row, "source_event_key"), ordinal: row["ordinal"].as_i64().unwrap_or_default(),
            event_time: row["event_time"].as_str().map(str::to_string), updated_at: string(&row, "updated_at"),
            domains: domain_ids, source_excerpt: None,
        },
        row, domains, importance, signature, protected,
        provenance: if details { rows(conn, "SELECT * FROM memory_refinement_provenance WHERE memory_id = ?1 ORDER BY source_id", id)? } else { Vec::new() },
        layers: if details { rows(conn, "SELECT * FROM memory_layer_sources WHERE source_layer = 'l1' AND source_id = ?1 ORDER BY document_id", id)? } else { Vec::new() },
    }))
}

// The transaction logic is shared, but each workload owns separate records.
fn work_tables(dreaming: bool) -> (&'static str, &'static str) {
    if dreaming { ("memory_dream_work", "memory_dream_work_inputs") }
    else { ("memory_refinement_runs", "memory_refinement_inputs") }
}

fn save_with_serialized_inputs(conn: &Connection, run: &StoredRun, payload: &str, view_json: &str, inputs_json: Option<&str>) -> Result<(), String> {
    let (work, inputs) = work_tables(run.dreaming);
    conn.execute(
        &format!("INSERT INTO {work}(id, payload, view_json, updated_at) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(id) DO UPDATE SET payload = excluded.payload, view_json = excluded.view_json, updated_at = excluded.updated_at"),
        params![run.view.id, payload, view_json, run.view.updated_at],
    ).map_err(|error| error.to_string())?;
    let has_inputs: bool = conn.query_row(&format!("SELECT EXISTS(SELECT 1 FROM {inputs} WHERE run_id = ?1)"),
        [&run.view.id], |row| row.get(0)).map_err(|error| error.to_string())?;
    if !has_inputs {
        let serialized;
        let inputs_payload = match inputs_json {
            Some(existing) => existing,
            None => {
                // Immutable whole-library data is serialized once, not every four-item
                // checkpoint. Polling/history reads only the public view projection.
                let inputs = json!({"inventory": run.inventory, "tasks": run.tasks,
                    "task_domains": run.task_domains, "task_targets": run.task_targets,
                    "targets": run.targets, "review_version": run.review_version});
                serialized = serde_json::to_string(&inputs).map_err(|error| error.to_string())?;
                &serialized
            }
        };
        conn.execute(&format!("INSERT INTO {inputs}(run_id, payload) VALUES (?1, ?2)"),
            params![run.view.id, inputs_payload])
            .map_err(|error| error.to_string())?;
    }
    sync_conflict_index(conn, run)?;
    if run.dreaming { super::dreaming::update_review_counts_on(conn, &run.view)?; }
    Ok(())
}

fn save(conn: &Connection, run: &StoredRun) -> Result<(), String> {
    let payload = serde_json::to_string(run).map_err(|error| error.to_string())?;
    let view_json = serde_json::to_string(&run.view).map_err(|error| error.to_string())?;
    save_with_serialized_inputs(conn, run, &payload, &view_json, None)
}

#[derive(serde::Deserialize)]
struct StoredInputs {
    inventory: Vec<MemoryState>,
    tasks: Vec<Vec<usize>>,
    targets: HashSet<usize>,
    review_version: String,
    #[serde(default)]
    task_domains: Vec<String>,
    #[serde(default)]
    task_targets: Vec<Vec<usize>>,
}

#[derive(serde::Deserialize)]
struct InventoryOnlyInputs {
    inventory: Vec<MemoryState>,
}

fn parse_stored_run(payload: &str, inputs: &str) -> Result<StoredRun, String> {
    let mut run: StoredRun = serde_json::from_str(payload).map_err(|error| format!("精炼记录损坏：{error}"))?;
    let inputs: StoredInputs = serde_json::from_str(inputs).map_err(|error| format!("精炼输入损坏：{error}"))?;
    run.inventory = inputs.inventory;
    run.tasks = inputs.tasks;
    run.task_domains = inputs.task_domains;
    run.task_targets = inputs.task_targets;
    run.targets = inputs.targets;
    run.review_version = inputs.review_version;
    memory_refinement::normalize_notices(&mut run.view);
    Ok(run)
}

fn load_progress_for_mutation(conn: &Connection, id: &str, dreaming: bool) -> Result<StoredRun, String> {
    let (work, inputs) = work_tables(dreaming);
    let payload: String = conn.query_row(
        &format!("SELECT r.payload FROM {work} r
         WHERE r.id = ?1 AND EXISTS(SELECT 1 FROM {inputs} i WHERE i.run_id = r.id)"),
        [id], |row| row.get(0),
    ).optional().map_err(|error| error.to_string())?.ok_or("未找到完整的记忆精炼记录")?;
    let mut run: StoredRun = serde_json::from_str(&payload).map_err(|error| format!("精炼记录损坏：{error}"))?;
    memory_refinement::normalize_notices(&mut run.view);
    Ok(run)
}

// All names passed here are internal constants, never model or WebView input.
fn insert_row(conn: &Connection, table: &str, value: &Value) -> Result<(), String> {
    let object = value.as_object().ok_or("无效的精炼恢复记录")?;
    let columns: Vec<_> = object.keys().map(|key| format!("\"{key}\"")).collect();
    let placeholders: Vec<_> = (1..=columns.len()).map(|index| format!("?{index}")).collect();
    let values: Vec<rusqlite::types::Value> = object.values().map(|value| match value {
        Value::Null => rusqlite::types::Value::Null,
        Value::Number(number) if number.is_i64() => rusqlite::types::Value::Integer(number.as_i64().unwrap_or_default()),
        Value::Number(number) => rusqlite::types::Value::Real(number.as_f64().unwrap_or_default()),
        Value::String(text) => rusqlite::types::Value::Text(text.clone()),
        _ => rusqlite::types::Value::Text(value.to_string()),
    }).collect();
    conn.execute(&format!("INSERT OR REPLACE INTO {table} ({}) VALUES ({})", columns.join(","), placeholders.join(",")),
        rusqlite::params_from_iter(values)).map_err(|error| error.to_string())?;
    Ok(())
}

pub(super) fn mark_edited(conn: &Connection, id: &str, now: &str) -> Result<(), String> {
    conn.execute("INSERT OR REPLACE INTO memory_refinement_edits(memory_id, edited_at) VALUES (?1, ?2)", params![id, now])
        .map_err(|error| error.to_string())?;
    Ok(())
}

fn remove(conn: &Connection, id: &str, now: &str) -> Result<(), String> {
    super::l1_sync::mark_deleted(conn, id, now).map(|_| ())
}

pub(super) fn pinned_memory_ids(conn: &Connection, ids: &[String]) -> Result<HashSet<String>, String> {
    if ids.is_empty() { return Ok(HashSet::new()); }
    let placeholders = (1..=ids.len()).map(|index| format!("?{index}")).collect::<Vec<_>>().join(",");
    // Include peer-only states when no local score exists. Parse actual instants
    // so Z/offset and fractional-second formats cannot reverse pin/unpin order.
    let mut statement = conn.prepare(&format!(
        "SELECT i.memory_id, i.pinned, i.pinned_updated_at, 1 AS local_state, i.rowid AS entry_order
           FROM memory_importance i JOIN local_memory_items m ON m.id = i.memory_id
          WHERE i.memory_id IN ({placeholders})
         UNION ALL
         SELECT p.memory_id, p.pinned, p.pinned_updated_at, 0, p.rowid
           FROM memory_user_state_peer p JOIN local_memory_items m ON m.id = p.memory_id
          WHERE p.memory_id IN ({placeholders})
         ORDER BY local_state DESC, entry_order ASC",
    )).map_err(|error| error.to_string())?;
    let rows = statement.query_map(rusqlite::params_from_iter(ids.iter()), |row| Ok((
        row.get::<_, String>(0)?, row.get::<_, i64>(1)? != 0, row.get::<_, Option<String>>(2)?,
    ))).map_err(|error| error.to_string())?;
    let mut decisions = HashMap::<String, (bool, Option<chrono::DateTime<chrono::FixedOffset>>)>::new();
    for row in rows {
        let (id, pinned, timestamp) = row.map_err(|error| error.to_string())?;
        let at = timestamp.as_deref().map(chrono::DateTime::parse_from_rfc3339).transpose()
            .map_err(|_| "置顶状态时间无效，删除未执行，请重新确认置顶状态".to_string())?;
        let replace = decisions.get(&id).is_none_or(|(current_pin, current_at)| match (&at, current_at) {
            (Some(new), Some(old)) => new > old,
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => pinned && !*current_pin,
        });
        if replace { decisions.insert(id, (pinned, at)); }
    }
    Ok(decisions.into_iter().filter_map(|(id, (pinned, _))| pinned.then_some(id)).collect())
}

fn copy_user_state(conn: &Connection, id: &str, state: &MemoryImportance, now: &str) -> Result<(), String> {
    conn.execute(
        "INSERT INTO memory_importance(memory_id, pinned, pinned_updated_at, recall_count, recall_updated_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?5)
         ON CONFLICT(memory_id) DO UPDATE SET pinned=excluded.pinned, pinned_updated_at=excluded.pinned_updated_at,
             recall_count=excluded.recall_count, recall_updated_at=excluded.recall_updated_at, updated_at=excluded.updated_at",
        params![id, state.pinned, state.pinned_updated_at.as_deref().unwrap_or(now), state.recall_count, now],
    ).map_err(|error| error.to_string())?;
    Ok(())
}

fn create_refined_copy(
    conn: &Connection, original: &MemoryState, content: &str, memory_type: &str, durability: &str, now: &str,
) -> Result<String, String> {
    let id = format!("local-l1:refined:{}", uuid::Uuid::new_v4());
    let mut row = original.row.clone();
    row["id"] = json!(id);
    row["source_event_key"] = json!(format!("refinement:{}", uuid::Uuid::new_v4()));
    row["ordinal"] = json!(0);
    row["origin_device"] = Value::Null;
    row["memory"] = json!(content);
    row["memory_type"] = json!(memory_type);
    row["durability"] = json!(durability);
    row["updated_at"] = json!(now);
    insert_row(conn, "local_memory_items", &row)?;
    for importance in &original.importance {
        let mut importance = importance.clone(); importance["memory_id"] = json!(id);
        insert_row(conn, "memory_importance", &importance)?;
    }
    if let Some(effective) = super::memory_queries::importance_records_on(conn, &[original.view.id.clone()])?.into_iter().next() {
        copy_user_state(conn, &id, &effective, now)?;
    }
    mark_edited(conn, &id, now)?;
    Ok(id)
}

fn inherit_sources(conn: &Connection, keep_id: &str, memories: &[MemoryState]) -> Result<(), String> {
    for memory in memories {
        conn.execute(
            "INSERT OR IGNORE INTO memory_refinement_provenance(memory_id, source_id, payload) VALUES (?1, ?2, ?3)",
            params![keep_id, memory.view.id, serde_json::to_string(&memory.view).map_err(|error| error.to_string())?],
        ).map_err(|error| error.to_string())?;
        for provenance in &memory.provenance {
            let mut provenance = provenance.clone(); provenance["memory_id"] = json!(keep_id);
            insert_row(conn, "memory_refinement_provenance", &provenance)?;
        }
        for domain in &memory.domains {
            conn.execute(
                "INSERT OR IGNORE INTO local_memory_domains(memory_id, domain_id, weight, source, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![keep_id, string(domain, "domain_id"), domain["weight"].as_f64().unwrap_or(0.0),
                    string(domain, "source"), string(domain, "created_at"), string(domain, "updated_at")],
            ).map_err(|error| error.to_string())?;
        }
        for layer in &memory.layers {
            conn.execute("INSERT OR IGNORE INTO memory_layer_sources(document_id, source_layer, source_id) VALUES (?1, 'l1', ?2)",
                params![string(layer, "document_id"), keep_id]).map_err(|error| error.to_string())?;
        }
    }
    Ok(())
}

fn replace_refinement_domains(conn: &Connection, memory_id: &str, domain_ids: &[String], now: &str) -> Result<(), String> {
    let mut ids = domain_ids.iter().map(|id| super::domain_merge::resolve(conn,id)?
        .ok_or_else(|| "选择的标签已不存在，请刷新标签列表后重试".to_string())).collect::<Result<Vec<_>,String>>()?;
    ids.sort();
    ids.dedup();
    if ids.contains(&"unclassified".to_string()) && ids.len() > 1 {
        return Err("未分类不能与其他标签同时选择，请重新选择标签".into());
    }
    for id in &ids {
        let exists: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM memory_domains WHERE id = ?1)", [id], |row| row.get(0))
            .map_err(|error| error.to_string())?;
        if !exists { return Err("选择的标签已不存在，请刷新标签列表后重试".into()); }
    }
    if ids.is_empty() {
        let fallback: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM memory_domains WHERE id = 'unclassified')", [], |row| row.get(0))
            .map_err(|error| error.to_string())?;
        if fallback { ids.push("unclassified".into()); }
    }
    conn.execute("DELETE FROM local_memory_domains WHERE memory_id = ?1", [memory_id]).map_err(|error| error.to_string())?;
    for id in ids {
        conn.execute(
            "INSERT INTO local_memory_domains(memory_id, domain_id, weight, source, created_at, updated_at)
             VALUES (?1, ?2, ?3, 'manual', ?4, ?4)",
            params![memory_id, id, if id == "unclassified" { 0.0 } else { 1.0 }, now],
        ).map_err(|error| error.to_string())?;
    }
    let (memory, memory_type, durability): (String, String, String) = conn.query_row(
        "SELECT memory, memory_type, durability FROM local_memory_items WHERE id = ?1", [memory_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).map_err(|error| error.to_string())?;
    let hash = super::memory_domain_content_hash(&memory, &memory_type, &durability);
    conn.execute(
        "INSERT INTO memory_domain_classification_state(memory_id, content_hash, classified_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(memory_id) DO UPDATE SET content_hash = excluded.content_hash, classified_at = excluded.classified_at",
        params![memory_id, hash, now],
    ).map_err(|error| error.to_string())?;
    Ok(())
}

fn saved_progress(conn: &Connection, id: &str, dreaming: bool) -> Result<Option<StoredRun>, String> {
    let (work, _) = work_tables(dreaming);
    let payload: Option<String> = conn.query_row(&format!("SELECT payload FROM {work} WHERE id = ?1"), [id], |row| row.get(0))
        .optional().map_err(|error| error.to_string())?;
    payload.map(|payload| serde_json::from_str(&payload).map_err(|error| error.to_string())).transpose()
}

fn sync_conflict_index(conn: &Connection, run: &StoredRun) -> Result<(), String> {
    let conflicts: Vec<_> = run.view.actions.iter().filter(|a| a.kind == "conflict").collect();
    if conflicts.is_empty() { return Ok(()); }
    // Only publication can introduce new proposals. Decision-only saves omit
    // the inventory and can only retire existing entries.
    let signatures: HashMap<_, _> = run.inventory.iter()
        .map(|state| (state.view.id.as_str(), state.signature.as_str()))
        .chain(run.dream_sources.iter().map(|(id, sig)| (id.as_str(), sig.as_str()))).collect();
    for action in conflicts {
        if action.status != "pending" {
            conn.execute("DELETE FROM memory_review_conflict_sources WHERE dreaming=?1 AND run_id=?2 AND action_id=?3",
                params![run.dreaming, run.view.id, action.id]).map_err(|e| e.to_string())?;
        } else if !signatures.is_empty() {
            for source in &action.originals {
                let signature = signatures.get(source.id.as_str()).ok_or("冲突来源缺少版本信息")?;
                conn.execute("INSERT OR IGNORE INTO memory_review_conflict_sources
                    (dreaming, run_id, action_id, memory_id, signature) VALUES (?1,?2,?3,?4,?5)",
                    params![run.dreaming, run.view.id, action.id, source.id, signature]).map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(())
}

fn blocked_by_pending_conflict(conn: &Connection, state: &MemoryState) -> Result<bool, String> {
    conn.query_row("SELECT EXISTS(SELECT 1 FROM memory_review_conflict_sources WHERE memory_id=?1 AND signature=?2)",
        params![state.view.id, state.signature], |row| row.get(0)).map_err(|e| e.to_string())
}

// A conflict blocks other changes, but cannot block its own adjudication.
// Never exclude another action, a different run or a manual review.
fn other_conflict(conn: &Connection, state: &MemoryState, run: &str, action: &str) -> Result<bool, String> {
    conn.query_row("SELECT EXISTS(SELECT 1 FROM memory_review_conflict_sources
        WHERE memory_id=?1 AND signature=?2 AND NOT (dreaming=1 AND run_id=?3 AND action_id=?4))",
        params![state.view.id, state.signature, run, action], |row| row.get(0)).map_err(|e| e.to_string())
}

fn still_cold(conn: &Connection, state: &MemoryState) -> Result<bool, String> {
    // An imported peer signal may precede creation of a local importance row.
    let recalled: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM memory_importance WHERE memory_id=?1 AND recall_count > 0)
             OR EXISTS(SELECT 1 FROM memory_user_state_peer WHERE memory_id=?1 AND recall_count > 0)",
        [&state.view.id], |row| row.get(0),
    ).map_err(|e| e.to_string())?;
    let pinned = pinned_memory_ids(conn, std::slice::from_ref(&state.view.id))?.contains(&state.view.id);
    Ok(crate::memory_dreaming::is_cold_session(state, i64::from(recalled), pinned))
}

fn merge_review_decisions(worker: &mut StoredRun, saved: StoredRun) {
    // Publication is on the hot path for every group. Match by ID once rather
    // than scanning the entire growing list for each persisted decision.
    let mut positions: HashMap<_, _> = worker.view.actions.iter().enumerate()
        .map(|(index, action)| (action.id.clone(), index)).collect();
    for reviewed in saved.view.actions {
        if let Some(&index) = positions.get(&reviewed.id) {
            if reviewed.status != "pending" || reviewed.recommended_source_id.is_some() {
                worker.view.actions[index] = reviewed;
            }
        } else {
            positions.insert(reviewed.id.clone(), worker.view.actions.len());
            worker.view.actions.push(reviewed);
        }
    }
    // Only review transactions create recovery journals. Move the authoritative
    // journal into the worker instead of duplicating all before/after snapshots.
    worker.changes = saved.changes;
    for warning in &saved.view.warnings {
        // Analysis owns the current semantic outcome and history counters.
        // An apply/index notice based on an older view cannot revive a fault
        // that the latest query has already recovered from.
        if worker.semantic_progress.is_some() && memory_refinement::is_semantic_review_notice(warning) { continue; }
        if !worker.view.warnings.contains(warning) && worker.view.warnings.len() < 30 {
            worker.view.warnings.push(warning.clone());
        }
    }
}

pub(super) fn publish_background(conn: &Connection, run: &mut StoredRun, checked: &[usize]) -> Result<(), String> {
    let saved = saved_progress(conn, &run.view.id, run.dreaming)?.ok_or("精炼记录已删除或不存在，停止保存旧任务进度")?;
    let published_ids: HashSet<_> = saved.view.actions.iter().map(|action| action.id.clone()).collect();
    merge_review_decisions(run, saved);
    if run.dreaming {
        let mut suppressed = HashSet::new();
        for action in &run.view.actions {
            if action.status == "pending" && !published_ids.contains(&action.id) && super::dream_feedback::rejected(conn, action)? {
                suppressed.insert(action.id.clone());
            }
        }
        run.view.actions.retain(|a| !suppressed.contains(&a.id));
    }
    // The request may have been in flight while another review edited/deleted
    // its source. Publish those new proposals as stale instead of actionable.
    let inventory = &run.inventory;
    for action in &mut run.view.actions {
        if action.status != "pending" || published_ids.contains(&action.id) { continue; }
        let mut valid = true;
        for original in &action.originals {
            let expected = inventory.iter().find(|memory| memory.view.id == original.id);
            match snapshot(conn, &original.id)? {
                Some(current) if !current.protected && expected.is_some_and(|memory| memory.signature == current.signature) => {},
                _ => { valid = false; break; }
            }
        }
        if valid && run.dream_cluster.is_some() {
            for original in &action.originals {
                if let Some(state) = inventory.iter().find(|memory| memory.view.id == original.id) {
                    run.dream_sources.entry(original.id.clone()).or_insert_with(|| state.signature.clone());
                }
            }
        }
        if !valid {
            action.status = "stale".into();
            action.message = Some("来源在分析期间已修改或删除，本建议未应用".into());
        }
    }
    for &index in checked {
        let memory = &run.inventory[index];
        let now = chrono::Utc::now();
        if run.dreaming {
            // A resumed v14 worker might otherwise reinstate a checkpoint
            // invalidated by an inbox trigger while the model was running.
            if snapshot_with_details(conn, &memory.view.id, false)?.is_none_or(|current| current.signature != memory.signature) {
                continue;
            }
            super::dreaming::record_review(conn, &memory.view.id, &memory.signature, &run.review_version,
                crate::memory_dreaming::dream_recheck_at(&memory.view, now, false))?;
        } else {
            conn.execute(
                "INSERT OR REPLACE INTO memory_refinement_reviews(memory_id, signature, rule_version, reviewed_at)
                 SELECT ?1, ?2, ?3, ?4 WHERE EXISTS(SELECT 1 FROM local_memory_items WHERE id = ?1)",
                params![memory.view.id, memory.signature, run.review_version, now.to_rfc3339()],
            ).map_err(|error| error.to_string())?;
        }
    }
    run.view.updated_at = chrono::Utc::now().to_rfc3339();
    memory_refinement::normalize_notices(&mut run.view);
    save(conn, run)
}

// A stopped or completed autonomous job must never leave a human task. This
// runs in the same transaction as finishing the queue and retiring its inputs.
pub(super) fn close_automatic_work(conn: &Connection, id: &str) -> Result<(), String> {
    if !super::dreaming::autonomous_on(conn, id)? { return Ok(()); }
    let Some(mut run) = saved_progress(conn, id, true)? else { return Ok(()) };
    let mut changed = !run.dream_deferred.is_empty();
    run.dream_deferred.clear();
    for action in &mut run.view.actions {
        if action.status == "pending" {
            action.status = "kept".into();
            action.message = None;
            changed = true;
        }
    }
    if changed {
        run.view.updated_at = chrono::Utc::now().to_rfc3339();
        save(conn, &run)?;
    }
    let kept = run.view.actions.iter().filter(|a| a.status == "kept").count();
    conn.execute("UPDATE memory_dream_runs SET pending_review_count=0, conflicts_count=0,
        summary_json=json_set(summary_json,'$.auto_kept',?2) WHERE refinement_run_id=?1",
        params![id, kept]).map_err(|e| e.to_string())?;
    Ok(())
}

fn history_snapshot(conn: &Connection) -> Result<RefinementHistorySnapshot, String> {
    let mut statement = conn.prepare("SELECT id, updated_at FROM memory_refinement_runs ORDER BY id")
        .map_err(|error| error.to_string())?;
    let rows = statement.query_map([], |row| Ok((row.get::<_,String>(0)?, row.get::<_,String>(1)?)))
        .map_err(|error| error.to_string())?.collect::<Result<Vec<_>, _>>().map_err(|error| error.to_string())?;
    Ok(RefinementHistorySnapshot { count: rows.len(), revision: digest(&rows)? })
}

fn ensure_history_sync_compatibility(conn: &Connection, id: Option<&str>) -> Result<(), String> {
    // Journals may be the only source of a pre-versioned result's identity
    // upgrade. Clearing history cannot silently discard that sync information.
    let legacy: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM memory_refinement_runs r,
             json_each(r.payload, '$.changes') c, json_each(c.value, '$.after') a
             JOIN local_memory_items m ON m.id=json_extract(a.value, '$.view.id')
         WHERE (?1 IS NULL OR r.id=?1) AND m.user_defined=0 AND m.origin_device IS NULL
           AND m.id NOT LIKE 'local-l1:refined:%' AND m.id NOT LIKE 'local-l1:restored:%'
           AND NOT EXISTS(SELECT 1 FROM l1_deletion_tombstones t WHERE t.memory_id=m.id))",
        [id], |row| row.get(0),
    ).map_err(|error| error.to_string())?;
    if legacy { return Err("历史包含尚未完成同步升级的旧版精炼结果；请先完成一次云同步再清理记录，避免丢失兼容信息".into()); }
    Ok(())
}

#[derive(Clone, Copy)]
enum ApplyScope<'a> {
    Manual,
    DreamDecision,
    DreamReplacement,
    DreamAutoConflict,
    DreamAutomatic(&'a [String]),
}

#[derive(Clone, Copy)]
enum UndoScope<'a> {
    ManualRun,
    DreamAutomatic,
    DreamDecision(&'a str),
}

/// Ids referenced as `$.changes[*].after[*].view.id` by a stored refinement or
/// Dreaming payload. Mirrors SQLite json_each: arrays yield their elements,
/// objects their member values, and other shapes nothing. Malformed JSON is an
/// error, as it was when json_each read the payload.
fn refinement_after_ids(payload: &str) -> Result<Vec<String>, String> {
    fn members(value: Option<&Value>) -> Vec<&Value> {
        match value {
            Some(Value::Array(items)) => items.iter().collect(),
            Some(Value::Object(map)) => map.values().collect(),
            _ => Vec::new(),
        }
    }
    let root: Value = serde_json::from_str(payload).map_err(|error| format!("精炼记录 JSON 已损坏：{error}"))?;
    let mut ids = Vec::new();
    for change in members(root.get("changes")) {
        for after in members(change.get("after")) {
            if let Some(id) = after.get("view").and_then(|view| view.get("id")).and_then(Value::as_str) {
                ids.push(id.to_string());
            }
        }
    }
    Ok(ids)
}

impl TelemetryStore {
    fn refinement_inventory_index(&self, id: &str, dreaming: bool) -> Result<HashMap<String, MemoryState>, String> {
        let (work, inputs) = work_tables(dreaming);
        let raw: String = self.with_read_connection(|conn| {
            conn.query_row(
                &format!("SELECT i.payload FROM {inputs} i
                 JOIN {work} r ON r.id = i.run_id WHERE i.run_id = ?1"),
                [id], |row| row.get(0),
            ).optional().map_err(|error| error.to_string())?.ok_or_else(|| "未找到完整的记忆精炼记录".to_string())
        })?;
        // Immutable snapshot JSON is parsed outside SQLite locks so mutations
        // never stall readers or other writers on multi-megabyte deserialization.
        let inputs: InventoryOnlyInputs = serde_json::from_str(&raw).map_err(|error| format!("精炼输入损坏：{error}"))?;
        Ok(inputs.inventory.into_iter().map(|state| (state.view.id.clone(), state)).collect())
    }

    pub(crate) fn refinement_history_snapshot(&self) -> Result<RefinementHistorySnapshot, String> {
        self.with_read_connection(|conn| history_snapshot(conn))
    }

    pub(crate) fn refinement_clear(&self, expected_revision: &str) -> Result<usize, String> {
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(|error| error.to_string())?;
        if history_snapshot(&tx)?.revision != expected_revision {
            return Err("历史记录在确认期间已更新，未清空；请重新确认全部记录范围".into());
        }
        ensure_history_sync_compatibility(&tx, None)?;
        tx.execute("DELETE FROM memory_refinement_inputs", []).map_err(|error| error.to_string())?;
        let deleted = tx.execute("DELETE FROM memory_refinement_runs", []).map_err(|error| error.to_string())?;
        tx.commit().map_err(|error| error.to_string())?;
        Ok(deleted)
    }

    /// Creation is explicit. Progress saves cannot recreate a forgotten run.
    pub(crate) fn refinement_create(&self, run: &StoredRun) -> Result<(), String> {
        self.create_work(run, None)
    }

    pub(crate) fn create_paged_dream_work(&self, record: &super::dreaming::DreamRunRecord, version: String) -> Result<StoredRun, String> {
        let mut run = empty_work(None, true, true, Vec::new(), HashSet::new(), 0, version);
        run.view.id = record.id.clone();
        run.view.total = record.scanned_count;
        run.view.processed = record.skipped_clean_count;
        run.view.remaining = run.view.total.saturating_sub(run.view.processed);
        run.view.total_batches = record.summary.total_clusters;
        self.create_dream_work(&run, super::dream_queue::PLAN_MARKER, record)?;
        Ok(run)
    }

    pub(crate) fn create_dream_work(&self, run: &StoredRun, plan_json: &str, record: &super::dreaming::DreamRunRecord) -> Result<(), String> {
        if !run.dreaming || record.id != run.view.id { return Err("梦境计划与工作记录不一致".into()); }
        self.create_work(run, Some((plan_json, record)))
    }

    fn create_work(&self, run: &StoredRun, plan: Option<(&str, &super::dreaming::DreamRunRecord)>) -> Result<(), String> {
        // Serialize immutable snapshot JSON before acquiring the writer mutex.
        let payload = serde_json::to_string(run).map_err(|error| error.to_string())?;
        let view_json = serde_json::to_string(&run.view).map_err(|error| error.to_string())?;
        let inputs = json!({"inventory": run.inventory, "tasks": run.tasks,
            "task_domains": run.task_domains, "task_targets": run.task_targets,
            "targets": run.targets, "review_version": run.review_version});
        let inputs_json = serde_json::to_string(&inputs).map_err(|error| error.to_string())?;
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(|error| error.to_string())?;
        let (work, _) = work_tables(run.dreaming);
        let exists: bool = tx.query_row(&format!("SELECT EXISTS(SELECT 1 FROM {work} WHERE id=?1)"), [&run.view.id], |row| row.get(0))
            .map_err(|error| error.to_string())?;
        if exists { return Err("同一精炼记录已存在，请刷新历史记录".into()); }
        save_with_serialized_inputs(&tx, run, &payload, &view_json, Some(&inputs_json))?;
        if let Some((plan_json, record)) = plan {
            let updated = tx.execute("UPDATE memory_dream_jobs SET plan_json = ?2 WHERE dream_id = ?1 AND plan_json IS NULL",
                params![run.view.id, plan_json]).map_err(|error| error.to_string())?;
            if updated != 1 { return Err("梦境队列已取消或计划已保存".into()); }
            super::dreaming::save_record_on(&tx, record)?;
        }
        tx.commit().map_err(|error| error.to_string())
    }

    pub(crate) fn refinement_forget(&self, id: &str, expected_updated_at: &str) -> Result<bool, String> {
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(|error| error.to_string())?;
        let current: Option<String> = tx.query_row("SELECT updated_at FROM memory_refinement_runs WHERE id=?1", [id], |row| row.get(0))
            .optional().map_err(|error| error.to_string())?;
        let Some(current) = current else { return Ok(false) };
        if current != expected_updated_at { return Err("记录在确认期间已更新，未删除；请刷新后重新确认".into()); }
        ensure_history_sync_compatibility(&tx, Some(id))?;
        tx.execute("DELETE FROM memory_refinement_inputs WHERE run_id=?1", [id]).map_err(|error| error.to_string())?;
        let deleted = tx.execute("DELETE FROM memory_refinement_runs WHERE id=?1", [id]).map_err(|error| error.to_string())?;
        tx.commit().map_err(|error| error.to_string())?;
        Ok(deleted > 0)
    }

    pub(crate) fn refinement_publish(&self, run: &mut StoredRun, checked: &[usize]) -> Result<(), String> {
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(|error| error.to_string())?;
        publish_background(&tx, run, checked)?;
        tx.commit().map_err(|error| error.to_string())
    }

    pub(crate) fn dream_work_progress(&self, id: &str) -> Result<StoredRun, String> {
        self.with_read_connection(|conn| saved_progress(conn, id, true))?
            .ok_or_else(|| "未找到梦境建议记录".into())
    }

    pub(crate) fn refinement_sync_reviews(&self, run: &mut StoredRun) -> Result<(), String> {
        let saved = self.with_read_connection(|conn| saved_progress(conn, &run.view.id, run.dreaming))?
            .ok_or("审查记录已删除或不存在，停止旧任务")?;
        merge_review_decisions(run, saved);
        memory_refinement::normalize_notices(&mut run.view);
        Ok(())
    }

    pub(crate) fn refinement_current_candidates(&self, candidates: &[MemoryState]) -> Result<Vec<MemoryState>, String> {
        self.with_read_connection(|conn| {
            let mut current = Vec::new();
            for candidate in candidates {
                if snapshot(conn, &candidate.view.id)?.is_some_and(|state| state.signature == candidate.signature) {
                    current.push(candidate.clone());
                }
            }
            Ok(current)
        })
    }

    pub(crate) fn refinement_save_conflict_recommendation(
        &self, id: &str, action_id: &str, candidates: &[MemoryState], mut recommendation: RefinementAction,
    ) -> Result<RefinementRun, String> {
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(|error| error.to_string())?;
        let mut run = load_progress_for_mutation(&tx, id, false)?;
        let index = run.view.actions.iter().position(|action| action.id == action_id).ok_or("未找到冲突建议，请刷新记录")?;
        let action = &run.view.actions[index];
        if action.kind != "conflict" || action.status != "pending" { return Err("该冲突项已处理，未覆盖已有决定".into()); }
        if action.recommended_source_id.is_some() { return Ok(run.view); }
        let expected: HashSet<_> = action.originals.iter().map(|memory| memory.id.as_str()).collect();
        if candidates.len() != expected.len() || candidates.iter().any(|memory| !expected.contains(memory.view.id.as_str()))
            || recommendation.kind != "conflict" || recommendation.status != "pending"
            || recommendation.originals.len() != expected.len()
            || recommendation.originals.iter().map(|memory| memory.id.as_str()).collect::<HashSet<_>>() != expected
            || !recommendation.recommended_source_id.as_deref().is_some_and(|id| expected.contains(id)) {
            return Err("处理建议未覆盖本组完整来源，原记忆保持不变".into());
        }
        let mut current = true;
        for memory in candidates {
            if snapshot(&tx, &memory.view.id)?.is_none_or(|state| state.protected || state.signature != memory.signature) {
                current = false;
                break;
            }
        }
        if current {
            recommendation.id = action_id.to_string();
            recommendation.originals = action.originals.clone();
            run.view.actions[index] = recommendation;
        } else {
            run.view.actions[index].status = "stale".into();
            run.view.actions[index].message = Some("来源在建议生成期间已修改或删除，未覆盖新内容，请重新分析".into());
        }
        run.view.updated_at = chrono::Utc::now().to_rfc3339();
        save(&tx, &run)?;
        tx.commit().map_err(|error| error.to_string())?;
        Ok(run.view)
    }

    pub(crate) fn refinement_append_warnings(&self, id: &str, warnings: Vec<String>, dreaming: bool) -> Result<RefinementRun, String> {
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(|error| error.to_string())?;
        let mut run = saved_progress(&tx, id, dreaming)?.ok_or("未找到记忆精炼记录")?;
        for warning in warnings {
            if !run.view.warnings.contains(&warning) && run.view.warnings.len() < 30 { run.view.warnings.push(warning); }
        }
        run.view.updated_at = chrono::Utc::now().to_rfc3339();
        memory_refinement::normalize_notices(&mut run.view);
        save(&tx, &run)?;
        tx.commit().map_err(|error| error.to_string())?;
        Ok(run.view)
    }

    #[cfg(test)]
    pub(crate) fn refinement_save(&self, run: &StoredRun) -> Result<(), String> {
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(|error| error.to_string())?;
        save(&tx, run)?;
        tx.commit().map_err(|error| error.to_string())
    }

    pub(crate) fn refinement_view(&self, id: &str) -> Result<RefinementRun, String> {
        let payload: String = self.with_read_connection(|conn| {
            conn.query_row("SELECT view_json FROM memory_refinement_runs WHERE id = ?1", [id], |row| row.get(0))
                .optional().map_err(|error| error.to_string())?.ok_or_else(|| "未找到记忆精炼记录".to_string())
        })?;
        let mut view: RefinementRun = serde_json::from_str(&payload).map_err(|error| error.to_string())?;
        memory_refinement::normalize_notices(&mut view);
        Ok(view)
    }

    pub(crate) fn refinement_load(&self, id: &str) -> Result<StoredRun, String> {
        self.work_load(id, false)
    }

    pub(crate) fn dream_work_load(&self, id: &str) -> Result<StoredRun, String> {
        self.work_load(id, true)
    }

    fn work_load(&self, id: &str, dreaming: bool) -> Result<StoredRun, String> {
        let (work, input_table) = work_tables(dreaming);
        let (payload, inputs): (String, String) = self.with_read_connection(|conn| {
            conn.query_row(
                &format!("SELECT r.payload, i.payload FROM {work} r
                 JOIN {input_table} i ON i.run_id = r.id WHERE r.id = ?1"),
                [id], |row| Ok((row.get(0)?, row.get(1)?)),
            ).optional().map_err(|error| error.to_string())?.ok_or_else(|| "未找到完整的记忆精炼记录".to_string())
        })?;
        parse_stored_run(&payload, &inputs)
    }

    pub(crate) fn refinement_history(&self, active_id: Option<&str>) -> Result<Vec<RefinementRun>, String> {
        let payloads: Vec<String> = self.with_read_connection(|conn| {
            let mut statement = conn.prepare("SELECT view_json FROM memory_refinement_runs ORDER BY updated_at DESC LIMIT 20")
                .map_err(|error| error.to_string())?;
            let rows = statement.query_map([], |row| row.get::<_, String>(0)).map_err(|error| error.to_string())?;
            rows.collect::<Result<Vec<_>, _>>().map_err(|error| error.to_string())
        })?;
        let mut result = Vec::new();
        for payload in payloads {
            let mut view: RefinementRun = serde_json::from_str(&payload).map_err(|error| error.to_string())?;
            if matches!(view.status.as_str(), "analyzing" | "cancelling") && active_id != Some(view.id.as_str()) {
                view.status = "cancelled".into();
            }
            memory_refinement::normalize_notices(&mut view);
            result.push(view);
        }
        Ok(result)
    }

    fn refinement_inputs(
        &self, domain_id: Option<&str>, incremental: bool, dreaming: bool, details: bool,
    ) -> Result<(Vec<MemoryState>, HashSet<usize>, usize, String), String> {
        self.with_read_connection(|conn| {
            let tx = conn.transaction().map_err(|error| error.to_string())?;
            let conn = &tx;
            if let Some(domain) = domain_id {
                let exists: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM memory_domains WHERE id = ?1)", [domain], |row| row.get(0))
                    .map_err(|error| error.to_string())?;
                if !exists { return Err("选择的记忆领域已不存在，请刷新领域列表".into()); }
            }
            let ids = {
                let mut statement = conn.prepare(
                    "SELECT id FROM local_memory_items m
                     WHERE (?1 IS NULL
                        OR EXISTS(SELECT 1 FROM local_memory_domains d WHERE d.memory_id = m.id AND d.domain_id = ?1)
                        OR (?1 = 'unclassified' AND NOT EXISTS(
                            SELECT 1 FROM local_memory_domains d WHERE d.memory_id = m.id AND d.domain_id != 'unclassified')))
                     ORDER BY m.updated_at DESC, m.id",
                ).map_err(|error| error.to_string())?;
                let result = statement.query_map([domain_id], |row| row.get::<_, String>(0))
                    .map_err(|error| error.to_string())?.collect::<Result<Vec<_>, _>>().map_err(|error| error.to_string())?;
                result
            };
            let embedding_config: Option<String> = conn.query_row(
                "SELECT value_json FROM app_settings WHERE setting_key = 'memory_semantic_embedding'", [], |row| row.get(0),
            ).optional().map_err(|error| error.to_string())?;
            // A domain-only pass does not establish global comparison coverage;
            // embedding configuration changes also invalidate relation checkpoints.
            let review_version = if dreaming {
                digest(&(crate::memory_dreaming::DREAM_RULE_VERSION, &embedding_config))?
            } else {
                digest(&(memory_refinement::RULE_VERSION, &domain_id, embedding_config))?
            };
            let now = chrono::Utc::now().timestamp();
            let mut inventory = Vec::new();
            let mut targets = HashSet::new();
            let mut protected = 0;
            for (index, id) in ids.into_iter().enumerate() {
                if let Some(state) = snapshot_with_details(conn, &id, details)? {
                    if domain_id.is_some_and(|domain| !memory_refinement::in_domain(&state.view, domain)) { continue; }
                    if state.protected { protected += 1; }
                    else {
                        let checked = if !incremental { false } else if dreaming {
                            super::dreaming::reviewed_on(conn, &id, &state.signature, &review_version, now)?
                        } else {
                            conn.query_row(
                                "SELECT EXISTS(SELECT 1 FROM memory_refinement_reviews WHERE memory_id = ?1 AND signature = ?2 AND rule_version = ?3)",
                                params![id, state.signature, review_version], |row| row.get::<_, bool>(0),
                            ).map_err(|error| error.to_string())?
                        };
                        if !checked { targets.insert(if details { inventory.len() } else { index }); }
                    }
                    if details { inventory.push(state); }
                }
            }
            Ok((inventory, targets, protected, review_version))
        })
    }

    pub(crate) fn refinement_prepare(&self, domain_id: Option<String>, incremental: bool) -> Result<StoredRun, String> {
        self.prepare_refinement_run(domain_id, incremental, false)
    }

    #[cfg(test)]
    pub(crate) fn dream_prepare(&self) -> Result<StoredRun, String> {
        self.prepare_refinement_run(None, true, true)
    }

    fn prepare_refinement_run(&self, domain_id: Option<String>, incremental: bool, dreaming: bool) -> Result<StoredRun, String> {
        let (inventory, targets, protected, review_version) = self.refinement_inputs(domain_id.as_deref(), incremental, dreaming, true)?;
        Ok(empty_work(domain_id, incremental, dreaming, inventory, targets, protected, review_version))
    }
}

pub(super) fn empty_work(domain_id: Option<String>, incremental: bool, dreaming: bool, inventory: Vec<MemoryState>,
    targets: HashSet<usize>, protected: usize, review_version: String) -> StoredRun {
        let plan = if dreaming { Default::default() }
            else { memory_refinement::build_tasks(&inventory, &targets, domain_id.as_deref()) };
        let total_batches = plan.tasks.len();
        let now = chrono::Utc::now().to_rfc3339();
        StoredRun {
            decision: Default::default(),
            view: RefinementRun {
                id: uuid::Uuid::new_v4().to_string(), created_at: now.clone(), updated_at: now,
                status: "ready".into(), domain_id, incremental, total: targets.len(), processed: 0,
                protected, remaining: targets.len(), actions: Vec::new(), warnings: Vec::new(),
                activity: None, retry: None, cursor_batch: 0, total_batches,
                completed_batches: 0, retry_batches: 0, last_batch_summary: None,
            }, inventory, tasks: plan.tasks, task_domains: plan.domains, task_targets: plan.targets,
            targets, reviewed: HashSet::new(), quality_reviewed: HashSet::new(), seen_pairs: HashSet::new(),
            degraded_targets: HashSet::new(), retry_tasks: HashSet::new(), dream_retry_pass: 0, completed_tasks: HashSet::new(),
            dream_cluster: None, local_reviewed_cluster: None, dream_action_start: 0, dream_sources: HashMap::new(), dream_quality: HashSet::new(),
            dream_deferred: HashMap::new(),
            review_version, cursor: 0, changes: Vec::new(), dreaming, semantic_progress: None,
        }
}

impl TelemetryStore {
    #[cfg(test)]
    pub(crate) fn refinement_checkpoint(&self, run: &StoredRun, indices: &[usize]) -> Result<(), String> {
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(|error| error.to_string())?;
        for &index in indices {
            let memory = &run.inventory[index];
            tx.execute(
                "INSERT OR REPLACE INTO memory_refinement_reviews(memory_id, signature, rule_version, reviewed_at)
             SELECT ?1, ?2, ?3, ?4 WHERE EXISTS(SELECT 1 FROM local_memory_items WHERE id = ?1)",
                params![memory.view.id, memory.signature, run.review_version, run.view.updated_at],
            ).map_err(|error| error.to_string())?;
        }
        save(&tx, run)?;
        tx.commit().map_err(|error| error.to_string())
    }

    pub(crate) fn refinement_skip(&self, id: &str, action_ids: Vec<String>) -> Result<StoredRun, String> {
        self.skip_work(id, action_ids, false, false)
    }

    pub(crate) fn dream_skip(&self, id: &str, action_ids: Vec<String>) -> Result<StoredRun, String> {
        if !(1..=200).contains(&action_ids.len()) { return Err("请每次选择 1–200 条梦境建议".into()); }
        self.skip_work(id, action_ids, true, false)
    }

    pub(crate) fn dream_reject(&self, id: &str, action_id: String) -> Result<StoredRun, String> {
        self.skip_work(id, vec![action_id], true, true)
    }

    fn skip_work(&self, id: &str, action_ids: Vec<String>, dreaming: bool, remember: bool) -> Result<StoredRun, String> {
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(|error| error.to_string())?;
        let mut run = load_progress_for_mutation(&tx, id, dreaming)?;
        if dreaming && super::dreaming::autonomous_on(&tx, id)? { return Err("深度自动任务不需要人工审阅".into()); }
        let selected: HashSet<_> = action_ids.into_iter().collect();
        if dreaming && selected.len() > 1 && run.view.actions.iter().any(|a| a.kind == "conflict" && selected.contains(&a.id)) {
            return Err("来源冲突需要逐条确认，不能批量跳过".into());
        }
        if remember {
            let action = run.view.actions.iter().find(|a| selected.contains(&a.id) && a.status == "pending")
                .ok_or("建议已处理，未记录拒绝偏好")?;
            super::dream_feedback::reject(&tx, id, action)?;
        }
        for action in &mut run.view.actions {
            if !selected.contains(&action.id) { continue; }
            match action.status.as_str() {
                "pending" => {
                    action.status = "skipped".into();
                    run.decision.changed.push(action.id.clone());
                }
                "stale" => run.decision.stale.push(action.id.clone()),
                _ => run.decision.already_processed.push(action.id.clone()),
            }
        }
        run.view.updated_at = chrono::Utc::now().to_rfc3339();
        save(&tx, &run)?;
        tx.commit().map_err(|error| error.to_string())?;
        Ok(run)
    }

    /// Upgrade applied/reverted pre-versioned refinements before envelope sync.
    /// Content is copied verbatim; matching recovery journals follow the new ID.
    pub(crate) fn prepare_refinements_for_cloud_sync(&self, remote_deleted_ids: &[String]) -> Result<usize, String> {
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(|error| error.to_string())?;
        super::l1_sync::prune_deleted_rows(&tx)?;
        let remote_deleted: HashSet<_> = remote_deleted_ids.iter().map(String::as_str).collect();
        // Select runs that still reference a promotable local L1. This used to
        // be one SQL EXISTS over nested json_each: SQLite drove it from
        // local_memory_items and re-parsed every payload per item (an 11 MB
        // Dreaming payload x 20k items ran for minutes while this transaction
        // held the ledger's writer lock). Parse each payload once instead and
        // check its referenced ids by primary key, with the same conditions.
        let payloads: Vec<String> = {
            let mut statement = tx.prepare(
                "SELECT payload FROM memory_refinement_runs UNION ALL SELECT payload FROM memory_dream_work",
            ).map_err(|error| error.to_string())?;
            let rows = statement.query_map([], |row| row.get::<_, String>(0)).map_err(|error| error.to_string())?;
            let all = rows.collect::<Result<Vec<_>, _>>().map_err(|error| error.to_string())?;
            let mut promotable = tx.prepare(
                "SELECT EXISTS(SELECT 1 FROM local_memory_items m
                   WHERE m.id = ?1 AND m.user_defined = 0 AND m.origin_device IS NULL
                     AND NOT EXISTS(SELECT 1 FROM l1_deletion_tombstones t WHERE t.memory_id = m.id))",
            ).map_err(|error| error.to_string())?;
            let mut checked = HashMap::<String, bool>::new();
            let mut selected = Vec::new();
            for payload in all {
                let mut keep = false;
                for id in refinement_after_ids(&payload)? {
                    let lowered = id.to_ascii_lowercase();
                    if lowered.starts_with("local-l1:refined:") || lowered.starts_with("local-l1:restored:") { continue; }
                    let eligible = if let Some(eligible) = checked.get(&id).copied() {
                        eligible
                    } else {
                        let eligible: bool = promotable.query_row([&id], |row| row.get(0))
                            .map_err(|error| error.to_string())?;
                        checked.insert(id, eligible);
                        eligible
                    };
                    if eligible { keep = true; break; }
                }
                if keep { selected.push(payload); }
            }
            selected
        };
        let now = chrono::Utc::now().to_rfc3339();
        let mut promoted = HashMap::<String, (String, MemoryState)>::new();
        for payload in payloads {
            let mut run: StoredRun = serde_json::from_str(&payload).map_err(|error| error.to_string())?;
            let handled: HashSet<_> = run.view.actions.iter().filter(|action| matches!(action.status.as_str(), "applied" | "reverted"))
                .map(|action| action.id.clone()).collect();
            let reverted: HashSet<_> = run.view.actions.iter().filter(|action| action.status == "reverted")
                .map(|action| action.id.clone()).collect();
            let mut notices = Vec::new();
            for change in &mut run.changes {
                if !handled.contains(&change.action_id) { continue; }
                for expected in &mut change.after {
                    let old_id = expected.view.id.clone();
                    if remote_deleted.contains(old_id.as_str()) {
                        notices.push((change.action_id.clone(), "该旧版本已被云端删除，未重新发布；原文保留在审阅记录中".to_string()));
                        continue;
                    }
                    if old_id.starts_with("local-l1:refined:") || old_id.starts_with("local-l1:restored:") { continue; }
                    if !promoted.contains_key(&old_id) {
                        let Some(current) = snapshot(&tx, &old_id)? else { continue };
                        let deleted: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM l1_deletion_tombstones WHERE memory_id = ?1)",
                            [&old_id], |row| row.get(0)).map_err(|error| error.to_string())?;
                        if current.row["user_defined"].as_i64().unwrap_or(0) != 0 || !current.row["origin_device"].is_null() || deleted { continue; }
                        let new_id = create_refined_copy(&tx, &current, &current.view.memory, &current.view.memory_type,
                            &current.view.durability, &now)?;
                        inherit_sources(&tx, &new_id, std::slice::from_ref(&current))?;
                        remove(&tx, &old_id, &now)?;
                        let after = snapshot(&tx, &new_id)?.ok_or("旧精炼结果的同步版本不可用")?;
                        promoted.insert(old_id.clone(), (current.signature, after));
                    }
                    let (signature, after) = promoted.get(&old_id).ok_or("精炼同步版本缺失")?;
                    if reverted.contains(&change.action_id) {
                        notices.push((change.action_id.clone(), "已补齐历史撤销结果的云同步版本，内容与来源保留".to_string()));
                    } else if &expected.signature == signature {
                        *expected = after.clone();
                        if !change.removed_ids.contains(&old_id) { change.removed_ids.push(old_id); }
                        notices.push((change.action_id.clone(), "已补齐云同步版本标识，原内容、来源和撤销能力保留".to_string()));
                    } else {
                        // Preserve the user's later correction. Keeping the old
                        // expected snapshot makes automatic undo refuse it.
                        notices.push((change.action_id.clone(), "已为当前内容补齐云同步版本；该条存在后续修改，旧撤销需要人工核对".to_string()));
                    }
                }
            }
            if !notices.is_empty() {
                for (id, message) in notices {
                    if let Some(action) = run.view.actions.iter_mut().find(|action| action.id == id) { action.message = Some(message); }
                }
                run.view.updated_at = now.clone();
                memory_refinement::normalize_notices(&mut run.view);
                save(&tx, &run)?;
            }
        }
        tx.commit().map_err(|error| error.to_string())?;
        Ok(promoted.len())
    }

    pub(crate) fn refinement_apply(&self, id: &str, selections: Vec<RefinementSelection>) -> Result<StoredRun, String> {
        self.apply_refinement_actions(id, selections, ApplyScope::Manual)
    }

    pub(crate) fn dream_apply_reviewed(&self, id: &str, selections: Vec<RefinementSelection>) -> Result<StoredRun, String> {
        self.apply_refinement_actions(id, selections, ApplyScope::DreamDecision)
    }

    pub(crate) fn refinement_apply_automatic(&self, id: &str, selections: Vec<RefinementSelection>, purge_ids: &[String]) -> Result<StoredRun, String> {
        self.apply_refinement_actions(id, selections, ApplyScope::DreamAutomatic(purge_ids))
    }

    pub(crate) fn dream_confirm_replacement(&self, id: &str, selection: RefinementSelection) -> Result<StoredRun, String> {
        self.apply_refinement_actions(id, vec![selection], ApplyScope::DreamReplacement)
    }

    // A pending conflict's index holds the exact version that was published.
    // Do not send stale, pinned, rejected or disputed sources for adjudication.
    pub(crate) fn dream_conflict_current(&self, work: &str, action: &RefinementAction) -> Result<bool, String> {
        self.with_read_connection(|conn| {
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            if !super::dreaming::autonomous_on(&tx, work)? || super::dream_feedback::rejected(&tx, action)? {
                return Ok(false);
            }
            for original in &action.originals {
                let Some(current) = snapshot_with_details(&tx, &original.id, false)? else { return Ok(false) };
                if current.protected || other_conflict(&tx, &current, work, &action.id)? { return Ok(false); }
                let matches: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM memory_review_conflict_sources
                    WHERE dreaming=1 AND run_id=?1 AND action_id=?2 AND memory_id=?3 AND signature=?4)",
                    params![work, action.id, original.id, current.signature], |r| r.get(0)).map_err(|e| e.to_string())?;
                if !matches { return Ok(false); }
            }
            Ok(true)
        })
    }

    // No free-form content or labels cross this boundary. The selected text is
    // read from the journal and the live versions are checked under the lock.
    pub(crate) fn dream_auto_conflict(&self, id: &str, action_id: String, source: Option<String>) -> Result<(), String> {
        self.apply_refinement_actions(id, vec![RefinementSelection {
            action_id, content: None, domain_ids: None, conflict_source_id: source,
        }], ApplyScope::DreamAutoConflict).map(|_| ())
    }

    fn apply_refinement_actions(&self, id: &str, selections: Vec<RefinementSelection>, scope: ApplyScope<'_>) -> Result<StoredRun, String> {
        let dreaming = !matches!(scope, ApplyScope::Manual);
        let adjudicating = matches!(scope, ApplyScope::DreamAutoConflict);
        let automatic = adjudicating || matches!(scope, ApplyScope::DreamAutomatic(_));
        let replacement = adjudicating || matches!(scope, ApplyScope::DreamReplacement);
        if selections.is_empty() || selections.len() > 200 { return Err("请每次选择 1–200 条精炼建议".into()); }
        let inventory_by_id = self.refinement_inventory_index(id, dreaming)?;
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(|error| error.to_string())?;
        let mut run = load_progress_for_mutation(&tx, id, dreaming)?;
        let autonomous = dreaming && super::dreaming::autonomous_on(&tx, id)?;
        if adjudicating {
            if !autonomous { return Err("该轮未授权 AI 裁决冲突".into()); }
            super::dream_control::authorize_write(&tx, id, true)?;
        } else if let ApplyScope::DreamAutomatic(purge) = scope {
            super::dream_control::authorize_write(&tx, id, !purge.is_empty())?;
        }
        let now = chrono::Utc::now().to_rfc3339();
        let batch_review = dreaming && !automatic && selections.len() > 1;
        let mut selected = HashSet::new();
        'apply: for mut selection in selections {
            if !selected.insert(selection.action_id.clone()) { continue; }
            let Some(index) = run.view.actions.iter().position(|action| action.id == selection.action_id) else {
                return Err("精炼建议不存在，请重新加载记录".into());
            };
            let action = run.view.actions[index].clone();
            if batch_review && action.kind == "conflict" { return Err("来源冲突需要逐条裁决".into()); }
            if replacement && action.kind != "conflict" { return Err("只能对待审冲突逐项确认替代".into()); }
            if action.status != "pending" {
                if action.status == "stale" { run.decision.stale.push(action.id); }
                else { run.decision.already_processed.push(action.id); }
                continue;
            }
            if autonomous && !automatic { return Err("深度自动任务不需要人工审阅".into()); }
            if automatic && action.kind == "conflict" && !adjudicating { continue; }
            if automatic && super::dream_feedback::rejected(&tx, &action)? { continue; }
            if adjudicating {
                let basis = crate::memory_dreaming::replacement_basis(&action)
                    .filter(|m| Some(m.id.as_str()) == selection.conflict_source_id.as_deref());
                let Some(basis) = basis else {
                    run.view.actions[index].status = "kept".into();
                    run.view.actions[index].message = None;
                    continue;
                };
                selection.content = Some(basis.memory.clone());
            }
            let mut before = Vec::new();
            for original in &action.originals {
                let Some(current) = snapshot(&tx, &original.id)? else { break; };
                let signature = inventory_by_id.get(&original.id).map(|state| &state.signature)
                    .or_else(|| run.dream_sources.get(&original.id));
                if current.protected || signature != Some(&current.signature) { break; }
                let blocked = if adjudicating {
                    other_conflict(&tx, &current, id, &action.id)?
                } else { (automatic || batch_review) && blocked_by_pending_conflict(&tx, &current)? };
                if blocked {
                    if batch_review { return Err("所选记忆涉及待审来源冲突，请先逐条处理冲突".into()); }
                    continue 'apply;
                }
                if automatic && action.kind == "archive" && !still_cold(&tx, &current)? {
                    continue 'apply;
                }
                before.push(current);
            }
            if before.len() != action.originals.len() {
                run.decision.stale.push(action.id.clone());
                run.view.actions[index].status = "stale".into();
                run.view.actions[index].message = Some("原记忆已修改、置顶或删除，已跳过；请重新分析".into());
                continue;
            }
            let (memory_type, durability) = if action.kind == "conflict" {
                let source_id = selection.conflict_source_id.as_deref().ok_or("冲突建议需要先选择原始依据并确认最终内容，不能直接应用模型提示")?;
                if before.len() < 2 || selection.content.is_none() { return Err("请为冲突建议明确填写最终内容".into()); }
                let position = before.iter().position(|memory| memory.view.id == source_id)
                    .ok_or("冲突裁决依据不属于本组原始记忆，未执行修改")?;
                // The selected source supplies time/session/type/retention as
                // well as primary user state. Undo retains every original.
                before.swap(0, position);
                (before[0].view.memory_type.clone(), before[0].view.durability.clone())
            } else {
                if selection.conflict_source_id.is_some() { return Err("只有来源冲突建议可以指定裁决依据".into()); }
                (action.memory_type.clone(), action.durability.clone())
            };
            if action.kind == "archive" && selection.domain_ids.is_some() { return Err("归档建议不生成新记忆，不能同时修改标签".into()); }
            let content = selection.content.as_deref().unwrap_or(&action.content).trim();
            if content.is_empty() || content.chars().count() > 8000 { return Err("精炼内容不能为空，且不能超过 8000 字符".into()); }
            // Even a locally owned ID may also be locally owned on a restored
            // or independently extracted peer. Publish a fresh identity in all
            // cases and globally retire every superseded original ID.
            let removed_ids: Vec<_> = before.iter().map(|memory| memory.view.id.clone()).collect();
            let keep_id = if action.kind == "archive" { None } else {
                let id = create_refined_copy(&tx, &before[0], content, &memory_type, &durability, &now)?;
                inherit_sources(&tx, &id, &before)?;
                if replacement {
                    super::dream_feedback::confirm_replacement(&tx, &run.view.id, &action.id, &id, &before)?;
                }
                if let Some(domain_ids) = selection.domain_ids.as_deref() {
                    replace_refinement_domains(&tx, &id, domain_ids, &now)?;
                }
                Some(id)
            };
            for removed in &before { remove(&tx, &removed.view.id, &now)?; }
            let after = match keep_id {
                Some(id) => vec![snapshot(&tx, &id)?.ok_or("精炼后记忆不可用")?],
                None => Vec::new(),
            };
            let mut change = AppliedChange { action_id: action.id.clone(), automatic, before, after, removed_ids, purged_l0: 0 };
            if action.kind == "merge" && matches!(scope, ApplyScope::DreamAutomatic(ids) if ids.contains(&action.id)) {
                let stats = super::dreaming::purge_duplicate_sources(&tx, &change)?;
                super::dream_health::record_purge(&tx, &run.view.id, &stats)?;
                change.purged_l0 = stats.count;
                if stats.count > 0 { run.view.actions[index].evidence.clear(); }
            }
            run.decision.changed.push(action.id.clone());
            run.changes.push(change);
            run.view.actions[index].content = content.to_string();
            run.view.actions[index].memory_type = memory_type;
            run.view.actions[index].durability = durability;
            run.view.actions[index].status = "applied".into();
            if adjudicating {
                run.view.actions[index].recommended_source_id = selection.conflict_source_id;
                run.view.actions[index].message = None;
            } else {
                run.view.actions[index].message = selection.conflict_source_id.as_deref().map(|source_id|
                    format!("已人工确认冲突并保存最终内容，依据：{source_id}；全部原始来源保留，可撤销"));
            }
        }
        let applied_ids: HashSet<_> = run.view.actions.iter().filter(|action| action.status == "applied")
            .map(|action| action.id.clone()).collect();
        let retired: HashSet<_> = run.changes.iter().filter(|change| applied_ids.contains(change.action_id.as_str()))
            .flat_map(|change| change.removed_ids.iter().cloned()).collect();
        for action in &mut run.view.actions {
            if action.status == "pending" && action.originals.iter().any(|memory| retired.contains(memory.id.as_str())) {
                action.status = "stale".into();
                action.message = Some("部分来源已由已确认的建议替代，本建议已失效，未覆盖新内容".into());
            }
        }
        if !matches!(run.view.status.as_str(), "analyzing" | "cancelling") {
            run.view.status = "applied".into();
        }
        run.view.updated_at = now;
        save(&tx, &run)?;
        tx.commit().map_err(|error| error.to_string())?;
        Ok(run)
    }

    pub(crate) fn refinement_delete(&self, id: &str, selections: Vec<RefinementDeleteSelection>) -> Result<StoredRun, String> {
        self.delete_refinement_actions(id, selections, false).map(|(run, _)| run)
    }

    pub(crate) fn refinement_delete_automatic(&self, id: &str, selections: Vec<RefinementDeleteSelection>) -> Result<(StoredRun, usize), String> {
        self.delete_refinement_actions(id, selections, true)
    }

    fn delete_refinement_actions(&self, id: &str, selections: Vec<RefinementDeleteSelection>, automatic: bool) -> Result<(StoredRun, usize), String> {
        let dreaming = automatic;
        if selections.is_empty() || selections.len() > 200 { return Err("请每次选择 1–200 组关联记忆".into()); }
        let inventory_by_id = self.refinement_inventory_index(id, dreaming)?;
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(|error| error.to_string())?;
        let mut run = load_progress_for_mutation(&tx, id, dreaming)?;
        if automatic { super::dream_control::authorize_write(&tx, id, true)?; }
        let mut selected = HashSet::new();
        let mut plans = Vec::new();
        let mut purge_sources = HashSet::new();
        // Validate every group before deleting any row. A confirmation based on
        // a pending proposal must never delete a newer applied result silently.
        'delete: for selection in selections {
            if !selected.insert(selection.action_id.clone()) { continue; }
            let index = run.view.actions.iter().position(|action| action.id == selection.action_id)
                .ok_or("精炼建议不存在，删除未执行，请刷新记录")?;
            let action = &run.view.actions[index];
            if automatic && (action.kind != "archive" || action.status != "pending" || action.originals.len() != 1
                || super::dream_feedback::rejected(&tx, action)?) {
                continue;
            }
            if action.status == "deleted" {
                // A retried request also repairs a stale client that recreated
                // an already-retired ID. It never expands to a new identity.
                let mut ids: HashSet<_> = action.originals.iter().map(|memory| memory.id.clone()).collect();
                for change in run.changes.iter().filter(|change| change.action_id == action.id) {
                    ids.extend(change.removed_ids.iter().cloned());
                }
                let mut ids: Vec<_> = ids.into_iter().collect(); ids.sort();
                plans.push((index, ids, Vec::new()));
                continue;
            }
            if action.status != selection.expected_status || !matches!(action.status.as_str(), "pending" | "skipped" | "applied") {
                return Err("建议在确认期间已被处理，删除未执行，请重新选择并确认".into());
            }
            let mut expected = HashMap::<String, MemoryState>::new();
            for original in &action.originals {
                if let Some(state) = inventory_by_id.get(&original.id) {
                    expected.insert(original.id.clone(), state.clone());
                } else if automatic && run.dream_sources.contains_key(&original.id) {
                    let live = snapshot(&tx, &original.id)?;
                    if let Some(live) = live.filter(|m| run.dream_sources.get(&original.id) == Some(&m.signature)) {
                        expected.insert(original.id.clone(), live);
                    } else {
                        run.view.actions[index].status = "stale".into();
                        run.view.actions[index].message = Some("来源已更改或删除，未执行自动清理".into());
                        continue 'delete;
                    }
                } else {
                    return Err("无法确定完整关联范围，删除未执行，请重新分析".into());
                }
            }
            if expected.is_empty() { return Err("关联记忆范围为空，删除未执行".into()); }
            let required: HashSet<String> = if action.status == "applied" {
                let change = run.changes.iter().rev().find(|change| change.action_id == action.id)
                    .ok_or("当前精炼版本不可用，删除未执行，请核对记忆列表")?;
                if action.kind != "archive" && change.after.is_empty() { return Err("当前精炼版本不可用，删除未执行".into()); }
                for state in &change.after { expected.insert(state.view.id.clone(), state.clone()); }
                change.after.iter().map(|state| state.view.id.clone()).collect()
            } else { expected.keys().cloned().collect() };
            let mut ids: Vec<_> = expected.keys().cloned().collect();
            ids.sort();
            let pinned = pinned_memory_ids(&tx, &ids)?;
            let mut before = Vec::new();
            let mut blocked = None;
            for memory_id in &ids {
                match snapshot(&tx, memory_id)? {
                    Some(current) => {
                        blocked = if current.row["user_defined"].as_i64().unwrap_or(0) != 0 {
                            Some("包含用户自定义记忆，删除未执行；请在记忆列表逐条确认")
                        } else if pinned.contains(memory_id) {
                            Some("包含置顶记忆，删除未执行；请先取消置顶再确认")
                        } else if (automatic && current.protected) || expected.get(memory_id).is_none_or(|state| state.signature != current.signature) {
                            Some("关联记忆在分析后已变化，删除未执行；请重新核对或分析")
                        } else { None };
                        if blocked.is_some() { break; }
                        if automatic && (blocked_by_pending_conflict(&tx, &current)? || !still_cold(&tx, &current)?) {
                            continue 'delete;
                        }
                        before.push(current);
                    }
                    None if required.contains(memory_id) => {
                        blocked = Some("关联记忆已不存在或生成了新版本，删除未执行；请重新核对记忆列表");
                        break;
                    }
                    None => {}, // Previously retired originals of an applied group.
                }
            }
            if let Some(message) = blocked {
                if !automatic { return Err(message.into()); }
                run.view.actions[index].status = "stale".into();
                run.view.actions[index].message = Some(message.into());
                continue;
            }
            // For an applied group, the original L1 IDs may already be gone.
            // Their confirmed snapshots still identify the original ledger rows.
            for memory in expected.values().chain(before.iter()) {
                let payloads = memory.provenance.iter().map(|row| string(row, "payload")).collect::<Vec<_>>();
                purge_sources.extend(crate::memory_evidence::source::source_keys(
                    &memory.view.source_event_key, &payloads,
                )?);
            }
            plans.push((index, ids, before));
        }
        let now = chrono::Utc::now().to_rfc3339();
        let mut deleted = HashSet::new();
        let first_new_change = run.changes.len();
        for (index, ids, before) in plans {
            for memory_id in &ids {
                if deleted.insert(memory_id.clone()) { remove(&tx, memory_id, &now)?; }
            }
            let action_id = run.view.actions[index].id.clone();
            if let Some(change) = run.changes.iter_mut().rev().find(|change| change.action_id == action_id) {
                for memory_id in &ids {
                    if !change.removed_ids.contains(memory_id) { change.removed_ids.push(memory_id.clone()); }
                }
            } else {
                run.changes.push(AppliedChange { action_id, automatic, before, after: Vec::new(), removed_ids: ids, purged_l0: 0 });
            }
            if run.view.actions[index].status != "deleted" {
                run.view.actions[index].status = "deleted".into();
                run.view.actions[index].message = Some("本组关联记忆已删除；没有其他记忆引用的已整理原文已在本机清理。审阅记录保留，记忆删除将随云同步传播。".into());
            }
        }
        let stats = super::conversation_purge::purge_unreferenced_stats(&tx, &purge_sources)?;
        let purged_l0 = stats.count;
        if automatic {
            super::dream_health::record_purge(&tx, &run.view.id, &stats)?;
            if let Some(change) = run.changes.get_mut(first_new_change) { change.purged_l0 = purged_l0; }
        }
        for action in &mut run.view.actions {
            if automatic && purged_l0 > 0 && action.originals.iter().any(|m| deleted.contains(&m.id)) {
                action.evidence.clear();
            }
            if action.status == "pending" && action.originals.iter().any(|memory| deleted.contains(&memory.id)) {
                action.status = "stale".into();
                action.message = Some("部分来源已随关联组删除，本建议已失效；未选择的其他记忆保持不变".into());
            }
        }
        if !matches!(run.view.status.as_str(), "analyzing" | "cancelling") { run.view.status = "applied".into(); }
        run.view.updated_at = now;
        save(&tx, &run)?;
        tx.commit().map_err(|error| error.to_string())?;
        Ok((run, purged_l0))
    }

    pub(crate) fn refinement_undo(&self, id: &str) -> Result<StoredRun, String> {
        self.undo_refinement_actions(id, UndoScope::ManualRun)
    }

    pub(crate) fn refinement_undo_automatic(&self, id: &str) -> Result<StoredRun, String> {
        self.undo_refinement_actions(id, UndoScope::DreamAutomatic)
    }

    pub(crate) fn dream_undo_decision(&self, id: &str, action_id: &str) -> Result<StoredRun, String> {
        self.undo_refinement_actions(id, UndoScope::DreamDecision(action_id))
    }

    fn undo_refinement_actions(&self, id: &str, scope: UndoScope<'_>) -> Result<StoredRun, String> {
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(|error| error.to_string())?;
        let mut run = load_progress_for_mutation(&tx, id, !matches!(scope, UndoScope::ManualRun))?;
        if let UndoScope::DreamDecision(target) = scope {
            if !run.changes.iter().any(|change| !change.automatic && change.action_id == target)
                || !run.view.actions.iter().any(|action| action.id == target && action.status == "applied") {
                return Err("该建议不是可撤销的人工采用项，请刷新明细".into());
            }
        }
        let now = chrono::Utc::now().to_rfc3339();
        for change in run.changes.iter().rev() {
            match scope {
                UndoScope::DreamAutomatic if !change.automatic => continue,
                UndoScope::DreamDecision(target) if change.automatic || change.action_id != target => continue,
                _ => {}
            }
            let Some(index) = run.view.actions.iter().position(|action| action.id == change.action_id && action.status == "applied") else { continue; };
            let mut safe = true;
            for expected in &change.after {
                if snapshot(&tx, &expected.view.id)?.is_none_or(|state| state.signature != expected.signature) { safe = false; }
            }
            for removed in &change.removed_ids {
                if snapshot(&tx, removed)?.is_some() { safe = false; }
            }
            if !safe {
                if matches!(scope, UndoScope::DreamDecision(_)) {
                    return Err("记忆已经有后续修改，未撤销本项，以免覆盖新内容".into());
                }
                run.view.actions[index].message = Some("精炼后记忆已有后续修改，本组未撤销，避免覆盖新内容".into());
                continue;
            }
            let current_user_state = match change.after.first() {
                Some(after) => super::memory_queries::importance_records_on(&tx, &[after.view.id.clone()])?.into_iter().next(),
                None => None,
            };
            // Retire the applied version even for legacy journals that kept
            // the original ID. Undo is a new global version, never an un-delete.
            for current in &change.after {
                remove(&tx, &current.view.id, &now)?;
                tx.execute("DELETE FROM memory_layer_sources WHERE source_layer = 'l1' AND source_id = ?1", [&current.view.id])
                    .map_err(|error| error.to_string())?;
            }
            let mut mapping = HashMap::new();
            for (position, memory) in change.before.iter().enumerate() {
                let restored_id = format!("local-l1:restored:{}", uuid::Uuid::new_v4());
                mapping.insert(memory.view.id.clone(), restored_id.clone());
                let mut row = memory.row.clone();
                row["id"] = json!(restored_id);
                row["origin_device"] = Value::Null;
                row["updated_at"] = json!(now);
                // Cloud auto-memory tombstones are append-only. A fresh ID
                // works even when a peer owns a local copy of the original ID.
                row["source_event_key"] = json!(format!("refinement-restore:{}", uuid::Uuid::new_v4()));
                row["ordinal"] = json!(0);
                row["created_at"] = json!(now);
                insert_row(&tx, "local_memory_items", &row)?;
                tx.execute("DELETE FROM local_memory_domains WHERE memory_id = ?1", [&restored_id]).map_err(|error| error.to_string())?;
                for domain in &memory.domains {
                    // A domain deliberately deleted since this run stays deleted.
                    if let Some(id) = super::domain_merge::resolve(&tx, &string(domain, "domain_id"))? {
                        tx.execute("INSERT INTO local_memory_domains(memory_id,domain_id,weight,source,created_at,updated_at)
                            VALUES (?1,?2,?3,?4,?5,?6) ON CONFLICT(memory_id,domain_id,source)
                            DO UPDATE SET weight=MAX(weight,excluded.weight),updated_at=excluded.updated_at",
                            params![restored_id,id,domain["weight"].as_f64().unwrap_or(0.0),string(domain,"source"),
                                string(domain,"created_at"),now]).map_err(|error| error.to_string())?;
                    }
                }
                tx.execute("DELETE FROM memory_refinement_provenance WHERE memory_id = ?1", [&restored_id]).map_err(|error| error.to_string())?;
                for provenance in &memory.provenance {
                    let mut provenance = provenance.clone(); provenance["memory_id"] = json!(restored_id);
                    insert_row(&tx, "memory_refinement_provenance", &provenance)?;
                }
                // Always preserve the original source event/session, even for a
                // new active identity whose synthetic event key protects it
                // from future raw-conversation extraction replacement.
                tx.execute("INSERT OR IGNORE INTO memory_refinement_provenance(memory_id, source_id, payload) VALUES (?1, ?2, ?3)",
                    params![restored_id, memory.view.id, serde_json::to_string(&memory.view).map_err(|error| error.to_string())?])
                    .map_err(|error| error.to_string())?;
                for importance in &memory.importance {
                    let mut importance = importance.clone(); importance["memory_id"] = json!(restored_id);
                    insert_row(&tx, "memory_importance", &importance)?;
                }
                if position == 0 {
                    if let Some(state) = &current_user_state { copy_user_state(&tx, &restored_id, state, &now)?; }
                }
                for layer in &memory.layers {
                    let document_exists: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM memory_layer_documents WHERE id = ?1)",
                        [string(layer, "document_id")], |row| row.get(0)).map_err(|error| error.to_string())?;
                    if document_exists {
                        let mut layer = layer.clone(); layer["source_id"] = json!(restored_id);
                        insert_row(&tx, "memory_layer_sources", &layer)?;
                    }
                }
                tx.execute("DELETE FROM memory_domain_classification_state WHERE memory_id = ?1", [&restored_id]).map_err(|error| error.to_string())?;
                tx.execute("DELETE FROM memory_refinement_reviews WHERE memory_id = ?1", [&restored_id]).map_err(|error| error.to_string())?;
                mark_edited(&tx, &restored_id, &now)?;
            }
            for (old, new) in &mapping {
                if old != new {
                    tx.execute("DELETE FROM memory_layer_sources WHERE source_layer = 'l1' AND source_id = ?1", [old])
                        .map_err(|error| error.to_string())?;
                }
            }
            run.decision.changed.push(change.action_id.clone());
            run.view.actions[index].status = "reverted".into();
            run.view.actions[index].message = Some("已撤销本组修改，原始内容以新版本恢复；旧 ID 的删除标记继续保留".into());
        }
        run.view.status = if run.view.actions.iter().any(|action| action.status == "applied") { "applied" } else { "reverted" }.into();
        run.view.updated_at = now;
        save(&tx, &run)?;
        tx.commit().map_err(|error| error.to_string())?;
        Ok(run)
    }

    pub(crate) fn refinement_source_excerpt(&self, memory: &MemoryState) -> Result<Option<String>, String> {
        let payloads: Vec<_> = memory.provenance.iter().map(|provenance| string(provenance, "payload")).collect();
        let keys = crate::memory_evidence::source::source_keys(&memory.view.source_event_key, &payloads)?;
        let mut excerpts = Vec::new();
        for key in keys.into_iter().filter(|key| !key.is_empty()).take(4) {
            if let Some(detail) = self.conversation_detail_by_event_key(&key)? {
                excerpts.push(format!("[{} · {} · {}]\n{}", detail.source, detail.session_id, detail.occurred_at,
                    detail.conversation_text.chars().take(1200).collect::<String>()));
            }
        }
        Ok((!excerpts.is_empty()).then(|| excerpts.join("\n\n").chars().take(3600).collect()))
    }

    pub(crate) fn refinement_support(&self, ids: &[String]) -> Result<HashMap<String, (HashSet<String>, HashSet<String>)>, String> {
        self.with_read_connection(|conn| {
            let mut result = HashMap::new();
            let mut statement = conn.prepare("SELECT payload FROM memory_refinement_provenance WHERE memory_id = ?1")
                .map_err(|error| error.to_string())?;
            for id in ids {
                let mut sessions = HashSet::new();
                let mut agents = HashSet::new();
                let payloads = statement.query_map([id], |row| row.get::<_, String>(0)).map_err(|error| error.to_string())?;
                for payload in payloads {
                    let memory: RefinementMemory = serde_json::from_str(&payload.map_err(|error| error.to_string())?).map_err(|error| error.to_string())?;
                    if !memory.session_id.is_empty() { sessions.insert(format!("{}:{}", memory.source, memory.session_id)); }
                    if !memory.source.is_empty() { agents.insert(memory.source); }
                }
                if !sessions.is_empty() || !agents.is_empty() { result.insert(id.clone(), (sessions, agents)); }
            }
            Ok(result)
        })
    }
}
