use super::*;

#[tauri::command]
pub async fn memory_dreaming_failures(
    telemetry: tauri::State<'_, TelemetryStore>, dream_id: String, offset: usize, limit: usize,
) -> Result<DreamFailurePage, String> {
    let store = telemetry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || store.dream_failures(&dream_id, offset, limit))
        .await.map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn memory_dreaming_config_get(
    telemetry: tauri::State<'_, TelemetryStore>, defer_pending: Option<bool>,
) -> Result<DreamingStatusView, String> {
    let store = telemetry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || build_status_view(&store, !defer_pending.unwrap_or(false)))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn memory_dreaming_config_set(
    telemetry: tauri::State<'_, TelemetryStore>,
    config: DreamingConfig, defer_pending: Option<bool>,
) -> Result<DreamingStatusView, String> {
    let store = telemetry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        if !matches!(config.mode.as_str(), "review_only" | "safe_auto" | "full_auto") {
            return Err("无效的梦境自治级别".to_string());
        }
        let normalized = config.normalized();
        normalized.daily_budget.validate()?;
        store.app_setting_set(DREAMING_CONFIG_KEY, &normalized)?;
        // Clear any old failure backoff when the user explicitly updates settings.
        let mut state = read_state(&store);
        state.backoff_until = None;
        state.consecutive_failures = 0;
        save_state(&store, &state);
        build_status_view(&store, !defer_pending.unwrap_or(false))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn memory_dreaming_run_now(
    app: tauri::AppHandle,
    telemetry: tauri::State<'_, TelemetryStore>,
    retry: Option<DreamRetry>,
) -> Result<DreamRunRecord, String> {
    let store = telemetry.inner().clone();
    let prep_store = store.clone();
    let retry_cluster = retry.as_ref().map(|target| target.cluster_id);
    let (guard, cancel, config, record) = tauri::async_runtime::spawn_blocking(move || prepare_manual_slice(&prep_store, retry.as_ref()))
        .await.map_err(|error| error.to_string())??;
    let mut response = record.clone();
    response.status = "running".into();
    response.finished_at = None;
    tauri::async_runtime::spawn(async move {
        let _ = execute_dream_cycle(store, Some(app.clone()), config, true, record, cancel, retry_cluster).await;
        drop(guard);
        let _ = app.emit("memory-dreaming-updated", ());
    });
    Ok(response)
}

#[tauri::command]
pub async fn memory_dreaming_cancel(
    app: tauri::AppHandle, telemetry: tauri::State<'_, TelemetryStore>,
) -> Result<bool, String> {
    let store = telemetry.inner().clone();
    let paused = tauri::async_runtime::spawn_blocking(move || {
        let active = DREAMING_ACTIVE.lock().map_err(|_| "梦境任务锁不可用".to_string())?;
        // Persist before acknowledging, even during a model request or when
        // the worker belongs to another process. Only explicit admission clears it.
        let changed = store.dream_request_pause(active.as_ref().map(|(id, _)| id.as_str()))?;
        if let Some((_, flag)) = active.as_ref() { flag.store(true, Ordering::Release); }
        Ok::<_, String>(changed)
    }).await.map_err(|error| error.to_string())??;
    let _ = app.emit("memory-dreaming-updated", ());
    Ok(paused)
}

#[tauri::command]
pub async fn memory_dreaming_abandon(
    app: tauri::AppHandle, telemetry: tauri::State<'_, TelemetryStore>, dream_id: String,
) -> Result<bool, String> {
    let store = telemetry.inner().clone();
    let done = tauri::async_runtime::spawn_blocking(move || {
        let (_guard, _) = reserve_dream(&store, &dream_id)?;
        store.dream_job_abandon(&dream_id, &Utc::now().to_rfc3339())
    }).await.map_err(|error| error.to_string())??;
    let _ = app.emit("memory-dreaming-updated", ());
    Ok(done)
}

fn dream_work_id(store: &TelemetryStore, diary_id: &str) -> Result<String, String> {
    store.dream_run_get(diary_id)?.and_then(|record| record.refinement_run_id)
        .ok_or_else(|| "该梦境没有建议记录".into())
}

#[derive(Serialize)]
pub struct DreamReviewView {
    #[serde(flatten)]
    pub(super) review: memory_refinement::RefinementRun,
    decision: memory_refinement::DecisionReceipt,
    manual_action_ids: Vec<String>,
    rejected_action_ids: Vec<String>,
    replacement_action_ids: Vec<String>,
}

pub(super) fn dream_review_view(store: &TelemetryStore, id: &str, decision: memory_refinement::DecisionReceipt) -> Result<DreamReviewView, String> {
    let mut run = store.dream_work_progress(id)?;
    if store.dream_auto_decisions(id)? {
        run.view.actions.retain(|action| action.status != "pending");
    }
    store.dream_display_excerpts(&mut run.view.actions)?;
    let manual_action_ids = run.changes.into_iter().filter(|change| !change.automatic)
        .map(|change| change.action_id).collect();
    let (rejected_action_ids, replacement_action_ids) = store.dream_decision_ids(id)?;
    Ok(DreamReviewView { review: run.view, decision, manual_action_ids, rejected_action_ids, replacement_action_ids })
}

#[tauri::command]
pub async fn memory_dreaming_review_get(
    telemetry: tauri::State<'_, TelemetryStore>, dream_id: String,
) -> Result<DreamReviewView, String> {
    let store = telemetry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let id = dream_work_id(&store, &dream_id)?;
        dream_review_view(&store, &id, Default::default())
    }).await.map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn memory_dreaming_review_apply(
    app: tauri::AppHandle, telemetry: tauri::State<'_, TelemetryStore>, dream_id: String,
    selections: Vec<RefinementSelection>, replacement: Option<bool>,
) -> Result<DreamReviewView, String> {
    let store = telemetry.inner().clone();
    let view = tauri::async_runtime::spawn_blocking(move || {
        let id = dream_work_id(&store, &dream_id)?;
        let mut run = if replacement == Some(true) {
            if selections.len() != 1 { return Err("只能逐项确认替代".into()); }
            store.dream_confirm_replacement(&id, selections.into_iter().next().ok_or("缺少替代建议")?)?
        } else { store.dream_apply_reviewed(&id, selections)? };
        let decision = std::mem::take(&mut run.decision);
        if !decision.changed.is_empty() { memory_refinement::refresh_indexes(&store, run); }
        dream_review_view(&store, &id, decision)
    }).await.map_err(|error| error.to_string())??;
    let _ = app.emit("memory-dreaming-updated", ());
    if !view.decision.changed.is_empty() { let _ = app.emit("memory-vault-updated", ()); }
    Ok(view)
}

#[tauri::command]
pub async fn memory_dreaming_review_skip(
    app: tauri::AppHandle, telemetry: tauri::State<'_, TelemetryStore>, dream_id: String, action_ids: Vec<String>, remember: Option<bool>,
) -> Result<DreamReviewView, String> {
    let store = telemetry.inner().clone();
    let view = tauri::async_runtime::spawn_blocking(move || {
        let id = dream_work_id(&store, &dream_id)?;
        let run = if remember == Some(true) {
            if action_ids.len() != 1 { return Err("只能逐项拒绝后续建议".into()); }
            store.dream_reject(&id, action_ids.into_iter().next().ok_or("缺少拒绝的建议")?)?
        } else { store.dream_skip(&id, action_ids)? };
        dream_review_view(&store, &id, run.decision)
    }).await.map_err(|error| error.to_string())??;
    let _ = app.emit("memory-dreaming-updated", ());
    Ok(view)
}

#[tauri::command]
pub async fn memory_dreaming_reset_feedback(
    app: tauri::AppHandle, telemetry: tauri::State<'_, TelemetryStore>, expected_count: usize,
) -> Result<usize, String> {
    let store = telemetry.inner().clone();
    let count = tauri::async_runtime::spawn_blocking(move || {
        let (_guard, _) = reserve_dream(&store, "reset-feedback")?;
        store.dream_reset_feedback(expected_count)
    }).await.map_err(|e| e.to_string())??;
    let _ = app.emit("memory-dreaming-updated", ());
    Ok(count)
}

#[tauri::command]
pub async fn memory_dreaming_review_undo(
    app: tauri::AppHandle, telemetry: tauri::State<'_, TelemetryStore>, dream_id: String, action_id: String,
) -> Result<DreamReviewView, String> {
    let store = telemetry.inner().clone();
    let view = tauri::async_runtime::spawn_blocking(move || {
        let (_guard, _) = reserve_dream(&store, &dream_id)?;
        let id = dream_work_id(&store, &dream_id)?;
        let mut run = store.dream_undo_decision(&id, &action_id)?;
        let decision = std::mem::take(&mut run.decision);
        if !decision.changed.is_empty() { memory_refinement::refresh_indexes(&store, run); }
        dream_review_view(&store, &id, decision)
    }).await.map_err(|e| e.to_string())??;
    let _ = app.emit("memory-dreaming-updated", ());
    let _ = app.emit("memory-vault-updated", ());
    Ok(view)
}

#[tauri::command]
pub async fn memory_dreaming_scan_progress(
    telemetry: tauri::State<'_, TelemetryStore>, dream_id: String,
) -> Result<Option<crate::telemetry_store::dream_queue::DreamScanProgress>, String> {
    let store = telemetry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || store.dream_scan_progress(&dream_id))
        .await.map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn memory_dreaming_health(
    telemetry: tauri::State<'_, TelemetryStore>, dream_id: Option<String>, defer_pending: Option<bool>,
) -> Result<crate::telemetry_store::dream_health::DreamHealth, String> {
    let store = telemetry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        #[cfg(debug_assertions)]
        let _phase = crate::startup::phase("dreaming.results");
        if defer_pending.unwrap_or(false) { store.dream_health_snapshot(dream_id.as_deref(), false) }
        else { store.dream_health(dream_id.as_deref()) }
    }).await.map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn memory_dreaming_pending_count(
    telemetry: tauri::State<'_, TelemetryStore>,
) -> Result<usize, String> {
    let store = telemetry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        #[cfg(debug_assertions)]
        let _phase = crate::startup::phase("dreaming.pending_count");
        store.dream_unreviewed_l1_count()
    }).await.map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn memory_dreaming_history(
    telemetry: tauri::State<'_, TelemetryStore>,
    limit: Option<usize>, before: Option<String>,
) -> Result<Vec<DreamRunRecord>, String> {
    let store = telemetry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || store.dream_run_page(limit.unwrap_or(20), before.as_deref()))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn memory_dreaming_delete(
    app: tauri::AppHandle,
    telemetry: tauri::State<'_, TelemetryStore>,
    dream_id: String,
) -> Result<bool, String> {
    {
        let guard = DREAMING_ACTIVE
            .lock()
            .map_err(|_| "梦境任务锁不可用".to_string())?;
        if guard.as_ref().is_some_and(|(id, _)| id == &dream_id) {
            return Err("该次做梦仍在运行中，请先暂停后再删除记录".into());
        }
    }
    let store = telemetry.inner().clone();
    let deleted = tauri::async_runtime::spawn_blocking(move || {
        if store.dream_job_pending()?.is_some_and(|run| run.id == dream_id) {
            return Err("请先结束本轮，再删除简报".into());
        }
        store.dream_run_delete(&dream_id)
    })
        .await
        .map_err(|e| e.to_string())??;
    let _ = app.emit("memory-dreaming-updated", ());
    Ok(deleted)
}

#[tauri::command]
pub async fn memory_dreaming_clear(
    app: tauri::AppHandle,
    telemetry: tauri::State<'_, TelemetryStore>,
) -> Result<usize, String> {
    {
        let guard = DREAMING_ACTIVE
            .lock()
            .map_err(|_| "梦境任务锁不可用".to_string())?;
        if guard.is_some() {
            return Err("当前有做梦任务运行中，请先暂停后再清空历史".into());
        }
    }
    let store = telemetry.inner().clone();
    let deleted = tauri::async_runtime::spawn_blocking(move || store.dream_run_clear())
        .await
        .map_err(|e| e.to_string())??;
    let _ = app.emit("memory-dreaming-updated", ());
    Ok(deleted)
}

pub(super) fn dream_undo_status(summary: &DreamRunSummary) -> &'static str {
    match (summary.undo_restored_count, summary.reversible_count) {
        (0, _) => "undo_blocked",
        (_, 0) => "reverted",
        _ => "partially_reverted",
    }
}

#[derive(Serialize)]
pub struct DreamUndoResult {
    #[serde(flatten)]
    record: DreamRunRecord,
    restored_now: usize,
}

#[tauri::command]
pub async fn memory_dreaming_undo(
    app: tauri::AppHandle,
    telemetry: tauri::State<'_, TelemetryStore>,
    dream_id: String,
) -> Result<DreamUndoResult, String> {
    let store = telemetry.inner().clone();
    let updated = tauri::async_runtime::spawn_blocking(move || {
        let mut record = store
            .dream_run_get(&dream_id)?
            .ok_or("未找到该次梦境记录")?;
        if record.status == "reverted" {
            return Ok(DreamUndoResult { record, restored_now: 0 });
        }
        let (_guard, _) = reserve_dream(&store, &dream_id)?;
        if store.dream_job_pending()?.is_some_and(|run| run.id == dream_id) {
            return Err("请先结束本轮梦境再回退，避免恢复结果后继续写入".into());
        }
        let ref_id = record.refinement_run_id.clone().ok_or("该次梦境未产生可回退的记忆修改")?;
        let undone = store.refinement_undo_automatic(&ref_id)?;
        update_dream_action_counts(&mut record, &undone);
        record.status = dream_undo_status(&record.summary).into();
        let restored_now = undone.decision.changed.len();
        if restored_now > 0 { memory_refinement::refresh_indexes(&store, undone); }
        store.dream_run_save(&record)?;
        Ok::<DreamUndoResult, String>(DreamUndoResult { record, restored_now })
    })
    .await
    .map_err(|e| e.to_string())??;
    let _ = app.emit("memory-dreaming-updated", ());
    if updated.restored_now > 0 { let _ = app.emit("memory-vault-updated", ()); }
    Ok(updated)
}
