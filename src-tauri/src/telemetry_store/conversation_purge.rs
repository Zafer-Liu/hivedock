//! Explicit L1 deletion may clear L0 bodies. Keep event identities and usage
//! metadata intact; a purged receipt is also a fence against transcript replay.
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::collections::HashSet;

#[cfg(test)]
#[path = "conversation_purge_tests.rs"]
mod tests;

pub(super) fn initialize(conn: &Connection) -> Result<(), String> {
    // The replay guards sit on the hot capture path. A small keyed table keeps
    // them from scanning the full (potentially huge) session event history.
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS l0_purge_keys (
             source TEXT NOT NULL, session_id TEXT NOT NULL, kind TEXT NOT NULL, value TEXT NOT NULL,
             PRIMARY KEY(source, session_id, kind, value)
         ) WITHOUT ROWID;",
    ).map_err(|error| error.to_string())
}

pub(super) fn keys_for_memory(conn: &Connection, id: &str) -> Result<Vec<String>, String> {
    let key: String = conn.query_row(
        "SELECT source_event_key FROM local_memory_items WHERE id = ?1", [id], |row| row.get(0),
    ).map_err(|error| error.to_string())?;
    let mut stmt = conn.prepare("SELECT payload FROM memory_refinement_provenance WHERE memory_id = ?1")
        .map_err(|error| error.to_string())?;
    let payloads = stmt.query_map([id], |row| row.get::<_, String>(0))
        .map_err(|error| error.to_string())?
        .collect::<Result<Vec<_>, _>>().map_err(|error| error.to_string())?;
    crate::memory_evidence::source::source_keys(&key, &payloads)
}

pub(super) fn receipt_metadata(payload: &Value) -> String {
    // Keep only the transcript locator used for usage. The separate purge
    // keys protect against replay without retaining the original payload.
    json!({"transcript_path": payload.get("transcript_path").and_then(Value::as_str)}).to_string()
}

/// Call after the selected L1s are removed, within the same write transaction.
pub(super) fn purge_unreferenced(conn: &Connection, keys: &HashSet<String>) -> Result<(), String> {
    purge_unreferenced_stats(conn, keys).map(|_| ())
}

#[derive(Default)]
pub(super) struct PurgeStats {
    pub count: usize,
    // Logical bytes of conversation_text only, not SQLite file space or receipts.
    pub bytes: u64,
}

pub(super) fn purge_unreferenced_stats(conn: &Connection, keys: &HashSet<String>) -> Result<PurgeStats, String> {
    if keys.is_empty() { return Ok(PurgeStats::default()); }
    let keys = serde_json::to_string(keys).map_err(|error| error.to_string())?;
    let candidates = {
        // A pending native revision can reuse the same key but contain new
        // dialogue. Only erase the completed body. Check inherited references
        // together so a batch walks the provenance table once.
        let mut stmt = conn.prepare(
            "SELECT e.event_key FROM json_each(?1) k JOIN agent_events e ON e.event_key = k.value
              WHERE e.conversation_state IN ('full', 'partial') AND e.l1_state = 'stored'
                AND NOT EXISTS (SELECT 1 FROM local_memory_items m WHERE m.source_event_key = e.event_key)
             EXCEPT
             SELECT CASE WHEN json_valid(p.payload) THEN json_extract(p.payload, '$.source_event_key') END
               FROM memory_refinement_provenance p JOIN local_memory_items m ON m.id = p.memory_id",
        ).map_err(|error| error.to_string())?;
        let rows = stmt.query_map([keys], |row| row.get::<_, String>(0)).map_err(|error| error.to_string())?;
        rows.collect::<Result<Vec<_>, _>>().map_err(|error| error.to_string())?
    };
    let mut purged = PurgeStats::default();
    let mut remember = conn.prepare(
        "INSERT OR IGNORE INTO l0_purge_keys (source, session_id, kind, value) VALUES (?1, ?2, ?3, ?4)",
    ).map_err(|error| error.to_string())?;
    for key in candidates {
        let (source, session, kind, payload, bytes): (String, String, String, String, u64) = conn.query_row(
            "SELECT source, session_id, event_type, payload_json, coalesce(length(CAST(conversation_text AS BLOB)),0)
             FROM agent_events WHERE event_key = ?1",
            [&key], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
        ).map_err(|error| error.to_string())?;
        let payload: Value = serde_json::from_str(&payload).unwrap_or(Value::Null);
        if !session.trim().is_empty() && session != "unknown" {
            // Register session coverage without retaining any transcript text.
            remember.execute(params![source, session, if kind == "TranscriptSync" { "native" } else { "event" }, ""])
                .map_err(|error| error.to_string())?;
            if kind == "Stop" {
                for field in ["prompt_id", "turn_id"] {
                    if let Some(id) = payload.get(field).and_then(Value::as_str).filter(|id| !id.trim().is_empty()) {
                        remember.execute(params![source, session, field, id]).map_err(|error| error.to_string())?;
                    }
                }
            }
        }
        let metadata = receipt_metadata(&payload);
        let changed = conn.execute(
            "UPDATE agent_events SET payload_json = ?2, conversation_text = NULL,
                    conversation_message_count = 0, conversation_state = 'purged',
                    l1_state = 'unavailable', l1_error_detail = NULL WHERE event_key = ?1",
            params![key, metadata],
        ).map_err(|error| error.to_string())?;
        purged.count += changed;
        if changed > 0 { purged.bytes += bytes; }
    }
    Ok(purged)
}

/// Native files are cumulative. Filtering by event key alone lets a deleted
/// Hook turn return via the next whole-file scan. Skip L0 for that transcript;
/// usage parsing has a separate entrypoint and still reads it.
pub(super) fn suppress_native_l0(conn: &Connection, source: &str, session: &str) -> Result<bool, String> {
    // ZCode's Claude engine mirrors the same session UUID in both sources.
    let mirror = match source { "claude" => "zcode", "zcode" => "claude", _ => source };
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM l0_purge_keys WHERE source IN (?1, ?3) AND session_id = ?2)
             OR EXISTS(SELECT 1 FROM agent_events WHERE event_key = ?4 AND conversation_state = 'purged')",
        params![source, session, mirror, format!("native:{source}:{session}:TranscriptSync")], |row| row.get(0),
    ).map_err(|error| error.to_string())
}

pub(super) fn suppress_hook_l0(
    conn: &Connection, source: &str, session: &str, event_key: &str, payload: &Value,
) -> Result<bool, String> {
    let prompt_id = payload.get("prompt_id").and_then(Value::as_str);
    let turn_id = payload.get("turn_id").and_then(Value::as_str);
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM agent_events WHERE event_key = ?3 AND conversation_state = 'purged')
             OR EXISTS(SELECT 1 FROM l0_purge_keys WHERE source = ?1 AND session_id = ?2
                         AND ((kind = 'native' AND value = '')
                           OR (kind = 'prompt_id' AND value = ?4)
                           OR (kind = 'turn_id' AND value = ?5)))",
        params![source, session, event_key, prompt_id, turn_id], |row| row.get(0),
    ).map_err(|error| error.to_string())
}

/// A Stop receipt may have landed immediately before a concurrent deletion.
/// Redact that unprocessed replay without touching another retained L0 body.
pub(super) fn clear_unprocessed_hook(conn: &Connection, key: &str, payload: &Value) -> Result<(), String> {
    conn.execute(
        "UPDATE agent_events SET payload_json = ?2, conversation_state = 'purged'
          WHERE event_key = ?1 AND conversation_state IN ('unavailable', 'covered')
            AND conversation_text IS NULL",
        params![key, receipt_metadata(payload)],
    ).map_err(|error| error.to_string())?;
    Ok(())
}
