//! Cloud vault sync metadata, conflict storage, peer L1 mirroring, and remote usage totals.

use super::*;

impl TelemetryStore {
    /// 云端记忆库：列出全部同步水位行（object_key, revision, content_hash, sync_state, updated_at）。
    pub fn cloud_sync_meta_rows(
        &self,
    ) -> Result<Vec<(String, i64, Option<String>, String, Option<String>)>, String> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        let mut stmt = conn
            .prepare("SELECT object_key, revision, content_hash, sync_state, updated_at FROM cloud_sync_meta")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())
    }

    /// 云端记忆库：按 id 查找用户自定义 L1（远端落地前的本地比对）。
    pub fn find_user_defined_l1(&self, id: &str) -> Result<Option<LocalMemorySnapshot>, String> {
        self.user_defined_l1_memories()
            .map(|items| items.into_iter().find(|item| item.id == id))
    }

    /// 云端记忆库：读取某对象 key 的同步水位行。
    pub fn cloud_sync_meta_row(
        &self,
        object_key: &str,
    ) -> Result<Option<(i64, Option<String>, String, Option<String>)>, String> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        conn.query_row(
            "SELECT revision, content_hash, sync_state, updated_at FROM cloud_sync_meta WHERE object_key = ?1",
            [object_key],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()
        .map_err(|e| e.to_string())
    }

    /// 云端记忆库：同步成功后回填水位（置 clean 或 conflict）。
    pub fn cloud_sync_meta_set(
        &self,
        object_key: &str,
        revision: i64,
        content_hash: Option<&str>,
        sync_state: &str,
    ) -> Result<(), String> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        let now = chrono::Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO cloud_sync_meta (object_key, revision, content_hash, sync_state, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(object_key) DO UPDATE SET revision = ?2, content_hash = ?3, sync_state = ?4, updated_at = ?5",
            params![object_key, revision, content_hash, sync_state, now],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Stores the last common version of an object locally.  This is never
    /// uploaded; it exists solely so a simultaneous edit can be resolved with
    /// an honest three-way comparison instead of a timestamp guess.
    pub fn cloud_sync_snapshot_set(
        &self,
        object_key: &str,
        revision: i64,
        content_hash: Option<&str>,
        content: Option<&str>,
    ) -> Result<(), String> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        conn.execute(
            "INSERT INTO cloud_sync_snapshots (object_key, revision, content_hash, content, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(object_key) DO UPDATE SET revision = ?2, content_hash = ?3, content = ?4, updated_at = ?5",
            params![object_key, revision, content_hash, content, chrono::Utc::now().to_rfc3339()],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn cloud_sync_snapshot_content(&self, object_key: &str) -> Result<Option<String>, String> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        conn.query_row(
            "SELECT content FROM cloud_sync_snapshots WHERE object_key = ?1",
            [object_key],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())
    }

    pub fn cloud_sync_conflict_upsert(&self, conflict: &CloudSyncConflict) -> Result<(), String> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        conn.execute(
            "INSERT INTO cloud_sync_conflicts
               (object_key, object_kind, base_content, local_content, remote_content, local_memory_type,
                remote_memory_type, remote_revision, remote_content_hash, local_updated_at, remote_updated_at, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(object_key) DO UPDATE SET
               object_kind = ?2, base_content = ?3, local_content = ?4, remote_content = ?5,
               local_memory_type = ?6, remote_memory_type = ?7, remote_revision = ?8,
               remote_content_hash = ?9, local_updated_at = ?10, remote_updated_at = ?11, created_at = ?12",
            params![
                conflict.object_key, conflict.object_kind, conflict.base_content, conflict.local_content,
                conflict.remote_content, conflict.local_memory_type, conflict.remote_memory_type,
                conflict.remote_revision, conflict.remote_content_hash, conflict.local_updated_at,
                conflict.remote_updated_at, conflict.created_at,
            ],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn cloud_sync_conflicts(&self) -> Result<Vec<CloudSyncConflict>, String> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        let mut stmt = conn.prepare(
            "SELECT object_key, object_kind, base_content, local_content, remote_content, local_memory_type,
                    remote_memory_type, remote_revision, remote_content_hash, local_updated_at,
                    remote_updated_at, created_at
               FROM cloud_sync_conflicts ORDER BY created_at DESC",
        ).map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |row| {
                Ok(CloudSyncConflict {
                    object_key: row.get(0)?,
                    object_kind: row.get(1)?,
                    base_content: row.get(2)?,
                    local_content: row.get(3)?,
                    remote_content: row.get(4)?,
                    local_memory_type: row.get(5)?,
                    remote_memory_type: row.get(6)?,
                    remote_revision: row.get(7)?,
                    remote_content_hash: row.get(8)?,
                    local_updated_at: row.get(9)?,
                    remote_updated_at: row.get(10)?,
                    created_at: row.get(11)?,
                })
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())
    }

    pub fn cloud_sync_conflict_get(
        &self,
        object_key: &str,
    ) -> Result<Option<CloudSyncConflict>, String> {
        Ok(self
            .cloud_sync_conflicts()?
            .into_iter()
            .find(|item| item.object_key == object_key))
    }

    pub fn cloud_sync_conflict_delete(&self, object_key: &str) -> Result<(), String> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        conn.execute(
            "DELETE FROM cloud_sync_conflicts WHERE object_key = ?1",
            [object_key],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// 云端记忆库：本地最高对齐修订号，作为增量拉取水位线。
    pub fn cloud_sync_max_revision(&self) -> Result<i64, String> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        conn.query_row(
            "SELECT COALESCE(MAX(revision), 0) FROM cloud_sync_meta",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())
    }

    /// 云端拉取落地：写入某层的发布版正文。本地已有发布版则覆盖；
    /// 没有则新建一条 published 文档（新设备首次拉取）。
    /// 与本地发布走同一语义：token_estimate 重算，L3 同步镜像 profile_summaries。
    /// 应用对端 L2/L3 来源证据：整体替换来源引用与窗口/时间元数据。
    pub fn apply_layer_provenance(
        &self,
        layer: &str,
        provenance: &CloudLayerProvenance,
    ) -> Result<(), String> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        let doc_id: Option<String> = tx
            .query_row(
                "SELECT id FROM memory_layer_documents WHERE layer = ?1 AND state = 'published' ORDER BY published_at DESC LIMIT 1",
                [layer],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let Some(doc_id) = doc_id else { return Ok(()) };
        tx.execute(
            "UPDATE memory_layer_documents
                SET source_count = ?2, window_start = ?3, window_end = ?4,
                    created_at = ?5, published_at = COALESCE(?6, published_at)
              WHERE id = ?1",
            params![
                doc_id, provenance.source_count,
                provenance.window_start.clone(), provenance.window_end.clone(),
                provenance.created_at.clone(), provenance.published_at.clone(),
            ],
        )
        .map_err(|e| e.to_string())?;
        tx.execute("DELETE FROM memory_layer_sources WHERE document_id = ?1", [&doc_id])
            .map_err(|e| e.to_string())?;
        for source in &provenance.sources {
            tx.execute(
                "INSERT OR IGNORE INTO memory_layer_sources (document_id, source_layer, source_id)
                 VALUES (?1, ?2, ?3)",
                params![doc_id, source.layer, source.id],
            )
            .map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())
    }

    pub fn upsert_published_layer_content(&self, layer: &str, content: &str) -> Result<(), String> {
        let content = strip_thinking_blocks(content);
        if content.trim().is_empty() {
            return Err("拉取到的记忆内容为空".into());
        }
        let token_estimate = estimate_transcript_tokens(&content);
        let now = chrono::Utc::now().to_rfc3339();
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        let existing_id: Option<String> = tx
            .query_row(
                "SELECT id FROM memory_layer_documents WHERE layer = ?1 AND state = 'published' ORDER BY published_at DESC LIMIT 1",
                [layer],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        match existing_id {
            Some(id) => {
                tx.execute(
                    "UPDATE memory_layer_documents SET content = ?1, token_estimate = ?2 WHERE id = ?3",
                    params![content, token_estimate, id],
                )
                .map_err(|e| e.to_string())?;
            }
            None => {
                tx.execute(
                    "INSERT INTO memory_layer_documents (id, layer, scope, content, state, token_estimate, source_count, created_at, published_at)
                     VALUES (?1, ?2, 'global', ?3, 'published', ?4, 0, ?5, ?5)",
                    params![format!("cloud-sync-{layer}"), layer, content, token_estimate, now],
                )
                .map_err(|e| e.to_string())?;
            }
        }
        if layer == "l3" {
            tx.execute(
                "INSERT INTO profile_summaries (profile_id, content, source_workspace_count, updated_at) VALUES ('local-user', ?1, 0, ?2)
                 ON CONFLICT(profile_id) DO UPDATE SET content=excluded.content, source_workspace_count=excluded.source_workspace_count, updated_at=excluded.updated_at",
                params![content, now],
            )
            .map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())?;
        Ok(())
    }

    /// 云端记忆库：按 id upsert 一条远端拉回的用户自定义 L1。
    /// 保持 user_defined=1 与 long_term 语义，与 add_user_defined_l1_memory
    /// 同一字段布局；id 来自源设备，本地已存在则仅更新内容与时间戳。
    pub fn upsert_synced_l1_memory(
        &self,
        id: &str,
        memory: &str,
        memory_type: &str,
        updated_at: &str,
    ) -> Result<(), String> {
        self.upsert_synced_l1_memory_with_domains(id, memory, memory_type, updated_at, None)
    }

    pub fn upsert_synced_l1_memory_with_domains(
        &self,
        id: &str,
        memory: &str,
        memory_type: &str,
        updated_at: &str,
        domains: Option<&[CloudMemoryDomainLink]>,
    ) -> Result<(), String> {
        self.upsert_synced_l1_memory_full(id, memory, memory_type, updated_at, domains, None, None)
    }

    /// event_time/created_at 缺省时回退到 updated_at（旧载荷语义）。
    pub fn upsert_synced_l1_memory_full(
        &self,
        id: &str,
        memory: &str,
        memory_type: &str,
        updated_at: &str,
        domains: Option<&[CloudMemoryDomainLink]>,
        event_time: Option<&str>,
        created_at: Option<&str>,
    ) -> Result<(), String> {
        let memory_type = normalize_l1_memory_type(memory_type);
        if memory.trim().is_empty() {
            return Err("拉取到的自定义记忆内容为空".into());
        }
        let source_event_key = format!("user-defined:{id}");
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        let transaction = conn.transaction().map_err(|e| e.to_string())?;
        transaction.execute(
            "INSERT INTO local_memory_items
                (id, source_event_key, ordinal, memory, memory_type, durability, source, session_id, user_defined, event_time, created_at, updated_at)
             VALUES (?1, ?2, 0, ?3, ?4, 'long_term', 'user', ?5, 1, ?6, COALESCE(?7, ?8), ?8)
             ON CONFLICT(id) DO UPDATE SET memory = ?3, memory_type = ?4, updated_at = ?8,
               event_time = COALESCE(?6, local_memory_items.event_time),
               created_at = COALESCE(?7, local_memory_items.created_at)",
            params![id, source_event_key, memory.trim(), memory_type, format!("user-defined:{}", user_defined_memory_scope(id)), event_time, created_at, updated_at],
        )
        .map_err(|e| e.to_string())?;
        cloud_domains::apply_cloud_domains(
            &transaction, id, domains, memory.trim(), memory_type, "long_term",
        )?;
        transaction.commit().map_err(|e| e.to_string())
    }

    /// 云端记忆库：墓碑落地——删除本地对应的用户自定义 L1。
    /// 仅 user_defined=1 条目可被远端删除传播，其余（自动提取/导入）不动。
    pub fn delete_synced_l1_memory(&self, id: &str) -> Result<bool, String> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        let deleted = conn
            .execute(
                "DELETE FROM local_memory_items WHERE id = ?1 AND user_defined = 1",
                [id],
            )
            .map_err(|e| e.to_string())?;
        Ok(deleted > 0)
    }

    /// 云端记忆库：导出本机全部自动提取记忆，保留原始作用域标签。
    /// `l1-auto-agg:{device}` 包含 session / short_term / long_term，
    /// 仅按来源排除其他设备的镜像，避免同一批数据在设备间重复广播。
    pub fn exportable_extracted_l1_memories(
        &self,
    ) -> Result<Vec<CloudL1Memory>, String> {
        Ok(self.extracted_l1_sync_snapshot()?.memories)
    }

    /// 云端记忆库：把某台设备的提取记忆聚合镜像到本地（只读对端数据）。
    /// · 新行按源 id 插入并标记 `origin_device`，参与本机的检索与注入；
    /// · 已有镜像行仅刷新内容；与本地行撞 id 时（两台机器对同一份转录
    ///   各自提取，id 是 event_key+ordinal 的确定性哈希）绝不覆盖本地行；
    /// · 聚合中已消失的 id（对端删除或重整理）在本地同步修剪。
    /// 返回 (刷新/落地的镜像条数, 修剪条数)。
    pub fn sync_peer_extracted_l1(
        &self,
        origin_device: &str,
        rows: &[CloudL1Memory],
    ) -> Result<(usize, usize), String> {
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        // Acquire the writer before reading deletion intent. A concurrent
        // archive either finishes before this filter or runs after this import.
        let transaction = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|error| error.to_string())?;
        let tombstoned = l1_sync::tombstoned_ids(&transaction)?;
        let repaired = l1_sync::prune_deleted_rows(&transaction)?;
        let rows: Vec<CloudL1Memory> = rows.iter()
            .filter(|row| !tombstoned.contains(&row.id)).cloned().collect();
        let mut landed = 0usize;
        for row in &rows {
            // INSERT OR IGNORE 同时兜底 id 主键与 UNIQUE(source_event_key,
            // ordinal) 两类冲突；随后的 UPDATE 只认 origin_device 匹配的
            // 镜像行，本地提取与自定义行天然不可触碰。
            transaction
                .execute(
                    "INSERT OR IGNORE INTO local_memory_items
                        (id, source_event_key, ordinal, memory, memory_type, durability, source, session_id, user_defined, origin_device, event_time, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0, ?9, ?10, ?11, ?12)",
                    params![
                        row.id,
                        row.source_event_key,
                        row.ordinal,
                        row.memory,
                        row.memory_type,
                        row.durability,
                        row.source,
                        row.session_id,
                        origin_device,
                        row.event_time,
                        row.created_at,
                        row.updated_at
                    ],
                )
                .map_err(|e| e.to_string())?;
            let updated = transaction
                .execute(
                    "UPDATE local_memory_items
                        SET memory = ?2, memory_type = ?3, durability = ?4, updated_at = ?5
                      WHERE id = ?1 AND origin_device = ?6",
                    params![
                        row.id,
                        row.memory,
                        row.memory_type,
                        row.durability,
                        row.updated_at,
                        origin_device
                    ],
                )
                .map_err(|e| e.to_string())?;
            landed += updated;
            if updated > 0 {
                // Only explicit receiver-side decisions can outrank the source. Older
                // imports stamped checkpoints with receive time, which is not a retag.
                let hash = memory_domain_content_hash(&row.memory, &row.memory_type, &row.durability);
                let local_at: Option<String> = transaction.query_row(
                    "SELECT r.classified_at FROM cloud_domain_retags r
                       JOIN memory_domain_classification_state s ON s.memory_id = r.memory_id
                      WHERE r.memory_id = ?1 AND s.content_hash = ?2",
                    params![row.id, hash], |result| result.get(0),
                ).optional().map_err(|e| e.to_string())?;
                // Legacy payloads without a source checkpoint remain authoritative.
                let receiver_newer = match (local_at.as_deref(), row.classified_at.as_deref()) {
                    (Some(local), Some(remote)) => {
                        cloud_domains::domain_timestamp(local)? > cloud_domains::domain_timestamp(remote)?
                    }
                    _ => false,
                };
                if !receiver_newer {
                    cloud_domains::apply_cloud_l1_domains(&transaction, row)?;
                }
            } else if row.domains.as_ref().is_some_and(|domains| !domains.is_empty())
                || row.classified_at.is_some()
            {
                // Identical local extractions may already have automatic fallback tags.
                // Fill those too, but preserve manual tags and completed local decisions.
                let hash = memory_domain_content_hash(&row.memory, &row.memory_type, &row.durability);
                let can_fill: bool = transaction.query_row(
                    "SELECT EXISTS(SELECT 1 FROM local_memory_items m
                      WHERE m.id = ?1 AND m.memory = ?2 AND m.memory_type = ?3
                        AND m.durability = ?4 AND m.user_defined = 0
                        AND NOT EXISTS(SELECT 1 FROM local_memory_domains md
                                        WHERE md.memory_id = m.id AND md.source IN ('manual', 'backfill'))
                        AND NOT EXISTS(SELECT 1 FROM memory_domain_classification_state s
                                        WHERE s.memory_id = m.id AND s.content_hash = ?5))",
                    params![row.id, row.memory, row.memory_type, row.durability, hash],
                    |result| result.get(0),
                ).map_err(|e| e.to_string())?;
                if can_fill {
                    cloud_domains::apply_cloud_l1_domains(&transaction, row)?;
                    landed += 1;
                }
            }
        }
        let mirrored: Vec<String> = {
            let mut statement = transaction
                .prepare(
                    "SELECT id FROM local_memory_items WHERE origin_device = ?1",
                )
                .map_err(|e| e.to_string())?;
            let ids = statement
                .query_map([origin_device], |row| row.get(0))
                .map_err(|e| e.to_string())?;
            ids.collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?
        };
        let incoming: std::collections::HashSet<&str> =
            rows.iter().map(|row| row.id.as_str()).collect();
        let mut pruned = repaired;
        for id in mirrored {
            if !incoming.contains(id.as_str()) {
                pruned += transaction
                    .execute(
                        "DELETE FROM local_memory_items WHERE id = ?1 AND origin_device = ?2",
                        params![id, origin_device],
                    )
                    .map_err(|e| e.to_string())?;
            }
        }
        transaction.commit().map_err(|e| e.to_string())?;
        Ok((landed, pruned))
    }

    /// 云端记忆库：按 LIKE 模式清除同步水位（设备身份轮换后重新对齐用）。
    pub fn clear_cloud_sync_meta_like(&self, pattern: &str) -> Result<(), String> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        conn.execute("DELETE FROM cloud_sync_meta WHERE object_key LIKE ?1", [pattern])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// 云端记忆库：清除 `l1-auto-agg:*` 对象的同步水位。L1 重提取会把
    /// 镜像行（user_defined=0）一并清掉，水位若不清，下一轮会因
    /// 「远端哈希未变」跳过应用，镜像就再也回不来了。
    pub fn clear_l1_auto_agg_sync_meta(&self) -> Result<(), String> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        conn.execute(
            "DELETE FROM cloud_sync_meta WHERE object_key LIKE 'l1-auto-agg:%'",
            [],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// 云端记忆库：删除某对象 key 的本地水位行（本地删除已推成墓碑后清理）。
    pub fn cloud_sync_meta_delete(&self, object_key: &str) -> Result<(), String> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        conn.execute(
            "DELETE FROM cloud_sync_meta WHERE object_key = ?1",
            [object_key],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// 云端记忆库（Token 用量）：导出本机「天 × 来源」总量统计。
    /// 口径与用量分析页一致（usage_records 为主，无明细的会话用会话总量兜底），
    /// 按本地时区分天。
    pub fn usage_day_aggregates(&self) -> Result<Vec<UsageDayAggregate>, String> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        let mut stmt = conn
            .prepare(
                &format!("{} SELECT strftime('%Y-%m-%d', occurred_at, 'localtime'), source,
                        COALESCE(SUM(input_tokens), 0), COALESCE(SUM(output_tokens), 0),
                        COALESCE(SUM(cached_tokens), 0), COUNT(*)
                   FROM local_feed GROUP BY 1, 2 ORDER BY 1, 2", cloud_usage::local_feed_sql()),
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |row| {
                Ok(UsageDayAggregate {
                    day: row.get(0)?,
                    source: row.get(1)?,
                    input_tokens: row.get(2)?,
                    output_tokens: row.get(3)?,
                    cached_tokens: row.get(4)?,
                    record_count: row.get(5)?,
                })
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())
    }

    /// 云端记忆库（Token 用量）：整设备覆盖式落地远端总量统计。
    /// 返回写入的行数。旧版日汇总保留日期，不伪造发生时间。
    pub fn replace_remote_usage_totals(
        &self,
        device: &str,
        rows: &[UsageDayAggregate],
    ) -> Result<u64, String> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        tx.execute(
            "DELETE FROM usage_remote_totals WHERE device = ?1",
            [device],
        )
        .map_err(|e| e.to_string())?;
        for row in rows {
            if chrono::NaiveDate::parse_from_str(&row.day, "%Y-%m-%d").is_err()
                || row.source.trim().is_empty() || row.input_tokens < 0 || row.output_tokens < 0
                || row.cached_tokens < 0 || row.cached_tokens > row.input_tokens || row.record_count < 0
            { return Err("云端每日用量统计无效".into()); }
            tx.execute(
                "INSERT OR REPLACE INTO usage_remote_totals
                    (device, day, source, input_tokens, output_tokens, cached_tokens, record_count)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    device,
                    row.day,
                    row.source,
                    row.input_tokens,
                    row.output_tokens,
                    row.cached_tokens,
                    row.record_count
                ],
            )
            .map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())?;
        Ok(rows.len() as u64)
    }
}
