//! Full-auto decisions run after screening, pending ordinary writes and all
//! timeline groups. Each verdict is committed before asking about the next.
use super::*;
use crate::memory_refinement::{dream_local::event_at, ReviewFailure};

/// The model may ratify a single unambiguous, later source, not invent a
/// replacement or combine unrelated scopes. Time alone never authorizes it.
pub(crate) fn replacement_basis(action: &RefinementAction) -> Option<&RefinementMemory> {
    if action.kind != "conflict" || action.status != "pending" || action.originals.len() < 2 { return None; }
    let first = &action.originals[0];
    let labels = |item: &RefinementMemory| item.domains.iter()
        .filter(|d| !d.is_empty() && *d != "unclassified").cloned().collect::<HashSet<_>>();
    let scope = labels(first);
    if scope.is_empty() { return None; }
    let mut ids = HashSet::new();
    // Local timelines can be arbitrarily long. Never truncate a group and
    // ask for authority over omitted versions or send an unbounded request.
    let mut remaining = MAX_CLUSTER_CANDIDATES * 8000;
    let mut newest = first;
    let mut latest = event_at(first)?;
    let mut tied = false;
    for item in &action.originals {
        let length = item.memory.chars().count();
        if item.id.is_empty() || !ids.insert(&item.id) || labels(item) != scope
            || item.memory_type != first.memory_type || item.durability != first.durability
            || item.memory.trim().is_empty() || length > 8000 { return None; }
        remaining = remaining.checked_sub(length)?;
        let at = event_at(item)?;
        if at > latest {
            newest = item;
            latest = at;
            tied = false;
        } else if at == latest && item.id != newest.id {
            tied = true;
        }
    }
    (!tied).then_some(newest)
}

pub(super) async fn finish(
    store: &TelemetryStore, app: &Option<tauri::AppHandle>, config: &DreamingConfig, manual: bool,
    record: &mut DreamRunRecord, cancel: &Arc<AtomicBool>, single_retry: bool,
) -> Result<(), String> {
    let id = record.refinement_run_id.clone().ok_or("缺少梦境审阅记录")?;
    let reader = store.clone();
    let work = id.clone();
    let pending = tauri::async_runtime::spawn_blocking(move || {
        let run = reader.dream_work_progress(&work)?;
        Ok::<_, String>(run.view.actions.into_iter().filter(|a| a.status == "pending" && a.kind == "conflict")
            .collect::<Vec<_>>())
    }).await.map_err(|e| e.to_string())??;
    if pending.is_empty() { return Ok(()); }
    if single_retry {
        // Never use a targeted retry as permission to send unrelated groups.
        set_dream_outcome(record, Some("single_done"));
        return Ok(());
    }
    record.status = "running".into();
    for action in pending {
        let Some(newest) = replacement_basis(&action) else { continue };
        if let Err(reason) = phase_policy(store, config, manual, cancel) {
            set_dream_outcome(record, Some(reason));
            return Ok(());
        }
        if !store.dream_conflict_current(&id, &action)? { continue; }
        let Some(provider) = review_provider(store, record, manual).await? else { return Ok(()) };
        let current = match phase_policy(store, config, manual, cancel) {
            Ok(current) => current,
            Err(reason) => { set_dream_outcome(record, Some(reason)); return Ok(()); }
        };
        let Some(limits) = review_limits(&current, manual) else {
            set_dream_outcome(record, Some("quiet_hours"));
            return Ok(());
        };
        let (result, calls) = memory_refinement::judge_dream_conflict(store, &id, &provider,
            &action.originals, newest, cancel, limits).await;
        record.llm_calls = record.llm_calls.saturating_add(calls);
        let basis = match result {
            Ok(basis) => {
                review_recovered(store, &provider.id, record)?;
                basis
            }
            Err(ReviewFailure::Daily(pause)) => { pause_for_daily_budget(record, pause); return Ok(()); }
            Err(ReviewFailure::Transient { retry_after_seconds, .. }) => {
                defer_review(store, &provider.id, record, retry_after_seconds)?;
                return Ok(());
            }
            Err(ReviewFailure::Cancelled) => { set_dream_outcome(record, Some("cancelled")); return Ok(()); }
            Err(ReviewFailure::Yield(reason)) => { set_dream_outcome(record, Some(reason)); return Ok(()); }
            Err(ReviewFailure::Other(error)) => return Err(error),
            Err(ReviewFailure::InputRejected | ReviewFailure::Length | ReviewFailure::Format(_)
                | ReviewFailure::Budget) => {
                if calls > 0 { review_recovered(store, &provider.id, record)?; }
                None
            },
        };
        if let Err(reason) = phase_policy(store, config, manual, cancel) {
            set_dream_outcome(record, Some(reason));
            return Ok(());
        }
        let writer = store.clone();
        let work = id.clone();
        tauri::async_runtime::spawn_blocking(move || writer.dream_auto_conflict(&work, action.id, basis))
            .await.map_err(|e| e.to_string())??;
        if let Some(handle) = app { let _ = handle.emit("memory-dreaming-updated", ()); }
    }
    set_dream_outcome(record, None);
    Ok(())
}
