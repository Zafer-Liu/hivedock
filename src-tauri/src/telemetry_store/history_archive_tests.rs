use super::*;
use crate::telemetry_store::schema;
use crate::telemetry_store::TelemetryStore;
use chrono::{DateTime, Utc};
use serde_json::json;

fn fixed_now() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2026-12-06T12:00:00Z")
        .unwrap()
        .with_timezone(&Utc)
}

fn open_disk_store(dir: &Path) -> (PathBuf, PathBuf, TelemetryStore) {
    let db_path = dir.join("telemetry.sqlite3");
    let archive_root = dir.join(ARCHIVE_DIR_NAME);
    let conn = schema::initialize_database(Connection::open(&db_path).unwrap()).unwrap();
    (db_path, archive_root, TelemetryStore::from_connection(conn))
}

fn insert_event(
    conn: &Connection,
    key: &str,
    source: &str,
    session_id: &str,
    event_type: &str,
    occurred_at: &str,
    payload_json: &str,
    l1_state: &str,
) {
    conn.execute(
        "INSERT INTO agent_events
         (event_key, source, session_id, event_type, occurred_at, payload_json, conversation_state, l1_state)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'unavailable', ?7)",
        params![key, source, session_id, event_type, occurred_at, payload_json, l1_state],
    )
    .unwrap();
}

fn insert_session_usage(conn: &Connection, source: &str, session_id: &str) {
    conn.execute(
        "INSERT OR REPLACE INTO session_token_usage
         (source, session_id, input_tokens, output_tokens, cached_tokens, origin, refreshed_at)
         VALUES (?1, ?2, 1000, 200, 100, 'native_transcript', '2026-10-01T00:00:00.000Z')",
        params![source, session_id],
    )
    .unwrap();
}

fn insert_mcp_access_log(conn: &Connection, occurred_at: &str, summary: &str, detail: Option<&str>) -> i64 {
    conn.execute(
        "INSERT INTO mcp_access_logs (occurred_at, client_name, tool_name, summary, detail, success)
         VALUES (?1, 'claude', 'session_start_inject', ?2, ?3, 1)",
        params![occurred_at, summary, detail],
    )
    .unwrap();
    conn.last_insert_rowid()
}

#[test]
fn v10_to_v11_upgrade_is_atomic_idempotent_and_does_not_auto_archive() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("v10.sqlite3");
    let conn = schema::initialize_database(Connection::open(&db_path).unwrap()).unwrap();
    let old_payload = json!({"hook_event_name": "PostToolUse", "tool_output": "x".repeat(4096)}).to_string();
    insert_event(&conn, "old-ptu", "claude", "s1", "PostToolUse", "2026-09-01T00:00:00.000Z", &old_payload, "unavailable");
    insert_session_usage(&conn, "claude", "s1");

    // Downgrade isolated DB to v10 state.
    conn.execute_batch(
        "DROP INDEX idx_history_archive_refs_shard;
         DROP TABLE history_archive_refs;
         DROP TABLE history_archive_shards;
         PRAGMA user_version = 10;",
    )
    .unwrap();
    drop(conn);

    // Upgrade v10 -> v11.
    let conn = schema::initialize_database(Connection::open(&db_path).unwrap()).unwrap();
    assert_eq!(
        conn.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0)).unwrap(),
        schema::SCHEMA_VERSION
    );
    // Must never auto-archive during upgrade.
    let stored: String = conn
        .query_row("SELECT payload_json FROM agent_events WHERE event_key = 'old-ptu'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(stored, old_payload);
    let ref_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM history_archive_refs", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ref_count, 0);
    assert!(!dir.path().join(ARCHIVE_DIR_NAME).exists());

    // Idempotent reopen.
    drop(conn);
    let reopened = schema::initialize_database(Connection::open(&db_path).unwrap()).unwrap();
    assert_eq!(
        reopened.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0)).unwrap(),
        schema::SCHEMA_VERSION
    );
}

#[test]
fn eligibility_enforces_all_phase1_guards_and_reports_exclusions() {
    let dir = tempfile::tempdir().unwrap();
    let (_db, archive_root, store) = open_disk_store(dir.path());
    let conn = store.conn.lock().unwrap();
    let payload = json!({"hook_event_name": "PostToolUse", "transcript_path": "/tmp/a.jsonl", "body": "a".repeat(2048)}).to_string();

    // 1. Eligible old PostToolUse (durable usage, inactive, no pending L1)
    insert_event(&conn, "elig-1", "claude", "s-ok", "PostToolUse", "2026-10-01T00:00:00.000Z", &payload, "unavailable");
    insert_session_usage(&conn, "claude", "s-ok");

    // 2. Too recent PostToolUse (5 days ago)
    insert_event(&conn, "recent-1", "claude", "s-recent", "PostToolUse", "2026-12-01T00:00:00.000Z", &payload, "unavailable");
    insert_session_usage(&conn, "claude", "s-recent");

    // 3. Old PostToolUse in an active session (recent event 10 min ago)
    insert_event(&conn, "active-old", "claude", "s-active", "PostToolUse", "2026-10-01T00:00:00.000Z", &payload, "unavailable");
    insert_event(&conn, "active-now", "claude", "s-active", "UserPromptSubmit", "2026-12-06T11:50:00.000Z", "{}", "unavailable");
    insert_session_usage(&conn, "claude", "s-active");

    // 4. Old PostToolUse whose session still has a pending L1 Stop event
    insert_event(&conn, "pend-ptu", "claude", "s-pend", "PostToolUse", "2026-10-01T00:00:00.000Z", &payload, "unavailable");
    insert_event(&conn, "pend-stop", "claude", "s-pend", "Stop", "2026-10-01T00:05:00.000Z", "{}", "pending");
    insert_session_usage(&conn, "claude", "s-pend");

    // 5. Old PostToolUse without durable usage
    insert_event(&conn, "nousage-1", "claude", "s-nousage", "PostToolUse", "2026-10-01T00:00:00.000Z", &payload, "unavailable");

    // 6. Old Stop event (non-PostToolUse must stay hot in Phase 1)
    insert_event(&conn, "stop-old", "claude", "s-ok", "Stop", "2026-10-01T00:02:00.000Z", "{}", "stored");

    // 7. MCP access logs: 1 old with detail (eligible), 1 recent, 1 old NULL detail
    let old_detail = "D".repeat(3000);
    insert_mcp_access_log(&conn, "2026-10-01T00:00:00.000Z", "old inject", Some(&old_detail));
    insert_mcp_access_log(&conn, "2026-12-05T00:00:00.000Z", "new inject", Some("fresh"));
    insert_mcp_access_log(&conn, "2026-10-01T00:01:00.000Z", "skip", None);

    let preview = preview_on(&conn, &archive_root, 30, fixed_now()).unwrap();
    assert_eq!(preview.eligible_event_rows, 1);
    assert_eq!(preview.eligible_event_bytes, payload.len() as u64);
    assert_eq!(preview.eligible_mcp_log_rows, 1);
    assert_eq!(preview.eligible_mcp_log_bytes, old_detail.len() as u64);
    assert_eq!(preview.event_exclusions.too_recent, 1);
    assert_eq!(preview.event_exclusions.active_session, 1);
    assert_eq!(preview.event_exclusions.pending_extraction, 1);
    assert_eq!(preview.event_exclusions.missing_usage, 1);
    assert_eq!(preview.event_exclusions.non_post_tool_use, 3);
    assert_eq!(preview.mcp_log_too_recent, 1);
}

#[test]
fn archive_roundtrip_preserves_projections_transparent_reads_and_transcript_path() {
    let dir = tempfile::tempdir().unwrap();
    let (_db, archive_root, store) = open_disk_store(dir.path());
    let orig_payload = json!({
        "hook_event_name": "PostToolUse",
        "session_id": "sess-archive-1",
        "transcript_path": "C:/logs/sess-archive-1.jsonl",
        "tool_name": "read_file",
        "tool_output": "hello world ".repeat(400),
    })
    .to_string();
    let orig_detail = format!("# Injected Context\n{}", "memory line\n".repeat(300));

    let access_id = {
        let conn = store.conn.lock().unwrap();
        insert_event(&conn, "ev-arch-1", "claude", "sess-archive-1", "PostToolUse", "2026-10-10T08:00:00.000Z", &orig_payload, "unavailable");
        insert_session_usage(&conn, "claude", "sess-archive-1");
        insert_mcp_access_log(&conn, "2026-10-10T08:01:00.000Z", "injected L3", Some(&orig_detail))
    };

    let before_status = store.live_status().unwrap();
    let report = {
        let mut conn = store.conn.lock().unwrap();
        run_archive_on(&mut conn, &archive_root, 30, 100, fixed_now()).unwrap()
    };
    assert_eq!(report.archived_events, 1);
    assert_eq!(report.archived_mcp_logs, 1);
    assert_eq!(report.shards_written, 1);
    assert!(report.compressed_bytes_written < report.raw_bytes_archived);
    assert!(!report.has_more);

    // Projections and row counts must remain identical.
    let after_status = store.live_status().unwrap();
    assert_eq!(before_status.captured_sessions, after_status.captured_sessions);
    assert_eq!(before_status.completed_conversations, after_status.completed_conversations);

    // Hot payload_json stays valid JSON preserving transcript_path; hot detail is NULL.
    {
        let conn = store.conn.lock().unwrap();
        let hot_payload: String = conn
            .query_row("SELECT payload_json FROM agent_events WHERE event_key = 'ev-arch-1'", [], |r| r.get(0))
            .unwrap();
        let parsed: Value = serde_json::from_str(&hot_payload).unwrap();
        assert_eq!(parsed["__hivedock_archived__"], true);
        assert_eq!(parsed["transcript_path"], "C:/logs/sess-archive-1.jsonl");
        assert_eq!(parsed["session_id"], "sess-archive-1");
        assert!(hot_payload.len() < orig_payload.len() / 5);

        let hot_detail: Option<String> = conn
            .query_row("SELECT detail FROM mcp_access_logs WHERE id = ?1", [access_id], |r| r.get(0))
            .unwrap();
        assert!(hot_detail.is_none());

        // Direct archive read returns exact original payload.
        let hydrated_event = read_archived_content_on(&conn, &archive_root, "agent_events", "ev-arch-1", "payload_json")
            .unwrap()
            .unwrap();
        assert_eq!(hydrated_event, orig_payload);

        let verify = verify_shards_on(&conn, &archive_root).unwrap();
        assert_eq!(verify.verified_shards, 1);
        assert_eq!(verify.verified_refs, 2);
        assert!(verify.issues.is_empty());
    }

    // Public mcp_access_logs() transparently hydrates archived detail!
    let logs = store.mcp_access_logs(10).unwrap();
    assert_eq!(logs.len(), 1);
    assert_eq!(logs[0].detail.as_deref(), Some(orig_detail.as_str()));
}

#[test]
fn corrupt_or_missing_shard_returns_explicit_error_never_empty() {
    let dir = tempfile::tempdir().unwrap();
    let (_db, archive_root, store) = open_disk_store(dir.path());
    let detail = "important injected context ".repeat(100);
    {
        let mut conn = store.conn.lock().unwrap();
        insert_mcp_access_log(&conn, "2026-10-01T00:00:00.000Z", "ctx", Some(&detail));
        let report = run_archive_on(&mut conn, &archive_root, 30, 100, fixed_now()).unwrap();
        assert_eq!(report.archived_mcp_logs, 1);
    }

    let shard_rel: String = store
        .conn
        .lock()
        .unwrap()
        .query_row("SELECT relative_path FROM history_archive_shards LIMIT 1", [], |r| r.get(0))
        .unwrap();
    let shard_path = archive_root.join(&shard_rel);

    // 1. Corrupt bytes inside shard -> must error loudly, never return None.
    let mut bytes = fs::read(&shard_path).unwrap();
    let mid = bytes.len() / 2;
    bytes[mid] ^= 0xFF;
    fs::write(&shard_path, &bytes).unwrap();

    assert!(store.mcp_access_logs(10).is_err());
    {
        let conn = store.conn.lock().unwrap();
        let verify = verify_shards_on(&conn, &archive_root).unwrap();
        assert_eq!(verify.issues.len(), 1);
    }

    // 2. Delete shard -> must error loudly.
    fs::remove_file(&shard_path).unwrap();
    assert!(store.mcp_access_logs(10).is_err());
}

#[test]
fn concurrent_hook_modification_skips_row_without_overwriting_new_content() {
    let dir = tempfile::tempdir().unwrap();
    let (_db, archive_root, store) = open_disk_store(dir.path());
    let payload_a = json!({"hook_event_name": "PostToolUse", "v": "a".repeat(1000)}).to_string();
    let payload_b = json!({"hook_event_name": "PostToolUse", "v": "b".repeat(1000)}).to_string();
    let updated_b = json!({"hook_event_name": "PostToolUse", "v": "NEWER_HOOK_CONTENT"}).to_string();

    let mut conn = store.conn.lock().unwrap();
    insert_event(&conn, "ev-a", "claude", "s1", "PostToolUse", "2026-10-01T00:00:00.000Z", &payload_a, "unavailable");
    insert_event(&conn, "ev-b", "claude", "s1", "PostToolUse", "2026-10-01T00:01:00.000Z", &payload_b, "unavailable");
    insert_session_usage(&conn, "claude", "s1");

    let cutoff = "2026-11-06T12:00:00.000Z";
    let active_cutoff = "2026-12-06T11:00:00.000Z";
    let (candidates, _) = collect_archive_candidates(&conn, cutoff, active_cutoff, 100).unwrap();
    assert_eq!(candidates.len(), 2);
    let written = write_shard_file(&archive_root, "batch-cas", "2026-10", 0, candidates).unwrap();

    // Simulate concurrent Hook update to ev-b BEFORE commit_written_shard runs.
    conn.execute("UPDATE agent_events SET payload_json = ?1 WHERE event_key = 'ev-b'", [&updated_b])
        .unwrap();

    let totals = commit_written_shard(&mut conn, "batch-cas", &written).unwrap();
    assert_eq!(totals.archived_events, 1);
    assert_eq!(totals.skipped_concurrent, 1);

    // ev-b must keep the newer Hook content and have no archive ref!
    let live_b: String = conn
        .query_row("SELECT payload_json FROM agent_events WHERE event_key = 'ev-b'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(live_b, updated_b);
    let b_archived: bool = conn
        .query_row("SELECT EXISTS(SELECT 1 FROM history_archive_refs WHERE record_key = 'ev-b')", [], |r| r.get(0))
        .unwrap();
    assert!(!b_archived);
}

#[test]
fn restore_orphan_reconciliation_and_compaction_reclaim_space() {
    let dir = tempfile::tempdir().unwrap();
    let (_db, archive_root, store) = open_disk_store(dir.path());
    let mut originals = Vec::new();
    {
        let conn = store.conn.lock().unwrap();
        insert_session_usage(&conn, "claude", "s-big");
        conn.execute_batch("BEGIN IMMEDIATE").unwrap();
        for i in 0..80 {
            let body = format!("payload-{i:03}-{}", "abcdefghij".repeat(800));
            let payload = json!({"hook_event_name": "PostToolUse", "data": body}).to_string();
            let key = format!("big-ev-{i:03}");
            insert_event(&conn, &key, "claude", "s-big", "PostToolUse", "2026-10-05T00:00:00.000Z", &payload, "unavailable");
            originals.push((key, payload));
        }
        conn.execute_batch("COMMIT; PRAGMA wal_checkpoint(TRUNCATE);").unwrap();
    }

    // Archive all 80 rows.
    let run_report = {
        let mut conn = store.conn.lock().unwrap();
        run_archive_on(&mut conn, &archive_root, 30, 500, fixed_now()).unwrap()
    };
    assert_eq!(run_report.archived_events, 80);
    assert!(run_report.storage.freelist_count > 0, "replacing big payloads should free pages");

    // Compact database and verify main DB shrinks significantly!
    let compact = {
        let conn = store.conn.lock().unwrap();
        compact_database_on(&conn, &archive_root).unwrap()
    };
    assert!(compact.after_main_bytes < compact.before_main_bytes);
    assert_eq!(compact.after_freelist_count, 0);
    assert!(compact.reclaimed_bytes > 200_000, "expected >200KB reclaimed, got {}", compact.reclaimed_bytes);

    // Restore all 80 rows back to SQLite and confirm exact byte-for-byte match.
    let restored = {
        let mut conn = store.conn.lock().unwrap();
        restore_archive_on(&mut conn, &archive_root, 500).unwrap()
    };
    assert_eq!(restored.restored_events, 80);
    assert!(!restored.has_more);
    {
        let conn = store.conn.lock().unwrap();
        for (key, expected) in &originals {
            let actual: String = conn
                .query_row("SELECT payload_json FROM agent_events WHERE event_key = ?1", [key], |r| r.get(0))
                .unwrap();
            assert_eq!(&actual, expected);
        }
    }

    // Plant an extra orphan file and reconcile: both now-unreferenced shards and orphan file removed.
    let orphan_file = archive_root.join("2026-10").join("stray-orphan.jsonl.zst");
    fs::write(&orphan_file, b"orphan-bytes").unwrap();
    let orphans = {
        let mut conn = store.conn.lock().unwrap();
        reconcile_orphans_on(&mut conn, &archive_root).unwrap()
    };
    assert_eq!(orphans.removed_shard_rows, 1);
    assert_eq!(orphans.removed_files, 2);
    assert!(!orphan_file.exists());
}

#[test]
fn backup_export_and_import_bundle_archive_shards_and_reject_corrupt_backup() {
    let src_dir = tempfile::tempdir().unwrap();
    let (_db, src_archive, src_store) = open_disk_store(src_dir.path());
    let secret_detail = "Historical MCP detail to survive backup roundtrip ".repeat(80);
    {
        let mut conn = src_store.conn.lock().unwrap();
        insert_mcp_access_log(&conn, "2026-10-02T00:00:00.000Z", "backup test", Some(&secret_detail));
        let report = run_archive_on(&mut conn, &src_archive, 30, 100, fixed_now()).unwrap();
        assert_eq!(report.archived_mcp_logs, 1);
    }

    let zip_path = src_dir.path().join("bundle.zip");
    let manifest = crate::backup::export_bundle_from_dir(src_dir.path(), &zip_path, &src_store).unwrap();
    assert_eq!(manifest.archive_shard_count, 1);

    // Import into fresh isolated directory and verify transparent archive read works!
    let dst_dir = tempfile::tempdir().unwrap();
    let (_dst_db, _dst_archive, dst_store) = open_disk_store(dst_dir.path());
    let imported = crate::backup::import_bundle_into_dir(dst_dir.path(), &zip_path, &dst_store).unwrap();
    assert_eq!(imported.archive_shards_restored, 1);
    let logs = dst_store.mcp_access_logs(10).unwrap();
    assert_eq!(logs.len(), 1);
    assert_eq!(logs[0].detail.as_deref(), Some(secret_detail.as_str()));

    // Corrupt a shard inside a cloned ZIP and verify import fails WITHOUT touching live DB!
    let corrupt_zip_path = src_dir.path().join("corrupt-bundle.zip");
    {
        let src_file = File::open(&zip_path).unwrap();
        let mut reader = zip::ZipArchive::new(src_file).unwrap();
        let out_file = File::create(&corrupt_zip_path).unwrap();
        let mut writer = zip::ZipWriter::new(out_file);
        for i in 0..reader.len() {
            let mut entry = reader.by_index(i).unwrap();
            let name = entry.name().to_string();
            let options = zip::write::SimpleFileOptions::default();
            if entry.is_dir() {
                writer.add_directory(&name, options).unwrap();
                continue;
            }
            let mut data = Vec::new();
            entry.read_to_end(&mut data).unwrap();
            if name.ends_with(".jsonl.zst") && !data.is_empty() {
                data[0] ^= 0xAA;
            }
            writer.start_file(&name, options).unwrap();
            writer.write_all(&data).unwrap();
        }
        writer.finish().unwrap();
    }

    let guard_dir = tempfile::tempdir().unwrap();
    let (_g_db, _g_archive, guard_store) = open_disk_store(guard_dir.path());
    {
        let conn = guard_store.conn.lock().unwrap();
        insert_mcp_access_log(&conn, "2026-12-01T00:00:00.000Z", "existing live row", Some("keep-me"));
    }
    let err = crate::backup::import_bundle_into_dir(guard_dir.path(), &corrupt_zip_path, &guard_store)
        .err()
        .expect("corrupt archive backup must fail verification");
    assert!(err.contains("校验失败"), "unexpected error: {err}");

    // Existing live row must remain completely untouched!
    let live_logs = guard_store.mcp_access_logs(10).unwrap();
    assert_eq!(live_logs.len(), 1);
    assert_eq!(live_logs[0].detail.as_deref(), Some("keep-me"));
}

// Serialize tests that touch the process-wide `MAINTENANCE_BUSY` gate so
// parallel `cargo test` threads never race on the global atomic.
static TEST_MAINTENANCE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn crash_during_temp_write_leaves_hot_data_intact_and_retry_succeeds() {
    let dir = tempfile::tempdir().unwrap();
    let (db_path, archive_root, store) = open_disk_store(dir.path());
    let orig_payload = json!({"hook_event_name": "PostToolUse", "body": "temp-crash-".repeat(200)}).to_string();
    let orig_detail = "mcp detail before temp crash ".repeat(80);
    {
        let conn = store.conn.lock().unwrap();
        insert_event(&conn, "tmp-ev-1", "claude", "s-tmp", "PostToolUse", "2026-10-03T00:00:00.000Z", &orig_payload, "unavailable");
        insert_session_usage(&conn, "claude", "s-tmp");
        insert_mcp_access_log(&conn, "2026-10-03T00:01:00.000Z", "tmp-mcp", Some(&orig_detail));
    }
    drop(store);

    // Simulate a crash mid-write leaving a truncated `.tmp` file under `history-archive/.tmp/`.
    let tmp_dir = archive_root.join(".tmp");
    fs::create_dir_all(&tmp_dir).unwrap();
    let stray_tmp = tmp_dir.join("2026-10-crashed-000.tmp");
    fs::write(&stray_tmp, b"\x28\xb5\x2f\xfdtruncated-partial-frame").unwrap();

    // Simulate restart by reopening the DB file.
    let restarted = TelemetryStore::from_connection(
        schema::initialize_database(Connection::open(&db_path).unwrap()).unwrap(),
    );
    {
        let conn = restarted.conn.lock().unwrap();
        let hot: String = conn
            .query_row("SELECT payload_json FROM agent_events WHERE event_key = 'tmp-ev-1'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(hot, orig_payload);
        let verify = verify_shards_on(&conn, &archive_root).unwrap();
        assert_eq!(verify.verified_shards, 0);
        assert!(verify.issues.is_empty());
    }
    let logs = restarted.mcp_access_logs(10).unwrap();
    assert_eq!(logs[0].detail.as_deref(), Some(orig_detail.as_str()));

    // Backup export must ignore `.tmp/` files.
    let zip_path = dir.path().join("after-tmp-crash.zip");
    let manifest = crate::backup::export_bundle_from_dir(dir.path(), &zip_path, &restarted).unwrap();
    assert_eq!(manifest.archive_shard_count, 0);

    // Retry archival succeeds cleanly and orphan reconciliation removes the stray `.tmp`.
    let report = {
        let mut conn = restarted.conn.lock().unwrap();
        run_archive_on(&mut conn, &archive_root, 30, 100, fixed_now()).unwrap()
    };
    assert_eq!(report.archived_events, 1);
    assert_eq!(report.archived_mcp_logs, 1);

    let orphans = {
        let mut conn = restarted.conn.lock().unwrap();
        reconcile_orphans_on(&mut conn, &archive_root).unwrap()
    };
    assert_eq!(orphans.removed_files, 1);
    assert!(!stray_tmp.exists());

    // Newly committed shard remains valid and readable after reconciliation.
    let logs_after = restarted.mcp_access_logs(10).unwrap();
    assert_eq!(logs_after[0].detail.as_deref(), Some(orig_detail.as_str()));
    let verify_after = {
        let conn = restarted.conn.lock().unwrap();
        verify_shards_on(&conn, &archive_root).unwrap()
    };
    assert_eq!(verify_after.verified_shards, 1);
    assert!(verify_after.issues.is_empty());
}

#[test]
fn crash_after_atomic_rename_before_db_commit_recovers_and_reconciles_orphan() {
    let dir = tempfile::tempdir().unwrap();
    let (db_path, archive_root, store) = open_disk_store(dir.path());
    let payload = json!({"hook_event_name": "PostToolUse", "data": "pre-commit-".repeat(250)}).to_string();
    {
        let conn = store.conn.lock().unwrap();
        insert_event(&conn, "ren-ev-1", "claude", "s-ren", "PostToolUse", "2026-10-04T00:00:00.000Z", &payload, "unavailable");
        insert_session_usage(&conn, "claude", "s-ren");

        // Write, fsync, verify, and atomically rename shard to final path,
        // then crash BEFORE `commit_written_shard` commits to SQLite.
        let cutoff = "2026-11-06T12:00:00.000Z";
        let active_cutoff = "2026-12-06T11:00:00.000Z";
        let (candidates, _) = collect_archive_candidates(&conn, cutoff, active_cutoff, 100).unwrap();
        let written = write_shard_file(&archive_root, "crashed-batch", "2026-10", 0, candidates).unwrap();
        assert!(archive_root.join(&written.relative_path).exists());
    }
    drop(store);

    // Reopen DB (simulating process restart after crash).
    let restarted = TelemetryStore::from_connection(
        schema::initialize_database(Connection::open(&db_path).unwrap()).unwrap(),
    );
    {
        let conn = restarted.conn.lock().unwrap();
        let hot: String = conn
            .query_row("SELECT payload_json FROM agent_events WHERE event_key = 'ren-ev-1'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(hot, payload);
        let ref_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM history_archive_refs", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ref_count, 0);
        let verify = verify_shards_on(&conn, &archive_root).unwrap();
        assert!(verify.issues.is_empty());
    }

    // Retry archival succeeds with a new batch; orphan reconcile deletes only the pre-crash shard.
    let retry = {
        let mut conn = restarted.conn.lock().unwrap();
        run_archive_on(&mut conn, &archive_root, 30, 100, fixed_now()).unwrap()
    };
    assert_eq!(retry.archived_events, 1);
    assert_eq!(retry.shards_written, 1);

    let orphans = {
        let mut conn = restarted.conn.lock().unwrap();
        reconcile_orphans_on(&mut conn, &archive_root).unwrap()
    };
    assert_eq!(orphans.removed_files, 1);
    assert_eq!(orphans.removed_shard_rows, 0);

    let conn = restarted.conn.lock().unwrap();
    let hydrated = read_archived_content_on(&conn, &archive_root, "agent_events", "ren-ev-1", "payload_json")
        .unwrap()
        .unwrap();
    assert_eq!(hydrated, payload);
    let verify = verify_shards_on(&conn, &archive_root).unwrap();
    assert_eq!(verify.verified_shards, 1);
    assert!(verify.issues.is_empty());
}

#[test]
fn crash_mid_multi_shard_batch_and_mid_restore_retry_idempotently() {
    let dir = tempfile::tempdir().unwrap();
    let (db_path, archive_root, store) = open_disk_store(dir.path());
    let payload_sep = json!({"hook_event_name": "PostToolUse", "m": "sep", "body": "S".repeat(1500)}).to_string();
    let payload_oct = json!({"hook_event_name": "PostToolUse", "m": "oct", "body": "O".repeat(1500)}).to_string();
    {
        let mut conn = store.conn.lock().unwrap();
        insert_event(&conn, "sep-1", "claude", "s-multi", "PostToolUse", "2026-09-15T00:00:00.000Z", &payload_sep, "unavailable");
        insert_event(&conn, "oct-1", "claude", "s-multi", "PostToolUse", "2026-10-15T00:00:00.000Z", &payload_oct, "unavailable");
        insert_session_usage(&conn, "claude", "s-multi");

        let cutoff = "2026-11-06T12:00:00.000Z";
        let active_cutoff = "2026-12-06T11:00:00.000Z";
        let (candidates, _) = collect_archive_candidates(&conn, cutoff, active_cutoff, 100).unwrap();
        let partitions = partition_candidates(candidates);
        assert_eq!(partitions.len(), 2, "two months should yield two distinct shards");

        // Shard 1 commits cleanly.
        let (m1, p1, c1) = partitions[0].clone();
        let written1 = write_shard_file(&archive_root, "mid-batch", &m1, p1, c1).unwrap();
        let totals1 = commit_written_shard(&mut conn, "mid-batch", &written1).unwrap();
        assert_eq!(totals1.archived_events, 1);

        // Shard 2 writes to disk, begins a SQLite transaction, and rolls back mid-commit.
        let (m2, p2, c2) = partitions[1].clone();
        let written2 = write_shard_file(&archive_root, "mid-batch", &m2, p2, c2).unwrap();
        {
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .unwrap();
            tx.execute(
                "INSERT INTO history_archive_shards
                 (shard_id, format_version, compression, relative_path, sha256,
                  record_count, raw_bytes, compressed_bytes, batch_id, created_at)
                 VALUES (?1, 1, 'zstd', ?2, ?3, 1, 10, 10, 'mid-batch', '2026-12-06T00:00:00Z')",
                params![written2.shard_id, written2.relative_path, written2.sha256],
            )
            .unwrap();
            tx.rollback().unwrap();
        }
    }
    drop(store);

    // Restart: shard 1 is archived & readable, shard 2 row is still hot, retry finishes shard 2.
    let restarted = TelemetryStore::from_connection(
        schema::initialize_database(Connection::open(&db_path).unwrap()).unwrap(),
    );
    {
        let mut conn = restarted.conn.lock().unwrap();
        let sep_read = read_archived_content_on(&conn, &archive_root, "agent_events", "sep-1", "payload_json")
            .unwrap()
            .unwrap();
        assert_eq!(sep_read, payload_sep);
        let oct_hot: String = conn
            .query_row("SELECT payload_json FROM agent_events WHERE event_key = 'oct-1'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(oct_hot, payload_oct);

        let retry = run_archive_on(&mut conn, &archive_root, 30, 100, fixed_now()).unwrap();
        assert_eq!(retry.archived_events, 1);
        let verify = verify_shards_on(&conn, &archive_root).unwrap();
        assert_eq!(verify.verified_shards, 2);
        assert_eq!(verify.verified_refs, 2);
        assert!(verify.issues.is_empty());

        // Partial restore (1 of 2 rows) followed by restart & second restore completes byte-for-byte.
        let r1 = restore_archive_on(&mut conn, &archive_root, 1).unwrap();
        assert_eq!(r1.restored_events, 1);
        assert!(r1.has_more);
    }
    drop(restarted);

    let restarted2 = TelemetryStore::from_connection(
        schema::initialize_database(Connection::open(&db_path).unwrap()).unwrap(),
    );
    let mut conn = restarted2.conn.lock().unwrap();
    let r2 = restore_archive_on(&mut conn, &archive_root, 10).unwrap();
    assert_eq!(r2.restored_events, 1);
    assert!(!r2.has_more);
    let sep_final: String = conn
        .query_row("SELECT payload_json FROM agent_events WHERE event_key = 'sep-1'", [], |r| r.get(0))
        .unwrap();
    let oct_final: String = conn
        .query_row("SELECT payload_json FROM agent_events WHERE event_key = 'oct-1'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(sep_final, payload_sep);
    assert_eq!(oct_final, payload_oct);
}

#[test]
fn backup_import_archive_swap_failure_rolls_back_live_archive() {
    let dir = tempfile::tempdir().unwrap();
    let live = dir.path().join(ARCHIVE_DIR_NAME);
    let staging = dir.path().join(".history-archive-staging-test");
    let old = dir.path().join(".history-archive-old-test");

    fs::create_dir_all(live.join("2026-09")).unwrap();
    fs::write(live.join("2026-09").join("keep.jsonl.zst"), b"original-live-shard").unwrap();
    fs::create_dir_all(staging.join("2026-10")).unwrap();
    fs::write(staging.join("2026-10").join("incoming.jsonl.zst"), b"new-staged-shard").unwrap();

    // First rename (`live -> old`) succeeds; second rename (`staging -> live`) fails.
    let mut calls = 0usize;
    let err = crate::backup::swap_archive_directory_with(&live, &staging, &old, |from, to| {
        calls += 1;
        if calls == 1 {
            fs::rename(from, to)
        } else {
            Err(std::io::Error::other("simulated rename interruption"))
        }
    })
    .err()
    .expect("simulated swap fault must return error");
    assert!(err.contains("写入历史归档目录失败"), "unexpected error: {err}");

    // Original live archive must be rolled back intact; staging & old cleaned up.
    assert_eq!(
        fs::read(live.join("2026-09").join("keep.jsonl.zst")).unwrap(),
        b"original-live-shard"
    );
    assert!(!staging.exists());
    assert!(!old.exists());
}

#[test]
fn archive_and_compact_preserve_memories_layer_provenance_and_multi_device_usage() {
    let dir = tempfile::tempdir().unwrap();
    let (_db, archive_root, store) = open_disk_store(dir.path());
    let stop_payload = json!({"hook_event_name": "Stop", "last_assistant_message": "Final decision"}).to_string();
    let ptu_payload = json!({
        "hook_event_name": "PostToolUse",
        "session_id": "sess-inv",
        "transcript_path": "C:/transcripts/sess-inv.jsonl",
        "tool_name": "grep",
        "tool_output": "match line\n".repeat(400)
    })
    .to_string();
    let mcp_detail = "L3 profile injected content ".repeat(120);

    {
        let conn = store.conn.lock().unwrap();
        insert_event(&conn, "inv-ptu-1", "claude", "sess-inv", "PostToolUse", "2026-10-01T08:00:00.000Z", &ptu_payload, "unavailable");
        insert_event(&conn, "inv-stop-1", "claude", "sess-inv", "Stop", "2026-10-01T08:05:00.000Z", &stop_payload, "stored");
        insert_session_usage(&conn, "claude", "sess-inv");
        insert_mcp_access_log(&conn, "2026-10-01T08:06:00.000Z", "inject", Some(&mcp_detail));

        // Multi-device / multi-source usage_records.
        conn.execute(
            "INSERT INTO usage_records
             (record_id, source, session_id, occurred_at, model, record_kind,
              input_tokens, output_tokens, cached_tokens, origin)
             VALUES
             ('req-dev-a-1', 'claude', 'sess-inv', '2026-10-01T08:01:00.000Z', 'claude-sonnet-4', 'turn', 1200, 300, 100, 'native_transcript'),
             ('req-dev-b-2', 'codex', 'sess-codex', '2026-10-02T09:30:00.000Z', 'gpt-5', 'turn', 2400, 600, 200, 'native_transcript')",
            [],
        )
        .unwrap();

        // L1 memory + pinned/recall importance + L2 layer document + L2 provenance link.
        conn.execute(
            "INSERT INTO local_memory_items
             (id, source_event_key, ordinal, memory, memory_type, durability, source, session_id, created_at, updated_at)
             VALUES
             ('mem-1', 'inv-stop-1', 0, 'Always keep archival opt-in', 'decision', 'long_term',
              'claude', 'sess-inv', '2026-10-01T08:05:00.000Z', '2026-10-01T08:05:00.000Z')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO memory_importance
             (memory_id, score, pinned, recall_count, updated_at)
             VALUES ('mem-1', 92.5, 1, 7, '2026-10-01T08:05:00.000Z')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO memory_layer_documents
             (id, layer, scope, content, state, created_at)
             VALUES ('doc-l2-1', 'l2', 'global', 'Summary of decisions', 'published', '2026-10-07T00:00:00.000Z')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO memory_layer_sources (document_id, source_layer, source_id)
             VALUES ('doc-l2-1', 'l1', 'mem-1')",
            [],
        )
        .unwrap();
    }

    let snapshot = |conn: &Connection| -> (
        Vec<(String, String, String, i64, i64, String)>,
        Vec<(String, String, String)>,
        Vec<(String, String, Option<String>, i64, i64, i64)>,
        String,
    ) {
        let mut mem_stmt = conn
            .prepare(
                "SELECT m.id, m.memory, m.memory_type, COALESCE(i.pinned, 0), COALESCE(i.recall_count, 0), m.source_event_key
                   FROM local_memory_items m
                   LEFT JOIN memory_importance i ON i.memory_id = m.id
                  ORDER BY m.id",
            )
            .unwrap();
        let mems = mem_stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();

        let mut prov_stmt = conn
            .prepare("SELECT document_id, source_layer, source_id FROM memory_layer_sources ORDER BY document_id, source_id")
            .unwrap();
        let provs = prov_stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();

        let mut usage_stmt = conn
            .prepare("SELECT record_id, source, model, input_tokens, output_tokens, cached_tokens FROM usage_records ORDER BY record_id")
            .unwrap();
        let usage = usage_stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();

        let stop_json: String = conn
            .query_row("SELECT payload_json FROM agent_events WHERE event_key = 'inv-stop-1'", [], |r| r.get(0))
            .unwrap();
        (mems, provs, usage, stop_json)
    };

    let before = {
        let conn = store.conn.lock().unwrap();
        snapshot(&conn)
    };

    // Archive + compact.
    {
        let mut conn = store.conn.lock().unwrap();
        let report = run_archive_on(&mut conn, &archive_root, 30, 100, fixed_now()).unwrap();
        assert_eq!(report.archived_events, 1);
        assert_eq!(report.archived_mcp_logs, 1);
        let _compact = compact_database_on(&conn, &archive_root).unwrap();
    }
    store.invalidate_read_connections().unwrap();

    let after = {
        let conn = store.conn.lock().unwrap();
        snapshot(&conn)
    };
    assert_eq!(before, after);

    // Transparent reads still return full archived PostToolUse and MCP detail.
    let logs = store.mcp_access_logs(10).unwrap();
    assert_eq!(logs[0].detail.as_deref(), Some(mcp_detail.as_str()));
    let conn = store.conn.lock().unwrap();
    let resolved = resolve_hot_or_archived(&conn, "agent_events", "inv-ptu-1", "payload_json", None)
        .unwrap()
        .unwrap();
    assert_eq!(resolved, ptu_payload);
}

#[test]
fn background_scheduler_config_due_logic_and_foreground_busy_yielding() {
    let _serial = TEST_MAINTENANCE_LOCK.lock().unwrap();

    // 1. Default config is strictly opt-in (`enabled == false`), clamping bounds enforced.
    let defaults = scheduler::parse_auto_config(None);
    assert!(!defaults.enabled);
    assert_eq!(defaults.retention_days, 30);
    assert_eq!(defaults.interval_hours, 24);
    assert_eq!(defaults.batch_rows, 500);

    let clamped = scheduler::parse_auto_config(Some(json!({
        "enabled": true,
        "retention_days": 0,
        "interval_hours": 999,
        "batch_rows": 99999
    })));
    assert!(clamped.enabled);
    assert_eq!(clamped.retention_days, 1);
    assert_eq!(clamped.interval_hours, 168);
    assert_eq!(clamped.batch_rows, 2000);

    // 2. Schedule due checks.
    let now = fixed_now();
    let mut state = scheduler::HistoryArchiveAutoState::default();
    assert!(!scheduler::is_schedule_due(&defaults, &state, now));
    let enabled_cfg = scheduler::HistoryArchiveAutoConfig {
        enabled: true,
        retention_days: 30,
        interval_hours: 24,
        batch_rows: 50,
    };
    assert!(scheduler::is_schedule_due(&enabled_cfg, &state, now));
    state.last_run_at = Some("2026-12-06T00:00:00Z".to_string());
    assert!(!scheduler::is_schedule_due(&enabled_cfg, &state, now));
    state.last_run_at = Some("2026-12-05T11:59:59Z".to_string());
    assert!(scheduler::is_schedule_due(&enabled_cfg, &state, now));

    // 3. Seed 65 eligible rows on an isolated disk store.
    let dir = tempfile::tempdir().unwrap();
    let (_db, _archive_root, store) = open_disk_store(dir.path());
    {
        let conn = store.conn.lock().unwrap();
        insert_session_usage(&conn, "claude", "s-bg");
        conn.execute_batch("BEGIN IMMEDIATE").unwrap();
        for i in 0..65 {
            // >4 KiB per payload guarantees SQLite overflow pages so replacing
            // hot payloads yields freelist pages (proving VACUUM did not run).
            let payload = json!({"hook_event_name": "PostToolUse", "seq": i, "pad": "Z".repeat(6144)}).to_string();
            insert_event(&conn, &format!("bg-ev-{i:03}"), "claude", "s-bg", "PostToolUse", "2026-10-01T00:00:00.000Z", &payload, "unavailable");
        }
        conn.execute_batch("COMMIT; PRAGMA wal_checkpoint(TRUNCATE);").unwrap();
    }

    // Disabled config -> SkippedDisabled.
    let step = scheduler::run_archive_background_step(&store, &defaults, now, std::time::Duration::ZERO).unwrap();
    assert!(matches!(step, scheduler::BackgroundArchiveStep::SkippedDisabled));

    // Writer busy -> YieldedBusy without blocking!
    {
        let _writer_hold = store.conn.lock().unwrap();
        let step = scheduler::run_archive_background_step(&store, &enabled_cfg, now, std::time::Duration::ZERO).unwrap();
        assert!(matches!(step, scheduler::BackgroundArchiveStep::YieldedBusy));
    }

    // Foreground reader active on another thread -> YieldedBusy without blocking!
    {
        let entered = std::sync::Arc::new(std::sync::Barrier::new(2));
        let release = std::sync::Arc::new(std::sync::Barrier::new(2));
        let store_reader = store.clone();
        let entered_r = entered.clone();
        let release_r = release.clone();
        let handle = std::thread::spawn(move || {
            store_reader
                .with_read_connection(|_conn| {
                    entered_r.wait();
                    release_r.wait();
                    Ok(())
                })
                .unwrap();
        });
        entered.wait();
        let step = scheduler::run_archive_background_step(&store, &enabled_cfg, now, std::time::Duration::ZERO).unwrap();
        release.wait();
        handle.join().unwrap();
        assert!(matches!(step, scheduler::BackgroundArchiveStep::YieldedBusy));
    }

    // Manual maintenance guard held -> YieldedBusy!
    {
        let _manual_hold = MaintenanceGuard::try_acquire().unwrap();
        let step = scheduler::run_archive_background_step(&store, &enabled_cfg, now, std::time::Duration::ZERO).unwrap();
        assert!(matches!(step, scheduler::BackgroundArchiveStep::YieldedBusy));
    }

    // Idle + enabled: bounded 50-row batch archives 50 rows (`has_more = true`),
    // then next step archives remaining 15 (`has_more = false`), and NEVER runs VACUUM.
    let step1 = scheduler::run_archive_background_step(&store, &enabled_cfg, now, std::time::Duration::ZERO).unwrap();
    match step1 {
        scheduler::BackgroundArchiveStep::Completed { report, yielded_early } => {
            assert!(!yielded_early);
            assert_eq!(report.archived_events, 50);
            assert!(report.has_more);
        }
        other => panic!("expected Completed, got {other:?}"),
    }
    let step2 = scheduler::run_archive_background_step(&store, &enabled_cfg, now, std::time::Duration::ZERO).unwrap();
    match step2 {
        scheduler::BackgroundArchiveStep::Completed { report, yielded_early } => {
            assert!(!yielded_early);
            assert_eq!(report.archived_events, 15);
            assert!(!report.has_more);
            assert!(
                report.storage.freelist_count > 0,
                "background archival must never run VACUUM automatically"
            );
        }
        other => panic!("expected Completed, got {other:?}"),
    }
}

#[test]
fn concurrent_hook_writes_and_reads_during_archival_lose_zero_events() {
    let _serial = TEST_MAINTENANCE_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (_db, archive_root, store) = open_disk_store(dir.path());
    {
        let conn = store.conn.lock().unwrap();
        insert_session_usage(&conn, "claude", "s-conc-old");
        conn.execute_batch("BEGIN IMMEDIATE").unwrap();
        for i in 0..60 {
            let month = if i < 30 { "2026-09-10" } else { "2026-10-10" };
            let payload = json!({"hook_event_name": "PostToolUse", "idx": i, "body": "C".repeat(2500)}).to_string();
            insert_event(&conn, &format!("old-conc-{i:03}"), "claude", "s-conc-old", "PostToolUse", &format!("{month}T00:00:00.000Z"), &payload, "unavailable");
        }
        for i in 0..10 {
            insert_mcp_access_log(&conn, "2026-10-05T00:00:00.000Z", "old-mcp", Some(&format!("detail-{i}-{}", "M".repeat(800))));
        }
        conn.execute_batch("COMMIT").unwrap();
    }

    let archiver_store = store.clone();
    let archiver = std::thread::spawn(move || {
        run_archive_on_store_with_options(
            &archiver_store,
            30,
            200,
            fixed_now(),
            false,
            std::time::Duration::from_millis(2),
        )
    });

    // Concurrently append 25 new Hook events and perform live UI/MCP reads.
    for i in 0..25 {
        let new_payload = json!({"hook_event_name": "PostToolUse", "live_seq": i}).to_string();
        {
            let conn = store.conn.lock().unwrap();
            insert_event(
                &conn,
                &format!("live-hook-{i:03}"),
                "claude",
                "s-live-now",
                "PostToolUse",
                "2026-12-06T11:59:00.000Z",
                &new_payload,
                "unavailable",
            );
        }
        let _status = store.live_status().unwrap();
        let logs = store.mcp_access_logs(20).unwrap();
        assert_eq!(logs.len(), 10);
        for log in &logs {
            assert!(log.detail.as_deref().unwrap_or("").starts_with("detail-"));
        }
    }

    let (report, _) = archiver.join().unwrap().unwrap();
    assert_eq!(report.archived_events, 60);
    assert_eq!(report.archived_mcp_logs, 10);

    // Every newly appended Hook event must remain untouched and hot.
    let conn = store.conn.lock().unwrap();
    let live_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM agent_events WHERE session_id = 's-live-now'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(live_count, 25);
    let verify = verify_shards_on(&conn, &archive_root).unwrap();
    assert_eq!(verify.verified_refs, 70);
    assert!(verify.issues.is_empty());
}

#[test]
fn post_tool_use_hook_ingest_compacts_payload_and_preserves_dedup_and_locator_fields() {
    let dir = tempfile::tempdir().unwrap();
    let (_db, archive_root, store) = open_disk_store(dir.path());

    let big_ptu = json!({
        "hook_event_name": "PostToolUse",
        "session_id": "sess-compact-1",
        "cwd": "F:/Projects/Agent_Manager",
        "transcript_path": "C:/logs/sess-compact-1.jsonl",
        "tool_name": "read_file",
        "tool_use_id": "toolu_123",
        "timestamp": "2026-10-01T00:00:00.000Z",
        "tool_input": {"path": "huge.txt"},
        "tool_response": "output line\n".repeat(4000),
    });
    let big_stop = json!({
        "hook_event_name": "Stop",
        "session_id": "sess-compact-1",
        "transcript_path": "C:/logs/sess-compact-1.jsonl",
        "timestamp": "2026-10-01T00:01:00.000Z",
        "last_assistant_message": "Final assistant reply to keep verbatim.".repeat(40),
    });

    // Deliver the same PostToolUse twice (must deduplicate) and a Stop event (must stay verbatim).
    store.record_hook("claude", &big_ptu).unwrap();
    store.record_hook("claude", &big_ptu).unwrap();
    store.record_hook("claude", &big_stop).unwrap();

    let conn = store.conn.lock().unwrap();
    insert_session_usage(&conn, "claude", "sess-compact-1");

    let ptu_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM agent_events WHERE event_type = 'PostToolUse'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ptu_count, 1, "duplicate PostToolUse hook delivery must deduplicate by raw digest");

    let stored_ptu: String = conn
        .query_row("SELECT payload_json FROM agent_events WHERE event_type = 'PostToolUse'", [], |r| r.get(0))
        .unwrap();
    assert!(stored_ptu.len() <= 512, "compacted PostToolUse should be compact, got {} bytes", stored_ptu.len());
    let parsed: Value = serde_json::from_str(&stored_ptu).unwrap();
    assert_eq!(parsed["__hivedock_compacted__"], true);
    assert_eq!(parsed["transcript_path"], "C:/logs/sess-compact-1.jsonl");
    assert_eq!(parsed["tool_name"], "read_file");
    assert_eq!(parsed["session_id"], "sess-compact-1");
    assert!(parsed.get("tool_response").is_none());
    assert!(parsed["raw_bytes"].as_u64().unwrap() > 40_000);

    // Stop event must retain its full original payload untouched.
    let stored_stop: String = conn
        .query_row("SELECT payload_json FROM agent_events WHERE event_type = 'Stop'", [], |r| r.get(0))
        .unwrap();
    assert!(stored_stop.contains("Final assistant reply to keep verbatim."));

    // Already-compacted PostToolUse rows are NOT queued for pointless Phase 1 archival.
    let preview = preview_on(&conn, &archive_root, 30, fixed_now()).unwrap();
    assert_eq!(preview.eligible_event_rows, 0);
}

/// Optional real-volume dry run on an isolated backup copy (NEVER touches daily DB).
/// Run explicitly with:
///   HIVEDOCK_DRYRUN_DB_DIR=<isolated-copy-dir> HIVEDOCK_DRYRUN_DAYS=7
///   cargo test --manifest-path src-tauri/Cargo.toml --lib telemetry_store::history_archive::tests::dryrun_real_db_copy_from_env -- --ignored --nocapture
#[test]
#[ignore]
fn dryrun_real_db_copy_from_env() {
    let dir_str = std::env::var("HIVEDOCK_DRYRUN_DB_DIR")
        .expect("set HIVEDOCK_DRYRUN_DB_DIR to an isolated copy directory");
    let lower = dir_str.to_ascii_lowercase();
    assert!(
        !lower.contains("\\appdata\\roaming\\agent-manager")
            && !lower.contains("/appdata/roaming/agent-manager")
            && !lower.contains("\\appdata\\roaming\\hivedock")
            && !lower.contains("/appdata/roaming/hivedock"),
        "refusing to run dry-run inside live AppData directory: {dir_str}"
    );
    let days: u32 = std::env::var("HIVEDOCK_DRYRUN_DAYS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(7);

    let dir = PathBuf::from(&dir_str);
    let db_path = dir.join("telemetry.sqlite3");
    let archive_root = dir.join(ARCHIVE_DIR_NAME);
    assert!(db_path.exists(), "missing copy DB at {}", db_path.display());

    let conn = schema::initialize_database(Connection::open(&db_path).unwrap()).unwrap();
    let store = TelemetryStore::from_connection(conn);
    let now = chrono::Utc::now();

    // Snapshot key invariants BEFORE archival.
    let before_invariants: (i64, i64, i64, i64, i64, i64, i64) = {
        let c = store.conn.lock().unwrap();
        (
            c.query_row("SELECT COUNT(*) FROM local_memory_items", [], |r| r.get(0)).unwrap(),
            c.query_row("SELECT COALESCE(SUM(pinned), 0) FROM memory_importance", [], |r| r.get(0)).unwrap(),
            c.query_row("SELECT COUNT(*) FROM memory_layer_sources", [], |r| r.get(0)).unwrap(),
            c.query_row("SELECT COUNT(*) FROM usage_records", [], |r| r.get(0)).unwrap(),
            c.query_row("SELECT COALESCE(SUM(input_tokens + output_tokens + cached_tokens), 0) FROM usage_records", [], |r| r.get(0)).unwrap(),
            c.query_row("SELECT COUNT(*) FROM agent_events", [], |r| r.get(0)).unwrap(),
            c.query_row("SELECT COUNT(*) FROM agent_events WHERE event_type != 'PostToolUse'", [], |r| r.get(0)).unwrap(),
        )
    };
    let before_logs = store.mcp_access_logs(50).unwrap();

    let t_prev = Instant::now();
    let preview = store
        .with_read_connection(|c| preview_on(c, &archive_root, days, now))
        .unwrap();
    let preview_ms = t_prev.elapsed().as_millis();
    println!(
        "[DRYRUN] preview({days}d) in {preview_ms} ms: main={:.1} MiB, wal={:.1} MiB, elig_events={} ({:.1} MiB), elig_mcp={} ({:.1} MiB)",
        preview.storage.main_db_bytes as f64 / 1048576.0,
        preview.storage.wal_bytes as f64 / 1048576.0,
        preview.eligible_event_rows,
        preview.eligible_event_bytes as f64 / 1048576.0,
        preview.eligible_mcp_log_rows,
        preview.eligible_mcp_log_bytes as f64 / 1048576.0,
    );

    // Run batched archival until complete.
    let t_arch = Instant::now();
    let mut total_events = 0u64;
    let mut total_mcp = 0u64;
    let mut total_shards = 0u64;
    let mut total_raw = 0u64;
    let mut total_comp = 0u64;
    let mut batches = 0u64;
    loop {
        let (rep, _) = run_archive_on_store_with_options(
            &store,
            days,
            10_000,
            now,
            false,
            std::time::Duration::ZERO,
        )
        .unwrap();
        batches += 1;
        total_events += rep.archived_events;
        total_mcp += rep.archived_mcp_logs;
        total_shards += rep.shards_written;
        total_raw += rep.raw_bytes_archived;
        total_comp += rep.compressed_bytes_written;
        if !rep.has_more || (rep.archived_events == 0 && rep.archived_mcp_logs == 0) {
            break;
        }
    }
    let arch_ms = t_arch.elapsed().as_millis();
    println!(
        "[DRYRUN] archived in {arch_ms} ms ({batches} batches): events={total_events}, mcp={total_mcp}, shards={total_shards}, raw={:.1} MiB -> zstd={:.1} MiB (ratio={:.2}x)",
        total_raw as f64 / 1048576.0,
        total_comp as f64 / 1048576.0,
        if total_comp > 0 { total_raw as f64 / total_comp as f64 } else { 0.0 },
    );

    // Verify SHA-256 of every referenced shard.
    let t_ver = Instant::now();
    let verify = store
        .with_read_connection(|c| verify_shards_on(c, &archive_root))
        .unwrap();
    println!(
        "[DRYRUN] verify in {} ms: shards={}, refs={}, issues={}",
        t_ver.elapsed().as_millis(),
        verify.verified_shards,
        verify.verified_refs,
        verify.issues.len(),
    );
    assert!(verify.issues.is_empty(), "verify issues: {:?}", verify.issues);

    // Compact (VACUUM) and measure reclaimed space.
    let t_vac = Instant::now();
    let compact = {
        let c = store.conn.lock().unwrap();
        compact_database_on(&c, &archive_root).unwrap()
    };
    store.invalidate_read_connections().unwrap();
    println!(
        "[DRYRUN] compact in {} ms: main {:.1} MiB -> {:.1} MiB (wal {:.1} -> {:.1} MiB, freelist {} -> {}, reclaimed {:.1} MiB)",
        t_vac.elapsed().as_millis(),
        compact.before_main_bytes as f64 / 1048576.0,
        compact.after_main_bytes as f64 / 1048576.0,
        compact.before_wal_bytes as f64 / 1048576.0,
        compact.after_wal_bytes as f64 / 1048576.0,
        compact.before_freelist_count,
        compact.after_freelist_count,
        compact.reclaimed_bytes as f64 / 1048576.0,
    );

    // Re-check every invariant AFTER archive + compact.
    let after_invariants: (i64, i64, i64, i64, i64, i64, i64) = {
        let c = store.conn.lock().unwrap();
        (
            c.query_row("SELECT COUNT(*) FROM local_memory_items", [], |r| r.get(0)).unwrap(),
            c.query_row("SELECT COALESCE(SUM(pinned), 0) FROM memory_importance", [], |r| r.get(0)).unwrap(),
            c.query_row("SELECT COUNT(*) FROM memory_layer_sources", [], |r| r.get(0)).unwrap(),
            c.query_row("SELECT COUNT(*) FROM usage_records", [], |r| r.get(0)).unwrap(),
            c.query_row("SELECT COALESCE(SUM(input_tokens + output_tokens + cached_tokens), 0) FROM usage_records", [], |r| r.get(0)).unwrap(),
            c.query_row("SELECT COUNT(*) FROM agent_events", [], |r| r.get(0)).unwrap(),
            c.query_row("SELECT COUNT(*) FROM agent_events WHERE event_type != 'PostToolUse'", [], |r| r.get(0)).unwrap(),
        )
    };
    assert_eq!(before_invariants, after_invariants, "invariants changed after archive + compact!");

    // Transparently read MCP access logs (including archived ones) and confirm exact match.
    let after_logs = store.mcp_access_logs(50).unwrap();
    assert_eq!(before_logs.len(), after_logs.len());
    for (b, a) in before_logs.iter().zip(after_logs.iter()) {
        assert_eq!(b.id, a.id);
        assert_eq!(b.detail, a.detail);
    }

    // Re-run preview after archive + compact to verify fast steady-state latency.
    let t_prev2 = Instant::now();
    let preview2 = store
        .with_read_connection(|c| preview_on(c, &archive_root, days, now))
        .unwrap();
    println!(
        "[DRYRUN] post-compact preview({days}d) in {} ms: remaining_elig_events={}, remaining_elig_mcp={}, archive_disk={:.1} MiB, total_footprint={:.1} MiB",
        t_prev2.elapsed().as_millis(),
        preview2.eligible_event_rows,
        preview2.eligible_mcp_log_rows,
        preview2.storage.archive_disk_bytes as f64 / 1048576.0,
        (preview2.storage.main_db_bytes + preview2.storage.wal_bytes + preview2.storage.archive_disk_bytes) as f64 / 1048576.0,
    );
    assert_eq!(preview2.eligible_event_rows, 0);
    assert_eq!(preview2.eligible_mcp_log_rows, 0);
}
