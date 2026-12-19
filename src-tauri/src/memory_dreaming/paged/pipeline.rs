//! One bounded scan producer, one ordered reviewer, one owner of the diary.
//! The producer may save its own inner cursor, but only the coordinator commits
//! a target page. The commit starts from the latest review counters, not from
//! a snapshot taken when the background read started.
use super::*;
use crate::memory_refinement::{DeferredDreamEvidence, StoredRun};

#[derive(Clone, Copy)]
struct Capacity {
    overlap: bool,
    minimum_reviews: usize,
}

impl Capacity {
    fn for_load(cpus: usize, cpu_usage: f32, available: u64, total: u64, backlog: usize) -> Self {
        // Only prefetch one bounded page. Under memory pressure use the same
        // two stages alternately; never turn resource pressure into a pause.
        let low_memory = total > 0 && available < (total / 10).max(512 * 1024 * 1024);
        let overlap = cpus > 1 && cpu_usage < 90.0 && !low_memory;
        // Give the consumer extra turns when the durable inbox grows faster
        // than it drains. A batch of timeline-only entries cannot block scans.
        let minimum_reviews = (1 + backlog / PAGE_SIZE).min(if overlap { 4 } else { 2 });
        Self { overlap, minimum_reviews }
    }
}

// Keep evidence only for eligible pending proposals. Deleted, rejected, edited
// or conflicting originals are checked again by the normal write transaction.
pub(super) fn defer_actions(run: &mut StoredRun, cluster: &Cluster, mode: &str) {
    if mode == "review_only" { return; }
    let pairs = cluster.pairs.iter().cloned().collect();
    for action in run.view.actions.iter().skip(run.dream_action_start) {
        if decide_auto_action(action, mode, &pairs, &cluster.cold) != AutoActionDecision::Skip {
            run.dream_deferred.insert(action.id.clone(), DeferredDreamEvidence {
                pairs: cluster.pairs.clone(), cold: cluster.cold.clone(),
            });
        }
    }
}

async fn apply_deferred(store: &TelemetryStore, config: &DreamingConfig, manual: bool,
    cancel: &Arc<AtomicBool>, slot: &mut Option<StoredRun>) -> Result<Option<&'static str>, String> {
    let Some(run) = slot.as_ref() else { return Ok(None) };
    if run.dream_deferred.is_empty() { return Ok(None); }
    if run.dream_cluster.is_some() { return Err("仍有未完成的审阅组".into()); }
    let mut handled = HashSet::new();
    loop {
        let before = handled.len();
        if let Some(reason) = apply_pending_dream_actions(store, slot, config, manual, cancel.clone(),
            &mut handled, &HashMap::new(), &HashSet::new()).await? { return Ok(Some(reason)); }
        if handled.len() == before { break; }
    }
    if let Some(run) = slot.as_mut() { run.dream_deferred.clear(); }
    Ok(None)
}

fn review_available(store: &TelemetryStore, record: &mut DreamRunRecord) -> bool {
    let Some(wait) = record.summary.review_wait.as_deref() else { return true };
    let ready = match wait {
        "retry_wait" => retry_ready(record, Utc::now()),
        "paused_daily" => store.dream_config().is_ok_and(|cfg| !daily_blocked(store, record, &cfg, Utc::now())),
        _ => false,
    };
    if ready {
        record.summary.review_wait = None;
        record.summary.daily_pause = None;
        record.summary.retry_at = None;
        record.summary.pause_reason = None;
    }
    ready
}

fn open_work(store: &TelemetryStore, record: &mut DreamRunRecord, scan: &Scan, resume: bool) -> Result<StoredRun, String> {
    let mut run = if resume {
        let mut saved = store.dream_work_progress(&record.id)?;
        // A crash may have happened between a page commit and publication of
        // the new work totals. Rebuild only the counters, not the inventory.
        saved.view.processed = record.skipped_clean_count + store.dream_completed_targets(&record.id)?;
        saved
    } else {
        let mut linked = record.clone();
        linked.refinement_run_id = Some(record.id.clone());
        let created = store.create_paged_dream_work(&linked, scan.version.clone())?;
        *record = linked;
        created
    };
    run.review_version.clone_from(&scan.version);
    run.view.status = "analyzing".into();
    sync_totals(&mut run, record);
    Ok(run)
}

fn sync_totals(run: &mut StoredRun, record: &DreamRunRecord) {
    run.view.total = record.scanned_count;
    run.view.remaining = run.view.total.saturating_sub(run.view.processed);
    run.view.total_batches = record.summary.total_clusters;
}

async fn scan_one(scanner: &TelemetryStore, scan: &Scan, config: &DreamingConfig, manual: bool,
    cancel: &Arc<AtomicBool>) -> PageResult<PreparedPage> {
    let (reader, job, initial, flag) = (scanner.clone(), scan.clone(), config.clone(), cancel.clone());
    tauri::async_runtime::spawn_blocking(move || {
        prepare_page(&reader, &job, &flag, || page_budget(&reader, &initial, manual, &flag))
    }).await.map_err(|e| PageError::Failed(e.to_string()))?
}

// No detached workers: cancellation, errors and a pause must all join the
// blocking page reader before the run lease can be released.
async fn overlap<P, R>(ready: &AtomicBool, page: P, review: R) -> (P::Output, R::Output)
where P: std::future::Future, R: std::future::Future {
    tokio::join!(async {
        let result = page.await;
        ready.store(true, Ordering::Release);
        result
    }, review)
}

pub(crate) async fn execute(
    store: &TelemetryStore, app: &Option<tauri::AppHandle>, config: &DreamingConfig, manual: bool,
    record: &mut DreamRunRecord, cancel: &Arc<AtomicBool>, resume: bool, reset_retries: bool,
    retry_cluster: Option<i64>,
) -> Result<(), String> {
    let mut scan = store.dream_scan(&record.id)?;
    let mut work = if resume { Some(open_work(store, record, &scan, true)?) } else { None };
    if reset_retries { store.dream_reset_retries(&record.id)?; }
    let mut stop = None;
    let cpus = std::thread::available_parallelism().map_or(1, |n| n.get());
    let mut resources = sysinfo::System::new();
    resources.refresh_cpu_usage();
    let mut scanner = None;
    // Targeted retries must never expand into either scanning or a full drain.
    while !scan.planned && retry_cluster.is_none() {
        if let Err(reason) = phase_policy(store, config, manual, cancel) { stop = Some(reason); break; }
        let backlog = record.summary.total_clusters.saturating_sub(record.clusters_reviewed);
        let can_review = backlog > 0 && review_available(store, record) && store.dream_has_ready_group(&record.id)?;
        if can_review && work.is_none() { work = Some(open_work(store, record, &scan, false)?); }
        if can_review {
            resources.refresh_cpu_usage();
            resources.refresh_memory();
        }
        let capacity = Capacity::for_load(cpus, resources.global_cpu_usage(), resources.available_memory(),
            resources.total_memory(), backlog);
        if can_review && capacity.overlap && scanner.is_none() { scanner = store.dream_scanner().ok(); }
        let concurrent_reader = scanner.as_ref().filter(|_| can_review && capacity.overlap);
        let parallel = concurrent_reader.is_some();
        let interleaved = can_review && !parallel;
        if record.summary.scanning_with_review != parallel || record.summary.review_interleaved != interleaved {
            record.summary.scanning_with_review = parallel;
            record.summary.review_interleaved = interleaved;
            store.dream_run_save(record)?;
            emit(app);
        }
        let page_ready = AtomicBool::new(!parallel);
        let (page, flow) = if can_review {
            let review = review_ready(store, app, config, manual, record, cancel, &scan,
                &mut work, None, Some((&page_ready, capacity.minimum_reviews)));
            if let Some(reader) = concurrent_reader {
                let page = scan_one(reader, &scan, config, manual, cancel);
                let (page, reviewed) = overlap(&page_ready, page, review).await;
                (page, reviewed?)
            } else {
                let reviewed = review.await?;
                if let ReviewFlow::Stop(reason) = reviewed { stop = Some(reason); break; }
                (scan_one(store, &scan, config, manual, cancel).await, reviewed)
            }
        } else {
            (scan_one(store, &scan, config, manual, cancel).await, ReviewFlow::Drained)
        };
        if let ReviewFlow::Stop(reason) = flow { stop = Some(reason); break; }
        let page = match page {
            Ok(page) => page,
            Err(PageError::Yield(reason)) => { stop = Some(reason); break; }
            Err(PageError::Failed(error)) => return Err(error),
        };
        if let Err(reason) = phase_policy(store, config, manual, cancel) { stop = Some(reason); break; }
        let previous_skips = record.skipped_clean_count;
        let (writer, job, current) = (store.clone(), scan.clone(), record.clone());
        *record = tauri::async_runtime::spawn_blocking(move || commit_page(&writer, &job, current, page))
            .await.map_err(|e| e.to_string())??;
        if let Some(run) = work.as_mut() {
            run.view.processed += record.skipped_clean_count.saturating_sub(previous_skips);
            sync_totals(run, record);
        }
        emit(app);
        scan = store.dream_scan(&record.id)?;
    }
    record.summary.scanning_with_review = false;
    record.summary.review_interleaved = false;
    let mut deferred = false;
    if stop.is_none() && !review_available(store, record) {
        if let Some(wait) = record.summary.review_wait.take() { record.status = wait; }
        deferred = true;
    }
    if stop.is_none() && !deferred && record.summary.total_clusters > 0 {
        if work.is_none() { work = Some(open_work(store, record, &scan, false)?); }
        match review_ready(store, app, config, manual, record, cancel, &scan, &mut work, retry_cluster, None).await? {
            ReviewFlow::Stop(reason) => stop = Some(reason),
            ReviewFlow::ModelWait => deferred = true,
            ReviewFlow::Drained if scan.planned && retry_cluster.is_none() => {
                stop = apply_deferred(store, config, manual, cancel, &mut work).await?;
            }
            ReviewFlow::Drained => {}
        }
    }
    if let Some(run) = work.as_mut() {
        run.view.status = "ready".into();
        memory_refinement::publish_run_io(store, &mut work, Vec::new()).await?;
    }
    if cancel.load(Ordering::Acquire) { set_dream_outcome(record, Some("cancelled")); }
    else if !deferred { set_dream_outcome(record, stop); }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dream_capacity_tracks_pressure_and_backlog_without_stopping_the_job() {
        let gib = 1024_u64.pow(3);
        let free = Capacity::for_load(4, 20.0, 6 * gib, 8 * gib, 1);
        assert!(free.overlap);
        let busy = Capacity::for_load(4, 95.0, 6 * gib, 8 * gib, 1);
        let low = Capacity::for_load(4, 20.0, gib / 4, 8 * gib, 1);
        let single = Capacity::for_load(1, 20.0, 6 * gib, 8 * gib, 1);
        for capacity in [busy, low, single] {
            assert!(!capacity.overlap);
            assert!(capacity.minimum_reviews > 0);
        }
        let queued = Capacity::for_load(4, 20.0, 6 * gib, 8 * gib, 3 * PAGE_SIZE);
        assert!(queued.minimum_reviews > free.minimum_reviews);
    }

    #[tokio::test]
    async fn dream_prefetch_and_review_make_progress_before_either_can_finish() {
        let page_ready = AtomicBool::new(false);
        let scan_started = tokio::sync::Notify::new();
        let review_started = tokio::sync::Notify::new();
        let page = async {
            scan_started.notify_one();
            review_started.notified().await;
            "page"
        };
        let review = async {
            scan_started.notified().await;
            assert!(!page_ready.load(Ordering::Acquire));
            review_started.notify_one();
            "review"
        };
        let output = tokio::time::timeout(Duration::from_secs(5), overlap(&page_ready, page, review)).await.unwrap();
        assert_eq!(output, ("page", "review"));
        assert!(page_ready.load(Ordering::Acquire));
    }

    #[test]
    fn dream_review_cooldown_is_independent_of_the_scan_cursor() {
        let store = TelemetryStore::in_memory();
        let mut record = new_dream_record("parallel".into(), "review_only".into());
        record.summary.review_wait = Some("retry_wait".into());
        record.summary.retry_at = Some((Utc::now() + ChronoDuration::minutes(2)).to_rfc3339());
        assert!(!review_available(&store, &mut record));
        assert_eq!(record.status, "running");
        record.summary.retry_at = Some((Utc::now() - ChronoDuration::minutes(2)).to_rfc3339());
        assert!(review_available(&store, &mut record));
        assert!(record.summary.retry_at.is_none() && record.summary.review_wait.is_none());
        record.summary.review_wait = Some("paused_provider".into());
        assert!(!review_available(&store, &mut record));
    }
}
