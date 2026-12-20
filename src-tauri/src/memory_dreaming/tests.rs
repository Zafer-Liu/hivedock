use super::*;
use serde_json::json;

fn make_mem(id: &str, text: &str, domain: &str, session: &str, durability: &str, age_days: i64) -> MemoryState {
    let ts = (Utc::now() - ChronoDuration::days(age_days)).to_rfc3339();
    MemoryState {
        view: RefinementMemory {
            id: id.into(),
            memory: text.into(),
            memory_type: "fact".into(),
            durability: durability.into(),
            source: "claude".into(),
            session_id: session.into(),
            source_event_key: id.into(),
            ordinal: 0,
            event_time: Some(ts.clone()),
            updated_at: ts,
            domains: vec![domain.into()],
            source_excerpt: None,
        },
        row: json!({}),
        domains: Vec::new(),
        provenance: Vec::new(),
        layers: Vec::new(),
        importance: Vec::new(),
        signature: format!("sig-{id}"),
        protected: false,
    }
}

#[test]
fn dream_timeline_precedes_duplicate_cleanup_and_multi_agent_support_prevents_expiry() {
    let mut old = make_mem("a", "Preview service :1420", "project", "s1", "session", 60);
    assert!(is_cold_session(&old, 0, false));
    old.importance.push(json!({"supporting_agents": 2}));
    assert!(!is_cold_session(&old, 0, false));
    let new = make_mem("b", "Preview service :1421", "project", "s2", "session", 1);
    let dup = make_mem("c", "Unrelated repeated fact", "project", "s3", "short_term", 1);
    let mut second = dup.clone();
    second.view.id = "d".into();
    let plan = build_light_sleep_plan(&[old, new, dup, second], &HashSet::from([0, 1, 2, 3]),
        &HashMap::new(), &HashMap::new(), Utc::now(), &AtomicBool::new(false));
    assert_eq!(plan.clusters[0].kind, ClusterKind::Timeline);
    assert_eq!(plan.clusters[1].kind, ClusterKind::ExactDuplicate);
}

#[test]
fn sleep_gate_enforces_enabled_quiet_hours_backoff_and_idle() {
    let mut cfg = DreamingConfig::default();
    let state = DreamingState::default();
    let now = Utc::now();
    assert!(!is_schedule_due(&cfg, &state, now, 3), "opt-in disabled by default");

    cfg.enabled = true;
    cfg.quiet_hours_enabled = true;
    cfg.quiet_start_hour = 23;
    cfg.quiet_end_hour = 7;
    assert!(is_schedule_due(&cfg, &state, now, 23));
    assert!(is_schedule_due(&cfg, &state, now, 3));
    assert!(!is_schedule_due(&cfg, &state, now, 14));

    let recent_activity = (now - ChronoDuration::minutes(4)).to_rfc3339();
    let old_activity = (now - ChronoDuration::minutes(15)).to_rfc3339();
    assert!(!is_idle_enough(Some(&recent_activity), 10, now));
    assert!(is_idle_enough(Some(&old_activity), 10, now));

    let backed_off = DreamingState {
        backoff_until: Some((now + ChronoDuration::hours(2)).to_rfc3339()),
        ..Default::default()
    };
    assert!(!is_schedule_due(&cfg, &backed_off, now, 3));
}

#[test]
fn light_sleep_clusters_duplicates_vectors_sessions_and_skips_isolated_clean_memories() {
    let inventory = vec![
        make_mem("d1", "Build script uses Vite v8.0.16 on :1420", "work", "s1", "short_term", 2),
        make_mem("d2", "Build script uses Vite v8.0.16 on :1420", "work", "s2", "short_term", 1),
        make_mem("v1", "Prefer dark theme in editor", "work", "s3", "short_term", 3),
        make_mem("v2", "Always enable dark mode UI", "work", "s4", "short_term", 2),
        make_mem("clean", "Standalone clean architectural note about Rust workspace", "work", "s5", "short_term", 2),
        make_mem("cold", "Temporary build log line from last month", "work", "s6", "session", 45),
    ];
    let targets: HashSet<usize> = (0..inventory.len()).collect();
    let signals = HashMap::new();
    let mut vectors = HashMap::new();
    vectors.insert("v1".into(), vec![1.0_f32, 0.0]);
    vectors.insert("v2".into(), vec![0.96_f32, 0.28]); // cosine = 0.96 >= 0.85
    vectors.insert("clean".into(), vec![0.0_f32, 1.0]);

    let plan = build_light_sleep_plan(&inventory, &targets, &signals, &vectors, Utc::now(), &AtomicBool::new(false));
    assert_eq!(plan.exact_duplicates_found, 1);
    assert_eq!(plan.semantic_clusters_found, 1);
    assert_eq!(plan.cold_candidates_found, 1);
    assert_eq!(plan.clean_skipped.len(), 1);
    assert_eq!(plan.clean_skipped[0].0, "clean");
    // ExactDuplicate comes before HighSemantic, which comes before ColdArchive.
    assert_eq!(plan.clusters[0].kind, ClusterKind::ExactDuplicate);
    assert_eq!(plan.clusters[1].kind, ClusterKind::HighSemantic);
    assert_eq!(plan.clusters.last().unwrap().kind, ClusterKind::ColdArchive);
}

#[test]
fn fact_preservation_guard_and_autonomy_tiers_protect_facts_and_conflicts() {
    let orig_a = make_mem("a", "Deploy server at src-tauri/src/lib.rs on :9420 with v2.1.2", "work", "s1", "short_term", 1).view;
    let orig_b = make_mem("b", "Server listens on :9420 since 2026-12-09", "work", "s2", "short_term", 1).view;

    let good_merge = RefinementAction {
        id: "act-1".into(),
        kind: "merge".into(),
        originals: vec![orig_a.clone(), orig_b.clone()],
        content: "Deploy server at src-tauri/src/lib.rs on :9420 with v2.1.2 since 2026-12-09".into(),
        memory_type: "fact".into(),
        durability: "short_term".into(),
        reason: "exact merge".into(),
        evidence: vec!["a".into(), "b".into()],
        status: "pending".into(),
        message: None,
        recommended_source_id: None,
    };
    let lossy_merge = RefinementAction {
        content: "Deploy server on local port".into(), // dropped path, :9420, v2.1.2, date!
        ..good_merge.clone()
    };
    let conflict = RefinementAction {
        kind: "conflict".into(),
        ..good_merge.clone()
    };
    let promoted = RefinementAction {
        durability: "long_term".into(),
        ..good_merge.clone()
    };

    let cold_archive = RefinementAction {
        id: "act-cold".into(),
        kind: "archive".into(),
        originals: vec![make_mem("cold1", "Old session log", "work", "s9", "session", 45).view],
        content: "Old session log".into(),
        memory_type: "summary".into(),
        durability: "session".into(),
        reason: "expired noise".into(),
        evidence: vec!["cold1".into()],
        status: "pending".into(),
        message: None,
        recommended_source_id: None,
    };

    let high_sim = HashMap::from([(pair_key("a", "b"), 0.94)]);
    let cold = HashSet::from(["cold1".to_string()]);

    assert_eq!(decide_auto_action(&good_merge, "review_only", &high_sim, &cold), AutoActionDecision::Skip);
    assert_eq!(decide_auto_action(&good_merge, "safe_auto", &high_sim, &cold), AutoActionDecision::Apply);
    assert_eq!(decide_auto_action(&good_merge, "full_auto", &high_sim, &cold), AutoActionDecision::ApplyMergeAndPurgeDupL0);
    assert_eq!(decide_auto_action(&cold_archive, "safe_auto", &high_sim, &cold), AutoActionDecision::Apply);
    assert_eq!(decide_auto_action(&cold_archive, "full_auto", &high_sim, &cold), AutoActionDecision::DeleteExpiredL1L0);
    assert_eq!(decide_auto_action(&lossy_merge, "full_auto", &high_sim, &cold), AutoActionDecision::Skip, "must reject lossy merge");
    assert_eq!(decide_auto_action(&conflict, "full_auto", &high_sim, &cold), AutoActionDecision::Skip, "a draft cannot bypass independent conflict adjudication");
    assert_eq!(decide_auto_action(&promoted, "full_auto", &high_sim, &cold), AutoActionDecision::Skip, "never auto-promote to long_term");

    let unrelated = HashMap::from([(pair_key("a", "a-copy"), 1.0), (pair_key("b", "b-copy"), 1.0)]);
    assert_eq!(decide_auto_action(&good_merge, "safe_auto", &unrelated, &cold), AutoActionDecision::Skip);
    let mut exact = good_merge.clone();
    exact.originals[1].memory = exact.originals[0].memory.clone();
    assert_eq!(decide_auto_action(&exact, "safe_auto", &HashMap::new(), &cold), AutoActionDecision::Apply);
    exact.originals[1].memory.push('!');
    assert_eq!(decide_auto_action(&exact, "safe_auto", &HashMap::new(), &cold), AutoActionDecision::Skip);
}

#[test]
fn dream_fact_guard_matches_complete_case_sensitive_identifiers() {
    let before = extract_critical_identifiers("Use `:9420`, `build_mode`, `--force` and `src/Config.rs`.");
    assert_eq!(before, HashSet::from([":9420", "build_mode", "--force", "src/Config.rs"].map(str::to_string)));
    assert!(before.is_subset(&extract_critical_identifiers("On localhost:9420 use `build_mode`, `--force` and `src/Config.rs`.")));
    for substituted in [
        "localhost:94201 build_mode --force src/Config.rs",
        ":9421 build_mode --force src/Config.rs",
        ":9420 my_build_mode --force src/Config.rs",
        ":9420 build_mode --forcefully src/Config.rs",
        ":9420 build_mode --force src/config.rs",
    ] {
        assert!(!before.is_subset(&extract_critical_identifiers(substituted)), "{substituted}");
    }
}

#[test]
fn dream_policy_is_rechecked_after_admission() {
    let initial = DreamingConfig { enabled: true, quiet_hours_enabled: true, quiet_start_hour: 23, quiet_end_hour: 7, ..DreamingConfig::default() };
    assert_eq!(pause_for_policy(&initial, &initial, false, 6), None);
    assert_eq!(pause_for_policy(&initial, &initial, false, 7), Some("quiet_hours"));
    assert_eq!(pause_for_policy(&initial, &initial, true, 7), None);
    let disabled = DreamingConfig { enabled: false, ..initial.clone() };
    assert_eq!(pause_for_policy(&initial, &disabled, false, 6), Some("disabled"));
    let safer = DreamingConfig { mode: "review_only".into(), ..initial.clone() };
    assert_eq!(pause_for_policy(&initial, &safer, true, 6), Some("policy_changed"));
}

#[test]
fn dream_invalid_saved_config_never_falls_back_to_automatic_writes() {
    let store = TelemetryStore::in_memory();
    assert!(store.dream_config().is_ok());
    for invalid in [json!({"mode":"review_only","daily_budget":{"tokens":"invalid"}}),
        json!({"mode":"unknown"}), json!({"enabled":true})] {
        store.app_setting_set(DREAMING_CONFIG_KEY, &invalid).unwrap();
        assert!(prepare_manual_slice(&store, None).is_err());
        assert!(prepare_automatic_slice(&store).is_err());
        assert!(store.dream_job_pending().unwrap().is_none());
    }
}

#[test]
fn dream_disk_lease_and_pause_survive_worker_and_store_boundaries() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("isolated.sqlite3");
    let open = || TelemetryStore::isolated_for_retrieval_evaluation(&db).unwrap();
    let first = open();
    let other = open();
    let lease = execution_lease(&first).unwrap().unwrap();
    assert!(execution_lease(&other).is_err());
    let record = new_dream_record("paused".into(), "safe_auto".into());
    first.dream_job_start(&record).unwrap();
    first.dream_admit_slice(&record.id, false).unwrap();
    assert!(other.dream_request_pause(None).unwrap());
    first.dream_run_save(&record).unwrap(); // late progress update
    drop(lease);
    drop(first);
    drop(other);
    let reopened = open();
    let _lease = execution_lease(&reopened).unwrap().unwrap();
    let saved = reopened.dream_job_pending().unwrap().unwrap();
    assert_eq!(saved.status, "paused_user");
    assert_eq!(saved.summary.pause_reason.as_deref(), Some(USER_PAUSE));
    assert!(reopened.dream_admit_slice(&record.id, false).is_err());
    reopened.dream_admit_slice(&record.id, true).unwrap();
    assert!(!reopened.dream_pause_requested().unwrap());
}

#[test]
fn dream_fact_guard_protects_port_and_version_notation() {
    for (source, changed) in [("Server port 8080", "Server port 8081"),
        ("Server port=8080", "Server"), ("服务默认端口 8080", "服务默认端口 9090"),
        ("服务端口：8080", "服务端口：9090"), ("服务版本v1.2", "服务版本v1.3")] {
        let mut action = RefinementAction { originals: vec![make_mem("x", source, "work", "s", "short_term", 1).view],
            id:"a".into(), kind:"rewrite".into(), content:changed.into(), memory_type:"fact".into(),
            durability:"short_term".into(), status:"pending".into(), reason:String::new(), evidence:vec![],
            recommended_source_id: None, message: None };
        assert_eq!(decide_auto_action(&action, "full_auto", &HashMap::new(), &HashSet::new()), AutoActionDecision::Skip);
        action.content = source.into();
        assert!(preserves_critical_facts(&action));
    }
}

#[test]
fn dream_admission_is_released_when_initial_save_fails() {
    fn fail_before_spawn(store: &TelemetryStore) -> Result<(), String> {
        let (_guard, _) = reserve_dream(store, "init-failure")?;
        store.dream_run_save(&DreamRunRecord {
            id: "init-failure".into(), refinement_run_id: None, started_at: Utc::now().to_rfc3339(),
            finished_at: None, mode: "safe_auto".into(), status: "running".into(), scanned_count: 0,
            skipped_clean_count: 0, clusters_reviewed: 0, llm_calls: 0, auto_applied_count: 0,
            pending_review_count: 0, conflicts_count: 0, l3_draft_updated: false, summary: DreamRunSummary::default(),
        })
    }
    let store = TelemetryStore::in_memory();
    store.conn.lock().unwrap().execute_batch("PRAGMA query_only = ON").unwrap();
    assert!(fail_before_spawn(&store).is_err());
    assert!(reserve_dream(&store, "after-failure").is_ok());
}

#[test]
fn dream_undo_status_only_reports_success_for_restored_changes() {
    let mut summary = DreamRunSummary { auto_deleted_l1: 1, auto_purged_l0: 1, ..Default::default() };
    assert_eq!(dream_undo_status(&summary), "undo_blocked");
    summary.reversible_count = 2;
    assert_eq!(dream_undo_status(&summary), "undo_blocked");
    summary.undo_restored_count = 1;
    assert_eq!(dream_undo_status(&summary), "partially_reverted");
    summary.reversible_count = 0;
    assert_eq!(dream_undo_status(&summary), "reverted");
}

#[test]
fn dream_503_keeps_the_same_queue_and_completed_clusters_for_resume() {
    let store = TelemetryStore::in_memory();
    let mut record = new_dream_record("job".into(), "safe_auto".into());
    store.dream_job_start(&record).unwrap();
    assert!(store.dream_job_start(&new_dream_record("other".into(), "safe_auto".into())).is_err());
    let mut work = store.dream_prepare().unwrap();
    work.view.id = record.id.clone();
    work.tasks = vec![Vec::new(); 9];
    work.task_targets = vec![Vec::new(); 9];
    work.task_domains = vec!["work".into(); 9];
    work.cursor = 7;
    work.completed_tasks.extend(0..7);
    record.refinement_run_id = Some(record.id.clone());
    let plan = DreamPlanPolicy { cold_ids: HashSet::new(), high_sim_pairs: Vec::new() };
    store.create_dream_work(&work, &serde_json::to_string(&plan).unwrap(), &record).unwrap();
    let now = Utc::now();
    record.clusters_reviewed = 7;
    defer_provider_retry(&mut record, Some(90), now);
    store.dream_run_save(&record).unwrap();
    let saved = store.dream_job_pending().unwrap().unwrap();
    assert_eq!(saved.id, record.id);
    assert!(!can_continue_automatically(&store, &saved, &DreamingConfig::default(), now + ChronoDuration::seconds(89)));
    assert!(can_continue_automatically(&store, &saved, &DreamingConfig::default(), now + ChronoDuration::seconds(90)));
    let loaded = store.dream_work_load(&saved.id).unwrap();
    assert_eq!(loaded.cursor, 7);
    assert_eq!(loaded.completed_tasks.len(), 7);
    assert!(store.refinement_history(None).unwrap().is_empty());
    assert!(!store.dream_run_delete(&saved.id).unwrap());
    assert!(store.dream_job_abandon(&saved.id, &now.to_rfc3339()).unwrap());
    assert!(store.dream_job_pending().unwrap().is_none());
    assert!(store.dream_work_load(&saved.id).is_ok());
}

#[test]
fn dream_uncapped_requests_continue_until_the_user_sets_a_daily_limit() {
    use crate::telemetry_store::dream_budget::Admission;
    let store = TelemetryStore::in_memory();
    let mut config = DreamingConfig::default();
    let run = new_dream_record("unlimited".into(), config.mode.clone());
    store.dream_job_start(&run).unwrap();
    store.dream_admit_slice(&run.id, true).unwrap();
    for _ in 0..31 {
        request_gate(&store, &run.id).unwrap();
        let (allowed, deadline) = review_limits(&config, true).unwrap();
        assert_eq!(allowed, memory_refinement::REVIEW_BATCH_LIMITS.0);
        assert!(deadline > Instant::now());
        // No transport: each retained reservation stands in for an unreported request.
        assert!(matches!(store.reserve_dream_attempt(&run.id, "test", "fixture", 2, 3, &[]).unwrap(), Admission::Granted(_)));
    }
    let saved = store.dream_job_pending().unwrap().unwrap();
    assert_eq!((saved.status.as_str(), saved.llm_calls), ("running", 31));
    assert_eq!(store.dream_daily_usage(config.daily_budget).unwrap().tokens, 155);
    config.daily_budget.calls = 31;
    store.app_setting_set(DREAMING_CONFIG_KEY, &config).unwrap();
    assert!(matches!(store.reserve_dream_attempt(&run.id, "test", "fixture", 2, 3, &[]).unwrap(), Admission::Paused(_)));
}

#[test]
fn dream_idle_requirement_gates_automatic_start_not_manual_progress() {
    let store = TelemetryStore::in_memory();
    let config = DreamingConfig { enabled: true, ..Default::default() };
    store.app_setting_set(DREAMING_CONFIG_KEY, &config).unwrap();
    let run = new_dream_record("idle-gate".into(), config.mode.clone());
    store.dream_job_start(&run).unwrap();
    store.conn.lock().unwrap().execute(
        "INSERT INTO agent_events(event_key,source,session_id,event_type,occurred_at,payload_json)
         VALUES('foreground','test','session','Stop',?1,'{}')", [Utc::now().to_rfc3339()]
    ).unwrap();
    assert!(prepare_automatic_slice(&store).unwrap().is_none());
    store.dream_admit_slice(&run.id, true).unwrap();
    assert_eq!(request_gate(&store, &run.id), Ok(()));
}

#[tokio::test]
async fn dream_full_auto_inbox_stays_empty_while_ambiguous_conflicts_are_retained() {
    let store = TelemetryStore::in_memory();
    let config = DreamingConfig { mode: "full_auto".into(), ..Default::default() };
    store.app_setting_set(DREAMING_CONFIG_KEY, &config).unwrap();
    let mut record = new_dream_record("autonomous".into(), config.mode.clone());
    store.dream_job_start(&record).unwrap();
    store.dream_admit_slice(&record.id, true).unwrap();
    record.refinement_run_id = Some(record.id.clone());
    let mut work = store.dream_prepare().unwrap();
    work.view.id = record.id.clone();
    work.inventory = vec![make_mem("one", "Server port 8080", "work", "s1", "short_term", 2),
        make_mem("two", "Server port 9090", "work", "s2", "short_term", 1)];
    work.inventory[0].view.event_time = None;
    work.view.actions.push(RefinementAction {
        id: "ambiguous".into(), kind: "conflict".into(), status: "pending".into(),
        originals: work.inventory.iter().map(|m| m.view.clone()).collect(),
        content: "Unverified draft".into(), memory_type: "fact".into(), durability: "short_term".into(),
        reason: "Conflicting sources".into(), evidence: vec![], message: None, recommended_source_id: Some("two".into()),
    });
    let plan = DreamPlanPolicy { cold_ids: HashSet::new(), high_sim_pairs: Vec::new() };
    store.create_dream_work(&work, &serde_json::to_string(&plan).unwrap(), &record).unwrap();
    assert!(dream_review_view(&store, &record.id, Default::default()).unwrap().review.actions.is_empty());
    let done = execute_dream_cycle(store.clone(), None, config, true, record,
        Arc::new(AtomicBool::new(false)), None).await;
    assert_eq!(done.status, "completed");
    assert_eq!((done.pending_review_count, done.conflicts_count, done.summary.auto_kept, done.llm_calls), (0, 0, 1, 0));
    let view = dream_review_view(&store, &done.id, Default::default()).unwrap();
    assert_eq!(view.review.actions[0].status, "kept");
}

#[test]
fn dream_daily_pause_keeps_queue_and_resumes_only_after_change_or_rollover() {
    let store = TelemetryStore::in_memory();
    let config = DreamingConfig {
        enabled: true, daily_budget: DailyBudget { calls: 10, ..Default::default() }, ..Default::default()
    };
    store.app_setting_set(DREAMING_CONFIG_KEY, &config).unwrap();
    let mut record = new_dream_record("paused-daily".into(), config.mode.clone());
    store.dream_job_start(&record).unwrap();
    let now = Utc::now();
    let day = now.with_timezone(&Local).date_naive();
    pause_for_daily_budget(&mut record, DailyPause {
        day, reason: "calls".into(), limits: config.daily_budget, required_tokens: 100, required_micros: None,
        input_tokens: None,
    });
    store.dream_run_save(&record).unwrap();
    let saved = store.dream_job_pending().unwrap().unwrap();
    assert_eq!(saved.id, record.id);
    assert!(!can_continue_automatically(&store, &saved, &config, now));
    assert!(build_status_view(&store, false).unwrap().daily_blocked);
    assert!(!store.dream_run_delete(&record.id).unwrap());
    assert_eq!(store.dream_run_clear().unwrap(), 0);
    let mut raised = config.clone();
    raised.daily_budget.calls += 1;
    assert!(can_continue_automatically(&store, &saved, &raised, now));
    assert!(can_continue_automatically(&store, &saved, &config, now + ChronoDuration::hours(26)));
    set_dream_outcome(&mut record, Some("cancelled"));
    assert!(!can_continue_automatically(&store, &record, &raised, now + ChronoDuration::hours(26)));
}

#[test]
fn dream_retry_persists_each_interval_and_reports_only_after_four_retries() {
    let store = TelemetryStore::in_memory();
    let mut record = new_dream_record("delays".into(), "safe_auto".into());
    store.dream_job_start(&record).unwrap();
    let start = Utc::now();
    let mut now = start;
    for (index, minutes) in [1, 5, 15, 30].into_iter().enumerate() {
        defer_provider_retry(&mut record, None, now);
        store.dream_run_save(&record).unwrap();
        record = store.dream_job_pending().unwrap().unwrap();
        assert_eq!(record.summary.transient_streak, index as u32 + 1);
        assert_eq!(record.status, "retry_wait");
        assert!(record.summary.error.is_none());
        now += ChronoDuration::minutes(minutes);
        assert!(!retry_ready(&record, now - ChronoDuration::milliseconds(1)));
        assert!(retry_ready(&record, now));
    }
    assert_eq!(now - start, ChronoDuration::minutes(51));
    defer_provider_retry(&mut record, None, now);
    assert_eq!(record.status, "paused_provider");
    assert_eq!(record.summary.error.as_deref(), Some(retry::EXHAUSTED));
    assert!(record.summary.retry_at.is_none());
    assert!(!can_continue_automatically(&store, &record, &DreamingConfig::default(), now));
}

#[test]
fn dream_retry_success_resets_the_provider_and_next_group_starts_at_one_minute() {
    let store = TelemetryStore::in_memory();
    let mut record = new_dream_record("reset".into(), "safe_auto".into());
    defer_review(&store, "provider", &mut record, None).unwrap();
    assert!(provider_wait(&store, "provider", &mut record, true, Utc::now()));
    assert!(!provider_wait(&store, "provider", &mut record, true, Utc::now() + ChronoDuration::hours(1)));
    review_recovered(&store, "provider", &mut record).unwrap();
    assert_eq!(record.summary.transient_streak, 0);
    assert!(!provider_wait(&store, "provider", &mut record, false, Utc::now()));
    let now = Utc::now();
    defer_provider_retry(&mut record, None, now);
    assert!(!retry_ready(&record, now + ChronoDuration::seconds(59)));
    assert!(retry_ready(&record, now + ChronoDuration::seconds(60)));
}

#[tokio::test]
async fn dream_manual_retry_keeps_single_target_even_without_idle_scheduling() {
    let store = TelemetryStore::in_memory();
    let config = DreamingConfig::default();
    let mut record = new_dream_record("single-wait".into(), config.mode.clone());
    store.dream_job_start(&record).unwrap();
    store.dream_admit_slice(&record.id, true).unwrap();
    record.summary.single_retry_cluster = Some(42);
    defer_provider_retry(&mut record, None, Utc::now() - ChronoDuration::minutes(2));
    store.dream_run_save(&record).unwrap();
    let cancel = AtomicBool::new(false);
    assert!(!can_continue_automatically(&store, &record, &config, Utc::now()));
    assert_eq!(wait_for_review(&store, &record, &config, true, &cancel).await.unwrap(), None);
    assert_eq!(store.dream_job_pending().unwrap().unwrap().summary.single_retry_cluster, Some(42));
    store.dream_request_pause(Some(&record.id)).unwrap();
    assert_eq!(wait_for_review(&store, &record, &config, true, &cancel).await.unwrap(), Some("cancelled"));
}

#[test]
fn dream_user_pause_is_sticky_even_after_provider_retry_deadline() {
    let store = TelemetryStore::in_memory();
    let now = Utc::now();
    let mut record = new_dream_record("job".into(), "safe_auto".into());
    defer_provider_retry(&mut record, Some(90), now);
    set_dream_outcome(&mut record, Some("cancelled"));
    assert!(!retry_ready(&record, now));
    assert!(!can_continue_automatically(&store, &record, &DreamingConfig::default(), now + ChronoDuration::minutes(10)));
}

#[test]
fn dream_retry_pass_visits_the_tail_before_rewinding_and_is_bounded() {
    let store = TelemetryStore::in_memory();
    let mut run = store.dream_prepare().unwrap();
    run.tasks = vec![vec![]; 100];
    run.retry_tasks.extend([1, 4]);
    run.cursor = 30;
    start_dream_pass(&mut run, false).unwrap();
    assert_eq!(run.cursor, 30);
    for pass in 1..=DREAM_MAX_RETRY_PASSES {
        run.cursor = 100;
        start_dream_pass(&mut run, false).unwrap();
        assert_eq!((run.cursor, run.dream_retry_pass), (1, pass));
        run.cursor = 4;
        start_dream_pass(&mut run, false).unwrap();
        assert_eq!(run.cursor, 4);
    }
    run.cursor = 100;
    assert!(start_dream_pass(&mut run, false).is_err());
    start_dream_pass(&mut run, true).unwrap();
    assert_eq!(run.cursor, 1);
}

#[test]
fn dream_provider_throttle_persists_across_jobs_and_allows_only_manual_probe() {
    let store = TelemetryStore::in_memory();
    let now = Utc::now();
    let mut record = new_dream_record("old".into(), "safe_auto".into());
    for _ in 0..PROVIDER_FAILURE_LIMIT { defer_provider_retry(&mut record, Some(1800), now); }
    assert_eq!(record.status, "paused_provider");
    assert!(!retry_ready(&record, now + ChronoDuration::minutes(29)));
    assert!(retry_ready(&record, now + ChronoDuration::minutes(30)));
    let later = now + ChronoDuration::hours(1);
    assert!(!can_continue_automatically(&store, &record, &DreamingConfig::default(), later));
    store.app_setting_set(&backoff_key("p1"), &ProviderBackoff {
        failures: record.summary.transient_streak, until: record.summary.retry_at,
    }).unwrap();
    let mut next = new_dream_record("next".into(), "safe_auto".into());
    assert!(provider_wait(&store, "p1", &mut next, true, now));
    assert!(provider_wait(&store, "p1", &mut next, false, later));
    assert!(!provider_wait(&store, "p1", &mut next, true, later));
    assert!(!provider_wait(&store, "p2", &mut next, false, now));
}

#[test]
fn dream_semantic_search_includes_older_anchors_and_context_beyond_1500() {
    let mut inventory = Vec::new();
    let mut vectors = HashMap::new();
    for n in 0..1702 {
        let id = format!("id-{n}");
        inventory.push(make_mem(&id, &format!("Note {n}"), "work", &id, "short_term", 2));
        vectors.insert(id, if n >= 1700 { vec![1.0, 0.0] } else { vec![0.0, 1.0] });
    }
    let plan = build_light_sleep_plan(&inventory, &HashSet::from([1701]), &HashMap::new(), &vectors, Utc::now(), &AtomicBool::new(false));
    assert_eq!(plan.semantic_clusters_found, 1);
    assert_eq!(plan.clusters[0].batch, vec![1701, 1700]);
    assert!(plan.clean_skipped.is_empty());
}

#[tokio::test]
async fn dream_single_retry_stops_before_the_next_cluster_even_when_the_target_disappeared() {
    use crate::telemetry_store::dream_queue::Cluster;
    let store = TelemetryStore::in_memory();
    let config = DreamingConfig::default();
    let mut record = new_dream_record("single-job".into(), config.mode.clone());
    store.dream_job_start(&record).unwrap();
    let scan = store.dream_scan(&record.id).unwrap();
    // Deleted targets exercise the complete worker without sending a model request.
    let cluster = |id: &str| Cluster { timeline_topic: None, domain: "work".into(), members: vec![(id.into(), "old".into())],
        targets: vec![id.into()], cold: HashSet::new(), pairs: Vec::new() };
    record.scanned_count = 2;
    record.summary.total_clusters = 2;
    record.summary.queue_planned = true;
    store.dream_enqueue_page(&scan, scan.ceiling, true, &[(1, cluster("a")), (1, cluster("b"))], &[], &record).unwrap();
    record.refinement_run_id = Some(record.id.clone());
    store.create_paged_dream_work(&record, scan.version.clone()).unwrap();
    let first = store.dream_next_cluster(&scan, None).unwrap().unwrap();
    store.dream_note_failure(&record.id, first.id, "http_503").unwrap();
    let outcome = execute_dream_cycle(store.clone(), None, config, true, record,
        Arc::new(AtomicBool::new(false)), Some(first.id)).await;
    assert_eq!(outcome.status, "paused_user");
    assert_eq!((outcome.clusters_reviewed, outcome.llm_calls), (1, 0));
    let next = store.dream_next_cluster(&scan, None).unwrap().unwrap();
    assert_ne!(next.id, first.id);
    assert_eq!(next.cluster.targets, vec!["b".to_string()]);
}

#[test]
fn dream_interrupted_single_retry_cannot_resume_the_whole_queue() {
    let store = TelemetryStore::in_memory();
    let mut record = new_dream_record("single".into(), "safe_auto".into());
    record.summary.single_retry_cluster = Some(123);
    for status in ["running", "retry_wait", "paused_budget", "yielded_busy"] {
        record.status = status.into();
        assert!(!can_continue_automatically(&store, &record, &DreamingConfig::default(), Utc::now()));
    }
}

#[test]
fn dream_history_cursor_orders_equal_timestamps_without_duplicates() {
    let store = TelemetryStore::in_memory();
    for n in 0..53 {
        let mut record = new_dream_record(format!("run-{n:02}"), "review_only".into());
        record.started_at = "2026-12-13T10:00:00Z".into();
        record.status = "completed".into();
        store.dream_run_save(&record).unwrap();
    }
    let first = store.dream_run_page(50, None).unwrap();
    let rest = store.dream_run_page(50, Some(&first.last().unwrap().id)).unwrap();
    assert_eq!((first.len(), rest.len()), (50, 3));
    assert_eq!(first.into_iter().chain(rest).map(|run| run.id).collect::<HashSet<_>>().len(), 53);
}

#[test]
fn dream_history_supports_save_get_delete_and_clear() {
    let store = TelemetryStore::in_memory();
    let make = |id: &str, started_at: &str| DreamRunRecord {
        id: id.into(),
        refinement_run_id: Some(format!("ref-{id}")),
        started_at: started_at.into(),
        finished_at: Some(started_at.into()),
        mode: "full_auto".into(),
        status: "completed".into(),
        scanned_count: 10,
        skipped_clean_count: 6,
        clusters_reviewed: 2,
        llm_calls: 2,
        auto_applied_count: 1,
        pending_review_count: 0,
        conflicts_count: 0,
        l3_draft_updated: false,
        summary: DreamRunSummary::default(),
    };
    store.dream_run_save(&make("d1", "2026-12-09T01:00:00Z")).unwrap();
    store.dream_run_save(&make("d2", "2026-12-09T02:00:00Z")).unwrap();
    assert_eq!(store.dream_run_list(10).unwrap().len(), 2);
    assert!(store.dream_run_get("d1").unwrap().is_some());
    assert!(store.dream_run_delete("d1").unwrap());
    assert!(store.dream_run_get("d1").unwrap().is_none());
    assert_eq!(store.dream_run_list(10).unwrap().len(), 1);
    assert_eq!(store.dream_run_clear().unwrap(), 1);
    assert!(store.dream_run_list(10).unwrap().is_empty());
}
