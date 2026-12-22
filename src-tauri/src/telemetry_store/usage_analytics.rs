//! Transcript token usage reconciliation, batched commits, analytics projections, and cost repricing.

use super::*;
use super::types::TranscriptUsageRecord;

const USAGE_BATCH_SESSIONS: usize = 16;
const USAGE_BATCH_RECORDS: usize = 500;
/// A transcript this large takes minutes to re-parse (several local Claude
/// sessions exceed 900 MB). While its Agent is still appending, every rescan
/// would parse it again from the start; wait until it has been quiet.
const LARGE_TRANSCRIPT_BYTES: u64 = 64 * 1024 * 1024;
const LARGE_TRANSCRIPT_QUIET: std::time::Duration = std::time::Duration::from_secs(10 * 60);

pub(super) struct TranscriptUsageUpdate {
    pub(super) source: String,
    pub(super) session_id: String,
    pub(super) usage: TranscriptUsage,
    pub(super) origin: &'static str,
    pub(super) records: Vec<TranscriptUsageRecord>,
}

impl TelemetryStore {
    /// 用量估算口径版本。v2：Qoder 转录估算与账本估算改为「每请求全
    /// 上下文」口径（与 Claude/Codex 原生计数对齐）。v3：转录文本提取
    /// 补上思考块（`thinking` 键）与 tool_use 参数——此前输出被严重
    /// 低估。v4：Claude/WorkBuddy/MiniMax 读取器修复零 usage 占位行遮蔽
    /// 同 id 真实计数的去重缺陷，并把 Claude 子代理转录（`agent-*.jsonl`）
    /// 的用量归属回父会话。版本落后时把估算口径的存量行重置回未扫描
    /// 状态，让本次 refresh 全量重算；原生计数行不受影响。转录已被
    /// 宿主轮转走的会话保持原行——`has_durable_transcript_usage` 依旧
    /// 拦截降级估算，旧口径总比丢失或退回更粗的估计好。
    const USAGE_ESTIMATE_VERSION: i64 = 7;

    fn migrate_usage_estimate_version(&self) -> Result<(), String> {
        let previous = self.app_setting_get::<i64>("usage_estimate_version").unwrap_or(1);
        if previous >= Self::USAGE_ESTIMATE_VERSION {
            return Ok(());
        }
        let conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        conn.execute(
            "UPDATE session_token_usage SET refreshed_at = '1970-01-01T00:00:00.000Z'
              WHERE (?1 < 5 AND (origin LIKE 'estimated%' OR (source = 'claude' AND origin = 'native_transcript')))
                 -- v5/v6: Codex timing; v7: native turn timing for more sources.
                 OR (origin = 'native_transcript'
                     AND ((?1 < 6 AND source = 'codex') OR source IN ('claude', 'workbuddy'))
                     AND EXISTS (SELECT 1 FROM usage_records row
                         WHERE row.source = session_token_usage.source AND row.session_id = session_token_usage.session_id))",
            [previous],
        )
        .map_err(|e| e.to_string())?;
        drop(conn);
        self.app_setting_set("usage_estimate_version", &Self::USAGE_ESTIMATE_VERSION)
    }

    /// Reconcile token usage from native transcript files.  Hook callbacks are
    /// deliberately not summed: they are lifecycle notifications and can
    /// repeat cumulative values for the same turn.  Merge Hook hints with a
    /// lightweight metadata walk of every supported native transcript root.
    /// Content is read only for files that are new or whose mtime is newer than
    /// their durable SQLite usage projection.
    pub fn refresh_transcript_usage(&self) -> Result<TelemetryUsageRefresh, String> {
        self.refresh_transcript_usage_with_inventory(false)
    }

    pub(super) fn refresh_transcript_usage_with_inventory(&self, force_reconcile: bool) -> Result<TelemetryUsageRefresh, String> {
        let mut committed = 0;
        self.reconcile_transcript_usage(force_reconcile, &mut committed)
    }

    // Also report durable progress when a later batch fails (scheduler notifications).
    pub(super) fn reconcile_transcript_usage(&self, force_reconcile: bool, committed: &mut i64) -> Result<TelemetryUsageRefresh, String> {
        // Serialize manual and scheduled scans without holding the ledger's
        // writer mutex during file discovery/parsing.
        let _scan = self.usage_refresh_lock.lock().map_err(|_| "usage refresh lock poisoned".to_string())?;
        self.migrate_usage_estimate_version()?;
        let scanned_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let inventory = native_transcript_inventory(force_reconcile);
        let checkpoints = self.usage_scan_checkpoints()?;
        // Hook receipts are useful hints, but must never be the sole source of
        // truth: historical Codex sessions (especially archived ones) have no
        // Hook row to enqueue them.  Merge Hook hints with a lightweight
        // metadata walk of every supported native transcript root.  Content is
        // read only for files that are new or whose mtime is newer than their
        // durable SQLite usage projection.
        let mut candidates = self
            .usage_sessions_to_scan()?
            .into_iter()
            .map(|(source, session_id, path)| ((source, session_id), path))
            .collect::<HashMap<_, _>>();
        let mut seen = HashSet::new();
        // Largest file per session, for deferring re-parses of growing giants.
        let mut file_metadata = HashMap::<(String, String), (u64, std::time::SystemTime)>::new();
        for file in inventory.iter() {
            let key = (file.source.clone(), file.session_id.clone());
            let metadata = file_metadata.entry(key.clone()).or_insert((file.size, file.modified));
            if file.size > metadata.0 { *metadata = (file.size, file.modified); }
            if !seen.insert(key.clone()) { continue; }
            match candidates.get_mut(&key) {
                Some(hinted_path) => {
                    if !hinted_path.as_ref().is_some_and(|path| path.is_file()) {
                        *hinted_path = Some(file.path.clone());
                    }
                }
                None if checkpoints.get(&key).is_none_or(|refreshed| chrono::DateTime::<chrono::Utc>::from(file.modified) > *refreshed) => {
                    candidates.insert(key, Some(file.path.clone()));
                }
                None => {}
            }
        }
        let sessions = candidates
            .into_iter()
            .map(|((source, session_id), path)| (source, session_id, path))
            .collect::<Vec<_>>();
        let scanned_sessions = sessions.len() as i64;
        if sessions.is_empty() {
            return Ok(TelemetryUsageRefresh {
                scanned_sessions: 0,
                updated_sessions: 0,
                unavailable_sessions: 0,
                message: "尚未捕获可统计的 Agent 会话".into(),
            });
        }

        let unresolved = sessions.iter().filter(|(_, _, path)| !path.as_ref().is_some_and(|path| path.is_file())).cloned().collect::<Vec<_>>();
        let discovered = discover_native_transcripts(&unresolved);
        let mut updates = Vec::with_capacity(USAGE_BATCH_SESSIONS);
        let mut detail_rows = 0usize;
        let mut unavailable_sessions = 0;
        let mut deferred_sessions = 0;
        let pricing = OnceLock::new();
        let mut normalize_memo = HashMap::new();
        let mut flush = |batch: &mut Vec<TranscriptUsageUpdate>| -> Result<(), String> {
            if batch.is_empty() { return Ok(()); }
            // The pricing snapshot can itself need the writer. Resolve it once,
            // before locking the batch connection. Never hold that lock during parsing.
            let (providers, now) = pricing.get_or_init(|| (
                crate::provider_catalog::pricing_snapshot().unwrap_or_default(),
                chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            ));
            self.commit_usage_batch(batch, providers, &scanned_at, now, &mut normalize_memo)?;
            *committed += batch.len() as i64;
            batch.clear();
            Ok(())
        };
        for (source, session_id, hinted_path) in sessions {
            let path = hinted_path.filter(|path| path.is_file()).or_else(|| {
                discovered
                    .get(&(source.clone(), session_id.clone()))
                    .cloned()
            });
            // The transcript was rotated away by its host Agent, but the
            // ledger already holds a transcript-derived projection.  Keep the
            // last known data: never overwrite it with a coarser estimate
            // and never wipe its per-response detail.
            if path.is_none() && self.has_durable_transcript_usage(&source, &session_id) {
                unavailable_sessions += 1;
                continue;
            }
            // A large transcript that is still being written keeps its last
            // durable projection until it goes quiet; the next scan revisits
            // it because its checkpoint has not advanced.
            let still_growing = file_metadata.get(&(source.clone(), session_id.clone()))
                .is_some_and(|(size, modified)| *size > LARGE_TRANSCRIPT_BYTES
                    && modified.elapsed().is_ok_and(|age| age < LARGE_TRANSCRIPT_QUIET));
            if still_growing && self.has_durable_transcript_usage(&source, &session_id) {
                deferred_sessions += 1;
                continue;
            }
            // CCSwitch's key insight is that display aggregates must be
            // built from idempotent request/response observations, not
            // from hook callbacks.  Session total and per-response detail
            // come from the SAME parse of the same file — the total is the
            // sum of the detail — so the two projections can never drift
            // apart when one of the two readers half-fails.
            let records = path
                .as_deref()
                .map(|path| read_transcript_usage_records(&source, &session_id, path))
                .unwrap_or_default();
            let (usage, origin) = if !records.is_empty() {
                (
                    summarize_usage_records(&records),
                    transcript_usage_origin(&source),
                )
            } else {
                match path
                    .as_deref()
                    .and_then(|path| match source.as_str() {
                        "codex" => read_codex_transcript_usage(path)
                            .map(|usage| (usage, "native_transcript")),
                        "claude" => read_claude_transcript_usage(path)
                            .map(|usage| (usage, "native_transcript")),
                        "workbuddy" => read_workbuddy_transcript_usage(path)
                            .map(|usage| (usage, "native_transcript")),
                        // Qoder currently persists dialogue but no provider usage
                        // fields. Keep its deterministic local estimate visible as an
                        // estimate instead of pretending it is billable usage.
                        "qoder" => read_qoder_transcript_estimate(path)
                            .map(|usage| (usage, "estimated_transcript")),
                        "minimax" => read_minimax_transcript_usage(path)
                            .map(|usage| (usage, "native_transcript")),
                        "kimi" => read_kimi_transcript_usage(path)
                            .map(|usage| (usage, "native_transcript")),
                        "dsh" => read_dsh_transcript_usage(path)
                            .map(|usage| (usage, "native_transcript")),
                        "gemini" | "antigravity" => read_gemini_transcript_usage(path)
                            .map(|usage| (usage, "native_transcript")),
                        _ => None,
                    })
                    .or_else(|| {
                        self.estimate_usage_from_ledger(&source, &session_id)
                            .map(|usage| (usage, "estimated_ledger"))
                    })
                    .or_else(|| {
                        self.estimate_usage_from_event_payload(&source, &session_id)
                            .map(|usage| (usage, "estimated_event_payload"))
                    }) {
                    Some((usage, origin)) => (usage, origin),
                    None => {
                        unavailable_sessions += 1;
                        continue;
                    }
                }
            };
            // Never split one session: the total, refreshed_at checkpoint and
            // replacement detail must all commit or all roll back. A single
            // oversized session therefore gets one transaction of its own.
            if !updates.is_empty() && detail_rows.saturating_add(records.len()) > USAGE_BATCH_RECORDS {
                flush(&mut updates)?;
                detail_rows = 0;
            }
            detail_rows += records.len();
            updates.push(TranscriptUsageUpdate { source, session_id, usage, origin, records });
            if updates.len() >= USAGE_BATCH_SESSIONS || detail_rows >= USAGE_BATCH_RECORDS {
                flush(&mut updates)?;
                detail_rows = 0;
            }
        }
        flush(&mut updates)?;
        Ok(TelemetryUsageRefresh {
            scanned_sessions,
            updated_sessions: *committed,
            unavailable_sessions,
            message: if deferred_sessions > 0 {
                format!("已写入 {} 个会话的 Token 用量（原始转录优先，缺失时自动估算）；{} 个仍在写入的大型转录将在停止写入后统计", *committed, deferred_sessions)
            } else {
                format!("已写入 {} 个会话的 Token 用量（原始转录优先，缺失时自动估算）", *committed)
            },
        })
    }

    pub(super) fn commit_usage_batch(
        &self, batch: &[TranscriptUsageUpdate], providers: &[crate::provider_catalog::ProviderConfig],
        scanned_at: &str, now: &str, normalize_memo: &mut HashMap<String, (String, String)>,
    ) -> Result<(), String> {
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        for update in batch {
            Self::upsert_session_usage_total(&tx, &update.source, &update.session_id, &update.usage, update.origin, scanned_at)?;
            tx.execute("DELETE FROM usage_records WHERE source = ?1 AND session_id = ?2",
                params![update.source, update.session_id]).map_err(|e| e.to_string())?;
            Self::write_priced_usage_records(&tx, providers, now, &update.source, &update.session_id,
                update.origin, &update.records, normalize_memo)?;
        }
        tx.commit().map_err(|e| e.to_string())
    }

    /// 会话总量投影 upsert（usage 投影的第一层；该会话无逐条明细时看板的
    /// 兜底行）。原 refresh_transcript_usage 内联事务体之一，提取为独立
    /// 方法供转录扫描与 dsh 插件上报共用同一写入口径。
    fn upsert_session_usage_total(
        transaction: &Transaction<'_>,
        source: &str,
        session_id: &str,
        usage: &TranscriptUsage,
        origin: &str,
        now: &str,
    ) -> Result<(), String> {
        transaction
            .execute(
                "INSERT INTO session_token_usage (source, session_id, input_tokens, output_tokens, cached_tokens, origin, refreshed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(source, session_id) DO UPDATE SET
                   input_tokens=excluded.input_tokens, output_tokens=excluded.output_tokens,
                   cached_tokens=excluded.cached_tokens, origin=excluded.origin, refreshed_at=excluded.refreshed_at",
                params![source, session_id, usage.input_tokens, usage.output_tokens, usage.cached_tokens, origin, now],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// usage_records 明细行的定价与写入内核（原 refresh_transcript_usage 的
    /// 内联事务体）。occurred_at 缺失时以 now 兜底；定价先经
    /// pricing::normalize_model 归一（normalize_memo 跨行复用，避免同模型
    /// 字符串重复做全表 alias 扫描），再经 pricing::price_usage 计算成本
    /// 快照（pricing_source 记录价格来源，支持后续追溯重算）。幂等性由
    /// record_id + INSERT OR REPLACE 保证，调用方负责让同一逻辑观测在
    /// 不同上报路径下命中同一 record_id。
    pub(super) fn write_priced_usage_records(
        transaction: &Transaction<'_>,
        pricing_providers: &[crate::provider_catalog::ProviderConfig],
        now: &str,
        source: &str,
        session_id: &str,
        origin: &str,
        records: &[TranscriptUsageRecord],
        normalize_memo: &mut HashMap<String, (String, String)>,
    ) -> Result<(), String> {
        for record in records {
            let occurred_at = normalize_occurred_at(record.occurred_at.as_deref())
                .unwrap_or_else(|| now.to_string());
            let memo_key = format!("{source}|{}", record.model.as_deref().unwrap_or(""));
            let (normalized_provider, normalized_model) = normalize_memo
                .entry(memo_key)
                .or_insert_with(|| {
                    let normalized = crate::pricing::normalize_model(
                        transaction,
                        record.model.as_deref(),
                        source,
                    );
                    (normalized.provider_id, normalized.model_id)
                })
                .clone();
            let gateway = pricing_providers
                .iter()
                .find(|provider| provider.id == normalized_provider)
                .filter(|provider| !provider.base_url.is_empty())
                .map(|provider| {
                    provider
                        .base_url
                        .trim_start_matches("https://")
                        .trim_start_matches("http://")
                        .split('/')
                        .next()
                        .unwrap_or_default()
                        .to_string()
                })
                .filter(|host| !host.is_empty());
            let priced = crate::pricing::price_usage(
                transaction,
                pricing_providers,
                source,
                &normalized_provider,
                &normalized_model,
                record.input_tokens,
                record.output_tokens,
                record.cached_tokens,
            );
            transaction
                .execute(
                    "INSERT OR REPLACE INTO usage_records
                     (record_id, source, session_id, occurred_at, model, record_kind, input_tokens, output_tokens, cached_tokens, origin,
                      provider_id, gateway, route, cost_usd, pricing_source, decode_ms, turn_timing_json)
                     VALUES (?1, ?2, ?3, ?4, ?5, 'response', ?6, ?7, ?8, ?9, ?10, ?11, NULL, ?12, ?13, ?14, ?15)",
                    params![record.record_id, source, session_id, occurred_at, record.model,
                        record.input_tokens, record.output_tokens, record.cached_tokens, origin,
                        normalized_provider, gateway, priced.cost_usd, priced.pricing_source, record.decode_ms,
                        cloud_usage::encode_turn_timing(record.turn_timing.as_ref())?],
                )
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// dsh bridge 插件逐条 usage 上报（`POST /telemetry/usage?source=dsh`）
    /// 的幂等入库。与转录扫描口径（read_dsh_usage_records /
    /// refresh_transcript_usage）共用 record_id 命名空间：插件把
    /// assistant/message 的事件 seq 放进 message_id 时，同一消息无论先经
    /// 哪条路径入账都命中同一 record_id，INSERT OR REPLACE 原位覆盖、不
    /// 双计；转录扫描的 DELETE+重插则整体接管该会话明细（插件先报、扫描
    /// 后到时被替换）。只写 usage_records（origin=dsh_plugin），不动
    /// session_token_usage——看板聚合是 detail-first，会话总量行仅在无明
    /// 细时兜底，插件逐条数据天然成为该会话的权威口径。
    ///
    /// 载荷：`{session_id, model?, input_tokens, output_tokens, cached_tokens,
    /// occurred_at?, message_id?}`。session_id 接受裸 uuid 或 `session-<uuid>`
    /// 目录名，统一归一成扫描器口径；cached 按「缓存命中 ⊆ 输入」钳制。
    /// 校验失败返回可读 Err（HTTP 层映射 400）。成功返回 record_id。
    pub fn record_dsh_plugin_usage(&self, payload: &Value) -> Result<String, String> {
        let raw_session = payload
            .get("session_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or("session_id 不能为空")?;
        let session_id = Self::canonical_dsh_session_id(raw_session)?;
        // 插件转发 DeepSeek 原始字段：input_tokens 是未命中缓存的输入，
        // cached_tokens 是缓存命中。账本口径与 read_dsh_usage_records 对齐
        // （input 列 = 输入合计、含缓存命中；cached 列标记折价部分）——否则
        // 同一 record_id 被两条路径先后覆盖时，缓存命中部分会漏计。
        let raw_input = Self::usage_counter(payload, "input_tokens")?;
        let output_tokens = Self::usage_counter(payload, "output_tokens")?;
        let cached_tokens = Self::usage_counter(payload, "cached_tokens")?;
        let input_tokens = raw_input + cached_tokens;
        let cached_tokens = cached_tokens.min(input_tokens);
        if input_tokens <= 0 && output_tokens <= 0 {
            return Err("input_tokens 与 output_tokens 不能同时为零".into());
        }
        let model = payload
            .get("model")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| value.chars().take(128).collect::<String>());
        let occurred_at = match payload.get("occurred_at").and_then(Value::as_str) {
            Some(raw) if !raw.trim().is_empty() => Some(
                normalize_occurred_at(Some(raw)).ok_or("occurred_at 不是合法的 RFC3339 时间")?,
            ),
            _ => None,
        };
        let message_id = payload
            .get("message_id")
            .and_then(Value::as_str)
            .map(|raw| {
                raw.chars()
                    .filter(|character| !character.is_control())
                    .collect::<String>()
                    .trim()
                    .to_string()
            })
            .filter(|value| !value.is_empty())
            .map(|value| value.chars().take(128).collect::<String>());
        // identity：message_id（插件传事件 seq）与 read_dsh_usage_records 的
        // seq identity 完全一致，是跨路径不双计的关键；缺失时退回
        // 「模型+计数+时间」稳定组合，同载荷重试仍幂等。
        let identity = match &message_id {
            Some(message_id) => message_id.clone(),
            None => format!(
                "{}|{input_tokens}|{output_tokens}|{cached_tokens}|{}",
                model.as_deref().unwrap_or(""),
                occurred_at.as_deref().unwrap_or(""),
            ),
        };
        let record_id = usage_record_id("dsh", &session_id, "message", &identity);
        let record = TranscriptUsageRecord {
            record_id: record_id.clone(),
            occurred_at,
            model,
            input_tokens,
            output_tokens,
            cached_tokens,
            decode_ms: None,
            turn_timing: None,
        };
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let pricing_providers = crate::provider_catalog::pricing_snapshot().unwrap_or_default();
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        let transaction = conn.transaction().map_err(|e| e.to_string())?;
        let mut normalize_memo = HashMap::new();
        Self::write_priced_usage_records(
            &transaction,
            &pricing_providers,
            &now,
            "dsh",
            &session_id,
            "dsh_plugin",
            std::slice::from_ref(&record),
            &mut normalize_memo,
        )?;
        transaction.commit().map_err(|e| e.to_string())?;
        Ok(record_id)
    }

    /// dsh 插件上报的 session_id 归一化：接受裸 uuid 或目录名
    /// `session-<uuid>`，统一为转录扫描口径（见 agent_sources::
    /// session_id_for_path 的 dsh 分支），保证 usage_record_id 与
    /// refresh_transcript_usage 同命名空间。仅认带连字符的规范 uuid 形态。
    fn canonical_dsh_session_id(raw: &str) -> Result<String, String> {
        let bare = raw.strip_prefix("session-").unwrap_or(raw);
        if bare.len() != 36 || uuid::Uuid::parse_str(bare).is_err() {
            return Err("session_id 必须是 dsh 会话 uuid 或 session-<uuid> 目录名".into());
        }
        Ok(format!("session-{bare}"))
    }

    /// 非负整数 usage 计数字段（JSON u64 → i64 安全收窄）。
    fn usage_counter(payload: &Value, key: &str) -> Result<i64, String> {
        let value = payload
            .get(key)
            .and_then(Value::as_u64)
            .ok_or_else(|| format!("{key} 缺失或不是非负整数"))?;
        i64::try_from(value).map_err(|_| format!("{key} 超出可记录范围"))
    }

    fn usage_sessions_to_scan(&self) -> Result<Vec<(String, String, Option<PathBuf>)>, String> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        let mut statement = conn.prepare(
            "SELECT event.source, event.session_id, event.payload_json FROM agent_events event
               LEFT JOIN session_token_usage usage
                 ON usage.source = event.source AND usage.session_id = event.session_id
              WHERE event.source IN ('codex', 'claude', 'qoder', 'workbuddy', 'minimax', 'kimi', 'copilot') AND event.session_id != 'unknown'
                -- Historical sessions are already durable.  Revisit only a
                -- new Hook receipt (or a session with no previous result).
                AND (usage.refreshed_at IS NULL OR event.occurred_at > usage.refreshed_at)
              ORDER BY event.id DESC LIMIT 1000",
        ).map_err(|e| e.to_string())?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        let mut sessions: HashMap<(String, String), Option<PathBuf>> = HashMap::new();
        for row in rows {
            let (source, session_id, raw_payload) = row.map_err(|e| e.to_string())?;
            let hinted_path =
                serde_json::from_str::<Value>(&raw_payload)
                    .ok()
                    .and_then(|payload| {
                        payload
                            .get("transcript_path")
                            .and_then(Value::as_str)
                            .map(PathBuf::from)
                    });
            sessions
                .entry((source, session_id))
                .and_modify(|current| {
                    if current.is_none() && hinted_path.is_some() {
                        *current = hinted_path.clone();
                    }
                })
                .or_insert(hinted_path);
        }
        Ok(sessions
            .into_iter()
            .map(|((source, session_id), path)| (source, session_id, path))
            .collect())
    }

    /// True when the ledger already holds a transcript-derived projection
    /// for this session (native counters or a transcript estimate).  Such
    /// rows outlive the transcript file; coarser estimates must never
    /// overwrite them once the file is rotated away by its host Agent.
    fn has_durable_transcript_usage(&self, source: &str, session_id: &str) -> bool {
        self.conn
            .lock()
            .ok()
            .and_then(|conn| {
                conn.query_row(
                    "SELECT COUNT(*) FROM session_token_usage
                      WHERE source = ?1 AND session_id = ?2
                        AND origin IN ('native_transcript', 'estimated_transcript')",
                    params![source, session_id],
                    |row| row.get::<_, i64>(0),
                )
                .ok()
            })
            .map(|count| count > 0)
            .unwrap_or(false)
    }

    /// Last-resort local estimate when an Agent only supplied Hook receipts.
    /// It consumes the sanitized conversation ledger, never tool payloads, and
    /// therefore gives every captured conversation a stable usage entry.
    fn estimate_usage_from_ledger(
        &self,
        source: &str,
        session_id: &str,
    ) -> Option<TranscriptUsage> {
        let conn = self.conn.lock().ok()?;
        let conversation = conn.query_row(
            "SELECT conversation_text FROM agent_events
              WHERE source = ?1 AND session_id = ?2 AND conversation_text IS NOT NULL AND conversation_text != ''
              ORDER BY id DESC LIMIT 1",
            params![source, session_id],
            |row| row.get::<_, String>(0),
        ).optional().ok().flatten()?;
        estimate_ledger_conversation_usage(&conversation)
    }

    /// Final local fallback when an adapter only emitted lifecycle receipts.
    /// It is intentionally persisted as an estimate rather than leaving a
    /// visible zero/unknown session in the usage dashboard.
    fn estimate_usage_from_event_payload(
        &self,
        source: &str,
        session_id: &str,
    ) -> Option<TranscriptUsage> {
        let conn = self.conn.lock().ok()?;
        let (event_key, hot_payload): (String, String) = conn.query_row(
            "SELECT event_key, payload_json FROM agent_events WHERE source = ?1 AND session_id = ?2
               AND conversation_state != 'purged' ORDER BY id DESC LIMIT 1",
            params![source, session_id], |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional().ok().flatten()?;
        let payload = history_archive::resolve_hot_or_archived(
            &conn, "agent_events", &event_key, "payload_json", Some(hot_payload),
        ).ok().flatten()?;
        let input_tokens = estimate_transcript_tokens(&payload).max(1);
        Some(TranscriptUsage {
            input_tokens,
            output_tokens: 0,
            cached_tokens: 0,
        })
    }

    pub(super) fn usage_analytics(
        &self,
        start_at: Option<&str>,
        end_at: Option<&str>,
        source: Option<&str>,
        model: Option<&str>,
        bucket: &str,
        record_limit: u32,
    ) -> Result<TelemetryUsageAnalytics, String> {
        self.with_usage_connection(|conn| {
        self.prepare_usage_query_feed(conn)?;
        // Reuse the same indexed snapshot for totals, details and every chart.
        let feed = cloud_usage::QUERY_FEED;
        let filter = cloud_usage::FILTER;
        let totals_sql = format!("{feed} SELECT COALESCE(SUM(record_count), 0), COALESCE(SUM(input_tokens), 0), COALESCE(SUM(output_tokens), 0), COALESCE(SUM(cached_tokens), 0), COALESCE(SUM(CASE WHEN origin LIKE 'estimated%' THEN input_tokens + output_tokens ELSE 0 END), 0), COALESCE(SUM(CASE WHEN day_only IS NOT NULL THEN input_tokens + output_tokens ELSE 0 END), 0), COALESCE(SUM(day_only IS NULL), 0) FROM usage_feed {filter}");
        let (record_count, input_tokens, output_tokens, cached_tokens, estimated_tokens, daily_only_tokens, detail_count):
            (i64, i64, i64, i64, i64, i64, i64) = conn
            .query_row(&totals_sql, params![start_at, end_at, source, model], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?))
            })
            .map_err(|e| e.to_string())?;

        // 缓存命中率只对携带提供商计数（原生转录/适配器上报）的行有意义；
        // 估算与远端总量行没有缓存字段，混合展示会把命中率压成误导性低值。
        let capable_sql = format!(
            "{feed} SELECT EXISTS(SELECT 1 FROM usage_feed {filter} \
              AND (origin LIKE 'native%' OR origin LIKE 'adapter%' OR origin = 'dsh_plugin'))"
        );
        let cache_capable: bool = conn
            .query_row(&capable_sql, params![start_at, end_at, source, model], |row| {
                row.get(0)
            })
            .map_err(|e| e.to_string())?;

        let cap = record_limit.clamp(50, 1_000);
        let records_sql = format!("{feed} SELECT record_id, source, session_id, occurred_at, model, record_kind, input_tokens, output_tokens, cached_tokens, origin, decode_ms, turn_timing_json FROM usage_feed {filter} AND day_only IS NULL ORDER BY occurred_at DESC, record_id LIMIT ?5");
        let mut statement = conn.prepare(&records_sql).map_err(|e| e.to_string())?;
        let records = statement
            .query_map(params![start_at, end_at, source, model, cap], cloud_usage::read_usage_record)
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;

        let buckets = cloud_usage::read_usage_buckets(conn, start_at, end_at, source, model, bucket)?;

        let heatmap_sql = format!(
            "{feed} SELECT CAST(strftime('%w', occurred_at, 'localtime') AS INTEGER), \
              CAST(strftime('%H', occurred_at, 'localtime') AS INTEGER), \
              COALESCE(SUM(input_tokens), 0), COALESCE(SUM(output_tokens), 0), SUM(record_count) \
              FROM usage_feed {filter} AND day_only IS NULL GROUP BY 1, 2 ORDER BY 1, 2"
        );
        let mut heatmap_statement = conn.prepare(&heatmap_sql).map_err(|e| e.to_string())?;
        let heatmap = heatmap_statement
            .query_map(params![start_at, end_at, source, model], |row| {
                Ok(TelemetryUsageHeatCell {
                    weekday: row.get(0)?,
                    hour: row.get(1)?,
                    input_tokens: row.get(2)?,
                    output_tokens: row.get(3)?,
                    record_count: row.get(4)?,
                })
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;

        let cost_groups_sql = format!(
            "{feed} SELECT source, COALESCE(NULLIF(TRIM(model), ''), ''), \
              COALESCE(SUM(input_tokens), 0), COALESCE(SUM(output_tokens), 0), \
              COALESCE(SUM(cached_tokens), 0), \
              COALESCE(SUM(CASE WHEN origin LIKE 'estimated%' THEN input_tokens + output_tokens ELSE 0 END), 0) \
              FROM usage_feed {filter} GROUP BY 1, 2 ORDER BY 1, 2"
        );
        let mut cost_groups_statement = conn
            .prepare(&cost_groups_sql)
            .map_err(|e| e.to_string())?;
        let cost_groups = cost_groups_statement
            .query_map(params![start_at, end_at, source, model], |row| {
                let model: String = row.get(1)?;
                Ok(TelemetryUsageCostGroup {
                    source: row.get(0)?,
                    model: (!model.is_empty()).then_some(model),
                    input_tokens: row.get(2)?,
                    output_tokens: row.get(3)?,
                    cached_tokens: row.get(4)?,
                    estimated_tokens: row.get(5)?,
                })
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;

        let sources_sql = format!("{feed} SELECT DISTINCT source FROM usage_feed ORDER BY source");
        let mut sources_statement = conn.prepare(&sources_sql).map_err(|e| e.to_string())?;
        let sources = sources_statement
            .query_map([], |row| row.get(0))
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<String>, _>>()
            .map_err(|e| e.to_string())?;
        // List all known models for the source, independent of the active range
        // and selection; never populate options from the capped detail page.
        let models_sql = format!("{feed} SELECT DISTINCT TRIM(model) FROM usage_feed
            WHERE (?1 IS NULL OR source = ?1) AND NULLIF(TRIM(model), '') IS NOT NULL ORDER BY 1");
        let mut models_statement = conn.prepare(&models_sql).map_err(|e| e.to_string())?;
        let models = models_statement.query_map([source], |row| row.get(0))
            .map_err(|e| e.to_string())?.collect::<Result<Vec<String>, _>>()
            .map_err(|e| e.to_string())?;
        let speed_sql = format!("{feed} SELECT COUNT(*),
            TOTAL(output_tokens - 1) * 1000.0 / NULLIF(TOTAL(decode_ms), 0)
            FROM usage_feed {filter} AND source = 'codex' AND origin = 'native_transcript'
            AND record_kind = 'response' AND decode_ms > 0 AND output_tokens > 1");
        let (speed_samples, output_tokens_per_second) = conn.query_row(
            &speed_sql, params![start_at, end_at, source, model], |row| Ok((row.get(0)?, row.get(1)?)),
        ).map_err(|e| e.to_string())?;
        let (end_to_end_speed_samples, end_to_end_tokens_per_second) =
            cloud_usage::read_end_to_end_speed(conn, start_at, end_at, source, model)?;
        Ok(TelemetryUsageAnalytics {
            record_count,
            input_tokens,
            output_tokens,
            cached_tokens,
            estimated_tokens,
            cache_capable,
            daily_only_tokens,
            truncated_records: detail_count > records.len() as i64,
            records,
            buckets,
            heatmap,
            cost_groups,
            sources,
            models,
            output_tokens_per_second,
            speed_samples,
            end_to_end_tokens_per_second,
            end_to_end_speed_samples,
        })
        })
    }

    /// Reprice pending rows during routine refreshes. An explicit forced run
    /// visits every row once, including rows with an existing price.
    pub fn recalculate_costs(&self, force: bool) -> Result<usize, String> {
        let providers = crate::provider_catalog::pricing_snapshot().unwrap_or_default();
        let mut processed = 0usize;
        let mut memo: HashMap<String, (String, String)> = HashMap::new();
        let batch = 500usize;
        let mut lock_retries = 0u32;
        let mut last_record_id = String::new();
        loop {
            let attempt = self.recalculate_costs_batch(
                &providers, &mut memo, force, batch, &last_record_id,
            );
            match attempt {
                Ok(Some((count, next_record_id))) => {
                    processed += count;
                    last_record_id = next_record_id;
                    lock_retries = 0;
                    // Let reads between write batches acquire the shared connection.
                    std::thread::yield_now();
                }
                Ok(None) => break,
                Err(error) if error.contains("database is locked") && lock_retries < 5 => {
                    lock_retries += 1;
                    std::thread::sleep(std::time::Duration::from_millis(1500));
                    continue;
                }
                Err(error) => return Err(error),
            }
        }
        Ok(processed)
    }

    /// Called after a successful catalog update so the next bounded background
    /// pass picks up existing automatically priced rows as well as new ones.
    pub fn invalidate_catalog_prices(&self) -> Result<usize, String> {
        let conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        conn.execute(
            "UPDATE usage_records SET pricing_source = NULL
              WHERE pricing_source IS NOT NULL AND pricing_source != 'user_override'",
            [],
        ).map_err(|e| e.to_string())
    }

    pub fn invalidate_provider_prices(&self, provider_id: &str) -> Result<usize, String> {
        let conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        conn.execute(
            "UPDATE usage_records SET pricing_source = NULL
              WHERE provider_id = ?1 AND pricing_source IS NOT NULL",
            params![provider_id],
        ).map_err(|e| e.to_string())
    }

    /// 单批重算：返回本批处理行数；0 表示没有剩余工作。
    pub(super) fn recalculate_costs_batch(
        &self,
        providers: &[crate::provider_catalog::ProviderConfig],
        memo: &mut HashMap<String, (String, String)>,
        force: bool,
        batch: usize,
        after_record_id: &str,
    ) -> Result<Option<(usize, String)>, String> {
            let mut conn = self
                .conn
                .lock()
                .map_err(|_| "telemetry store lock poisoned".to_string())?;
            let transaction = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(|e| e.to_string())?;
            let mut statement = transaction
                .prepare(
                    "SELECT record_id, source, model, input_tokens, output_tokens, cached_tokens
                       FROM usage_records
                      WHERE record_id > ?1 AND (pricing_source IS NULL OR ?2)
                      ORDER BY record_id LIMIT ?3",
                )
                .map_err(|e| e.to_string())?;
            let rows = statement
                .query_map(params![after_record_id, force, batch], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, i64>(4)?,
                        row.get::<_, i64>(5)?,
                    ))
                })
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            drop(statement);
            if rows.is_empty() {
                return Ok(None);
            }
            let last_record_id = rows.last().map(|row| row.0.clone()).unwrap();
            for (record_id, source, model, input, output, cached) in &rows {
                let memo_key = format!("{source}|{}", model.as_deref().unwrap_or(""));
                let (provider_id, model_id) = memo
                    .entry(memo_key)
                    .or_insert_with(|| {
                        let normalized =
                            crate::pricing::normalize_model(&transaction, model.as_deref(), source);
                        (normalized.provider_id, normalized.model_id)
                    })
                    .clone();
                let priced = crate::pricing::price_usage(
                    &transaction,
                    &providers,
                    source,
                    &provider_id,
                    &model_id,
                    *input,
                    *output,
                    *cached,
                );
                transaction
                    .execute(
                        "UPDATE usage_records
                            SET provider_id = ?2, cost_usd = ?3, pricing_source = ?4
                          WHERE record_id = ?1",
                        params![record_id, provider_id, priced.cost_usd, priced.pricing_source],
                    )
                    .map_err(|e| e.to_string())?;
            }
            transaction.commit().map_err(|e| e.to_string())?;
            Ok(Some((rows.len(), last_record_id)))
    }

    /// PRD 一期：按供应商聚合用量与成本（二期 UI 的数据源）。
    pub fn provider_usage_summary(
        &self,
        start_at: Option<&str>,
        end_at: Option<&str>,
    ) -> Result<Vec<crate::provider_catalog::ProviderUsageSummary>, String> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        let mut statement = conn
            .prepare(
                "SELECT provider_id, gateway, model,
                        COALESCE(SUM(input_tokens), 0), COALESCE(SUM(output_tokens), 0),
                        COALESCE(SUM(cached_tokens), 0), COALESCE(SUM(cost_usd), 0.0),
                        COALESCE(MAX(pricing_source), ''), COUNT(*)
                   FROM usage_records
                  WHERE (?1 IS NULL OR occurred_at >= ?1)
                    AND (?2 IS NULL OR occurred_at < ?2)
                  GROUP BY 1, 2, 3 ORDER BY 7 DESC",
            )
            .map_err(|e| e.to_string())?;
        let rows = statement
            .query_map(params![start_at, end_at], |row| {
                let provider: Option<String> = row.get(0)?;
                let model: Option<String> = row.get(2)?;
                let pricing_source: String = row.get(7)?;
                Ok(crate::provider_catalog::ProviderUsageSummary {
                    provider_id: provider,
                    gateway: row.get(1)?,
                    model,
                    input_tokens: row.get(3)?,
                    output_tokens: row.get(4)?,
                    cached_tokens: row.get(5)?,
                    cost_usd: row.get(6)?,
                    pricing_source: (!pricing_source.is_empty()).then_some(pricing_source),
                    record_count: row.get(8)?,
                })
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        Ok(rows)
    }
}
