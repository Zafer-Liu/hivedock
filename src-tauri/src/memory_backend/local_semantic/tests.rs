use super::*;

fn response(items: Vec<(usize, Vec<f32>)>) -> EmbeddingResponse {
    EmbeddingResponse { data: items.into_iter().map(|(index, embedding)| EmbeddingItem { index, embedding }).collect() }
}

fn local_config() -> Config {
    Config { base_url: "http://127.0.0.1:7997/v1".into(), model: "bge-m3".into(), runtime: None, api_key: None, headers: None, proxy: default_semantic_proxy() }
}

#[test]
fn interactive_query_waits_for_the_current_batch_then_keeps_priority() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cache.sqlite3");
    let conn = Connection::open(&path).unwrap();
    initialize_cache(&conn).unwrap();
    let config = local_config();
    let background = BuildLease::try_acquire(&path, &config).unwrap().unwrap();
    let budget = RecallBudget::new(Duration::from_secs(2));
    let intent = ForegroundRequest::register_interactive(&path, &config, &budget).unwrap().unwrap();
    let query = BuildLease::new(&path, &config).unwrap();
    let worker = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(40));
        drop(background);
    });
    query.acquire_interactive(&budget).unwrap();
    worker.join().unwrap();
    // Even between the query's lease and intent cleanup, another batch
    // cannot jump ahead. Finishing the query unblocks indexing normally.
    drop(query);
    assert!(BuildLease::try_acquire(&path, &config).unwrap().is_none());
    drop(intent);
    assert!(BuildLease::try_acquire(&path, &config).unwrap().is_some());
}

#[test]
fn interactive_lease_retries_past_transient_sqlite_writer_lock() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cache.sqlite3");
    let conn = Connection::open(&path).unwrap();
    initialize_cache(&conn).unwrap();
    let config = local_config();
    let query = BuildLease::new(&path, &config).unwrap();
    let budget = RecallBudget::new(Duration::from_secs(2));

    // Hold a SQLite writer lock longer than `interactive_sqlite_budget`'s 10ms
    // busy_timeout so `acquire_interactive` must retry past SQLITE_BUSY.
    let writer_path = path.clone();
    let entered = std::sync::Arc::new(std::sync::Barrier::new(2));
    let entered_w = entered.clone();
    let holder = std::thread::spawn(move || {
        let w = Connection::open(&writer_path).unwrap();
        w.execute_batch("BEGIN IMMEDIATE").unwrap();
        entered_w.wait();
        std::thread::sleep(Duration::from_millis(60));
        w.execute_batch("ROLLBACK").unwrap();
    });
    entered.wait();
    query.acquire_interactive(&budget).unwrap();
    holder.join().unwrap();
}

#[test]
fn interactive_lease_wait_respects_deadline_and_cancellation() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cache.sqlite3");
    let conn = Connection::open(&path).unwrap();
    initialize_cache(&conn).unwrap();
    let config = local_config();
    let _background = BuildLease::try_acquire(&path, &config).unwrap().unwrap();
    let query = BuildLease::new(&path, &config).unwrap();
    let budget = RecallBudget::new(Duration::from_millis(60));
    let started = Instant::now();
    assert_eq!(query.acquire_interactive(&budget).unwrap_err(), "recall_deadline");
    assert!(started.elapsed() < Duration::from_secs(1));
    let cancelled = RecallBudget::new(Duration::from_secs(2));
    cancelled.cancel();
    assert_eq!(query.acquire_interactive(&cancelled).unwrap_err(), "recall_cancelled");
}

#[test]
fn interactive_cleanup_never_waits_for_a_writer_or_leaves_a_long_lease() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cache.sqlite3");
    let conn = Connection::open(&path).unwrap();
    initialize_cache(&conn).unwrap();
    let config = local_config();
    let budget = RecallBudget::new(Duration::from_secs(1));
    let intent = ForegroundRequest::register_interactive(&path, &config, &budget).unwrap().unwrap();
    let query = BuildLease::new(&path, &config).unwrap();
    query.acquire_interactive(&budget).unwrap();
    let now = chrono::Utc::now().timestamp();
    let expiry: i64 = conn.query_row("SELECT MAX(expires_at) FROM build_leases_v1", [], |row| row.get(0)).unwrap();
    assert!(expiry <= now + 3, "interactive work must not leave a 180-second lease");
    conn.execute_batch("BEGIN IMMEDIATE").unwrap();
    let started = Instant::now();
    drop(query);
    drop(intent);
    assert!(started.elapsed() < Duration::from_secs(1));
    conn.execute_batch("ROLLBACK").unwrap();
}

#[test]
fn interactive_intent_does_not_migrate_old_cache_metadata() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cache.sqlite3");
    let conn = Connection::open(&path).unwrap();
    initialize_cache(&conn).unwrap();
    conn.execute_batch("DROP TABLE foreground_requests_v1").unwrap();
    let config = local_config();
    let budget = RecallBudget::new(Duration::from_secs(1));
    assert!(ForegroundRequest::register_interactive(&path, &config, &budget).unwrap().is_none());
    let query = BuildLease::new(&path, &config).unwrap();
    query.acquire_interactive(&budget).unwrap();
    let exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='foreground_requests_v1')", [], |row| row.get(0),
    ).unwrap();
    assert!(!exists);
}

#[test]
fn responses_are_aligned_by_index_without_truncation() {
    assert_eq!(align(response(vec![(1, vec![0.0, 1.0]), (0, vec![1.0, 0.0])]), 2, None).unwrap(),
        vec![vec![1.0, 0.0], vec![0.0, 1.0]]);
    assert!(align(response(vec![(0, vec![1.0])]), 2, None).is_err());
    assert!(align(response(vec![(0, vec![1.0]), (0, vec![2.0])]), 2, None).is_err());
    assert!(align(response(vec![(1, vec![1.0])]), 1, None).is_err());
}

#[test]
fn invalid_vectors_are_rejected() {
    for vector in [vec![], vec![0.0, 0.0], vec![f32::NAN, 1.0], vec![f32::INFINITY, 1.0], vec![1.0]] {
        assert!(align(response(vec![(0, vector)]), 1, Some(2)).is_err());
    }
    assert!(align(response(vec![(0, vec![1.0]), (1, vec![1.0, 2.0])]), 2, None).is_err());
}

#[test]
fn interactive_index_metadata_counts_documents_and_accepts_partial_coverage() {
    let budget = RecallBudget::new(Duration::from_secs(30));
    let mut outcome = EnsureIndexedOutcome {
        signatures: vec!["shared".into(), "missing".into(), "shared".into()],
        vectors: HashMap::from([("shared".into(), vec![1.0, 0.0])]), dimension: 2, embedded: 0,
    };
    let partial = interactive_index_recall(&outcome, &budget).unwrap();
    assert_eq!(partial.mode, "semantic_partial_index");
    assert_eq!((partial.total, partial.cached, partial.pending), (Some(3), Some(2), Some(1)));
    assert!(partial.memories.is_empty());
    outcome.signatures.retain(|key| key == "shared");
    let warm = interactive_index_recall(&outcome, &budget).unwrap();
    assert_eq!(warm.mode, "semantic");
    assert_eq!((warm.total, warm.cached, warm.pending), (Some(2), Some(2), Some(0)));
    outcome.vectors.clear();
    let cold = interactive_index_recall(&outcome, &budget).unwrap();
    assert_eq!(cold.mode, "local_fallback_cold_index");
    assert_eq!((cold.total, cold.cached, cold.pending), (Some(2), Some(0), Some(2)));
    budget.cancel();
    assert!(interactive_index_recall(&outcome, &budget).is_err());
}

#[test]
fn interactive_cosine_checks_budget_and_preserves_numeric_stability() {
    let budget = RecallBudget::new(Duration::from_secs(30));
    assert_eq!(interactive_cosine(&[f32::MAX], &[f32::MAX], &budget).unwrap(), 1.0);
    assert!((interactive_cosine(&[1.0, 2.0], &[2.0, 4.0], &budget).unwrap() - 1.0).abs() < 1e-12);
    assert_eq!(interactive_cosine(&[1.0, 0.0], &[0.0, 1.0], &budget).unwrap(), 0.0);
    assert_eq!(interactive_cosine(&[1.0], &[-1.0], &budget).unwrap(), -1.0);
    assert!(interactive_cosine(&[1.0], &[1.0, 2.0], &budget).is_err());
    assert!(interactive_cosine(&[0.0], &[1.0], &budget).is_err());
    budget.cancel();
    assert!(interactive_cosine(&vec![1.0; 4096], &vec![1.0; 4096], &budget).is_err());
}

#[test]
fn cache_signature_covers_route_model_key_and_exact_content() {
    let mut config = local_config();
    let key = signature(&config, "memory");
    assert_eq!(key, signature(&config, "memory"));
    assert_ne!(key, signature(&config, "memory "));
    config.model = "other".into();
    assert_ne!(key, signature(&config, "memory"));
    config.model = "bge-m3".into();
    config.base_url = "http://127.0.0.1:7998/v1".into();
    assert_ne!(key, signature(&config, "memory"));
    config.base_url = "http://127.0.0.1:7997/v1".into();
    config.api_key = Some("secret-one".into());
    assert_ne!(key, signature(&config, "memory"));
    let with_first_key = signature(&config, "memory");
    config.api_key = Some("secret-two".into());
    assert_ne!(with_first_key, signature(&config, "memory"));
}

#[test]
fn request_signature_prefix_is_byte_compatible_with_v1() {
    let mut config = local_config();
    let long = "escaped \"text\"\\\n中文".repeat(1024);
    let contents = ["", "memory", "memory ", "中文", "\"\\\n\r\t\u{0000}\u{0008}\u{000c}", "\u{2028}\u{2029}", &long];
    for base_url in ["http://127.0.0.1:7997/v1", "https://example.com/custom/v1"] {
        config.base_url = base_url.into();
        for model in ["bge-m3", "model\"\\\n中文"] {
            config.model = model.into();
            for key in [None, Some(""), Some("secret-one"), Some("secret-two")] {
                config.api_key = key.map(str::to_string);
                let context = SignatureContext::new(&config);
                for content in contents {
                    assert_eq!(context.signature(content), signature(&config, content));
                    assert_eq!(context.signature(content), signature(&config, content));
                }
            }
        }
    }
}

#[test]
fn cache_roundtrip_rejects_invalid_dimensions_and_corruption() {
    let conn = Connection::open_in_memory().unwrap();
    initialize_cache(&conn).unwrap();
    let bytes = [1.0_f32, 2.0].into_iter().flat_map(f32::to_le_bytes).collect::<Vec<_>>();
    conn.execute("INSERT INTO embeddings_v1 VALUES ('signature', 2, ?1)", params![bytes]).unwrap();
    let cached: Vec<u8> = conn.query_row("SELECT vector FROM embeddings_v1", [], |row| row.get(0)).unwrap();
    assert_eq!(decode(&cached, 2).unwrap(), vec![1.0, 2.0]);
    assert!(decode(&cached, 1).is_none());
    assert!(decode(&cached[..7], 2).is_none());
    assert!(decode(&f32::NAN.to_le_bytes(), 1).is_none());
}

#[test]
fn build_lease_is_released_and_renewal_is_fenced() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cache.sqlite3");
    let conn = Connection::open(&path).unwrap();
    initialize_cache(&conn).unwrap();
    let config = local_config();
    let lease = BuildLease::acquire(&path, &config, None).unwrap();
    lease.renew().unwrap();
    let count: i64 = conn.query_row("SELECT count(*) FROM build_leases_v1", [], |row| row.get(0)).unwrap();
    assert_eq!(count, 2);
    drop(lease);
    let count: i64 = conn.query_row("SELECT count(*) FROM build_leases_v1", [], |row| row.get(0)).unwrap();
    assert_eq!(count, 0);
    let lease = BuildLease::acquire(&path, &config, None).unwrap();
    conn.execute("UPDATE build_leases_v1 SET owner = 'replacement'", []).unwrap();
    assert!(lease.renew().is_err());
    drop(lease);
    let count: i64 = conn.query_row("SELECT count(*) FROM build_leases_v1 WHERE owner = 'replacement'", [], |row| row.get(0)).unwrap();
    assert_eq!(count, 2);
}

fn document(id: &str, content: &str) -> crate::telemetry_store::LocalMemorySnapshot {
    crate::telemetry_store::LocalMemorySnapshot {
        id: id.into(), source_event_key: String::new(), ordinal: 0,
        memory: content.into(), memory_type: "fact".into(), durability: "long".into(),
        source: "test".into(), session_id: String::new(), user_defined: false,
        event_time: None, created_at: String::new(), updated_at: String::new(),
    }
}

fn cache_vector(conn: &Connection, key: &str, dimension: i64, vector: &[f32]) {
    let bytes = vector.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>();
    conn.execute("INSERT OR REPLACE INTO embeddings_v1 VALUES (?1, ?2, ?3)",
        params![key, dimension, bytes]).unwrap();
}

#[test]
fn interactive_batches_preserve_dimension_order_counts_and_corrupt_misses() {
    let conn = Connection::open_in_memory().unwrap();
    initialize_cache(&conn).unwrap();
    // Exercise a row order different from the order of requested documents.
    conn.execute_batch("PRAGMA reverse_unordered_selects=ON").unwrap();
    let config = local_config();
    let count = INTERACTIVE_CACHE_BATCH_SIZE * 2 + 5;
    let mut documents = (0..count).map(|index| SemanticMemory {
        id: index.to_string(), memory: format!("memory-{index}"), memory_type: "fact".into(), score: None,
    }).collect::<Vec<_>>();
    let keys = documents.iter().map(|document| signature(&config, &document.memory)).collect::<Vec<_>>();
    for (index, size, vector) in [
        (0, 99, vec![1.0]), (1, -1, vec![1.0]), (2, 2, vec![0.0, -0.0]),
        (3, 2, vec![f32::NAN, 1.0]), (4, 2, vec![f32::INFINITY, 1.0]),
        (7, 0, vec![]), (10, i64::MAX, vec![1.0]),
    ] {
        cache_vector(&conn, &keys[index], size, &vector);
    }
    conn.execute("INSERT INTO embeddings_v1 VALUES (?1, 'broken', X'0000803F')", [&keys[5]]).unwrap();
    conn.execute("INSERT INTO embeddings_v1 VALUES (?1, 2, 'not a blob')", [&keys[6]]).unwrap();
    conn.execute("INSERT INTO embeddings_v1 VALUES (?1, 1, X'000080')", [&keys[8]]).unwrap();
    conn.execute("INSERT INTO embeddings_v1 VALUES (?1, 2.5, X'0000803F')", [&keys[9]]).unwrap();
    for (index, key) in keys.iter().enumerate().skip(INTERACTIVE_CACHE_BATCH_SIZE) {
        if index == INTERACTIVE_CACHE_BATCH_SIZE + 1 {
            cache_vector(&conn, key, 3, &[1.0, 0.0, 0.0]);
        } else {
            cache_vector(&conn, key, 2, &[1.0, 0.0]);
        }
    }
    // Duplicate valid and missing content both retain document counts.
    for index in [INTERACTIVE_CACHE_BATCH_SIZE, 20] {
        documents.push(SemanticMemory {
            id: format!("duplicate-{index}"), memory: documents[index].memory.clone(),
            memory_type: "fact".into(), score: None,
        });
    }
    let budget = RecallBudget::new(Duration::from_secs(30));
    let outcome = interactive_cached_outcome(&conn, &config, &documents, &budget).unwrap();
    assert_eq!(outcome.dimension, 2);
    assert_eq!(outcome.embedded, 0);
    assert_eq!(outcome.signatures, documents.iter().map(|document| signature(&config, &document.memory)).collect::<Vec<_>>());
    assert_eq!(outcome.vectors.len(), count - INTERACTIVE_CACHE_BATCH_SIZE - 1);
    for (index, key) in keys.iter().enumerate() {
        assert_eq!(outcome.vectors.contains_key(key), index >= INTERACTIVE_CACHE_BATCH_SIZE && index != INTERACTIVE_CACHE_BATCH_SIZE + 1);
    }
    let recall = interactive_index_recall(&outcome, &budget).unwrap();
    assert_eq!(recall.mode, "semantic_partial_index");
    assert_eq!(recall.total, Some(count + 2));
    assert_eq!(recall.cached, Some(count - INTERACTIVE_CACHE_BATCH_SIZE));
    assert_eq!(recall.pending, Some(INTERACTIVE_CACHE_BATCH_SIZE + 2));
}

#[test]
fn interactive_cache_reads_observe_external_writes_and_respect_budget() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cache.sqlite3");
    let writer = Connection::open(&path).unwrap();
    initialize_cache(&writer).unwrap();
    let reader = Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let config = local_config();
    let documents = [SemanticMemory { id: "one".into(), memory: "memory".into(), memory_type: "fact".into(), score: None }];
    let key = signature(&config, &documents[0].memory);
    let budget = RecallBudget::new(Duration::from_secs(30));
    let read = || interactive_cached_outcome(&reader, &config, &documents, &budget).unwrap();
    assert!(read().vectors.is_empty());
    cache_vector(&writer, &key, 2, &[1.0, 0.0]);
    assert_eq!(read().vectors[&key], vec![1.0, 0.0]);
    cache_vector(&writer, &key, 3, &[0.0, 1.0, 0.0]);
    let updated = read();
    assert_eq!(updated.dimension, 3);
    assert_eq!(updated.vectors[&key], vec![0.0, 1.0, 0.0]);
    writer.execute("DELETE FROM embeddings_v1", []).unwrap();
    assert!(read().vectors.is_empty());
    // No schema or lease access is needed even for a cache predating them.
    writer.execute_batch("DROP TABLE build_leases_v1; DROP TABLE foreground_requests_v1; DROP TABLE runtime_starts_v1").unwrap();
    assert!(read().vectors.is_empty());
    let empty_cache = Connection::open_in_memory().unwrap();
    budget.cancel();
    assert_eq!(interactive_cached_outcome(&empty_cache, &config, &documents, &budget).err().unwrap(), "recall_cancelled");
    let expired = RecallBudget::new(Duration::ZERO);
    assert_eq!(interactive_cached_outcome(&empty_cache, &config, &documents, &expired).err().unwrap(), "recall_deadline");
}

#[test]
fn refinement_cache_readiness_is_scoped_before_missing_vectors_are_checked() {
    let store = TelemetryStore::in_memory();
    let mut documents = vec![document("law", "A legal fact"), document("other", "An unrelated fact")];
    for document in &mut documents { document.source_event_key = document.id.clone(); }
    store.restore_local_l1_memory_snapshot(&documents).unwrap();
    {
        let conn = store.conn.lock().unwrap();
        for (id, domain) in [("law", "custom:law"), ("other", "custom:other")] {
            conn.execute("INSERT INTO memory_domains(id, name, kind, created_at, updated_at)
                VALUES (?1, ?1, 'custom', 'now', 'now')", [domain]).unwrap();
            conn.execute("INSERT INTO local_memory_domains(memory_id, domain_id, weight, source, created_at, updated_at)
                VALUES (?1, ?2, 1, 'auto', 'now', 'now')", params![id, domain]).unwrap();
        }
    }
    let conn = Connection::open_in_memory().unwrap();
    initialize_cache(&conn).unwrap();
    conn.execute_batch("CREATE TRIGGER reject_cache_lease BEFORE INSERT ON build_leases_v1
            BEGIN SELECT RAISE(FAIL, 'cached lookup acquired a lease'); END;
        CREATE TRIGGER reject_cache_runtime BEFORE INSERT ON runtime_starts_v1
            BEGIN SELECT RAISE(FAIL, 'cached lookup started a runtime'); END;").unwrap();
    let config = local_config();
    cache_vector(&conn, &signature(&config, "A legal fact"), 2, &[1.0, 0.0]);
    let budget = RecallBudget::new(Duration::from_secs(30));
    let scoped = interactive_documents(&store, Some(&["custom:law".into()]), None, None, false, &budget).unwrap();
    assert_eq!(scoped.len(), 1);
    assert_eq!(scoped[0].id, "law");
    let outcome = interactive_cached_outcome(&conn, &config, &scoped, &budget).unwrap();
    assert_eq!(outcome.embedded, 0);
    assert_eq!(outcome.vectors.len(), 1);
    assert_eq!(interactive_index_recall(&outcome, &budget).unwrap().pending, Some(0));
    let all = interactive_documents(&store, None, None, None, false, &budget).unwrap();
    let outcome = interactive_cached_outcome(&conn, &config, &all, &budget).unwrap();
    assert_eq!(interactive_index_recall(&outcome, &budget).unwrap().pending, Some(1), "the other label is cold");
    assert!(interactive_documents(&store, Some(&[]), None, None, false, &budget).unwrap().is_empty());
    let cached: i64 = conn.query_row("SELECT count(*) FROM embeddings_v1", [], |row| row.get(0)).unwrap();
    assert_eq!(cached, 1, "readiness must not index missing documents");
}

#[test]
fn empty_and_warm_builds_never_touch_runtime_or_build_lease() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cache.sqlite3");
    let mut conn = Connection::open(&path).unwrap();
    initialize_cache(&conn).unwrap();
    let mut config = local_config();
    // If startup is reached, the runtime lease trigger fails before any
    // spawn. Port zero also cannot accidentally reuse a running service.
    config.base_url = "http://127.0.0.1:0/v1".into();
    config.runtime = Some(Runtime {
        command: "nonexistent-embedding-runtime-for-noop-test".into(),
        args: Vec::new(), env: HashMap::new(),
    });
    conn.execute_batch("CREATE TRIGGER reject_build_lease BEFORE INSERT ON build_leases_v1
            BEGIN SELECT RAISE(FAIL, 'no-op acquired build lease'); END;
        CREATE TRIGGER reject_runtime_start BEFORE INSERT ON runtime_starts_v1
            BEGIN SELECT RAISE(FAIL, 'no-op started runtime'); END;").unwrap();
    let documents = vec![document("one", "cached"), document("two", "cached")];
    let key = signature(&config, "cached");
    cache_vector(&conn, &key, 2, &[1.0, 0.0]);
    for mode in [IndexingMode::Complete, IndexingMode::Background] {
        let empty = ensure_indexed_in_cache(&config, &[], mode, &mut conn, &path, None).unwrap();
        assert_eq!(empty.embedded, 0);
        assert_eq!(empty.dimension, 0);
        assert!(empty.vectors.is_empty());
        let warm = ensure_indexed_in_cache(&config, &documents, mode, &mut conn, &path, None).unwrap();
        assert_eq!(warm.embedded, 0);
        assert_eq!(warm.dimension, 2);
        assert_eq!(warm.signatures, vec![key.clone(), key.clone()]);
        assert_eq!(warm.vectors.len(), usize::from(mode == IndexingMode::Complete));
    }
}

#[test]
fn cache_preflight_rejects_corruption_without_poisoning_dimension() {
    let conn = Connection::open_in_memory().unwrap();
    initialize_cache(&conn).unwrap();
    let keys = ["broken", "valid", "other-dimension", "zero", "negative", "nan", "valid"]
        .map(str::to_string);
    cache_vector(&conn, "broken", 99, &[1.0]);
    cache_vector(&conn, "valid", 2, &[1.0, 0.0]);
    cache_vector(&conn, "other-dimension", 3, &[1.0, 0.0, 0.0]);
    cache_vector(&conn, "zero", 2, &[0.0, 0.0]);
    cache_vector(&conn, "negative", -1, &[1.0]);
    cache_vector(&conn, "nan", 2, &[f32::NAN, 1.0]);
    let mut vectors = HashMap::new();
    let mut dimension = None;
    let missing = load_cached(&conn, &keys, &(0..keys.len()).collect::<Vec<_>>(), Some(&mut vectors), &mut dimension).unwrap();
    assert_eq!(dimension, Some(2));
    assert_eq!(missing, vec![0, 2, 3, 4, 5]);
    assert_eq!(vectors.len(), 1);
    // Status uses the same validation without retaining all vectors.
    let mut status_dimension = None;
    assert_eq!(load_cached(&conn, &keys, &(0..keys.len()).collect::<Vec<_>>(), None, &mut status_dimension).unwrap(), missing);
}

#[test]
fn foreground_intent_wins_next_batch_and_guards_warm_queries() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cache.sqlite3");
    let conn = Connection::open(&path).unwrap();
    initialize_cache(&conn).unwrap();
    let config = local_config();
    let background = BuildLease::try_acquire(&path, &config).unwrap().unwrap();
    let first = ForegroundRequest::register(&path, &config).unwrap();
    let second = ForegroundRequest::register(&path, &config).unwrap();
    // Foreground intent never preempts an in-flight request.
    let contender = BuildLease::new(&path, &config).unwrap();
    assert!(!contender.try_claim(true).unwrap());
    cache_vector(&conn, "committed-batch", 2, &[1.0, 0.0]);
    drop(background);
    assert!(BuildLease::try_acquire(&path, &config).unwrap().is_none());
    let foreground = BuildLease::acquire(&path, &config, Some(&first)).unwrap();
    drop(first);
    assert!(BuildLease::try_acquire(&path, &config).unwrap().is_none());
    drop(foreground);
    // A second search's intent survives the first search finishing, and
    // still blocks builders during a warm-cache query's acquisition gap.
    assert!(BuildLease::try_acquire(&path, &config).unwrap().is_none());
    second.renew().unwrap();
    drop(second);
    let next = BuildLease::try_acquire(&path, &config).unwrap().unwrap();
    let bytes: Vec<u8> = conn.query_row("SELECT vector FROM embeddings_v1 WHERE signature = 'committed-batch'", [], |row| row.get(0)).unwrap();
    assert_eq!(decode(&bytes, 2).unwrap(), vec![1.0, 0.0]);
    drop(next);
}

#[test]
fn contended_background_pass_yields_before_starting_runtime() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cache.sqlite3");
    let mut conn = Connection::open(&path).unwrap();
    initialize_cache(&conn).unwrap();
    let mut config = local_config();
    config.base_url = "http://127.0.0.1:0/v1".into();
    config.runtime = Some(Runtime {
        command: "nonexistent-embedding-runtime-for-yield-test".into(),
        args: Vec::new(), env: HashMap::new(),
    });
    conn.execute_batch("CREATE TRIGGER reject_runtime_start BEFORE INSERT ON runtime_starts_v1
        BEGIN SELECT RAISE(FAIL, 'contended background started runtime'); END;").unwrap();
    let foreground = ForegroundRequest::register(&path, &config).unwrap();
    let documents = vec![document("pending", "not cached")];
    let outcome = ensure_indexed_in_cache(&config, &documents, IndexingMode::Background, &mut conn, &path, None).unwrap();
    assert_eq!(outcome.embedded, 0);
    assert_eq!(outcome.dimension, 0);
    assert!(outcome.vectors.is_empty());
    let count: i64 = conn.query_row("SELECT count(*) FROM build_leases_v1", [], |row| row.get(0)).unwrap();
    assert_eq!(count, 0);
    drop(foreground);
}

#[test]
fn stale_foreground_and_build_owners_do_not_block_other_routes() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cache.sqlite3");
    let conn = Connection::open(&path).unwrap();
    initialize_cache(&conn).unwrap();
    let config = local_config();
    let request = ForegroundRequest::register(&path, &config).unwrap();
    let mut other = local_config();
    other.base_url = "http://127.0.0.1:7998/v1".into();
    let unrelated = BuildLease::try_acquire(&path, &other).unwrap().unwrap();
    drop(unrelated);
    conn.execute("UPDATE foreground_requests_v1 SET expires_at = 0", []).unwrap();
    let expired = BuildLease::try_acquire(&path, &config).unwrap().unwrap();
    conn.execute("UPDATE build_leases_v1 SET expires_at = 0", []).unwrap();
    let replacement = BuildLease::try_acquire(&path, &config).unwrap().unwrap();
    assert!(expired.renew().is_err());
    drop(expired);
    replacement.renew().unwrap();
    drop(replacement);
    drop(request);
}

#[test]
fn legacy_build_lease_is_honored_without_partial_endpoint_claims() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cache.sqlite3");
    let conn = Connection::open(&path).unwrap();
    initialize_cache(&conn).unwrap();
    let config = local_config();
    conn.execute("INSERT INTO build_leases_v1 VALUES (?1, 'legacy-owner', ?2)",
        params![signature(&config, ""), chrono::Utc::now().timestamp() + LEASE_SECONDS]).unwrap();
    assert!(BuildLease::try_acquire(&path, &config).unwrap().is_none());
    let endpoint_count: i64 = conn.query_row("SELECT count(*) FROM build_leases_v1 WHERE route = ?1",
        [lease_route(&config)], |row| row.get(0)).unwrap();
    assert_eq!(endpoint_count, 0);
    conn.execute("DELETE FROM build_leases_v1 WHERE owner = 'legacy-owner'", []).unwrap();
    let lease = BuildLease::try_acquire(&path, &config).unwrap().unwrap();
    lease.renew().unwrap();
    // Losing either lock fences the owner, even if the endpoint lock is
    // still ours. A failed renewal must roll back both rows together.
    conn.execute("UPDATE build_leases_v1 SET owner = 'replacement' WHERE route = ?1",
        [signature(&config, "")]).unwrap();
    assert!(lease.renew().is_err());
    drop(lease);
    let count: i64 = conn.query_row("SELECT count(*) FROM build_leases_v1 WHERE owner = 'replacement'", [], |row| row.get(0)).unwrap();
    assert_eq!(count, 1);
}

#[test]
fn runtime_lease_is_shared_across_models_and_credentials() {
    let config = local_config();
    let mut changed = local_config();
    changed.model = "another-model".into();
    changed.api_key = Some("another-key".into());
    assert_ne!(signature(&config, "memory"), signature(&changed, "memory"));
    assert_eq!(lease_route(&config), lease_route(&changed));
}

#[test]
fn background_quantum_is_bounded_but_manual_builds_complete() {
    assert!(!IndexingMode::Background.should_yield(0, Duration::ZERO));
    assert!(IndexingMode::Background.should_yield(BACKGROUND_MAX_BATCHES, Duration::ZERO));
    assert!(IndexingMode::Background.should_yield(1, BACKGROUND_BUDGET));
    assert!(!IndexingMode::Complete.should_yield(BACKGROUND_MAX_BATCHES, BACKGROUND_BUDGET));
}

#[test]
fn loopback_and_remote_https_configuration_are_accepted() {
    for base in ["http://127.0.0.1:7997/v1", "http://[::1]:7997/v1", "http://localhost:7997/v1/", "https://127.0.0.1:7997/v1"] {
        assert!(Config::parse(serde_json::json!({"base_url": base, "model": "bge-m3"})).is_ok());
    }
    // Remote HTTPS is allowed, with or without an API key.
    let remote = Config::parse(serde_json::json!({
        "base_url": "https://embedding.example.com/v1",
        "model": "bge-m3",
        "api_key": "secret"
    })).unwrap();
    assert!(remote.is_remote());
    assert_eq!(remote.batch_size(), REMOTE_BATCH_SIZE);
    assert!(Config::parse(serde_json::json!({"base_url": "https://embedding.example.com/v1", "model": "bge-m3"})).is_ok());
}

#[test]
fn invalid_urls_and_remote_http_are_rejected() {
    for base in ["http://192.168.1.1/v1", "http://localhost.example/v1", "http://user@127.0.0.1/v1",
        "http://127.0.0.1/v1?redirect=x", "file:///v1", "https://user:pass@embedding.example.com/v1",
        "https://embedding.example.com/v1#frag"] {
        assert!(Config::parse(serde_json::json!({"base_url": base, "model": "bge-m3"})).is_err(), "{base}");
    }
    assert!(Config::parse(serde_json::json!({"base_url": "http://127.0.0.1/v1"})).is_err());
    assert!(Config::parse(serde_json::json!({"base_url": "http://127.0.0.1/v1", "model": " "})).is_err());
}

#[test]
fn remote_config_forbids_runtime_autostart() {
    assert!(Config::parse(serde_json::json!({
        "base_url": "https://embedding.example.com/v1",
        "model": "bge-m3",
        "runtime": {"command": "python", "args": ["serve.py"]}
    })).is_err());
    assert!(Config::parse(serde_json::json!({
        "base_url": "http://127.0.0.1:7997/v1",
        "model": "bge-m3",
        "runtime": {"command": " "}
    })).is_err());
}

#[test]
fn api_key_is_trimmed_cleared_and_never_serialized_publicly() {
    let config = Config::parse(serde_json::json!({
        "base_url": "https://embedding.example.com/v1",
        "model": "bge-m3",
        "api_key": "  secret  "
    })).unwrap();
    assert_eq!(config.api_key.as_deref(), Some("secret"));
    let public = config.public_value().unwrap();
    assert_eq!(public.get("has_api_key"), Some(&Value::Bool(true)));
    assert!(public.get("api_key").is_none());
    assert!(!public.to_string().contains("secret"));
    // Empty string clears the key.
    let cleared = Config::parse(serde_json::json!({
        "base_url": "https://embedding.example.com/v1",
        "model": "bge-m3",
        "api_key": "   "
    })).unwrap();
    assert!(cleared.api_key.is_none());
    assert_eq!(cleared.public_value().unwrap().get("has_api_key"), Some(&Value::Bool(false)));
}

#[test]
fn merge_api_key_preserves_replaces_and_clears() {
    let stored = serde_json::json!({"base_url": "https://embedding.example.com/v1", "model": "bge-m3", "api_key": "old"});
    // Omitted key keeps the stored one.
    let merged = merge_api_key(serde_json::json!({"base_url": "https://embedding.example.com/v1", "model": "bge-m3"}), Some(&stored));
    assert_eq!(merged.get("api_key"), Some(&Value::String("old".into())));
    // A new key replaces it.
    let merged = merge_api_key(serde_json::json!({"base_url": "https://embedding.example.com/v1", "model": "bge-m3", "api_key": "new"}), Some(&stored));
    assert_eq!(merged.get("api_key"), Some(&Value::String("new".into())));
    // An empty string clears it.
    let merged = merge_api_key(serde_json::json!({"base_url": "https://embedding.example.com/v1", "model": "bge-m3", "api_key": ""}), Some(&stored));
    assert!(merged.get("api_key").is_none());
    // Nothing stored, nothing to preserve.
    let merged = merge_api_key(serde_json::json!({"base_url": "https://embedding.example.com/v1", "model": "bge-m3"}), None);
    assert!(merged.get("api_key").is_none());
}

#[test]
fn headers_are_validated_and_reserved_names_rejected() {
    let config = Config::parse(serde_json::json!({
        "base_url": "https://embedding.example.com/v1",
        "model": "bge-m3",
        "headers": {"X-Team": "memory"}
    })).unwrap();
    let headers = config.request_headers().unwrap();
    assert_eq!(headers.get("x-team").and_then(|v| v.to_str().ok()), Some("memory"));
    // Default User-Agent is applied when not overridden.
    assert_eq!(headers.get(reqwest::header::USER_AGENT).and_then(|v| v.to_str().ok()), Some(DEFAULT_USER_AGENT));
    for name in ["Authorization", "authorization", "Host", "Content-Length", "Proxy-Authorization"] {
        assert!(Config::parse(serde_json::json!({
            "base_url": "https://embedding.example.com/v1",
            "model": "bge-m3",
            "headers": {name: "x"}
        })).is_err(), "{name}");
    }
    // A configured User-Agent wins over the default.
    let config = Config::parse(serde_json::json!({
        "base_url": "https://embedding.example.com/v1",
        "model": "bge-m3",
        "headers": {"User-Agent": "custom-client/2.0"}
    })).unwrap();
    assert_eq!(config.request_headers().unwrap().get(reqwest::header::USER_AGENT).and_then(|v| v.to_str().ok()), Some("custom-client/2.0"));
}

#[test]
fn authorization_header_comes_from_api_key() {
    let config = Config::parse(serde_json::json!({
        "base_url": "https://embedding.example.com/v1",
        "model": "bge-m3",
        "api_key": "secret"
    })).unwrap();
    let headers = config.request_headers().unwrap();
    assert_eq!(headers.get(reqwest::header::AUTHORIZATION).and_then(|v| v.to_str().ok()), Some("Bearer secret"));
    let local = local_config();
    assert!(local.request_headers().unwrap().get(reqwest::header::AUTHORIZATION).is_none());
}

#[test]
fn remote_batches_respect_count_and_character_budget() {
    let remote = Config::parse(serde_json::json!({
        "base_url": "https://embedding.example.com/v1",
        "model": "bge-m3"
    })).unwrap();
    // 40 short texts split by the count limit of 16, indices preserved.
    let texts: Vec<&str> = vec!["abc"; 40];
    let batches = plan_batches(&remote, &texts);
    assert_eq!(batches.len(), 3);
    assert_eq!(batches[0].len(), REMOTE_BATCH_SIZE);
    assert_eq!(batches[0][0], 0);
    assert_eq!(batches[2], vec![32, 33, 34, 35, 36, 37, 38, 39]);
    // Two 16000-char texts exceed the 24000-char budget and split.
    let big = "x".repeat(REMOTE_MAX_TEXT_CHARS);
    let texts: Vec<&str> = vec![big.as_str(), big.as_str(), big.as_str()];
    let batches = plan_batches(&remote, &texts);
    assert_eq!(batches, vec![vec![0], vec![1], vec![2]]);
    // Local configs keep the flat 24-text chunking.
    let local = local_config();
    let texts: Vec<&str> = vec!["abc"; 30];
    let batches = plan_batches(&local, &texts);
    assert_eq!(batches.len(), 2);
    assert_eq!(batches[0].len(), LOCAL_BATCH_SIZE);
    assert_eq!(batches[1], (24..30).collect::<Vec<_>>());
}

#[test]
fn remote_text_truncation_is_char_based() {
    let short = "hello";
    assert_eq!(prepare_remote_text(short), "hello");
    let long: String = "汉".repeat(REMOTE_MAX_TEXT_CHARS + 100);
    let prepared = prepare_remote_text(&long);
    assert_eq!(prepared.chars().count(), REMOTE_MAX_TEXT_CHARS);
}
