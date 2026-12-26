//! 自动沉淀管道：接收 Agent hook 回调，自动提取记忆。
//!
//! 数据流：Agent（Claude Code / Codex 等）hook 回调 → 本模块按会话聚合
//! 对话与工具轨迹 → 会话结束（Stop）时批量调用记忆引擎：
//!   - 对话片段 → 本地 L1 记忆账本（LLM 抽取后直接、可恢复地写入）
//!   - 原始 Hook 事件 → 本地遥测账本（供 Token 统计与审计）
//!
//! 全部异步执行，不阻塞 hook 回调；带节流（按会话聚合，避免逐条调用 LLM）。

use serde_json::{json, Value};
use sha2::Digest;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::llm;
use crate::thinking::strip_thinking_blocks;

mod automatic;
mod hooks;
mod layers;
mod transcript_readers;
mod zcode_sessions;
#[cfg(test)]
mod tests;
pub use hooks::HookStatus;
pub use layers::{AutoRefreshConfig, MemoryLayerRunResult, start_l2_l3_refresh_scheduler};
pub(crate) use transcript_readers::{
    backfill_conversations_impl, backfill_conversations_with_store, collect_dsh_session,
    dsh_session_uuid,
};
#[cfg(test)]
use hooks::*;
use layers::*;
use transcript_readers::*;
use automatic::{AutomaticScheduler, AutomaticWork, PreparedMemories, RetryClass};

/// All harnesses serve the same local user.  Memories must stay portable when
/// a conversation continues from Codex to Claude or another connected agent.
const GLOBAL_MEMORY_OWNER: &str = "agent-manager";
const ORGANIZE_BATCH_LIMIT: u32 = 10;
const ORGANIZE_ONE_CONVERSATION_TIMEOUT: Duration = Duration::from_secs(150);
const IMPORT_MAX_FILES: usize = 100;
const IMPORT_MAX_FILE_CHARS: usize = 48_000;
const IMPORT_MAX_TOTAL_CHARS: usize = 240_000;
const IMPORT_CHUNK_CHARS: usize = 18_000;
const IMPORT_MAX_CHUNKS: usize = 14;
const NATIVE_SCAN_MAX_FILES_PER_SOURCE: usize = 100;
const NATIVE_SCAN_MAX_ENTRIES: usize = 20_000;
const NATIVE_SESSION_MAX_MESSAGES: usize = 200;
const NATIVE_SESSION_MAX_CHARS: usize = 120_000;
// This caps only the final profile that is persisted. It must comfortably fit
// a complete compact Markdown profile; reasoning payloads are removed before
// this check and are not part of the persisted document.
//
// L2/L3 预算统一为 10000 cl100k token（与注入侧
// memory_mcp::MEMORY_LAYER_INJECTION_TOKENS 同源）。字符上限按 3 字符/token
// 放缩，保证 10000 token 的中英混排内容不会被字符闸误杀。
const MEMORY_LAYER_TOKEN_BUDGET: usize = 10_000;
const MEMORY_LAYER_DOC_MAX_CHARS: usize = MEMORY_LAYER_TOKEN_BUDGET * 3;
const L3_PROFILE_MAX_CHARS: usize = MEMORY_LAYER_DOC_MAX_CHARS;
const L3_PROFILE_TARGET_CHARS: usize = MEMORY_LAYER_DOC_MAX_CHARS;
const L3_L1_EVIDENCE_LIMIT: usize = 80;

/// 全局单例（供 agent_http 的 route 无 State 上下文使用）。
static INGEST: OnceLock<IngestStore> = OnceLock::new();

// Manual L1 extraction is shared by the Memory Center and Pending Memories.
// Keep its cancellation flag independent of the UI so navigation cannot orphan a run.
static MANUAL_EXTRACTION: Mutex<Option<tokio::sync::watch::Sender<bool>>> = Mutex::new(None);

/// 手动整理的实时进度（memory_ingest_status 轮询给前端）。
#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub struct ExtractionProgress {
    pub total: u32,
    pub attempted: u32,
    pub succeeded: u32,
    pub failed: u32,
    pub batch_index: u32,
    pub batch_total: u32,
}

static EXTRACTION_PROGRESS: Mutex<ExtractionProgress> = Mutex::new(ExtractionProgress {
    total: 0,
    attempted: 0,
    succeeded: 0,
    failed: 0,
    batch_index: 0,
    batch_total: 0,
});

fn update_extraction_progress(apply: impl FnOnce(&mut ExtractionProgress)) {
    let mut progress = EXTRACTION_PROGRESS.lock().unwrap();
    apply(&mut progress);
}

struct ManualExtractionGuard(tokio::sync::watch::Receiver<bool>);

impl ManualExtractionGuard {
    fn start() -> Result<Self, String> {
        let mut active = MANUAL_EXTRACTION.lock().unwrap();
        if active.is_some() {
            return Err("已有记忆提取任务正在运行".into());
        }
        let (sender, receiver) = tokio::sync::watch::channel(false);
        *active = Some(sender);
        Ok(Self(receiver))
    }

    fn cancelled(&self) -> bool {
        *self.0.borrow()
    }

    async fn wait_for_cancel(&self) {
        let mut receiver = self.0.clone();
        loop {
            if *receiver.borrow_and_update() || receiver.changed().await.is_err() {
                return;
            }
        }
    }

    async fn extract(&self, text: &str) -> Option<Result<Result<Vec<crate::telemetry_store::L1MemoryCandidate>, String>, tokio::time::error::Elapsed>> {
        tokio::select! {
            biased;
            _ = self.wait_for_cancel() => None,
            result = tokio::time::timeout(ORGANIZE_ONE_CONVERSATION_TIMEOUT, extract_l1_conversation(text)) => Some(result),
        }
    }

    async fn pause_before_retry(&self) -> bool {
        tokio::select! {
            biased;
            _ = self.wait_for_cancel() => false,
            _ = tokio::time::sleep(Duration::from_millis(500)) => true,
        }
    }
}

impl Drop for ManualExtractionGuard {
    fn drop(&mut self) {
        *MANUAL_EXTRACTION.lock().unwrap() = None;
    }
}

pub fn init_ingest(store: IngestStore) {
    let _ = INGEST.set(store);
}

pub fn ingest_store() -> Option<&'static IngestStore> {
    INGEST.get()
}

/// Hook 载荷里的用户提问。多数 Agent 给字符串；Kimi 的 UserPromptSubmit 是
/// 内容片段数组（`[{type:"text", text}]`），Antigravity 用 lastUserInput。
fn hook_prompt_text(payload: &Value) -> String {
    match payload.get("prompt").or_else(|| payload.get("lastUserInput")) {
        Some(Value::String(text)) => text.clone(),
        Some(other) => qoder_transcript_text(Some(other)),
        None => String::new(),
    }
}

/// 单个会话的聚合缓冲
#[derive(Clone, Debug)]
struct SessionBuffer {
    agent_id: String,
    /// Hook 来源标识（如 claude / codex），用于在整理日志中显示所属 Agent。
    source: String,
    messages: Vec<(String, String)>, // (role, content)
    /// Exact completed receipt; hook-only buffers have no extraction anchor.
    event_key: Option<String>,
    last_active: Instant,
}

#[derive(Default)]
struct IngestInner {
    automatic: AutomaticScheduler,
    /// 最近提取记录（前端展示）
    recent: Vec<IngestLog>,
}

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub struct IngestLog {
    pub at: String,
    pub agent_id: String,
    pub kind: String,  // memory | skill
    pub state: String, // working | stored | retrying
    pub detail: String,
}

#[derive(Clone)]
pub struct IngestStore {
    inner: Arc<Mutex<IngestInner>>,
    /// 会话静默超时（秒），超时自动冲刷
    idle_timeout_secs: u64,
    enabled: Arc<Mutex<bool>>,
    automatic_wake: Arc<tokio::sync::Notify>,
    flusher_started: Arc<AtomicBool>,
}

impl IngestStore {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(IngestInner::default())),
            idle_timeout_secs: 180,
            enabled: Arc::new(Mutex::new(true)),
            automatic_wake: Arc::new(tokio::sync::Notify::new()),
            flusher_started: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn set_enabled(&self, on: bool) {
        *self.enabled.lock().unwrap() = on;
        self.automatic_wake.notify_one();
    }

    pub fn is_enabled(&self) -> bool {
        *self.enabled.lock().unwrap()
    }

    /// 处理一条 hook 回调（不阻塞；耗时的记忆提取在后台执行）。
    pub fn handle_hook(
        &self,
        body: &str,
        source: &str,
    ) -> Result<Value, String> {
        let parsed: Value =
            serde_json::from_str(body).map_err(|e| format!("invalid hook JSON: {e}"))?;
        if let Some(store) = crate::telemetry_store::shared_store() {
            store.record_hook(source, &parsed)?;
        }
        let event = parsed
            .get("hook_event_name")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let session_id = parsed
            .get("session_id")
            // Antigravity 的 hook payload 是 protojson 驼峰（conversationId）；
            // Copilot 原生事件名下发驼峰 sessionId。
            .or_else(|| parsed.get("conversationId"))
            .or_else(|| parsed.get("sessionId"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let agent_id = GLOBAL_MEMORY_OWNER.to_string();

        if session_id.is_empty() {
            return Ok(
                json!({"status": "ok", "note": "no session_id, retained in telemetry only"}),
            );
        }

        match event {
            // 用户提交提示词 → 记录对话
            "UserPromptSubmit" => {
                let prompt = hook_prompt_text(&parsed);
                self.push_message(&session_id, &agent_id, source, "user", &prompt);
            }
            // Gemini CLI 的 BeforeAgent 与 Antigravity 的 PreInvocation 是
            // UserPromptSubmit 的等价事件；payload 字段分别是 prompt / lastUserInput。
            "BeforeAgent" | "PreInvocation" => {
                let prompt = hook_prompt_text(&parsed);
                if prompt.is_empty() {
                    self.touch_session(&session_id, &agent_id, source);
                } else {
                    self.push_message(&session_id, &agent_id, source, "user", &prompt);
                }
            }
            // PostToolUse 仅刷新活跃会话时间戳，不将工具输入/输出正文塞入
            // 记忆提取缓冲——L1 记忆提炼聚焦于用户对话与助手回复。
            "PostToolUse" => {
                self.touch_session(&session_id, &agent_id, source);
            }
            // 会话结束 → 冲刷：批量提取记忆。Gemini CLI 的 AfterAgent 在回合
            // 结束时触发并带回 prompt_response，与 Stop 等价。
            "Stop" | "AfterAgent" => {
                // Detach this turn before transcript/ledger I/O. Hooks arriving
                // meanwhile belong to the next pending turn and must survive.
                let mut stopped_hooks = self.inner.lock().unwrap().automatic.take_pending(&session_id)
                    .unwrap_or_else(|| SessionBuffer {
                        agent_id: agent_id.clone(),
                        source: source.to_string(),
                        messages: Vec::new(),
                        event_key: None,
                        last_active: Instant::now(),
                    });
                // Agent hooks provide operational events, while their local
                // transcripts hold the actual user/assistant dialogue.  Read
                // the one completed turn so tool traffic never becomes memory.
                let transcript_replaced = read_hook_transcript(source, &parsed);
                let mut conversation_state = "unavailable";
                let mut conversation_messages = Vec::new();
                if let Some(messages) = transcript_replaced {
                    conversation_state = "full";
                    conversation_messages = messages;
                } else if let Some(reply) = parsed
                    .get("last_assistant_message")
                    .or_else(|| parsed.get("assistant_message"))
                    .or_else(|| parsed.get("final_response"))
                    // Kimi 的 Stop 带 response_text；Gemini 的 AfterAgent 带 prompt_response。
                    .or_else(|| parsed.get("response_text"))
                    .or_else(|| parsed.get("prompt_response"))
                    .and_then(Value::as_str)
                {
                    // Adapters without a readable transcript can still supply
                    // a final assistant response as a useful fallback.
                    let cleaned = strip_memory_thinking("assistant", reply);
                    if !cleaned.is_empty() {
                        stopped_hooks.messages.push(("assistant".into(), truncate_text(&cleaned, 12_000)));
                    }
                    conversation_state = "partial";
                    conversation_messages.push(("assistant".to_string(), reply.to_string()));
                }
                let mut already_captured = false;
                let mut receipt_key = None;
                if let Some(store) = crate::telemetry_store::shared_store() {
                    match store.record_conversation(
                        source,
                        &parsed,
                        conversation_state,
                        &conversation_messages,
                    ) {
                        Ok((event_key, skip_l1)) => {
                            already_captured = skip_l1;
                            receipt_key = Some(event_key);
                        }
                        Err(error) => eprintln!("[memory-ingest] failed to annotate hook receipt: {error}"),
                    }
                }
                // Without a complete Hook transcript, the enabled native
                // reader owns this session's L0 body and later L1 extraction.
                if !already_captured && !(conversation_state != "full" && crate::agent_sources::transcript_scan_enabled(source)) {
                    if conversation_state == "full" {
                        if !self.queue_session_messages(&session_id, &agent_id, source, conversation_messages, receipt_key) {
                            // A replayed Stop may arrive after the next prompt.
                            // Deduplicating it must not discard those new hooks.
                            self.inner.lock().unwrap().automatic.restore_pending(&session_id, stopped_hooks);
                        }
                    } else {
                        // No full receipt: keep the hooks without resolving a
                        // different, possibly newer/older session event later.
                        self.inner.lock().unwrap().automatic.restore_pending(&session_id, stopped_hooks);
                    }
                    self.automatic_wake.notify_one();
                }
            }
            _ => {}
        }

        Ok(json!({"status": "ok"}))
    }

    fn push_message(
        &self,
        session_id: &str,
        agent_id: &str,
        source: &str,
        role: &str,
        content: &str,
    ) {
        let content = strip_memory_thinking(role, content);
        if content.is_empty() {
            return;
        }
        {
            let now = Instant::now();
            let mut inner = self.inner.lock().unwrap();
            let buf = inner.automatic.buffer(session_id, agent_id, source, now);
            buf.messages.push((role.to_string(), truncate_text(&content, 12_000)));
            buf.last_active = now;
        }
        self.automatic_wake.notify_one();
    }

    fn touch_session(&self, session_id: &str, agent_id: &str, source: &str) {
        let now = Instant::now();
        let mut inner = self.inner.lock().unwrap();
        inner.automatic.buffer(session_id, agent_id, source, now).last_active = now;
    }

    fn queue_session_messages(
        &self,
        session_id: &str,
        agent_id: &str,
        source: &str,
        messages: Vec<(String, String)>,
        event_key: Option<String>,
    ) -> bool {
        let messages = messages
            .into_iter()
            .map(|(role, content)| {
                let content = strip_memory_thinking(&role, &content);
                (role, content)
            })
            .filter(|(_, content)| !content.is_empty())
            .collect();
        let mut inner = self.inner.lock().unwrap();
        inner.automatic.enqueue(
            session_id,
            SessionBuffer {
                agent_id: agent_id.to_string(),
                source: source.to_string(),
                messages,
                event_key,
                last_active: Instant::now(),
            },
        )
    }

    /// One claimed batch is immutable while later hooks accumulate separately.
    /// Keep successful model output across local write retries.
    async fn ingest_memory(&self, work: &mut AutomaticWork) -> Option<RetryClass> {
        let event_key = work.buffer.event_key.as_deref().expect("automatic work has an exact receipt");
        if work.prepared.is_none() {
            let provider = match llm::memory_extraction_provider() {
                Ok(provider) if !provider.model.trim().is_empty() => provider,
                result => {
                    let error = result.err().unwrap_or_else(|| "请先为记忆提取模型填写模型名称".into());
                    self.log_automatic_failure(work, RetryClass::Configuration, &error);
                    return Some(RetryClass::Configuration);
                }
            };
            if !matches!(reqwest::Url::parse(&provider.base_url), Ok(url)
                if matches!(url.scheme(), "http" | "https") && url.host_str().is_some())
            {
                self.log_automatic_failure(work, RetryClass::Configuration, "记忆提取模型地址无效，请检查模型连接配置");
                return Some(RetryClass::Configuration);
            }
            let transcript = work.buffer.messages.iter()
                .map(|(role, content)| format!("[{role}]\n{content}"))
                .collect::<Vec<_>>().join("\n\n");
            let candidates = match extract_l1_with_provider(&provider, &transcript).await {
                Ok(candidates) => candidates,
                Err(error) => {
                    let class = error.retry_class();
                    let error = error.into_message();
                    if class == RetryClass::Contract {
                        if let Some(telemetry) = crate::telemetry_store::shared_store() {
                            let _ = telemetry.set_l1_failure(event_key, &error);
                        }
                    }
                    self.log_automatic_failure(work, class, &error);
                    return Some(class);
                }
            };
            work.prepared = Some(PreparedMemories { candidates, provider_name: provider.name });
        }
        let prepared = work.prepared.as_ref().unwrap();
        match crate::telemetry_store::shared_store()
            .ok_or_else(|| "本地记忆账本尚未初始化".to_string())
            .and_then(|telemetry| {
                telemetry.store_typed_l1_memories(event_key, &prepared.candidates)
            }) {
            Ok(n) => {
                self.log(IngestLog {
                    at: now_str(),
                    agent_id: work.buffer.agent_id.clone(),
                    kind: "memory".into(),
                    state: "stored".into(),
                    detail: if work.buffer.source.is_empty() {
                        format!("{} 已分析完整会话；已写入本地记忆库 {} 条（无需等待记忆服务二次提取）", prepared.provider_name, n)
                    } else {
                        format!("{} 已分析 {} 的完整会话；已写入本地记忆库 {} 条（无需等待记忆服务二次提取）",
                            prepared.provider_name, crate::agent_sources::agent_label(&work.buffer.source), n)
                    },
                });
                None
            }
            Err(error) => {
                // A local ledger failure says nothing about model quality.
                // Do not mark it as a model contract failure or discard output.
                eprintln!("[memory-ingest] local L1 write failed: {error}");
                self.log_automatic_failure(work, RetryClass::LocalWrite, &error);
                Some(RetryClass::LocalWrite)
            }
        }
    }

    fn log_automatic_failure(&self, work: &AutomaticWork, class: RetryClass, error: &str) {
        let detail = match class {
            RetryClass::Configuration => format!("{error}；已保留完整会话，配置变更后立即重试，否则 30 分钟后复查"),
            RetryClass::Transient => format!("{error}；已保留完整会话，按退避计划自动重试"),
            RetryClass::Contract => format!("L1 标签校验失败：{error}；完整会话已保留，将延后重试，也可手动重跑"),
            RetryClass::LocalWrite => if work.prepared.is_some() {
                format!("本地记忆写入失败：{error}；完整会话及提取结果已保留，将重试本地写入")
            } else {
                format!("本地提取任务失败：{error}；完整会话已保留，将延后重试")
            },
            RetryClass::UncertainOutcome => format!("{error}；完整会话已保留，请手动确认后重跑"),
        };
        self.log(IngestLog {
            at: now_str(),
            agent_id: work.buffer.agent_id.clone(),
            kind: "memory".into(),
            state: if matches!(class, RetryClass::Contract | RetryClass::LocalWrite | RetryClass::UncertainOutcome) { "failed" } else { "retrying" }.into(),
            detail,
        });
    }

    fn log(&self, entry: IngestLog) {
        let mut inner = self.inner.lock().unwrap();
        inner.recent.insert(0, entry);
        inner.recent.truncate(30);
    }

    /// 前端展示用：最近提取记录。
    pub fn recent_logs(&self) -> Vec<IngestLog> {
        self.inner.lock().unwrap().recent.clone()
    }

    /// 当前缓冲中的会话数。
    pub fn buffered_sessions(&self) -> usize {
        self.inner.lock().unwrap().automatic.buffered_sessions()
    }
}

fn l1_extraction_messages(transcript: &str) -> Vec<Value> {
    let language = output_language_directive(transcript);
    vec![
        json!({"role": "system", "content": format!("你是本地 HiveDock 的高质量会话记忆整理器。每个完整会话最多输出 3 条、通常 1–2 条。第一条必须是 `summary`，且 durability 必须为 `session`；其余只保留可跨后续任务复用的事实、已确认决定、偏好候选或约束。不要逐步复述操作、工具调用、短暂报错、无结论讨论、重复表述或大段代码。每条须可独立理解，明确主体和结论；不得臆测用户偏好。\n\n必须为每条写准确 durability：`session` 仅当前会话摘要、进度或临时排查；`short_term` 是当前项目/近期任务可能持续数天到数周的决定；`long_term` 仅限用户明确表达、跨项目且 90 天后仍适用的偏好或硬约束。助手自行做出的代码修改、模型/端点/Token 配置、UI 实现、构建/测试记录一律不得标为 `long_term`。若某条拿不准，请保守标为 `short_term`（summary 一律标 `session`），不要猜测升级。{language}\n\n严格输出 JSON：{{\"memories\":[{{\"content\":\"...\",\"type\":\"summary|fact|decision|constraint|preference_candidate|open_item\",\"durability\":\"session|short_term|long_term\"}}]}}。只输出这个 JSON，不要包裹在代码块或说明文字里。没有可长期复用的信息时只输出一个 summary。")}),
        json!({"role": "user", "content": format!("以下是一段已经结束的会话，请整体理解后整理为 L1：\n\n{transcript}")}),
    ]
}

/// Keep generated memory in the conversation's primary language.  This is
/// intentionally determined from the captured content instead of the app UI
/// locale: a Chinese conversation still needs Chinese memory in an English UI.
fn output_language_directive(source: &str) -> &'static str {
    let mut han = 0usize;
    let mut latin = 0usize;
    let mut japanese = 0usize;
    let mut korean = 0usize;
    for ch in source.chars() {
        match ch {
            '\u{4e00}'..='\u{9fff}' => han += 1,
            '\u{3040}'..='\u{30ff}' => japanese += 1,
            '\u{ac00}'..='\u{d7af}' => korean += 1,
            _ if ch.is_ascii_alphabetic() => latin += 1,
            _ => {}
        }
    }
    if japanese > 0 {
        "输出必须使用日语；不得翻译成其他语言。"
    } else if korean > 0 {
        "输出必须使用韩语；不得翻译成其他语言。"
    // Technical conversations often contain many ASCII identifiers, file
    // names, and product names inside otherwise Chinese prose. Require Latin
    // text to substantially outweigh Han text before treating it as English.
    } else if han.saturating_mul(2) > latin {
        "输出必须使用中文；不得翻译成英文或其他语言。"
    } else if latin > 0 {
        "Output must be in English; do not translate it into another language."
    } else {
        "输出必须使用原始内容的主要语言；不得自行翻译。"
    }
}

/// Only assistant output is filtered for thinking: a user may deliberately
/// discuss the literal marker syntax, while assistant reasoning must never
/// enter L0.  Injected harness context (system-reminder/meta 等) 对两个角色
/// 都剥离——它是宿主对模型说的话，不是对话内容。
fn strip_memory_thinking(role: &str, content: &str) -> String {
    let cleaned = crate::telemetry_store::strip_injected_context(content);
    if role == "assistant" {
        strip_thinking_blocks(&cleaned)
    } else {
        cleaned.trim().to_string()
    }
}

/// Keep provider, model-output and local trace/ledger failures separate. The
/// LLM facade returns strings, so only its known request errors count as model
/// failures; an unrecognized database/trace error stays a local failure.
enum L1ExtractError {
    Request(RetryClass, String),
    Contract(String),
}

impl L1ExtractError {
    fn from_request_error(message: String) -> Self {
        let status = message.strip_prefix("模型返回 HTTP ")
            .or_else(|| message.strip_prefix("模型响应无法解析（HTTP "))
            .and_then(|tail| tail.get(..3))
            .and_then(|status| status.parse::<u16>().ok());
        let class = if let Some(status) = status {
            match status {
                400..=407 | 410 | 422 => RetryClass::Configuration,
                200..=299 => RetryClass::Contract,
                _ => RetryClass::Transient,
            }
        } else if message.starts_with("模型调用已结束，但请求追踪保存失败") {
            RetryClass::UncertainOutcome
        } else if message.starts_with("模型请求失败（") {
            RetryClass::Transient
        } else if message.starts_with("无法创建模型连接:") {
            RetryClass::Configuration
        } else if message.starts_with("记忆提取模型") || message.starts_with("MiniMax ") {
            RetryClass::Contract
        } else {
            RetryClass::LocalWrite
        };
        Self::Request(class, message)
    }

    fn retry_class(&self) -> RetryClass {
        match self {
            Self::Request(class, _) => *class,
            Self::Contract(_) => RetryClass::Contract,
        }
    }

    fn into_message(self) -> String {
        match self {
            Self::Request(_, message) | Self::Contract(message) => message,
        }
    }
}

async fn extract_l1_conversation(
    transcript: &str,
) -> Result<Vec<crate::telemetry_store::L1MemoryCandidate>, String> {
    let provider = llm::memory_extraction_provider()?;
    extract_l1_with_provider(&provider, transcript)
        .await
        .map_err(L1ExtractError::into_message)
}

/// 一次完整的 L1 提取：首轮请求 + 契约解析；输出不合契约时先追加一轮
/// 自修复（见 [`repair_l1_output`]）。这里只产出 L1 正文，不调用决策模型；
/// 领域分类是显式后续阶段，由待提取/已整理页的整理分类流程执行。
async fn extract_l1_with_provider(
    provider: &llm::LlmProvider,
    transcript: &str,
) -> Result<Vec<crate::telemetry_store::L1MemoryCandidate>, L1ExtractError> {
    let purpose = crate::llm_trace::ModelPurpose::MemoryExtract;
    let text = llm::complete_text_for(provider, &l1_extraction_messages(transcript), None, purpose)
        .await
        .map_err(L1ExtractError::from_request_error)?;
    match parse_typed_l1_candidates(&text) {
        Ok(candidates) => Ok(candidates),
        Err(contract_error) => repair_l1_output(provider, &text, purpose, &contract_error).await,
    }
}

/// 首轮输出不合契约时的自修复轮：把模型自己的输出喂回去，用更强的格式
/// 约束要求改写。原样重发首轮提示词只会得到同样的散文输出（issue #9 的
/// 会话因此重试 3 次全部失败并永久卡在 failed），修复轮给模型一次低成本
/// 改写机会；原输出为空时无从改写，直接沿用原始错误。
async fn repair_l1_output(
    provider: &llm::LlmProvider,
    previous_output: &str,
    purpose: crate::llm_trace::ModelPurpose,
    original_error: &str,
) -> Result<Vec<crate::telemetry_store::L1MemoryCandidate>, L1ExtractError> {
    let Some(messages) = l1_repair_messages(previous_output) else {
        return Err(L1ExtractError::Contract(original_error.to_string()));
    };
    let repaired = llm::complete_text_for(provider, &messages, None, purpose)
        .await
        .map_err(|error| {
            let classified = L1ExtractError::from_request_error(error);
            L1ExtractError::Request(classified.retry_class(), format!("自修复请求失败：{}", classified.into_message()))
        })?;
    parse_typed_l1_candidates(&repaired).map_err(|_| {
        L1ExtractError::Contract(format!(
            "{original_error}；自修复轮仍未产出契约 JSON"
        ))
    })
}

/// 自修复轮的消息。用户消息原样携带首轮输出——修复轮据此改写，不再重读
/// 会话正文，成本只有首轮的零头。原输出全是空白时返回 None（无从改写）。
fn l1_repair_messages(previous_output: &str) -> Option<Vec<Value>> {
    let previous = previous_output.trim();
    if previous.is_empty() {
        return None;
    }
    let language = output_language_directive(previous);
    Some(vec![
        json!({"role": "system", "content": format!("你是本地 HiveDock 的记忆整理修复器。上一次整理的输出没有符合 JSON 契约，请把给出的内容改写为契约 JSON：{{\"memories\":[{{\"content\":\"...\",\"type\":\"summary|fact|decision|constraint|preference_candidate|open_item\",\"durability\":\"session|short_term|long_term\"}}]}}。要求：第一条必须是 type 为 summary、durability 为 session 的会话结论摘要；总共最多 3 条；只保留原输出中明确的事实与结论，不要臆测新增；若原输出表示没有值得沉淀的内容，就只输出一条概括该会话做了什么、结论如何的 summary。只输出 JSON 本身，不要代码块，不要任何解释文字。{language}")}),
        json!({"role": "user", "content": previous}),
    ])
}

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub struct MemoryImportResult {
    pub folder: String,
    pub scanned_files: u32,
    pub recognized_files: u32,
    pub skipped_files: u32,
    pub imported_memories: u32,
    pub message: String,
}

fn is_importable_memory_file(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|extension| extension.to_str())
            .map(|extension| extension.to_ascii_lowercase())
            .as_deref(),
        Some("md" | "txt" | "json" | "jsonl" | "yaml" | "yml")
    )
}

fn is_ignored_import_directory(path: &Path) -> bool {
    matches!(
        path.file_name().and_then(|name| name.to_str()),
        Some(
            ".git"
                | "node_modules"
                | "target"
                | "dist"
                | "build"
                | ".venv"
                | "venv"
                | "__pycache__"
                | "cache"
                | "blobs"
                | "binaries"
                | "vendor"
        )
    )
}

fn collect_import_files(
    directory: &Path,
    files: &mut Vec<PathBuf>,
    scanned: &mut u32,
    skipped: &mut u32,
    depth: u8,
) -> Result<(), String> {
    if depth > 12 || files.len() >= IMPORT_MAX_FILES {
        return Ok(());
    }
    let entries = fs::read_dir(directory).map_err(|error| format!("无法读取文件夹：{error}"))?;
    for entry in entries {
        if files.len() >= IMPORT_MAX_FILES {
            break;
        }
        let entry = entry.map_err(|error| format!("无法枚举文件夹内容：{error}"))?;
        let file_type = entry
            .file_type()
            .map_err(|error| format!("无法读取文件类型：{error}"))?;
        if file_type.is_symlink() {
            *skipped += 1;
            continue;
        }
        let path = entry.path();
        if file_type.is_dir() {
            if is_ignored_import_directory(&path) {
                *skipped += 1;
            } else {
                collect_import_files(&path, files, scanned, skipped, depth + 1)?;
            }
        } else if file_type.is_file() {
            *scanned += 1;
            if is_importable_memory_file(&path) {
                files.push(path);
            } else {
                *skipped += 1;
            }
        }
    }
    Ok(())
}

fn take_import_chunks(text: &str) -> Vec<String> {
    let chars = text.chars().collect::<Vec<_>>();
    chars
        .chunks(IMPORT_CHUNK_CHARS)
        .take(IMPORT_MAX_CHUNKS)
        .map(|chunk| chunk.iter().collect::<String>())
        .collect()
}

/// Manually import a folder of exported conversations or memory documents.
/// Only safe text formats are read and the selected source is never treated as
/// an executable configuration file.
#[tauri::command]
pub async fn memory_import_folder(
    telemetry: tauri::State<'_, crate::telemetry_store::TelemetryStore>,
    folder: String,
) -> Result<MemoryImportResult, String> {
    let root = PathBuf::from(&folder)
        .canonicalize()
        .map_err(|error| format!("无法访问选择的文件夹：{error}"))?;
    if !root.is_dir() {
        return Err("请选择一个文件夹，而不是单个文件".into());
    }

    let mut paths = Vec::new();
    let mut scanned = 0;
    let mut skipped = 0;
    collect_import_files(&root, &mut paths, &mut scanned, &mut skipped, 0)?;
    paths.sort();
    if paths.is_empty() {
        return Ok(MemoryImportResult {
            folder: root.display().to_string(),
            scanned_files: scanned,
            recognized_files: 0,
            skipped_files: skipped,
            imported_memories: 0,
            message: "未在该文件夹中找到可识别的记忆或会话文本文件".into(),
        });
    }

    let mut source = String::new();
    let mut recognized = 0u32;
    for path in paths {
        let metadata = match fs::metadata(&path) {
            Ok(metadata) => metadata,
            Err(_) => {
                skipped += 1;
                continue;
            }
        };
        if metadata.len() > 1_500_000 {
            skipped += 1;
            continue;
        }
        let content = match fs::read_to_string(&path) {
            Ok(content) => content,
            Err(_) => {
                skipped += 1;
                continue;
            }
        };
        let content = truncate_text(&content, IMPORT_MAX_FILE_CHARS);
        if content.trim().is_empty() {
            skipped += 1;
            continue;
        }
        let relative = path.strip_prefix(&root).unwrap_or(&path).display();
        let addition = format!("\n\n--- 文件：{relative} ---\n{content}");
        if source.chars().count() + addition.chars().count() > IMPORT_MAX_TOTAL_CHARS {
            break;
        }
        source.push_str(&addition);
        recognized += 1;
    }
    if source.trim().is_empty() {
        return Ok(MemoryImportResult {
            folder: root.display().to_string(),
            scanned_files: scanned,
            recognized_files: 0,
            skipped_files: skipped,
            imported_memories: 0,
            message: "识别到的文件没有可提取的文本内容".into(),
        });
    }

    let mut unique = HashSet::new();
    let mut candidates = Vec::new();
    for chunk in take_import_chunks(&source) {
        for candidate in extract_l1_conversation(&chunk).await? {
            let normalized = candidate
                .content
                .split_whitespace()
                .collect::<String>()
                .to_lowercase();
            if candidate.content.trim().len() >= 4 && unique.insert(normalized) {
                candidates.push(candidate);
            }
        }
    }
    if candidates.is_empty() {
        return Err("记忆模型未能从所选文件中提取有效记忆".into());
    }

    let source_key_digest = sha2::Sha256::digest(root.to_string_lossy().as_bytes());
    let import_key = format!(
        "manual-import:{}",
        crate::telemetry_store::hex(&source_key_digest)[..24].to_string()
    );
    let imported =
        telemetry.store_imported_memories(&import_key, &root.display().to_string(), &candidates)?;
    Ok(MemoryImportResult {
        folder: root.display().to_string(),
        scanned_files: scanned,
        recognized_files: recognized,
        skipped_files: skipped,
        imported_memories: imported as u32,
        message: format!("已从 {recognized} 个文本文件提取并写入 {imported} 条共享记忆"),
    })
}

fn truncate_text(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let truncated = text.chars().take(max_chars).collect::<String>();
    format!("{truncated}\n[内容已截断]")
}

/// Keep I/O error kinds so an expired path is distinct from a denied/corrupt read.
type TranscriptTurnReader = fn(&Path, &str) -> std::io::Result<Vec<(String, String)>>;

/// Populate newly introduced receipt previews from retained Stop records.
/// This never calls the LLM or memory backend; it only reads the original
/// local transcript and preserves user/assistant messages in the local ledger.
#[tauri::command]
pub async fn telemetry_backfill_conversations() -> Result<u32, String> {
    tauri::async_runtime::spawn_blocking(backfill_conversations_impl)
        .await.map_err(|error| error.to_string())?
}

/// 模型常见别名与未标注的 durability 归一化。拿不准（undetermined/缺失）时
/// 保守降级：summary 恒为 session，其余按 short_term 处理——宁可入库层级
/// 偏低，也不让整批记忆因一个标签被拒绝丢失。
fn normalize_l1_durability(raw: Option<&str>, memory_type: &str) -> String {
    let normalized = raw
        .map(|value| {
            value
                .trim()
                .to_ascii_lowercase()
                .replace([' ', '-', '_'], "")
        })
        .unwrap_or_default();
    match normalized.as_str() {
        "session" | "temporary" | "temp" => "session".into(),
        "shortterm" => "short_term".into(),
        "longterm" | "permanent" => "long_term".into(),
        // undetermined / unknown / 缺失 / 无法判断：保守取 short_term。
        _ => {
            if memory_type == "summary" {
                "session".into()
            } else {
                "short_term".into()
            }
        }
    }
}

/// 从模型输出中提取 memories 数组：容忍代码块、前后说明文字、裸数组、
/// `memory` 单数键等常见包装形态。返回 None 表示确实找不到任何数组。
fn extract_l1_memories_value(normalized: &str) -> Option<Value> {
    // 模型偶尔把键名写成单数 `memory`；契约里两个键都指同一数组。
    fn memories_array(value: &Value) -> Option<Value> {
        for key in ["memories", "memory"] {
            if let Some(values) = value.get(key).and_then(Value::as_array) {
                return Some(Value::Array(values.clone()));
            }
        }
        None
    }
    if let Ok(value) = serde_json::from_str::<Value>(normalized) {
        if let Some(values) = memories_array(&value) {
            return Some(values);
        }
        if value.is_array() {
            return Some(value);
        }
        return None;
    }
    // 整体不是合法 JSON：截取首个 '{' 到末个 '}'（或 '[' … ']'）再试一次。
    for (open, close) in [('{', '}'), ('[', ']')] {
        if let (Some(start), Some(end)) = (normalized.find(open), normalized.rfind(close)) {
            if start < end {
                if let Ok(value) = serde_json::from_str::<Value>(&normalized[start..=end]) {
                    if let Some(values) = memories_array(&value) {
                        return Some(values);
                    }
                    if value.is_array() {
                        return Some(value);
                    }
                }
            }
        }
    }
    // 括号不闭合（输出被截断）：逐元素回收 memories 数组里完整的对象。
    salvage_truncated_memories(normalized)
}

/// 契约失败时附在错误消息里的一小段模型原文。l1_error_detail 只保留 600
/// 字符，摘录压成单行并截到 200 字符，给错误前缀留出余量——此前只存错误
/// 消息不存原文，定位模型到底输出了什么只能靠重放请求。
fn output_excerpt(text: &str) -> String {
    let flattened = text.replace(['\n', '\r', '\t'], " ");
    let mut chars = flattened.chars();
    let excerpt: String = chars.by_ref().take(200).collect();
    if chars.next().is_some() {
        format!("{excerpt}…")
    } else {
        excerpt
    }
}

/// 截断补救：模型输出被 max_tokens 或服务端截断时 JSON 断在半途，整体
/// 解析与首尾大括号截取都会失败（括号不闭合）。定位 memories/memory 数组
/// 后逐元素扫描，只回收完整闭合的对象，丢弃断尾的残缺元素。
fn salvage_truncated_memories(normalized: &str) -> Option<Value> {
    let key_pos = ["memories", "memory"]
        .iter()
        .filter_map(|key| normalized.find(&format!("\"{key}\"")))
        .min()?;
    let array_start = normalized[key_pos..].find('[')? + key_pos;
    let bytes = normalized.as_bytes();
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    let mut elements: Vec<&str> = Vec::new();
    let mut element_start: Option<usize> = None;
    for (offset, &byte) in bytes.iter().enumerate().skip(array_start + 1) {
        let ch = byte as char;
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '{' => {
                if depth == 0 {
                    element_start = Some(offset);
                }
                depth += 1;
            }
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    if let Some(start) = element_start.take() {
                        elements.push(&normalized[start..=offset]);
                    }
                }
            }
            // 数组顶层遇到 ']' 即数组结束；未闭合的残缺元素自然丢弃。
            ']' if depth == 0 => break,
            _ => {}
        }
    }
    let values = elements
        .iter()
        .filter_map(|element| serde_json::from_str::<Value>(element).ok())
        .collect::<Vec<_>>();
    (!values.is_empty()).then_some(Value::Array(values))
}

/// 解析 L1 输出并做**修复式**校验：模型输出轻微偏离契约（顺序、条数、
/// durability 标签、JSON 包装）时自动修正，而不是整批拒绝——此前严格校验
/// 导致 20 个会话永久失败且重试无益。仅在完全无法解析或没有任何可用条目
/// 时才报错。
fn parse_typed_l1_candidates(
    text: &str,
) -> Result<Vec<crate::telemetry_store::L1MemoryCandidate>, String> {
    let normalized = text
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    let Some(values) =
        extract_l1_memories_value(normalized).and_then(|value| value.as_array().cloned())
    else {
        let excerpt = output_excerpt(normalized);
        return Err(if excerpt.is_empty() {
            "模型输出未符合 L1 JSON 契约，缺少 memories 数组（模型返回了空内容）".into()
        } else {
            format!("模型输出未符合 L1 JSON 契约，缺少 memories 数组。输出开头：{excerpt}")
        });
    };
    let mut candidates = Vec::new();
    for value in &values {
        let content = value
            .get("content")
            .or_else(|| value.get("memory"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|content| !content.is_empty());
        let memory_type = value
            .get("type")
            .or_else(|| value.get("memory_type"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|memory_type| !memory_type.is_empty());
        let (Some(content), Some(memory_type)) = (content, memory_type) else {
            continue;
        };
        let memory_type = memory_type.to_ascii_lowercase();
        if !matches!(
            memory_type.as_str(),
            "summary" | "fact" | "decision" | "constraint" | "preference_candidate" | "open_item"
        ) {
            continue;
        }
        candidates.push(crate::telemetry_store::L1MemoryCandidate {
            content: content.into(),
            durability: normalize_l1_durability(
                value.get("durability").and_then(Value::as_str),
                &memory_type,
            ),
            memory_type,
            domains: Vec::new(),
        });
    }
    if candidates.is_empty() {
        return Err(format!(
            "模型未输出任何可用的 L1 记忆。输出开头：{}",
            output_excerpt(normalized)
        ));
    }
    // 修复 1：summary 不在首位时移到首位（契约只要求第一条是 summary）。
    if let Some(index) = candidates
        .iter()
        .position(|candidate| candidate.memory_type == "summary")
    {
        let summary = candidates.remove(index);
        candidates.insert(0, summary);
    }
    // 修复 2：超过 3 条时保留 summary + 前 2 条其余记忆。
    candidates.truncate(3);
    Ok(candidates)
}

fn now_str() -> String {
    chrono::Local::now().format("%H:%M:%S").to_string()
}

#[tauri::command]
pub async fn memory_short_term_consolidate(
    telemetry: tauri::State<'_, crate::telemetry_store::TelemetryStore>,
    days: Option<i64>,
) -> Result<MemoryLayerRunResult, String> {
    begin_layer_refresh()?;
    let result = consolidate_l2(&telemetry, days.unwrap_or(30)).await;
    end_layer_refresh();
    result
}

#[tauri::command]
pub async fn memory_long_term_profile_draft(
    telemetry: tauri::State<'_, crate::telemetry_store::TelemetryStore>,
) -> Result<MemoryLayerRunResult, String> {
    begin_layer_refresh()?;
    let result = draft_l3(&telemetry).await;
    end_layer_refresh();
    result
}

#[tauri::command]
pub async fn memory_long_term_profile_publish(
    telemetry: tauri::State<'_, crate::telemetry_store::TelemetryStore>,
    document_id: String,
    content: Option<String>,
) -> Result<crate::telemetry_store::MemoryLayerDocument, String> {
    let store = telemetry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let document = store.publish_memory_layer_document(&document_id, content.as_deref())?;
        if document.layer != "l3" {
            return Err("只能发布 L3 Profile 草案".into());
        }
        Ok(document)
    }).await.map_err(|error| error.to_string())?
}

/// 手动编辑已发布的 L2 工作记忆正文：L2 生成即发布、没有发布闸门，
/// 保存即覆盖当前发布版，下一次注入与 L3 草案立刻生效。
#[tauri::command]
pub async fn memory_layer_document_update(
    telemetry: tauri::State<'_, crate::telemetry_store::TelemetryStore>,
    document_id: String,
    content: String,
) -> Result<crate::telemetry_store::MemoryLayerDocument, String> {
    let store = telemetry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        store.update_published_memory_layer_content(&document_id, &content)
    }).await.map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn memory_long_term_profile_delete_draft(
    telemetry: tauri::State<'_, crate::telemetry_store::TelemetryStore>,
    document_id: String,
) -> Result<(), String> {
    let store = telemetry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || store.delete_l3_draft(&document_id))
        .await.map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn memory_layer_documents(
    telemetry: tauri::State<'_, crate::telemetry_store::TelemetryStore>,
    layer: String,
) -> Result<Vec<crate::telemetry_store::MemoryLayerDocument>, String> {
    if !matches!(layer.as_str(), "l2" | "l3") {
        return Err("仅支持 L2 或 L3 记忆层".into());
    }
    telemetry.memory_layer_documents(&layer, 12)
}

pub(crate) fn connected_agent_count() -> u32 {
    let mut count = 0u32;
    for id in crate::agent_sources::AGENT_SOURCE_IDS {
        let connected = if id == "dsh" {
            crate::dsh_bridge::dsh_bridge_status().installed
                || hooks::hook_status_for(id.to_string())
                    .is_ok_and(|s| s.installed || !s.events.is_empty())
        } else {
            hooks::hook_status_for(id.to_string())
                .is_ok_and(|s| s.installed || !s.events.is_empty())
        };
        if connected {
            count += 1;
        }
    }
    count
}

#[tauri::command]
pub fn memory_hook_install(app: tauri::AppHandle, agent_type: String) -> Result<Vec<String>, String> {
    let events = hooks::install_hook_for(agent_type)?;
    crate::telemetry_store::trigger_local_ledger_scan(app);
    Ok(events)
}

#[tauri::command]
pub fn memory_hook_uninstall(agent_type: String) -> Result<(), String> {
    hooks::uninstall_hook_for(agent_type)
}

#[tauri::command]
pub async fn memory_hook_status(agent_type: String) -> Result<HookStatus, String> {
    // Status reads several Agent config files; keep it off the async workers.
    tauri::async_runtime::spawn_blocking(move || hooks::hook_status_for(agent_type))
        .await
        .map_err(|error| error.to_string())?
}

/// 沉淀管道状态（前端展示）。
#[derive(serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub struct IngestStatus {
    pub enabled: bool,
    pub buffered_sessions: usize,
    pub model_provider_id: Option<String>,
    pub model_ready: bool,
    pub manual_extraction_running: bool,
    pub manual_extraction_cancelling: bool,
    pub extraction_progress: ExtractionProgress,
    pub recent: Vec<IngestLog>,
}

#[tauri::command]
pub async fn memory_ingest_status(
    state: tauri::State<'_, IngestStore>,
) -> Result<IngestStatus, String> {
    let store = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let model_provider_id = llm::memory_extraction_config().provider_id;
        let model_ready = model_provider_id.as_deref()
            .is_some_and(|id| llm::memory_extraction_provider_by_id(id).is_ok());
        let manual_extraction = MANUAL_EXTRACTION.lock().unwrap();
        IngestStatus {
            enabled: store.is_enabled(),
            buffered_sessions: store.buffered_sessions(),
            model_provider_id,
            model_ready,
            manual_extraction_running: manual_extraction.is_some(),
            manual_extraction_cancelling: manual_extraction.as_ref().is_some_and(|sender| *sender.borrow()),
            extraction_progress: EXTRACTION_PROGRESS.lock().unwrap().clone(),
            recent: store.recent_logs(),
        }
    }).await.map_err(|error| error.to_string())
}

#[tauri::command]
pub fn memory_ingest_set_enabled(state: tauri::State<'_, IngestStore>, enabled: bool) {
    state.set_enabled(enabled);
}

/// Backfill complete conversations received before memory extraction was
/// configured, or that failed during a prior extraction attempt.
#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub struct OrganizeConversationsResult {
    pub attempted: u32,
    pub succeeded: u32,
    pub failed: u32,
    pub failure_reasons: Vec<String>,
    pub cancelled: bool,
}

#[tauri::command]
pub fn memory_ingest_cancel_organize() -> bool {
    let active = MANUAL_EXTRACTION.lock().unwrap();
    if let Some(sender) = active.as_ref() {
        sender.send_replace(true);
        true
    } else {
        false
    }
}

#[tauri::command]
pub async fn memory_ingest_organize_conversations() -> Result<OrganizeConversationsResult, String> {
    let run = ManualExtractionGuard::start()?;
    let ingest = ingest_store().ok_or("自动沉淀模块尚未初始化")?;
    let telemetry = crate::telemetry_store::shared_store().ok_or("本地对话账本尚未初始化")?;
    let native_imported = scan_native_transcripts(&telemetry, true)?;
    let pending = if run.cancelled() {
        Vec::new()
    } else {
        telemetry.pending_l1_conversations(1_000)?
    };
    ingest.log(IngestLog { at: now_str(), agent_id: GLOBAL_MEMORY_OWNER.into(), kind: "memory".into(), state: "working".into(), detail: format!("整理队列开始：原生扫描新增 {native_imported}；待处理 {} 个会话，每批 {ORGANIZE_BATCH_LIMIT} 个", pending.len()) });
    update_extraction_progress(|progress| {
        *progress = ExtractionProgress {
            total: pending.len() as u32,
            attempted: 0,
            succeeded: 0,
            failed: 0,
            batch_index: 0,
            batch_total: pending.len().div_ceil(ORGANIZE_BATCH_LIMIT as usize) as u32,
        };
    });
    let mut result = OrganizeConversationsResult {
        attempted: 0,
        succeeded: 0,
        failed: 0,
        failure_reasons: Vec::new(),
        cancelled: false,
    };
    'batches: for (batch_index, batch) in pending.chunks(ORGANIZE_BATCH_LIMIT as usize).enumerate() {
        if run.cancelled() { result.cancelled = true; break; }
        update_extraction_progress(|progress| progress.batch_index = batch_index as u32 + 1);
        ingest.log(IngestLog {
            at: now_str(),
            agent_id: GLOBAL_MEMORY_OWNER.into(),
            kind: "memory".into(),
            state: "working".into(),
            detail: format!(
                "正在执行第 {} 批（{} 个会话）",
                batch_index + 1,
                batch.len()
            ),
        });
        for conversation in batch {
            if run.cancelled() { result.cancelled = true; break 'batches; }
            result.attempted += 1;
            update_extraction_progress(|progress| progress.attempted += 1);
            let mut last_error = String::new();
            let mut stored = false;
            for retry in 0..=3 {
                if run.cancelled() { result.cancelled = true; break 'batches; }
                ingest.log(IngestLog {
                    at: now_str(),
                    agent_id: GLOBAL_MEMORY_OWNER.into(),
                    kind: "memory".into(),
                    state: "working".into(),
                    detail: format!("正在提取会话要点（第 {}/4 次）", retry + 1),
                });
                match run.extract(&conversation.conversation_text).await {
                    None => { result.cancelled = true; break 'batches; }
                    Some(Ok(Ok(candidates))) => {
                        if run.cancelled() { result.cancelled = true; break 'batches; }
                        let count = telemetry
                            .store_typed_l1_memories(&conversation.event_key, &candidates)?;
                        result.succeeded += 1;
                        update_extraction_progress(|progress| progress.succeeded += 1);
                        stored = true;
                        ingest.log(IngestLog {
                            at: now_str(),
                            agent_id: GLOBAL_MEMORY_OWNER.into(),
                            kind: "memory".into(),
                            state: "stored".into(),
                            detail: format!("整理完成：写入 {count} 条记忆"),
                        });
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
                if retry < 3 && !run.pause_before_retry().await {
                    result.cancelled = true;
                    break 'batches;
                }
            }
            if !stored {
                telemetry.set_l1_failure(&conversation.event_key, &last_error)?;
                result.failed += 1;
                update_extraction_progress(|progress| progress.failed += 1);
                let reason = format!("{}：{}", conversation.event_key, last_error);
                result.failure_reasons.push(reason.clone());
                ingest.log(IngestLog {
                    at: now_str(),
                    agent_id: GLOBAL_MEMORY_OWNER.into(),
                    kind: "memory".into(),
                    state: "retrying".into(),
                    detail: format!("整理失败，已重试 3 次：{reason}"),
                });
            }
        }
    }
    result.cancelled |= run.cancelled();
    ingest.log(IngestLog {
        at: now_str(),
        agent_id: GLOBAL_MEMORY_OWNER.into(),
        kind: "memory".into(),
        state: if result.cancelled { "cancelled" } else { "stored" }.into(),
        detail: format!(
            "整理队列{}：成功 {}，失败 {}",
            if result.cancelled { "已中断" } else { "结束" }, result.succeeded, result.failed
        ),
    });
    Ok(result)
}

/// 「待提取记忆」面板的会话列表：已完成但尚未成功提炼的会话，
/// 只带开头摘要，不返回完整对话正文。
#[tauri::command]
pub async fn memory_pending_l1_sessions(
    state: tauri::State<'_, crate::telemetry_store::TelemetryStore>,
    limit: Option<u32>,
) -> Result<Vec<crate::telemetry_store::PendingMemorySession>, String> {
    let telemetry = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || telemetry.pending_memory_session_list(limit.unwrap_or(200)))
        .await.map_err(|error| error.to_string())?
}

/// 面板弹窗用的完整 sanitized 对话正文（user/assistant 轮次）。
#[tauri::command]
pub async fn memory_l1_conversation_detail(
    state: tauri::State<'_, crate::telemetry_store::TelemetryStore>,
    event_key: String,
) -> Result<crate::telemetry_store::MemoryConversationDetail, String> {
    let telemetry = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        telemetry.conversation_detail_by_event_key(&event_key)?
            .ok_or_else(|| "未找到该会话的完整对话记录".to_string())
    }).await.map_err(|error| error.to_string())?
}

/// Organize a single staged conversation from the pending panel.  Extraction
/// still goes through the configured memory model; nothing is written when
/// the model is unavailable, and the row is marked failed with the reason.
#[tauri::command]
pub async fn memory_ingest_organize_session(
    event_key: String,
) -> Result<OrganizeConversationsResult, String> {
    let run = ManualExtractionGuard::start()?;
    let ingest = ingest_store().ok_or("自动沉淀模块尚未初始化")?;
    let telemetry = crate::telemetry_store::shared_store().ok_or("本地对话账本尚未初始化")?;
    let conversation = telemetry
        .conversation_by_event_key(&event_key)?
        .ok_or("该会话不在待提取列表中（可能已整理完成）")?;
    let mut result = OrganizeConversationsResult {
        attempted: 1,
        succeeded: 0,
        failed: 0,
        failure_reasons: Vec::new(),
        cancelled: false,
    };
    let mut last_error = String::new();
    let mut stored = false;
    for retry in 0..=1 {
        if run.cancelled() { result.cancelled = true; break; }
        ingest.log(IngestLog {
            at: now_str(),
            agent_id: GLOBAL_MEMORY_OWNER.into(),
            kind: "memory".into(),
            state: "working".into(),
            detail: format!("正在提取单个会话要点（第 {}/2 次）", retry + 1),
        });
        match run.extract(&conversation.conversation_text).await {
            None => { result.cancelled = true; break; }
            Some(Ok(Ok(candidates))) => {
                if run.cancelled() { result.cancelled = true; break; }
                let count =
                    telemetry.store_typed_l1_memories(&conversation.event_key, &candidates)?;
                result.succeeded = 1;
                stored = true;
                ingest.log(IngestLog {
                    at: now_str(),
                    agent_id: GLOBAL_MEMORY_OWNER.into(),
                    kind: "memory".into(),
                    state: "stored".into(),
                    detail: format!("单会话整理完成：写入 {count} 条记忆"),
                });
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
            result.cancelled = true;
            break;
        }
    }
    result.cancelled = !stored && (result.cancelled || run.cancelled());
    if result.cancelled {
        ingest.log(IngestLog {
            at: now_str(),
            agent_id: GLOBAL_MEMORY_OWNER.into(),
            kind: "memory".into(),
            state: "cancelled".into(),
            detail: "单会话记忆提取已中断".into(),
        });
    }
    if !stored && !result.cancelled {
        telemetry.set_l1_failure(&conversation.event_key, &last_error)?;
        result.failed = 1;
        result
            .failure_reasons
            .push(format!("{}：{}", conversation.event_key, last_error));
    }
    Ok(result)
}

/// Native L1 storage is the reliable source of completed-conversation memory.
/// Explicit, user-initiated L1 rebuild.  This never deletes L0 transcripts;
/// it only clears derived layers and requeues completed conversations.
#[tauri::command]
pub async fn local_memory_reset_for_reextraction(
    telemetry: tauri::State<'_, crate::telemetry_store::TelemetryStore>,
) -> Result<crate::telemetry_store::L1ResetResult, String> {
    let store = telemetry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || store.reset_l1_for_reextraction())
        .await.map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn local_memory_update(
    telemetry: tauri::State<'_, crate::telemetry_store::TelemetryStore>,
    id: String,
    content: String,
) -> Result<(), String> {
    let store = telemetry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || store.update_local_l1_memory(&id, &content))
        .await.map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn local_memory_delete(
    telemetry: tauri::State<'_, crate::telemetry_store::TelemetryStore>,
    id: String,
) -> Result<(), String> {
    let store = telemetry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || store.delete_local_l1_memory(&id))
        .await.map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn local_memory_delete_batch(
    telemetry: tauri::State<'_, crate::telemetry_store::TelemetryStore>,
    ids: Vec<String>,
) -> Result<crate::telemetry_store::BatchDeleteResult, String> {
    let store = telemetry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || store.delete_local_l1_memories_batch(&ids))
        .await.map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn local_memory_filter_delete_preview(
    telemetry: tauri::State<'_, crate::telemetry_store::TelemetryStore>,
    domain_id: Option<String>,
    memory_type: Option<String>,
) -> Result<crate::telemetry_store::FilterDeletePreview, String> {
    let store = telemetry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        store.preview_delete_local_l1_by_filter(domain_id.as_deref(), memory_type.as_deref())
    })
        .await.map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn local_memory_delete_by_filter(
    telemetry: tauri::State<'_, crate::telemetry_store::TelemetryStore>,
    domain_id: Option<String>,
    memory_type: Option<String>,
    include_user_defined: bool,
) -> Result<crate::telemetry_store::BatchDeleteResult, String> {
    let store = telemetry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        store.delete_local_l1_memories_by_filter(
            domain_id.as_deref(),
            memory_type.as_deref(),
            include_user_defined,
        )
    })
        .await.map_err(|error| error.to_string())?
}

/// 用户手动添加自定义长期记忆：固定 long_term 并标记 user_defined，
/// 自动整理与 L1 重建都会跳过它，只有用户能在面板删改；scope 指定
/// 归属层级（l2 工作记忆 / l3 长期 Profile，默认 l3），两层相互独立。
#[tauri::command]
pub async fn local_memory_add_user(
    telemetry: tauri::State<'_, crate::telemetry_store::TelemetryStore>,
    content: String,
    memory_type: Option<String>,
    scope: Option<String>,
) -> Result<crate::telemetry_store::LocalMemory, String> {
    let store = telemetry.inner().clone();
    let created = tauri::async_runtime::spawn_blocking(move || {
        let created = store.add_user_defined_l1_memory(
            &content, memory_type.as_deref().unwrap_or("fact"), scope.as_deref().unwrap_or("l3"),
        )?;
        let snapshot = store.find_l1_memory_by_id(&created.id).ok().flatten().map(|(s, _, _)| s);
        Ok::<_, String>((created, snapshot, store))
    }).await.map_err(|error| error.to_string())??;
    let (item, snapshot, store) = created;
    if let Some(snapshot) = snapshot {
        crate::memory_domain::spawn_best_effort_domain_classify(store, snapshot);
    }
    Ok(item)
}

// ────────────────────────────────────────────────────────────────────────────
// 节流巡检：定期冲刷静默超时的会话（由 lib.rs 启动的定时任务调用）
// ────────────────────────────────────────────────────────────────────────────
pub fn start_idle_flusher(store: IngestStore) {
    if store.flusher_started.swap(true, Ordering::AcqRel) {
        return;
    }
    tauri::async_runtime::spawn(async move {
        use futures_util::FutureExt;
        // Local setters wake us immediately. Cloud/external writes bypass
        // those commands, so observe their revision at most every 30 seconds.
        // Hook traffic and worker completions do not perform config I/O.
        let config_poll = Duration::from_secs(30);
        let idle = Duration::from_secs(store.idle_timeout_secs);
        let mut fingerprint = None;
        let mut config_dirty = true;
        let mut next_config_check = Instant::now();
        loop {
            if config_dirty || Instant::now() >= next_config_check {
                if let Ok(current) = llm::memory_extraction_config_fingerprint() {
                    if fingerprint != Some(current) {
                        store.inner.lock().unwrap().automatic.configuration_changed(Instant::now());
                    }
                    fingerprint = Some(current);
                }
                config_dirty = false;
                next_config_check = Instant::now() + config_poll;
            }
            if store.is_enabled() {
                loop {
                    let work = store.inner.lock().unwrap().automatic.take_ready(Instant::now(), idle);
                    let Some(mut work) = work else { break };
                    let worker_store = store.clone();
                    tauri::async_runtime::spawn(async move {
                        // An unexpected worker panic must not consume a slot
                        // forever or lose the immutable transcript batch.
                        let outcome = std::panic::AssertUnwindSafe(worker_store.ingest_memory(&mut work))
                            .catch_unwind().await;
                        let failure = outcome.unwrap_or_else(|_| {
                            let class = if work.prepared.is_some() { RetryClass::LocalWrite } else { RetryClass::UncertainOutcome };
                            worker_store.log_automatic_failure(&work, class, "自动提取任务意外中断");
                            Some(class)
                        });
                        worker_store.inner.lock().unwrap().automatic.finish(work, failure, Instant::now());
                        worker_store.automatic_wake.notify_one();
                    });
                }
            }
            let now = Instant::now();
            let config_delay = next_config_check.saturating_duration_since(now);
            let delay = if store.is_enabled() {
                store.inner.lock().unwrap().automatic.next_delay(now, idle, config_delay)
            } else {
                config_delay
            };
            tokio::select! {
                _ = store.automatic_wake.notified() => {},
                _ = llm::wait_for_memory_extraction_config_change() => { config_dirty = true; },
                _ = tokio::time::sleep(delay) => {},
            }
        }
    });
}

#[tauri::command]
pub async fn memory_auto_refresh_get(
    telemetry: tauri::State<'_, crate::telemetry_store::TelemetryStore>,
) -> Result<AutoRefreshConfig, String> {
    let store = telemetry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        Ok(parse_auto_refresh_config(
            store.app_setting_get_readonly::<Value>(AUTO_REFRESH_SETTING_KEY),
        ))
    }).await.map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn memory_auto_refresh_set(
    telemetry: tauri::State<'_, crate::telemetry_store::TelemetryStore>,
    enabled: bool,
    l2_days: u32,
    l3_days: u32,
) -> Result<AutoRefreshConfig, String> {
    let store = telemetry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        // 越界值收敛后回传，设置页据此显示生效值。
        let config = AutoRefreshConfig {
            enabled,
            l2_days: l2_days.clamp(1, 90),
            l3_days: l3_days.clamp(1, 365),
        };
        store.app_setting_set(AUTO_REFRESH_SETTING_KEY, &config)?;
        Ok(config)
    }).await.map_err(|error| error.to_string())?
}
