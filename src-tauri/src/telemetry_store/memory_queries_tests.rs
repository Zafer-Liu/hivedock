use super::*;
use rusqlite::params;

fn test_connection() -> Connection {
    super::super::schema::initialize_database(Connection::open_in_memory().unwrap()).unwrap()
}

fn inventory_revision(conn: &Connection) -> i64 {
    conn.query_row(
        "SELECT revision FROM app_data_revisions WHERE domain = 'memory_inventory'",
        [], |row| row.get(0),
    ).unwrap()
}

fn insert_memory(conn: &Connection, id: &str, user_defined: bool, updated_at: &str) {
    conn.execute(
        "INSERT INTO local_memory_items
         (id, source_event_key, ordinal, memory, memory_type, durability, source, session_id,
          user_defined, event_time, created_at, updated_at)
         VALUES (?1, ?1, 0, '测试 memory', 'fact', 'long_term', 'test', 'session', ?2, ?3, ?3, ?3)",
        params![id, i64::from(user_defined), updated_at],
    ).unwrap();
}

fn link_memory(conn: &Connection, memory: &str, domain: &str, source: &str, weight: f64) {
    conn.execute(
        "INSERT INTO local_memory_domains (memory_id, domain_id, source, weight, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, '2026-01-01', '2026-01-01')",
        params![memory, domain, source, weight],
    ).unwrap();
}

fn item_ids(items: &[LocalMemory]) -> Vec<&str> {
    items.iter().map(|item| item.id.as_str()).collect()
}

fn insert_importance(
    conn: &Connection,
    id: &str,
    pinned: bool,
    pinned_at: Option<&str>,
    recall_count: i64,
) {
    conn.execute(
        "INSERT INTO memory_importance
         (memory_id, score, supporting_sessions, supporting_agents, duplicate_count,
          recall_count, pinned, updated_at, pinned_updated_at)
         VALUES (?1, 42, 3, 2, 1, ?2, ?3, '2026-01-01', ?4)",
        params![id, recall_count, i64::from(pinned), pinned_at],
    ).unwrap();
}

fn insert_peer(
    conn: &Connection,
    id: &str,
    device: &str,
    pinned: bool,
    pinned_at: Option<&str>,
    recall_count: i64,
) {
    conn.execute(
        "INSERT INTO memory_user_state_peer
         (device, memory_id, pinned, pinned_updated_at, recall_count, recall_updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, '2026-01-04')",
        params![device, id, i64::from(pinned), pinned_at, recall_count],
    ).unwrap();
}

#[test]
fn pages_follow_user_timestamp_and_id_order_across_ties() {
    let conn = test_connection();
    for (id, user_defined, updated_at) in [
        ("auto-a", false, "2026-01-02"),
        ("user-a", true, "2026-01-02"),
        ("auto-oldest", false, "2025-01-01"),
        ("auto-b", false, "2026-01-02"),
        ("user-old", true, "2026-01-01"),
        ("auto-old", false, "2026-01-01"),
        ("user-b", true, "2026-01-02"),
        ("auto-new", false, "2026-02-01"),
    ] {
        insert_memory(&conn, id, user_defined, updated_at);
    }
    let mut cursor = None;
    let mut ids = Vec::new();
    let mut page_count = 0;
    loop {
        let page = local_memory_page_on(&conn, cursor.as_ref(), Some(2)).unwrap();
        assert_eq!(page.items.len(), 2);
        for item in &page.items {
            assert_eq!(item.memory, "测试 memory");
            assert_eq!(item.memory_type, "fact");
            assert_eq!(item.durability, "long_term");
            assert_eq!(item.event_time.as_deref(), Some(item.last_update_at.as_str()));
            assert_eq!(item.score, None);
            ids.push(item.id.clone());
        }
        page_count += 1;
        assert!(page_count <= 4, "cursor must advance");
        let Some(next) = page.next_cursor else { break };
        let encoded = serde_json::to_value(&next).unwrap();
        assert_eq!(encoded["user_defined"], next.user_defined);
        assert_eq!(encoded["revision"].as_str(), Some(next.revision.as_str()));
        assert_eq!(next.revision, inventory_revision(&conn).to_string());
        cursor = Some(serde_json::from_value::<MemoryPageCursor>(encoded).unwrap());
    }
    assert_eq!(page_count, 4);
    assert_eq!(ids, [
        "user-b", "user-a", "user-old", "auto-new", "auto-b", "auto-a", "auto-old", "auto-oldest",
    ]);
}

#[test]
fn pages_are_bounded_and_validate_limits_and_cursor() {
    let conn = test_connection();
    for index in 0..1001 {
        insert_memory(&conn, &format!("memory-{index:04}"), false, "2026-01-01");
    }
    let first = local_memory_page_on(&conn, None, None).unwrap();
    assert_eq!(first.items.len(), 500);
    assert_eq!(first.items.first().unwrap().id, "memory-1000");
    let second = local_memory_page_on(&conn, first.next_cursor.as_ref(), None).unwrap();
    assert_eq!(second.items.len(), 500);
    assert_eq!(second.items.first().unwrap().id, "memory-0500");
    let third = local_memory_page_on(&conn, second.next_cursor.as_ref(), None).unwrap();
    assert_eq!(third.items.len(), 1);
    assert_eq!(third.items[0].id, "memory-0000");
    assert!(third.next_cursor.is_none());
    assert!(local_memory_page_on(&conn, None, Some(0)).is_err());
    assert!(local_memory_page_on(&conn, None, Some(501)).is_err());
    assert!(local_memory_page_on(&conn, None, Some(u32::MAX)).is_err());
    for (id, updated_at) in [("", "2026-01-01"), ("memory", "")] {
        let cursor = MemoryPageCursor {
            user_defined: false, updated_at: updated_at.into(), id: id.into(),
            revision: inventory_revision(&conn).to_string(),
        };
        assert!(local_memory_page_on(&conn, Some(&cursor), Some(10)).is_err());
    }
    for revision in ["", "-1", "not-an-integer", "9223372036854775808"] {
        let cursor = MemoryPageCursor {
            user_defined: false, updated_at: "2026-01-01".into(), id: "memory".into(), revision: revision.into(),
        };
        assert!(local_memory_page_on(&conn, Some(&cursor), Some(10)).is_err());
    }
    assert!(serde_json::from_value::<MemoryPageCursor>(serde_json::json!({
        "user_defined": false, "updated_at": "2026-01-01", "id": "memory", "revision": "1", "offset": 4,
    })).is_err());
    assert!(serde_json::from_value::<MemoryPageCursor>(serde_json::json!({
        "user_defined": false, "updated_at": "2026-01-01", "id": "memory",
    })).is_err());
    conn.execute("DELETE FROM local_memory_items", []).unwrap();
    let empty = local_memory_page_on(&conn, None, None).unwrap();
    assert!(empty.items.is_empty());
    assert!(empty.next_cursor.is_none());
}

#[test]
fn deleting_cursor_and_unvisited_rows_requires_restart_without_skipping_rows() {
    let conn = test_connection();
    for id in ["a", "b", "c", "d", "e", "f"] {
        insert_memory(&conn, id, false, "2026-01-01");
    }
    let first = local_memory_page_on(&conn, None, Some(2)).unwrap();
    assert_eq!(first.items.iter().map(|item| item.id.as_str()).collect::<Vec<_>>(), ["f", "e"]);
    conn.execute("DELETE FROM local_memory_items WHERE id IN ('e', 'd')", []).unwrap();
    let error = local_memory_page_on(&conn, first.next_cursor.as_ref(), Some(2)).err().unwrap();
    assert!(error.starts_with(MEMORY_INVENTORY_CHANGED_PREFIX));
    assert!(conn.is_autocommit(), "stale read must release its transaction");
    let restarted = local_memory_page_on(&conn, None, Some(2)).unwrap();
    assert_eq!(restarted.items.iter().map(|item| item.id.as_str()).collect::<Vec<_>>(), ["f", "c"]);
    let last = local_memory_page_on(&conn, restarted.next_cursor.as_ref(), Some(2)).unwrap();
    assert_eq!(last.items.iter().map(|item| item.id.as_str()).collect::<Vec<_>>(), ["b", "a"]);
    assert!(last.next_cursor.is_none());
    assert!(conn.is_autocommit());
}

#[test]
fn ordering_key_changes_and_inserts_reject_stale_cursors() {
    for mutation in [
        "UPDATE local_memory_items SET updated_at = '2026-02-01' WHERE id = 'a'",
        "UPDATE local_memory_items SET user_defined = 1 WHERE id = 'a'",
        "UPDATE local_memory_items SET id = 'z' WHERE id = 'a'",
        "INSERT INTO local_memory_items
         (id, source_event_key, ordinal, memory, memory_type, durability, source, session_id,
          user_defined, created_at, updated_at)
         VALUES ('z', 'z', 0, 'inserted', 'fact', 'long_term', 'test', 'session', 0, '2026-01-01', '2026-01-01')",
    ] {
        let conn = test_connection();
        for id in ["a", "b", "c", "d"] {
            insert_memory(&conn, id, false, "2026-01-01");
        }
        let first = local_memory_page_on(&conn, None, Some(2)).unwrap();
        assert_eq!(first.items.iter().map(|item| item.id.as_str()).collect::<Vec<_>>(), ["d", "c"]);
        conn.execute(mutation, []).unwrap();
        let error = local_memory_page_on(&conn, first.next_cursor.as_ref(), Some(2)).err().unwrap();
        assert!(error.starts_with(MEMORY_INVENTORY_CHANGED_PREFIX), "{mutation}");
        assert!(conn.is_autocommit());
        let mut cursor = None;
        let mut ids = Vec::new();
        loop {
            let page = local_memory_page_on(&conn, cursor.as_ref(), Some(2)).unwrap();
            ids.extend(page.items.into_iter().map(|item| item.id));
            if page.next_cursor.is_none() { break; }
            cursor = page.next_cursor;
        }
        assert_eq!(ids[0], if mutation.contains("'z'") { "z" } else { "a" });
        let expected_count: i64 = conn.query_row("SELECT COUNT(*) FROM local_memory_items", [], |row| row.get(0)).unwrap();
        assert_eq!(ids.len() as i64, expected_count);
        assert_eq!(ids.iter().collect::<HashSet<_>>().len(), ids.len());
    }
}

#[test]
fn inventory_revision_triggers_track_visible_changes_and_initialize_is_idempotent() {
    let conn = test_connection();
    let initial = inventory_revision(&conn);
    insert_memory(&conn, "memory", false, "2026-01-01");
    assert_eq!(inventory_revision(&conn), initial + 1);
    initialize(&conn).unwrap();
    assert_eq!(inventory_revision(&conn), initial + 1);
    conn.execute("UPDATE local_memory_items SET memory = memory WHERE id = 'memory'", []).unwrap();
    assert_eq!(inventory_revision(&conn), initial + 1);
    for (index, mutation) in [
        "UPDATE local_memory_items SET memory = 'new content' WHERE id = 'memory'",
        "UPDATE local_memory_items SET memory_type = 'preference' WHERE id = 'memory'",
        "UPDATE local_memory_items SET durability = 'short_term' WHERE id = 'memory'",
        "UPDATE local_memory_items SET event_time = '2026-01-02' WHERE id = 'memory'",
    ].iter().enumerate() {
        conn.execute(mutation, []).unwrap();
        assert_eq!(inventory_revision(&conn), initial + 2 + index as i64);
    }
    let before_delete = inventory_revision(&conn);
    insert_importance(&conn, "memory", true, Some("2026-01-03"), 1);
    insert_peer(&conn, "memory", "peer", false, Some("2026-01-04"), 2);
    assert_eq!(inventory_revision(&conn), before_delete);
    conn.execute("DELETE FROM local_memory_items WHERE id = 'memory'", []).unwrap();
    assert_eq!(inventory_revision(&conn), before_delete + 1);
}

#[test]
fn browse_limits_rows_and_links_to_the_exact_domain_and_page() {
    let conn = test_connection();
    for (id, user_defined, updated_at) in [
        ("user", true, "2025-01-01"), ("a", false, "2026-01-01"), ("b", false, "2026-01-01"),
        ("untagged", false, "2026-02-01"), ("study-only", false, "2026-03-01"),
    ] {
        insert_memory(&conn, id, user_defined, updated_at);
    }
    for (id, domain, source, weight) in [
        ("user", "work", "auto", 0.2), ("user", "work", "manual", 0.9),
        ("user", "study", "manual", 0.8), ("user", "life", "auto", 0.8),
        ("a", "work", "manual", 0.7), ("b", "work", "manual", 0.6), ("study-only", "study", "auto", 1.0),
    ] {
        link_memory(&conn, id, domain, source, weight);
    }
    // The old inventory showed registered topics even when disabled for routing.
    // Historical links whose catalog entry is missing must never become visible.
    conn.execute_batch("UPDATE memory_domains SET enabled = 0 WHERE id = 'study'; PRAGMA foreign_keys = OFF;").unwrap();
    link_memory(&conn, "b", "missing", "manual", 1.0);
    conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    conn.execute("UPDATE app_data_revisions SET revision = 9007199254740993 WHERE domain = 'memory_domain_links'", []).unwrap();

    let first = local_memory_browse_page_on(&conn, "work", None, Some(2)).unwrap();
    assert_eq!(item_ids(&first.items), ["user", "b"]);
    assert_eq!(serde_json::to_value(&first.links).unwrap(), serde_json::json!({"user": ["work", "life", "study"], "b": ["work"]}));
    let encoded = serde_json::to_value(first.next_cursor.unwrap()).unwrap();
    assert_eq!(encoded["links_revision"].as_str(), Some("9007199254740993"));
    assert!(encoded["position"]["revision"].is_string());
    let cursor: MemoryBrowseCursor = serde_json::from_value(encoded).unwrap();
    let second = local_memory_browse_page_on(&conn, "work", Some(&cursor), Some(2)).unwrap();
    assert_eq!(item_ids(&second.items), ["a"]);
    assert_eq!(serde_json::to_value(second.links).unwrap(), serde_json::json!({"a": ["work"]}));
    assert!(second.next_cursor.is_none());

    let all = local_memory_browse_page_on(&conn, "all", None, Some(5)).unwrap();
    let legacy = local_memory_page_on(&conn, None, Some(5)).unwrap();
    assert_eq!(serde_json::to_value(all.items).unwrap(), serde_json::to_value(legacy.items).unwrap());
    assert!(all.next_cursor.is_none());
    assert!(!all.links.contains_key("untagged"));
    let study = local_memory_browse_page_on(&conn, "study", None, None).unwrap();
    assert_eq!(item_ids(&study.items), ["user", "study-only"]);
    for domain in ["missing", "WORK", " work", "", "ALL", "unclassified"] {
        let empty = local_memory_browse_page_on(&conn, domain, None, None).unwrap();
        assert!(empty.items.is_empty() && empty.links.is_empty() && empty.next_cursor.is_none(), "{domain:?}");
        assert_eq!(memory_stats_on(&conn, browse_domain(domain)).unwrap().total, 0);
    }
    for limit in [0, MEMORY_PAGE_LIMIT + 1] {
        assert!(local_memory_browse_page_on(&conn, "work", None, Some(limit)).is_err());
    }
    conn.execute("INSERT INTO memory_domains (id, name, kind, created_at, updated_at)
                  VALUES ('missing', 'Restored topic', 'custom', 'now', 'now')", []).unwrap();
    let resumed = local_memory_browse_page_on(&conn, "work", Some(&cursor), Some(2));
    assert!(resumed.err().unwrap().starts_with(MEMORY_INVENTORY_CHANGED_PREFIX));
    let restored = local_memory_browse_page_on(&conn, "missing", None, None).unwrap();
    assert_eq!(item_ids(&restored.items), ["b"]);
}

#[test]
fn browse_cursors_reject_different_domains_and_committed_inventory_or_link_changes() {
    let conn = test_connection();
    for id in ["a", "b", "c", "d"] {
        insert_memory(&conn, id, false, "2026-01-01");
        link_memory(&conn, id, "work", "manual", 0.8);
    }
    let first = local_memory_browse_page_on(&conn, "work", None, Some(1)).unwrap();
    for other in ["all", "study", "WORK"] {
        let error = local_memory_browse_page_on(&conn, other, first.next_cursor.as_ref(), Some(1)).err().unwrap();
        assert!(error.starts_with(MEMORY_INVENTORY_CHANGED_PREFIX));
    }
    for (mutation, changes_inventory) in [
        ("INSERT INTO local_memory_domains VALUES ('a', 'life', 0.5, 'auto', 'now', 'now')", false),
        ("UPDATE local_memory_domains SET weight = 0.9 WHERE memory_id = 'a' AND domain_id = 'life'", false),
        ("UPDATE local_memory_domains SET domain_id = 'study' WHERE memory_id = 'a' AND domain_id = 'life'", false),
        ("DELETE FROM local_memory_domains WHERE memory_id = 'a' AND domain_id = 'study'", false),
        ("UPDATE local_memory_items SET memory = 'edited' WHERE id = 'b'", true),
        ("DELETE FROM local_memory_items WHERE id = 'a'", true),
    ] {
        let scoped = local_memory_browse_page_on(&conn, "work", None, Some(1)).unwrap().next_cursor.unwrap();
        let all = local_memory_browse_page_on(&conn, "all", None, Some(1)).unwrap().next_cursor.unwrap();
        let legacy = local_memory_page_on(&conn, None, Some(1)).unwrap().next_cursor.unwrap();
        assert_eq!(conn.execute(mutation, []).unwrap(), 1);
        for (domain, cursor) in [("work", &scoped), ("all", &all)] {
            let error = local_memory_browse_page_on(&conn, domain, Some(cursor), Some(1)).err().unwrap();
            assert!(error.starts_with(MEMORY_INVENTORY_CHANGED_PREFIX), "{mutation}: {error}");
            assert!(conn.is_autocommit());
        }
        assert_eq!(local_memory_page_on(&conn, Some(&legacy), Some(1)).is_err(), changes_inventory, "{mutation}");
    }
    let current = local_memory_browse_page_on(&conn, "work", None, Some(1)).unwrap().next_cursor.unwrap();
    conn.execute_batch("BEGIN; DELETE FROM local_memory_domains; ROLLBACK;").unwrap();
    assert!(local_memory_browse_page_on(&conn, "work", Some(&current), Some(1)).is_ok());
}

#[test]
fn browse_stats_preserve_global_inventory_and_literal_domain_durability() {
    let conn = test_connection();
    for (id, user_defined, kind, durability, domain) in [
        ("local-user-l2:one", true, "Profile", "SESSION", Some("work")),
        ("mirror", false, "preference_candidate", "short_term", Some("work")),
        ("constraint", false, "CoNsTrAiNt", "LONG_TERM", Some("work")),
        ("untagged", false, "conversation", "session", None),
        ("pref", false, "preference", "long_term", Some("study")),
        ("other", false, "decision", "unknown", Some("work")),
    ] {
        insert_memory(&conn, id, user_defined, "2026-01-01");
        conn.execute("UPDATE local_memory_items SET memory_type = ?2, durability = ?3 WHERE id = ?1", params![id, kind, durability]).unwrap();
        if let Some(domain) = domain { link_memory(&conn, id, domain, "auto", 0.7); }
    }
    conn.execute("UPDATE local_memory_items SET origin_device = 'peer' WHERE id = 'mirror'", []).unwrap();
    link_memory(&conn, "mirror", "work", "backfill", 0.9);
    let counts = |stats: LocalMemoryStats| [stats.total, stats.facts, stats.preferences, stats.session_only, stats.short_term, stats.long_term];
    let all = memory_stats_on(&conn, browse_domain("all")).unwrap();
    assert_eq!(counts(all.clone()), [6, 3, 3, 2, 1, 2]);
    assert_eq!(counts(memory_stats_on(&conn, browse_domain("work")).unwrap()), [4, 2, 2, 0, 1, 0]);
    assert_eq!(counts(memory_stats_on(&conn, browse_domain("absent")).unwrap()), [0; 6]);
    let store = TelemetryStore::from_connection(conn);
    assert_eq!(all.total as usize, store.all_l1_memories_for_consolidation().unwrap().len());
    assert_eq!(counts(all), counts(store.local_l1_memory_stats().unwrap()));
}

#[test]
fn v9_upgrade_preserves_rows_and_legacy_cursors_and_starts_tracking_links() {
    use super::super::schema;

    let conn = test_connection();
    for id in ["a", "b", "c"] {
        insert_memory(&conn, id, false, "2026-01-01");
        link_memory(&conn, id, "work", "manual", 0.8);
    }
    let legacy = local_memory_page_on(&conn, None, Some(1)).unwrap().next_cursor.unwrap();
    conn.execute_batch(
        "DROP INDEX idx_memory_browse_domain_members;
         DROP TRIGGER revision_browse_local_memory_domains_insert;
         DROP TRIGGER revision_browse_local_memory_domains_update;
         DROP TRIGGER revision_browse_local_memory_domains_delete;
         DROP TRIGGER revision_browse_memory_domains_insert;
         DROP TRIGGER revision_browse_memory_domains_update;
         DROP TRIGGER revision_browse_memory_domains_delete;
         DELETE FROM app_data_revisions WHERE domain = 'memory_domain_links';
         PRAGMA user_version = 9;",
    ).unwrap();
    let conn = schema::initialize_database(conn).unwrap();
    assert_eq!(conn.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0)).unwrap(), schema::SCHEMA_VERSION);
    assert_eq!(data_revision(&conn, "memory_domain_links").unwrap(), 0);
    let first = local_memory_browse_page_on(&conn, "work", None, Some(1)).unwrap();
    assert_eq!(item_ids(&first.items), ["c"]);
    assert_eq!(serde_json::to_value(first.links).unwrap(), serde_json::json!({"c": ["work"]}));
    link_memory(&conn, "a", "study", "auto", 0.5);
    let conn = schema::initialize_database(conn).unwrap();
    assert_eq!(data_revision(&conn, "memory_domain_links").unwrap(), 1);
    let stale = local_memory_browse_page_on(&conn, "work", first.next_cursor.as_ref(), Some(1)).err().unwrap();
    assert!(stale.starts_with(MEMORY_INVENTORY_CHANGED_PREFIX));
    let next = local_memory_page_on(&conn, Some(&legacy), Some(2)).unwrap();
    assert_eq!(item_ids(&next.items), ["b", "a"]);
    assert!(next.next_cursor.is_none());
}

#[test]
fn user_items_return_every_custom_row_in_inventory_order() {
    let conn = test_connection();
    assert!(local_memory_user_items_on(&conn).unwrap().is_empty());
    for index in 0..503 {
        insert_memory(&conn, &format!("local-user-l2:{index:04}"), true, "2026-01-01");
    }
    insert_memory(&conn, "local-user:legacy", true, "2026-02-01");
    insert_memory(&conn, "automatic", false, "2026-03-01");
    conn.execute("UPDATE local_memory_items SET event_time = NULL WHERE id = 'local-user:legacy'", []).unwrap();
    let items = local_memory_user_items_on(&conn).unwrap();
    assert_eq!(items.len(), 504);
    assert!(items.iter().all(|item| item.user_defined));
    assert_eq!(item_ids(&items[..2]), ["local-user:legacy", "local-user-l2:0502"]);
    assert_eq!(items.last().unwrap().id, "local-user-l2:0000");
    assert_eq!(items[0].event_time, None);
    let first = local_memory_page_on(&conn, None, None).unwrap();
    let last = local_memory_page_on(&conn, Some(&first.next_cursor.unwrap()), None).unwrap();
    assert!(last.next_cursor.is_none());
    assert_eq!(memory_stats_on(&conn, None).unwrap().total as usize, first.items.len() + last.items.len());
    assert_eq!(serde_json::to_value(&items[0]).unwrap(), serde_json::to_value(&first.items[0]).unwrap());
}

#[test]
fn browse_wal_readers_observe_only_committed_items_and_assignments() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("browse.sqlite3");
    let conn = super::super::schema::initialize_database(Connection::open(&path).unwrap()).unwrap();
    for (id, user_defined) in [("a", false), ("b", true)] {
        insert_memory(&conn, id, user_defined, "2026-01-01");
        link_memory(&conn, id, "work", "manual", 1.0);
    }
    let store = TelemetryStore::from_connection(conn);
    let mut writer = Connection::open(&path).unwrap();
    let tx = writer.transaction().unwrap();
    tx.execute("UPDATE local_memory_items SET user_defined = 0 WHERE id = 'b'", []).unwrap();
    tx.execute("UPDATE local_memory_domains SET domain_id = 'study' WHERE memory_id = 'b'", []).unwrap();
    let cursor = store.with_read_connection(|reader| {
        let page = local_memory_browse_page_on(reader, "work", None, Some(1))?;
        assert_eq!(item_ids(&page.items), ["b"]);
        assert_eq!(serde_json::to_value(page.links).unwrap(), serde_json::json!({"b": ["work"]}));
        assert_eq!(memory_stats_on(reader, Some("work"))?.total, 2);
        assert_eq!(item_ids(&local_memory_user_items_on(reader)?), ["b"]);
        Ok(page.next_cursor.unwrap())
    }).unwrap();
    tx.commit().unwrap();
    store.with_read_connection(|reader| {
        let error = local_memory_browse_page_on(reader, "work", Some(&cursor), Some(1)).err().unwrap();
        assert!(error.starts_with(MEMORY_INVENTORY_CHANGED_PREFIX));
        assert_eq!(memory_stats_on(reader, Some("work"))?.total, 1);
        assert!(local_memory_user_items_on(reader)?.is_empty());
        Ok(())
    }).unwrap();
}

#[test]
fn importance_batches_preserve_input_order_duplicates_pins_and_recall_totals() {
    let conn = test_connection();
    let count = IMPORTANCE_BATCH_LIMIT * 2 + 7;
    for index in 0..count {
        let id = format!("memory-{index:04}");
        insert_importance(&conn, &id, false, Some("2026-01-02"), 2);
        insert_peer(&conn, &id, "old", true, Some("2026-01-01"), 3);
        insert_peer(&conn, &id, "new", true, Some("2026-01-03"), 5);
        insert_peer(&conn, &id, "without-pin-decision", false, None, 7);
    }
    insert_peer(&conn, "missing-local", "peer-only", true, Some("2026-01-04"), 99);
    let mut ids = vec![format!("memory-{:04}", count - 1), "memory-0000".into(), "missing-local".into()];
    ids.extend((0..count).rev().map(|index| format!("memory-{index:04}")));
    ids.push("memory-0000".into());
    let records = importance_records_on(&conn, &ids).unwrap();
    let expected_ids: Vec<_> = ids.iter().filter(|id| id.as_str() != "missing-local").map(String::as_str).collect();
    assert_eq!(records.iter().map(|record| record.memory_id.as_str()).collect::<Vec<_>>(), expected_ids);
    assert_eq!(records.len(), count + 3);
    for record in records {
        assert_eq!(record.score, 42);
        assert_eq!(record.supporting_sessions, 3);
        assert_eq!(record.supporting_agents, 2);
        assert_eq!(record.duplicate_count, 1);
        assert_eq!(record.recall_count, 17);
        assert!(record.pinned);
        assert_eq!(record.pinned_updated_at.as_deref(), Some("2026-01-03"));
        assert_eq!(record.updated_at, "2026-01-01");
    }
    assert!(importance_records_on(&conn, &[]).unwrap().is_empty());
    assert!(importance_records_on(&conn, &["missing-local".into()]).unwrap().is_empty());
}

#[test]
fn importance_pin_precedence_keeps_local_ties_and_ignores_missing_timestamps() {
    let conn = test_connection();
    insert_importance(&conn, "local-newer", true, Some("2026-01-03"), 1);
    insert_peer(&conn, "local-newer", "peer", false, Some("2026-01-02"), 2);
    insert_importance(&conn, "local-tie", false, Some("2026-01-03"), 1);
    insert_peer(&conn, "local-tie", "peer", true, Some("2026-01-03"), 2);
    insert_importance(&conn, "no-decision", true, None, 1);
    insert_peer(&conn, "no-decision", "peer", false, None, 2);
    insert_importance(&conn, "peer-tie", false, None, 1);
    insert_peer(&conn, "peer-tie", "first", true, Some("2026-01-03"), 2);
    insert_peer(&conn, "peer-tie", "second", false, Some("2026-01-03"), 3);
    insert_importance(&conn, "peer-newer", false, Some("2026-01-01"), 1);
    insert_peer(&conn, "peer-newer", "first", false, Some("2026-01-02"), 2);
    insert_peer(&conn, "peer-newer", "second", true, Some("2026-01-03"), 3);
    let ids = ["local-newer", "local-tie", "no-decision", "peer-tie", "peer-newer"].map(String::from);
    let records = importance_records_on(&conn, &ids).unwrap();
    assert_eq!(records.iter().map(|record| record.pinned).collect::<Vec<_>>(), [true, false, true, true, true]);
    assert_eq!(records.iter().map(|record| record.recall_count).collect::<Vec<_>>(), [3, 3, 3, 6, 6]);
    assert_eq!(records[2].pinned_updated_at, None);
    assert_eq!(records[3].pinned_updated_at.as_deref(), Some("2026-01-03"));
    assert_eq!(records[4].pinned_updated_at.as_deref(), Some("2026-01-03"));
}

#[test]
fn v9_on_disk_wal_upgrade_preserves_multi_page_inventory_and_uses_browse_index() {
    use super::super::schema;
    use std::time::Instant;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("isolated-v9.sqlite3");
    let conn = schema::initialize_database(Connection::open(&path).unwrap()).unwrap();
    conn.execute_batch("BEGIN IMMEDIATE").unwrap();
    for index in 0..1200 {
        let id = format!("isolated-mem-{index:04}");
        let user_defined = index < 15;
        let updated_at = format!("2026-01-{:02}T12:00:00Z", (index % 28) + 1);
        insert_memory(&conn, &id, user_defined, &updated_at);
        if index % 2 == 0 {
            link_memory(&conn, &id, "work", "auto", 0.8);
        }
        if index % 3 == 0 {
            link_memory(&conn, &id, "study", "manual", 0.9);
        }
        if index < 600 {
            insert_importance(&conn, &id, index % 10 == 0, Some("2026-02-01"), (index % 5) as i64);
        }
    }
    conn.execute_batch("COMMIT").unwrap();

    // Downgrade this isolated on-disk WAL database to exact v9 schema state.
    conn.execute_batch(
        "DROP INDEX idx_memory_browse_domain_members;
         DROP TRIGGER revision_browse_local_memory_domains_insert;
         DROP TRIGGER revision_browse_local_memory_domains_update;
         DROP TRIGGER revision_browse_local_memory_domains_delete;
         DROP TRIGGER revision_browse_memory_domains_insert;
         DROP TRIGGER revision_browse_memory_domains_update;
         DROP TRIGGER revision_browse_memory_domains_delete;
         DELETE FROM app_data_revisions WHERE domain = 'memory_domain_links';
         PRAGMA user_version = 9;",
    ).unwrap();
    drop(conn);

    // Measure real on-disk v9 -> v10 upgrade.
    let started = Instant::now();
    let conn = schema::initialize_database(Connection::open(&path).unwrap()).unwrap();
    let upgrade_ms = started.elapsed().as_millis();
    assert_eq!(conn.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0)).unwrap(), schema::SCHEMA_VERSION);
    assert_eq!(conn.pragma_query_value(None, "journal_mode", |row| row.get::<_, String>(0)).unwrap().to_lowercase(), "wal");
    assert_eq!(data_revision(&conn, "memory_domain_links").unwrap(), 0);

    // Verify query plan uses the new domain-member index.
    let mut plan_stmt = conn.prepare(
        "EXPLAIN QUERY PLAN
         SELECT m.id FROM local_memory_items m
          WHERE m.id IN (SELECT md.memory_id FROM local_memory_domains md
                           JOIN memory_domains d ON d.id = md.domain_id WHERE d.id = 'work')
          ORDER BY m.user_defined DESC, m.updated_at DESC, m.id DESC LIMIT 501",
    ).unwrap();
    let plan: Vec<String> = plan_stmt
        .query_map([], |row| row.get::<_, String>(3))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert!(
        plan.iter().any(|step| step.contains("idx_memory_browse_domain_members")),
        "expected browse query plan to use idx_memory_browse_domain_members, got: {plan:?}"
    );
    drop(plan_stmt);

    // Verify bounded first page + exact total stats + pin update does not invalidate browse cursors.
    let store = TelemetryStore::from_connection(conn);
    let first_all = store.with_read_connection(|r| local_memory_browse_page_on(r, "all", None, None)).unwrap();
    assert_eq!(first_all.items.len(), 500);
    assert!(first_all.next_cursor.is_some());
    assert_eq!(store.with_read_connection(|r| memory_stats_on(r, None)).unwrap().total, 1200);
    assert_eq!(store.with_read_connection(|r| memory_stats_on(r, Some("work"))).unwrap().total, 600);
    assert_eq!(store.with_read_connection(|r| local_memory_user_items_on(r)).unwrap().len(), 15);

    let first_work = store.with_read_connection(|r| local_memory_browse_page_on(r, "work", None, None)).unwrap();
    assert_eq!(first_work.items.len(), 500);
    assert!(first_work.next_cursor.is_some());

    // Pinning an item must NOT bump inventory or domain-link revisions, so the open browse cursor stays valid.
    store.conn.lock().unwrap().execute(
        "UPDATE memory_importance SET pinned = 1, pinned_updated_at = '2026-03-01' WHERE memory_id = 'isolated-mem-0001'",
        [],
    ).unwrap();
    let second_work = store.with_read_connection(|r| {
        local_memory_browse_page_on(r, "work", first_work.next_cursor.as_ref(), None)
    }).unwrap();
    assert_eq!(second_work.items.len(), 100);
    assert!(second_work.next_cursor.is_none());

    // Reopen must be an idempotent fast path (user_version already 10).
    drop(store);
    let reopen_started = Instant::now();
    let reopened = schema::initialize_database(Connection::open(&path).unwrap()).unwrap();
    let reopen_ms = reopen_started.elapsed().as_millis();
    assert_eq!(reopened.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0)).unwrap(), schema::SCHEMA_VERSION);
    eprintln!("[isolated-v9-to-v10] upgrade_ms={upgrade_ms} reopen_ms={reopen_ms} plan={plan:?}");
}

#[test]
fn browse_filters_by_memory_type_and_batch_or_filter_delete_respects_guards() {
    let store = TelemetryStore::in_memory();
    {
        let conn = store.conn.lock().unwrap();
        for (id, text, mtype, user_defined, domain) in [
            ("auto-fact", "自动事实", "fact", 0, "work"),
            ("auto-summary", "自动摘要", "summary", 0, "work"),
            ("auto-pref-legacy", "旧偏好", "preference", 0, "work"),
            ("user-pref", "手动偏好", "preference_candidate", 1, "work"),
            ("plaza:card:0", "广场记忆", "fact", 1, "work"),
            ("study-summary", "学习摘要", "summary", 0, "study"),
        ] {
            conn.execute(
                "INSERT INTO local_memory_items(id, source_event_key, ordinal, memory, memory_type, durability, source, session_id, user_defined, event_time, created_at, updated_at)
                 VALUES(?1, ?1, 0, ?2, ?3, 'long_term', 'test', 's', ?4, '2026-12-20T00:00:00Z', '2026-12-20T00:00:00Z', '2026-12-20T00:00:00Z')",
                rusqlite::params![id, text, mtype, user_defined],
            ).unwrap();
            link_memory(&conn, id, domain, "manual", 1.0);
        }
    }

    // Browse page & stats filtered by preference_candidate include legacy 'preference'.
    let pref_page = store.with_read_connection(|r| {
        local_memory_browse_page_on_filtered(r, "work", Some("preference_candidate"), None, Some(1))
    }).unwrap();
    assert_eq!(pref_page.items.len(), 1);
    let cursor = pref_page.next_cursor.as_ref().unwrap();
    let changed_err = store.with_read_connection(|r| {
        local_memory_browse_page_on_filtered(r, "work", Some("summary"), Some(cursor), Some(1))
    }).err().unwrap();
    assert!(changed_err.starts_with(MEMORY_INVENTORY_CHANGED_PREFIX));
    let pref_stats = store.with_read_connection(|r| {
        memory_stats_on_filtered(r, Some("work"), Some("preference_candidate"))
    }).unwrap();
    assert_eq!(pref_stats.total, 2);

    // Unfiltered delete/preview must be rejected.
    assert!(store.preview_delete_local_l1_by_filter(None, None).is_err());
    assert!(store.delete_local_l1_memories_by_filter(Some("all"), Some("all"), false).is_err());

    // Preview excludes plaza from total_matched and counts auto vs user separately.
    let preview = store.preview_delete_local_l1_by_filter(Some("work"), None).unwrap();
    assert_eq!(preview.auto_count, 3);
    assert_eq!(preview.user_defined_count, 1);
    assert_eq!(preview.plaza_excluded_count, 1);
    assert_eq!(preview.total_matched, 4);

    // Delete by filter (summary + work) keeps study-summary untouched.
    let del_sum = store.delete_local_l1_memories_by_filter(Some("work"), Some("summary"), false).unwrap();
    assert_eq!(del_sum.deleted, 1);
    assert!(store.find_l1_memory_by_id("auto-summary").unwrap().is_none());
    assert!(store.find_l1_memory_by_id("study-summary").unwrap().is_some());

    // Delete by filter protecting user_defined leaves user-pref and plaza intact.
    let del_work_auto = store.delete_local_l1_memories_by_filter(Some("work"), None, false).unwrap();
    assert_eq!(del_work_auto.deleted, 2);
    assert_eq!(del_work_auto.skipped_plaza, 1);
    assert!(store.find_l1_memory_by_id("user-pref").unwrap().is_some());
    assert!(store.find_l1_memory_by_id("plaza:card:0").unwrap().is_some());
    assert!(store.tombstoned_l1_ids().unwrap().contains("auto-fact"));

    // Batch delete skips plaza and deletes remaining user/auto rows.
    let batch = store.delete_local_l1_memories_batch(&[
        "user-pref".into(),
        "plaza:card:0".into(),
        "missing-id".into(),
    ]).unwrap();
    assert_eq!((batch.deleted, batch.skipped_plaza, batch.not_found), (1, 1, 1));
    assert!(store.find_l1_memory_by_id("user-pref").unwrap().is_none());
    assert!(store.find_l1_memory_by_id("plaza:card:0").unwrap().is_some());
}
