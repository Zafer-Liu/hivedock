use super::*;
use crate::telemetry_store::{L1MemoryCandidate, TelemetryStore};
use std::path::Path;

const SESSION: &str = "session";
const AT: &str = "2026-12-02T00:00:00Z";
const RAW: &str = "Unretained raw transcript text";

fn stop(turn: &str) -> Value {
    json!({"session_id": SESSION, "hook_event_name": "Stop", "prompt_id": turn,
           "transcript_path": "session.jsonl", "last_assistant_message": RAW})
}

fn messages() -> Vec<(String, String)> {
    vec![("user".into(), RAW.into()), ("assistant".into(), "Original reply".into())]
}

fn capture(store: &TelemetryStore, payload: &Value) -> String {
    store.record_hook("claude", payload).unwrap();
    let (key, skip) = store.record_conversation("claude", payload, "full", &messages()).unwrap();
    assert!(!skip);
    key
}

fn candidates(count: usize) -> Vec<L1MemoryCandidate> {
    (0..count).map(|index| L1MemoryCandidate {
        content: format!("Derived fact {index}"),
        memory_type: "fact".into(),
        durability: "short_term".into(),
        domains: Vec::new(),
    }).collect()
}

#[test]
fn dream_purge_measures_only_newly_removed_utf8_text() {
    let store = TelemetryStore::in_memory();
    let key = capture(&store, &stop("bytes"));
    let conn = store.conn.lock().unwrap();
    let text = "非 ASCII 原文";
    conn.execute("UPDATE agent_events SET l1_state='stored', conversation_text=?2 WHERE event_key=?1", params![key, text]).unwrap();
    let keys = HashSet::from([key]);
    let first = purge_unreferenced_stats(&conn, &keys).unwrap();
    assert_eq!((first.count, first.bytes), (1, text.len() as u64));
    let second = purge_unreferenced_stats(&conn, &keys).unwrap();
    assert_eq!((second.count, second.bytes), (0, 0));
}

#[test]
fn explicit_delete_clears_l0_only_after_direct_and_inherited_links_are_gone() {
    let store = TelemetryStore::in_memory();
    let event = capture(&store, &stop("first"));
    let usage_before = store.summary().unwrap().total_tokens;
    assert!(usage_before > 0);
    assert_eq!(store.store_typed_l1_memories(&event, &candidates(2)).unwrap(), 2);
    let rows = store.local_l1_memory_snapshot().unwrap();
    store.delete_local_l1_memory(&rows[0].id).unwrap();
    assert!(store.conversation_detail_by_event_key(&event).unwrap().is_some());
    {
        let conn = store.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO local_memory_items(id, source_event_key, ordinal, memory, memory_type,
                    durability, source, session_id, created_at, updated_at)
             VALUES ('refined', 'refinement:test', 0, 'Refined evidence', 'fact', 'short_term', 'claude', ?1, ?2, ?2)",
            params![SESSION, AT],
        ).unwrap();
        conn.execute(
            "INSERT INTO memory_refinement_provenance(memory_id, source_id, payload) VALUES ('refined', ?1, ?2)",
            params![rows[1].id, json!({"source_event_key": &event}).to_string()],
        ).unwrap();
    }
    store.delete_local_l1_memory(&rows[1].id).unwrap();
    assert!(store.conversation_detail_by_event_key(&event).unwrap().is_some(), "refined source is still in use");
    store.delete_local_l1_memory("refined").unwrap();
    assert!(store.conversation_detail_by_event_key(&event).unwrap().is_none());
    assert!(store.local_l1_memory_snapshot().unwrap().is_empty());
    assert_eq!(store.summary().unwrap().total_tokens, usage_before);
    let (state, text, payload): (String, Option<String>, String) = store.conn.lock().unwrap().query_row(
        "SELECT conversation_state, conversation_text, payload_json FROM agent_events WHERE event_key = ?1",
        [&event], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).unwrap();
    assert_eq!(state, "purged");
    assert!(text.is_none());
    assert!(!payload.contains(RAW));
    assert!(payload.contains("session.jsonl"));
}

#[test]
fn purged_hook_replays_native_rescans_and_in_flight_extraction_cannot_revive_l0() {
    let store = TelemetryStore::in_memory();
    let payload = stop("first");
    let event = capture(&store, &payload);
    store.store_typed_l1_memories(&event, &candidates(1)).unwrap();
    let id = store.local_l1_memory_snapshot().unwrap()[0].id.clone();
    let mut in_flight = payload.clone();
    in_flight["timestamp"] = json!(AT);
    store.record_hook("claude", &in_flight).unwrap();
    store.delete_local_l1_memory(&id).unwrap();
    let (_, skipped) = store.record_conversation("claude", &in_flight, "full", &messages()).unwrap();
    assert!(skipped, "a replay staged before deletion must be discarded");
    let mut changed = payload.clone();
    changed["timestamp"] = json!("2026-12-02T00:01:00Z");
    for replay in [payload, in_flight, changed] {
        store.record_hook("claude", &replay).unwrap();
        let (replayed, skipped) = store.record_conversation("claude", &replay, "full", &messages()).unwrap();
        assert!(skipped);
        let (body, state): (String, String) = store.conn.lock().unwrap().query_row(
            "SELECT payload_json, conversation_state FROM agent_events WHERE event_key = ?1",
            [&replayed], |row| Ok((row.get(0)?, row.get(1)?)),
        ).unwrap();
        assert!(!body.contains(RAW));
        assert_eq!(state, "purged");
    }
    for source in ["claude", "zcode"] {
        assert!(!store.record_native_conversation(source, SESSION, Path::new("session.jsonl"), AT, &messages()).unwrap());
    }
    assert_eq!(store.store_typed_l1_memories(&event, &candidates(2)).unwrap(), 0, "a new ordinal must not bypass the source purge");
    assert!(store.local_l1_memory_snapshot().unwrap().is_empty());
    assert!(store.pending_memory_session_list(5).unwrap().is_empty());

    let later = capture(&store, &stop("second"));
    assert_ne!(later, event);
    assert!(store.conversation_detail_by_event_key(&later).unwrap().is_some());
    assert!(store.record_native_conversation("claude", "fresh-session", Path::new("fresh.jsonl"), AT, &messages()).unwrap());
}

#[test]
fn deleting_a_native_source_suppresses_appended_transcript_and_late_hook() {
    let store = TelemetryStore::in_memory();
    let path = Path::new("session.jsonl");
    let event = "native:claude:session:TranscriptSync";
    let mut turns = messages();
    assert!(store.record_native_conversation("claude", SESSION, path, AT, &turns).unwrap());
    store.store_typed_l1_memories(event, &candidates(1)).unwrap();
    let id = store.local_l1_memory_snapshot().unwrap()[0].id.clone();
    store.delete_local_l1_memory(&id).unwrap();
    turns.push(("user".into(), "Transcript appended".into()));
    assert!(!store.record_native_conversation("claude", SESSION, path, AT, &turns).unwrap());
    let late = stop("late-hook");
    store.record_hook("claude", &late).unwrap();
    assert!(store.record_conversation("claude", &late, "full", &turns).unwrap().1);
    assert!(store.pending_memory_session_list(10).unwrap().is_empty());
}

#[test]
fn a_new_pending_revision_is_not_erased_with_the_previous_l1() {
    let store = TelemetryStore::in_memory();
    let event = capture(&store, &stop("first"));
    store.store_typed_l1_memories(&event, &candidates(1)).unwrap();
    let id = store.local_l1_memory_snapshot().unwrap()[0].id.clone();
    store.conn.lock().unwrap().execute(
        "UPDATE agent_events SET l1_state = 'pending', conversation_text = 'new draft' WHERE event_key = ?1", [&event],
    ).unwrap();
    store.delete_local_l1_memory(&id).unwrap();
    assert!(store.local_l1_memory_snapshot().unwrap().is_empty());
    assert_eq!(store.pending_memory_session_list(10).unwrap()[0].excerpt, "new draft");
    assert!(!suppress_native_l0(&store.conn.lock().unwrap(), "claude", SESSION).unwrap());
}

#[test]
fn failing_l0_purge_rolls_back_l1_tombstone_and_replay_marker() {
    let store = TelemetryStore::in_memory();
    let event = capture(&store, &stop("first"));
    store.store_typed_l1_memories(&event, &candidates(1)).unwrap();
    let id = store.local_l1_memory_snapshot().unwrap()[0].id.clone();
    store.conn.lock().unwrap().execute_batch(
        "CREATE TRIGGER reject_purge BEFORE UPDATE ON agent_events WHEN NEW.conversation_state = 'purged'
         BEGIN SELECT RAISE(ABORT, 'cannot purge'); END;",
    ).unwrap();
    assert!(store.delete_local_l1_memory(&id).is_err());
    assert_eq!(store.local_l1_memory_snapshot().unwrap()[0].id, id);
    assert!(store.tombstoned_l1_ids().unwrap().is_empty());
    assert!(store.conversation_detail_by_event_key(&event).unwrap().is_some());
    assert!(!suppress_native_l0(&store.conn.lock().unwrap(), "claude", SESSION).unwrap());
}
