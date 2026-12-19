//! Admission state shared by schedulers, individual requests and the writer.
use super::{schema, TelemetryStore};
use crate::memory_dreaming::{DreamingConfig, DREAMING_CONFIG_KEY};
use crate::memory_refinement::RefinementAction;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use std::collections::{HashMap, HashSet};

pub(super) fn ensure_schema(conn: &Connection) -> Result<(), String> {
    schema::add_column_if_missing_in(conn, "memory_dream_jobs", "pause_requested", "INTEGER NOT NULL DEFAULT 0")?;
    schema::add_column_if_missing_in(conn, "memory_dream_jobs", "manual_slice", "INTEGER NOT NULL DEFAULT 0")?;
    conn.execute_batch("CREATE TABLE IF NOT EXISTS memory_dream_timelines (
        dream_id TEXT NOT NULL, topic TEXT NOT NULL,
        cluster_id INTEGER NOT NULL REFERENCES memory_dream_clusters(id) ON DELETE CASCADE,
        PRIMARY KEY(dream_id, topic)
    ) WITHOUT ROWID;").map_err(|e| e.to_string())
}

pub(super) fn remove_stored_excerpts(conn: &Connection) -> Result<(), String> {
    // v17 stored the same L0 excerpts in both projections. Keep the journal
    // format (including unknown legacy fields) and process one diary at a time.
    let ids = {
        let mut stmt = conn.prepare("SELECT id FROM memory_dream_work WHERE
            instr(view_json,'\"source_excerpt\"') OR instr(payload,'\"source_excerpt\"')").map_err(|e| e.to_string())?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0)).map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>,_>>().map_err(|e| e.to_string())?
    };
    for id in ids {
        for column in ["payload", "view_json"] {
            let raw: String = conn.query_row(&format!("SELECT {column} FROM memory_dream_work WHERE id=?1"), [&id], |r| r.get(0))
                .map_err(|e| e.to_string())?;
            let Ok(mut doc) = serde_json::from_str::<serde_json::Value>(&raw) else { continue };
            let view = if column == "payload" {
                let Some(view) = doc.get_mut("view") else { continue };
                view
            } else { &mut doc };
            let Some(actions) = view.get_mut("actions").and_then(|v| v.as_array_mut()) else { continue };
            let mut changed = false;
            for action in actions {
                if let Some(originals) = action.get_mut("originals").and_then(|v| v.as_array_mut()) {
                    for original in originals {
                        if let Some(excerpt) = original.get_mut("source_excerpt").filter(|v| !v.is_null()) {
                            *excerpt = serde_json::Value::Null;
                            changed = true;
                        }
                    }
                }
            }
            if changed {
                conn.execute(&format!("UPDATE memory_dream_work SET {column}=?2 WHERE id=?1"), params![id, doc.to_string()])
                    .map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(())
}

fn config_on(conn: &Connection) -> Result<DreamingConfig, String> {
    let raw: Option<String> = conn.query_row("SELECT value_json FROM app_settings WHERE setting_key=?1",
        [DREAMING_CONFIG_KEY], |r| r.get(0)).optional().map_err(|e| e.to_string())?;
    let Some(raw) = raw else { return Ok(DreamingConfig::default()) };
    let json: serde_json::Value = serde_json::from_str(&raw).map_err(|_| "梦境配置损坏，已停止自动修改")?;
    if !matches!(json.get("mode").and_then(|v| v.as_str()), Some("review_only" | "safe_auto" | "full_auto")) {
        return Err("无法确定梦境自治级别，已停止自动修改".into());
    }
    let config: DreamingConfig = serde_json::from_value(json).map_err(|_| "无法读取梦境配置，已停止自动修改")?;
    config.daily_budget.validate()?;
    Ok(config.normalized())
}

// A resumed in-flight review can run ahead of a timeline discovered later.
// The timeline row disappears only once its conflict is in the review journal.
fn awaiting_sources(conn: &Connection, work: &str) -> Result<bool, String> {
    conn.query_row("SELECT EXISTS(SELECT 1 FROM memory_dream_scans WHERE dream_id=?1 AND planned=0)
        OR EXISTS(SELECT 1 FROM memory_dream_timelines WHERE dream_id=?1)", [work], |r| r.get(0))
        .map_err(|e| e.to_string())
}

// Recheck the durable policy after the write lock is acquired. Even a stale
// worker that passed the preflight check cannot write across a policy change.
pub(super) fn authorize_write(conn: &Connection, work: &str, destructive: bool) -> Result<(), String> {
    let Some((mode, manual, paused)) = job_on(conn, work)? else {
        return Err("梦境任务已结束，未应用修改".into());
    };
    let cfg = config_on(conn)?;
    // A published proposal isn't permission to mutate sources while another
    // page can still add a conflict, even after a restart or a targeted retry.
    if awaiting_sources(conn, work)? { return Err("仍在核对相关记忆，暂不自动修改".into()); }
    if paused || cfg.mode != mode || mode == "review_only" || (destructive && mode != "full_auto")
        || (!manual && (!cfg.enabled || !crate::memory_dreaming::within_window_now(&cfg))) {
        return Err("梦境已暂停或策略已变更，未应用修改".into());
    }
    Ok(())
}

fn job_on(conn: &Connection, work: &str) -> Result<Option<(String,bool,bool)>, String> {
    conn.query_row("SELECT d.mode,j.manual_slice,j.pause_requested FROM memory_dream_jobs j
        JOIN memory_dream_runs d ON j.dream_id=d.id WHERE d.id=?1 AND d.status IN ('running','paused_user')",
        [work], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional().map_err(|e| e.to_string())
}

impl TelemetryStore {
    pub(crate) fn dream_awaiting_sources(&self, id: &str) -> Result<bool, String> {
        self.with_read_connection(|conn| awaiting_sources(conn, id))
    }

    pub(crate) fn dream_config(&self) -> Result<DreamingConfig, String> {
        self.with_read_connection(|conn| config_on(conn))
    }

    pub(crate) fn dream_request_policy(&self, id: &str) -> Result<(DreamingConfig,String,bool,bool), String> {
        self.with_read_connection(|conn| {
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            let (mode, manual, paused) = job_on(&tx, id)?.ok_or("梦境已结束")?;
            Ok((config_on(&tx)?, mode, manual, paused))
        })
    }

    pub(crate) fn dream_pause_requested(&self) -> Result<bool, String> {
        self.with_read_connection(|conn| conn.query_row("SELECT EXISTS(SELECT 1 FROM memory_dream_jobs WHERE pause_requested=1)",
            [], |r| r.get(0)).map_err(|e| e.to_string()))
    }

    pub(crate) fn dream_admit_slice(&self, id: &str, manual: bool) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let changed = conn.execute("UPDATE memory_dream_jobs SET manual_slice=?2,pause_requested=0
            WHERE dream_id=?1 AND (?2 OR pause_requested=0)", params![id, manual]).map_err(|e| e.to_string())?;
        if changed != 1 { return Err("梦境已暂停或结束，请刷新后重试".into()); }
        Ok(())
    }

    pub(crate) fn dream_request_pause(&self, expected: Option<&str>) -> Result<bool, String> {
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(|e| e.to_string())?;
        let changed = tx.execute("UPDATE memory_dream_jobs SET pause_requested=1 WHERE (?1 IS NULL OR dream_id=?1)",
            [expected]).map_err(|e| e.to_string())?;
        tx.execute("UPDATE memory_dream_runs SET status='paused_user',summary_json=json_set(summary_json,'$.pause_reason',?2)
            WHERE id IN (SELECT dream_id FROM memory_dream_jobs WHERE pause_requested=1 AND (?1 IS NULL OR dream_id=?1))",
            params![expected, crate::memory_dreaming::USER_PAUSE]).map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(changed > 0)
    }

    /// Hydrate only the IPC response. Deleted L0 bodies are never displayable
    /// from an old diary, and no excerpt goes back into either JSON projection.
    pub(crate) fn dream_display_excerpts(&self, actions: &mut [RefinementAction]) -> Result<(), String> {
        let keys: HashSet<_> = actions.iter().filter(|a| !a.id.starts_with("local:"))
            .flat_map(|a| a.originals.iter().map(|m| &m.source_event_key)).filter(|s| !s.is_empty()).collect();
        if keys.is_empty() { return Ok(()); }
        let ids = serde_json::to_string(&keys).map_err(|e| e.to_string())?;
        let excerpts = self.with_read_connection(|conn| {
            let mut stmt = conn.prepare("SELECT event_key,substr(conversation_text,1,1200) FROM agent_events
                WHERE event_key IN (SELECT value FROM json_each(?1)) AND conversation_state IN ('full','partial')
                  AND conversation_text IS NOT NULL").map_err(|e| e.to_string())?;
            let rows = stmt.query_map([ids], |r| Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?))).map_err(|e| e.to_string())?;
            rows.collect::<Result<HashMap<_,_>,_>>().map_err(|e| e.to_string())
        })?;
        for action in actions {
            for original in &mut action.originals {
                original.source_excerpt = excerpts.get(&original.source_event_key).cloned();
            }
        }
        Ok(())
    }
}
