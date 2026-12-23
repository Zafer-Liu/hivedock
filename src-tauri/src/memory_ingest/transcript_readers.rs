//! Native Agent transcript readers, backfill scan, and DSH single-session collector.

use super::*;
use std::collections::HashMap;
use std::io::{BufRead, BufReader};

const MAX_TRANSCRIPT_BYTES: u64 = 256 * 1024 * 1024;

pub(super) fn read_transcript_turn(
    path: Option<&Path>,
    turn_id: Option<&str>,
    reader: TranscriptTurnReader,
    agent_name: &str,
) -> Option<Vec<(String, String)>> {
    let (Some(path), Some(turn_id)) = (path, turn_id) else {
        return None;
    };
    match reader(path, turn_id) {
        Ok(messages) if !messages.is_empty() => Some(messages),
        Ok(_) => {
            eprintln!("[memory-ingest] no {agent_name} transcript messages for turn {turn_id}");
            None
        }
        // Historical hooks can outlive their source files. Leave them available
        // for later recovery and let Stop use its existing payload fallback.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        // An oversized transcript stays oversized: every later turn and every
        // backfill pass would repeat the same line. Report each file once.
        Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
            static REPORTED: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
            let first = REPORTED.get_or_init(Default::default).lock()
                .map(|mut reported| reported.insert(path.to_path_buf()))
                .unwrap_or(true);
            if first {
                eprintln!("[memory-ingest] {agent_name} transcript skipped ({}): {error}", path.display());
            }
            None
        }
        Err(error) => {
            eprintln!("[memory-ingest] {agent_name} transcript read failed ({}): {error}", path.display());
            None
        }
    }
}

/// Request discovery only for absent hints. Permission errors must still reach
/// the reader and remain visible instead of being mistaken for missing files.
pub(super) fn missing_hook_transcript(source: &str, payload: &Value) -> Option<(String, String, Option<PathBuf>)> {
    let turn_key = match source {
        "claude" => "prompt_id",
        "codex" => "turn_id",
        _ => return None,
    };
    payload.get(turn_key)?.as_str().filter(|id| !id.trim().is_empty())?;
    let session_id = payload.get("session_id")?.as_str().filter(|id| !id.trim().is_empty())?;
    let hint = payload.get("transcript_path").and_then(Value::as_str)
        .filter(|path| !path.trim().is_empty()).map(PathBuf::from);
    if let Some(path) = hint.as_ref() {
        match fs::metadata(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            _ => return None,
        }
    }
    Some((source.to_string(), session_id.to_string(), hint))
}

pub(super) fn read_hook_transcript_with_paths(
    source: &str,
    payload: &Value,
    discovered: &HashMap<(String, String), PathBuf>,
) -> Option<Vec<(String, String)>> {
    let relocated = payload.get("session_id").and_then(Value::as_str)
        .and_then(|id| discovered.get(&(source.to_string(), id.to_string())));
    let hint = payload.get("transcript_path").and_then(Value::as_str)
        .filter(|path| !path.trim().is_empty()).map(Path::new);
    // Another receipt for this session may have triggered discovery. Prefer an
    // existing explicit hint, and do not bypass permission errors on that hint.
    let hint_missing = hint.map(|path| {
        matches!(fs::metadata(path), Err(error) if error.kind() == std::io::ErrorKind::NotFound)
    }).unwrap_or(true);
    let path = if hint_missing { relocated.map(PathBuf::as_path).or(hint) } else { hint };
    match source {
        "claude" => read_transcript_turn(
            path, payload.get("prompt_id").and_then(Value::as_str), read_claude_turn, "Claude",
        ),
        "codex" => read_transcript_turn(
            path, payload.get("turn_id").and_then(Value::as_str), read_codex_turn, "Codex",
        ),
        _ => None,
    }
}

pub(super) fn read_hook_transcript(source: &str, payload: &Value) -> Option<Vec<(String, String)>> {
    let missing = missing_hook_transcript(source, payload).into_iter().collect::<Vec<_>>();
    let discovered = crate::telemetry_store::discover_native_transcripts(&missing);
    read_hook_transcript_with_paths(source, payload, &discovered)
}

pub(crate) fn backfill_conversations_impl() -> Result<u32, String> {
    let Some(store) = crate::telemetry_store::shared_store() else {
        return Ok(0);
    };
    backfill_conversations_with_store(&store, false)
}

pub(crate) fn backfill_conversations_with_store(
    store: &crate::telemetry_store::TelemetryStore,
    force_reconcile: bool,
) -> Result<u32, String> {
    let mut updated = 0;
    let payloads = store.unannotated_stop_payloads(50)?;
    // Discover once for the whole batch, including multiple hooks referencing
    // the same vanished file, rather than walking the roots once per receipt.
    let missing = payloads.iter().filter_map(|(source, payload)| missing_hook_transcript(source, payload))
        .collect::<Vec<_>>();
    let discovered = crate::telemetry_store::discover_native_transcripts(&missing);
    for (source, payload) in payloads {
        if let Some(messages) = read_hook_transcript_with_paths(&source, &payload, &discovered) {
            store.record_conversation(&source, &payload, "full", &messages)?;
            updated += 1;
        }
    }
    updated += scan_native_transcripts(store, force_reconcile)?;
    Ok(updated)
}

/// Import native transcripts from every locally supported Agent into the same
/// durable conversation ledger used by Hook traffic. This only stages L1
/// candidates; model extraction remains governed by the existing explicit
/// “organize conversations” action and its configured provider.
/// 转录读取器清洗规则的版本。每次修改结构化/文本清洗规则时递增，
/// 存量扫描状态会被清空并触发一次全量重扫，已污染的 L0 行随内容寻址
/// 重录自动修复（同 event_key 覆盖正文、重新进入待提取队列）。
/// v2：结构化块只保留 text 类；v3：注入包裹剥离下沉到读取器，
///     保证内容指纹反映清洗后文本（否则指纹不变的旧行永不重录）。
// v4: reconcile native transcript L0 against turns already captured by Hooks.
pub(super) const TRANSCRIPT_SCANNER_VERSION: i64 = 4;

pub(super) fn scan_native_transcripts(
    store: &crate::telemetry_store::TelemetryStore,
    retry_failed: bool,
) -> Result<u32, String> {
    if store
        .app_setting_get::<i64>("transcript_scanner_version")
        .unwrap_or(0)
        != TRANSCRIPT_SCANNER_VERSION
    {
        store.reset_transcript_scan_states()?;
        store.app_setting_set("transcript_scanner_version", &TRANSCRIPT_SCANNER_VERSION)?;
    }
    let enabled_sources = crate::agent_sources::AGENT_SOURCE_IDS.into_iter()
        .filter(|source| crate::agent_sources::transcript_scan_enabled(source)).collect::<HashSet<_>>();
    let inventory = crate::telemetry_store::native_transcript_inventory(retry_failed);
    // ZCode 的会话在 SQLite 里，不在文件清单中；按会话映射为虚拟条目后
    // 与文件型来源走同一套检查点过滤。
    let zcode_sessions = if enabled_sources.contains("zcode") {
        super::zcode_sessions::zcode_session_inventory()
    } else {
        Vec::new()
    };
    let candidates = if zcode_sessions.is_empty() {
        store.transcript_scan_candidates(&inventory, retry_failed)?
    } else {
        let mut files = inventory.to_vec();
        files.extend(zcode_sessions);
        store.transcript_scan_candidates(&files, retry_failed)?
    };
    let mut imported = 0u32;
    let mut counts = HashMap::<String, usize>::new();
    for file in candidates {
        let source = file.source.as_str();
        if !enabled_sources.contains(source) { continue; }
        let count = counts.entry(file.source.clone()).or_default();
        // Apply the parse budget AFTER checkpoint filtering, so unchanged
        // recent files cannot starve an older unprocessed conversation.
        if *count >= NATIVE_SCAN_MAX_FILES_PER_SOURCE { continue; }
        *count += 1;
        if store.native_session_recorded_by_other_source(source, &file.session_id)? {
            store.record_transcript_scan_snapshot(&file, Ok(()));
            continue;
        }
        let read = if source == "zcode" && super::zcode_sessions::is_database_session(&file.path) {
            super::zcode_sessions::read_zcode_session(&file.path)
        } else {
            read_native_session(source, &file.path)
        };
        let messages = match read {
            Ok(messages) => messages,
            Err(error) => {
                eprintln!("[memory-ingest] {source} transcript read failed ({}): {error}", file.path.display());
                store.record_transcript_scan_snapshot(&file, Err(&error));
                continue;
            }
        };
        if !messages.is_empty() && store.record_native_conversation(
            source, &file.session_id, &file.path, &file.modified_text(), &messages,
        )? {
            imported += 1;
        }
        store.record_transcript_scan_snapshot(&file, Ok(()));
    }
    Ok(imported)
}

pub(super) fn read_native_session(source: &str, path: &Path) -> Result<Vec<(String, String)>, String> {
    match source {
        "codex" => read_codex_session(path),
        "claude" => read_claude_session(path),
        // ZCode 自有会话在 SQLite（见 zcode_sessions）；用户把目录指向
        // Claude 格式 JSONL（如 ZCode 导入的 Claude 历史）时按 Claude 格式读取。
        "zcode" => read_claude_session(path),
        "qoder" => read_qoder_session(path),
        "workbuddy" => read_workbuddy_session(path),
        "minimax" => read_minimax_session(path),
        "kimi" => read_kimi_session(path),
        "copilot" => read_copilot_session(path),
        "dsh" => read_dsh_session(path),
        "gemini" => read_gemini_session(path),
        "antigravity" => read_antigravity_session(path),
        _ => Ok(Vec::new()),
    }
}

/// MiniMax Code 会话位于 `v2/sessions/**/messages.jsonl`，每行
/// `{message_id, turn_id, message:{role, content:[...]}}`。只保留
/// user/assistant 的 text 片段；thinking 与工具载荷不进入记忆。
pub(super) fn read_minimax_session(path: &Path) -> Result<Vec<(String, String)>, String> {
    let metadata = fs::metadata(path).map_err(|error| error.to_string())?;
    if metadata.len() > MAX_TRANSCRIPT_BYTES {
        return Ok(Vec::new());
    }
    let file = fs::File::open(path).map_err(|error| error.to_string())?;
    let mut seen = HashSet::new();
    let mut messages = Vec::new();
    let mut total_chars = 0usize;
    for line in BufReader::new(file).lines() {
        if messages.len() >= NATIVE_SESSION_MAX_MESSAGES || total_chars >= NATIVE_SESSION_MAX_CHARS
        {
            break;
        }
        let line = line.map_err(|error| error.to_string())?;
        let Ok(entry) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(message) = entry.get("message") else {
            continue;
        };
        let Some(role) = message
            .get("role")
            .and_then(Value::as_str)
            .filter(|role| matches!(*role, "user" | "assistant"))
        else {
            continue;
        };
        // 同一 message_id 可能分多行追加（流式片段），按 message_id 去重。
        let identity = entry
            .get("message_id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| line.clone());
        if !seen.insert(identity) {
            continue;
        }
        let text = qoder_transcript_text(message.get("content"));
        if text.is_empty() {
            continue;
        }
        append_native_message(&mut messages, &mut total_chars, role, text);
    }
    Ok(messages)
}

/// GitHub Copilot（CLI 引擎）的会话事件流 `session-state/<id>/events.jsonl`：
/// 每行 `{id, type, data, ephemeral?}`。用户提问是 `user.message` 的
/// `data.content`，助手正文是 `assistant.message` 的 `data.content`；流式
/// 增量、工具执行、Hook 与会话生命周期事件不进入记忆。
pub(super) fn read_copilot_session(path: &Path) -> Result<Vec<(String, String)>, String> {
    let metadata = fs::metadata(path).map_err(|error| error.to_string())?;
    if metadata.len() > MAX_TRANSCRIPT_BYTES {
        return Ok(Vec::new());
    }
    let file = fs::File::open(path).map_err(|error| error.to_string())?;
    let mut seen = HashSet::new();
    let mut messages = Vec::new();
    let mut total_chars = 0usize;
    for line in BufReader::new(file).lines() {
        if messages.len() >= NATIVE_SESSION_MAX_MESSAGES || total_chars >= NATIVE_SESSION_MAX_CHARS
        {
            break;
        }
        let line = line.map_err(|error| error.to_string())?;
        let Ok(entry) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let role = match entry.get("type").and_then(Value::as_str) {
            Some("user.message") => "user",
            Some("assistant.message") => "assistant",
            _ => continue,
        };
        if entry.get("ephemeral").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let identity = entry
            .get("id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| line.clone());
        if !seen.insert(identity) {
            continue;
        }
        let text = qoder_transcript_text(entry.get("data").and_then(|data| data.get("content")));
        if text.is_empty() {
            continue;
        }
        append_native_message(&mut messages, &mut total_chars, role, text);
    }
    Ok(messages)
}

/// Kimi（Kimi Code / Kimi Work）会话是 `<home>/sessions/**/wire.jsonl`。
/// 用户消息在 `context.append_message`，助手正文在 loop 事件的
/// `content.part`（`part.type == "text"`；`think` 不进入记忆）。
pub(super) fn read_kimi_session(path: &Path) -> Result<Vec<(String, String)>, String> {
    let metadata = fs::metadata(path).map_err(|error| error.to_string())?;
    if metadata.len() > MAX_TRANSCRIPT_BYTES {
        return Ok(Vec::new());
    }
    let file = fs::File::open(path).map_err(|error| error.to_string())?;
    let mut messages = Vec::new();
    let mut total_chars = 0usize;
    for line in BufReader::new(file).lines() {
        if messages.len() >= NATIVE_SESSION_MAX_MESSAGES || total_chars >= NATIVE_SESSION_MAX_CHARS
        {
            break;
        }
        let line = line.map_err(|error| error.to_string())?;
        let Ok(entry) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        match entry.get("type").and_then(Value::as_str) {
            Some("context.append_message") => {
                let Some(message) = entry.get("message") else {
                    continue;
                };
                if message.get("role").and_then(Value::as_str) != Some("user") {
                    continue;
                }
                let text = qoder_transcript_text(message.get("content"));
                if text.is_empty() {
                    continue;
                }
                append_native_message(&mut messages, &mut total_chars, "user", text);
            }
            Some("context.append_loop_event") => {
                let event = entry.get("event").cloned().unwrap_or(Value::Null);
                if event.get("type").and_then(Value::as_str) != Some("content.part") {
                    continue;
                }
                let Some(part) = event.get("part") else {
                    continue;
                };
                if part.get("type").and_then(Value::as_str) != Some("text") {
                    continue;
                }
                let Some(text) = part.get("text").and_then(Value::as_str) else {
                    continue;
                };
                let text = text.trim().to_string();
                if text.is_empty() {
                    continue;
                }
                append_native_message(&mut messages, &mut total_chars, "assistant", text);
            }
            _ => {}
        }
    }
    Ok(messages)
}

/// DeepSeek Harness（DSH）会话是 `<dshHome>/sessions/<workspace>/
/// session-<uuid>/session.vN.jsonl.zstd`：多个独立 Zstandard 帧拼接，
/// 解压后逐行 JSON 事件。用户消息在 `user/message` 的 `data.content`，
/// 助手正文在 `assistant/message` 的 `data.message.content`；`reasoning`、
/// `tool-call` 等结构化块由 qoder_transcript_text 统一剔除。撕裂的末帧
/// 只贡献完整解出的行（遇解压错误即停止并保留已读内容），与 DSH 自身的
/// 崩溃恢复语义一致。
pub(super) fn read_dsh_session(path: &Path) -> Result<Vec<(String, String)>, String> {
    let metadata = fs::metadata(path).map_err(|error| error.to_string())?;
    // 压缩文件 64 MiB 已远超单会话常态；解析在字符上限处提前停止，
    // 不会真的解压全部内容。
    if metadata.len() > 64 * 1024 * 1024 {
        return Ok(Vec::new());
    }
    let reader = crate::dsh_transcript::open_lines(path)?;
    let mut messages = Vec::new();
    let mut total_chars = 0usize;
    for line in reader.lines() {
        if messages.len() >= NATIVE_SESSION_MAX_MESSAGES || total_chars >= NATIVE_SESSION_MAX_CHARS
        {
            break;
        }
        // 撕裂尾部帧：保留已读消息，按空会话/部分会话处理。
        let Ok(line) = line else { break };
        let Ok(entry) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let data = entry.get("data");
        match entry.get("type").and_then(Value::as_str) {
            Some("user/message") => {
                let text = qoder_transcript_text(data.and_then(|data| data.get("content")));
                if text.is_empty() {
                    continue;
                }
                append_native_message(&mut messages, &mut total_chars, "user", text);
            }
            Some("assistant/message") => {
                let text = qoder_transcript_text(
                    data.and_then(|data| data.get("message"))
                        .and_then(|message| message.get("content")),
                );
                if text.is_empty() {
                    continue;
                }
                append_native_message(&mut messages, &mut total_chars, "assistant", text);
            }
            _ => {}
        }
    }
    Ok(messages)
}

/// Gemini CLI 会话是 `<home>/.gemini/tmp/<hash>/chats/session-*.jsonl`。
/// 每行为一条记录：`type == "user"` 为用户消息，`type == "gemini"` 为助手消息。
/// 工具载荷在 `toolCalls`、思考在 `thoughts`，均由 qoder_transcript_text 过滤。
pub(super) fn read_gemini_session(path: &Path) -> Result<Vec<(String, String)>, String> {
    let metadata = fs::metadata(path).map_err(|error| error.to_string())?;
    if metadata.len() > MAX_TRANSCRIPT_BYTES {
        return Ok(Vec::new());
    }
    let file = fs::File::open(path).map_err(|error| error.to_string())?;
    let mut messages = Vec::new();
    let mut total_chars = 0usize;
    for line in BufReader::new(file).lines() {
        if messages.len() >= NATIVE_SESSION_MAX_MESSAGES || total_chars >= NATIVE_SESSION_MAX_CHARS {
            break;
        }
        let line = line.map_err(|error| error.to_string())?;
        let Ok(entry) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let msg_type = entry.get("type").and_then(Value::as_str);
        let role = match msg_type {
            Some("user") => "user",
            Some("gemini") | Some("model") | Some("assistant") => "assistant",
            _ => continue,
        };
        let text = qoder_transcript_text(entry.get("content"));
        if text.is_empty() {
            continue;
        }
        append_native_message(&mut messages, &mut total_chars, role, text);
    }
    Ok(messages)
}

/// Google Antigravity 会话转录（`transcript.jsonl` 或会话 JSON 文件）。
pub(super) fn read_antigravity_session(path: &Path) -> Result<Vec<(String, String)>, String> {
    let metadata = fs::metadata(path).map_err(|error| error.to_string())?;
    if metadata.len() > MAX_TRANSCRIPT_BYTES {
        return Ok(Vec::new());
    }
    let file = fs::File::open(path).map_err(|error| error.to_string())?;
    let mut messages = Vec::new();
    let mut total_chars = 0usize;
    for line in BufReader::new(file).lines() {
        if messages.len() >= NATIVE_SESSION_MAX_MESSAGES || total_chars >= NATIVE_SESSION_MAX_CHARS {
            break;
        }
        let line = line.map_err(|error| error.to_string())?;
        let Ok(entry) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let (role, content) = if let Some(msg) = entry.get("message") {
            let role = match msg.get("role").and_then(Value::as_str) {
                Some("user") => "user",
                Some("assistant") | Some("model") | Some("gemini") => "assistant",
                _ => continue,
            };
            (role, msg.get("content"))
        } else if let Some(role_str) = entry.get("role").and_then(Value::as_str) {
            let role = match role_str {
                "user" => "user",
                "assistant" | "model" | "gemini" => "assistant",
                _ => continue,
            };
            (role, entry.get("content"))
        } else if let Some(msg_type) = entry.get("type").and_then(Value::as_str) {
            let role = match msg_type {
                "user" => "user",
                "gemini" | "model" | "assistant" | "agent" => "assistant",
                _ => continue,
            };
            (role, entry.get("content"))
        } else {
            continue;
        };
        let text = qoder_transcript_text(content);
        if text.is_empty() {
            continue;
        }
        append_native_message(&mut messages, &mut total_chars, role, text);
    }
    Ok(messages)
}

// ────────────────────────────────────────────────────────────────────────────
// dsh bridge 插件的单会话即时收集（POST /collect/trigger，agent/turn-stopping）
// ────────────────────────────────────────────────────────────────────────────

/// 校验并归一化插件上报的 dsh 会话标识：接受裸 uuid 或 `session-<uuid>`
/// 目录名，返回裸 uuid。L0 入账使用的会话口径是目录名全文（见
/// `agent_sources::session_id_for_path` 的 dsh 分支），由收集流程在定位
/// 目录后自行重建，两条口径不在此处混淆。
pub(crate) fn dsh_session_uuid(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    let bare = trimmed.strip_prefix("session-").unwrap_or(trimmed);
    if bare.len() != 36 || uuid::Uuid::parse_str(bare).is_err() {
        return Err("session_id 必须是 dsh 会话 uuid 或 session-<uuid> 目录名".into());
    }
    Ok(bare.to_string())
}

/// /collect/trigger 的单会话收集结果（后台日志与测试断言共用）。
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) struct DshCollectOutcome {
    /// 会话口径与扫描器一致：目录名全文（`session-<uuid>`）。
    pub session_id: String,
    /// 定位到的最高代际转录路径。
    pub transcript: String,
    /// L0 是否新入账（内容指纹变化时为 true）。
    pub ingested: bool,
    /// L1 提取结果：extracted | queued | skipped | busy | cancelled | failed。
    pub l1: &'static str,
    pub detail: String,
}

/// 在 `<dshHome>/sessions` 下定位 `session-<uuid>` 目录（有界遍历，上限与
/// 扫描器一致），并选出其中最高代际的转录文件。找不到目录或目录内没有
/// 可读转录时返回可读错误。
pub(super) fn locate_dsh_session_transcript(session_uuid: &str) -> Result<PathBuf, String> {
    let home = crate::agent_sources::dsh_home()
        .ok_or_else(|| "无法定位 DeepSeek Harness 数据目录（~/.dsh）".to_string())?;
    let sessions_root = home.join("sessions");
    let wanted = format!("session-{session_uuid}");
    let mut pending = vec![sessions_root.clone()];
    let mut visited = 0usize;
    while let Some(directory) = pending.pop() {
        if visited >= NATIVE_SCAN_MAX_ENTRIES {
            break;
        }
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            visited += 1;
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            if path.file_name().and_then(|name| name.to_str()) == Some(wanted.as_str()) {
                return latest_dsh_transcript(&path)
                    .ok_or_else(|| format!("会话目录 {wanted} 中没有可读的会话转录"));
            }
            pending.push(path);
        }
    }
    Err(format!(
        "在 {} 下未找到会话目录 {wanted}",
        sessions_root.display()
    ))
}

/// 会话目录内代际最高的转录（`session.vN.jsonl(.zstd)`）。
/// `is_latest_generation` 已保证只有最高代通过；同代并存多个文件时取
/// 修改时间最新的一个。
pub(super) fn latest_dsh_transcript(session_dir: &Path) -> Option<PathBuf> {
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for entry in fs::read_dir(session_dir).ok()?.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !(name.ends_with(".jsonl") || name.ends_with(".jsonl.zstd")) {
            continue;
        }
        if !crate::dsh_transcript::is_latest_generation(&path) {
            continue;
        }
        let modified = entry
            .metadata()
            .ok()
            .and_then(|metadata| metadata.modified().ok())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        if best.as_ref().map_or(true, |(time, _)| modified >= *time) {
            best = Some((modified, path));
        }
    }
    best.map(|(_, path)| path)
}

/// dsh bridge 插件会话停止钩子（`agent/turn-stopping → POST /collect/trigger`）
/// 的后台收集：定位会话转录 → 与 scan_native_transcripts 同构的 L0 入账
/// （should_scan_transcript 门控 + read_dsh_session + record_native_conversation
/// + record_transcript_scan）→ 对齐 memory_ingest_organize_session 的单会话
/// L1 提取（ManualExtractionGuard 互斥、两次尝试、store_typed_l1_memories、
/// queue_semantic_l1_index、失败 set_l1_failure）。只读本地转录与账本，
/// 不触碰 dsh 自身状态；由 agent_http 在 tokio 后台任务中调用，错误与
/// 结果均以可读文本返回（供日志与测试断言）。
pub(crate) async fn collect_dsh_session(session_uuid: &str) -> Result<DshCollectOutcome, String> {
    let transcript = locate_dsh_session_transcript(session_uuid)?;
    let store = crate::telemetry_store::shared_store().ok_or("本地对话账本尚未初始化")?;
    // 会话口径与扫描器一致：目录名全文，保证 L0 event_key 与用量命名空间相同。
    let session_id = transcript
        .parent()
        .and_then(|directory| directory.file_name())
        .and_then(|name| name.to_str())
        .map(str::to_string)
        .ok_or("会话目录名缺失，无法入账")?;
    let event_key = format!("native:dsh:{session_id}:TranscriptSync");
    let transcript_display = transcript.display().to_string();
    let mut ingested = false;
    let scan_note: &str;
    if store.should_scan_transcript("dsh", &transcript, false) {
        // 同一会话可能已被镜像来源入账（ZCode/Claude 互为镜像的既有规则）；
        // dsh 当前无镜像，但保持与扫描器一致的双计防护。
        if store.native_session_recorded_by_other_source("dsh", &session_id)? {
            store.record_transcript_scan("dsh", &transcript, Some(&session_id), Ok(()));
            return Ok(DshCollectOutcome {
                session_id,
                transcript: transcript_display,
                ingested,
                l1: "skipped",
                detail: "会话已由其他来源入账，跳过重复采集".into(),
            });
        }
        let messages = match read_dsh_session(&transcript) {
            Ok(messages) => messages,
            Err(error) => {
                store.record_transcript_scan("dsh", &transcript, Some(&session_id), Err(&error));
                return Err(format!("读取 dsh 会话转录失败（{transcript_display}）：{error}"));
            }
        };
        if messages.is_empty() {
            store.record_transcript_scan("dsh", &transcript, Some(&session_id), Ok(()));
            return Ok(DshCollectOutcome {
                session_id,
                transcript: transcript_display,
                ingested,
                l1: "skipped",
                detail: "会话转录为空，无需入账".into(),
            });
        }
        let occurred_at = fs::metadata(&transcript)
            .ok()
            .and_then(|metadata| metadata.modified().ok())
            .map(chrono::DateTime::<chrono::Utc>::from)
            .map(|time| time.to_rfc3339())
            .unwrap_or_else(|| chrono::Utc::now().to_rfc3339());
        ingested = store.record_native_conversation(
            "dsh",
            &session_id,
            &transcript,
            &occurred_at,
            &messages,
        )?;
        store.record_transcript_scan("dsh", &transcript, Some(&session_id), Ok(()));
        scan_note = if ingested { "转录已入账" } else { "转录内容未变化" };
    } else {
        scan_note = "转录未变化，跳过 L0 重扫";
    }

    // L1 提取：对齐 memory_ingest_organize_session（ManualExtractionGuard
    // 互斥、两次尝试、失败落 l1_state='failed'）。
    let conversation = store.conversation_by_event_key(&event_key)?;
    let Some(conversation) = conversation else {
        return Ok(DshCollectOutcome {
            session_id,
            transcript: transcript_display,
            ingested,
            l1: "queued",
            detail: format!("{scan_note}；会话暂无待提取内容（可能已整理完成）"),
        });
    };
    let Ok(run) = ManualExtractionGuard::start() else {
        return Ok(DshCollectOutcome {
            session_id,
            transcript: transcript_display,
            ingested,
            l1: "busy",
            detail: format!("{scan_note}；已有记忆提取任务正在运行，会话保留在待提取队列"),
        });
    };
    let ingest = ingest_store();
    let log = |state: &str, detail: String| {
        if let Some(ingest) = ingest {
            ingest.log(IngestLog {
                at: now_str(),
                agent_id: GLOBAL_MEMORY_OWNER.into(),
                kind: "memory".into(),
                state: state.into(),
                detail,
            });
        }
    };
    log(
        "working",
        format!("dsh 会话结束触发收集（{session_id}）：正在提取记忆要点"),
    );
    let mut last_error = String::new();
    let mut stored_count: Option<usize> = None;
    for retry in 0..=1 {
        if run.cancelled() {
            break;
        }
        match run.extract(&conversation.conversation_text).await {
            None => break,
            Some(Ok(Ok(candidates))) => {
                if run.cancelled() {
                    break;
                }
                let count = store.store_typed_l1_memories(&event_key, &candidates)?;
                stored_count = Some(count);
                log("stored", format!("dsh 会话收集完成：写入 {count} 条记忆"));
                break;
            }
            Some(Err(_)) => {
                last_error = format!(
                    "记忆模型在 {} 秒内未完成",
                    ORGANIZE_ONE_CONVERSATION_TIMEOUT.as_secs()
                )
            }
            Some(Ok(Err(error))) => last_error = error,
        }
        if retry < 1 && !run.pause_before_retry().await {
            break;
        }
    }
    if let Some(count) = stored_count {
        return Ok(DshCollectOutcome {
            session_id,
            transcript: transcript_display,
            ingested,
            l1: "extracted",
            detail: format!("{scan_note}；L1 提取完成，写入 {count} 条记忆"),
        });
    }
    if run.cancelled() {
        log("cancelled", "dsh 会话记忆提取已中断".into());
        return Ok(DshCollectOutcome {
            session_id,
            transcript: transcript_display,
            ingested,
            l1: "cancelled",
            detail: format!("{scan_note}；记忆提取已中断"),
        });
    }
    store.set_l1_failure(&event_key, &last_error)?;
    log("retrying", format!("dsh 会话记忆提取失败：{last_error}"));
    Ok(DshCollectOutcome {
        session_id,
        transcript: transcript_display,
        ingested,
        l1: "failed",
        detail: format!("{scan_note}；记忆提取失败：{last_error}"),
    })
}

/// Extract only user/assistant text from a Qoder project JSONL. Tool payloads
/// are intentionally excluded from memories and token estimates. The limits
/// keep historical imports bounded before an LLM ever sees the transcript.
pub(super) fn read_qoder_session(path: &Path) -> Result<Vec<(String, String)>, String> {
    let metadata = fs::metadata(path).map_err(|error| error.to_string())?;
    if metadata.len() > MAX_TRANSCRIPT_BYTES {
        return Ok(Vec::new());
    }
    let file = fs::File::open(path).map_err(|error| error.to_string())?;
    let mut seen = HashSet::new();
    let mut messages = Vec::new();
    let mut total_chars = 0usize;
    for line in BufReader::new(file).lines() {
        if messages.len() >= NATIVE_SESSION_MAX_MESSAGES || total_chars >= NATIVE_SESSION_MAX_CHARS
        {
            break;
        }
        let line = line.map_err(|error| error.to_string())?;
        let Ok(entry) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(role) = entry
            .get("type")
            .and_then(Value::as_str)
            .filter(|role| matches!(*role, "user" | "assistant"))
        else {
            continue;
        };
        let identity = entry
            .get("uuid")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or(line);
        if !seen.insert(identity) {
            continue;
        }
        let text = qoder_transcript_text(
            entry
                .get("message")
                .and_then(|message| message.get("content")),
        );
        if text.is_empty() {
            continue;
        }
        append_native_message(&mut messages, &mut total_chars, role, text);
    }
    Ok(messages)
}

/// 从消息 content 中提取纯文本。结构化块只接受文本类（`text` /
/// `input_text` / `output_text`）；`tool_use`、`tool_result`、thinking、
/// 图片等载荷一律不进入 L0——它们是 Agent 的操作细节，不是对话内容。
/// 带 `tool_use_id` 的无 type 块同样视为工具结果剔除。
pub(super) fn qoder_transcript_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.trim().to_string(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| qoder_transcript_text(Some(item)))
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        Some(Value::Object(object)) => {
            if object.contains_key("tool_use_id") {
                return String::new();
            }
            if let Some(kind) = object.get("type").and_then(Value::as_str) {
                if !matches!(kind, "text" | "input_text" | "output_text") {
                    return String::new();
                }
                return object
                    .get("text")
                    .or_else(|| object.get("content"))
                    .map(|text| qoder_transcript_text(Some(text)))
                    .unwrap_or_default();
            }
            object
                .get("text")
                .or_else(|| object.get("content"))
                .map(|child| qoder_transcript_text(Some(child)))
                .unwrap_or_default()
        }
        _ => String::new(),
    }
}

pub(super) fn append_native_message(
    messages: &mut Vec<(String, String)>,
    total_chars: &mut usize,
    role: &str,
    text: String,
) {
    let text = strip_memory_thinking(role, &text);
    if text.is_empty()
        || messages.len() >= NATIVE_SESSION_MAX_MESSAGES
        || *total_chars >= NATIVE_SESSION_MAX_CHARS
    {
        return;
    }
    let remaining = NATIVE_SESSION_MAX_CHARS.saturating_sub(*total_chars);
    let text = truncate_text(&text, remaining.min(24_000));
    *total_chars += text.chars().count();
    messages.push((role.to_string(), text));
}

pub(super) fn read_claude_session(path: &Path) -> Result<Vec<(String, String)>, String> {
    let metadata = fs::metadata(path).map_err(|error| error.to_string())?;
    if metadata.len() > MAX_TRANSCRIPT_BYTES {
        return Ok(Vec::new());
    }
    let file = fs::File::open(path).map_err(|error| error.to_string())?;
    let mut seen = HashSet::new();
    let mut messages = Vec::new();
    let mut total_chars = 0usize;
    for line in BufReader::new(file).lines() {
        if messages.len() >= NATIVE_SESSION_MAX_MESSAGES || total_chars >= NATIVE_SESSION_MAX_CHARS
        {
            break;
        }
        let line = line.map_err(|error| error.to_string())?;
        let Ok(entry) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let event_type = entry.get("type").and_then(Value::as_str).unwrap_or("");
        if !matches!(event_type, "user" | "assistant")
            || entry.get("sourceToolAssistantUUID").is_some()
        {
            continue;
        }
        let message = entry.get("message");
        let role = message
            .and_then(|message| message.get("role"))
            .and_then(Value::as_str)
            .unwrap_or(event_type);
        if !matches!(role, "user" | "assistant") {
            continue;
        }
        let identity = entry
            .get("uuid")
            .and_then(Value::as_str)
            .or_else(|| {
                message
                    .and_then(|message| message.get("id"))
                    .and_then(Value::as_str)
            })
            .map(str::to_string)
            .unwrap_or(line);
        if !seen.insert(identity) {
            continue;
        }
        append_native_message(
            &mut messages,
            &mut total_chars,
            role,
            transcript_text(message.and_then(|message| message.get("content"))),
        );
    }
    Ok(messages)
}

pub(super) fn read_codex_session(path: &Path) -> Result<Vec<(String, String)>, String> {
    let metadata = fs::metadata(path).map_err(|error| error.to_string())?;
    if metadata.len() > MAX_TRANSCRIPT_BYTES {
        return Ok(Vec::new());
    }
    let file = fs::File::open(path).map_err(|error| error.to_string())?;
    let mut seen = HashSet::new();
    let mut messages = Vec::new();
    let mut total_chars = 0usize;
    for line in BufReader::new(file).lines() {
        if messages.len() >= NATIVE_SESSION_MAX_MESSAGES || total_chars >= NATIVE_SESSION_MAX_CHARS
        {
            break;
        }
        let line = line.map_err(|error| error.to_string())?;
        let Ok(entry) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if entry.get("type").and_then(Value::as_str) != Some("response_item") {
            continue;
        }
        let Some(payload) = entry.get("payload").filter(|payload| payload.is_object()) else {
            continue;
        };
        if payload.get("type").and_then(Value::as_str) != Some("message") {
            continue;
        }
        let Some(role) = payload
            .get("role")
            .and_then(Value::as_str)
            .filter(|role| matches!(*role, "user" | "assistant"))
        else {
            continue;
        };
        let identity = payload
            .get("id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or(line);
        if !seen.insert(identity) {
            continue;
        }
        append_native_message(
            &mut messages,
            &mut total_chars,
            role,
            codex_transcript_text(payload.get("content")),
        );
    }
    Ok(messages)
}

pub(super) fn read_workbuddy_session(path: &Path) -> Result<Vec<(String, String)>, String> {
    let metadata = fs::metadata(path).map_err(|error| error.to_string())?;
    if metadata.len() > MAX_TRANSCRIPT_BYTES {
        return Ok(Vec::new());
    }
    let file = fs::File::open(path).map_err(|error| error.to_string())?;
    let mut seen = HashSet::new();
    let mut messages = Vec::new();
    let mut total_chars = 0usize;
    for line in BufReader::new(file).lines() {
        if messages.len() >= NATIVE_SESSION_MAX_MESSAGES || total_chars >= NATIVE_SESSION_MAX_CHARS
        {
            break;
        }
        let line = line.map_err(|error| error.to_string())?;
        let Ok(entry) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let message = entry.get("message");
        let role = entry
            .get("role")
            .or_else(|| message.and_then(|message| message.get("role")))
            .or_else(|| entry.get("type"))
            .and_then(Value::as_str)
            .filter(|role| matches!(*role, "user" | "assistant"));
        let Some(role) = role else {
            continue;
        };
        let identity = entry
            .get("id")
            .or_else(|| entry.get("uuid"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or(line);
        if !seen.insert(identity) {
            continue;
        }
        let content = message
            .and_then(|message| message.get("content"))
            .or_else(|| entry.get("content"))
            .or_else(|| entry.get("text"));
        append_native_message(
            &mut messages,
            &mut total_chars,
            role,
            qoder_transcript_text(content),
        );
    }
    Ok(messages)
}

pub(super) fn open_hook_transcript(path: &Path, agent_name: &str) -> std::io::Result<fs::File> {
    // Inspect the opened handle: the pathname may disappear between discovery
    // and reading, but an already-open transcript can still be read safely.
    let file = fs::File::open(path)?;
    if file.metadata()?.len() > MAX_TRANSCRIPT_BYTES {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData,
            format!("{agent_name} transcript exceeds {} MB safety limit", MAX_TRANSCRIPT_BYTES / (1024 * 1024))));
    }
    Ok(file)
}

/// Read the single Claude turn that begins with this hook's `prompt_id`.
/// Transcript lines for tool results are intentionally skipped: they are
/// operational detail, whereas the user prompt and assistant text form the
/// conversation we want the memory model to understand.
pub(super) fn read_claude_turn(path: &Path, prompt_id: &str) -> std::io::Result<Vec<(String, String)>> {
    let file = open_hook_transcript(path, "Claude")?;
    let mut collecting = false;
    let mut messages = Vec::new();
    for line in BufReader::new(file).lines() {
        let line = line?;
        let entry: Value = match serde_json::from_str(&line) {
            Ok(entry) => entry,
            Err(_) => continue,
        };
        let entry_type = entry.get("type").and_then(Value::as_str).unwrap_or("");
        let is_prompt = entry_type == "user"
            && entry.get("promptId").and_then(Value::as_str).is_some()
            && entry.get("sourceToolAssistantUUID").is_none();
        if is_prompt {
            let entry_prompt_id = entry.get("promptId").and_then(Value::as_str).unwrap_or("");
            if collecting && entry_prompt_id != prompt_id {
                break;
            }
            if entry_prompt_id == prompt_id {
                collecting = true;
            }
        }
        if !collecting || !matches!(entry_type, "user" | "assistant") {
            continue;
        }
        let role = entry
            .get("message")
            .and_then(|message| message.get("role"))
            .and_then(Value::as_str)
            .unwrap_or(entry_type);
        let content = entry
            .get("message")
            .and_then(|message| message.get("content"));
        let text = transcript_text(content);
        let text = strip_memory_thinking(role, &text);
        if !text.is_empty() {
            messages.push((role.to_string(), truncate_text(&text, 24_000)));
        }
    }
    Ok(messages)
}

/// Read the Codex desktop JSONL records belonging to a hook's `turn_id`.
/// Codex stores its dialogue as `response_item/message` payloads, each with
/// `internal_chat_message_metadata_passthrough.turn_id`; tool calls and
/// reasoning are separate response-item types and are intentionally ignored.
pub(super) fn read_codex_turn(path: &Path, turn_id: &str) -> std::io::Result<Vec<(String, String)>> {
    let file = open_hook_transcript(path, "Codex")?;
    let mut messages = Vec::new();
    for line in BufReader::new(file).lines() {
        let line = line?;
        let entry: Value = match serde_json::from_str(&line) {
            Ok(entry) => entry,
            Err(_) => continue,
        };
        if entry.get("type").and_then(Value::as_str) != Some("response_item") {
            continue;
        }
        let payload = match entry.get("payload") {
            Some(Value::Object(_)) => entry.get("payload").unwrap(),
            _ => continue,
        };
        if payload.get("type").and_then(Value::as_str) != Some("message") {
            continue;
        }
        let message_turn_id = payload
            .get("internal_chat_message_metadata_passthrough")
            .and_then(|metadata| metadata.get("turn_id"))
            .and_then(Value::as_str);
        if message_turn_id != Some(turn_id) {
            continue;
        }
        let role = payload.get("role").and_then(Value::as_str).unwrap_or("");
        if !matches!(role, "user" | "assistant") {
            continue;
        }
        let text = codex_transcript_text(payload.get("content"));
        let text = strip_memory_thinking(role, &text);
        if !text.is_empty() {
            messages.push((role.to_string(), truncate_text(&text, 24_000)));
        }
    }
    Ok(messages)
}

pub(super) fn transcript_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.trim().to_string(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|block| {
                (block.get("type").and_then(Value::as_str) == Some("text"))
                    .then(|| block.get("text").and_then(Value::as_str))
                    .flatten()
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

pub(super) fn codex_transcript_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.trim().to_string(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|block| {
                matches!(
                    block.get("type").and_then(Value::as_str),
                    Some("input_text" | "output_text")
                )
                .then(|| block.get("text").and_then(Value::as_str))
                .flatten()
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}
