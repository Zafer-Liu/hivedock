//! Local L1 memory storage, domain tagging, L2/L3 layer documents, and local search.

use super::*;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct BatchDeleteResult {
    pub deleted: u32,
    pub skipped_plaza: u32,
    pub not_found: u32,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct FilterDeletePreview {
    pub total_matched: u32,
    pub auto_count: u32,
    pub user_defined_count: u32,
    pub plaza_excluded_count: u32,
}

fn normalize_filter_delete_args<'a>(
    domain_id: Option<&'a str>,
    memory_type: Option<&'a str>,
) -> Result<(Option<&'a str>, Option<&'static str>), String> {
    let domain = domain_id
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all"));
    let canonical_type = match memory_type
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all"))
    {
        None => None,
        Some(raw) => match raw.to_ascii_lowercase().as_str() {
            "fact" | "conversation" => Some("fact"),
            "decision" => Some("decision"),
            "constraint" => Some("constraint"),
            "preference" | "preference_candidate" | "profile" => Some("preference_candidate"),
            "open_item" => Some("open_item"),
            "summary" => Some("summary"),
            other => return Err(format!("无效的记忆类型筛选：{other}")),
        },
    };
    if domain.is_none() && canonical_type.is_none() {
        return Err("按筛选删除至少需要指定一个分类（domain）或记忆类型（memory_type）".into());
    }
    Ok((domain, canonical_type))
}

fn build_filter_delete_where(
    domain: Option<&str>,
    canonical_type: Option<&str>,
) -> (String, Vec<String>) {
    let mut clauses: Vec<String> = Vec::new();
    let mut params: Vec<String> = Vec::new();
    if let Some(id) = domain {
        params.push(id.to_string());
        clauses.push(format!(
            "EXISTS (SELECT 1 FROM local_memory_domains md
                     JOIN memory_domains d ON d.id = md.domain_id
                     WHERE md.memory_id = m.id AND d.id = ?{})",
            params.len()
        ));
    }
    if let Some(t) = canonical_type {
        let expanded = expand_memory_type_sql_values(&[t.to_string()]);
        let placeholders = (0..expanded.len())
            .map(|i| format!("?{}", params.len() + i + 1))
            .collect::<Vec<_>>()
            .join(",");
        params.extend(expanded.into_iter().map(str::to_string));
        clauses.push(format!("lower(m.memory_type) IN ({placeholders})"));
    }
    (clauses.join(" AND "), params)
}

impl TelemetryStore {
    pub fn store_typed_l1_memories(
        &self,
        event_key: &str,
        candidates: &[L1MemoryCandidate],
    ) -> Result<usize, String> {
        if candidates.is_empty() {
            return Err("L1 候选为空，拒绝写入".into());
        }
        for (index, candidate) in candidates.iter().enumerate() {
            if candidate.content.trim().is_empty() {
                return Err(format!("第 {} 条 L1 内容为空", index + 1));
            }
            let durability = validate_l1_durability(&candidate.durability)?;
            let memory_type = normalize_l1_memory_type(&candidate.memory_type);
            if memory_type == "summary" && durability != "session" {
                return Err("summary 的 durability 必须为 session".into());
            }
        }
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        let transaction = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|error| error.to_string())?;
        let (source, session_id, event_time, state): (String, String, Option<String>, String) = transaction
            .query_row(
                "SELECT source, session_id, occurred_at, conversation_state FROM agent_events WHERE event_key = ?1",
                [event_key],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .map_err(|error| format!("未找到对应的完整会话：{error}"))?;
        if state == "purged" { return Ok(0); }
        let now = chrono::Utc::now().to_rfc3339();
        // A source-event is a mutable transcript revision. Clearing it first
        // prevents stale trailing items if a later extraction is shorter.
        transaction
            .execute(
                "DELETE FROM local_memory_items WHERE source_event_key = ?1
                   AND NOT EXISTS (SELECT 1 FROM memory_refinement_edits e WHERE e.memory_id = local_memory_items.id)",
                [event_key],
            )
            .map_err(|e| e.to_string())?;
        let mut written = 0usize;
        let mut next_ordinal = 0usize;
        // 用户已删除的 id（l1-auto 墓碑）不随重新提取复活——同一转录重扫
        // 会算出同样的确定性 id，不挡的话删掉的条目每轮提取都长回来。
        let tombstoned: std::collections::HashSet<String> = {
            let mut statement = transaction
                .prepare("SELECT memory_id FROM l1_deletion_tombstones")
                .map_err(|e| e.to_string())?;
            let ids = statement
                .query_map([], |row| row.get(0))
                .map_err(|e| e.to_string())?;
            ids.collect::<Result<std::collections::HashSet<_>, _>>()
                .map_err(|e| e.to_string())?
        };
        for candidate in candidates {
            let filtered_content = strip_thinking_blocks(&candidate.content);
            let content = filtered_content.trim();
            if content.is_empty() {
                continue;
            }
            let ordinal = next_ordinal;
            next_ordinal += 1;
            let digest = Sha256::digest(format!("{event_key}:{ordinal}").as_bytes());
            let id = format!("local-l1:{}", hex(&digest)[..24].to_string());
            let preserved: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM local_memory_items m JOIN memory_refinement_edits e ON e.memory_id = m.id WHERE m.id = ?1)",
                [&id], |row| row.get(0),
            ).map_err(|error| error.to_string())?;
            if preserved {
                written += 1;
                continue;
            }
            if tombstoned.contains(&id) {
                // A deleted item still consumes its stable source ordinal.
                continue;
            }
            let memory_type = normalize_l1_memory_type(&candidate.memory_type);
            let durability = validate_l1_durability(&candidate.durability)?;
            transaction.execute(
                "INSERT INTO local_memory_items
                    (id, source_event_key, ordinal, memory, memory_type, durability, source, session_id, event_time, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)",
                params![id, event_key, ordinal as i64, content, memory_type, durability, source, session_id, event_time, now],
            ).map_err(|e| e.to_string())?;
            insert_memory_domain_assignments(
                &transaction,
                &id,
                &candidate.domains,
                "auto",
                &now,
            )?;
            written += 1;
        }
        transaction
            .execute(
                "UPDATE agent_events SET l1_state = 'stored' WHERE event_key = ?1",
                [event_key],
            )
            .map_err(|e| e.to_string())?;
        transaction.commit().map_err(|e| e.to_string())?;
        Ok(written)
    }

    /// Session-level variant of [`store_typed_l1_memories`]: anchors the
    /// session to its latest full conversation receipt before writing, so the
    /// hook-driven ingest path never stores memory against a stale anchor.
    pub fn store_typed_l1_memories_for_session(
        &self,
        session_id: &str,
        candidates: &[L1MemoryCandidate],
    ) -> Result<usize, String> {
        let event_key = self
            .latest_full_event_key_for_session(session_id)?
            .ok_or_else(|| "未找到该会话的完整对话记录，无法写入 L1".to_string())?;
        self.store_typed_l1_memories(&event_key, candidates)
    }

    /// Store memories from a user-selected folder.  A folder has one stable
    /// source key, so importing it again refreshes that source instead of
    /// creating a second copy of the same memories.
    pub fn store_imported_memories(
        &self,
        import_key: &str,
        folder: &str,
        candidates: &[L1MemoryCandidate],
    ) -> Result<usize, String> {
        let candidates = candidates
            .iter()
            .filter(|candidate| !candidate.content.trim().is_empty())
            .collect::<Vec<_>>();
        if candidates.is_empty() {
            return Err("导入 L1 候选为空，拒绝写入".into());
        }
        for (index, candidate) in candidates.iter().enumerate() {
            validate_l1_durability(&candidate.durability)
                .map_err(|error| format!("第 {} 条导入 L1 {error}", index + 1))?;
        }

        let now = chrono::Utc::now().to_rfc3339();
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        let transaction = conn.transaction().map_err(|e| e.to_string())?;
        transaction
            .execute(
                "DELETE FROM local_memory_items WHERE source_event_key = ?1
                   AND NOT EXISTS (SELECT 1 FROM memory_refinement_edits e WHERE e.memory_id = local_memory_items.id)",
                [import_key],
            )
            .map_err(|e| e.to_string())?;
        let mut written = 0usize;
        for (ordinal, candidate) in candidates.iter().enumerate() {
            let content = candidate.content.trim();
            let memory_type = normalize_l1_memory_type(&candidate.memory_type);
            let durability = validate_l1_durability(&candidate.durability)?;
            if memory_type == "summary" && durability != "session" {
                return Err(format!(
                    "第 {} 条导入 summary 的 durability 必须为 session",
                    ordinal + 1
                ));
            }
            let digest = Sha256::digest(format!("{import_key}:{ordinal}").as_bytes());
            let id = format!("local-import:{}", hex(&digest)[..24].to_string());
            let preserved: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM l1_deletion_tombstones WHERE memory_id = ?1)
                     OR EXISTS(SELECT 1 FROM local_memory_items m JOIN memory_refinement_edits e ON e.memory_id = m.id WHERE m.id = ?1)",
                [&id], |row| row.get(0),
            ).map_err(|error| error.to_string())?;
            if preserved { continue; }
            transaction.execute(
                "INSERT INTO local_memory_items
                    (id, source_event_key, ordinal, memory, memory_type, durability, source, session_id, event_time, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'manual_import', ?7, ?8, ?8, ?8)",
                params![id, import_key, ordinal as i64, content, memory_type, durability, folder, now],
            ).map_err(|e| e.to_string())?;
            insert_memory_domain_assignments(
                &transaction,
                &id,
                &candidate.domains,
                "auto",
                &now,
            )?;
            written += 1;
        }
        transaction.commit().map_err(|e| e.to_string())?;
        Ok(written)
    }

    pub fn memory_domains(&self) -> Result<Vec<MemoryDomain>, String> {
        self.with_read_connection(|conn| {
        let mut statement = conn.prepare(
            "SELECT d.id, d.name, d.kind, d.description, d.aliases_json, d.enabled,
                    COUNT(DISTINCT md.memory_id) AS memory_count
               FROM memory_domains d
               LEFT JOIN local_memory_domains md ON md.domain_id = d.id
              GROUP BY d.id, d.name, d.kind, d.description, d.aliases_json, d.enabled
              ORDER BY CASE d.id WHEN 'general' THEN 0 WHEN 'work' THEN 1
                                 WHEN 'study' THEN 2 WHEN 'job_search' THEN 3
                                 WHEN 'life' THEN 4 ELSE 5 END, d.name",
        ).map_err(|e| e.to_string())?;
        let rows = statement.query_map([], |row| {
            let aliases_json: String = row.get(4)?;
            Ok(MemoryDomain {
                id: row.get(0)?,
                name: row.get(1)?,
                kind: row.get(2)?,
                description: row.get(3)?,
                aliases: serde_json::from_str(&aliases_json).unwrap_or_default(),
                enabled: row.get::<_, i64>(5)? != 0,
                memory_count: row.get(6)?,
            })
        }).map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
        })
    }

    pub fn save_memory_domain(
        &self,
        id: Option<&str>,
        name: &str,
        description: &str,
        aliases: &[String],
        enabled: bool,
    ) -> Result<MemoryDomain, String> {
        let name = name.trim();
        if name.is_empty() || name.chars().count()>80 { return Err("标签名称需为 1–80 个字符".into()); }
        let now = chrono::Utc::now().to_rfc3339();
        let aliases_json = serde_json::to_string(aliases).map_err(|e| e.to_string())?;
        let domain_id = id.map(str::to_string)
            .unwrap_or_else(|| format!("custom:{}", uuid::Uuid::new_v4()));
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned")?;
        let transaction = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(|error| error.to_string())?;
        domain_merge::ensure_unique_name(&transaction, &domain_id, name)?;
        if id.is_some() {
            let changed = transaction.execute(
                "UPDATE memory_domains
                    SET name = ?2, description = ?3, aliases_json = ?4, enabled = ?5, updated_at = ?6
                  WHERE id = ?1",
                params![domain_id, name, description, aliases_json, enabled, now],
            ).map_err(|e| e.to_string())?;
            if changed == 0 {
                return Err("主题不存在，可能已被删除".into());
            }
        } else {
            transaction.execute(
                "INSERT INTO memory_domains
                 (id, name, kind, description, aliases_json, enabled, created_at, updated_at)
                 VALUES (?1, ?2, 'custom', ?3, ?4, ?5, ?6, ?6)",
                params![domain_id, name, description, aliases_json, enabled, now],
            ).map_err(|e| e.to_string())?;
        }
        transaction.commit().map_err(|error| error.to_string())?;
        drop(conn);
        self.memory_domains()?.into_iter().find(|domain| domain.id == domain_id)
            .ok_or_else(|| "主题保存后读取失败".into())
    }

    /// Deleting a domain cascades only its associations. Durable L1 rows remain
    /// and become eligible for classification with the current domain registry.
    pub fn delete_memory_domain(&self, id: &str) -> Result<(), String> {
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned")?;
        let transaction = conn.transaction().map_err(|e| e.to_string())?;
        let changed = transaction.execute("DELETE FROM memory_domains WHERE id = ?1", [id])
            .map_err(|e| e.to_string())?;
        if changed == 0 {
            return Err("主题不存在，可能已被删除".into());
        }
        transaction.execute(
            "INSERT INTO memory_domain_tombstones (domain_id, deleted_at)
             VALUES (?1, ?2)
             ON CONFLICT(domain_id) DO UPDATE SET deleted_at = excluded.deleted_at",
            params![id, chrono::Utc::now().to_rfc3339()],
        ).map_err(|e| e.to_string())?;
        transaction.commit().map_err(|e| e.to_string())
    }

    #[cfg(test)]
    pub fn memory_ids_for_domains(&self, domains: &[String]) -> Result<HashSet<String>, String> {
        if domains.is_empty() {
            return Ok(HashSet::new());
        }
        let placeholders = (1..=domains.len()).map(|index| format!("?{index}")).collect::<Vec<_>>().join(",");
        let sql = format!(
            "SELECT DISTINCT memory_id FROM local_memory_domains WHERE domain_id IN ({placeholders})"
        );
        let conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned")?;
        let mut statement = conn.prepare(&sql).map_err(|e| e.to_string())?;
        let rows = statement.query_map(
            rusqlite::params_from_iter(domains.iter()),
            |row| row.get::<_, String>(0),
        ).map_err(|e| e.to_string())?;
        rows.collect::<Result<HashSet<_>, _>>().map_err(|e| e.to_string())
    }

    /// Completed decision-model work survives page changes and app restarts.
    /// Extraction-time `auto` labels alone are not a decision-model checkpoint.
    /// Older builds already persisted `backfill` labels: recognize those when
    /// they are at least as recent as the memory, including an unclassified result.
    pub fn completed_memory_domain_classification_ids(&self) -> Result<HashSet<String>, String> {
        let conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned")?;
        let mut statement = conn.prepare(
            "SELECT m.id, m.memory, m.memory_type, m.durability, s.content_hash,
                    EXISTS(SELECT 1 FROM local_memory_domains md
                            WHERE md.memory_id = m.id AND md.source = 'backfill'
                              AND julianday(md.updated_at) >= julianday(m.updated_at))
               FROM local_memory_items m
               LEFT JOIN memory_domain_classification_state s ON s.memory_id = m.id
              WHERE m.user_defined = 0",
        ).map_err(|e| e.to_string())?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?, row.get::<_, String>(1)?,
                row.get::<_, String>(2)?, row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?, row.get::<_, bool>(5)?,
            ))
        }).map_err(|e| e.to_string())?;
        let mut completed = HashSet::new();
        for row in rows {
            let (id, memory, memory_type, durability, saved_hash, legacy_completed) =
                row.map_err(|e| e.to_string())?;
            let matches = match saved_hash {
                Some(hash) => hash == memory_domain_content_hash(&memory, &memory_type, &durability),
                None => legacy_completed,
            };
            if matches {
                completed.insert(id);
            }
        }
        Ok(completed)
    }

    pub fn memory_ids_with_manual_domains(&self) -> Result<HashSet<String>, String> {
        self.with_read_connection(|conn| {
            let mut stmt = conn
                .prepare("SELECT DISTINCT memory_id FROM local_memory_domains WHERE source = 'manual'")
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(|e| e.to_string())?;
            rows.collect::<Result<HashSet<_>, _>>().map_err(|e| e.to_string())
        })
    }

    pub fn count_l1_memories_for_domain_classification(&self, retag: bool) -> Result<u32, String> {
        let completed = if retag { HashSet::new() } else {
            self.completed_memory_domain_classification_ids()?
        };
        let manual_ids = self.memory_ids_with_manual_domains()?;
        Ok(self.local_l1_memory_snapshot()?.iter()
            .filter(|item| {
                !is_plaza_memory_id(&item.id)
                    && !manual_ids.contains(&item.id)
                    && !completed.contains(&item.id)
            })
            .count() as u32)
    }

    /// Commit labels and the completion checkpoint together, once per response.
    /// A failed insert rolls back the old labels too. Return false without writing
    /// if an edit/deletion made this response stale while the model was running;
    /// an edited memory stays pending and does not interrupt the rest of the batch.
    pub fn save_memory_domain_classification(
        &self,
        item: &LocalMemorySnapshot,
        assignments: &[MemoryDomainAssignment],
    ) -> Result<bool, String> {
        let content_hash = memory_domain_content_hash(&item.memory, &item.memory_type, &item.durability);
        let now = chrono::Utc::now().to_rfc3339();
        const MAX_ATTEMPTS: u32 = 3;
        let mut last_lock_error = None;
        for attempt in 0..MAX_ATTEMPTS {
            if attempt > 0 {
                // Sleep outside the connection mutex; retry only the cached
                // classification result, never the model request.
                std::thread::sleep(std::time::Duration::from_millis(100 * u64::from(attempt)));
            }
            let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned")?;
            // Acquire the writer slot BEFORE SELECT. A DEFERRED read snapshot
            // can fail to upgrade with SQLITE_BUSY(_SNAPSHOT), bypassing the
            // busy timeout when another connection writes during classification.
            let transaction = match conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate) {
                Ok(transaction) => transaction,
                Err(error) => {
                    let contended = matches!(
                        &error,
                        rusqlite::Error::SqliteFailure(code, _)
                            if matches!(code.code,
                                rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
                    );
                    if contended {
                        last_lock_error = Some(error);
                        continue;
                    }
                    return Err(format!("开始分类保存事务失败：{error}"));
                }
            };
            let current = transaction.query_row(
                "SELECT memory, memory_type, durability FROM local_memory_items
                  WHERE id = ?1 AND id NOT LIKE 'plaza:%'",
                [&item.id],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?)),
            ).optional().map_err(|e| e.to_string())?;
            let Some((memory, memory_type, durability)) = current else {
                return Ok(false);
            };
            let has_manual: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM local_memory_domains WHERE memory_id = ?1 AND source = 'manual')",
                [&item.id],
                |row| row.get(0),
            ).map_err(|e| e.to_string())?;
            if has_manual {
                return Ok(false);
            }
            if content_hash != memory_domain_content_hash(&memory, &memory_type, &durability) {
                return Ok(false);
            }
            transaction.execute(
                "DELETE FROM local_memory_domains WHERE memory_id = ?1 AND source IN ('auto', 'backfill')",
                [&item.id],
            ).map_err(|e| e.to_string())?;
            insert_memory_domain_assignments(&transaction, &item.id, assignments, "backfill", &now)?;
            transaction.execute(
                "INSERT INTO memory_domain_classification_state (memory_id, content_hash, classified_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(memory_id) DO UPDATE
                    SET content_hash = excluded.content_hash, classified_at = excluded.classified_at",
                params![item.id, content_hash, now],
            ).map_err(|e| e.to_string())?;
            // 对镜像记忆的显式重分类要发布出去，让来源端与其他设备收敛。
            let is_mirror: bool = transaction.query_row(
                "SELECT origin_device IS NOT NULL FROM local_memory_items WHERE id = ?1",
                [&item.id], |row| row.get(0),
            ).map_err(|e| e.to_string())?;
            if is_mirror {
                transaction.execute(
                    "INSERT INTO cloud_domain_retags (memory_id, classified_at) VALUES (?1, ?2)
                     ON CONFLICT(memory_id) DO UPDATE SET classified_at = excluded.classified_at",
                    params![item.id, now],
                ).map_err(|e| e.to_string())?;
            }
            return transaction.commit().map(|()| true).map_err(|e| e.to_string());
        }
        let detail = last_lock_error.map(|error| format!("{error} ({error:?})")).unwrap_or_default();
        Err(format!("分类保存经过 {MAX_ATTEMPTS} 次写锁尝试后数据库仍被占用；已保存进度不受影响：{detail}"))
    }

    pub fn replace_backfill_memory_domains(
        &self,
        memory_id: &str,
        assignments: &[MemoryDomainAssignment],
    ) -> Result<(), String> {
        let now = chrono::Utc::now().to_rfc3339();
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned")?;
        let transaction = conn.transaction().map_err(|e| e.to_string())?;
        transaction.execute(
            "DELETE FROM local_memory_domains WHERE memory_id = ?1 AND source IN ('auto', 'backfill')",
            [memory_id],
        ).map_err(|e| e.to_string())?;
        insert_memory_domain_assignments(&transaction, memory_id, assignments, "backfill", &now)?;
        transaction.commit().map_err(|e| e.to_string())
    }

    pub fn local_l1_memories(&self, limit: u32) -> Result<Vec<LocalMemory>, String> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        let mut statement = conn
            .prepare(
                "SELECT id, memory, memory_type, durability, user_defined, updated_at, event_time FROM local_memory_items
                  WHERE user_defined = 1
                     OR id IN (
                        SELECT id FROM local_memory_items
                         WHERE user_defined = 0
                         ORDER BY updated_at DESC
                         LIMIT ?1
                     )
                 ORDER BY user_defined DESC, updated_at DESC",
            )
            .map_err(|e| e.to_string())?;
        let rows = statement
            .query_map([limit.min(500)], |row| {
                Ok(LocalMemory {
                    id: row.get(0)?,
                    memory: row.get(1)?,
                    memory_type: row.get(2)?,
                    durability: row.get(3)?,
                    user_defined: row.get::<_, i64>(4)? != 0,
                    last_update_at: row.get(5)?,
                    event_time: row.get(6)?,
                    score: None,
                })
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())
    }

    /// 全量 L1 记忆（不设上限）：供记忆清洗构建**全库**语义候选。本机
    /// 提取、他机镜像与自定义行都在其中——清洗的裁决范围是所有设备的
    /// 记忆；自定义行仍由巩固后端的 known_ids 兜底排除，不会被改写删除。
    pub fn all_l1_memories_for_consolidation(&self) -> Result<Vec<LocalMemory>, String> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        let mut statement = conn
            .prepare(
                "SELECT id, memory, memory_type, durability, user_defined, updated_at, event_time
                   FROM local_memory_items
                  ORDER BY user_defined DESC, updated_at DESC",
            )
            .map_err(|e| e.to_string())?;
        let rows = statement
            .query_map([], |row| {
                Ok(LocalMemory {
                    id: row.get(0)?,
                    memory: row.get(1)?,
                    memory_type: row.get(2)?,
                    durability: row.get(3)?,
                    user_defined: row.get::<_, i64>(4)? != 0,
                    last_update_at: row.get(5)?,
                    event_time: row.get(6)?,
                    score: None,
                })
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())
    }

    pub fn local_l1_memory_stats(&self) -> Result<LocalMemoryStats, String> {
        self.with_read_connection(|conn| memory_queries::memory_stats_on(conn, None))
    }

    /// Reset only the derived memory layers for a deliberate re-extraction.
    /// L0 conversations, transcript scan state, settings, skills and usage
    /// telemetry are left intact. Complete transcripts become pending again;
    /// partial receipts are not promoted because they lack reliable dialogue.
    pub fn reset_l1_for_reextraction(&self) -> Result<L1ResetResult, String> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        // 用户自定义记忆只有用户能删改：L1 重建只清理自动提取的条目。
        let cleared_l1 = tx
            .query_row(
                "SELECT COUNT(*) FROM local_memory_items WHERE user_defined = 0",
                [],
                |row| row.get(0),
            )
            .map_err(|e| e.to_string())?;
        let cleared_derived_documents = tx
            .query_row("SELECT COUNT(*) FROM memory_layer_documents", [], |row| {
                row.get(0)
            })
            .map_err(|e| e.to_string())?;
        tx.execute("DELETE FROM memory_layer_sources", [])
            .map_err(|e| e.to_string())?;
        tx.execute("DELETE FROM memory_layer_documents", [])
            .map_err(|e| e.to_string())?;
        tx.execute("DELETE FROM local_memory_items WHERE user_defined = 0", [])
            .map_err(|e| e.to_string())?;
        // 镜像行也被清掉了：连带清 l1-auto-agg 的同步水位，否则下一轮
        // 「远端哈希未变」的短路会让对端聚合不再镜像回来。
        tx.execute(
            "DELETE FROM cloud_sync_meta WHERE object_key LIKE 'l1-auto-agg:%'",
            [],
        )
        .map_err(|e| e.to_string())?;
        // 保留用户自定义条目的重要度记录，其余随被清理的记忆一并删除。
        tx.execute(
            "DELETE FROM memory_importance WHERE memory_id NOT IN (SELECT id FROM local_memory_items)",
            [],
        )
        .map_err(|e| e.to_string())?;
        // These are legacy compatibility mirrors/fallbacks. Leaving them
        // behind would inject pre-reset context while the new L1 library is
        // empty, which defeats a clean validation run.
        tx.execute(
            "DELETE FROM profile_summaries WHERE profile_id = 'local-user'",
            [],
        )
        .map_err(|e| e.to_string())?;
        tx.execute(
            "DELETE FROM workspace_summaries WHERE workspace_id = 'all-conversations'",
            [],
        )
        .map_err(|e| e.to_string())?;
        let requeued_conversations = tx.execute(
            "UPDATE agent_events
                SET l1_state = 'pending', l1_error_detail = NULL
              WHERE conversation_state = 'full' AND conversation_text IS NOT NULL AND conversation_text != ''",
            [],
        ).map_err(|e| e.to_string())? as i64;
        tx.execute(
            "UPDATE agent_events SET l1_state = 'unavailable', l1_error_detail = NULL
              WHERE conversation_state != 'full' AND l1_state = 'stored'",
            [],
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(L1ResetResult {
            cleared_l1,
            cleared_derived_documents,
            requeued_conversations,
        })
    }

    pub fn local_l1_memory_snapshot(&self) -> Result<Vec<LocalMemorySnapshot>, String> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        let mut statement = conn.prepare(
            "SELECT id, source_event_key, ordinal, memory, memory_type, durability, source, session_id, user_defined, event_time, created_at, updated_at
               FROM local_memory_items ORDER BY updated_at DESC",
        ).map_err(|e| e.to_string())?;
        let rows = statement
            .query_map([], |row| {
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
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())
    }

    /// Bounded, time-windowed L1 evidence for L2 consolidation.  The caller
    /// receives the source ids as well as the text, allowing the generated
    /// document to preserve an auditable provenance graph.
    pub fn recent_l1_memories(
        &self,
        days: i64,
        limit: u32,
    ) -> Result<Vec<LocalMemorySnapshot>, String> {
        let cutoff = (chrono::Utc::now() - chrono::Duration::days(days.clamp(1, 365))).to_rfc3339();
        let conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        let mut statement = conn.prepare(
            "SELECT id, source_event_key, ordinal, memory, memory_type, durability, source, session_id, user_defined, event_time, created_at, updated_at
               FROM local_memory_items
              WHERE COALESCE(event_time, updated_at) >= ?1
              ORDER BY COALESCE(event_time, updated_at) DESC
              LIMIT ?2",
        ).map_err(|e| e.to_string())?;
        let rows = statement
            .query_map(params![cutoff, limit.min(600)], |row| {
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
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())
    }

    pub fn memory_layer_documents(
        &self,
        layer: &str,
        limit: u32,
    ) -> Result<Vec<MemoryLayerDocument>, String> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        let mut statement = conn.prepare(
            "SELECT id, layer, scope, content, state, token_estimate, source_count, window_start, window_end, created_at, published_at
               FROM memory_layer_documents WHERE layer = ?1 ORDER BY created_at DESC LIMIT ?2",
        ).map_err(|e| e.to_string())?;
        let rows = statement
            .query_map(params![layer, limit.min(50)], |row| {
                Ok(MemoryLayerDocument {
                    id: row.get(0)?,
                    layer: row.get(1)?,
                    scope: row.get(2)?,
                    content: row.get(3)?,
                    state: row.get(4)?,
                    token_estimate: row.get(5)?,
                    source_count: row.get(6)?,
                    window_start: row.get(7)?,
                    window_end: row.get(8)?,
                    created_at: row.get(9)?,
                    published_at: row.get(10)?,
                })
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())
    }

    pub fn active_memory_layer_document(
        &self,
        layer: &str,
    ) -> Result<Option<MemoryLayerDocument>, String> {
        self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?.query_row(
            "SELECT id, layer, scope, content, state, token_estimate, source_count, window_start, window_end, created_at, published_at
               FROM memory_layer_documents WHERE layer = ?1 AND state = 'published' ORDER BY published_at DESC, created_at DESC LIMIT 1",
            [layer],
            |row| Ok(MemoryLayerDocument {
                id: row.get(0)?, layer: row.get(1)?, scope: row.get(2)?, content: row.get(3)?, state: row.get(4)?,
                token_estimate: row.get(5)?, source_count: row.get(6)?, window_start: row.get(7)?, window_end: row.get(8)?,
                created_at: row.get(9)?, published_at: row.get(10)?,
            }),
        ).optional().map_err(|e| e.to_string())
    }

    pub fn save_memory_layer_document(
        &self,
        layer: &str,
        content: &str,
        state: &str,
        source_layer: &str,
        source_ids: &[String],
        window_start: Option<String>,
        window_end: Option<String>,
    ) -> Result<MemoryLayerDocument, String> {
        let source_references = source_ids
            .iter()
            .map(|source_id| (source_layer.to_string(), source_id.clone()))
            .collect::<Vec<_>>();
        self.save_memory_layer_document_with_sources(
            layer,
            content,
            state,
            &source_references,
            window_start,
            window_end,
        )
    }

    /// Persist a layered document with auditable evidence from one or more
    /// preceding layers. L3 combines published L2 summaries with a filtered
    /// selection of direct L1 evidence, so a single source layer is not enough.
    pub fn save_memory_layer_document_with_sources(
        &self,
        layer: &str,
        content: &str,
        state: &str,
        source_references: &[(String, String)],
        window_start: Option<String>,
        window_end: Option<String>,
    ) -> Result<MemoryLayerDocument, String> {
        let id = format!("{layer}:{}", uuid::Uuid::new_v4());
        let now = chrono::Utc::now().to_rfc3339();
        let published_at = (state == "published").then(|| now.clone());
        let content = strip_thinking_blocks(content);
        let token_estimate = estimate_transcript_tokens(&content);
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        if state == "published" {
            tx.execute("UPDATE memory_layer_documents SET state = 'archived' WHERE layer = ?1 AND scope = 'global' AND state = 'published'", [layer]).map_err(|e| e.to_string())?;
            mark_cloud_sync_dirty_tx(&tx, layer, &now);
        }
        tx.execute(
            "INSERT INTO memory_layer_documents
             (id, layer, scope, content, state, token_estimate, source_count, window_start, window_end, created_at, published_at)
             VALUES (?1, ?2, 'global', ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![id, layer, content.trim(), state, token_estimate, source_references.len() as i64, window_start, window_end, now, published_at],
        ).map_err(|e| e.to_string())?;
        for (source_layer, source_id) in source_references {
            tx.execute(
                "INSERT OR IGNORE INTO memory_layer_sources (document_id, source_layer, source_id) VALUES (?1, ?2, ?3)",
                params![id, source_layer, source_id],
            ).map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())?;
        Ok(MemoryLayerDocument {
            id,
            layer: layer.into(),
            scope: "global".into(),
            content: content.trim().into(),
            state: state.into(),
            token_estimate,
            source_count: source_references.len() as i64,
            window_start,
            window_end,
            created_at: now,
            published_at,
        })
    }

    /// Publishing L3 is the only operation allowed to replace the Profile
    /// used by MCP initialization. Drafts remain inert and reversible.
    /// 发布 L3 草案。`content_override` 携带用户在面板里编辑后的正文：
    /// 编辑本身不单独持久化（无版本/无中间保存），仅在发布这一刻覆盖
    /// 草案内容并随发布落盘。
    pub fn publish_memory_layer_document(
        &self,
        id: &str,
        content_override: Option<&str>,
    ) -> Result<MemoryLayerDocument, String> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        let layer: String = tx
            .query_row(
                "SELECT layer FROM memory_layer_documents WHERE id = ?1 AND state = 'draft'",
                [id],
                |row| row.get(0),
            )
            .map_err(|_| "未找到可发布的记忆草案".to_string())?;
        if layer != "l3" {
            return Err("只有 L3 Profile 草案需要人工发布".into());
        }
        if let Some(content) = content_override
            .map(str::trim)
            .filter(|text| !text.is_empty())
        {
            tx.execute(
                "UPDATE memory_layer_documents SET content = ?1 WHERE id = ?2",
                params![content, id],
            )
            .map_err(|e| e.to_string())?;
        }
        let now = chrono::Utc::now().to_rfc3339();
        tx.execute("UPDATE memory_layer_documents SET state = 'archived' WHERE layer = ?1 AND scope = 'global' AND state = 'published'", [&layer]).map_err(|e| e.to_string())?;
        tx.execute("UPDATE memory_layer_documents SET state = 'published', published_at = ?1 WHERE id = ?2", params![now, id]).map_err(|e| e.to_string())?;
        let document = tx.query_row(
            "SELECT id, layer, scope, content, state, token_estimate, source_count, window_start, window_end, created_at, published_at
               FROM memory_layer_documents WHERE id = ?1", [id], |row| Ok(MemoryLayerDocument {
                id: row.get(0)?, layer: row.get(1)?, scope: row.get(2)?, content: row.get(3)?, state: row.get(4)?, token_estimate: row.get(5)?, source_count: row.get(6)?, window_start: row.get(7)?, window_end: row.get(8)?, created_at: row.get(9)?, published_at: row.get(10)?,
            }),
        ).map_err(|e| e.to_string())?;
        tx.execute("INSERT INTO profile_summaries (profile_id, content, source_workspace_count, updated_at) VALUES ('local-user', ?1, ?2, ?3) ON CONFLICT(profile_id) DO UPDATE SET content=excluded.content, source_workspace_count=excluded.source_workspace_count, updated_at=excluded.updated_at", params![document.content, document.source_count, now]).map_err(|e| e.to_string())?;
        mark_cloud_sync_dirty_tx(&tx, &layer, &now);
        tx.commit().map_err(|e| e.to_string())?;
        Ok(document)
    }

    /// 手动编辑已发布的层级记忆文档正文（目前仅 L2 工作记忆走这条路径：
    /// L2 生成即发布、没有草案发布闸门，编辑确认后直接覆盖当前发布版，
    /// 下一次注入与 L3 草案立刻使用新内容；同步刷新 token_estimate）。
    pub fn update_published_memory_layer_content(
        &self,
        id: &str,
        content: &str,
    ) -> Result<MemoryLayerDocument, String> {
        let content = strip_thinking_blocks(content);
        if content.trim().is_empty() {
            return Err("记忆内容不能为空".into());
        }
        let token_estimate = estimate_transcript_tokens(&content);
        let conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        let updated = conn
            .execute(
                "UPDATE memory_layer_documents SET content = ?1, token_estimate = ?2 WHERE id = ?3 AND state = 'published'",
                params![content, token_estimate, id],
            )
            .map_err(|e| e.to_string())?;
        if updated == 0 {
            return Err("未找到可编辑的已发布记忆文档".into());
        }
        // 已发布正文被人工编辑 → 云端同步水位置 dirty（同一连接内直接落库，避免重入锁）。
        let now = chrono::Utc::now().to_rfc3339();
        let layer: String = conn
            .query_row(
                "SELECT layer FROM memory_layer_documents WHERE id = ?1",
                [id],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        let _ = conn.execute(
            "INSERT INTO cloud_sync_meta (object_key, revision, content_hash, sync_state, updated_at)
             VALUES (?1, 0, NULL, 'dirty', ?2)
             ON CONFLICT(object_key) DO UPDATE SET sync_state = 'dirty', updated_at = ?2",
            params![format!("{layer}:published"), now],
        );
        conn.query_row(
            "SELECT id, layer, scope, content, state, token_estimate, source_count, window_start, window_end, created_at, published_at
               FROM memory_layer_documents WHERE id = ?1", [id], |row| Ok(MemoryLayerDocument {
                id: row.get(0)?, layer: row.get(1)?, scope: row.get(2)?, content: row.get(3)?, state: row.get(4)?, token_estimate: row.get(5)?, source_count: row.get(6)?, window_start: row.get(7)?, window_end: row.get(8)?, created_at: row.get(9)?, published_at: row.get(10)?,
            }),
        ).map_err(|e| e.to_string())
    }

    /// Remove an un-published L3 document: drafts plus archived historical
    /// versions (e.g. leftovers from manual injection tests). Published
    /// Profiles are intentionally excluded so the active MCP context cannot
    /// be removed by the draft-management UI.
    pub fn delete_l3_draft(&self, id: &str) -> Result<(), String> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        let changed = tx.execute(
            "DELETE FROM memory_layer_documents WHERE id = ?1 AND layer = 'l3' AND state IN ('draft', 'archived')",
            [id],
        ).map_err(|e| e.to_string())?;
        if changed == 0 {
            return Err("未找到可删除的 L3 Profile 草案或归档版".into());
        }
        // 同步清理该草案的来源关联，避免残留孤儿记录。
        tx.execute(
            "DELETE FROM memory_layer_sources WHERE document_id = ?1",
            [id],
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn restore_local_l1_memory_snapshot(
        &self,
        memories: &[LocalMemorySnapshot],
    ) -> Result<(), String> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        let transaction = conn.transaction().map_err(|e| e.to_string())?;
        transaction
            .execute("DELETE FROM local_memory_items", [])
            .map_err(|e| e.to_string())?;
        for memory in memories {
            transaction.execute(
                "INSERT INTO local_memory_items
                    (id, source_event_key, ordinal, memory, memory_type, durability, source, session_id, user_defined, event_time, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    memory.id, memory.source_event_key, memory.ordinal, memory.memory, memory.memory_type, memory.durability,
                    memory.source, memory.session_id, memory.user_defined, memory.event_time, memory.created_at, memory.updated_at,
                ],
            ).map_err(|e| e.to_string())?;
        }
        transaction.commit().map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn search_local_l1_memories(
        &self,
        query: &str,
        limit: u32,
    ) -> Result<Vec<LocalMemory>, String> {
        self.search_local_l1_memories_scoped(query, limit, None)
    }

    /// Domain-scoped retrieval applies membership in SQLite before the bounded
    /// prefilter. Filtering the final global Top-K would make valid domain hits
    /// unreachable whenever other domains occupy the first page.
    pub fn search_local_l1_memories_scoped(
        &self,
        query: &str,
        limit: u32,
        domains: Option<&[String]>,
    ) -> Result<Vec<LocalMemory>, String> {
        self.search_local_l1_memories_filtered(query, limit, domains, None)
    }

    pub(crate) fn search_local_l1_memories_filtered(
        &self,
        query: &str,
        limit: u32,
        domains: Option<&[String]>,
        date_range: Option<&crate::memory_retrieval::date_filter::DateRange>,
    ) -> Result<Vec<LocalMemory>, String> {
        self.search_local_l1_memories_filtered_with_options(
            query, limit, domains, date_range, None, false,
        )
    }

    pub(crate) fn search_local_l1_memories_filtered_with_options(
        &self,
        query: &str,
        limit: u32,
        domains: Option<&[String]>,
        date_range: Option<&crate::memory_retrieval::date_filter::DateRange>,
        memory_types: Option<&[String]>,
        soft_user_domain_bypass: bool,
    ) -> Result<Vec<LocalMemory>, String> {
        if domains.is_some_and(|items| items.is_empty()) {
            return Ok(Vec::new());
        }
        if memory_types.is_some_and(|items| items.is_empty()) {
            return Ok(Vec::new());
        }
        let terms = keyword_terms(query);
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        // The SQL prefilter must see the same vocabulary the scorer can match:
        // keyword_score returns a positive alias-only score, so alias terms
        // join the prefilter or those rows would become unreachable.
        let normalized_query = query.to_lowercase();
        let aliases = local_search_aliases(query);
        let mut filter_terms = terms.clone();
        filter_terms.extend(aliases.iter().cloned());
        filter_terms.sort();
        filter_terms.dedup();
        let mut memories = self
            .keyword_prefilter_l1_memories(
                &filter_terms,
                domains,
                date_range,
                memory_types,
                soft_user_domain_bypass,
            )?
            .into_iter()
            .filter(|memory| {
                date_range.is_none_or(|range| {
                    range.matches(memory.event_time.as_deref(), &memory.last_update_at)
                })
            })
            .filter_map(|mut memory| {
                let score = keyword_score_prepared(&memory.memory, &normalized_query, &terms, &aliases);
                (score > 0.0).then(|| {
                    memory.score = Some(score);
                    memory
                })
            })
            .collect::<Vec<_>>();
        // Reuse the evidence score already maintained by HiveDock.  The
        // boost is intentionally small: relevance always wins over recency or
        // popularity, while durable/pinned memories break close ties.
        let ids = memories
            .iter()
            .map(|memory| memory.id.clone())
            .collect::<Vec<_>>();
        let importance = self
            .importance_records(&ids)?
            .into_iter()
            .map(|record| (record.memory_id.clone(), record))
            .collect::<HashMap<_, _>>();
        for memory in &mut memories {
            if let (Some(score), Some(record)) = (memory.score.as_mut(), importance.get(&memory.id))
            {
                *score += record.score as f64 / 10_000.0;
                if record.pinned {
                    *score += 0.015;
                }
            }
        }
        memories.sort_by(|left, right| {
            right
                .score
                .unwrap_or_default()
                .total_cmp(&left.score.unwrap_or_default())
                .then_with(|| left.id.cmp(&right.id))
        });
        memories.truncate(limit.min(100) as usize);
        Ok(memories)
    }

    /// Row cap for the SQL-side keyword prefilter.  It only guards pathological
    /// common-term queries (e.g. a frequent CJK bigram over a huge ledger);
    /// relevance ranking stays the Rust scorer's job.
    const KEYWORD_PREFILTER_ROW_CAP: i64 = 2_000;

    /// SQL-side candidate prefilter for L1 keyword search: every row whose
    /// content contains at least one term (or alias) as a substring, plus all
    /// user-defined memories.
    ///
    /// This replaced an in-memory scan of the most recent 500 auto-extracted
    /// rows, which silently made every older memory unreachable whenever the
    /// semantic sidecar was offline.  Substring LIKE keeps CJK matching exact
    /// (FTS5's default tokenizer does not segment Chinese, and the trigram
    /// tokenizer drops the common two-character words).
    fn keyword_prefilter_l1_memories(
        &self,
        terms: &[String],
        domains: Option<&[String]>,
        date_range: Option<&crate::memory_retrieval::date_filter::DateRange>,
        memory_types: Option<&[String]>,
        soft_user_domain_bypass: bool,
    ) -> Result<Vec<LocalMemory>, String> {
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        let mut conditions = String::new();
        let mut parameters: Vec<String> = Vec::new();
        for term in terms {
            if !conditions.is_empty() {
                conditions.push_str(" OR ");
            }
            // Bound parameters keep quotes out of the pattern; ESCAPE handles
            // terms that legitimately contain LIKE wildcards ('_' survives
            // keyword_terms' latin filter).
            conditions.push_str(&format!(
                "memory LIKE ?{index} ESCAPE '\\'",
                index = parameters.len() + 1
            ));
            parameters.push(format!("%{}%", like_escape(term)));
        }
        let domain_filter = domains.map(|items| {
            let placeholders = (0..items.len())
                .map(|index| format!("?{}", parameters.len() + index + 1))
                .collect::<Vec<_>>()
                .join(",");
            parameters.extend(items.iter().cloned());
            let exists = format!(
                "EXISTS (SELECT 1 FROM local_memory_domains md
                          WHERE md.memory_id = local_memory_items.id
                            AND md.domain_id IN ({placeholders}))"
            );
            if soft_user_domain_bypass {
                format!(" AND ((user_defined = 1 AND id NOT LIKE 'plaza:%') OR {exists})")
            } else {
                format!(" AND {exists}")
            }
        }).unwrap_or_default();
        let type_filter_sql = memory_types.map(|items| {
            let expanded = expand_memory_type_sql_values(items);
            let placeholders = (0..expanded.len())
                .map(|index| format!("?{}", parameters.len() + index + 1))
                .collect::<Vec<_>>()
                .join(",");
            parameters.extend(expanded.into_iter().map(str::to_string));
            format!(" AND lower(memory_type) IN ({placeholders})")
        }).unwrap_or_default();
        // Wrap date filter OUTSIDE `(user_defined = 1 OR (...))` so manual
        // memories outside the requested window never leak into date queries.
        let mut date_filter_sql = String::new();
        if let Some(range) = date_range {
            let (from_sql, to_sql) = range.sql_window();
            if let Some(from_bound) = from_sql {
                date_filter_sql.push_str(&format!(
                    " AND COALESCE(NULLIF(event_time, ''), updated_at) >= ?{}",
                    parameters.len() + 1
                ));
                parameters.push(from_bound);
            }
            if let Some(to_bound) = to_sql {
                date_filter_sql.push_str(&format!(
                    " AND COALESCE(NULLIF(event_time, ''), updated_at) < ?{}",
                    parameters.len() + 1
                ));
                parameters.push(to_bound);
            }
        }
        let sql = format!(
            "SELECT id, memory, memory_type, durability, user_defined, updated_at, event_time
               FROM local_memory_items
              WHERE (user_defined = 1 OR ({conditions})){domain_filter}{type_filter_sql}{date_filter_sql}
              ORDER BY user_defined DESC, updated_at DESC, id ASC
              LIMIT {cap}",
            conditions = conditions,
            domain_filter = domain_filter,
            type_filter_sql = type_filter_sql,
            date_filter_sql = date_filter_sql,
            cap = Self::KEYWORD_PREFILTER_ROW_CAP
        );
        self.with_read_connection(|conn| {
            let mut statement = conn.prepare(&sql).map_err(|e| e.to_string())?;
            let rows = statement.query_map(
                rusqlite::params_from_iter(parameters.iter()),
                |row| Ok(LocalMemory {
                    id: row.get(0)?,
                    memory: row.get(1)?,
                    memory_type: row.get(2)?,
                    durability: row.get(3)?,
                    user_defined: row.get::<_, i64>(4)? != 0,
                    last_update_at: row.get(5)?,
                    event_time: row.get(6)?,
                    score: None,
                }),
            ).map_err(|e| e.to_string())?;
            rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
        })
    }

    /// Chronological newest-first listing for date-only recall (empty `query`
    /// with at least one `date_from`/`date_to` bound).
    pub(crate) fn list_l1_memories_by_date(
        &self,
        date_range: Option<&crate::memory_retrieval::date_filter::DateRange>,
        domains: Option<&[String]>,
        memory_types: Option<&[String]>,
        soft_user_domain_bypass: bool,
        limit: u32,
    ) -> Result<Vec<LocalMemory>, String> {
        if domains.is_some_and(|items| items.is_empty()) {
            return Ok(Vec::new());
        }
        if memory_types.is_some_and(|items| items.is_empty()) {
            return Ok(Vec::new());
        }
        let mut clauses = Vec::new();
        let mut parameters: Vec<String> = Vec::new();
        if let Some(items) = domains {
            let placeholders = (0..items.len())
                .map(|index| format!("?{}", parameters.len() + index + 1))
                .collect::<Vec<_>>()
                .join(",");
            parameters.extend(items.iter().cloned());
            let exists = format!(
                "EXISTS (SELECT 1 FROM local_memory_domains md
                         WHERE md.memory_id = local_memory_items.id
                           AND md.domain_id IN ({placeholders}))"
            );
            if soft_user_domain_bypass {
                clauses.push(format!("((user_defined = 1 AND id NOT LIKE 'plaza:%') OR {exists})"));
            } else {
                clauses.push(exists);
            }
        }
        if let Some(items) = memory_types {
            let expanded = expand_memory_type_sql_values(items);
            let placeholders = (0..expanded.len())
                .map(|index| format!("?{}", parameters.len() + index + 1))
                .collect::<Vec<_>>()
                .join(",");
            parameters.extend(expanded.into_iter().map(str::to_string));
            clauses.push(format!("lower(memory_type) IN ({placeholders})"));
        }
        if let Some(date_range) = date_range {
            let (from_sql, to_sql) = date_range.sql_window();
            if let Some(from_bound) = from_sql {
                clauses.push(format!(
                    "COALESCE(NULLIF(event_time, ''), updated_at) >= ?{}",
                    parameters.len() + 1
                ));
                parameters.push(from_bound);
            }
            if let Some(to_bound) = to_sql {
                clauses.push(format!(
                    "COALESCE(NULLIF(event_time, ''), updated_at) < ?{}",
                    parameters.len() + 1
                ));
                parameters.push(to_bound);
            }
        }
        let where_sql = if clauses.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", clauses.join(" AND "))
        };
        let sql = format!(
            "SELECT id, memory, memory_type, durability, user_defined, updated_at, event_time
               FROM local_memory_items
              {where_sql}
              ORDER BY COALESCE(NULLIF(event_time, ''), updated_at) DESC, updated_at DESC, id ASC
              LIMIT {cap}",
            cap = Self::KEYWORD_PREFILTER_ROW_CAP
        );
        let mut memories = self.with_read_connection(|conn| {
            let mut statement = conn.prepare(&sql).map_err(|e| e.to_string())?;
            let rows = statement.query_map(
                rusqlite::params_from_iter(parameters.iter()),
                |row| Ok(LocalMemory {
                    id: row.get(0)?,
                    memory: row.get(1)?,
                    memory_type: row.get(2)?,
                    durability: row.get(3)?,
                    user_defined: row.get::<_, i64>(4)? != 0,
                    last_update_at: row.get(5)?,
                    event_time: row.get(6)?,
                    score: None,
                }),
            ).map_err(|e| e.to_string())?;
            rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
        })?;
        memories.retain(|memory| {
            date_range.is_none_or(|r| r.matches(memory.event_time.as_deref(), &memory.last_update_at))
        });
        memories.sort_by(|left, right| {
            let left_key = crate::memory_retrieval::date_filter::effective_sort_key(
                left.event_time.as_deref(),
                &left.last_update_at,
            );
            let right_key = crate::memory_retrieval::date_filter::effective_sort_key(
                right.event_time.as_deref(),
                &right.last_update_at,
            );
            right_key
                .cmp(&left_key)
                .then_with(|| right.last_update_at.cmp(&left.last_update_at))
                .then_with(|| left.id.cmp(&right.id))
        });
        memories.truncate(limit.clamp(1, 100) as usize);
        Ok(memories)
    }

    pub fn update_local_l1_memory(&self, id: &str, content: &str) -> Result<(), String> {
        if content.trim().is_empty() {
            return Err("记忆内容不能为空".into());
        }
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction().map_err(|error| error.to_string())?;
        let now = chrono::Utc::now().to_rfc3339();
        let changed = tx.execute(
            "UPDATE local_memory_items SET memory = ?1, updated_at = ?2, origin_device = NULL WHERE id = ?3",
            params![content.trim(), now, id],
        ).map_err(|error| error.to_string())?;
        if changed == 0 { return Err("未找到本地记忆".into()); }
        // Content and its preservation intent must become visible together:
        // background transcript refreshes may otherwise replace an unmarked edit.
        refinement::mark_edited(&tx, id, &now)?;
        tx.commit().map_err(|error| error.to_string())
    }

    /// 删除一条 L1 记忆。自定义记忆（user_defined=1）仅本地删除——跨设备
    /// 传播由云同步的 `l1-user:` 墓碑负责。自动提取记忆（user_defined=0，
    /// 含他机镜像）的删除是**用户决策**：本地删行之外还要落 `l1-auto:`
    /// 墓碑，经云保险库传播到所有设备——无论各设备持有的是本机提取还是
    /// 镜像副本，下一轮同步全部删除，重新提取/重新镜像都不复活。
    /// 行不存在时若 id 属于提取线（local-l1: / local-import: / 镜像）仍落
    /// 墓碑（删除意图对即将到来的镜像同样有效）。
    pub fn delete_local_l1_memory(&self, id: &str) -> Result<(), String> {
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(|error| error.to_string())?;
        let user_defined: Option<i64> = tx.query_row(
            "SELECT user_defined FROM local_memory_items WHERE id = ?1", [id], |row| row.get(0),
        ).optional().map_err(|error| error.to_string())?;
        if user_defined == Some(1) {
            tx.execute("DELETE FROM local_memory_items WHERE id = ?1", [id]).map_err(|error| error.to_string())?;
        } else if user_defined == Some(0) || !id.starts_with("local-user") {
            // Resolve inherited sources before the L1's provenance is cascaded.
            let keys = if user_defined == Some(0) {
                conversation_purge::keys_for_memory(&tx, id)?.into_iter().collect()
            } else {
                HashSet::new()
            };
            l1_sync::mark_deleted(&tx, id, &chrono::Utc::now().to_rfc3339())?;
            conversation_purge::purge_unreferenced(&tx, &keys)?;
        } else {
            return Err("未找到本地记忆".into());
        }
        tx.commit().map_err(|error| error.to_string())
    }

    pub fn delete_local_l1_memories_batch(&self, ids: &[String]) -> Result<BatchDeleteResult, String> {
        if ids.is_empty() {
            return Err("请至少选择一条要删除的记忆".into());
        }
        if ids.len() > 1_000 {
            return Err("单次批量删除最多支持 1000 条记忆".into());
        }
        let mut seen = HashSet::new();
        let unique: Vec<&str> = ids.iter().map(String::as_str).map(str::trim)
            .filter(|id| !id.is_empty() && seen.insert(*id))
            .collect();
        if unique.is_empty() {
            return Err("请至少选择一条有效的记忆 ID".into());
        }
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|error| error.to_string())?;
        let now = chrono::Utc::now().to_rfc3339();
        let mut result = BatchDeleteResult { deleted: 0, skipped_plaza: 0, not_found: 0 };
        let mut all_keys: HashSet<String> = HashSet::new();
        for id in unique {
            if is_plaza_memory_id(id) {
                result.skipped_plaza += 1;
                continue;
            }
            let user_defined: Option<i64> = tx.query_row(
                "SELECT user_defined FROM local_memory_items WHERE id = ?1", [id], |row| row.get(0),
            ).optional().map_err(|error| error.to_string())?;
            match user_defined {
                Some(1) => {
                    tx.execute("DELETE FROM local_memory_items WHERE id = ?1", [id])
                        .map_err(|error| error.to_string())?;
                    result.deleted += 1;
                }
                Some(0) => {
                    all_keys.extend(conversation_purge::keys_for_memory(&tx, id)?);
                    l1_sync::mark_deleted(&tx, id, &now)?;
                    result.deleted += 1;
                }
                _ => {
                    result.not_found += 1;
                }
            }
        }
        if !all_keys.is_empty() {
            conversation_purge::purge_unreferenced(&tx, &all_keys)?;
        }
        tx.commit().map_err(|error| error.to_string())?;
        Ok(result)
    }

    pub fn preview_delete_local_l1_by_filter(
        &self,
        domain_id: Option<&str>,
        memory_type: Option<&str>,
    ) -> Result<FilterDeletePreview, String> {
        let (domain, canonical_type) = normalize_filter_delete_args(domain_id, memory_type)?;
        let (where_sql, params) = build_filter_delete_where(domain, canonical_type);
        self.with_read_connection(|conn| {
            let sql = format!(
                "SELECT
                    COUNT(*) FILTER (WHERE m.user_defined = 0 AND m.id NOT LIKE 'plaza:%'),
                    COUNT(*) FILTER (WHERE m.user_defined = 1 AND m.id NOT LIKE 'plaza:%'),
                    COUNT(*) FILTER (WHERE m.id LIKE 'plaza:%')
                 FROM local_memory_items m
                 WHERE {where_sql}"
            );
            conn.query_row(&sql, rusqlite::params_from_iter(params.iter()), |row| {
                let auto_count = row.get::<_, i64>(0)? as u32;
                let user_defined_count = row.get::<_, i64>(1)? as u32;
                let plaza_excluded_count = row.get::<_, i64>(2)? as u32;
                Ok(FilterDeletePreview {
                    total_matched: auto_count + user_defined_count,
                    auto_count,
                    user_defined_count,
                    plaza_excluded_count,
                })
            }).map_err(|error| error.to_string())
        })
    }

    pub fn delete_local_l1_memories_by_filter(
        &self,
        domain_id: Option<&str>,
        memory_type: Option<&str>,
        include_user_defined: bool,
    ) -> Result<BatchDeleteResult, String> {
        let (domain, canonical_type) = normalize_filter_delete_args(domain_id, memory_type)?;
        let (where_sql, params) = build_filter_delete_where(domain, canonical_type);
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|error| error.to_string())?;
        let plaza_sql = format!(
            "SELECT COUNT(*) FROM local_memory_items m WHERE ({where_sql}) AND m.id LIKE 'plaza:%'"
        );
        let skipped_plaza = tx.query_row(
            &plaza_sql,
            rusqlite::params_from_iter(params.iter()),
            |row| row.get::<_, i64>(0),
        ).map_err(|error| error.to_string())? as u32;

        let extra_user = if include_user_defined { "" } else { " AND m.user_defined = 0" };
        let select_sql = format!(
            "SELECT m.id, m.user_defined FROM local_memory_items m
             WHERE ({where_sql}) AND m.id NOT LIKE 'plaza:%'{extra_user}"
        );
        let targets: Vec<(String, i64)> = {
            let mut stmt = tx.prepare(&select_sql).map_err(|error| error.to_string())?;
            let rows = stmt.query_map(
                rusqlite::params_from_iter(params.iter()),
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
            ).map_err(|error| error.to_string())?;
            rows.collect::<Result<Vec<_>, _>>().map_err(|error| error.to_string())?
        };
        let now = chrono::Utc::now().to_rfc3339();
        let mut deleted = 0u32;
        let mut all_keys: HashSet<String> = HashSet::new();
        for (id, user_defined) in targets {
            if user_defined == 1 {
                tx.execute("DELETE FROM local_memory_items WHERE id = ?1", [&id])
                    .map_err(|error| error.to_string())?;
            } else {
                all_keys.extend(conversation_purge::keys_for_memory(&tx, &id)?);
                l1_sync::mark_deleted(&tx, &id, &now)?;
            }
            deleted += 1;
        }
        if !all_keys.is_empty() {
            conversation_purge::purge_unreferenced(&tx, &all_keys)?;
        }
        tx.commit().map_err(|error| error.to_string())?;
        Ok(BatchDeleteResult { deleted, skipped_plaza, not_found: 0 })
    }

    /// 已墓碑（用户决策删除）的 L1 记忆 id 集合：提取写入与镜像应用都
    /// 用它挡住复活。
    pub fn tombstoned_l1_ids(&self) -> Result<std::collections::HashSet<String>, String> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        l1_sync::tombstoned_ids(&conn)
    }

    /// 原子地应用远端自动记忆删除：首次登记或清理旧残留时返回 true。
    /// 已存在的标记也重新检查删行，修复旧版本中断后留下的活动记录。
    pub fn apply_l1_deletion_tombstone(&self, memory_id: &str) -> Result<bool, String> {
        Ok(self.apply_l1_deletion_tombstones(&[memory_id.to_string()])? > 0)
    }

    /// 用户手动添加的自定义 L1 记忆：固定 long_term，标记 user_defined，
    /// 自动整理（BGE 巩固）与 L1 重建都必须跳过；删改只能由用户在面板
    /// 手动执行。scope 区分归属层级（l2 工作记忆 / l3 长期 Profile），
    /// id 用 `local-user-{scope}:` 前缀，与自动提取（local-l1:）和导入
    /// （local-import:）区分。
    pub fn add_user_defined_l1_memory(
        &self,
        content: &str,
        memory_type: &str,
        scope: &str,
    ) -> Result<LocalMemory, String> {
        let content = content.trim();
        if content.is_empty() {
            return Err("自定义记忆内容不能为空".into());
        }
        let memory_type = normalize_l1_memory_type(memory_type);
        if memory_type == "summary" {
            return Err("自定义记忆不支持 summary 类型，请选择 fact / decision / constraint / preference / open_item".into());
        }
        let scope = match scope {
            "l2" => "l2",
            _ => "l3",
        };
        let now = chrono::Utc::now().to_rfc3339();
        let digest = Sha256::digest(format!("user-defined:{scope}:{now}").as_bytes());
        let id = format!("local-user-{scope}:{}", hex(&digest)[..24].to_string());
        let source_event_key = format!("user-defined:{id}");
        let session_id = format!("user-defined:{scope}");
        let auto_pin = matches!(memory_type, "constraint" | "preference_candidate");
        {
            let mut conn = self
                .conn
                .lock()
                .map_err(|_| "telemetry store lock poisoned".to_string())?;
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            tx.execute(
                "INSERT INTO local_memory_items
                    (id, source_event_key, ordinal, memory, memory_type, durability, source, session_id, user_defined, event_time, created_at, updated_at)
                 VALUES (?1, ?2, 0, ?3, ?4, 'long_term', 'user', ?5, 1, ?6, ?6, ?6)",
                params![id, source_event_key, content, memory_type, session_id, now],
            )
            .map_err(|e| e.to_string())?;
            if auto_pin {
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
            id,
            memory: content.to_string(),
            memory_type: memory_type.to_string(),
            durability: "long_term".to_string(),
            user_defined: true,
            last_update_at: now.clone(),
            event_time: Some(now),
            score: None,
        })
    }

    /// 按归属层级返回用户自定义 L1 记忆（不受时间窗限制）：注入与
    /// 整理证据都要强制携带，确保用户手写的长期约束不会被窗口或类型
    /// 筛选掉。旧版无层级前缀的 `local-user:` 条目视为 l3（长期 Profile）。
    pub fn user_defined_l1_memories_for_scope(
        &self,
        scope: &str,
    ) -> Result<Vec<LocalMemorySnapshot>, String> {
        self.user_defined_l1_memories().map(|items| {
            items
                .into_iter()
                .filter(|item| user_defined_memory_scope(&item.id) == scope)
                .collect()
        })
    }

    /// 全部用户自定义 L1 记忆（不受时间窗限制）：注入与整理证据都要
    /// 强制携带，确保用户手写的长期约束不会被窗口或类型筛选掉。
    pub fn user_defined_l1_memories(&self) -> Result<Vec<LocalMemorySnapshot>, String> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        let mut statement = conn.prepare(
            "SELECT id, source_event_key, ordinal, memory, memory_type, durability, source, session_id, user_defined, event_time, created_at, updated_at
               FROM local_memory_items
              WHERE user_defined = 1
              ORDER BY created_at ASC",
        ).map_err(|e| e.to_string())?;
        let rows = statement
            .query_map([], |row| {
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
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())
    }
}
