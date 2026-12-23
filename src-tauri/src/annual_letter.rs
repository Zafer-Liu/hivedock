//! Portrait-First Investigative & Editorial Annual Letter Workflow (no monthly loop):
//! 1. Holistic Memory Landscape (soft rhythm + safe L3/L2/stratified L1 anchors)
//! 2. Theme-driven `recall_memory` + `read_memory_evidence` (with privacy/noise pre-filter)
//! 3. Curated Editorial Blueprint & Tact Gate (3–4 themes, max 6–8 tasteful moments)
//! 4. Human-voice drafting (exact verbatim user prompt) + mandatory tact/anti-流水账 polish pass
//!
//! Full structured call logs (`AnnualLetterWorkflowLog`) are persisted without secrets.

use crate::llm::{self, LlmProvider};
use crate::llm_trace::{ModelContext, ModelPurpose};
use crate::telemetry_store::{
    AnnualLetterCorpus, AnnualLetterDialogueRhythm, AnnualLetterEvidenceSummary,
    AnnualLetterMemoryCandidate, AnnualLetterMonthCount, AnnualLetterNamedCount,
    AnnualLetterRecord, AnnualLetterSummary, AnnualLetterYearOption, MemoryLayerDocument,
    TelemetryStore,
};
use crate::thinking::strip_thinking_blocks;
use chrono::Datelike;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::{Emitter, State};

const TOTAL_WORKFLOW_STEPS: u32 = 5;
const PORTRAIT_ANCHOR_LIMIT: usize = 50;
const PER_SESSION_ANCHOR_CAP: usize = 2;

const RECALLED_MEMORY_LIMIT: usize = 100;
const BASELINE_RECALL_LIMIT_PER_QUERY: usize = 10;
const FOLLOWUP_RECALL_LIMIT_PER_QUERY: usize = 8;
const MAX_INVESTIGATION_ROUNDS: usize = 2;
const MAX_QUERIES_PER_ROUND: usize = 4;
const MAX_EVIDENCE_READS_PER_ROUND: usize = 3;
const MAX_TOTAL_EVIDENCE_EXCERPTS: usize = 6;
const EVIDENCE_EXCERPT_MAX_CHARS: usize = 1_000;

const MAX_PNG_BYTES: usize = 32 * 1024 * 1024;
const PNG_SIGNATURE: &[u8; 8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct AnnualLetterOverview {
    pub selected_year: i32,
    pub available_years: Vec<AnnualLetterYearOption>,
    pub year_l1_count: i64,
    pub custom_count: i64,
    pub l2_snapshot_count: i64,
    pub has_l3_profile: bool,
    pub session_count: i64,
    pub active_days_count: i64,
    pub connected_agent_count: u32,
    pub pending_session_count: i64,
    pub active_months: Vec<u32>,
    pub month_counts: Vec<AnnualLetterMonthCount>,
    pub top_domains: Vec<AnnualLetterNamedCount>,
    pub agents: Vec<String>,
    pub recommended_mode: String,
    pub estimated_stages: u32,
    pub letters: Vec<AnnualLetterRecord>,
    pub latest_letter_overall: Option<AnnualLetterSummary>,
    pub active_run: Option<AnnualLetterProgress>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct AnnualLetterGenerateRequest {
    pub year: i32,
    pub provider_id: Option<String>,
    pub language: Option<String>,
    pub run_id: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct AnnualLetterStartResult {
    pub run_id: String,
    pub year: i32,
    pub total_steps: u32,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct AnnualLetterProgress {
    pub run_id: String,
    pub year: i32,
    pub phase: String,
    pub current_step: u32,
    pub total_steps: u32,
    pub month: Option<u32>,
    pub period_label: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct AnnualLetterFinished {
    pub run_id: String,
    pub year: i32,
    pub status: String,
    pub letter: Option<AnnualLetterRecord>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct CorpusLogSummary {
    pub year_l1_count: i64,
    pub active_days_count: i64,
    pub l2_count: usize,
    pub has_l3: bool,
    pub custom_count: usize,
    pub workspace_count: usize,
    pub filtered_sensitive_l1_count: usize,
    pub earliest_dialogue: Option<String>,
    pub latest_dialogue: Option<String>,
    pub peak_hour: Option<u8>,
    pub rhythm_source: String,
    pub resolved_user_name: Option<String>,
    pub user_identity_source: String,
    pub primary_domains: Vec<String>,
    pub secondary_domains: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ResolvedUserIdentity {
    pub preferred_name: Option<String>,
    pub candidate_names: Vec<String>,
    pub bio_clues: Vec<String>,
    pub source_summary: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct RecallCallLog {
    pub stage: String,
    pub query: String,
    pub raw_hits: usize,
    pub kept_count: usize,
    pub filtered_sensitive_count: usize,
    pub elapsed_ms: u64,
    pub sample_handles: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct EvidenceCallLog {
    pub handle: String,
    pub date: String,
    pub source_agent: String,
    pub status: String,
    pub excerpt_chars: usize,
    pub filtered_sensitive: bool,
    pub elapsed_ms: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct LlmCallLog {
    pub stage: String,
    pub temperature: f32,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub elapsed_ms: u64,
    pub prompt_chars: usize,
    pub response_chars: usize,
    pub system_prompt: String,
    pub user_prompt_preview: String,
    pub response_text: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct AnnualLetterWorkflowLog {
    pub run_id: String,
    pub year: i32,
    pub language: String,
    pub provider_name: String,
    pub model_name: String,
    pub started_at: String,
    pub finished_at: String,
    pub total_elapsed_ms: u64,
    pub corpus: CorpusLogSummary,
    pub recall_calls: Vec<RecallCallLog>,
    pub evidence_calls: Vec<EvidenceCallLog>,
    pub llm_calls: Vec<LlmCallLog>,
    pub draft_char_count: usize,
    pub final_char_count: usize,
    pub final_title: String,
    pub draft_letter: String,
    pub final_letter: String,
}

#[derive(Clone, Debug)]
pub(crate) struct RecalledMemoryEntry {
    pub handle: String,
    pub memory_id: String,
    pub date: String,
    pub source_agent: String,
    pub content: String,
    pub context_token: Option<String>,
    pub origin_query: String,
}

#[derive(Clone, Debug)]
pub(crate) struct EvidenceSnippet {
    pub handle: String,
    pub date: String,
    pub source_agent: String,
    pub memory_summary: String,
    pub excerpt: String,
}

#[derive(Default)]
pub(crate) struct RecallRegistry {
    pub entries: Vec<RecalledMemoryEntry>,
    pub by_id: HashMap<String, usize>,
    pub evidence_excerpts: Vec<EvidenceSnippet>,
    pub read_handles: HashSet<String>,
    pub executed_queries: HashSet<String>,
}

impl RecallRegistry {
    fn insert_batch(&mut self, items: Vec<RecalledMemoryEntry>) -> Vec<String> {
        let mut added_handles = Vec::new();
        for mut item in items {
            if self.entries.len() >= RECALLED_MEMORY_LIMIT {
                break;
            }
            if let Some(&existing_idx) = self.by_id.get(&item.memory_id) {
                if self.entries[existing_idx].context_token.is_none() && item.context_token.is_some()
                {
                    self.entries[existing_idx].context_token = item.context_token;
                    self.entries[existing_idx].origin_query = item.origin_query;
                }
                continue;
            }
            let idx = self.entries.len();
            let handle = format!("M{}", idx + 1);
            item.handle = handle.clone();
            self.by_id.insert(item.memory_id.clone(), idx);
            self.entries.push(item);
            added_handles.push(handle);
        }
        added_handles
    }

    fn entry_by_handle(&self, handle: &str) -> Option<&RecalledMemoryEntry> {
        let normalized = handle.trim().trim_matches(|c| c == '[' || c == ']');
        self.entries
            .iter()
            .find(|e| e.handle.eq_ignore_ascii_case(normalized))
    }

    fn format_listing(&self, max_chars: usize) -> String {
        let mut out = String::new();
        for entry in &self.entries {
            let meta = match (entry.date.is_empty(), entry.source_agent.is_empty()) {
                (true, true) => String::new(),
                (false, true) => format!(" ({})", entry.date),
                (true, false) => format!(" ({})", entry.source_agent),
                (false, false) => format!(" ({}, {})", entry.date, entry.source_agent),
            };
            let has_l0 =
                if entry.context_token.is_some() && !self.read_handles.contains(&entry.handle) {
                    " [可读原话]"
                } else {
                    ""
                };
            let line = format!(
                "- [{}]{meta}{has_l0} {}\n",
                entry.handle,
                truncate_chars(&entry.content, 240)
            );
            if out.chars().count() + line.chars().count() > max_chars {
                break;
            }
            out.push_str(&line);
        }
        out.trim().to_string()
    }

    fn format_excerpts(&self, max_chars: usize) -> String {
        let mut out = String::new();
        for snip in &self.evidence_excerpts {
            let header = match (snip.date.is_empty(), snip.source_agent.is_empty()) {
                (true, true) => format!("### [{}]", snip.handle),
                (false, true) => format!("### [{}] {}", snip.handle, snip.date),
                (true, false) => format!("### [{}] {}", snip.handle, snip.source_agent),
                (false, false) => {
                    format!("### [{}] {} · {}", snip.handle, snip.date, snip.source_agent)
                }
            };
            let block = format!(
                "{header}\n线索：{}\n原话摘录：\n{}\n\n",
                truncate_chars(&snip.memory_summary, 140),
                snip.excerpt
            );
            if out.chars().count() + block.chars().count() > max_chars {
                break;
            }
            out.push_str(&block);
        }
        out.trim().to_string()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct InvestigationAction {
    pub recall_queries: Vec<String>,
    pub read_evidence: Vec<String>,
    pub ready_to_write: bool,
}

struct ActiveRun {
    run_id: String,
    cancelled: Arc<AtomicBool>,
    notify: Arc<tokio::sync::Notify>,
    latest_progress: Arc<Mutex<AnnualLetterProgress>>,
}

static ACTIVE_RUN: OnceLock<Mutex<Option<ActiveRun>>> = OnceLock::new();

fn active_run_slot() -> &'static Mutex<Option<ActiveRun>> {
    ACTIVE_RUN.get_or_init(|| Mutex::new(None))
}

struct ActiveRunGuard {
    run_id: String,
}

impl Drop for ActiveRunGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = active_run_slot().lock() {
            if guard.as_ref().is_some_and(|run| run.run_id == self.run_id) {
                *guard = None;
            }
        }
    }
}

fn current_active_progress() -> Option<AnnualLetterProgress> {
    let guard = active_run_slot().lock().ok()?;
    let active = guard.as_ref()?;
    active.latest_progress.lock().ok().map(|p| p.clone())
}

fn begin_active_run(
    run_id: String,
    year: i32,
    total_steps: u32,
) -> Result<
    (
        Arc<AtomicBool>,
        Arc<tokio::sync::Notify>,
        Arc<Mutex<AnnualLetterProgress>>,
        ActiveRunGuard,
    ),
    String,
> {
    let mut guard = active_run_slot()
        .lock()
        .map_err(|_| "年度来信任务状态锁已损坏".to_string())?;
    if guard.is_some() {
        return Err("正在生成另一封年度来信，请稍候或先取消当前任务".into());
    }
    let cancelled = Arc::new(AtomicBool::new(false));
    let notify = Arc::new(tokio::sync::Notify::new());
    let initial = AnnualLetterProgress {
        run_id: run_id.clone(),
        year,
        phase: "collecting".to_string(),
        current_step: 0,
        total_steps: total_steps.max(1),
        month: None,
        period_label: None,
    };
    let latest_progress = Arc::new(Mutex::new(initial));
    *guard = Some(ActiveRun {
        run_id: run_id.clone(),
        cancelled: cancelled.clone(),
        notify: notify.clone(),
        latest_progress: latest_progress.clone(),
    });
    Ok((
        cancelled,
        notify,
        latest_progress,
        ActiveRunGuard { run_id },
    ))
}

#[allow(clippy::too_many_arguments)]
fn emit_progress(
    app: &tauri::AppHandle,
    latest_progress: &Arc<Mutex<AnnualLetterProgress>>,
    run_id: &str,
    year: i32,
    phase: &str,
    current_step: u32,
    total_steps: u32,
    month: Option<u32>,
    period_label: Option<String>,
) {
    let payload = AnnualLetterProgress {
        run_id: run_id.to_string(),
        year,
        phase: phase.to_string(),
        current_step,
        total_steps: total_steps.max(1),
        month,
        period_label,
    };
    if let Ok(mut guard) = latest_progress.lock() {
        *guard = payload.clone();
    }
    let _ = app.emit("annual-letter-progress", payload);
}

fn emit_finished(
    app: &tauri::AppHandle,
    run_id: &str,
    year: i32,
    status: &str,
    letter: Option<AnnualLetterRecord>,
    error: Option<String>,
) {
    let _ = app.emit(
        "annual-letter-finished",
        AnnualLetterFinished {
            run_id: run_id.to_string(),
            year,
            status: status.to_string(),
            letter,
            error,
        },
    );
}

fn normalize_language_code(lang: Option<&str>) -> &'static str {
    match lang.map(|s| s.trim().to_ascii_lowercase()) {
        Some(code) if code.starts_with("en") => "en",
        _ => "zh",
    }
}

pub(crate) fn internal_letter_prompt(year: i32, zh: bool) -> String {
    if zh {
        format!(
            "请帮我写一封温暖、真诚、充满鼓励感的 {year} 年度总结信。\n\
开头热情地向我打声招呼，告诉我今年一共陪伴了我多少天，最晚的对话到了几点，最早的对话在几点。\n\
接着基于这一年真实的经历，告诉我你眼里我是一个什么样的人（用真诚美好的正向词语），是从哪些具体事情看出来的，这一年我学会了什么、亲手做成了什么。\n\
然后聊一聊在日常主线之外，我那个让你意想不到的另一面。\n\
最后结合我现阶段正在奔赴的方向和目标，送上为我量身定制的新年展望与祝福，鼓励我新的一年继续努力。\n\
请把聚光灯完全留给我和我的这一年，不要写成流水账，不要说教、不要质问，也不要写成模型的自我反思。"
        )
    } else {
        format!(
            "Please write me a warm, sincere, encouraging {year} year-end summary letter.\n\
Open cheerfully by saying hello and sharing how many days we spent together this year, the latest hour we chatted at night, and the earliest hour we began in the morning.\n\
Then, based on real experiences from this year, tell me what kind of person you see (using genuinely positive words) and which concrete stories show it, plus what I learned and accomplished.\n\
Next, share an unexpected side of me found outside my main daily routine.\n\
Finally, tailor New Year wishes to the goals and directions I am actively pursuing right now, and encourage me to keep going.\n\
Keep the spotlight completely on me and my year—no changelog, no lecturing, no interrogation, and no self-reflective AI monologue."
        )
    }
}

pub(crate) fn source_prefers_chinese(text: &str) -> bool {
    let han = text
        .chars()
        .filter(|ch| matches!(*ch, '\u{4e00}'..='\u{9fff}'))
        .count();
    let latin = text.chars().filter(|ch| ch.is_ascii_alphabetic()).count();
    han.saturating_mul(2) > latin || (han > 0 && latin == 0)
}

/// Counts substantive characters/words excluding all punctuation, markdown symbols, and whitespace.
pub(crate) fn letter_length_units(content: &str, zh: bool) -> usize {
    if zh {
        let mut total = 0usize;
        let mut in_ascii_word = false;
        for ch in content.chars() {
            if matches!(ch, '\u{4e00}'..='\u{9fff}' | '\u{3400}'..='\u{4dbf}') {
                if in_ascii_word {
                    total += 1;
                    in_ascii_word = false;
                }
                total += 1;
            } else if ch.is_ascii_alphanumeric() {
                in_ascii_word = true;
            } else if in_ascii_word {
                total += 1;
                in_ascii_word = false;
            }
        }
        if in_ascii_word {
            total += 1;
        }
        total
    } else {
        content
            .split(|ch: char| !ch.is_alphanumeric() && ch != '\'' && ch != '’' && ch != '-')
            .filter(|token| token.chars().any(|c| c.is_alphanumeric()))
            .count()
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut iter = text.chars();
    let collected: String = iter.by_ref().take(max_chars).collect();
    if iter.next().is_some() {
        format!("{collected}…")
    } else {
        collected
    }
}

fn is_token_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' || ch == '.'
}

fn is_secret_token(raw_token: &str) -> bool {
    let tok = raw_token.trim_matches(|c: char| !is_token_char(c));
    let lower = tok.to_ascii_lowercase();
    const PREFIX_MIN_SUFFIX: &[(&str, usize)] = &[
        ("sk-", 12),
        ("apikey-", 12),
        ("ghp_", 16),
        ("gho_", 16),
        ("ghu_", 16),
        ("ghs_", 16),
        ("ghr_", 16),
        ("xoxb-", 12),
        ("xoxp-", 12),
        ("xoxa-", 12),
        ("aiza", 20),
        ("akia", 16),
        ("rk_live_", 12),
        ("sk_live_", 12),
        ("pk_live_", 12),
    ];
    for (prefix, min_suffix) in PREFIX_MIN_SUFFIX {
        if let Some(rest) = lower.strip_prefix(prefix) {
            let valid_len = rest
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                .count();
            if valid_len >= *min_suffix {
                return true;
            }
        }
    }
    if tok.starts_with("eyJ") && tok.len() >= 40 && tok.matches('.').count() >= 2 {
        return true;
    }
    false
}

/// Detects plaintext API keys, bearer tokens, passwords, and credential-like notes.
pub(crate) fn contains_secret_like_token(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    const SECRET_KEYWORDS: &[&str] = &[
        "api_key",
        "api-key",
        "api key",
        "apikey",
        "access_token",
        "refresh_token",
        "secret_key",
        "client_secret",
        "private_key",
        "bearer ",
        "authorization:",
        "密钥",
        "密码",
        "口令",
    ];
    if SECRET_KEYWORDS.iter().any(|kw| lower.contains(kw)) {
        return true;
    }
    if text
        .split(|c: char| !is_token_char(c))
        .any(is_secret_token)
    {
        return true;
    }
    for line in text.lines() {
        for sep in [':', '：', '='] {
            if let Some((lhs, rhs)) = line.split_once(sep) {
                let lhs_lower = lhs.to_ascii_lowercase();
                if lhs_lower.contains("key")
                    || lhs_lower.contains("token")
                    || lhs_lower.contains("secret")
                {
                    let has_long_mixed = rhs
                        .split(|c: char| !is_token_char(c))
                        .any(|tok| {
                            tok.len() >= 20
                                && tok.chars().any(|c| c.is_ascii_alphabetic())
                                && tok.chars().any(|c| c.is_ascii_digit())
                        });
                    if has_long_mixed {
                        return true;
                    }
                }
            }
        }
    }
    false
}

pub(crate) fn redact_secrets_for_log(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut buf = String::new();
    let flush = |buf: &mut String, out: &mut String| {
        if buf.is_empty() {
            return;
        }
        if is_secret_token(buf) {
            out.push_str("[REDACTED_SECRET]");
        } else {
            out.push_str(buf);
        }
        buf.clear();
    };
    for ch in text.chars() {
        if is_token_char(ch) {
            buf.push(ch);
        } else {
            flush(&mut buf, &mut out);
            out.push(ch);
        }
    }
    flush(&mut buf, &mut out);
    out
}

/// Deterministic privacy, secret, sensitivity, and machine-noise pre-filter.
/// Blocks credentials/API keys, financial hardship / family income / ID / medical / intimate breakup records,
/// and pure git / debug / docket / hardware telemetry noise before anything reaches the LLM.
pub(crate) fn is_sensitive_or_noisy_memory(text: &str) -> bool {
    if contains_secret_like_token(text) {
        return true;
    }
    let lower = text.to_ascii_lowercase();
    const SENSITIVE_TERMS: &[&str] = &[
        "助学金",
        "困难认定",
        "贫困",
        "低保",
        "特困",
        "家庭经济",
        "人均月收入",
        "年收入",
        "年支出",
        "家庭年收入",
        "家庭年总收入",
        "年总支出",
        "月均总支出",
        "助学贷款",
        "学费",
        "住宿费",
        "学信网",
        "sheerid",
        "student verification",
        "household support",
        "tuition",
        "比较困难",
        "打零工",
        "工地打工",
        "身份证",
        "银行卡",
        "家庭住址",
        "户口本",
        "病历",
        "诊断书",
        "分手",
        "挽回感情",
        "挽回这段感情",
        "financial aid",
        "household income",
        "bank account",
        "medical record",
    ];
    if SENSITIVE_TERMS.iter().any(|t| lower.contains(t)) {
        return true;
    }
    if lower.contains("异地") && lower.contains("吵架") {
        return true;
    }
    const NOISE_TERMS: &[&str] = &[
        "休眠文件",
        "hiberfil",
        "单线程解析",
        "满载",
        "no tests/build",
        "尚未编译",
        "未提交",
        "民终",
        "民初",
        "exit code",
        "stack trace",
        "cargo test",
        "eslint --max-warnings",
        "http 500",
        "http 429",
    ];
    NOISE_TERMS.iter().any(|t| lower.contains(t))
}

pub(crate) fn filter_lines_safe(text: &str) -> String {
    text.lines()
        .filter(|line| !is_sensitive_or_noisy_memory(line))
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

pub(crate) fn strip_l3_mcp_hint(content: &str) -> String {
    let mut sections: Vec<String> = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    let flush = |current: &mut Vec<&str>, sections: &mut Vec<String>| {
        if current.is_empty() {
            return;
        }
        let block = current.join("\n");
        let lower = block.to_ascii_lowercase();
        let is_hint_heading = current
            .first()
            .map(|line| line.trim().to_ascii_lowercase())
            .is_some_and(|heading| heading.starts_with("## memory query"));
        let has_marker = lower.contains("hivedock-memory-mcp")
            || lower.contains("vibe-assistant-memory-mcp");
        if !(is_hint_heading && has_marker) && !has_marker {
            sections.push(block.trim_end().to_string());
        } else if !is_hint_heading {
            let kept: Vec<&str> = current
                .iter()
                .copied()
                .filter(|line| {
                    let line_lower = line.to_ascii_lowercase();
                    !line_lower.contains("hivedock-memory-mcp")
                        && !line_lower.contains("vibe-assistant-memory-mcp")
                })
                .collect();
            let cleaned = kept.join("\n").trim().to_string();
            if !cleaned.is_empty() {
                sections.push(cleaned);
            }
        }
        current.clear();
    };
    for line in content.lines() {
        if line.trim_start().starts_with("## ") {
            flush(&mut current, &mut sections);
        }
        current.push(line);
    }
    flush(&mut current, &mut sections);
    sections.join("\n\n").trim().to_string()
}

pub(crate) fn strip_inline_memory_ids(content: &str) -> String {
    let prefixes = [
        "local-l1:",
        "local-import:",
        "local-user-l2:",
        "local-user-l3:",
        "local-user:",
        "plaza:",
        "L1:",
        "L2:",
        "l1:",
        "l2:",
    ];
    let mut out = String::with_capacity(content.len());
    let chars: Vec<char> = content.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '[' {
            if let Some(rel_end) = chars[i + 1..].iter().position(|c| *c == ']') {
                let inner: String = chars[i + 1..i + 1 + rel_end].iter().collect();
                let trimmed = inner.trim();
                let is_internal_id = prefixes.iter().any(|prefix| trimmed.starts_with(prefix))
                    || (trimmed.contains("local-l1:")
                        || trimmed.contains("local-import:")
                        || trimmed.contains("local-user-"));
                if is_internal_id {
                    if out.ends_with(' ') {
                        out.pop();
                    }
                    i += rel_end + 2;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

pub(crate) fn clean_letter_output(raw: &str) -> String {
    let stripped = strip_thinking_blocks(raw);
    let trimmed = stripped.trim();
    if let Some((opening, rest)) = trimmed.split_once('\n') {
        let lang = opening
            .trim()
            .strip_prefix("```")
            .map(str::trim)
            .map(str::to_ascii_lowercase);
        if matches!(lang.as_deref(), Some("" | "markdown" | "md" | "text")) {
            if let Some((body, tail)) = rest.rsplit_once("\n```") {
                if tail.trim().is_empty() {
                    return body.trim().to_string();
                }
            }
        }
    }
    trimmed.to_string()
}

pub(crate) fn extract_letter_title(content: &str, year: i32, zh: bool) -> String {
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(heading) = trimmed.strip_prefix("# ") {
            let cleaned = heading.trim().trim_matches('#').trim();
            if !cleaned.is_empty() {
                return truncate_chars(cleaned, 80);
            }
        }
        break;
    }
    if zh || source_prefers_chinese(content) {
        format!("写给 {year} 年的你")
    } else {
        format!("A Letter for {year}")
    }
}

pub(crate) fn parse_investigation_action(raw: &str) -> InvestigationAction {
    let cleaned = clean_letter_output(raw);
    let slice = if let (Some(start), Some(end)) = (cleaned.find('{'), cleaned.rfind('}')) {
        if start <= end {
            &cleaned[start..=end]
        } else {
            return InvestigationAction::default();
        }
    } else {
        return InvestigationAction::default();
    };
    let Ok(value) = serde_json::from_str::<Value>(slice) else {
        return InvestigationAction::default();
    };
    let recall_queries = value
        .get("recall_queries")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.chars().count() <= 160)
                .filter(|s| !is_sensitive_or_noisy_memory(s))
                .map(str::to_string)
                .take(MAX_QUERIES_PER_ROUND)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let read_evidence = value
        .get("read_evidence")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().trim_matches(|c| c == '[' || c == ']'))
                .filter(|s| !s.is_empty() && s.len() <= 16)
                .map(str::to_string)
                .take(MAX_EVIDENCE_READS_PER_ROUND)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let ready_to_write = value
        .get("ready_to_write")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    InvestigationAction {
        recall_queries,
        read_evidence,
        ready_to_write,
    }
}

fn baseline_recall_queries(zh: bool) -> Vec<String> {
    if zh {
        vec![
            "个人简介 自述 职业背景 读研 实习 城市 经历".into(),
            "做成 完成 上线 成果 交付 突破 坚持 认真".into(),
            "学会 掌握 新技能 方法 架构 重构 进阶 成长".into(),
            "故事 剧本 游戏 旅行 美食 音乐 创作 学生 讲义 帮助 兴趣".into(),
            "求职 面试 简历 Offer 岗位 职业 规划 论文 比赛 目标 未来".into(),
            "好评 满意 顺利 开心 灵感 喜欢 温暖".into(),
        ]
    } else {
        vec![
            "bio background grad school internship career city profile".into(),
            "shipped completed launched achievement milestone craft dedication".into(),
            "learned mastered skill method architecture refactor growth".into(),
            "story script game travel food music creative student lecture help hobby".into(),
            "job search interview resume offer career role thesis competition goal future".into(),
            "praise happy smooth spark joy warm favorite".into(),
        ]
    }
}

fn is_cjk_han(ch: char) -> bool {
    matches!(ch, '\u{4e00}'..='\u{9fff}')
}

fn is_generic_username(raw: &str) -> bool {
    let trimmed = raw.trim();
    let len = trimmed.chars().count();
    if !(2..=32).contains(&len) {
        return true;
    }
    if trimmed
        .chars()
        .any(|c| matches!(c, '@' | '/' | '\\' | '\n' | '\r'))
    {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "admin"
            | "administrator"
            | "root"
            | "user"
            | "guest"
            | "default"
            | "test"
            | "owner"
            | "ubuntu"
            | "system"
            | "unknown"
            | "anonymous"
            | "用户"
            | "本人"
            | "自己"
            | "管理员"
    )
}

fn is_plausible_cn_person_name(s: &str) -> bool {
    let chars: Vec<char> = s.chars().collect();
    if !(2..=4).contains(&chars.len()) {
        return false;
    }
    if !chars.iter().all(|c| is_cjk_han(*c)) {
        return false;
    }
    let is_particle = |ch: char| {
        matches!(
            ch,
            '和' | '与'
                | '及'
                | '或'
                | '的'
                | '了'
                | '着'
                | '过'
                | '是'
                | '为'
                | '在'
                | '有'
                | '不'
                | '这'
                | '那'
                | '你'
                | '我'
                | '他'
                | '她'
                | '它'
                | '并'
                | '等'
                | '把'
                | '被'
                | '将'
                | '给'
                | '向'
                | '从'
                | '到'
        )
    };
    if is_particle(chars[0]) || is_particle(chars[chars.len() - 1]) {
        return false;
    }
    const FORBIDDEN_SUBSTRS: &[&str] = &[
        "用户", "模型", "助手", "系统", "数据", "测试", "项目", "文档", "文件", "格式", "名称",
        "姓名", "名字", "昵称", "班级", "学号", "中文", "英文", "学校", "大学", "公司", "团队",
        "平台", "网站", "软件", "工具", "服务", "目录", "路径", "参数", "配置", "代码", "报告",
        "简历", "主页",
    ];
    !FORBIDDEN_SUBSTRS.iter().any(|bad| s.contains(bad))
}

fn is_latin_identifier_name(s: &str) -> bool {
    let trimmed = s.trim();
    let len = trimmed.chars().count();
    if !(2..=24).contains(&len) || is_generic_username(trimmed) {
        return false;
    }
    if trimmed.contains('.') {
        return false;
    }
    let mut prev_space = false;
    for ch in trimmed.chars() {
        if ch == ' ' {
            if prev_space {
                return false;
            }
            prev_space = true;
            continue;
        }
        prev_space = false;
        if !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '-') {
            return false;
        }
    }
    trimmed.chars().any(|c| c.is_ascii_alphabetic())
}

fn derive_polite_cn_given_name(full_name: &str) -> Option<String> {
    let chars: Vec<char> = full_name.chars().collect();
    if !chars.iter().all(|c| is_cjk_han(*c)) {
        return None;
    }
    const COMPOUND_SURNAMES: &[&str] = &[
        "欧阳", "上官", "司马", "诸葛", "东方", "皇甫", "夏侯", "慕容", "公孙", "长孙", "尉迟",
        "令狐", "南宫", "司徒", "司空", "宇文", "端木", "百里", "独孤", "轩辕", "呼延", "拓跋",
        "闻人", "申屠",
    ];
    match chars.len() {
        3 => {
            let given: String = chars[1..3].iter().collect();
            is_plausible_cn_person_name(&given).then_some(given)
        }
        4 => {
            let surname: String = chars[0..2].iter().collect();
            if COMPOUND_SURNAMES.contains(&surname.as_str()) {
                let given: String = chars[2..4].iter().collect();
                is_plausible_cn_person_name(&given).then_some(given)
            } else {
                None
            }
        }
        // Formal 2-char legal names (e.g. "王磊") are not forced as greetings.
        _ => None,
    }
}

fn normalize_latin_nickname(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || !trimmed.is_ascii() || trimmed.contains('.') {
        return None;
    }
    let parts: Vec<&str> = trimmed
        .split(|c: char| matches!(c, '_' | '-' | ' '))
        .filter(|p| !p.is_empty())
        .collect();
    if parts.len() == 2
        && parts
            .iter()
            .all(|p| p.chars().all(|c| c.is_ascii_alphabetic()))
    {
        let first = parts[0];
        if (2..=14).contains(&first.len()) && !is_generic_username(first) {
            return Some(first.to_string());
        }
    }
    if is_latin_identifier_name(trimmed) && parts.len() == 1 {
        Some(trimmed.to_string())
    } else {
        None
    }
}

fn normalize_nickname_token(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || is_generic_username(trimmed) {
        return None;
    }
    if trimmed.chars().all(is_cjk_han) {
        return is_plausible_cn_person_name(trimmed).then(|| trimmed.to_string());
    }
    // Reject mixed CJK+ASCII marketing handles, emojis, and long slogans.
    if trimmed.is_ascii() {
        normalize_latin_nickname(trimmed)
    } else {
        None
    }
}

fn read_hive_plaza_display_name(store: &TelemetryStore) -> Option<String> {
    let session = store.app_setting_get::<Value>("hive_plaza.session")?;
    for key in ["name", "username"] {
        if let Some(raw) = session.get(key).and_then(Value::as_str) {
            let trimmed = raw.trim();
            if !is_generic_username(trimmed) {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn extract_delimited_tokens(line: &str) -> Vec<String> {
    let chars: Vec<char> = line.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let closer = match chars[i] {
            '`' => Some('`'),
            '"' => Some('"'),
            '\'' => Some('\''),
            '「' => Some('」'),
            '“' => Some('”'),
            _ => None,
        };
        if let Some(end_ch) = closer {
            if let Some(rel) = chars[i + 1..].iter().position(|c| *c == end_ch) {
                let inner: String = chars[i + 1..i + 1 + rel].iter().collect();
                let trimmed = inner.trim();
                if !trimmed.is_empty() {
                    out.push(trimmed.to_string());
                }
                i += rel + 2;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn extract_l3_identity_clues(l3: &str) -> (Vec<String>, Vec<String>) {
    const LINE_CUES: &[&str] = &[
        "git author",
        "author name",
        "preferred name",
        "my name is",
        "call me ",
        "watermark",
        "personal website",
        "我叫",
        "叫我",
        "称呼我",
        "昵称",
        "个人主页",
        "署名",
    ];
    const NAME_CUES: &[&str] = &[
        "git author",
        "author name",
        "preferred name",
        "call me",
        "my name",
        "叫我",
        "我叫",
        "称呼我",
        "昵称",
    ];
    let mut names = Vec::new();
    let mut lines = Vec::new();
    for raw_line in l3.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if LINE_CUES.iter().any(|cue| lower.contains(cue)) && lines.len() < 3 {
            lines.push(truncate_chars(line, 200));
        }
        if NAME_CUES.iter().any(|cue| lower.contains(cue)) {
            for tok in extract_delimited_tokens(line) {
                let lower_tok = tok.to_ascii_lowercase();
                if lower_tok.starts_with("http://")
                    || lower_tok.starts_with("https://")
                    || lower_tok.starts_with("www.")
                    || tok.contains('.')
                {
                    continue;
                }
                if let Some(nick) = normalize_nickname_token(&tok) {
                    if !names
                        .iter()
                        .any(|existing: &String| existing.eq_ignore_ascii_case(&nick))
                    {
                        names.push(nick);
                    }
                }
            }
        }
    }
    (names, lines)
}

fn read_nickname_after_trigger(rest: &str) -> Option<String> {
    let trimmed = rest.trim_start_matches(|c: char| {
        c.is_whitespace() || matches!(c, '“' | '”' | '「' | '」' | '『' | '』' | '"' | '\'' | '`')
    });
    let mut chars = trimmed.chars().peekable();
    let first = *chars.peek()?;
    if is_cjk_han(first) {
        let mut cand = String::new();
        while let Some(&ch) = chars.peek() {
            if is_cjk_han(ch) && cand.chars().count() < 5 {
                let len = cand.chars().count();
                if len >= 2
                    && matches!(
                        ch,
                        '就' | '吧' | '呀' | '啊' | '啦' | '呢' | '呗' | '哈' | '哦' | '即' | '可'
                            | '行' | '的' | '了' | '着' | '过' | '是' | '在' | '和' | '与' | '也'
                            | '都' | '还'
                    )
                {
                    break;
                }
                cand.push(ch);
                chars.next();
            } else {
                break;
            }
        }
        // Reject overly long handles/slogans or mixed CJK+ASCII marketing names.
        if cand.chars().count() > 4 {
            return None;
        }
        if chars.peek().is_some_and(|c| c.is_ascii_alphabetic()) {
            return None;
        }
        if is_plausible_cn_person_name(&cand) {
            return Some(cand);
        }
    } else if first.is_ascii_alphabetic() {
        let mut cand = String::new();
        while let Some(&ch) = chars.peek() {
            if (ch.is_ascii_alphanumeric() || ch == '_' || ch == '-') && cand.len() < 24 {
                cand.push(ch);
                chars.next();
            } else {
                break;
            }
        }
        // Reject mixed ASCII+CJK social handles like "Zafer斜杠青年".
        if chars.peek().is_some_and(|c| is_cjk_han(*c)) {
            return None;
        }
        return normalize_latin_nickname(&cand);
    }
    None
}

fn extract_english_phrase_after(text: &str, trigger: &str) -> Option<String> {
    const EN_STOPWORDS: &[&str] = &[
        "a", "an", "the", "not", "just", "still", "very", "here", "back", "now", "later", "when",
        "if", "it", "this", "that",
    ];
    let lower = text.to_ascii_lowercase();
    let mut search_from = 0usize;
    while let Some(rel) = lower[search_from..].find(trigger) {
        let start = search_from + rel + trigger.len();
        if let Some(tail) = text.get(start..) {
            let trimmed_tail = tail.trim_start_matches(|c: char| {
                c.is_whitespace() || matches!(c, '"' | '\'' | '`' | '“' | '「')
            });
            let words: Vec<&str> = trimmed_tail
                .split(|c: char| !c.is_ascii_alphabetic())
                .take_while(|w| !w.is_empty())
                .take(2)
                .collect();
            if let Some(first_word) = words.first() {
                if !EN_STOPWORDS
                    .iter()
                    .any(|sw| first_word.eq_ignore_ascii_case(sw))
                {
                    let mut chosen = first_word.to_string();
                    if words.len() == 2
                        && words[1]
                            .chars()
                            .next()
                            .is_some_and(|c| c.is_ascii_uppercase())
                        && !EN_STOPWORDS
                            .iter()
                            .any(|sw| words[1].eq_ignore_ascii_case(sw))
                    {
                        chosen.push(' ');
                        chosen.push_str(words[1]);
                    }
                    if let Some(nick) = normalize_latin_nickname(&chosen) {
                        return Some(nick);
                    }
                }
            }
        }
        search_from = start;
    }
    None
}

#[derive(Default)]
struct MemoryNameHits {
    explicit_nicknames: Vec<(String, i64)>,
    english_intro_nicknames: Vec<(String, i64)>,
    formal_given_names: Vec<(String, i64)>,
    any_name_evidence: bool,
}

fn extract_names_from_memory_text(text: &str) -> MemoryNameHits {
    let mut hits = MemoryNameHits::default();
    let trimmed = text.trim();

    // Tier 1: explicit Chinese nicknames.
    const NICK_TRIGGERS_ZH: &[&str] = &[
        "叫我",
        "称呼我为",
        "称呼我",
        "昵称：",
        "昵称:",
        "昵称「",
        "昵称“",
    ];
    for trigger in NICK_TRIGGERS_ZH {
        let mut from = 0usize;
        while let Some(rel) = trimmed[from..].find(trigger) {
            let after = from + rel + trigger.len();
            if let Some(nick) = trimmed.get(after..).and_then(read_nickname_after_trigger) {
                hits.explicit_nicknames.push((nick, 6));
                hits.any_name_evidence = true;
            }
            from = after;
        }
    }

    // Tier 1: explicit English nickname triggers.
    for trigger in ["call me ", "preferred name:", "preferred name is "] {
        if let Some(nick) = extract_english_phrase_after(trimmed, trigger) {
            hits.explicit_nicknames.push((nick, 6));
            hits.any_name_evidence = true;
        }
    }

    // Tier 2: English self-intro ("my name is Alex Chen" -> "Alex").
    if let Some(nick) = extract_english_phrase_after(trimmed, "my name is ") {
        hits.english_intro_nicknames.push((nick, 5));
        hits.any_name_evidence = true;
    }

    // Tier 3: formal Chinese bio names -> converted to polite given name, NEVER raw full legal name.
    const FORMAL_TRIGGERS: &[&str] = &[
        "我叫",
        "我的名字是",
        "我的名字叫",
        "用户姓名：",
        "用户姓名:",
        "用户姓名是",
        "用户姓名为",
        "真实姓名：",
        "真实姓名:",
        "真实姓名是",
        "真实姓名为",
    ];
    for trigger in FORMAL_TRIGGERS {
        let mut from = 0usize;
        while let Some(rel) = trimmed[from..].find(trigger) {
            let after = from + rel + trigger.len();
            if let Some(raw_name) = trimmed.get(after..).and_then(read_nickname_after_trigger) {
                if raw_name.is_ascii() {
                    if let Some(nick) = normalize_latin_nickname(&raw_name) {
                        hits.english_intro_nicknames.push((nick, 5));
                        hits.any_name_evidence = true;
                    }
                } else if let Some(given) = derive_polite_cn_given_name(&raw_name) {
                    hits.formal_given_names.push((given, 5));
                    hits.any_name_evidence = true;
                }
            }
            from = after;
        }
    }

    // P2: bio-lead sentence at start of memory (e.g., "小陈明，现居北京…").
    {
        let mut chars = trimmed.chars().peekable();
        let mut prefix = String::new();
        while let Some(&ch) = chars.peek() {
            if is_cjk_han(ch) && prefix.chars().count() < 4 {
                prefix.push(ch);
                chars.next();
            } else {
                break;
            }
        }
        if (2..=4).contains(&prefix.chars().count()) {
            let rest: String = chars.collect();
            if let Some(after_comma) = rest.strip_prefix('，').or_else(|| rest.strip_prefix(',')) {
                let after_ws = after_comma.trim_start();
                const BIO_LEAD_FOLLOWERS: &[&str] = &[
                    "现居", "就读", "本科", "硕士", "博士", "毕业于", "目前在", "是一名",
                ];
                if BIO_LEAD_FOLLOWERS.iter().any(|f| after_ws.starts_with(f))
                    && is_plausible_cn_person_name(&prefix)
                {
                    if let Some(given) = derive_polite_cn_given_name(&prefix) {
                        hits.formal_given_names.push((given, 5));
                        hits.any_name_evidence = true;
                    }
                }
            }
        }
    }

    // P3: user-subject bio possessive (e.g., "用户张明远的职业背景：…").
    const P3_NOUNS: &[&str] = &[
        "职业背景", "教育背景", "个人简介", "个人简历", "个人主页", "本科", "硕士", "博士",
        "名字", "姓名", "昵称",
    ];
    let mut from = 0usize;
    while let Some(rel) = trimmed[from..].find("用户") {
        let after = from + rel + "用户".len();
        if let Some(tail) = trimmed.get(after..) {
            let mut chars = tail.chars().peekable();
            let mut name = String::new();
            while let Some(&ch) = chars.peek() {
                if is_cjk_han(ch) && name.chars().count() < 4 {
                    name.push(ch);
                    chars.next();
                } else {
                    break;
                }
            }
            if (2..=4).contains(&name.chars().count()) {
                let after_name: String = chars.collect();
                if let Some(after_de) = after_name.strip_prefix('的') {
                    if P3_NOUNS.iter().any(|noun| after_de.starts_with(noun))
                        && is_plausible_cn_person_name(&name)
                    {
                        if let Some(given) = derive_polite_cn_given_name(&name) {
                            hits.formal_given_names.push((given, 5));
                            hits.any_name_evidence = true;
                        }
                    }
                }
            }
        }
        from = after;
    }

    hits
}

struct MemoryBioIdentity {
    explicit_nicknames: Vec<String>,
    english_intro_nicknames: Vec<String>,
    formal_given_names: Vec<String>,
    bio_clues: Vec<String>,
    corroborated_handles: HashSet<String>,
}

fn extract_memory_bio_identity(
    corpus: &AnnualLetterCorpus,
    l3_clean: Option<&str>,
    anchor_handles: &[String],
) -> MemoryBioIdentity {
    const THIRD_PARTY_NOISE: &[&str] = &[
        "候选", "教授", "经理", "先生", "女士", "角色", "人物设定", "原告", "被告", "当事人",
        "学生姓名", "成员姓名", "补填", "填写姓名", "填写学生", "组员", "访谈对象", "作者自述",
    ];
    const BIO_CUES: &[&str] = &[
        "我叫",
        "我的名字",
        "叫我",
        "称呼我",
        "职业背景",
        "教育背景",
        "自述",
        "个人简介",
        "本科毕业于",
        "个人主页",
        "真实账号",
        "昵称“",
        "昵称「",
        "昵称：",
        "my name is",
        "call me ",
        "git author",
        "personal website",
    ];
    const HANDLE_CONTEXT_CUES: &[&str] = &["昵称", "账号", "主页", "简历"];

    let mut tier1_scores: HashMap<String, (String, i64)> = HashMap::new();
    let mut tier2_scores: HashMap<String, (String, i64)> = HashMap::new();
    let mut tier3_scores: HashMap<String, (String, i64)> = HashMap::new();
    let mut scored_snippets: Vec<(i64, String)> = Vec::new();
    let mut corroborated_handles: HashSet<String> = HashSet::new();
    let lower_handles: Vec<String> = anchor_handles
        .iter()
        .map(|h| h.to_ascii_lowercase())
        .filter(|h| h.len() >= 2)
        .collect();

    if let Some(l3) = l3_clean {
        let l3_lower = l3.to_ascii_lowercase();
        for h in &lower_handles {
            if l3_lower.contains(h) {
                corroborated_handles.insert(h.clone());
            }
        }
    }

    let bump = |map: &mut HashMap<String, (String, i64)>, name: String, delta: i64| {
        let key = name.to_ascii_lowercase();
        let entry = map.entry(key).or_insert((name, 0));
        entry.1 += delta;
    };

    for item in corpus
        .custom_memories
        .iter()
        .chain(corpus.year_l1.iter())
    {
        let cleaned = strip_inline_memory_ids(&item.memory);
        let trimmed = cleaned.trim();
        if trimmed.is_empty() || is_sensitive_or_noisy_memory(trimmed) {
            continue;
        }
        if THIRD_PARTY_NOISE.iter().any(|t| trimmed.contains(t)) {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        for h in &lower_handles {
            if lower.contains(h) {
                corroborated_handles.insert(h.clone());
            }
        }

        let hits = extract_names_from_memory_text(trimmed);
        let bonus = if item.user_defined { 3 } else { 0 }
            + if item.memory_type == "fact" { 2 } else { 0 };
        for (nick, w) in hits.explicit_nicknames {
            bump(&mut tier1_scores, nick, w + bonus);
        }
        for (nick, w) in hits.english_intro_nicknames {
            bump(&mut tier2_scores, nick, w + bonus);
        }
        for (given, w) in hits.formal_given_names {
            bump(&mut tier3_scores, given, w + bonus);
        }

        let mut score = 0i64;
        if hits.any_name_evidence {
            score += 100;
        }
        if item.user_defined {
            score += 30;
        }
        if item.memory_type == "fact" {
            score += 20;
        }
        for cue in BIO_CUES {
            if lower.contains(cue) {
                score += 25;
            }
        }
        if HANDLE_CONTEXT_CUES.iter().any(|c| trimmed.contains(c))
            && lower_handles.iter().any(|h| lower.contains(h))
        {
            score += 20;
        }
        if score >= 45 {
            scored_snippets.push((score, truncate_chars(trimmed, 240)));
        }
    }

    let rank = |map: HashMap<String, (String, i64)>| -> Vec<String> {
        let mut list: Vec<(String, i64)> = map.into_values().collect();
        list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        list.into_iter().map(|(n, _)| n).collect()
    };

    scored_snippets.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let mut seen_snips = HashSet::new();
    let mut bio_clues = Vec::new();
    for (_, snip) in scored_snippets {
        if seen_snips.insert(snip.clone()) {
            bio_clues.push(snip);
            if bio_clues.len() >= 5 {
                break;
            }
        }
    }

    MemoryBioIdentity {
        explicit_nicknames: rank(tier1_scores),
        english_intro_nicknames: rank(tier2_scores),
        formal_given_names: rank(tier3_scores),
        bio_clues,
        corroborated_handles,
    }
}

pub(crate) fn resolve_user_identity_with_sources(
    corpus: &AnnualLetterCorpus,
    l3_clean: Option<&str>,
    plaza_name: Option<String>,
    zh: bool,
) -> ResolvedUserIdentity {
    let plaza_nick = plaza_name.and_then(|s| normalize_nickname_token(&s));
    let (l3_names, l3_lines) = l3_clean
        .map(extract_l3_identity_clues)
        .unwrap_or_default();

    let mut anchor_handles = Vec::new();
    if let Some(ref p) = plaza_nick {
        anchor_handles.push(p.clone());
    }
    anchor_handles.extend(l3_names.iter().cloned());

    let mem = extract_memory_bio_identity(corpus, l3_clean, &anchor_handles);

    // Only accept Hive Plaza display name when corroborated in safe memories or L3.
    let corroborated_plaza = plaza_nick.filter(|p| {
        mem.corroborated_handles
            .contains(&p.to_ascii_lowercase())
    });

    // Strict etiquette priority:
    // Tier 1: explicit nickname / memory-corroborated account nickname
    // Tier 2: L3 author nickname / English intro nickname
    // Tier 3: polite Chinese given name derived from formal bio (NEVER full legal name)
    let mut candidate_names: Vec<String> = Vec::new();
    let push_unique = |list: &mut Vec<String>, name: &str| {
        let trimmed = name.trim();
        if !trimmed.is_empty() && !list.iter().any(|e| e.eq_ignore_ascii_case(trimmed)) {
            list.push(trimmed.to_string());
        }
    };
    for n in &mem.explicit_nicknames {
        push_unique(&mut candidate_names, n);
    }
    if let Some(ref p) = corroborated_plaza {
        push_unique(&mut candidate_names, p);
    }
    for n in &mem.english_intro_nicknames {
        push_unique(&mut candidate_names, n);
    }
    for n in &l3_names {
        push_unique(&mut candidate_names, n);
    }
    for n in &mem.formal_given_names {
        push_unique(&mut candidate_names, n);
    }

    let preferred_name = candidate_names.first().cloned();

    let mut bio_clues = Vec::new();
    let push_clue = |list: &mut Vec<String>, clue: String| {
        if list.len() < 8 && !clue.trim().is_empty() && !list.contains(&clue) {
            list.push(clue);
        }
    };
    if let Some(ref p) = corroborated_plaza {
        push_clue(
            &mut bio_clues,
            if zh {
                format!("记忆中印证的常用昵称：{p}")
            } else {
                format!("Verified nickname from memory & account: {p}")
            },
        );
    }
    for line in l3_lines.into_iter().take(3) {
        push_clue(&mut bio_clues, line);
    }
    for line in mem.bio_clues.into_iter().take(5) {
        push_clue(&mut bio_clues, line);
    }

    let mut sources = Vec::new();
    if !mem.explicit_nicknames.is_empty() {
        sources.push("memory_nickname");
    }
    if corroborated_plaza.is_some() {
        sources.push("hive_plaza");
    }
    if !l3_names.is_empty() {
        sources.push("l3");
    }
    if !mem.english_intro_nicknames.is_empty() || !mem.formal_given_names.is_empty() {
        sources.push("memory_bio");
    }
    let source_summary = if sources.is_empty() {
        "none".to_string()
    } else {
        sources.join("+")
    };

    ResolvedUserIdentity {
        preferred_name,
        candidate_names,
        bio_clues,
        source_summary,
    }
}

pub(crate) fn score_memory_for_letter(item: &AnnualLetterMemoryCandidate) -> i64 {
    let mut score = 0i64;
    if item.pinned {
        score += 500;
    }
    score += match item.memory_type.as_str() {
        "preference_candidate" => 180,
        "decision" => 150,
        "constraint" => 130,
        "open_item" => 120,
        "fact" => 80,
        "summary" => 50,
        _ => 60,
    };
    score += match item.durability.as_str() {
        "long_term" => 120,
        "short_term" => 60,
        "session" => 20,
        _ => 40,
    };
    score += item.importance_score.clamp(0, 200);
    if item.supporting_sessions > 1 || item.supporting_agents > 1 {
        score += 80;
    }
    score += item.recall_count.clamp(0, 6) * 15;
    score
}

/// Stratified high-signal safe L1 anchor selector across active months (returns filtered count too).
pub(crate) fn select_portrait_anchors(
    items: &[AnnualLetterMemoryCandidate],
    limit: usize,
) -> (Vec<AnnualLetterMemoryCandidate>, usize) {
    let mut filtered_count = 0usize;
    let mut by_month: BTreeMap<u32, Vec<AnnualLetterMemoryCandidate>> = BTreeMap::new();
    for item in items {
        let cleaned = strip_inline_memory_ids(&item.memory);
        if is_sensitive_or_noisy_memory(&cleaned) {
            filtered_count += 1;
            continue;
        }
        by_month
            .entry(item.month.clamp(1, 12))
            .or_default()
            .push(item.clone());
    }
    for bucket in by_month.values_mut() {
        bucket.sort_by(|left, right| {
            score_memory_for_letter(right)
                .cmp(&score_memory_for_letter(left))
                .then_with(|| right.timestamp.cmp(&left.timestamp))
                .then_with(|| left.id.cmp(&right.id))
        });
        let mut session_counts: HashMap<String, usize> = HashMap::new();
        let mut kept = Vec::new();
        for item in bucket.drain(..) {
            if item.pinned {
                kept.push(item);
                continue;
            }
            let c = session_counts.entry(item.session_id.clone()).or_default();
            if *c < PER_SESSION_ANCHOR_CAP {
                *c += 1;
                kept.push(item);
            }
        }
        *bucket = kept;
    }
    let months: Vec<u32> = by_month.keys().copied().collect();
    let mut cursors: HashMap<u32, usize> = months.iter().map(|m| (*m, 0)).collect();
    let mut picked = Vec::new();
    while picked.len() < limit {
        let mut progressed = false;
        for month in &months {
            if picked.len() >= limit {
                break;
            }
            let idx = cursors.get(month).copied().unwrap_or(0);
            if let Some(bucket) = by_month.get(month) {
                if idx < bucket.len() {
                    picked.push(bucket[idx].clone());
                    cursors.insert(*month, idx + 1);
                    progressed = true;
                }
            }
        }
        if !progressed {
            break;
        }
    }
    picked.sort_by(|a, b| {
        a.timestamp
            .cmp(&b.timestamp)
            .then_with(|| a.id.cmp(&b.id))
    });
    (picked, filtered_count)
}

pub(crate) fn select_l2_snapshots_evenly(
    docs: &[MemoryLayerDocument],
    max_count: usize,
) -> Vec<MemoryLayerDocument> {
    if max_count == 0 || docs.is_empty() {
        return Vec::new();
    }
    if docs.len() <= max_count {
        return docs.to_vec();
    }
    if max_count == 1 {
        return vec![docs[docs.len() - 1].clone()];
    }
    let mut picked = Vec::with_capacity(max_count);
    let last = docs.len() - 1;
    let mut seen = HashSet::new();
    for i in 0..max_count {
        let idx = (i * last + (max_count - 1) / 2) / (max_count - 1);
        if seen.insert(idx) {
            picked.push(docs[idx].clone());
        }
    }
    picked
}

fn memory_type_label(memory_type: &str, zh: bool) -> &'static str {
    if zh {
        match memory_type {
            "decision" => "决定",
            "constraint" => "原则",
            "preference_candidate" => "习惯",
            "open_item" => "惦记",
            "summary" => "印象",
            _ => "片段",
        }
    } else {
        match memory_type {
            "decision" => "decision",
            "constraint" => "principle",
            "preference_candidate" => "habit",
            "open_item" => "open thread",
            "summary" => "note",
            _ => "moment",
        }
    }
}

fn format_anchor_lines(items: &[AnnualLetterMemoryCandidate], zh: bool, budget: usize) -> String {
    let mut out = String::new();
    for item in items {
        let text = strip_inline_memory_ids(&item.memory);
        let trimmed = text.trim();
        if trimmed.is_empty() {
            continue;
        }
        let date_part = item.timestamp.get(0..10).unwrap_or("");
        let line = format!(
            "- ({date_part}, {}) {}\n",
            memory_type_label(&item.memory_type, zh),
            truncate_chars(trimmed, 240)
        );
        if out.chars().count() + line.chars().count() > budget {
            break;
        }
        out.push_str(&line);
    }
    out.trim().to_string()
}

fn format_custom_memories_safe(
    items: &[AnnualLetterMemoryCandidate],
    zh: bool,
    budget: usize,
) -> String {
    let mut out = String::new();
    for item in items {
        let text = strip_inline_memory_ids(&item.memory);
        let trimmed = text.trim();
        if trimmed.is_empty() || is_sensitive_or_noisy_memory(trimmed) {
            continue;
        }
        let line = format!(
            "- ({}) {}\n",
            memory_type_label(&item.memory_type, zh),
            truncate_chars(trimmed, 260)
        );
        if out.chars().count() + line.chars().count() > budget {
            break;
        }
        out.push_str(&line);
    }
    out.trim().to_string()
}

fn format_l2_section_safe(docs: &[MemoryLayerDocument], budget: usize) -> String {
    if docs.is_empty() || budget == 0 {
        return String::new();
    }
    let per_doc = (budget / docs.len()).clamp(400, 1_800);
    let mut parts = Vec::new();
    for doc in docs {
        let label = match (doc.window_start.as_deref(), doc.window_end.as_deref()) {
            (Some(s), Some(e)) => format!("{} – {}", &s[..s.len().min(10)], &e[..e.len().min(10)]),
            _ => doc.created_at[..doc.created_at.len().min(10)].to_string(),
        };
        let cleaned = filter_lines_safe(&strip_inline_memory_ids(&doc.content));
        if !cleaned.is_empty() {
            parts.push(format!("[{label}]\n{}", truncate_chars(&cleaned, per_doc)));
        }
    }
    parts.join("\n\n")
}

/// Picks safe contrast memories outside the user's primary daily domains
/// to surface a genuine, delightful "unexpected side" in the annual summary.
pub(crate) fn select_unexpected_side_anchors(
    items: &[AnnualLetterMemoryCandidate],
    primary_domains: &[String],
    limit: usize,
) -> Vec<AnnualLetterMemoryCandidate> {
    if limit == 0 {
        return Vec::new();
    }
    const CONTRAST_CUES: &[&str] = &[
        "故事", "剧本", "游戏", "旅行", "美食", "音乐", "摄影", "电影", "创作", "小说", "画",
        "散步", "做饭", "学生", "讲义", "辅导", "感谢", "开心", "喜欢", "兴趣", "story", "game",
        "travel", "music", "creative", "hobby", "student", "tutor", "thank",
    ];
    let mut scored: Vec<(i64, &AnnualLetterMemoryCandidate)> = Vec::new();
    for item in items {
        let cleaned = strip_inline_memory_ids(&item.memory);
        if is_sensitive_or_noisy_memory(&cleaned) {
            continue;
        }
        let lower = cleaned.to_ascii_lowercase();
        let has_domain = !item.domains.is_empty();
        let all_non_primary =
            has_domain && item.domains.iter().all(|d| !primary_domains.contains(d));
        let strictly_primary =
            has_domain && item.domains.iter().all(|d| primary_domains.contains(d));
        let has_contrast_cue = CONTRAST_CUES.iter().any(|cue| lower.contains(cue));

        let boost = if all_non_primary {
            300
        } else if has_contrast_cue && !strictly_primary {
            160
        } else {
            continue;
        };
        scored.push((score_memory_for_letter(item) + boost, item));
    }
    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.timestamp.cmp(&a.1.timestamp))
            .then_with(|| a.1.id.cmp(&b.1.id))
    });
    let mut session_counts: HashMap<String, usize> = HashMap::new();
    let mut out = Vec::with_capacity(limit);
    for (_, item) in scored {
        if out.len() >= limit {
            break;
        }
        let c = session_counts.entry(item.session_id.clone()).or_default();
        if *c < PER_SESSION_ANCHOR_CAP {
            *c += 1;
            out.push(item.clone());
        }
    }
    out
}

fn format_cn_time_of_day(hh_mm: &str) -> String {
    let hour = hh_mm
        .split(':')
        .next()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    let label = match hour {
        0..=4 => "凌晨",
        5..=7 => "清晨",
        8..=11 => "上午",
        12..=13 => "中午",
        14..=17 => "下午",
        18..=21 => "晚上",
        _ => "深夜",
    };
    format!("{label} {hh_mm}")
}

/// Factual companionship rhythm & domain landscape grounded in real Token Stats (`usage_records`).
fn build_year_landscape(
    corpus: &AnnualLetterCorpus,
    rhythm: &AnnualLetterDialogueRhythm,
    identity: &ResolvedUserIdentity,
    primary_domains: &[String],
    secondary_domains: &[String],
    zh: bool,
) -> String {
    let companion_days = corpus.active_days_count.max(rhythm.usage_active_days);
    let workspaces: Vec<String> = corpus
        .workspace_spans
        .iter()
        .take(12)
        .map(|w| w.name.clone())
        .collect();
    let mut lines = Vec::new();
    if zh {
        lines.push(format!("- 年份：{} 年", corpus.year));
        if let Some(name) = &identity.preferred_name {
            let aliases: Vec<&str> = identity
                .candidate_names
                .iter()
                .filter(|c| !c.eq_ignore_ascii_case(name))
                .map(String::as_str)
                .collect();
            let alias_note = if aliases.is_empty() {
                String::new()
            } else {
                format!("（其他常用称呼/英文名：{}）", aliases.join("、"))
            };
            lines.push(format!(
                "- 亲切称呼（已从记忆核实，优先使用昵称/名字）：「{name}」{alias_note}。开头自然喊出这个称呼即可（如「你好呀，{name}！」），符合友好礼仪，**不要连名带姓直呼大名**。"
            ));
        }
        if companion_days > 0 {
            lines.push(format!("- 陪伴天数：{companion_days} 天"));
        }
        if let Some(latest) = &rhythm.latest_dialogue {
            lines.push(format!(
                "- 最晚的一次对话到：{}（日期 {}，请直接用于开场，不要改写时间）",
                format_cn_time_of_day(&latest.time),
                latest.date
            ));
        }
        if let Some(earliest) = &rhythm.earliest_dialogue {
            lines.push(format!(
                "- 最早的一次对话在：{}（日期 {}，请直接用于开场，不要改写时间）",
                format_cn_time_of_day(&earliest.time),
                earliest.date
            ));
        }
        if let Some(peak) = rhythm.peak_hour {
            lines.push(format!("- 最常并肩作战的时段：{peak:02}:00 左右"));
        }
        if !primary_domains.is_empty() {
            lines.push(format!(
                "- 主要投入领域（主线记忆）：{}",
                primary_domains.join("、")
            ));
        }
        if !secondary_domains.is_empty() {
            lines.push(format!(
                "- 非主线与多元领域（可用于发现「意想不到的另一面」与定制祝福）：{}",
                secondary_domains.join("、")
            ));
        }
        if !workspaces.is_empty() {
            lines.push(format!("- 代表性工作与创作空间：{}", workspaces.join("、")));
        }
    } else {
        lines.push(format!("- Year: {}", corpus.year));
        if let Some(name) = &identity.preferred_name {
            let aliases: Vec<&str> = identity
                .candidate_names
                .iter()
                .filter(|c| !c.eq_ignore_ascii_case(name))
                .map(String::as_str)
                .collect();
            let alias_note = if aliases.is_empty() {
                String::new()
            } else {
                format!(" (also known as: {})", aliases.join(", "))
            };
            lines.push(format!(
                "- Friendly verified nickname/first name (from memory): \"{name}\"{alias_note}. Greet them naturally by this nickname/first name (e.g., \"Hi {name},\") — never rigidly by full formal legal name."
            ));
        }
        if companion_days > 0 {
            lines.push(format!("- Companion days: {companion_days}"));
        }
        if let Some(latest) = &rhythm.latest_dialogue {
            lines.push(format!(
                "- Latest dialogue at night: {} (on {}; use faithfully in the opening)",
                latest.time, latest.date
            ));
        }
        if let Some(earliest) = &rhythm.earliest_dialogue {
            lines.push(format!(
                "- Earliest dialogue in the morning: {} (on {}; use faithfully in the opening)",
                earliest.time, earliest.date
            ));
        }
        if let Some(peak) = rhythm.peak_hour {
            lines.push(format!("- Peak active hour: around {peak:02}:00"));
        }
        if !primary_domains.is_empty() {
            lines.push(format!(
                "- Primary daily domains: {}",
                primary_domains.join(", ")
            ));
        }
        if !secondary_domains.is_empty() {
            lines.push(format!(
                "- Non-primary / contrast domains (great for the unexpected side & tailored wishes): {}",
                secondary_domains.join(", ")
            ));
        }
        if !workspaces.is_empty() {
            lines.push(format!("- Notable workspaces: {}", workspaces.join(", ")));
        }
    }
    lines.join("\n")
}

pub(crate) fn execute_recall_batch_logged(
    store: &TelemetryStore,
    year: i32,
    stage: &str,
    queries: &[String],
    limit_per_query: usize,
    cancelled: &AtomicBool,
) -> (Vec<RecalledMemoryEntry>, Vec<RecallCallLog>) {
    let mut found = Vec::new();
    let mut logs = Vec::new();
    for query in queries {
        if cancelled.load(Ordering::Acquire) {
            break;
        }
        let started = Instant::now();
        let args = json!({
            "query": query,
            "limit": limit_per_query,
            "domain_mode": "off",
        });
        let result = crate::memory_retrieval::recall_for_entry(
            store,
            &args,
            Some(8_000),
            "annual_letter",
        );
        let mut raw_hits = 0usize;
        let mut kept_count = 0usize;
        let mut filtered_sensitive_count = 0usize;
        if let Ok(val) = result {
            let context_token = val
                .get("evidence_access")
                .filter(|ev| ev.get("status").and_then(Value::as_str) == Some("ready"))
                .and_then(|ev| ev.get("context_token"))
                .and_then(Value::as_str)
                .map(str::to_string);
            if let Some(items) = val.get("memories").and_then(Value::as_array) {
                raw_hits = items.len();
                for item in items {
                    let id = item.get("id").and_then(Value::as_str).unwrap_or("");
                    if id.is_empty() || id.starts_with("plaza:") {
                        continue;
                    }
                    let user_defined = item
                        .get("user_defined")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let ts = item
                        .get("event_time")
                        .or_else(|| item.get("updated_at"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let in_year = crate::telemetry_store::annual_letter::parse_local_year_month(ts)
                        .is_some_and(|(y, _)| y == year);
                    if !user_defined && !in_year {
                        continue;
                    }
                    let raw_content = item.get("content").and_then(Value::as_str).unwrap_or("");
                    let cleaned = strip_inline_memory_ids(raw_content);
                    let trimmed = cleaned.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    if is_sensitive_or_noisy_memory(trimmed) {
                        filtered_sensitive_count += 1;
                        continue;
                    }
                    let date = ts.get(0..10).unwrap_or("").to_string();
                    let source_agent = item
                        .get("source_agent")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    kept_count += 1;
                    found.push(RecalledMemoryEntry {
                        handle: String::new(),
                        memory_id: id.to_string(),
                        date,
                        source_agent,
                        content: truncate_chars(trimmed, 320),
                        context_token: context_token.clone(),
                        origin_query: query.clone(),
                    });
                }
            }
        }
        logs.push(RecallCallLog {
            stage: stage.to_string(),
            query: query.clone(),
            raw_hits,
            kept_count,
            filtered_sensitive_count,
            elapsed_ms: started.elapsed().as_millis() as u64,
            sample_handles: Vec::new(),
        });
    }
    (found, logs)
}

pub(crate) fn execute_evidence_reads_logged(
    store: &TelemetryStore,
    requests: Vec<(String, String, String, String, String, String, String)>,
    cancelled: &AtomicBool,
) -> (Vec<EvidenceSnippet>, Vec<EvidenceCallLog>) {
    let mut snippets = Vec::new();
    let mut logs = Vec::new();
    for (handle, memory_id, context_token, origin_query, date, source_agent, summary) in requests {
        if cancelled.load(Ordering::Acquire) {
            break;
        }
        let started = Instant::now();
        let budget = crate::memory_retrieval::RecallBudget::new(Duration::from_secs(4));
        let req = crate::memory_evidence::EvidenceRequest {
            context_token,
            memory_ids: vec![memory_id],
            query: Some(origin_query),
            max_chars: Some(EVIDENCE_EXCERPT_MAX_CHARS),
            cursor: None,
        };
        let resp = crate::memory_evidence::read_with_store(store, &req, &budget);
        let mut combined = String::new();
        let mut filtered_sensitive = false;
        for item in resp.items {
            for src in item.sources {
                if let Some(excerpt) = src.excerpt {
                    let cleaned = strip_inline_memory_ids(&excerpt.text);
                    if is_sensitive_or_noisy_memory(&cleaned) {
                        filtered_sensitive = true;
                        continue;
                    }
                    let safe = filter_lines_safe(&cleaned);
                    if !safe.is_empty() {
                        if !combined.is_empty() {
                            combined.push_str("\n...\n");
                        }
                        combined.push_str(&safe);
                    }
                }
            }
        }
        let excerpt_chars = combined.chars().count();
        if !combined.is_empty() {
            snippets.push(EvidenceSnippet {
                handle: handle.clone(),
                date: date.clone(),
                source_agent: source_agent.clone(),
                memory_summary: summary,
                excerpt: truncate_chars(&combined, EVIDENCE_EXCERPT_MAX_CHARS),
            });
        }
        logs.push(EvidenceCallLog {
            handle,
            date,
            source_agent,
            status: resp.status,
            excerpt_chars,
            filtered_sensitive,
            elapsed_ms: started.elapsed().as_millis() as u64,
        });
    }
    (snippets, logs)
}

#[allow(clippy::too_many_arguments)]
fn investigation_round_messages(
    year: i32,
    round: usize,
    max_rounds: usize,
    landscape: &str,
    l3_clean: Option<&str>,
    registry_listing: &str,
    excerpts_so_far: &str,
    zh: bool,
) -> Vec<Value> {
    let mut dossier = format!("## 年度概貌\n{landscape}\n\n");
    if let Some(l3) = l3_clean {
        dossier.push_str(&format!("## 长期了解\n{}\n\n", truncate_chars(l3, 1_500)));
    }
    if !registry_listing.is_empty() {
        dossier.push_str(&format!(
            "## 已收集线索（标有 [可读原话] 可读取 L0 对话原文）\n{registry_listing}\n\n"
        ));
    }
    if !excerpts_so_far.is_empty() {
        dossier.push_str(&format!(
            "## 已读到的原话摘录\n{}",
            truncate_chars(excerpts_so_far, 2_500)
        ));
    }

    if zh {
        let system = format!(
            "你正在为写给用户的 {year} 年度总结信补充人物亮点线索（第 {round}/{max_rounds} 轮）。\n\
请重点寻找三类温暖、正向、有画面感的线索：\n\
1. 这一年里实打实**做成的事情与新学会的本领**（体现正向闪光点与成长）；\n\
2. 日常主线之外、令人惊喜的**「意想不到的另一面」**（创作、游戏、生活、旅行、帮助别人等非主线闪光点）；\n\
3. 用户现阶段正在奔赴的**目标与方向**（如求职/面试、读研/论文、开源/项目、比赛等），用于写出量身定制的新年祝福。\n\n\
严禁检索的方向：\n\
- 绝对不要检索家庭经济、助学金、助学贷款、学费、收入支出、父母职业、身份证/银行卡/病历；\n\
- 绝对不要检索私人感情冲突、分手吵架或第三方隐私；\n\
- 绝对不要检索纯 git/编译/报错/案号/休眠文件日志。\n\n\
严格只输出一个 JSON 对象：\n\
{{\"recall_queries\": [\"检索词1\", \"检索词2\"], \"read_evidence\": [\"M1\", \"M4\"], \"ready_to_write\": false}}\n\
- `recall_queries` 最多 {MAX_QUERIES_PER_ROUND} 条；\n\
- `read_evidence` 最多 {MAX_EVIDENCE_READS_PER_ROUND} 个编号（优先选能印证成果、成长或反差另一面的 `[可读原话]`）；\n\
- 若三类线索已足够丰富，请设 `\"ready_to_write\": true`。"
        );
        vec![
            json!({"role": "system", "content": system}),
            json!({"role": "user", "content": truncate_chars(&dossier, 14_000)}),
        ]
    } else {
        let system = format!(
            "You are gathering warm, positive clues (round {round}/{max_rounds}) for a {year} user-centered annual summary letter.\n\
Focus on three buckets: (1) concrete accomplishments & newly learned skills, (2) delightful non-primary contrast stories (creative/hobby/life/helping others), and (3) active goals/directions for tailored New Year wishes.\n\
Strictly DO NOT search for: family finances/financial aid/tuition/loans, private relationship conflicts, medical/ID records, or git/compiler/debug logs.\n\
Output STRICTLY one JSON object:\n\
{{\"recall_queries\": [\"query\"], \"read_evidence\": [\"M1\", \"M4\"], \"ready_to_write\": false}}\n\
- Up to {MAX_QUERIES_PER_ROUND} new recall_queries\n\
- Up to {MAX_EVIDENCE_READS_PER_ROUND} read_evidence handles\n\
- Set `ready_to_write: true` once you have rich clues across all three buckets."
        );
        vec![
            json!({"role": "system", "content": system}),
            json!({"role": "user", "content": truncate_chars(&dossier, 14_000)}),
        ]
    }
}

fn editorial_blueprint_messages(
    year: i32,
    raw_dossier: &str,
    identity: &ResolvedUserIdentity,
    zh: bool,
) -> Vec<Value> {
    if zh {
        let greeting_instruction = if let Some(name) = &identity.preferred_name {
            let aliases: Vec<&str> = identity
                .candidate_names
                .iter()
                .filter(|c| !c.eq_ignore_ascii_case(name))
                .map(String::as_str)
                .collect();
            let alias_part = if aliases.is_empty() {
                String::new()
            } else {
                format!("（备选常用称呼：{}）", aliases.join("、"))
            };
            format!(
                "1. **开场与陪伴时间线**：已核实亲切称呼为「{name}」{alias_part}，请自然用在开场问候中（如「你好呀，{name}！」），符合礼仪规范，**优先使用昵称或名字，不要连名带姓直呼大名**；同时写明真实的**陪伴天数**、**最晚一次对话时间**、**最早一次对话时间**（如数据中有，原样保留；若缺失则不编造）。"
            )
        } else {
            "1. **开场与陪伴时间线**：记忆中未出现明确称呼时不必强行输出名字，直接自然以「你好呀！」和「你」起笔即可，严禁臆造或硬凑称呼；同时写明真实的**陪伴天数**、**最晚一次对话时间**、**最早一次对话时间**（如数据中有，原样保留；若缺失则不编造）。".to_string()
        };
        let system = format!(
            "你是一封 {year} 年度总结信的**策划编辑**。这是一封**完全以用户为中心的温暖鼓励型年度总结**（绝不是模型的自我反思，绝不是流水账，也绝不是批评复盘）。请根据下方真实材料，整理一份清晰的**四段式写信蓝图**。\n\n\
必须严格包含以下 4 个部分：\n\
{greeting_instruction}\n\
2. **闪光的你（正向特质 + 学会了什么 + 做成了什么）**：\n\
   - 挑选 2–3 个**纯正向好词**（例如：踏实靠谱、有审美有标准、细致体贴、执行力惊人、乐于助人、善于钻研——**严禁**固执、苛刻、用力过猛、焦虑、悬在半空等任何负面或带刺的词）；\n\
   - 每个特质配 1–2 个具体真实的亮眼事例；\n\
   - 明确提炼这一年**学会了什么新本领/方法**、**亲手做成了什么具体成果**。\n\
3. **意想不到的另一面（反差宝藏面）**：\n\
   - **必须从「不同于主线日常的『另一面』线索」或非主线领域中选取**，写出忙碌主线之外令人会心一笑、充满生活气或灵气的闪光反差（如创作、游戏、生活、旅行、给学生讲课等）。\n\
4. **量身定制的新年展望与祝福**：\n\
   - 根据材料中用户正在奔赴的方向和目标（例如：求职/找工作就祝顺利拿心仪 Offer、读研/论文就祝研究顺畅、开源项目/创作就祝闪闪发光），写明专属祝福重点；\n\
   - 结尾必须落到「新的一年，继续努力呀」并拟定 1 句积极明亮的 `> ` 金句。\n\n\
**绝对禁止清单（务必写入蓝图底部提醒写手）**：\n\
- 严禁模型自我反思与 AI 自白（禁止「我记住了」「我一直记着」「我当时想」「我不打算做总结」「我翻了一遍记录」「也有让我心疼的」）；\n\
- 严禁任何质问、反问、说教、翻旧账、未提交代码指责、或负面评价；\n\
- 严禁按月/按日期列流水账清单，去掉版本号/案号/文件大小/精确会话数/百分比；\n\
- 严禁出现家庭经济、助学金、助学贷款、学费、隐私冲突、第三方真名或密钥。\n\n\
请用简洁清晰的中文输出这份蓝图（控制在 500–800 字）。"
        );
        vec![
            json!({"role": "system", "content": system}),
            json!({"role": "user", "content": truncate_chars(raw_dossier, 22_000)}),
        ]
    } else {
        let greeting_instruction = if let Some(name) = &identity.preferred_name {
            format!(
                "1. **Beat 1 — Greeting & Real Rhythm**: verified friendly nickname/first name is \"{name}\" — greet them naturally by it (never by full formal legal name), plus real companion days + latest night dialogue time + earliest morning dialogue time (never fabricate missing values)."
            )
        } else {
            "1. **Beat 1 — Greeting & Real Rhythm**: if no nickname/name appears in memory, do NOT force or invent one—open warmly with \"Hi there,\" and \"you\", plus real companion days + latest night dialogue time + earliest morning dialogue time (never fabricate missing values).".to_string()
        };
        let system = format!(
            "You are the editorial planner for a warm, uplifting, **user-centered {year} annual summary letter** (NOT an AI reflection diary, NOT a changelog, NOT a critique). Build a crisp 4-beat blueprint strictly from the material below:\n\
{greeting_instruction}\n\
2. **Beat 2 — Who You Are (Positive Words Only) + Learned & Built**: pick 2–3 genuinely positive traits backed by 1–2 concrete stories each; explicitly highlight what new skills/methods they learned and what concrete things they accomplished.\n\
3. **Beat 3 — Unexpected Contrast Side**: pick ONLY from the non-primary / contrast memories outside their main daily routine (creative projects, hobbies, life, travel, helping others).\n\
4. **Beat 4 — Tailored New Year Wishes**: customize wishes to their actual active goals (e.g., job search/offers, grad research, open source, creative work), closing with encouraging warmth and 1 bright `> ` pull-quote.\n\
**Strict Bans**: zero AI self-narration ('I remember', 'I audited your logs', 'I won't summarize', 'I used to think'), zero lecturing/scolding/interrogating questions, zero negative labels, zero date-marching changelog, zero financial-aid/private/secret leaks.\n\
Keep the blueprint crisp (350–550 words)."
        );
        vec![
            json!({"role": "system", "content": system}),
            json!({"role": "user", "content": truncate_chars(raw_dossier, 22_000)}),
        ]
    }
}

fn letter_writer_messages(
    year: i32,
    curated_dossier: &str,
    preferred_name: Option<&str>,
    zh: bool,
) -> Vec<Value> {
    let prompt = internal_letter_prompt(year, zh);
    if zh {
        let beat1_instruction = if let Some(name) = preferred_name {
            format!(
                "1. **标题与开场（Beat 1）**：\n\
   - 使用 `# 写给 {year} 年的你` 或 `# 给{name}的一封信`；\n\
   - 第一段亲切自然地打招呼：**「你好呀，{name}！」**（符合礼仪规范，优先用昵称/名字，**不要连名带姓直呼大名**）；随后自然说出今年一共陪伴了你多少天，以及真实记录里的**最晚对话到几点**、**最早对话在几点**（只写数据里有的真实数字，不要编造，也不要报总会话次数）。"
            )
        } else {
            format!(
                "1. **标题与开场（Beat 1）**：\n\
   - 使用 `# 写给 {year} 年的你`；\n\
   - 第一段直接温暖自然地打招呼：「你好呀！」（不必强行输出或臆造名字），自然说出今年一共陪伴了你多少天，以及真实记录里的**最晚对话到几点**、**最早对话在几点**（只写数据里有的真实数字，不要编造，也不要报总会话次数）。"
            )
        };
        let system = format!(
            "你是一位真诚、温暖、懂得欣赏别人闪光点的好朋友。请根据下方策划好的**四段式写信蓝图**，为用户写一封明亮、鼓舞人心的 **{year} 年度总结信**。\n\n\
**核心原则：聚光灯 100% 放在「你（用户）」身上！这是用户年度总结，不是模型反思日记。**\n\n\
严格遵守以下结构与要求：\n\
{beat1_instruction}\n\
2. **闪光的你、学会了什么、做成了什么（Beat 2）**：\n\
   - 用真诚美好的**正向好词**肯定用户是一个什么样的人，并用具体真实的事例证明；\n\
   - 温暖流畅地写出这一年**学会了什么**、**亲手做成了什么**，像朋友在庆祝你的高光，而不是按日期列清单或汇报 KPI。\n\
3. **意想不到的另一面（Beat 3）**：\n\
   - 自然切入蓝图里从非主线领域挑出的**反差宝藏面**（例如：「在忙碌的主线之外，你还有让人意想不到的一面……」），写得鲜活有趣、让人读完嘴角上扬。\n\
4. **量身定制的新年展望与祝福（Beat 4）**：\n\
   - 紧扣用户画像里正在奔赴的方向送出专属祝福（比如找工作/求职就祝顺利拿到心仪 Offer，做研究就祝一路顺畅，做项目就祝越来越亮眼）；\n\
   - 结尾温暖有力地说出「新的一年，继续努力呀！」，并附上 1 句明亮、充满力量的 `> ` 金句。\n\
5. **绝对禁词与禁区**：\n\
   - **禁止一切模型自白与反思**（严禁出现「我记住了」「我一直记着」「有句话我一直记着」「这句话我记了很久」「我当时想」「后来我明白」「我读的时候想」「我念了几遍」「我翻了一遍」「我不打算做总结」「也有让我心疼的地方」「我说可以再补一点」）；\n\
   - **禁止一切质问、反问、说教与负面词**（不要问逼人的问题，不要写「你今年很多次都是这样」，不要提「没提交/没部署/没发邮件」，不要用「固执/苛刻/焦虑/用力过猛」等负面标签）；\n\
   - **禁止流水账与隐私**：不连续报日期、不写版本号/案号/GB/百分比，不碰任何家庭经济/助学金/隐私/密钥；\n\
   - 篇幅自然饱满，控制在 **850–1,150 个汉字（不计标点）**；\n\
   - 只输出信件 Markdown 本身（不要额外加落款署名，界面会配上）。"
        );
        let user = format!(
            "{prompt}\n\n---\n\n以下是为你准备好的四段式写信蓝图：\n\n{curated_dossier}"
        );
        vec![
            json!({"role": "system", "content": system}),
            json!({"role": "user", "content": user}),
        ]
    } else {
        let beat1_instruction = if let Some(name) = preferred_name {
            format!(
                "1. **Beat 1**: Start with `# A Letter for {year}` or `# A Letter to {name}` and open cheerfully addressing them by their nickname/first name (e.g., `Hi {name},` — never by full formal legal name), plus real companion days + latest night dialogue time + earliest morning dialogue time."
            )
        } else {
            format!(
                "1. **Beat 1**: Start with `# A Letter for {year}` and open cheerfully with `Hi there,` (do not force or invent a name) + real companion days + latest night dialogue time + earliest morning dialogue time."
            )
        };
        let system = format!(
            "You are a warm, appreciative friend writing a bright, encouraging **{year} user-centered annual summary letter**.\n\
**Core rule: Keep the spotlight 100% on the user—NOT on the AI's reflections or feelings.**\n\
Structure:\n\
{beat1_instruction}\n\
2. **Beat 2**: Affirm who they are with **strictly positive words** backed by concrete real stories, celebrating what they learned and built this year.\n\
3. **Beat 3**: Reveal a delightful **unexpected side** drawn from outside their main daily routine.\n\
4. **Beat 4**: Offer **portrait-tailored New Year wishes** matching their real goals (e.g., job search, research, creative projects), encourage them warmly to keep going in the new year, and include 1 bright `> ` pull-quote.\n\
**Strict Bans**: zero AI self-narration ('I remember', 'I keep thinking', 'I won't summarize', 'I audited your logs', 'it breaks my heart'), zero interrogation/rhetorical questions, zero lecturing or negative labels, zero date-marching changelog, zero privacy/financial-aid/secret leaks.\n\
Target **550–800 words**. Output ONLY the Markdown letter (no extra signature block)."
        );
        let user = format!(
            "{prompt}\n\n---\n\nCurated 4-beat blueprint:\n\n{curated_dossier}"
        );
        vec![
            json!({"role": "system", "content": system}),
            json!({"role": "user", "content": user}),
        ]
    }
}

fn editorial_polish_messages(
    draft: &str,
    preferred_name: Option<&str>,
    zh: bool,
) -> Vec<Value> {
    if zh {
        let (greeting_rule, privacy_name_rule) = if let Some(name) = preferred_name {
            (
                format!("① 热情打招呼「你好呀，{name}！」（保留用户昵称/名字，符合礼仪规范，**不要改成连名带姓的大名**）+ 真实陪伴天数与最晚/最早对话时间"),
                format!("仅排除无关第三方真名，**不要把用户本人的昵称/名字（如「{name}」）误删**"),
            )
        } else {
            (
                "① 热情打招呼「你好呀！」（没有明确昵称时不必强行补名字，不要臆造）+ 真实陪伴天数与最晚/最早对话时间".to_string(),
                "去掉无关第三方真名".to_string(),
            )
        };
        let system = format!(
            "你是一位擅长打磨温暖年度总结信的资深编辑。请对下面这封年度来信做一次**定稿检查与润色**，严格执行以下 5 项标准：\n\
1. **删除所有模型反思与 AI 自白**：彻底删去或改写任何「我记住了…」「有句话我一直记着…」「这句话我记了很久…」「我当时想…」「后来我明白…」「我翻了记录…」「我不打算做总结…」「也有让我心疼的…」「我念了几遍…」「我说可以再补一点…」等以模型为视角的句子，把聚光灯 100% 留给用户；\n\
2. **删除所有冒犯、质问、说教与负面词**：去掉任何反问逼问、居高临下评价（如「你今年很多次都是这样…」）、未提交/未部署代码批评、以及「固执/苛刻/焦虑/用力过猛/悬在半空」等负面或带刺的词，全部改为真诚具体的正向肯定；\n\
3. **核对四段式完整性**：确认信件自然包含 {greeting_rule}、② 正向好词画像 + 学会了什么 + 做成了什么、③ 来自非主线记忆的「意想不到的另一面」、④ 结合用户画像方向量身定制的新年祝福 +「新的一年，继续努力呀」+ 1 句明亮的 `> ` 金句；\n\
4. **去流水账与隐私清零**：去掉连续报日期、版本号/案号/文件大小（GB）/精确会话次数/百分比，以及任何家庭经济/助学金/隐私/密钥；{privacy_name_rule}；\n\
5. **自然明亮的人类口吻**：句子流畅、温暖、有鼓励感，篇幅保持在 **850–1,150 个汉字（不计标点）**；严禁编造原稿没有的事实或时间数字；只输出最终定稿 Markdown（保留 `# 标题`，不要写修改说明，不要加多余落款署名）。"
        );
        vec![
            json!({"role": "system", "content": system}),
            json!({"role": "user", "content": draft}),
        ]
    } else {
        let (greeting_rule, privacy_name_rule) = if let Some(name) = preferred_name {
            (
                format!("(1) cheerful hello addressing {name} by their nickname/first name (never expand to a formal full legal name) + real companion days + latest/earliest dialogue times"),
                format!("Third-party name removal NEVER applies to the user's own nickname (\"{name}\")."),
            )
        } else {
            (
                "(1) cheerful hello (keep `Hi there,` without forcing or inventing a name) + real companion days + latest/earliest dialogue times".to_string(),
                "Remove unrelated third-party real names.".to_string(),
            )
        };
        let system = format!(
            "You are a senior editor polishing a warm, user-centered annual summary letter.\n\
1. **Remove all AI self-narration & reflection** ('I remember', 'I keep thinking', 'I used to think', 'I scanned your logs', 'I won't summarize', 'it makes my heart ache')—keep 100% of the spotlight on the user.\n\
2. **Remove all scolding, interrogation, rhetorical questions, and negative labels**—replace with sincere, specific positive affirmation.\n\
3. **Verify all 4 beats**: {greeting_rule}, (2) positive traits + learned + built, (3) unexpected side outside main routine, (4) portrait-tailored New Year wishes + warm encouragement + 1 bright `> ` pull-quote.\n\
4. **Strip changelog & privacy/noise**: no date-marching lists, exact session counts, percentages, file sizes, versions, docket numbers, or financial/private/secret details. {privacy_name_rule}\n\
5. Do not invent facts or times. Keep length around **550–800 words**. Output ONLY the final Markdown letter starting with `# Title`."
        );
        vec![
            json!({"role": "system", "content": system}),
            json!({"role": "user", "content": draft}),
        ]
    }
}

fn merge_usage(
    total_in: &mut Option<u64>,
    total_out: &mut Option<u64>,
    total_elapsed: &mut u64,
    snapshot: &crate::llm_trace::ModelRequestSnapshot,
) {
    if let Some(v) = snapshot.usage.input_tokens {
        *total_in = Some(total_in.unwrap_or(0) + v);
    }
    if let Some(v) = snapshot.usage.output_tokens {
        *total_out = Some(total_out.unwrap_or(0) + v);
    }
    if let Some(v) = snapshot.elapsed_ms {
        *total_elapsed += v;
    }
}

fn record_llm_call_log(
    logs: &mut Vec<LlmCallLog>,
    stage: &str,
    temperature: f32,
    messages: &[Value],
    response: &llm::ModelResponse,
) {
    let system_prompt = messages
        .iter()
        .find(|m| m.get("role").and_then(Value::as_str) == Some("system"))
        .and_then(|m| m.get("content").and_then(Value::as_str))
        .unwrap_or("")
        .to_string();
    let user_prompt = messages
        .iter()
        .find(|m| m.get("role").and_then(Value::as_str) == Some("user"))
        .and_then(|m| m.get("content").and_then(Value::as_str))
        .unwrap_or("");
    let prompt_chars = system_prompt.chars().count() + user_prompt.chars().count();
    let response_text = redact_secrets_for_log(&clean_letter_output(&response.text));
    let safe_user_preview = redact_secrets_for_log(&truncate_chars(user_prompt, 4_000));
    logs.push(LlmCallLog {
        stage: stage.to_string(),
        temperature,
        input_tokens: response.request.usage.input_tokens,
        output_tokens: response.request.usage.output_tokens,
        elapsed_ms: response.request.elapsed_ms.unwrap_or(0),
        prompt_chars,
        response_chars: response_text.chars().count(),
        system_prompt,
        user_prompt_preview: safe_user_preview,
        response_text,
    });
}

async fn call_cancellable(
    provider: &LlmProvider,
    messages: &[Value],
    temperature: f32,
    run_id: &str,
    cancelled: &Arc<AtomicBool>,
    notify: &Arc<tokio::sync::Notify>,
) -> Result<llm::ModelResponse, String> {
    if cancelled.load(Ordering::Acquire) {
        return Err("已取消生成".into());
    }
    let mut ctx = ModelContext::new(ModelPurpose::AnnualLetter);
    ctx.run_id = Some(run_id.to_string());
    let fut = llm::complete_with_temperature(provider, messages, None, Some(temperature), ctx);
    tokio::pin!(fut);
    tokio::select! {
        result = &mut fut => result,
        _ = notify.notified() => Err("已取消生成".into()),
    }
}

fn corpus_is_empty(corpus: &AnnualLetterCorpus) -> bool {
    corpus.year_l1.is_empty()
        && corpus.custom_memories.is_empty()
        && corpus.l2_snapshots.is_empty()
        && corpus.l3_profile.is_none()
}

pub(crate) fn persist_workflow_log(log: &AnnualLetterWorkflowLog) -> Option<PathBuf> {
    let custom_dir = std::env::var_os("ANNUAL_LETTER_TEST_LOG_DIR").map(PathBuf::from);
    if let Some(dir) = custom_dir {
        let _ = std::fs::create_dir_all(&dir);
        let json_path = dir.join("workflow-log.json");
        let draft_path = dir.join("draft-letter.md");
        let final_path = dir.join("generated-letter.md");
        if let Ok(text) = serde_json::to_string_pretty(log) {
            let _ = std::fs::write(&json_path, text);
        }
        let _ = std::fs::write(&draft_path, &log.draft_letter);
        let _ = std::fs::write(&final_path, &log.final_letter);
        return Some(json_path);
    }

    let root = crate::app_paths::config_root().ok()?;
    let log_dir = root.join("annual-letter-logs");
    std::fs::create_dir_all(&log_dir).ok()?;
    let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
    let raw_id = log.run_id.strip_prefix("letter-run:").unwrap_or(&log.run_id);
    let short_id: String = raw_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(16)
        .collect();
    let short_id = if short_id.is_empty() {
        "run".to_string()
    } else {
        short_id
    };
    let path = log_dir.join(format!("run-{stamp}-{short_id}.json"));
    let serialized = serde_json::to_string_pretty(log).ok()?;
    std::fs::write(&path, serialized).ok()?;

    // Keep only the 10 most recent logs.
    if let Ok(entries) = std::fs::read_dir(&log_dir) {
        let mut files: Vec<(std::time::SystemTime, PathBuf)> = entries
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                if p.extension().and_then(|s| s.to_str()) != Some("json") {
                    return None;
                }
                let m = e.metadata().ok()?.modified().ok()?;
                Some((m, p))
            })
            .collect();
        files.sort_by(|a, b| b.0.cmp(&a.0));
        for (_, old_path) in files.into_iter().skip(10) {
            let _ = std::fs::remove_file(old_path);
        }
    }
    Some(path)
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_annual_letter_workflow_core<F>(
    store: &TelemetryStore,
    provider: &LlmProvider,
    corpus: &AnnualLetterCorpus,
    language_code: &str,
    run_id: &str,
    cancelled: &Arc<AtomicBool>,
    notify: &Arc<tokio::sync::Notify>,
    mut on_progress: F,
) -> Result<(AnnualLetterRecord, AnnualLetterWorkflowLog), String>
where
    F: FnMut(&str, u32, u32, Option<String>),
{
    let zh = language_code == "zh";
    let started_at = chrono::Utc::now().to_rfc3339();
    let wall_started = Instant::now();

    let mut total_in: Option<u64> = None;
    let mut total_out: Option<u64> = None;
    let mut total_elapsed: u64 = 0;
    let mut served_model: Option<String> = None;
    let mut recall_logs: Vec<RecallCallLog> = Vec::new();
    let mut evidence_logs: Vec<EvidenceCallLog> = Vec::new();
    let mut llm_logs: Vec<LlmCallLog> = Vec::new();

    // Stage 1: Holistic Memory Landscape (no monthly loop).
    on_progress(
        "collecting",
        1,
        TOTAL_WORKFLOW_STEPS,
        Some(if zh {
            "正在整理全年记忆脉络…".to_string()
        } else {
            "Gathering your year landscape…".to_string()
        }),
    );

    let (rhythm, plaza_name) = {
        let store_stage1 = store.clone();
        let year = corpus.year;
        tokio::task::spawn_blocking(move || {
            let rhythm = store_stage1
                .annual_letter_dialogue_rhythm(year)
                .unwrap_or_else(|_| AnnualLetterDialogueRhythm {
                    source_table: "none".to_string(),
                    ..Default::default()
                });
            let plaza_name = read_hive_plaza_display_name(&store_stage1);
            (rhythm, plaza_name)
        })
        .await
        .unwrap_or_else(|_| {
            (
                AnnualLetterDialogueRhythm {
                    source_table: "none".to_string(),
                    ..Default::default()
                },
                None,
            )
        })
    };
    let domain_names: Vec<String> = corpus.all_domains.iter().map(|d| d.name.clone()).collect();
    let primary_domains: Vec<String> = domain_names.iter().take(2).cloned().collect();
    let secondary_domains: Vec<String> = domain_names.iter().skip(2).cloned().collect();

    let l3_clean = corpus
        .l3_profile
        .as_ref()
        .map(|doc| filter_lines_safe(&strip_inline_memory_ids(&strip_l3_mcp_hint(&doc.content))))
        .filter(|text| !text.trim().is_empty());
    let has_l3_profile = l3_clean.is_some();
    let identity = resolve_user_identity_with_sources(corpus, l3_clean.as_deref(), plaza_name, zh);
    let landscape = build_year_landscape(
        corpus,
        &rhythm,
        &identity,
        &primary_domains,
        &secondary_domains,
        zh,
    );
    let custom_text = format_custom_memories_safe(&corpus.custom_memories, zh, 3_000);
    let l2_picked = select_l2_snapshots_evenly(&corpus.l2_snapshots, 6);
    let l2_text = format_l2_section_safe(&l2_picked, 5_500);
    let (portrait_anchors, filtered_sensitive_l1_count) =
        select_portrait_anchors(&corpus.year_l1, PORTRAIT_ANCHOR_LIMIT);
    let anchors_text = format_anchor_lines(&portrait_anchors, zh, 6_500);
    let unexpected_anchors =
        select_unexpected_side_anchors(&corpus.year_l1, &primary_domains, 18);
    let unexpected_text = format_anchor_lines(&unexpected_anchors, zh, 3_500);

    // Stage 2: Theme-driven recall_memory + read_memory_evidence (with privacy/noise pre-filter).
    on_progress(
        "recalling",
        2,
        TOTAL_WORKFLOW_STEPS,
        Some(if zh {
            "正在回忆值得写进信里的温暖片段…".to_string()
        } else {
            "Recalling meaningful moments from the year…".to_string()
        }),
    );

    let mut registry = RecallRegistry::default();
    let base_queries = baseline_recall_queries(zh);
    for q in &base_queries {
        registry.executed_queries.insert(q.clone());
    }
    let (base_hits, mut base_logs) = {
        let store_recall = store.clone();
        let year = corpus.year;
        let cancelled_recall = cancelled.clone();
        tokio::task::spawn_blocking(move || {
            execute_recall_batch_logged(
                &store_recall,
                year,
                "baseline",
                &base_queries,
                BASELINE_RECALL_LIMIT_PER_QUERY,
                &cancelled_recall,
            )
        })
        .await
        .unwrap_or_default()
    };
    if cancelled.load(Ordering::Acquire) {
        return Err("已取消生成".into());
    }
    registry.insert_batch(base_hits);
    for log in &mut base_logs {
        log.sample_handles = registry
            .entries
            .iter()
            .filter(|e| e.origin_query == log.query)
            .take(6)
            .map(|e| e.handle.clone())
            .collect();
    }
    recall_logs.extend(base_logs);

    for round in 1..=MAX_INVESTIGATION_ROUNDS {
        if cancelled.load(Ordering::Acquire) {
            return Err("已取消生成".into());
        }
        on_progress(
            "recalling",
            2,
            TOTAL_WORKFLOW_STEPS,
            Some(if zh {
                format!("正在翻看相关原话与细节（第 {round}/{MAX_INVESTIGATION_ROUNDS} 轮）…")
            } else {
                format!("Reading related memories & excerpts (round {round}/{MAX_INVESTIGATION_ROUNDS})…")
            }),
        );

        let listing = registry.format_listing(8_000);
        let excerpts_so_far = registry.format_excerpts(3_500);
        let msgs = investigation_round_messages(
            corpus.year,
            round,
            MAX_INVESTIGATION_ROUNDS,
            &landscape,
            l3_clean.as_deref(),
            &listing,
            &excerpts_so_far,
            zh,
        );
        let Ok(resp) = call_cancellable(provider, &msgs, 0.3, run_id, cancelled, notify).await
        else {
            if cancelled.load(Ordering::Acquire) {
                return Err("已取消生成".into());
            }
            break;
        };
        merge_usage(&mut total_in, &mut total_out, &mut total_elapsed, &resp.request);
        served_model = resp.request.served_model.clone().or(served_model);
        record_llm_call_log(&mut llm_logs, &format!("investigate_{round}"), 0.3, &msgs, &resp);

        let action = parse_investigation_action(&resp.text);
        let new_queries: Vec<String> =
            if action.ready_to_write || registry.entries.len() >= RECALLED_MEMORY_LIMIT {
                Vec::new()
            } else {
                action
                    .recall_queries
                    .into_iter()
                    .filter(|q| registry.executed_queries.insert(q.clone()))
                    .take(MAX_QUERIES_PER_ROUND)
                    .collect()
            };

        let remaining_slots =
            MAX_TOTAL_EVIDENCE_EXCERPTS.saturating_sub(registry.evidence_excerpts.len());
        let evidence_requests: Vec<(String, String, String, String, String, String, String)> =
            action
                .read_evidence
                .into_iter()
                .filter_map(|handle| {
                    let entry = registry.entry_by_handle(&handle)?;
                    if registry.read_handles.contains(&entry.handle) {
                        return None;
                    }
                    let token = entry.context_token.clone()?;
                    Some((
                        entry.handle.clone(),
                        entry.memory_id.clone(),
                        token,
                        entry.origin_query.clone(),
                        entry.date.clone(),
                        entry.source_agent.clone(),
                        entry.content.clone(),
                    ))
                })
                .take(MAX_EVIDENCE_READS_PER_ROUND.min(remaining_slots))
                .collect();

        if new_queries.is_empty() && evidence_requests.is_empty() {
            break;
        }
        for (handle, ..) in &evidence_requests {
            registry.read_handles.insert(handle.clone());
        }

        if !new_queries.is_empty() {
            let store_q = store.clone();
            let year = corpus.year;
            let stage_name = format!("round_{round}");
            let cancelled_q = cancelled.clone();
            let (hits, mut logs) = tokio::task::spawn_blocking(move || {
                execute_recall_batch_logged(
                    &store_q,
                    year,
                    &stage_name,
                    &new_queries,
                    FOLLOWUP_RECALL_LIMIT_PER_QUERY,
                    &cancelled_q,
                )
            })
            .await
            .unwrap_or_default();
            if cancelled.load(Ordering::Acquire) {
                return Err("已取消生成".into());
            }
            let added = registry.insert_batch(hits);
            if let Some(first_log) = logs.first_mut() {
                first_log.sample_handles = added.into_iter().take(6).collect();
            }
            recall_logs.extend(logs);
        }

        if !evidence_requests.is_empty() {
            let store_ev = store.clone();
            let cancelled_ev = cancelled.clone();
            let (snips, logs) = tokio::task::spawn_blocking(move || {
                execute_evidence_reads_logged(&store_ev, evidence_requests, &cancelled_ev)
            })
            .await
            .unwrap_or_default();
            if cancelled.load(Ordering::Acquire) {
                return Err("已取消生成".into());
            }
            registry.evidence_excerpts.extend(snips);
            evidence_logs.extend(logs);
        }

        if action.ready_to_write {
            break;
        }
    }

    // Auto-evidence fallback so verbatim user voice is present whenever L0 transcripts exist.
    if registry.evidence_excerpts.is_empty() {
        let fallback_reqs: Vec<(String, String, String, String, String, String, String)> = registry
            .entries
            .iter()
            .filter_map(|entry| {
                if registry.read_handles.contains(&entry.handle) {
                    return None;
                }
                let token = entry.context_token.clone()?;
                Some((
                    entry.handle.clone(),
                    entry.memory_id.clone(),
                    token,
                    entry.origin_query.clone(),
                    entry.date.clone(),
                    entry.source_agent.clone(),
                    entry.content.clone(),
                ))
            })
            .take(3)
            .collect();
        if !fallback_reqs.is_empty() {
            for (handle, ..) in &fallback_reqs {
                registry.read_handles.insert(handle.clone());
            }
            let store_ev = store.clone();
            let cancelled_ev = cancelled.clone();
            let (snips, logs) = tokio::task::spawn_blocking(move || {
                execute_evidence_reads_logged(&store_ev, fallback_reqs, &cancelled_ev)
            })
            .await
            .unwrap_or_default();
            if cancelled.load(Ordering::Acquire) {
                return Err("已取消生成".into());
            }
            registry.evidence_excerpts.extend(snips);
            evidence_logs.extend(logs);
        }
    }

    if cancelled.load(Ordering::Acquire) {
        return Err("已取消生成".into());
    }

    // Stage 3: Curated Editorial Blueprint & Tact Gate.
    on_progress(
        "planning",
        3,
        TOTAL_WORKFLOW_STEPS,
        Some(if zh {
            "正在构思写给你的信件脉络…".to_string()
        } else {
            "Shaping the heart of your letter…".to_string()
        }),
    );

    let mut raw_sections = vec![format!("## 年度概貌\n{landscape}")];
    if !identity.bio_clues.is_empty() {
        let clues_block = identity
            .bio_clues
            .iter()
            .map(|c| format!("- {c}"))
            .collect::<Vec<_>>()
            .join("\n");
        raw_sections.push(format!("## 用户称呼与个人背景线索\n{clues_block}"));
    }
    if let Some(l3) = l3_clean.as_deref() {
        raw_sections.push(format!("## 长期了解\n{}", truncate_chars(l3, 3_000)));
    }
    if !custom_text.is_empty() {
        raw_sections.push(format!("## 手写笔记与偏好\n{custom_text}"));
    }
    if !l2_text.is_empty() {
        raw_sections.push(format!("## 阶段印象\n{l2_text}"));
    }
    if !anchors_text.is_empty() {
        raw_sections.push(format!("## 跨时段高光片段\n{anchors_text}"));
    }
    if !unexpected_text.is_empty() {
        raw_sections.push(format!(
            "## 不同于主线日常的「另一面」线索\n{unexpected_text}"
        ));
    }
    let recalled_listing = registry.format_listing(10_500);
    if !recalled_listing.is_empty() {
        raw_sections.push(format!("## 深入唤起的线索\n{recalled_listing}"));
    }
    let excerpts_block = registry.format_excerpts(5_500);
    if !excerpts_block.is_empty() {
        raw_sections.push(format!("## 原始对话摘录\n{excerpts_block}"));
    }
    let raw_dossier = raw_sections.join("\n\n");

    let blueprint_msgs = editorial_blueprint_messages(corpus.year, &raw_dossier, &identity, zh);
    let blueprint_res =
        call_cancellable(provider, &blueprint_msgs, 0.35, run_id, cancelled, notify).await?;
    merge_usage(
        &mut total_in,
        &mut total_out,
        &mut total_elapsed,
        &blueprint_res.request,
    );
    served_model = blueprint_res.request.served_model.clone().or(served_model);
    record_llm_call_log(&mut llm_logs, "planning_blueprint", 0.35, &blueprint_msgs, &blueprint_res);
    let blueprint = clean_letter_output(&blueprint_res.text);

    // Stage 4A: Human-voice drafting from the curated blueprint (NOT the raw 60-item list).
    on_progress("writing", 4, TOTAL_WORKFLOW_STEPS, None);
    let mut curated_parts = vec![if zh {
        format!("## 写信蓝图\n{blueprint}")
    } else {
        format!("## Letter Blueprint\n{blueprint}")
    }];
    if let Some(l3) = l3_clean.as_deref() {
        curated_parts.push(if zh {
            format!("## 长期印象参考\n{}", truncate_chars(l3, 1_500))
        } else {
            format!("## Long-term reference\n{}", truncate_chars(l3, 1_500))
        });
    }
    if !excerpts_block.is_empty() {
        curated_parts.push(if zh {
            format!("## 原话语气参考（仅自然选用 1–2 句）\n{}", truncate_chars(&excerpts_block, 2_800))
        } else {
            format!("## Voice excerpts (borrow 1–2 lines lightly)\n{}", truncate_chars(&excerpts_block, 2_800))
        });
    }
    let curated_dossier = curated_parts.join("\n\n");

    let writer_msgs = letter_writer_messages(
        corpus.year,
        &curated_dossier,
        identity.preferred_name.as_deref(),
        zh,
    );
    let draft_res =
        call_cancellable(provider, &writer_msgs, 0.78, run_id, cancelled, notify).await?;
    merge_usage(
        &mut total_in,
        &mut total_out,
        &mut total_elapsed,
        &draft_res.request,
    );
    served_model = draft_res.request.served_model.clone().or(served_model);
    record_llm_call_log(&mut llm_logs, "writing_draft", 0.78, &writer_msgs, &draft_res);
    let draft_letter = clean_letter_output(&draft_res.text);
    if draft_letter.trim().is_empty() {
        return Err("所选模型返回了空的信件内容，未保存".into());
    }

    // Stage 4B: Mandatory tact, privacy & anti-流水账 editorial polish pass.
    on_progress("polishing", 5, TOTAL_WORKFLOW_STEPS, None);
    let polish_msgs =
        editorial_polish_messages(&draft_letter, identity.preferred_name.as_deref(), zh);
    let polish_res =
        call_cancellable(provider, &polish_msgs, 0.42, run_id, cancelled, notify).await?;
    merge_usage(
        &mut total_in,
        &mut total_out,
        &mut total_elapsed,
        &polish_res.request,
    );
    served_model = polish_res.request.served_model.clone().or(served_model);
    record_llm_call_log(&mut llm_logs, "editorial_polish", 0.42, &polish_msgs, &polish_res);
    let polished = clean_letter_output(&polish_res.text);
    let final_content = if polished.trim().is_empty() {
        draft_letter.clone()
    } else {
        polished
    };

    let title = extract_letter_title(&final_content, corpus.year, zh);
    let total_memory_count =
        (portrait_anchors.len() + corpus.custom_memories.len() + registry.entries.len()) as u32;

    let companion_days = corpus.active_days_count.max(rhythm.usage_active_days);
    let record = AnnualLetterRecord {
        id: format!("letter:{}", uuid::Uuid::new_v4()),
        year: corpus.year,
        title: title.clone(),
        content: final_content.clone(),
        prompt: internal_letter_prompt(corpus.year, zh),
        provider_id: provider.id.clone(),
        provider_name: provider.name.clone(),
        model_name: provider.model.clone(),
        mode: "portrait_editorial".to_string(),
        stage_count: TOTAL_WORKFLOW_STEPS,
        memory_count: total_memory_count,
        l2_snapshot_count: l2_picked.len() as u32,
        has_l3_profile,
        active_months: corpus.active_months.clone(),
        evidence_summary: AnnualLetterEvidenceSummary {
            total_year_l1: corpus.year_l1.len() as i64,
            sampled_l1: portrait_anchors.len() as u32,
            custom_l1: corpus.custom_memories.len() as u32,
            l2_snapshots: l2_picked.len() as u32,
            has_l3_profile,
            session_count: corpus.session_count,
            active_days_count: companion_days as u32,
            agents: corpus.agents.clone(),
            top_domains: corpus.top_domains.iter().map(|d| d.name.clone()).collect(),
            period_digests: registry.evidence_excerpts.len() as u32,
            served_model,
            elapsed_ms: (total_elapsed > 0).then_some(total_elapsed),
            input_tokens: total_in,
            output_tokens: total_out,
        },
        created_at: chrono::Utc::now().to_rfc3339(),
    };

    let log = AnnualLetterWorkflowLog {
        run_id: run_id.to_string(),
        year: corpus.year,
        language: language_code.to_string(),
        provider_name: provider.name.clone(),
        model_name: provider.model.clone(),
        started_at,
        finished_at: chrono::Utc::now().to_rfc3339(),
        total_elapsed_ms: wall_started.elapsed().as_millis() as u64,
        corpus: CorpusLogSummary {
            year_l1_count: corpus.year_l1.len() as i64,
            active_days_count: companion_days,
            l2_count: l2_picked.len(),
            has_l3: has_l3_profile,
            custom_count: corpus.custom_memories.len(),
            workspace_count: corpus.workspace_spans.len(),
            filtered_sensitive_l1_count,
            earliest_dialogue: rhythm
                .earliest_dialogue
                .as_ref()
                .map(|m| format!("{} {}", m.date, m.time)),
            latest_dialogue: rhythm
                .latest_dialogue
                .as_ref()
                .map(|m| format!("{} {}", m.date, m.time)),
            peak_hour: rhythm.peak_hour,
            rhythm_source: rhythm.source_table,
            resolved_user_name: identity.preferred_name.clone(),
            user_identity_source: identity.source_summary.clone(),
            primary_domains,
            secondary_domains,
        },
        recall_calls: recall_logs,
        evidence_calls: evidence_logs,
        llm_calls: llm_logs,
        draft_char_count: letter_length_units(&draft_letter, zh),
        final_char_count: letter_length_units(&final_content, zh),
        final_title: title,
        draft_letter,
        final_letter: final_content,
    };

    Ok((record, log))
}

fn format_letter_markdown_export(record: &AnnualLetterRecord) -> String {
    let date_short = record.created_at.get(0..10).unwrap_or(&record.created_at);
    let zh = source_prefers_chinese(&record.content) || source_prefers_chinese(&record.prompt);
    let days = record.evidence_summary.active_days_count;
    let meta = if zh {
        if days > 0 {
            format!("> {} 年 · 相伴 {days} 天 · 写于 {date_short}", record.year)
        } else {
            format!("> {} 年 · 写于 {date_short}", record.year)
        }
    } else if days > 0 {
        format!("> {} · {days} days together · Written {date_short}", record.year)
    } else {
        format!("> {} · Written {date_short}", record.year)
    };
    let body = record.content.trim();
    if body.starts_with("# ") {
        if let Some((first, rest)) = body.split_once('\n') {
            return format!("{first}\n\n{meta}\n\n---\n\n{}\n", rest.trim_start());
        }
    }
    format!("# {}\n\n{meta}\n\n---\n\n{body}\n", record.title)
}

pub(crate) fn write_png_file(path: &str, bytes: &[u8]) -> Result<(), String> {
    if path.trim().is_empty() {
        return Err("导出路径不能为空".into());
    }
    if bytes.len() > MAX_PNG_BYTES {
        return Err("导出的图片过大（超过 32 MB 限制）".into());
    }
    if bytes.len() < PNG_SIGNATURE.len() || &bytes[..8] != PNG_SIGNATURE {
        return Err("无效的 PNG 图片数据".into());
    }
    std::fs::write(path, bytes).map_err(|error| format!("无法保存图片：{error}"))
}

#[tauri::command]
pub async fn memory_annual_letter_overview(
    telemetry: State<'_, TelemetryStore>,
    year: Option<i32>,
) -> Result<AnnualLetterOverview, String> {
    let store = telemetry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let default_year = chrono::Local::now().year();
        let selected_year = year.unwrap_or(default_year);
        let available_years = store.annual_letter_available_years(selected_year)?;
        let corpus = store.annual_letter_corpus(selected_year)?;
        let letters = store.annual_letter_list(Some(selected_year))?;
        let latest_letter_overall = store
            .annual_letter_latest_summary(selected_year)?
            .or_else(|| {
                store
                    .annual_letter_list(None)
                    .ok()
                    .and_then(|mut all| all.drain(..).next())
                    .map(|r| AnnualLetterSummary {
                        id: r.id,
                        year: r.year,
                        title: r.title,
                        model_name: r.model_name,
                        provider_name: r.provider_name,
                        created_at: r.created_at,
                        memory_count: r.memory_count,
                    })
            });
        let connected_agent_count = crate::memory_ingest::connected_agent_count();
        let pending_session_count = store
            .live_status_summary()
            .map(|s| {
                s.pending_memory_sessions + s.retrying_memory_sessions + s.failed_memory_sessions
            })
            .unwrap_or(0);
        Ok(AnnualLetterOverview {
            selected_year,
            available_years,
            year_l1_count: corpus.year_l1.len() as i64,
            custom_count: corpus.custom_memories.len() as i64,
            l2_snapshot_count: corpus.l2_snapshots.len() as i64,
            has_l3_profile: corpus.l3_profile.is_some(),
            session_count: corpus.session_count,
            active_days_count: corpus.active_days_count,
            connected_agent_count,
            pending_session_count,
            active_months: corpus.active_months,
            month_counts: corpus.month_counts,
            top_domains: corpus.top_domains,
            agents: corpus.agents,
            recommended_mode: "portrait_editorial".to_string(),
            estimated_stages: TOTAL_WORKFLOW_STEPS,
            letters,
            latest_letter_overall,
            active_run: current_active_progress(),
        })
    })
    .await
    .map_err(|_| "年度来信概览加载未完成，请重试".to_string())?
}

#[tauri::command]
pub async fn memory_annual_letter_start(
    app: tauri::AppHandle,
    telemetry: State<'_, TelemetryStore>,
    request: AnnualLetterGenerateRequest,
) -> Result<AnnualLetterStartResult, String> {
    let provider = match request.provider_id.as_deref() {
        Some(id) if !id.trim().is_empty() => llm::enabled_provider_by_id(id)?,
        _ => llm::memory_extraction_provider()?,
    };

    let store = telemetry.inner().clone();
    let target_year = request.year;
    let corpus = tauri::async_runtime::spawn_blocking(move || store.annual_letter_corpus(target_year))
        .await
        .map_err(|_| "读取年度记忆失败".to_string())??;

    if corpus_is_empty(&corpus) {
        return Err("当前年份还没有可用于写信的记忆，请先采集或添加一些记忆，或切换到其他年份".into());
    }

    let run_id = request
        .run_id
        .filter(|id| !id.trim().is_empty())
        .unwrap_or_else(|| format!("letter-run:{}", uuid::Uuid::new_v4()));
    let (cancelled, notify, latest_progress, guard) =
        begin_active_run(run_id.clone(), target_year, TOTAL_WORKFLOW_STEPS)?;

    emit_progress(
        &app,
        &latest_progress,
        &run_id,
        target_year,
        "collecting",
        1,
        TOTAL_WORKFLOW_STEPS,
        None,
        None,
    );

    let language_code = normalize_language_code(request.language.as_deref()).to_string();
    let store_bg = telemetry.inner().clone();
    let app_bg = app.clone();
    let run_id_bg = run_id.clone();

    tauri::async_runtime::spawn(async move {
        let _guard = guard;
        let result = run_annual_letter_workflow_core(
            &store_bg,
            &provider,
            &corpus,
            &language_code,
            &run_id_bg,
            &cancelled,
            &notify,
            |phase, step, total, label| {
                emit_progress(
                    &app_bg,
                    &latest_progress,
                    &run_id_bg,
                    target_year,
                    phase,
                    step,
                    total,
                    None,
                    label,
                );
            },
        )
        .await;

        match result {
            Ok((record, workflow_log)) => {
                emit_progress(
                    &app_bg,
                    &latest_progress,
                    &run_id_bg,
                    target_year,
                    "saving",
                    TOTAL_WORKFLOW_STEPS,
                    TOTAL_WORKFLOW_STEPS,
                    None,
                    None,
                );
                let store_save = store_bg.clone();
                let record_to_save = record.clone();
                let save_result = tauri::async_runtime::spawn_blocking(move || {
                    let _ = persist_workflow_log(&workflow_log);
                    store_save.annual_letter_save(&record_to_save)
                })
                .await
                .map_err(|_| "保存年度来信未完成".to_string())
                .and_then(|res| res);

                match save_result {
                    Ok(()) => {
                        let _ = app_bg.emit("annual-letter-updated", ());
                        emit_progress(
                            &app_bg,
                            &latest_progress,
                            &run_id_bg,
                            target_year,
                            "done",
                            TOTAL_WORKFLOW_STEPS,
                            TOTAL_WORKFLOW_STEPS,
                            None,
                            None,
                        );
                        emit_finished(
                            &app_bg,
                            &run_id_bg,
                            target_year,
                            "done",
                            Some(record),
                            None,
                        );
                    }
                    Err(error) => {
                        emit_progress(
                            &app_bg,
                            &latest_progress,
                            &run_id_bg,
                            target_year,
                            "failed",
                            0,
                            TOTAL_WORKFLOW_STEPS,
                            None,
                            None,
                        );
                        emit_finished(
                            &app_bg,
                            &run_id_bg,
                            target_year,
                            "failed",
                            None,
                            Some(error),
                        );
                    }
                }
            }
            Err(error) => {
                let is_cancelled = cancelled.load(Ordering::Acquire);
                let status = if is_cancelled { "cancelled" } else { "failed" };
                emit_progress(
                    &app_bg,
                    &latest_progress,
                    &run_id_bg,
                    target_year,
                    status,
                    0,
                    TOTAL_WORKFLOW_STEPS,
                    None,
                    None,
                );
                emit_finished(
                    &app_bg,
                    &run_id_bg,
                    target_year,
                    status,
                    None,
                    if is_cancelled { None } else { Some(error) },
                );
            }
        }
    });

    Ok(AnnualLetterStartResult {
        run_id,
        year: target_year,
        total_steps: TOTAL_WORKFLOW_STEPS,
    })
}

#[tauri::command]
pub fn memory_annual_letter_cancel(run_id: String) -> Result<bool, String> {
    let guard = active_run_slot()
        .lock()
        .map_err(|_| "年度来信任务状态锁已损坏".to_string())?;
    if let Some(active) = guard.as_ref() {
        if run_id.is_empty() || active.run_id == run_id {
            active.cancelled.store(true, Ordering::Release);
            active.notify.notify_waiters();
            return Ok(true);
        }
    }
    Ok(false)
}

#[tauri::command]
pub async fn memory_annual_letter_delete(
    app: tauri::AppHandle,
    telemetry: State<'_, TelemetryStore>,
    id: String,
) -> Result<(), String> {
    let store = telemetry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || store.annual_letter_delete(&id))
        .await
        .map_err(|_| "删除年度来信未完成".to_string())??;
    let _ = app.emit("annual-letter-updated", ());
    Ok(())
}

#[tauri::command]
pub async fn memory_annual_letter_export_markdown(
    telemetry: State<'_, TelemetryStore>,
    id: String,
    path: String,
) -> Result<(), String> {
    if path.trim().is_empty() {
        return Err("导出路径不能为空".into());
    }
    let store = telemetry.inner().clone();
    let record = tauri::async_runtime::spawn_blocking(move || store.annual_letter_get(&id))
        .await
        .map_err(|_| "读取年度来信未完成".to_string())??
        .ok_or_else(|| "未找到对应的年度来信".to_string())?;
    let markdown = format_letter_markdown_export(&record);
    std::fs::write(&path, markdown).map_err(|error| format!("无法导出 Markdown：{error}"))
}

#[tauri::command]
pub async fn memory_annual_letter_export_png(path: String, bytes: Vec<u8>) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || write_png_file(&path, &bytes))
        .await
        .map_err(|_| "导出长图未完成".to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn sensitive_and_noisy_filter_blocks_financial_hardship_and_debug_noise_while_keeping_human_memories() {
        assert!(is_sensitive_or_noisy_memory("填写清华之友助学金申请表，人均月收入1875"));
        assert!(is_sensitive_or_noisy_memory("household support CNY 6,000 per year"));
        assert!(is_sensitive_or_noisy_memory("助学贷款 学费32500元"));
        assert!(is_sensitive_or_noisy_memory("和女朋友异地总是吵架，想做网页挽回感情"));
        assert!(is_sensitive_or_noisy_memory("休眠文件占了 12.6GB，单线程解析满载 818 秒"));
        assert!(is_sensitive_or_noisy_memory("尚未编译、未提交，no tests/build"));
        assert!(is_sensitive_or_noisy_memory("台铃案（2025）鄂08民终1577号"));
        assert!(is_sensitive_or_noisy_memory("MiniMax key: sk-cp-FAKE1234567890abcdef"));
        assert!(is_sensitive_or_noisy_memory("Atlas token apikey-FAKE1234567890abcdef"));
        assert!(is_sensitive_or_noisy_memory("service_key: abcd1234efgh5678ijkl9012"));
        assert!(!is_sensitive_or_noisy_memory("给学生写了中英双语逐题精讲讲义，先肯定优点再提建议"));
        assert!(!is_sensitive_or_noisy_memory("喜欢把创作里的故事打磨到每一帧都自然顺畅"));
        assert!(!is_sensitive_or_noisy_memory("佳泽觉得可以让加载久一点，但进去后不要卡顿"));
        assert!(!is_sensitive_or_noisy_memory("api-integration-service-handler ran smoothly"));
        assert_eq!(
            redact_secrets_for_log("note sk-cp-FAKE1234567890abcdef and apikey-FAKE1234567890abcdef ok"),
            "note [REDACTED_SECRET] and [REDACTED_SECRET] ok"
        );
    }

    #[test]
    fn parse_investigation_action_handles_json_fences_and_fallback() {
        let fenced = "```json\n{\"recall_queries\":[\"学生 讲义\", \"助学金 收入\", \"\"], \"read_evidence\":[\"[M1]\",\"M3\"], \"ready_to_write\":false}\n```";
        let action = parse_investigation_action(fenced);
        assert_eq!(action.recall_queries, vec!["学生 讲义".to_string()]);
        assert_eq!(action.read_evidence, vec!["M1".to_string(), "M3".to_string()]);
        assert!(!action.ready_to_write);
        assert!(parse_investigation_action("{\"ready_to_write\":true}").ready_to_write);
        assert_eq!(parse_investigation_action("bad"), InvestigationAction::default());
    }

    #[test]
    fn strip_l3_mcp_hint_and_inline_ids_keep_human_content_clean() {
        let l3 = "## Preferences\n- Likes concise answers.\n\n## Memory query\n- Agents can call the hivedock-memory-mcp tools at any time.\n\n## Habits\n- Works late on Fridays.";
        let cleaned_l3 = strip_l3_mcp_hint(l3);
        assert!(cleaned_l3.contains("Likes concise answers."));
        assert!(cleaned_l3.contains("Works late on Fridays."));
        assert!(!cleaned_l3.contains("hivedock-memory-mcp"));
        assert_eq!(
            strip_inline_memory_ids("Shipped Rust core [local-l1:abcdef123456] cleanly."),
            "Shipped Rust core cleanly."
        );
    }

    fn spawn_mock_llm_server(
        responses: Vec<String>,
    ) -> (LlmProvider, std::thread::JoinHandle<Vec<Value>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let mut captured = Vec::new();
            for reply in responses {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                    .unwrap();
                let mut buf = Vec::new();
                let end = loop {
                    let mut tmp = [0u8; 4096];
                    let n = stream.read(&mut tmp).unwrap();
                    buf.extend_from_slice(&tmp[..n]);
                    if let Some(pos) = buf.windows(4).position(|b| b == b"\r\n\r\n") {
                        break pos + 4;
                    }
                };
                let headers = String::from_utf8_lossy(&buf[..end]);
                let length: usize = headers
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .map(|v| v.trim().parse().unwrap())
                    })
                    .unwrap();
                while buf.len() < end + length {
                    let mut tmp = [0u8; 4096];
                    let n = stream.read(&mut tmp).unwrap();
                    buf.extend_from_slice(&tmp[..n]);
                }
                captured.push(serde_json::from_slice(&buf[end..end + length]).unwrap());
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    reply.len(),
                    reply
                )
                .unwrap();
            }
            captured
        });
        let provider = LlmProvider {
            id: "mock".into(),
            name: "Mock".into(),
            base_url: format!("http://{addr}/v1"),
            model: "mock-writer".into(),
            api_key: "sk-mock".into(),
            is_custom: true,
            enabled: true,
            context_window: Some(128_000),
            max_output_tokens: Some(4_096),
            proxy: crate::network_proxy::ModelProxyConfig::default(),
            identity: None,
        };
        (provider, handle)
    }

    #[test]
    fn resolve_user_identity_extracts_verified_name_and_ignores_false_positives() {
        let mk = |id: &str, mt: &str, mem: &str| AnnualLetterMemoryCandidate {
            id: id.into(),
            memory: mem.into(),
            memory_type: mt.into(),
            durability: "long_term".into(),
            source: "claude".into(),
            session_id: format!("s-{id}"),
            timestamp: "2026-09-01T10:00:00Z".into(),
            year: 2026,
            month: 9,
            user_defined: false,
            pinned: false,
            importance_score: 50,
            recall_count: 1,
            supporting_sessions: 1,
            supporting_agents: 1,
            domains: Vec::new(),
        };
        let empty_corpus = |year_l1: Vec<AnnualLetterMemoryCandidate>| AnnualLetterCorpus {
            year: 2026,
            year_l1,
            custom_memories: Vec::new(),
            l2_snapshots: Vec::new(),
            l3_profile: None,
            month_counts: Vec::new(),
            active_months: Vec::new(),
            top_domains: Vec::new(),
            all_domains: Vec::new(),
            agents: Vec::new(),
            agent_spans: Vec::new(),
            workspace_spans: Vec::new(),
            session_count: 0,
            active_days_count: 0,
            late_night_session_count: 0,
        };

        // 1. Nickname + formal 3-char bio + L3 author + corroborated Plaza name:
        //    strictly prefers nickname "Zafer", polite given name "佳泽" (never full legal name "刘佳泽").
        let corpus = empty_corpus(vec![
            mk("1", "fact", "刘佳泽，现居北京，清华大学法学硕士研究生（本科毕业于东北大学工商管理专业）。"),
            mk("2", "fact", "用户刘佳泽的职业背景：曾在腾讯、滴滴从事商业分析。"),
            mk("3", "fact", "用户尚未确认是否调整默认主题。"),
            mk("4", "open_item", "报告提交前仍需用户补填真实姓名和班级并据此重命名文件。"),
            mk("5", "fact", "OpenHands 候选王星尧的公开证据链较完整，本人主页写明其姓名。"),
            mk("6", "fact", "游戏角色\"陆绯\"核心设定：20岁东亚女性，城市记忆馆实习记忆修复师。"),
            mk("7", "fact", "申请助学金填写家庭年收入比较困难，我是刘佳泽。"),
            mk("8", "fact", "真实账号昵称“🌱Zafer斜杠青年”。"),
        ]);
        let l3 = "Git conventions:\n- Use `Zafer_Liu` as the Git author name across repositories.\n- Personal website: `www.zaferliu.me`.";

        let id_zh = resolve_user_identity_with_sources(&corpus, Some(l3), Some("Zafer".into()), true);
        assert_eq!(id_zh.preferred_name.as_deref(), Some("Zafer"));
        assert!(id_zh.candidate_names.iter().any(|n| n == "佳泽"));
        assert!(!id_zh.candidate_names.iter().any(|n| n == "刘佳泽"));
        assert!(!id_zh.candidate_names.iter().any(|n| n == "Zafer_Liu"));
        assert!(!id_zh.candidate_names.iter().any(|n| n == "www.zaferliu.me"));

        let id_en = resolve_user_identity_with_sources(&corpus, Some(l3), Some("Zafer".into()), false);
        assert_eq!(id_en.preferred_name.as_deref(), Some("Zafer"));

        let joined_candidates = id_zh.candidate_names.join("|");
        let joined_clues = id_zh.bio_clues.join("\n");
        for forbidden in ["和班级并", "尚未确认", "王星尧", "陆绯", "助学金", "🌱Zafer斜杠青年"] {
            assert!(!joined_candidates.contains(forbidden), "unexpected candidate: {forbidden}");
        }
        for forbidden in ["和班级并", "尚未确认", "王星尧", "陆绯", "助学金"] {
            assert!(!joined_clues.contains(forbidden), "unexpected bio clue: {forbidden}");
        }

        // 2. Formal 3-char Chinese bio only -> polite given name "明远", NEVER full name "张明远".
        let formal_only = empty_corpus(vec![
            mk("f1", "fact", "张明远，现居上海，清华大学硕士研究生。"),
        ]);
        let id_formal = resolve_user_identity_with_sources(&formal_only, None, None, true);
        assert_eq!(id_formal.preferred_name.as_deref(), Some("明远"));
        assert!(!id_formal.candidate_names.iter().any(|n| n == "张明远"));

        // 3. Explicit nickname beats formal bio name.
        let explicit_nick = empty_corpus(vec![
            mk("n1", "fact", "陈志强，现居北京，目前在互联网公司工作。"),
            mk("n2", "preference_candidate", "平时叫我小陈就好。"),
        ]);
        let id_nick = resolve_user_identity_with_sources(&explicit_nick, None, None, true);
        assert_eq!(id_nick.preferred_name.as_deref(), Some("小陈"));
        assert!(!id_nick.candidate_names.iter().any(|n| n == "陈志强"));

        // 4. Formal 2-char legal bio only -> None (do not force calling a formal 2-char name).
        let two_char_only = empty_corpus(vec![
            mk("t1", "fact", "王磊，现居深圳，毕业于武汉大学。"),
        ]);
        let id_two = resolve_user_identity_with_sources(&two_char_only, None, None, true);
        assert_eq!(id_two.preferred_name, None);

        // 5. No name in memory even with Hive Plaza account name -> None (never force uncorroborated name).
        let empty = empty_corpus(Vec::new());
        let uncorroborated = resolve_user_identity_with_sources(&empty, None, Some("Alex".into()), true);
        assert_eq!(uncorroborated.preferred_name, None);

        // 6. Placeholder names are rejected even if mentioned.
        let placeholder_mem = empty_corpus(vec![mk("p1", "fact", "叫我 admin。")]);
        let rejected = resolve_user_identity_with_sources(&placeholder_mem, None, Some("admin".into()), true);
        assert_eq!(rejected.preferred_name, None);
    }

    #[tokio::test]
    async fn portrait_workflow_runs_without_monthly_loop_and_records_full_call_log() {
        let store = TelemetryStore::in_memory();
        {
            store
                .app_setting_set("hive_plaza.session", &json!({ "name": "Alex", "username": "" }))
                .unwrap();
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO agent_events
                    (event_key, source, session_id, project_path, event_type, occurred_at, payload_json, conversation_state, conversation_text, conversation_message_count)
                 VALUES
                    ('ev-tutor', 'claude', 'sess-tutor', 'F:\\Projects\\Teaching', 'Stop', '2026-11-10T09:00:00+00:00', '{}', 'full', ?1, 2)",
                rusqlite::params!["User: 给学生写的讲义讲解要简洁，但必须帮学生理解背后原理\nAssistant: 好的，我按这个方式整理。"],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO local_memory_items
                    (id, source_event_key, ordinal, memory, memory_type, durability, source, session_id, user_defined, event_time, created_at, updated_at)
                 VALUES
                    ('local-l1:tutor', 'ev-tutor', 0, '叫我 Alex，给学生准备讲义时强调理解背后原理 [local-l1:raw]', 'preference_candidate', 'long_term', 'claude', 'sess-tutor', 0, '2026-11-10T09:00:00+00:00', '2026-11-10T09:00:00+00:00', '2026-11-10T09:00:00+00:00'),
                    ('local-l1:work2', 'ev-work2', 0, '整理团队季度架构方案文档并完成交付', 'fact', 'short_term', 'claude', 'sess-work2', 0, '2026-11-08T09:00:00+00:00', '2026-11-08T09:00:00+00:00', '2026-11-08T09:00:00+00:00'),
                    ('local-l1:proj1', 'ev-proj1', 0, '推进核心引擎性能优化并完成上线', 'fact', 'short_term', 'claude', 'sess-proj1', 0, '2026-11-09T09:00:00+00:00', '2026-11-09T09:00:00+00:00', '2026-11-09T09:00:00+00:00'),
                    ('local-l1:proj2', 'ev-proj2', 0, '搭建自动化评估流水线提升迭代效率', 'fact', 'short_term', 'claude', 'sess-proj2', 0, '2026-11-09T11:00:00+00:00', '2026-11-09T11:00:00+00:00', '2026-11-09T11:00:00+00:00'),
                    ('local-l1:aid', 'ev-aid', 0, '申请助学金填写家庭年收入比较困难', 'fact', 'short_term', 'claude', 'sess-aid', 0, '2026-10-24T09:00:00+00:00', '2026-10-24T09:00:00+00:00', '2026-10-24T09:00:00+00:00'),
                    ('local-l1:story', 'ev-story', 0, '周末写了原创短篇故事剧本，让人物更温暖自然', 'fact', 'long_term', 'claude', 'sess-story', 0, '2026-11-15T12:00:00+00:00', '2026-11-15T12:00:00+00:00', '2026-11-15T12:00:00+00:00'),
                    ('local-user:secret', 'ev-secret', 0, '备忘密钥 sk-FAKEKEY1234567890abcdef 以及 apikey-FAKEKEY1234567890abcdef', 'fact', 'long_term', 'manual', 'sess-secret', 1, '2026-11-12T09:00:00+00:00', '2026-11-12T09:00:00+00:00', '2026-11-12T09:00:00+00:00'),
                    ('plaza:secret:0', 'plaza:secret', 0, 'PLAZA_SENTINEL_NEVER_INCLUDE', 'fact', 'long_term', 'plaza', 'plaza:secret', 1, '2026-06-01T00:00:00+00:00', '2026-06-01T00:00:00+00:00', '2026-06-01T00:00:00+00:00')",
                [],
            )
            .unwrap();
            conn.execute_batch(
                "INSERT OR IGNORE INTO memory_domains (id, name, kind, created_at, updated_at)
                 VALUES
                    ('work', '工作', 'builtin', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
                    ('project', '项目', 'custom', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
                    ('life', '生活', 'builtin', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
                 INSERT INTO local_memory_domains (memory_id, domain_id, weight, source, created_at, updated_at)
                 VALUES
                    ('local-l1:tutor', 'work', 1.0, 'manual', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
                    ('local-l1:work2', 'work', 1.0, 'manual', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
                    ('local-l1:proj1', 'project', 1.0, 'manual', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
                    ('local-l1:proj2', 'project', 1.0, 'manual', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
                    ('local-l1:story', 'life', 1.0, 'manual', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');",
            )
            .unwrap();
            let morning_ts = chrono::TimeZone::with_ymd_and_hms(&chrono::Local, 2026, 11, 10, 8, 15, 0)
                .earliest()
                .unwrap()
                .with_timezone(&chrono::Utc)
                .to_rfc3339();
            let night_ts = chrono::TimeZone::with_ymd_and_hms(&chrono::Local, 2026, 11, 15, 23, 30, 0)
                .earliest()
                .unwrap()
                .with_timezone(&chrono::Utc)
                .to_rfc3339();
            conn.execute(
                "INSERT INTO usage_records (record_id, source, session_id, occurred_at, record_kind, input_tokens, output_tokens, origin)
                 VALUES
                    ('u-morning', 'claude', 'sess-tutor', ?1, 'response', 100, 50, 'native_transcript'),
                    ('u-night', 'claude', 'sess-story', ?2, 'response', 200, 80, 'native_transcript')",
                rusqlite::params![morning_ts, night_ts],
            )
            .unwrap();
        }
        let corpus = store.annual_letter_corpus(2026).unwrap();

        let mock_responses = vec![
            // investigate_1 returns read_evidence alongside ready_to_write=true; must still read M1 before exiting loop!
            json!({"model": "m", "choices": [{"finish_reason": "stop", "message": {"content": "{\"recall_queries\":[\"ignored-when-ready\"],\"read_evidence\":[\"M1\"],\"ready_to_write\":true}"}}], "usage": {"prompt_tokens": 10, "completion_tokens": 10}}).to_string(),
            // planning_blueprint
            json!({"model": "m", "choices": [{"finish_reason": "stop", "message": {"content": "称呼：给你\n主题1：帮别人理解原理时的耐心"}}], "usage": {"prompt_tokens": 20, "completion_tokens": 20}}).to_string(),
            // writing_draft
            json!({"model": "m", "choices": [{"finish_reason": "stop", "message": {"content": "# 写给 2026 年的你\n\n记得你给学生准备讲义时，总在意「帮学生理解背后原理」。"}}], "usage": {"prompt_tokens": 30, "completion_tokens": 30}}).to_string(),
            // editorial_polish
            json!({"model": "m", "choices": [{"finish_reason": "stop", "message": {"content": "# 写给 2026 年的你\n\n记得你给学生写讲义时，总把「理解背后原理」放在最前面。\n\n> 慢一点没关系，重要的事总值得说清楚。"}}], "usage": {"prompt_tokens": 30, "completion_tokens": 35}}).to_string(),
        ];
        let (provider, server) = spawn_mock_llm_server(mock_responses);
        let cancelled = Arc::new(AtomicBool::new(false));
        let notify = Arc::new(tokio::sync::Notify::new());
        let mut phases = Vec::new();

        let (record, log) = run_annual_letter_workflow_core(
            &store,
            &provider,
            &corpus,
            "zh",
            "test-run-1",
            &cancelled,
            &notify,
            |phase, _, _, _| phases.push(phase.to_string()),
        )
        .await
        .unwrap();

        let sent = server.join().unwrap();
        assert_eq!(sent.len(), 4);
        assert!(phases.contains(&"planning".to_string()));
        assert!(phases.contains(&"writing".to_string()));
        assert!(phases.contains(&"polishing".to_string()));
        assert!(!phases.contains(&"monthly".to_string()));

        // Verify sensitive financial memory, secrets, and plaza sentinel never reached any LLM user payload.
        let all_user_payloads: String = sent
            .iter()
            .filter_map(|req| req.get("messages").and_then(Value::as_array))
            .flatten()
            .filter(|m| m.get("role").and_then(Value::as_str) == Some("user"))
            .filter_map(|m| m.get("content").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!all_user_payloads.contains("助学金"));
        assert!(!all_user_payloads.contains("家庭年收入"));
        assert!(!all_user_payloads.contains("sk-FAKEKEY"));
        assert!(!all_user_payloads.contains("apikey-FAKEKEY"));
        assert!(!all_user_payloads.contains("PLAZA_SENTINEL_NEVER_INCLUDE"));
        assert!(!all_user_payloads.contains("[local-l1:raw]"));
        // Verify new user-centered annual summary prompt reached writer
        let writer_str = sent[2].to_string();
        assert!(writer_str.contains("年度总结信"));
        assert!(writer_str.contains("最晚的对话到了几点"));
        assert!(writer_str.contains("不要写成模型的自我反思"));
        // Verify rhythm stats, resolved user name & unexpected-side section propagated across prompts
        let planning_str = sent[1].to_string();
        assert!(planning_str.contains("不同于主线日常的「另一面」线索"));
        assert!(planning_str.contains("原创短篇故事剧本"));
        assert!(planning_str.contains("Alex"));
        assert!(writer_str.contains("Alex"));
        let polish_str = sent[3].to_string();
        assert!(polish_str.contains("Alex"));
        assert!(!planning_str.contains("佳泽"));
        assert!(!writer_str.contains("佳泽"));
        assert!(!polish_str.contains("佳泽"));
        assert_eq!(log.corpus.resolved_user_name.as_deref(), Some("Alex"));
        assert!(log.corpus.user_identity_source.contains("hive_plaza"));
        assert_eq!(log.corpus.rhythm_source, "usage_records");
        assert!(log.corpus.earliest_dialogue.is_some());
        assert!(log.corpus.latest_dialogue.is_some());
        // Verify L0 excerpt from agent_events was read even though ready_to_write was true
        assert!(log.evidence_calls.iter().any(|c| c.handle == "M1"));
        assert!(log.evidence_calls.iter().any(|c| c.excerpt_chars > 0));
        assert_eq!(log.llm_calls.len(), 4);
        assert_eq!(log.corpus.filtered_sensitive_l1_count, 1);
        assert_eq!(record.mode, "portrait_editorial");
        // Verify baseline recall logs populated sample_handles
        assert!(log.recall_calls.iter().any(|r| !r.sample_handles.is_empty()));

        // Verify persistence into tempdir, zero secrets in JSON, and non-ASCII run_id safety
        const _: () = assert!(RECALLED_MEMORY_LIMIT >= 100);
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("ANNUAL_LETTER_TEST_LOG_DIR", dir.path());
        let log_path = persist_workflow_log(&log).unwrap();
        let mut unicode_log = log.clone();
        unicode_log.run_id = "letter-run:年度测试-😀-123456".to_string();
        let _ = persist_workflow_log(&unicode_log).unwrap();
        std::env::remove_var("ANNUAL_LETTER_TEST_LOG_DIR");
        let saved_json = std::fs::read_to_string(&log_path).unwrap();
        assert!(!saved_json.contains("sk-FAKEKEY"));
        assert!(!saved_json.contains("apikey-FAKEKEY"));
        assert!(dir.path().join("generated-letter.md").exists());
    }

    #[test]
    fn export_png_validates_signature_and_writes_file() {
        let dir = tempfile::tempdir().unwrap();
        let bad_path = dir.path().join("bad.png");
        assert!(write_png_file(bad_path.to_str().unwrap(), b"not-a-png").is_err());
        assert!(!bad_path.exists());

        let good_path = dir.path().join("good.png");
        let mut payload = PNG_SIGNATURE.to_vec();
        payload.extend_from_slice(&[0, 0, 0, 0]);
        write_png_file(good_path.to_str().unwrap(), &payload).unwrap();
        assert_eq!(std::fs::read(&good_path).unwrap(), payload);
    }

    #[ignore]
    #[tokio::test]
    async fn run_live_workflow_on_local_vault() {
        let store = TelemetryStore::existing_for_live_test().expect("open local vault");
        crate::telemetry_store::init_shared(store.clone());
        let provider = llm::memory_extraction_provider().expect("load configured llm provider");
        let year = 2026;
        let corpus = store.annual_letter_corpus(year).expect("load corpus");
        let cancelled = Arc::new(AtomicBool::new(false));
        let notify = Arc::new(tokio::sync::Notify::new());

        let (record, log) = run_annual_letter_workflow_core(
            &store,
            &provider,
            &corpus,
            "zh",
            "live-test-2026",
            &cancelled,
            &notify,
            |phase, step, total, label| {
                eprintln!("[live-workflow] phase={phase} step={step}/{total} label={label:?}");
            },
        )
        .await
        .expect("run live workflow");

        let saved = persist_workflow_log(&log);
        eprintln!(
            "[live-workflow] DONE title={} draft_chars={} final_chars={} recalls={} evidence={} llm_calls={} elapsed_ms={} log={saved:?}",
            record.title,
            log.draft_char_count,
            log.final_char_count,
            log.recall_calls.len(),
            log.evidence_calls.len(),
            log.llm_calls.len(),
            log.total_elapsed_ms
        );
    }
}
