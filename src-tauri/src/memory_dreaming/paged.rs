//! Paged Dreaming jobs use a stable inbox window. Only the current target
//! page, a context page and a bounded shortlist are hydrated during planning.
use super::*;
use crate::telemetry_store::dream_queue::{Cluster, ClusterOutcome, Page, Scan, PAGE_SIZE};

mod pipeline;
mod shortlist;

#[derive(Debug)]
enum PageError {
    Yield(&'static str),
    Failed(String),
}

impl From<String> for PageError {
    fn from(error: String) -> Self { Self::Failed(error) }
}

type PageResult<T> = Result<T, PageError>;

const CACHE_READ_TIMEOUT: Duration = Duration::from_secs(10);

fn page_budget(store: &TelemetryStore, config: &DreamingConfig, manual: bool, cancel: &AtomicBool) -> PageResult<Duration> {
    let current = phase_policy(store, config, manual, cancel).map_err(PageError::Yield)?;
    let allowed = window_budget(&current, manual, Utc::now(), CACHE_READ_TIMEOUT);
    if allowed.is_zero() { return Err(PageError::Yield("quiet_hours")); }
    Ok(allowed)
}

fn cluster_input(cluster: &DreamCluster, inventory: &[MemoryState], plan: &LightSleepPlan) -> Cluster {
    let members: Vec<_> = cluster.batch.iter().map(|&index| {
        let source = &inventory[index];
        (source.view.id.clone(), source.signature.clone())
    }).collect();
    let targets: Vec<_> = cluster.targets.iter().map(|&index| inventory[index].view.id.clone()).collect();
    let cold = targets.iter().filter(|id| plan.cold_ids.contains(*id)).cloned().collect();
    if cluster.kind == ClusterKind::Timeline {
        let timeline_topic = memory_refinement::dream_local::timeline_key(&inventory[cluster.batch[0]].view.memory);
        return Cluster { timeline_topic, domain: cluster.domain.clone(), members, targets, cold, pairs: vec![] };
    }
    let mut pairs = Vec::new();
    for (position, (id, _)) in members.iter().enumerate() {
        for (other, _) in &members[position + 1..] {
            let key = pair_key(id, other);
            if let Some(&score) = plan.high_sim_pairs.get(&key) { pairs.push((key, score)); }
        }
    }
    Cluster { timeline_topic: None, domain: cluster.domain.clone(), members, targets, cold, pairs }
}

// Only IDs, evidence and counters survive the worker. Never queue a copy of
// the full inventory, and never let a page overwrite a newer review snapshot.
struct PreparedPage {
    through: i64,
    last: bool,
    count: usize,
    clusters: Vec<(u8, Cluster)>,
    shallow: HashSet<String>,
    plan: LightSleepPlan,
}

fn prepare_page(
    store: &TelemetryStore, scan: &Scan, cancel: &AtomicBool,
    mut gate: impl FnMut() -> PageResult<Duration>,
) -> PageResult<PreparedPage> {
    gate()?;
    let page = store.dream_scan_page(scan)?;
    let mut vectors = HashMap::new();
    let (context, shallow) = shortlist::collect(store, scan, &page, &mut vectors, &mut gate,
        crate::memory_backend::dream_cached_vectors)?;
    gate()?;
    let Page { mut targets, through, last, .. } = page;
    let count = targets.len();
    let target_ids: Vec<_> = targets.iter().map(|s| s.view.id.clone()).collect();
    let signals = store.dream_importance_signals(&target_ids)?;
    targets.extend(context);
    let indices = (0..count).collect::<HashSet<_>>();
    let mut plan = build_light_sleep_plan(&targets, &indices, &signals, &vectors, Utc::now(), cancel);
    if cancel.load(Ordering::Acquire) { return Err(PageError::Yield("cancelled")); }
    let clusters = std::mem::take(&mut plan.clusters).into_iter().map(|cluster|
        (cluster.kind as u8, cluster_input(&cluster, &targets, &plan))).collect();
    plan.high_sim_pairs = HashMap::new();
    plan.cold_ids = HashSet::new();
    gate()?;
    Ok(PreparedPage { through, last, count, clusters, shallow, plan })
}

fn commit_page(store: &TelemetryStore, scan: &Scan, mut record: DreamRunRecord, page: PreparedPage)
    -> Result<DreamRunRecord, String> {
    let PreparedPage { through, last, count, clusters, shallow, plan } = page;
    record.scanned_count += count;
    record.skipped_clean_count += plan.clean_skipped.len();
    record.summary.exact_duplicates_found += plan.exact_duplicates_found;
    record.summary.semantic_clusters_found += plan.semantic_clusters_found;
    record.summary.session_clusters_found += plan.session_clusters_found;
    record.summary.cold_candidates_found += plan.cold_candidates_found;
    record.summary.hot_memories_count += plan.hot_memories_count;
    record.summary.total_clusters += clusters.len();
    record.summary.queue_pages += usize::from(count > 0);
    record.summary.queue_planned = last;
    if last {
        record.summary.scanning_with_review = false;
        record.summary.review_interleaved = false;
    }
    record.summary.missing_vectors += shallow.len();
    if last && record.summary.missing_vectors > 0 {
        record.summary.notes.push(format!("因自身或同主题记忆的缓存向量缺失，{} 条待检记忆未完成全部语义比较，已安排复查。", record.summary.missing_vectors));
    }
    record.summary.scan_progress_at_ms = Some(Utc::now().timestamp_millis());
    store.dream_enqueue_page_with_coverage(scan, through, last, &clusters, &plan.clean_skipped, &shallow, &mut record)?;
    Ok(record)
}

fn emit(app: &Option<tauri::AppHandle>) {
    // Only the active diary changed. Creation, deletion, human decisions and
    // final completion keep their normal full-refresh notifications.
    if let Some(handle) = app { let _ = handle.emit("memory-dreaming-updated", "progress"); }
}

#[cfg(test)]
fn enqueue_page(store: &TelemetryStore, scan: &Scan, record: DreamRunRecord, cancel: &AtomicBool,
    gate: impl FnMut() -> PageResult<Duration>) -> PageResult<DreamRunRecord> {
    Ok(commit_page(store, scan, record, prepare_page(store, scan, cancel, gate)?)?)
}

pub(super) use pipeline::execute;

enum ReviewFlow {
    Drained,
    Stop(&'static str),
    ModelWait,
}

// The shared review journal has exactly one owner. An early pass never
// consumes a timeline that later pages could extend, or retries a failed group.
async fn review_ready(
    store: &TelemetryStore, app: &Option<tauri::AppHandle>, config: &DreamingConfig, manual: bool,
    record: &mut DreamRunRecord, cancel: &Arc<AtomicBool>, scan: &Scan,
    work: &mut Option<memory_refinement::StoredRun>, retry_cluster: Option<i64>,
    prefetch: Option<(&AtomicBool, usize)>,
) -> Result<ReviewFlow, String> {
    let mut slot = work.take();
    let mut stop = None;
    let mut deferred = false;
    let mut served = 0;
    let calls_before = record.llm_calls;
    loop {
        if let Err(reason) = phase_policy(store, config, manual, cancel) { stop = Some(reason); break; }
        if prefetch.is_some_and(|(ready, minimum)| ready.load(Ordering::Acquire)
            && (served >= minimum || record.llm_calls > calls_before)) { break; }
        let active_id = retry_cluster.or_else(|| slot.as_ref().and_then(|r| r.dream_cluster));
        let reader = store.clone();
        let job = scan.clone();
        let early = !scan.planned && retry_cluster.is_none();
        let cluster = tauri::async_runtime::spawn_blocking(move || {
            if early { reader.dream_select_cluster(&job, active_id, true) }
            else { reader.dream_next_cluster(&job, active_id) }
        }).await.map_err(|e| e.to_string())??;
        let Some(mut task) = cluster else { break };
        if retry_cluster.is_none() && task.attempts > DREAM_MAX_RETRY_PASSES { return Err("有记忆簇超过自动重试上限，可手动继续本轮".into()); }
        let run = slot.as_mut().ok_or("梦境状态不可用")?;
        if run.dream_cluster != Some(task.id) { run.dream_action_start = run.view.actions.len(); }
        run.dream_cluster = Some(task.id);
        run.inventory = std::mem::take(&mut task.live);
        let quality: Vec<_> = run.inventory.iter().enumerate().filter_map(|(index, state)|
            task.cluster.targets.contains(&state.view.id).then_some(index)).collect();
        run.quality_reviewed = quality.iter().copied().filter(|&index| run.dream_quality.contains(&run.inventory[index].view.id)).collect();
        let live_target = !quality.is_empty();
        let outcome = if !live_target || memory_refinement::dream_local::review(
            store, &mut slot, &task.cluster.domain, &quality, &task.cluster.cold,
        ).await? {
            ClusterOutcome::Complete
        } else {
            let mut candidates = slot.as_ref().ok_or("梦境状态不可用")?.inventory.clone();
            let selected = match review_provider(store, record, manual).await {
                Ok(Some(selected)) => selected,
                Ok(None) => { deferred = true; break; }
                Err(error) if early => {
                    // A missing model must not block the remaining local scan.
                    record.status = "failed".into();
                    record.summary.error = Some(error);
                    deferred = true;
                    break;
                }
                Err(error) => return Err(error),
            };
            let reader = store.clone();
            candidates = tauri::async_runtime::spawn_blocking(move || {
                for state in &mut candidates { state.view.source_excerpt = reader.refinement_source_excerpt(state)?; }
                Ok::<_, String>(candidates)
            }).await.map_err(|e| e.to_string())??;
            let current = match phase_policy(store, config, manual, cancel) {
                Ok(current) => current,
                Err(reason) => { stop = Some(reason); break; }
            };
            let Some(limits) = review_limits(&current, manual) else { stop = Some("quiet_hours"); break; };
            let (outcome, calls) = match memory_refinement::review_batch_with_calls(store, &mut slot, &selected,
                &candidates, &task.cluster.domain, &quality, task.attempts > 0, cancel, Some(limits)).await {
                Ok(result) => result,
                Err(error) => {
                    store.dream_note_failure(&record.id, task.id, "review")?;
                    if !early { return Err(error); }
                    // Reload the last committed journal, never publish an unfinished response.
                    slot = Some(store.dream_work_progress(&record.id)?);
                    record.status = "failed".into();
                    record.summary.error = Some(error);
                    deferred = true;
                    break;
                }
            };
            record.llm_calls = record.llm_calls.saturating_add(calls);
            match outcome {
                memory_refinement::BatchReviewOutcome::Cancelled => { stop = Some("cancelled"); break; }
                memory_refinement::BatchReviewOutcome::Yield(reason) => { stop = Some(reason); break; }
                memory_refinement::BatchReviewOutcome::InputRejected => {
                    review_recovered(store, &selected.id, record)?;
                    ClusterOutcome::InputRejected
                },
                memory_refinement::BatchReviewOutcome::Daily(pause) => {
                    pause_for_daily_budget(record, pause);
                    deferred = true;
                    break;
                }
                memory_refinement::BatchReviewOutcome::Transient { status, retry_after_seconds } => {
                    defer_review(store, &selected.id, record, retry_after_seconds)?;
                    // An outage being retried is not a failed group in the user's inbox.
                    if record.status == "paused_provider" {
                        let reason = status.map(|code| format!("http_{code}")).unwrap_or_else(|| "review".into());
                        store.dream_note_failure(&record.id, task.id, &reason)?;
                    }
                    deferred = true;
                    break;
                }
                memory_refinement::BatchReviewOutcome::Reviewed(complete) => {
                    if calls > 0 { review_recovered(store, &selected.id, record)?; }
                    complete.into()
                }
            }
        };
        // Release rejected input before any further policy gate. Previously
        // published partial decisions remain available for manual review.
        if outcome != ClusterOutcome::InputRejected {
            let has_proposals = slot.as_ref().is_some_and(|run| run.view.actions.len() > run.dream_action_start);
            if !scan.planned || (has_proposals && store.dream_awaiting_sources(&record.id)?) {
                let run = slot.as_mut().ok_or("梦境状态不可用")?;
                pipeline::defer_actions(run, &task.cluster, &config.mode);
            } else {
                let pairs = task.cluster.pairs.iter().cloned().collect();
                if let Some(reason) = apply_pending_dream_actions(store, &mut slot, config, manual, cancel.clone(),
                    &mut HashSet::new(), &pairs, &task.cluster.cold).await? {
                    stop = Some(reason);
                    break;
                }
            }
        }
        let mut run = slot.take().ok_or("梦境状态不可用")?;
        task.live = std::mem::take(&mut run.inventory);
        let writer = store.clone();
        let job = scan.clone();
        let mut diary = record.clone();
        let (run, diary) = tauri::async_runtime::spawn_blocking(move || {
            update_dream_action_counts(&mut diary, &run);
            writer.dream_finish_cluster(&job, &task, outcome, &mut run, &mut diary)?;
            Ok::<_, String>((run, diary))
        }).await.map_err(|e| e.to_string())??;
        *record = diary;
        slot = Some(run);
        served += 1;
        emit(app);
        if retry_cluster.is_some() {
            if outcome != ClusterOutcome::Complete { stop = Some("single_failed"); }
            else if !scan.planned || record.clusters_reviewed < record.summary.total_clusters
                || slot.as_ref().is_some_and(|r| !r.dream_deferred.is_empty()) { stop = Some("single_done"); }
            break;
        }
    }
    *work = slot;
    if cancel.load(Ordering::Acquire) { return Ok(ReviewFlow::Stop("cancelled")); }
    if let Some(reason) = stop { return Ok(ReviewFlow::Stop(reason)); }
    if deferred {
        if !scan.planned && retry_cluster.is_none() {
            record.summary.review_wait = Some(std::mem::replace(&mut record.status, "running".into()));
            record.summary.scanning_with_review = false;
            record.summary.review_interleaved = false;
        }
        store.dream_run_save(record)?;
        emit(app);
        return Ok(ReviewFlow::ModelWait);
    }
    Ok(ReviewFlow::Drained)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn fixture(count: usize) -> (TelemetryStore, DreamRunRecord) {
        let store = TelemetryStore::in_memory();
        store.conn.lock().unwrap().execute(
            "WITH RECURSIVE ids(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM ids WHERE n<?1)
             INSERT INTO local_memory_items(id,source_event_key,ordinal,memory,memory_type,durability,source,session_id,created_at,updated_at)
             SELECT 'm:'||n,'event:'||n,0,'Standalone note number '||n,'fact','short_term','test','s:'||n,'now','now' FROM ids",
            [count],
        ).unwrap();
        let record = new_dream_record("large".into(), "review_only".into());
        store.dream_job_start(&record).unwrap();
        (store, record)
    }

    fn large_label(semantic: bool) -> (TelemetryStore, DreamRunRecord, Scan) {
        let (store, record) = fixture(2 * PAGE_SIZE + 2);
        if semantic {
            store.app_setting_set("memory_semantic_embedding", &serde_json::json!({"model":"fixture"})).unwrap();
        }
        store.conn.lock().unwrap().execute_batch(
            "INSERT INTO memory_domains(id,name,kind,created_at,updated_at) VALUES
                ('large-label','large-label','custom','now','now'), ('other-label','other-label','custom','now','now');
             UPDATE local_memory_items SET memory='AlphaAlpha' WHERE id IN ('m:1','m:10');
             UPDATE local_memory_items SET memory='BravoBravo' WHERE id IN ('m:2','m:11');
             UPDATE local_memory_items SET memory='DeltaDelta' WHERE id IN ('m:9','m:99');
             INSERT INTO local_memory_domains(memory_id,domain_id,weight,source,created_at,updated_at)
                SELECT id,CASE WHEN id IN ('m:9','m:99') THEN 'other-label' ELSE 'large-label' END,1,'auto','now','now'
                FROM local_memory_items ORDER BY CAST(substr(id,3) AS INTEGER);"
        ).unwrap();
        let scan = store.dream_scan(&record.id).unwrap();
        // Only two anchors. Their exact matches are on the first and last
        // context pages in lexicographic ID order.
        store.conn.lock().unwrap().execute(
            "INSERT INTO memory_dream_reviews(memory_id, signature, rule_version)
             SELECT id,'seen',?1 FROM local_memory_items WHERE id NOT IN ('m:1','m:9')", [&scan.version],
        ).unwrap();
        (store, record, scan)
    }

    fn one_context_page(store: &TelemetryStore, scan: &Scan, record: &DreamRunRecord, reason: &'static str) -> Value {
        let mut gates = 0;
        let result = enqueue_page(store, scan, record.clone(), &AtomicBool::new(false), || {
            gates += 1;
            if gates > 2 { Err(PageError::Yield(reason)) } else { Ok(CACHE_READ_TIMEOUT) }
        });
        assert!(matches!(result, Err(PageError::Yield(actual)) if actual == reason));
        assert_eq!(store.dream_scan(&record.id).unwrap().after, scan.after);
        assert_eq!(store.dream_job_pending().unwrap().unwrap().scanned_count, 0);
        assert!(store.dream_next_cluster(scan, None).unwrap().is_none());
        let json = store.dream_scan_page(scan).unwrap().shortlist.unwrap();
        assert!(!json.contains("AlphaAlpha"));
        serde_json::from_str(&json).unwrap()
    }

    #[test]
    fn dream_live_scan_counts_context_without_inflating_committed_targets() {
        let (store, record, scan) = large_label(false);
        assert!(store.dream_scan_progress(&record.id).unwrap().is_none());
        one_context_page(&store, &scan, &record, "yielded_busy");
        let first = store.dream_scan_progress(&record.id).unwrap().unwrap();
        assert_eq!(first.scanned_count, 0);
        assert!(first.compared > 0 && first.updated_at_ms > 0);
        let unchanged = store.dream_scan_progress(&record.id).unwrap().unwrap();
        assert_eq!(unchanged.updated_at_ms, first.updated_at_ms);
        assert!(store.dream_scan_progress("another-run").unwrap().is_none());
        one_context_page(&store, &scan, &record, "yielded_busy");
        let second = store.dream_scan_progress(&record.id).unwrap().unwrap();
        assert!(second.compared > first.compared);
        one_context_page(&store, &scan, &record, "quiet_hours");
        let last = store.dream_scan_progress(&record.id).unwrap().unwrap();
        assert_eq!(last.compared, 2 * PAGE_SIZE); // The two targets are not context rows.
        let ready = enqueue_page(&store, &scan, record, &AtomicBool::new(false), || Ok(CACHE_READ_TIMEOUT)).unwrap();
        assert_eq!(ready.scanned_count, 2);
        assert!(ready.summary.scan_progress_at_ms.is_some());
        assert!(store.dream_scan_progress(&ready.id).unwrap().is_none());
    }

    #[test]
    fn dream_shortlist_resumes_across_gates_without_losing_early_or_late_matches() {
        let (store, record, scan) = large_label(false);
        let first = one_context_page(&store, &scan, &record, "cancelled");
        let second = one_context_page(&store, &scan, &record, "yielded_busy");
        let last = one_context_page(&store, &scan, &record, "quiet_hours");
        assert!(first["after"].as_str().unwrap() < second["after"].as_str().unwrap());
        assert_eq!(last["after"], "m:99");
        assert_eq!(last["done"], true);
        let ready = enqueue_page(&store, &scan, record, &AtomicBool::new(false), || Ok(CACHE_READ_TIMEOUT)).unwrap();
        assert_eq!((ready.scanned_count, ready.summary.queue_pages, ready.summary.total_clusters), (2, 1, 2));
        let conn = store.conn.lock().unwrap();
        let members: String = conn.query_row("SELECT group_concat(payload) FROM memory_dream_clusters", [], |r| r.get(0)).unwrap();
        assert!(members.contains("\"m:10\"") && members.contains("\"m:99\""));
        assert!(conn.query_row("SELECT shortlist_json IS NULL FROM memory_dream_scans", [], |r| r.get::<_, bool>(0)).unwrap());
        drop(conn);
        assert!(store.dream_save_shortlist(&scan, &first).is_err());
    }

    #[test]
    fn dream_shortlist_keeps_semantic_gaps_across_resume_and_checks_hydration() {
        let (store, _, scan) = large_label(true);
        let page = store.dream_scan_page(&scan).unwrap();
        let warm = |items: &[(String, String)]| items.iter().map(|(id, _)| (id.clone(), vec![1.0_f32])).collect::<HashMap<_, _>>();
        let missed = std::cell::Cell::new(false);
        let paused = shortlist::collect(&store, &scan, &page, &mut HashMap::new(), &mut || {
            if missed.get() { Err(PageError::Yield("cancelled")) } else { Ok(Duration::from_secs(1)) }
        }, |_, items, budget| {
            assert!(budget.remaining().unwrap() <= Duration::from_secs(1));
            if items.iter().any(|(id, _)| id == "m:10") {
                missed.set(true);
                HashMap::new() // A timed-out context read produces an empty map.
            } else { warm(items) }
        });
        assert!(matches!(paused, Err(PageError::Yield("cancelled"))));
        let resumed = store.dream_scan_page(&scan).unwrap();
        let (_, shallow) = shortlist::collect(&store, &scan, &resumed, &mut HashMap::new(),
            &mut || Ok(CACHE_READ_TIMEOUT), |_, items, _| warm(items)).unwrap();
        assert_eq!(shallow, HashSet::from(["m:1".to_string()]));

        // The final fetch for a selected neighbour can fail independently.
        let done = store.dream_scan_page(&scan).unwrap();
        let (_, shallow) = shortlist::collect(&store, &scan, &done, &mut HashMap::new(),
            &mut || Ok(CACHE_READ_TIMEOUT), |_, items, _| {
                let mut result = warm(items);
                result.remove("m:99");
                result
            }).unwrap();
        assert_eq!(shallow, HashSet::from(["m:1".to_string(), "m:9".to_string()]));
    }

    #[test]
    fn dream_shortlist_restarts_when_targets_change_at_the_same_cursor() {
        let (store, record, scan) = large_label(false);
        let through = store.dream_scan_page(&scan).unwrap().through;
        one_context_page(&store, &scan, &record, "cancelled");
        store.conn.lock().unwrap().execute_batch(
            "UPDATE local_memory_items SET memory='changed' WHERE id='m:1';
             DELETE FROM memory_dream_reviews WHERE memory_id='m:2';"
        ).unwrap();
        assert_eq!(store.dream_scan_page(&scan).unwrap().through, through);
        let ready = enqueue_page(&store, &scan, record, &AtomicBool::new(false), || Ok(CACHE_READ_TIMEOUT)).unwrap();
        assert_eq!(ready.summary.total_clusters, 2);
        let matches: bool = store.conn.lock().unwrap().query_row(
            "SELECT EXISTS(SELECT 1 FROM memory_dream_clusters WHERE json_extract(payload,'$.targets[0]')='m:2'
             AND json_extract(payload,'$.members[1][0]')='m:11')", [], |r| r.get(0),
        ).unwrap();
        assert!(matches);
    }

    #[tokio::test]
    async fn dream_local_review_can_resume_after_publication_without_repeating_the_decision() {
        let (store, mut record) = fixture(2);
        store.conn.lock().unwrap().execute_batch(
            "UPDATE local_memory_items SET source_event_key='event', session_id='same', memory='Same project fact',
                 ordinal=CASE WHEN id='m:1' THEN 0 ELSE 1 END;
             INSERT OR IGNORE INTO memory_domains(id,name,kind,created_at,updated_at) VALUES('project-test','project-test','custom','now','now');
             INSERT INTO local_memory_domains(memory_id,domain_id,weight,source,created_at,updated_at)
                SELECT id,'project-test',1,'auto','now','now' FROM local_memory_items;"
        ).unwrap();
        let scan = store.dream_scan(&record.id).unwrap();
        record = enqueue_page(&store, &scan, record, &AtomicBool::new(false), || Ok(CACHE_READ_TIMEOUT)).unwrap();
        assert_eq!(record.summary.total_clusters, 1);
        record.refinement_run_id = Some(record.id.clone());
        let mut run = store.create_paged_dream_work(&record, scan.version.clone()).unwrap();
        let task = store.dream_next_cluster(&scan, None).unwrap().unwrap();
        run.inventory = task.live.clone();
        run.dream_cluster = Some(task.id);
        let mut slot = Some(run);
        assert!(memory_refinement::dream_local::review(&store, &mut slot, &task.cluster.domain, &[0,1], &task.cluster.cold).await.unwrap());
        let mut resumed = store.dream_work_progress(&record.id).unwrap();
        resumed.inventory = task.live.clone();
        let mut slot = Some(resumed);
        assert!(memory_refinement::dream_local::review(&store, &mut slot, &task.cluster.domain, &[0,1], &task.cluster.cold).await.unwrap());
        let mut run = slot.unwrap();
        assert_eq!(run.view.actions.len(), 1);
        assert!(run.view.actions[0].id.starts_with("local:exact:"));
        assert_eq!(run.view.actions[0].status, "pending");
        store.dream_finish_cluster(&scan, &task, true, &mut run, &mut record).unwrap();
        let report = store.dream_health(Some(&record.id)).unwrap();
        let metrics = report.run.unwrap();
        assert_eq!((report.live_l1, report.pending_actions, metrics.calls), (2, 1, 0));
        assert_eq!((metrics.local_clusters, metrics.local_only), (Some(1), Some(2)));
    }

    #[tokio::test]
    async fn dream_pipeline_publishes_early_and_applies_once_after_resuming_scan() {
        for skip in [false, true] {
            let (store, mut record) = fixture(1);
            // A deterministic metadata proposal in the first page; all other
            // items are isolated. Neither stage needs a provider or a network.
            store.conn.lock().unwrap().execute_batch(
                "UPDATE local_memory_items SET memory_type='summary' WHERE id='m:1';
                 WITH RECURSIVE ids(n) AS (VALUES(2) UNION ALL SELECT n+1 FROM ids WHERE n<257)
                 INSERT INTO local_memory_items(id,source_event_key,ordinal,memory,memory_type,durability,source,session_id,created_at,updated_at)
                 SELECT 'm:'||n,'event:'||n,0,'Standalone note number '||n,'fact','short_term','test','s:'||n,'now','now' FROM ids;"
            ).unwrap();
            let config = DreamingConfig::default();
            record.mode = config.mode.clone();
            store.dream_run_save(&record).unwrap();
            store.dream_admit_slice(&record.id, true).unwrap();
            let cancel = Arc::new(AtomicBool::new(false));
            let scan = store.dream_scan(&record.id).unwrap();
            record = enqueue_page(&store, &scan, record, &cancel, || Ok(CACHE_READ_TIMEOUT)).unwrap();
            assert!(!record.summary.queue_planned);
            assert!(store.dream_has_ready_group(&record.id).unwrap());
            record.refinement_run_id = Some(record.id.clone());
            let mut work = Some(store.create_paged_dream_work(&record, scan.version.clone()).unwrap());
            let ready = AtomicBool::new(true);
            let flow = review_ready(&store, &None, &config, true, &mut record, &cancel, &scan,
                &mut work, None, Some((&ready, 1))).await.unwrap();
            assert!(matches!(flow, ReviewFlow::Drained));
            let saved = store.dream_job_pending().unwrap().unwrap();
            assert_eq!((saved.scanned_count, saved.clusters_reviewed, saved.pending_review_count), (PAGE_SIZE, 1, 1));
            let early = store.dream_work_progress(&record.id).unwrap();
            assert!(early.changes.is_empty());
            let action = early.view.actions[0].id.clone();
            assert!(early.dream_deferred.contains_key(&action));
            assert!(store.refinement_apply_automatic(&record.id, vec![RefinementSelection {
                action_id: action.clone(), content: None, domain_ids: None, conflict_source_id: None,
            }], &[]).is_err());
            if skip { store.dream_skip(&record.id, vec![action]).unwrap(); }
            // Resume from the durable work journal, not the worker's old snapshot.
            drop(work);
            let done = execute_dream_cycle(store.clone(), None, config, true, saved, cancel, None).await;
            assert_eq!(done.status, "completed");
            assert_eq!((done.scanned_count, done.clusters_reviewed, done.llm_calls), (PAGE_SIZE + 1, 1, 0));
            let final_work = store.dream_work_progress(&done.id).unwrap();
            assert_eq!(final_work.view.total, PAGE_SIZE + 1);
            assert_eq!(final_work.view.remaining, 0);
            assert_eq!(final_work.view.actions.len(), 1);
            assert!(final_work.dream_deferred.is_empty());
            assert_eq!(final_work.changes.len(), usize::from(!skip));
            assert_eq!(final_work.view.actions[0].status, if skip { "skipped" } else { "applied" });
        }
    }

    #[tokio::test]
    async fn dream_timeline_cross_page_replacement_is_one_decision_for_all_versions() {
        for size in [4, 8] {
            let (store, mut record) = fixture(PAGE_SIZE + size / 2);
            {
                let conn = store.conn.lock().unwrap();
                conn.execute("INSERT INTO memory_domains(id,name,kind,created_at,updated_at) VALUES('time-test','time-test','custom','now','now')", []).unwrap();
                for index in 0..size {
                    let id = format!("m:{}", index + 1);
                    conn.execute("UPDATE local_memory_items SET memory=?2,event_time=?3 WHERE id=?1",
                        rusqlite::params![id, format!("Server port {}", 8000 + index), format!("2026-01-0{}T00:00:00Z", index+1)]).unwrap();
                    conn.execute("INSERT INTO local_memory_domains(memory_id,domain_id,weight,source,created_at,updated_at)
                        VALUES(?1,'time-test',1,'auto','now','now')", [&id]).unwrap();
                }
            }
            while !record.summary.queue_planned {
                let scan = store.dream_scan(&record.id).unwrap();
                record = enqueue_page(&store, &scan, record, &AtomicBool::new(false), || Ok(CACHE_READ_TIMEOUT)).unwrap();
                if !record.summary.queue_planned {
                    assert!(!store.dream_has_ready_group(&record.id).unwrap());
                    assert!(store.dream_select_cluster(&scan, None, true).unwrap().is_none());
                }
            }
            assert_eq!(record.summary.queue_pages, 2);
            assert_eq!(record.summary.total_clusters, 1);
            assert!(store.dream_awaiting_sources(&record.id).unwrap());
            let scan = store.dream_scan(&record.id).unwrap();
            record.refinement_run_id = Some(record.id.clone());
            let mut run = store.create_paged_dream_work(&record, scan.version.clone()).unwrap();
            let task = store.dream_next_cluster(&scan, None).unwrap().unwrap();
            assert_eq!((task.live.len(), task.cluster.targets.len()), (size, size));
            run.dream_cluster = Some(task.id);
            run.inventory = task.live.clone();
            let mut slot = Some(run);
            let quality: Vec<_> = (0..size).collect();
            assert!(memory_refinement::dream_local::review(&store, &mut slot, "time-test", &quality, &HashSet::new()).await.unwrap());
            let mut run = slot.unwrap();
            store.dream_finish_cluster(&scan, &task, true, &mut run, &mut record).unwrap();
            assert!(!store.dream_awaiting_sources(&record.id).unwrap());
            assert_eq!(run.view.actions.len(), 1);
            let action = &run.view.actions[0];
            assert_eq!(action.kind, "conflict");
            assert_eq!(action.originals.len(), size);
            assert_eq!(action.recommended_source_id, Some(format!("m:{size}")));
            let applied = store.dream_confirm_replacement(&record.id, RefinementSelection {
                action_id: action.id.clone(), content: Some(action.content.clone()), domain_ids: None,
                conflict_source_id: action.recommended_source_id.clone(),
            }).unwrap();
            assert_eq!(applied.changes[0].removed_ids.len(), size);
            assert_eq!(store.dream_health(None).unwrap().active_replacements, 1);
        }
    }

    #[tokio::test]
    async fn dream_scan_only_stops_on_explicit_pause_and_resumes_from_the_saved_page() {
        let (store, record) = fixture(PAGE_SIZE + 1);
        let config = DreamingConfig { mode: record.mode.clone(), ..Default::default() };
        store.app_setting_set(DREAMING_CONFIG_KEY, &config).unwrap();
        store.dream_admit_slice(&record.id, true).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let scan = store.dream_scan(&record.id).unwrap();
        let next = enqueue_page(&store, &scan, record, &cancel, || {
            page_budget(&store, &config, true, &cancel)
        }).unwrap();
        assert_eq!((next.status.as_str(), next.scanned_count, next.llm_calls), ("running", PAGE_SIZE, 0));
        assert!(store.dream_request_pause(Some(&next.id)).unwrap());
        assert!(matches!(page_budget(&store, &config, true, &cancel), Err(PageError::Yield("cancelled"))));
        let saved = store.dream_job_pending().unwrap().unwrap();
        assert_eq!((saved.status.as_str(), saved.scanned_count), ("paused_user", PAGE_SIZE));
        store.dream_admit_slice(&saved.id, true).unwrap();
        let done = execute_dream_cycle(store.clone(), None, config, true, saved, cancel, None).await;
        assert_eq!(done.id, next.id);
        assert_eq!((done.status.as_str(), done.scanned_count, done.llm_calls), ("completed", PAGE_SIZE + 1, 0));
        assert_eq!(done.summary.queue_pages, 2);
        assert!(store.dream_job_pending().unwrap().is_none());
    }

    #[test]
    fn dream_queue_17569_isolated_items_are_screened_in_bounded_pages_without_a_model() {
        let (store, mut record) = fixture(17_569);
        let cancel = AtomicBool::new(false);
        while !record.summary.queue_planned {
            let scan = store.dream_scan(&record.id).unwrap();
            let before = record.scanned_count;
            record = enqueue_page(&store, &scan, record, &cancel, || Ok(CACHE_READ_TIMEOUT)).unwrap();
            assert!((1..=PAGE_SIZE).contains(&(record.scanned_count - before)));
        }
        assert_eq!(record.summary.queue_pages, 69);
        assert_eq!((record.scanned_count, record.skipped_clean_count), (17_569, 17_569));
        assert_eq!(record.summary.total_clusters, 0);
        assert_eq!(store.dream_unreviewed_l1_count().unwrap(), 0);
        assert!(store.dream_work_progress(&record.id).is_err());
        record.status = "completed".into();
        store.dream_run_save(&record).unwrap();
        assert!(store.dream_job_pending().unwrap().is_none());
    }

    #[test]
    fn dream_queue_matches_duplicates_across_page_boundary_and_uses_live_versions() {
        let (store, mut record) = fixture(PAGE_SIZE + 1);
        store.conn.lock().unwrap().execute_batch(
            "INSERT OR IGNORE INTO memory_domains(id,name,kind,created_at,updated_at) VALUES ('test-label','test-label','custom','now','now');
             UPDATE local_memory_items SET memory='A unique repeated fact across pages' WHERE id IN ('m:1','m:257');
             INSERT INTO local_memory_domains(memory_id,domain_id,weight,source,created_at,updated_at)
                SELECT id,'test-label',1,'auto','now','now' FROM local_memory_items ORDER BY CAST(substr(id,3) AS INTEGER);"
        ).unwrap();
        let scan = store.dream_scan(&record.id).unwrap();
        let cancel = AtomicBool::new(true);
        let config = DreamingConfig::default();
        assert!(matches!(enqueue_page(&store, &scan, record.clone(), &cancel,
            || page_budget(&store, &config, true, &cancel)), Err(PageError::Yield("cancelled"))));
        assert_eq!(store.dream_scan(&record.id).unwrap().after, 0);
        cancel.store(false, Ordering::Release);
        record = enqueue_page(&store, &scan, record, &cancel, || Ok(CACHE_READ_TIMEOUT)).unwrap();
        assert_eq!(record.scanned_count, PAGE_SIZE);
        let task = store.dream_next_cluster(&scan, None).unwrap().unwrap();
        assert_eq!(task.cluster.targets, vec!["m:1"]);
        assert!(task.cluster.members.iter().any(|(id, _)| id == "m:257"));
        store.conn.lock().unwrap().execute("UPDATE local_memory_items SET memory='User correction' WHERE id='m:257'", []).unwrap();
        let reloaded = store.dream_next_cluster(&scan, Some(task.id)).unwrap().unwrap();
        assert_eq!(reloaded.live.len(), 1);
        assert_eq!(reloaded.live[0].view.id, "m:1");
    }
}
