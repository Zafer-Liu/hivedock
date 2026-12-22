//! MCP access logging, live stdio/DSH observation tracking, failure queries, and dashboard stats.

use super::*;

impl TelemetryStore {
    /// Record an active Hook response after its HTTP write succeeds.
    pub fn try_record_hook_injection(
        &self,
        client_name: &str,
        event: &str,
        summary: &str,
        detail: Option<&str>,
    ) -> Result<(), String> {
        if !matches!(event, "prompt_inject" | "session_start_inject") {
            return Err("invalid Hook injection event".into());
        }
        self.record_memory_activity(client_name, event, summary, detail, true)
    }

    /// Record passive native MCP activity in the MCP ledger domain.
    pub fn try_record_mcp_access(
        &self,
        client_name: &str,
        tool_name: &str,
        summary: &str,
        detail: Option<&str>,
        success: bool,
    ) -> Result<(), String> {
        if matches!(tool_name, "prompt_inject" | "session_start_inject") {
            return Err("Hook injection is not an MCP tool call".into());
        }
        self.record_memory_activity(client_name, tool_name, summary, detail, success)
    }

    fn record_memory_activity(
        &self,
        client_name: &str,
        tool_name: &str,
        summary: &str,
        detail: Option<&str>,
        success: bool,
    ) -> Result<(), String> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        conn.busy_timeout(std::time::Duration::from_millis(50))
            .map_err(|e| e.to_string())?;
        let occurred_at = chrono::Utc::now().to_rfc3339();
        let result = (|| {
            conn.execute(
                "INSERT INTO mcp_access_logs (occurred_at, client_name, tool_name, summary, detail, success) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![occurred_at, truncate_chars(client_name, 80), truncate_chars(tool_name, 80), truncate_chars(summary, 240), detail.map(|text| truncate_chars(text, 65_536)), success as i64],
            ).map_err(|e| e.to_string())?;
            let access_log_id = conn.last_insert_rowid();
            if let Some(detail) = detail {
                conn.execute(
                    "UPDATE activity_ledger SET payload_chars = ?1 WHERE access_log_id = ?2",
                    params![detail.chars().count() as i64, access_log_id],
                ).map_err(|e| e.to_string())?;
            }
            Ok(())
        })();
        let _ = conn.busy_timeout(std::time::Duration::from_secs(5));
        result
    }

    pub fn mcp_access_logs(&self, limit: u32) -> Result<Vec<McpAccessLog>, String> {
        self.memory_activity_logs(limit, None)
    }

    /// `kind` selects one stream with its own window: `hook` (Hook injections
    /// that actually delivered content) or `mcp` (shared-memory MCP tool
    /// calls). Per-turn Hooks fire on every prompt and mostly report an
    /// unchanged profile; sharing one window let them push every MCP call out.
    pub fn memory_activity_logs(&self, limit: u32, kind: Option<&str>) -> Result<Vec<McpAccessLog>, String> {
        const HOOK: &str = "ledger.domain = 'hook' AND access.id IS NOT NULL";
        const MCP: &str = "(ledger.domain = 'mcp'
                            AND ledger.server_name = 'agent-manager-memory'
                            AND ledger.event_kind = 'mcp_tool_call')";
        let filter = match kind {
            // detail_present survives archiving, unlike the hot detail column.
            Some("hook") => format!("{HOOK} AND ledger.detail_present != 0"),
            Some("mcp") => MCP.to_string(),
            None => format!("{HOOK} OR {MCP}"),
            Some(other) => return Err(format!("unknown activity log kind: {other}")),
        };
        self.with_read_connection(|conn| {
            let mut statement = conn
                .prepare(&format!(
                    "SELECT ledger.id, ledger.occurred_at, COALESCE(ledger.client_name, ledger.session_id, ''),
                            ledger.tool_name, COALESCE(access.summary, ledger.error_reason, ledger.status),
                            access.detail, ledger.status = 'success', ledger.access_log_id
                     FROM activity_ledger ledger
                     LEFT JOIN mcp_access_logs access ON access.id = ledger.access_log_id
                     WHERE {filter}
                     ORDER BY ledger.id DESC LIMIT ?1",
                ))
                .map_err(|e| e.to_string())?;
            let raw_rows: Vec<(McpAccessLog, Option<i64>)> = statement
                .query_map([limit.min(100)], |row| {
                    Ok((
                        McpAccessLog {
                            id: row.get(0)?,
                            occurred_at: row.get(1)?,
                            client_name: row.get(2)?,
                            tool_name: row.get(3)?,
                            summary: row.get(4)?,
                            detail: row.get(5)?,
                            success: row.get::<_, i64>(6)? != 0,
                        },
                        row.get::<_, Option<i64>>(7)?,
                    ))
                })
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            let archive_table_exists: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='history_archive_refs')",
                    [],
                    |row| row.get(0),
                )
                .unwrap_or(false);
            let mut logs = Vec::with_capacity(raw_rows.len());
            for (mut log, access_log_id) in raw_rows {
                if log.detail.is_none() && archive_table_exists {
                    if let Some(access_id) = access_log_id {
                        log.detail = history_archive::resolve_hot_or_archived(
                            conn,
                            "mcp_access_logs",
                            &access_id.to_string(),
                            "detail",
                            None,
                        )?;
                    }
                }
                logs.push(log);
            }
            Ok(logs)
        })
    }

    /// Return the newest shared-memory MCP handshake and tool-call evidence per
    /// client. This deliberately reports historical activity, not live status.
    pub fn mcp_access_activity(&self) -> Result<Vec<MemoryMcpActivity>, String> {
        self.with_read_connection(|conn| {
            let mut statement = conn.prepare(
                "SELECT client_name,
                        MAX(CASE WHEN event_kind = 'mcp_initialize' THEN occurred_at END),
                        MAX(CASE WHEN event_kind = 'mcp_tool_call' THEN occurred_at END)
                 FROM activity_ledger
                 WHERE domain = 'mcp' AND origin = 'memory_mcp'
                   AND status = 'success' AND client_name IS NOT NULL
                 GROUP BY client_name"
            ).map_err(|e| e.to_string())?;
            let rows = statement.query_map([], |row| Ok(MemoryMcpActivity {
                client_name: row.get(0)?,
                last_initialize_at: row.get(1)?,
                last_tool_call_at: row.get(2)?,
            })).map_err(|e| e.to_string())?;
            rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
        })
    }

    /// Record a relay request without persisting the request key, arguments or payload.
    pub fn record_proxy_call(&self, key: &str, server: &str, tool: &str) -> Result<(), String> {
        let (observation_key, session_id) = proxy_call_identity(key)?;
        let server = sanitized_mcp_identifier(server);
        let tool = sanitized_mcp_identifier(tool);
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?
            .execute(
                "INSERT OR IGNORE INTO mcp_call_observations
                 (observation_key, source, origin, session_id, occurred_at, server_name, tool_name, status, result_observed)
                 VALUES (?1, 'stdio_proxy', 'stdio_proxy', ?2, ?3, ?4, ?5, 'pending', 0)",
                params![observation_key, session_id, now, server, tool],
            ).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn record_proxy_system_failure(
        &self,
        connection_id: &str,
        server: Option<&str>,
        phase: &str,
        category: &str,
        kind: &str,
        reason: &str,
    ) -> Result<(), String> {
        if !matches!(phase, "control" | "assignment" | "startup" | "spawn" | "pipe" | "transport" | "wait" | "child")
            || !matches!(category, "relay_control" | "relay_assignment" | "relay_startup" | "relay_spawn" | "relay_transport" | "relay_child_exit")
            || !matches!(kind, "control_invalid" | "assignment_unavailable" | "telemetry_unavailable" | "command_invalid" | "handshake_failed" | "spawn_failed" | "pipe_unavailable" | "pump_failed" | "wait_failed" | "child_exit" | "transport_closed")
        {
            return Err("invalid relay failure metadata".into());
        }
        let server = server.unwrap_or("unknown");
        let server = sanitized_mcp_identifier(server);
        let connection_hash = hex(&Sha256::digest(connection_id.as_bytes()));
        let observation_key = format!("relay:{connection_hash}:{}", chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default());
        let session_id = format!("relay:{connection_hash}");
        let reason = truncate_chars(reason, 160);
        let occurred_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?
            .execute(
                "INSERT OR IGNORE INTO mcp_call_observations
                 (observation_key, source, origin, session_id, occurred_at, server_name, tool_name, status, error_category, result_observed, error_phase, failure_kind, error_reason)
                 VALUES (?1, 'stdio_proxy', 'stdio_relay', ?2, ?3, ?4, '__relay__', 'failed', ?5, 0, ?6, ?7, ?8)",
                params![observation_key, session_id, occurred_at, server, category, phase, kind, reason],
            ).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn finish_proxy_call_with_reason(
        &self,
        key: &str,
        status: &str,
        category: Option<&str>,
        phase: Option<&str>,
        kind: Option<&str>,
        code: Option<i64>,
        reason: Option<&str>,
    ) -> Result<(), String> {
        let (observation_key, _) = proxy_call_identity(key)?;
        if !matches!(status, "success" | "failed") {
            return Err("invalid proxy call status".into());
        }
        let category = match (status, category) {
            ("success", _) | (_, None) => None,
            (_, Some(value @ ("protocol_error" | "mcp_error" | "disconnect"))) => Some(value),
            _ => return Err("invalid proxy error category".into()),
        };
        if !matches!(phase, None | Some("request" | "response" | "transport")) {
            return Err("invalid proxy error phase".into());
        }
        if !matches!(kind, None | Some("parse_error" | "rpc_error" | "tool_error" | "transport_closed" | "unknown")) {
            return Err("invalid proxy failure kind".into());
        }
        let result_observed = !matches!(category, Some("disconnect" | "protocol_error"));
        self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?
            .execute(
                "UPDATE mcp_call_observations SET status = ?2, error_category = ?3, result_observed = ?4,
                    error_phase = ?5, failure_kind = ?6, error_code = ?7, error_reason = ?8
                 WHERE observation_key = ?1 AND source = 'stdio_proxy' AND status = 'pending'",
                params![observation_key, status, category, result_observed as i64, phase, kind, code, reason.map(|value| truncate_chars(value, 160))],
            ).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn finish_proxy_call(
        &self,
        key: &str,
        status: &str,
        category: Option<&str>,
        phase: Option<&str>,
        kind: Option<&str>,
        code: Option<i64>,
    ) -> Result<(), String> {
        self.finish_proxy_call_with_reason(key, status, category, phase, kind, code, None)
    }

    /// Record the start of a DSH plugin-observed MCP call. The cordis plugin
    /// reports only the server-qualified tool name; arguments and payloads
    /// never reach this store.
    pub fn record_dsh_plugin_call(
        &self,
        observation_key: &str,
        session_id: &str,
        occurred_at: &str,
        server: &str,
        tool: &str,
    ) -> Result<(), String> {
        self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?
            .execute(
                "INSERT OR IGNORE INTO mcp_call_observations
                 (observation_key, source, origin, session_id, occurred_at, server_name, tool_name, status, result_observed)
                 VALUES (?1, 'dsh', 'dsh_plugin', ?2, ?3, ?4, ?5, 'pending', 0)",
                params![observation_key, session_id, occurred_at, server, tool],
            ).map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Complete a DSH plugin-observed call. A missing pending row means the
    /// start report was lost (plugin loaded mid-call, dropped POST), so the
    /// completed observation is inserted directly instead of being dropped.
    pub fn finish_dsh_plugin_call(
        &self,
        observation_key: &str,
        session_id: &str,
        occurred_at: &str,
        server: &str,
        tool: &str,
        status: &str,
        category: Option<&str>,
        phase: Option<&str>,
        kind: Option<&str>,
        code: Option<i64>,
        reason: Option<&str>,
    ) -> Result<(), String> {
        if !matches!(status, "success" | "failed") {
            return Err("invalid dsh observation status".into());
        }
        if !matches!(category, None | Some("tool_error" | "mcp_error" | "protocol_error" | "disconnect" | "timeout" | "unknown_error")) {
            return Err("invalid dsh observation category".into());
        }
        if !matches!(phase, None | Some("request" | "response" | "transport")) {
            return Err("invalid dsh observation phase".into());
        }
        if !matches!(kind, None | Some("parse_error" | "rpc_error" | "tool_error" | "transport_closed" | "unknown")) {
            return Err("invalid dsh observation failure kind".into());
        }
        let result_observed = !matches!(category, Some("disconnect" | "protocol_error" | "timeout"));
        let reason = reason.map(|value| truncate_chars(value, 160));
        let conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let changed = conn.execute(
            "UPDATE mcp_call_observations SET status = ?2, error_category = ?3, result_observed = ?4,
                error_phase = ?5, failure_kind = ?6, error_code = ?7, error_reason = ?8
             WHERE observation_key = ?1 AND source = 'dsh' AND status = 'pending'",
            params![observation_key, status, category, result_observed as i64, phase, kind, code, reason],
        ).map_err(|e| e.to_string())?;
        if changed == 0 {
            conn.execute(
                "INSERT OR IGNORE INTO mcp_call_observations
                 (observation_key, source, origin, session_id, occurred_at, server_name, tool_name, status,
                  error_category, result_observed, error_phase, failure_kind, error_code, error_reason)
                 VALUES (?1, 'dsh', 'dsh_plugin', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![observation_key, session_id, occurred_at, server, tool, status, category,
                    result_observed as i64, phase, kind, code, reason],
            ).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Mark missing evidence, not a tool failure. Late observed responses can
    /// still finish the legacy pending row and replace the unknown projection.
    pub fn mark_proxy_call_unknown(&self, key: &str, reason: &str) -> Result<(), String> {
        if !matches!(reason, "observer_metadata_limit" | "observer_framing_invalid" | "observer_frame_invalid"
            | "observer_queue_overflow" | "request_id_reused" | "connection_closed") {
            return Err("invalid observation gap reason".into());
        }
        let (observation_key, _) = proxy_call_identity(key)?;
        self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?.execute(
            "UPDATE mcp_call_observations SET error_category = 'observation_lost',
                error_phase = 'transport', failure_kind = 'unknown', error_reason = ?2, result_observed = 0
             WHERE observation_key = ?1 AND source = 'stdio_proxy' AND status = 'pending'
               AND error_category IS NOT 'observation_lost'", params![observation_key, reason]
        ).map_err(|e| e.to_string())?;
        Ok(())
    }

    /// A heartbeat proves the relay exists, not that a historical request is
    /// still executing. Fifteen minutes is an evidence horizon, not a timeout.
    pub fn reconcile_mcp_observations(&self) -> Result<(), String> {
        let now = chrono::Utc::now();
        let heartbeat_cutoff = (now - chrono::Duration::seconds(60))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let evidence_cutoff = (now - chrono::Duration::minutes(15))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?.execute(
            "UPDATE mcp_call_observations SET error_category = 'observation_lost', result_observed = 0,
                error_phase = 'transport', failure_kind = 'unknown',
                error_reason = CASE WHEN origin = 'transcript' THEN 'transcript_result_missing'
                  WHEN origin = 'dsh_plugin' THEN 'plugin_result_missing'
                  WHEN NOT EXISTS (SELECT 1 FROM mcp_proxy_connections c
                    WHERE c.connection_id = mcp_call_observations.session_id AND c.last_seen_at >= ?1)
                    THEN 'connection_lost' ELSE 'result_unconfirmed' END
             WHERE status = 'pending' AND error_category IS NOT 'observation_lost'
               AND (origin IN ('transcript', 'dsh_plugin') OR (origin = 'stdio_proxy' AND
                 (occurred_at < ?2 OR (occurred_at < ?1 AND NOT EXISTS
                    (SELECT 1 FROM mcp_proxy_connections c WHERE c.connection_id = mcp_call_observations.session_id
                     AND c.last_seen_at >= ?1)))))", params![heartbeat_cutoff, evidence_cutoff]
        ).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub(crate) fn probe_connection_key(id: &str) -> Result<String, String> {
        opaque_proxy_id(id)
    }

    pub fn proxy_connection_open(&self, id: &str, server: &str, assignment_id: &str) -> Result<(), String> {
        let connection_id = opaque_proxy_id(id)?;
        let assignment_id = opaque_proxy_id(assignment_id)?;
        let server = sanitized_mcp_identifier(server);
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?
            .execute(
                "INSERT INTO mcp_proxy_connections (connection_id, server_name, assignment_id, last_seen_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(connection_id) DO UPDATE SET server_name = excluded.server_name,
                    assignment_id = excluded.assignment_id, last_seen_at = excluded.last_seen_at",
                params![connection_id, server, assignment_id, now],
            ).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn proxy_connection_touch(&self, id: &str) -> Result<(), String> {
        let connection_id = opaque_proxy_id(id)?;
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?
            .execute("UPDATE mcp_proxy_connections SET last_seen_at = ?2 WHERE connection_id = ?1",
                params![connection_id, now]).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn proxy_connection_close(&self, id: &str) -> Result<(), String> {
        let connection_id = opaque_proxy_id(id)?;
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        tx.execute("UPDATE mcp_call_observations SET error_category = 'observation_lost', result_observed = 0,
                error_phase = 'transport', failure_kind = 'unknown', error_reason = 'connection_closed'
             WHERE session_id = ?1 AND origin = 'stdio_proxy' AND status = 'pending'
                AND error_category IS NOT 'observation_lost'", [&connection_id]).map_err(|e| e.to_string())?;
        tx.execute("DELETE FROM mcp_proxy_connections WHERE connection_id = ?1", [connection_id]).map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())
    }

    pub fn proxy_pending_probe_connections(&self, assignment_id: &str, current: &std::collections::HashSet<String>) -> Result<i64, String> {
        let assignment_id = opaque_proxy_id(assignment_id)?;
        let cutoff = (chrono::Utc::now() - chrono::Duration::seconds(15))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let mut statement = conn.prepare("SELECT connection_id FROM mcp_proxy_connections WHERE assignment_id = ?1 AND last_seen_at >= ?2")
            .map_err(|error| error.to_string())?;
        let ids = statement.query_map(params![assignment_id, cutoff], |row| row.get::<_, String>(0))
            .map_err(|error| error.to_string())?.collect::<Result<Vec<_>, _>>().map_err(|error| error.to_string())?;
        Ok(ids.iter().filter(|id| !current.contains(*id)).count() as i64)
    }

    pub fn proxy_active_connections(&self, assignment_id: &str) -> Result<i64, String> {
        let assignment_id = opaque_proxy_id(assignment_id)?;
        let cutoff = (chrono::Utc::now() - chrono::Duration::seconds(15))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?
            .query_row(
                "SELECT COUNT(*) FROM mcp_proxy_connections WHERE assignment_id = ?1 AND last_seen_at >= ?2",
                params![assignment_id, cutoff], |row| row.get(0),
            ).map_err(|e| e.to_string())
    }

    pub fn mcp_failed_calls(&self, offset: u32, limit: u32) -> Result<McpFailedCallPage, String> {
        self.mcp_failed_calls_filtered(offset, limit, None, None)
    }

    pub fn mcp_failed_calls_filtered(
        &self, offset: u32, limit: u32, server: Option<&str>, origin: Option<&str>,
    ) -> Result<McpFailedCallPage, String> {
        self.mcp_failed_calls_scoped(offset, limit, server, origin, None, None, None, None, None, None)
    }

    pub fn mcp_failed_calls_scoped(
        &self, offset: u32, limit: u32, server: Option<&str>, origin: Option<&str>,
        tool: Option<&str>, start_at: Option<&str>, end_at: Option<&str>, snapshot_id: Option<i64>,
        before_at: Option<&str>, before_id: Option<i64>,
    ) -> Result<McpFailedCallPage, String> {
        let conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let mut conditions = vec!["domain = 'mcp'".to_string(), "event_kind = 'mcp_tool_call'".to_string(), "status = 'failed'".to_string()];
        let mut values = Vec::<String>::new();
        for (column, value, operator) in [
            ("server_name", server, "="), ("origin", origin, "="), ("tool_name", tool, "="),
            ("occurred_at", start_at, ">="), ("occurred_at", end_at, "<"),
        ] {
            if let Some(value) = value.filter(|value| !value.trim().is_empty()) {
                conditions.push(format!("{column} {operator} ?{}", values.len() + 1));
                values.push(value.to_string());
            }
        }
        let snapshot_id = match snapshot_id {
            Some(id) => id.max(0),
            None => conn.query_row("SELECT COALESCE(MAX(id), 0) FROM activity_ledger", [], |row| row.get::<_, i64>(0))
                .map_err(|e| e.to_string())?,
        };
        conditions.push(format!("id <= ?{}", values.len() + 1));
        values.push(snapshot_id.to_string());
        let where_sql = format!(" WHERE {}", conditions.join(" AND "));
        let total: i64 = conn.query_row(
            &format!("SELECT COUNT(*) FROM activity_ledger{where_sql}"),
            rusqlite::params_from_iter(values.iter()), |row| row.get(0),
        ).map_err(|e| e.to_string())?;
        let mut categories_stmt = conn.prepare(&format!(
            "SELECT COALESCE(error_category, 'unknown_error'), COUNT(*) FROM activity_ledger{where_sql}
             GROUP BY COALESCE(error_category, 'unknown_error') ORDER BY COUNT(*) DESC",
        )).map_err(|e| e.to_string())?;
        let categories = categories_stmt.query_map(rusqlite::params_from_iter(values.iter()), |row| Ok(McpFailureCategoryCount {
            category: row.get(0)?, count: row.get(1)?,
        })).map_err(|e| e.to_string())?.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())?;
        let mut page_conditions = conditions.clone();
        if let (Some(before_at), Some(before_id)) = (before_at, before_id) {
            let time_index = values.len() + 1;
            let id_index = values.len() + 2;
            page_conditions.push(format!("(occurred_at < ?{time_index} OR (occurred_at = ?{time_index} AND id < ?{id_index}))"));
            values.push(before_at.to_string());
            values.push(before_id.to_string());
        }
        let page_where_sql = format!(" WHERE {}", page_conditions.join(" AND "));
        let mut statement = conn.prepare(&format!(
            "SELECT id, source, origin, session_id, occurred_at, server_name, tool_name, status, error_category, result_observed,
                error_phase, failure_kind, error_code, error_reason
             FROM activity_ledger{page_where_sql}
             ORDER BY occurred_at DESC, id DESC LIMIT ?{} OFFSET ?{}",
             values.len() + 1, values.len() + 2,
        )).map_err(|e| e.to_string())?;
        let limit = limit.clamp(1, 100) as i64;
        let offset = offset as i64;
        let mut query_values: Vec<&dyn rusqlite::ToSql> = values.iter()
            .map(|value| value as &dyn rusqlite::ToSql).collect();
        query_values.push(&limit);
        query_values.push(&offset);
        let calls = statement.query_map(rusqlite::params_from_iter(query_values), |row| Ok(McpCallObservation {
            id: row.get(0)?, source: row.get(1)?, origin: row.get(2)?, session_id: row.get(3)?,
            occurred_at: row.get(4)?, server_name: row.get(5)?, tool_name: row.get(6)?,
            status: row.get(7)?, error_category: row.get(8)?, result_observed: row.get::<_, i64>(9)? != 0,
            error_phase: row.get(10)?, failure_kind: row.get(11)?, error_code: row.get(12)?, error_reason: row.get(13)?,
        })).map_err(|e| e.to_string())?.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())?;
        Ok(McpFailedCallPage { total, snapshot_id, categories, calls })
    }

    /// Global dashboard totals and a rolling seven-day window, independent of call-view filters.
    pub fn mcp_dashboard_stats(&self) -> Result<McpDashboardStats, String> {
        self.reconcile_mcp_observations()?;
        let now = chrono::Utc::now();
        let start = (now - chrono::Duration::days(7))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let end = now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let data_version: i64 = conn.query_row("PRAGMA data_version", [], |row| row.get(0)).map_err(|e| e.to_string())?;
        let total_changes: i64 = conn.query_row("SELECT total_changes()", [], |row| row.get(0)).map_err(|e| e.to_string())?;
        let mut cache = self.mcp_dashboard_cache.lock().map_err(|_| "MCP dashboard cache poisoned".to_string())?;
        if let Some(cached) = cache.as_ref() {
            if cached.data_version == data_version && cached.total_changes == total_changes
                && cached.captured_at.elapsed() < std::time::Duration::from_secs(60) {
                return Ok(cached.stats.clone());
            }
        }
        // Relay startup/transport diagnostics are not tool calls.
        let (total_calls, successful_calls_7d, failed_calls_7d) = conn.query_row(
            "SELECT COUNT(*),
                COALESCE(SUM(occurred_at >= ?1 AND occurred_at < ?2 AND status = 'success'), 0),
                COALESCE(SUM(occurred_at >= ?1 AND occurred_at < ?2 AND status = 'failed'), 0)
             FROM activity_ledger
             WHERE domain = 'mcp' AND event_kind = 'mcp_tool_call' AND tool_name <> '__relay__'",
            params![start, end],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?, row.get::<_, i64>(2)?)),
        ).map_err(|e| e.to_string())?;
        // Group by both names: separate servers can expose identically named tools.
        // No top-N limit: even a rarely called tool must be shown above the threshold.
        let mut statement = conn.prepare(
            "SELECT server_name, tool_name, SUM(status = 'success'), SUM(status = 'failed')
             FROM activity_ledger
             WHERE domain = 'mcp' AND event_kind = 'mcp_tool_call' AND tool_name <> '__relay__'
               AND occurred_at >= ?1 AND occurred_at < ?2 AND status IN ('success', 'failed')
             GROUP BY server_name, tool_name
             HAVING SUM(status = 'failed') * 5 > COUNT(*)
             ORDER BY SUM(status = 'failed') * 1.0 / COUNT(*) DESC,
                      SUM(status = 'failed') DESC, server_name, tool_name"
        ).map_err(|e| e.to_string())?;
        let high_failure_tools = statement.query_map(params![start, end], |row| Ok(McpToolHealth {
            server_name: row.get(0)?, tool_name: row.get(1)?,
            successful_calls: row.get(2)?, failed_calls: row.get(3)?,
        })).map_err(|e| e.to_string())?.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())?;
        let stats = McpDashboardStats {
            total_calls, health_start_at: start, health_end_at: end,
            successful_calls_7d, failed_calls_7d, high_failure_tools,
        };
        *cache = Some(McpDashboardCache { data_version, total_changes, captured_at: std::time::Instant::now(), stats: stats.clone() });
        Ok(stats)
    }

    pub fn mcp_call_stats(
        &self,
        start_at: Option<&str>,
        end_at: Option<&str>,
        source: Option<&str>,
        server: Option<&str>,
        tool: Option<&str>,
        recent_limit: u32,
    ) -> Result<McpCallStats, String> {
        self.reconcile_mcp_observations()?;
        let conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let mut conditions = vec!["domain = 'mcp'".to_string(), "event_kind = 'mcp_tool_call'".to_string(), "tool_name <> '__relay__'".to_string()];
        let mut values: Vec<String> = Vec::new();
        for (column, value, operator) in [
            ("occurred_at", start_at, ">="), ("occurred_at", end_at, "<"),
            ("source", source, "="), ("server_name", server, "="), ("tool_name", tool, "="),
        ] {
            if let Some(value) = value {
                conditions.push(format!("{column} {operator} ?{}", values.len() + 1));
                values.push(value.to_string());
            }
        }
        let where_sql = if conditions.is_empty() { String::new() } else { format!(" WHERE {}", conditions.join(" AND ")) };
        let mut statement = conn.prepare(&format!(
            "SELECT COUNT(*), COALESCE(SUM(origin = 'stdio_proxy'), 0), COALESCE(SUM(origin = 'transcript'), 0),
                    COALESCE(SUM(origin = 'dsh_plugin'), 0),
                    COALESCE(SUM(status = 'success'), 0), COALESCE(SUM(status = 'failed'), 0),
                    COALESCE(SUM(status = 'pending'), 0), COALESCE(SUM(status = 'unknown'), 0), COUNT(DISTINCT server_name),
                    COUNT(DISTINCT tool_name), MAX(occurred_at)
             FROM activity_ledger{where_sql}"
        )).map_err(|e| e.to_string())?;
        let row = statement.query_row(rusqlite::params_from_iter(values.iter().map(|value| value as &dyn rusqlite::ToSql)), |row| Ok((
            row.get::<_, i64>(0)?, row.get::<_, i64>(1)?, row.get::<_, i64>(2)?, row.get::<_, i64>(3)?,
            row.get::<_, i64>(4)?, row.get::<_, i64>(5)?, row.get::<_, i64>(6)?,
            row.get::<_, i64>(7)?, row.get::<_, i64>(8)?, row.get::<_, i64>(9)?, row.get::<_, Option<String>>(10)?,
        ))).map_err(|e| e.to_string())?;
        let mut recent_stmt = conn.prepare(&format!(
            "SELECT id, source, origin, session_id, occurred_at, server_name, tool_name, status, error_category, result_observed,
                error_phase, failure_kind, error_code, error_reason
             FROM activity_ledger{where_sql} ORDER BY occurred_at DESC LIMIT ?{}",
            values.len() + 1
        )).map_err(|e| e.to_string())?;
        let limit = recent_limit.clamp(1, 200) as i64;
        let mut recent_values: Vec<&dyn rusqlite::ToSql> = values.iter()
            .map(|value| value as &dyn rusqlite::ToSql).collect();
        recent_values.push(&limit);
        let recent = recent_stmt.query_map(rusqlite::params_from_iter(recent_values), |row| Ok(McpCallObservation {
            id: row.get(0)?, source: row.get(1)?, origin: row.get(2)?, session_id: row.get(3)?, occurred_at: row.get(4)?,
            server_name: row.get(5)?, tool_name: row.get(6)?, status: row.get(7)?, error_category: row.get(8)?,
            result_observed: row.get::<_, i64>(9)? != 0, error_phase: row.get(10)?,
            failure_kind: row.get(11)?, error_code: row.get(12)?, error_reason: row.get(13)?,
        })).map_err(|e| e.to_string())?.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())?;
        let groups = |column: &str| -> Result<Vec<McpCallGroup>, String> {
            let (grouping, server_column, limit) = if column == "tool_name" {
                ("server_name, tool_name", "server_name", "")
            } else { (column, "NULL", "LIMIT 50") };
            let sql = format!("SELECT {column}, COUNT(*), COALESCE(SUM(status = 'success'), 0), COALESCE(SUM(status = 'failed'), 0), COALESCE(SUM(status = 'pending'), 0), COALESCE(SUM(status = 'unknown'), 0), {server_column} FROM activity_ledger{where_sql} GROUP BY {grouping} ORDER BY COUNT(*) DESC, {column} {limit}");
            let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
            let rows = stmt.query_map(rusqlite::params_from_iter(values.iter().map(|value| value as &dyn rusqlite::ToSql)), |row| Ok(McpCallGroup {
                name: row.get(0)?, calls: row.get(1)?, success: row.get(2)?, failed: row.get(3)?, pending: row.get(4)?, unknown: row.get(5)?, server_name: row.get(6)?,
            })).map_err(|e| e.to_string())?;
            rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
        };
        let servers = groups("server_name")?;
        let tools = groups("tool_name")?;
        let mut coverage_stmt = conn.prepare("SELECT source, state, transcript_count, call_count, scanned_at, reason FROM mcp_call_coverage ORDER BY source").map_err(|e| e.to_string())?;
        let coverage = coverage_stmt.query_map([], |row| Ok(McpCallCoverage { source: row.get(0)?, state: row.get(1)?, transcript_count: row.get(2)?, call_count: row.get(3)?, scanned_at: row.get(4)?, reason: row.get(5)? })).map_err(|e| e.to_string())?.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())?;
        Ok(McpCallStats {
            total_calls: row.0, proxy_calls: row.1, transcript_calls: row.2, plugin_calls: row.3,
            native_calls: row.0 - row.1 - row.2 - row.3,
            successful_calls: row.4, failed_calls: row.5, pending_calls: row.6, unknown_calls: row.7,
            server_count: row.8, tool_count: tools.len() as i64, last_observed_at: row.10,
            servers, tools, recent, coverage,
        })
    }

    /// Hook-only delivery accounting. MCP tool results never enter this view.
    pub fn memory_injection_stats(&self, days: u32) -> Result<Vec<MemoryInjectionStats>, String> {
        let days = days.clamp(1, 90);
        let cutoff = (chrono::Utc::now() - chrono::Duration::days(days as i64))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        self.with_read_connection(|conn| {
            let mut statement = conn
                .prepare(
                    "SELECT client_name,
                             SUM(CASE WHEN event_kind = 'hook_session_injection' THEN 1 ELSE 0 END),
                             SUM(CASE WHEN event_kind = 'hook_prompt_injection' THEN 1 ELSE 0 END),
                             SUM(CASE WHEN event_kind = 'hook_skip' THEN 1 ELSE 0 END),
                             SUM(payload_chars)
                      FROM activity_ledger
                      WHERE domain = 'hook' AND occurred_at >= ?1 AND status = 'success'
                     GROUP BY client_name
                      ORDER BY SUM(payload_chars) DESC",
                )
                .map_err(|e| e.to_string())?;
            let rows = statement
                .query_map([&cutoff], |row| {
                    Ok(MemoryInjectionStats {
                        client_name: row.get(0)?,
                        session_injections: row
                            .get::<_, Option<i64>>(1)?
                            .unwrap_or_default()
                            .max(0) as u64,
                        prompt_injections: row
                            .get::<_, Option<i64>>(2)?
                            .unwrap_or_default()
                            .max(0) as u64,
                        prompt_skips: row.get::<_, Option<i64>>(3)?.unwrap_or_default().max(0) as u64,
                        injected_chars: row.get::<_, Option<i64>>(4)?.unwrap_or_default().max(0) as u64,
                    })
                })
                .map_err(|e| e.to_string())?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())
        })
    }

    pub fn refresh_mcp_calls(&self) -> Result<McpCallRefresh, String> {
        const IMPORT_KEY: &str = "mcp_transcript_imported_v1";
        if self.app_setting_get::<bool>(IMPORT_KEY).unwrap_or(false) {
            return Ok(McpCallRefresh { imported: false, scanned_transcripts: 0, updated_transcripts: 0, observed_calls: 0,
                message: "历史 MCP 转录已导入；后续调用由连接观测记录".into() });
        }
        // Bound the one-time import before the first live relay event. This
        // prevents a previously observed call from appearing in both sources.
        let cutoff = {
            let conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
            conn.query_row(
                "SELECT MIN(occurred_at) FROM mcp_call_observations WHERE origin = 'stdio_proxy'",
                [], |row| row.get::<_, Option<String>>(0),
            ).map_err(|e| e.to_string())?
                .unwrap_or_else(|| chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        };
        let discovered = discover_all_native_transcripts();
        let mut scanned_transcripts = 0;
        let mut parsed = Vec::new();
        let mut coverage: HashMap<String, (i64, i64, String)> = HashMap::new();
        // 已验证转录 MCP 观测格式的来源：Claude Code 的
        // assistant/tool_use JSONL，DeepSeek Harness 的 tool/call 事件流。
        // 其他 Agent 可能用相同扩展名但不同的消息布局，不能据其建立空覆盖。
        let mcp_format_verified =
            |source: &str| matches!(source, "claude" | "dsh");
        for (source, session_id, path) in discovered {
            if !mcp_format_verified(&source) { continue; }
            let label = crate::agent_sources::agent_label(&source);
            let calls = match read_transcript_mcp_calls(&source, &session_id, &path) {
                Ok(calls) => calls,
                Err(_) => {
                    let entry = coverage.entry(source.clone()).or_insert((0, 0, String::new()));
                    entry.2 = format!("Some {label} transcripts could not be parsed or read");
                    continue;
                }
            };
            scanned_transcripts += 1;
            let calls: Vec<_> = calls.into_iter().filter(|call| call.occurred_at < cutoff).collect();
            let entry = coverage.entry(source.clone()).or_insert((0, 0, String::new()));
            entry.0 += 1;
            entry.1 += calls.len() as i64;
            if entry.2.is_empty() { entry.2 = format!("{label} tool_use/tool_result transcript scanned"); }
            parsed.extend(calls);
        }
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        let already_imported: Option<String> = tx.query_row(
            "SELECT value_json FROM app_settings WHERE setting_key = ?1",
            [IMPORT_KEY], |row| row.get(0),
        ).optional().map_err(|e| e.to_string())?;
        if already_imported.as_deref() == Some("true") {
            return Ok(McpCallRefresh { imported: false, scanned_transcripts: 0, updated_transcripts: 0, observed_calls: 0,
                message: "历史 MCP 转录已导入；后续调用由连接观测记录".into() });
        }
        replace_transcript_mcp_calls(&tx, &parsed)?;
        tx.execute("DELETE FROM mcp_call_coverage", []).map_err(|e| e.to_string())?;
        for source in crate::agent_sources::AGENT_SOURCE_IDS {
            let (transcripts, calls, reason) = coverage.remove(source).unwrap_or_default();
            let verified = mcp_format_verified(source);
            let state = if !verified { "unsupported" }
                else if transcripts > 0 && reason.starts_with("Some ") && reason.contains("could not") { "partial" }
                else if transcripts > 0 { if calls > 0 { "observed" } else { "observed_empty" } }
                else { "unavailable" };
            let reason = if reason.is_empty() {
                if verified {
                    format!("No readable {} transcript was found", crate::agent_sources::agent_label(source))
                } else { "MCP call transcript format is not verified for this agent".to_string() }
            } else { reason };
            tx.execute("INSERT INTO mcp_call_coverage (source, state, transcript_count, call_count, scanned_at, reason) VALUES (?1, ?2, ?3, ?4, ?5, ?6)", params![source, state, transcripts, calls, now, reason]).map_err(|e| e.to_string())?;
        }
        tx.execute(
            "INSERT INTO app_settings (setting_key, value_json, updated_at) VALUES (?1, 'true', ?2)
             ON CONFLICT(setting_key) DO UPDATE SET value_json = excluded.value_json, updated_at = excluded.updated_at",
            params![IMPORT_KEY, now],
        ).map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(McpCallRefresh { imported: true, scanned_transcripts, updated_transcripts: scanned_transcripts, observed_calls: parsed.len() as i64,
            message: format!("首次导入 {} 条历史 MCP 调用；后续由连接观测记录", parsed.len()) })
    }
}

/// Index the native transcript locations once per manual refresh instead of
/// repeatedly walking the disk for every Hook event.  The traversal is bounded
/// to the native session folders and matches exact session identifiers.
pub(super) fn replace_transcript_mcp_calls(tx: &Transaction<'_>, parsed: &[ParsedMcpCall]) -> Result<(), String> {
    tx.execute("DELETE FROM mcp_call_observations WHERE origin = 'transcript'", [])
        .map_err(|e| e.to_string())?;
    for call in parsed {
        tx.execute(
            "INSERT OR IGNORE INTO mcp_call_observations
             (observation_key, source, origin, session_id, occurred_at, server_name, tool_name, status, error_category, result_observed, parser_version)
             VALUES (?1, ?2, 'transcript', ?3, ?4, ?5, ?6, ?7, ?8, ?9, 1)",
            params![call.key, call.source, call.session_id, call.occurred_at, call.server_name,
                call.tool_name, call.status, call.error_category, call.result_observed as i64],
        ).map_err(|e| e.to_string())?;
    }
    Ok(())
}
