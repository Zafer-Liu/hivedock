//! Durable SQLite queue, write-policy settings, rate-limit queries, and
//! transactional user/MCP memory write helpers.

use super::*;
use serde::Deserialize;

pub(super) fn table_present(conn: &Connection) -> Result<bool, String> {
    let count: i64 = conn
        .prepare_cached(
            "SELECT COUNT(*) FROM main.sqlite_schema
             WHERE type = 'table' AND name = 'mcp_memory_write_queue'",
        )
        .and_then(|mut stmt| stmt.query_row([], |row| row.get(0)))
        .map_err(|error| error.to_string())?;
    Ok(count == 1)
}

pub(super) fn initialize(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS mcp_memory_write_queue (
            id TEXT PRIMARY KEY,
            action TEXT NOT NULL CHECK(action IN ('save', 'forget')),
            status TEXT NOT NULL CHECK(status IN ('pending', 'approved', 'rejected')),
            client_name TEXT NOT NULL,
            target_memory_id TEXT,
            scope TEXT NOT NULL,
            memory_type TEXT NOT NULL,
            content TEXT NOT NULL,
            domains_json TEXT NOT NULL DEFAULT '[]',
            pinned INTEGER NOT NULL DEFAULT 0,
            event_time TEXT,
            reason TEXT,
            created_at TEXT NOT NULL,
            resolved_at TEXT
        );
        CREATE INDEX IF NOT EXISTS idx_mcp_write_queue_status_created
            ON mcp_memory_write_queue(status, created_at DESC);",
    )
    .map_err(|error| error.to_string())
}

pub(crate) const WRITE_POLICY_SETTING: &str = "mcp_memory_write_policy";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct McpWriteQueueItem {
    pub id: String,
    pub action: String,
    pub status: String,
    pub client_name: String,
    pub target_memory_id: Option<String>,
    pub scope: String,
    pub memory_type: String,
    pub content: String,
    pub domains: Vec<String>,
    pub pinned: bool,
    pub event_time: Option<String>,
    pub reason: Option<String>,
    pub created_at: String,
    pub resolved_at: Option<String>,
}

fn normalize_policy(raw: Option<&str>) -> String {
    match raw.unwrap_or("direct").trim().to_ascii_lowercase().as_str() {
        "review" => "review".to_string(),
        "disabled" => "disabled".to_string(),
        _ => "direct".to_string(),
    }
}

impl TelemetryStore {
    pub fn mcp_memory_write_policy(&self) -> String {
        let saved: Option<String> = self.app_setting_get_readonly(WRITE_POLICY_SETTING);
        normalize_policy(saved.as_deref())
    }

    pub fn set_mcp_memory_write_policy(&self, policy: &str) -> Result<String, String> {
        let normalized = match policy.trim().to_ascii_lowercase().as_str() {
            "direct" => "direct",
            "review" => "review",
            "disabled" => "disabled",
            other => {
                return Err(format!(
                    "无效的 MCP 写入策略：{other}（可选：direct / review / disabled）"
                ))
            }
        };
        self.app_setting_set(WRITE_POLICY_SETTING, &normalized)?;
        Ok(normalized.to_string())
    }

    /// Count successful MCP write/forget calls over the last 60s and 24h for
    /// cross-process rate limiting (stdio MCP + HTTP bridge + desktop).
    pub fn mcp_recent_write_counts(&self) -> Result<(i64, i64), String> {
        let now = chrono::Utc::now();
        let min_ago = (now - chrono::Duration::seconds(60)).to_rfc3339();
        let day_ago = (now - chrono::Duration::hours(24)).to_rfc3339();
        self.with_read_connection(|conn| {
            let per_min: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM mcp_access_logs
                     WHERE tool_name IN ('save_memory', 'save_user_memory', 'forget_memory')
                       AND success = 1
                       AND occurred_at >= ?1",
                    [&min_ago],
                    |row| row.get(0),
                )
                .unwrap_or(0);
            let per_day: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM mcp_access_logs
                     WHERE tool_name IN ('save_memory', 'save_user_memory', 'forget_memory')
                       AND success = 1
                       AND occurred_at >= ?1",
                    [&day_ago],
                    |row| row.get(0),
                )
                .unwrap_or(0);
            Ok((per_min, per_day))
        })
    }

    pub fn enqueue_mcp_write(&self, item: &McpWriteQueueItem) -> Result<(), String> {
        let domains_json = serde_json::to_string(&item.domains).map_err(|e| e.to_string())?;
        let conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        conn.execute(
            "INSERT INTO mcp_memory_write_queue
             (id, action, status, client_name, target_memory_id, scope, memory_type, content,
              domains_json, pinned, event_time, reason, created_at, resolved_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                item.id,
                item.action,
                item.status,
                item.client_name,
                item.target_memory_id,
                item.scope,
                item.memory_type,
                item.content,
                domains_json,
                i64::from(item.pinned),
                item.event_time,
                item.reason,
                item.created_at,
                item.resolved_at,
            ],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn list_mcp_write_queue(
        &self,
        status_filter: Option<&str>,
    ) -> Result<Vec<McpWriteQueueItem>, String> {
        self.with_read_connection(|conn| {
            let sql = if status_filter.is_some() {
                "SELECT id, action, status, client_name, target_memory_id, scope, memory_type,
                        content, domains_json, pinned, event_time, reason, created_at, resolved_at
                 FROM mcp_memory_write_queue
                 WHERE status = ?1
                 ORDER BY created_at DESC
                 LIMIT 100"
            } else {
                "SELECT id, action, status, client_name, target_memory_id, scope, memory_type,
                        content, domains_json, pinned, event_time, reason, created_at, resolved_at
                 FROM mcp_memory_write_queue
                 ORDER BY created_at DESC
                 LIMIT 100"
            };
            let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
            let map_row = |row: &rusqlite::Row<'_>| {
                let domains_json: String = row.get(8)?;
                Ok(McpWriteQueueItem {
                    id: row.get(0)?,
                    action: row.get(1)?,
                    status: row.get(2)?,
                    client_name: row.get(3)?,
                    target_memory_id: row.get(4)?,
                    scope: row.get(5)?,
                    memory_type: row.get(6)?,
                    content: row.get(7)?,
                    domains: serde_json::from_str(&domains_json).unwrap_or_default(),
                    pinned: row.get::<_, i64>(9)? != 0,
                    event_time: row.get(10)?,
                    reason: row.get(11)?,
                    created_at: row.get(12)?,
                    resolved_at: row.get(13)?,
                })
            };
            let rows = if let Some(filter) = status_filter {
                stmt.query_map([filter], map_row)
                    .map_err(|e| e.to_string())?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| e.to_string())?
            } else {
                stmt.query_map([], map_row)
                    .map_err(|e| e.to_string())?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| e.to_string())?
            };
            Ok(rows)
        })
    }

    pub fn get_mcp_write_queue_item(&self, id: &str) -> Result<Option<McpWriteQueueItem>, String> {
        self.with_read_connection(|conn| {
            conn.query_row(
                "SELECT id, action, status, client_name, target_memory_id, scope, memory_type,
                        content, domains_json, pinned, event_time, reason, created_at, resolved_at
                 FROM mcp_memory_write_queue
                 WHERE id = ?1",
                [id],
                |row| {
                    let domains_json: String = row.get(8)?;
                    Ok(McpWriteQueueItem {
                        id: row.get(0)?,
                        action: row.get(1)?,
                        status: row.get(2)?,
                        client_name: row.get(3)?,
                        target_memory_id: row.get(4)?,
                        scope: row.get(5)?,
                        memory_type: row.get(6)?,
                        content: row.get(7)?,
                        domains: serde_json::from_str(&domains_json).unwrap_or_default(),
                        pinned: row.get::<_, i64>(9)? != 0,
                        event_time: row.get(10)?,
                        reason: row.get(11)?,
                        created_at: row.get(12)?,
                        resolved_at: row.get(13)?,
                    })
                },
            )
            .optional()
            .map_err(|e| e.to_string())
        })
    }

    pub fn mark_mcp_write_queue_resolved(&self, id: &str, status: &str) -> Result<bool, String> {
        let now = chrono::Utc::now().to_rfc3339();
        let conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        let changed = conn
            .execute(
                "UPDATE mcp_memory_write_queue
                 SET status = ?2, resolved_at = ?3
                 WHERE id = ?1 AND status = 'pending'",
                params![id, status, now],
            )
            .map_err(|e| e.to_string())?;
        Ok(changed > 0)
    }

    pub fn find_l1_memory_by_id(
        &self,
        id: &str,
    ) -> Result<Option<(LocalMemorySnapshot, Vec<String>, bool)>, String> {
        self.with_read_connection(|conn| {
            let item = conn
                .query_row(
                    "SELECT id, source_event_key, ordinal, memory, memory_type, durability,
                            source, session_id, user_defined, event_time, created_at, updated_at
                     FROM local_memory_items
                     WHERE id = ?1",
                    [id],
                    |row| {
                        Ok(LocalMemorySnapshot {
                            id: row.get(0)?,
                            source_event_key: row.get(1)?,
                            ordinal: row.get(2)?,
                            memory: row.get(3)?,
                            memory_type: row.get(4)?,
                            durability: row.get(5)?,
                            source: row.get(6)?,
                            session_id: row.get(7)?,
                            user_defined: row.get::<_, i64>(8)? != 0,
                            event_time: row.get(9)?,
                            created_at: row.get(10)?,
                            updated_at: row.get(11)?,
                        })
                    },
                )
                .optional()
                .map_err(|e| e.to_string())?;
            let Some(item) = item else {
                return Ok(None);
            };
            let mut stmt = conn
                .prepare("SELECT DISTINCT domain_id FROM local_memory_domains WHERE memory_id = ?1 ORDER BY domain_id")
                .map_err(|e| e.to_string())?;
            let domains = stmt
                .query_map([id], |row| row.get::<_, String>(0))
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            let pinned: bool = conn
                .query_row(
                    "SELECT pinned FROM memory_importance WHERE memory_id = ?1",
                    [id],
                    |row| Ok(row.get::<_, i64>(0)? != 0),
                )
                .optional()
                .map_err(|e| e.to_string())?
                .unwrap_or(false);
            Ok(Some((item, domains, pinned)))
        })
    }

    pub fn insert_mcp_user_memory(
        &self,
        id: &str,
        content: &str,
        memory_type: &str,
        scope: &str,
        source: &str,
        event_time: &str,
        domains: &[String],
        domain_source: &str,
        pinned: bool,
    ) -> Result<LocalMemory, String> {
        let now = chrono::Utc::now().to_rfc3339();
        let source_event_key = format!("user-defined:{id}");
        let session_id = format!("user-defined:{scope}");
        let domain_source = if domain_source == "manual" { "manual" } else { "auto" };
        {
            let mut conn = self
                .conn
                .lock()
                .map_err(|_| "telemetry store lock poisoned".to_string())?;
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            tx.execute(
                "INSERT INTO local_memory_items
                 (id, source_event_key, ordinal, memory, memory_type, durability, source,
                  session_id, user_defined, event_time, created_at, updated_at)
                 VALUES (?1, ?2, 0, ?3, ?4, 'long_term', ?5, ?6, 1, ?7, ?8, ?8)",
                params![id, source_event_key, content, memory_type, source, session_id, event_time, now],
            )
            .map_err(|e| e.to_string())?;
            for dom in domains {
                tx.execute(
                    "INSERT OR REPLACE INTO local_memory_domains
                     (memory_id, domain_id, weight, source, created_at, updated_at)
                     VALUES (?1, ?2, 1.0, ?4, ?3, ?3)",
                    params![id, dom, now, domain_source],
                )
                .map_err(|e| e.to_string())?;
            }
            if pinned {
                tx.execute(
                    "INSERT INTO memory_importance
                     (memory_id, score, supporting_sessions, supporting_agents, duplicate_count,
                      recall_count, pinned, updated_at, pinned_updated_at)
                     VALUES (?1, 0, 0, 0, 0, 0, 1, ?2, ?2)
                     ON CONFLICT(memory_id) DO UPDATE SET pinned = 1, updated_at = ?2, pinned_updated_at = ?2",
                    params![id, now],
                )
                .map_err(|e| e.to_string())?;
            }
            tx.commit().map_err(|e| e.to_string())?;
        }
        Ok(LocalMemory {
            id: id.to_string(),
            memory: content.to_string(),
            memory_type: memory_type.to_string(),
            durability: "long_term".to_string(),
            user_defined: true,
            last_update_at: now,
            event_time: Some(event_time.to_string()),
            score: None,
        })
    }

    pub fn touch_mcp_user_memory(&self, id: &str, pinned: Option<bool>) -> Result<(), String> {
        let now = chrono::Utc::now().to_rfc3339();
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        tx.execute(
            "UPDATE local_memory_items SET updated_at = ?2 WHERE id = ?1",
            params![id, now],
        )
        .map_err(|e| e.to_string())?;
        if let Some(flag) = pinned {
            tx.execute(
                "INSERT INTO memory_importance
                 (memory_id, score, supporting_sessions, supporting_agents, duplicate_count,
                  recall_count, pinned, updated_at, pinned_updated_at)
                 VALUES (?1, 0, 0, 0, 0, 0, ?2, ?3, ?3)
                 ON CONFLICT(memory_id) DO UPDATE SET pinned = ?2, updated_at = ?3, pinned_updated_at = ?3",
                params![id, i64::from(flag), now],
            )
            .map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())
    }

    pub fn update_mcp_user_memory(
        &self,
        id: &str,
        content: &str,
        memory_type: &str,
        event_time: Option<&str>,
        domains: Option<&[String]>,
        pinned: Option<bool>,
    ) -> Result<LocalMemory, String> {
        if is_plaza_memory_id(id) {
            return Err("广场获取的记忆不支持通过 MCP 覆盖修改".into());
        }
        let now = chrono::Utc::now().to_rfc3339();
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        let existing: Option<(i64, Option<String>)> = tx
            .query_row(
                "SELECT user_defined, event_time FROM local_memory_items WHERE id = ?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let Some((user_defined, prev_event_time)) = existing else {
            return Err("未找到要更新的记忆 ID".into());
        };
        if user_defined != 1 {
            return Err("replaces_id 仅允许更新用户/MCP 自定义记忆，不能覆盖自动提取账本".into());
        }
        let next_event_time = event_time.map(str::to_string).or(prev_event_time);
        tx.execute(
            "UPDATE local_memory_items
             SET memory = ?2, memory_type = ?3, event_time = ?4, updated_at = ?5
             WHERE id = ?1",
            params![id, content, memory_type, next_event_time, now],
        )
        .map_err(|e| e.to_string())?;
        if let Some(doms) = domains {
            // Explicit manual assignment replaces any prior auto/backfill tags.
            tx.execute(
                "DELETE FROM local_memory_domains WHERE memory_id = ?1",
                [id],
            )
            .map_err(|e| e.to_string())?;
            for dom in doms {
                tx.execute(
                    "INSERT OR REPLACE INTO local_memory_domains
                     (memory_id, domain_id, weight, source, created_at, updated_at)
                     VALUES (?1, ?2, 1.0, 'manual', ?3, ?3)",
                    params![id, dom, now],
                )
                .map_err(|e| e.to_string())?;
            }
        }
        if let Some(flag) = pinned {
            tx.execute(
                "INSERT INTO memory_importance
                 (memory_id, score, supporting_sessions, supporting_agents, duplicate_count,
                  recall_count, pinned, updated_at, pinned_updated_at)
                 VALUES (?1, 0, 0, 0, 0, 0, ?2, ?3, ?3)
                 ON CONFLICT(memory_id) DO UPDATE SET pinned = ?2, updated_at = ?3, pinned_updated_at = ?3",
                params![id, i64::from(flag), now],
            )
            .map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())?;
        Ok(LocalMemory {
            id: id.to_string(),
            memory: content.to_string(),
            memory_type: memory_type.to_string(),
            durability: "long_term".to_string(),
            user_defined: true,
            last_update_at: now,
            event_time: next_event_time,
            score: None,
        })
    }
}
