//! L2/L3 memory layer consolidation, profile drafting, and background auto-refresh scheduler.

use super::*;
use std::collections::HashMap;

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub struct MemoryLayerRunResult {
    pub document: crate::telemetry_store::MemoryLayerDocument,
    pub selected_l1_count: u32,
    pub stage_count: u32,
    pub message: String,
}

/// Select a bounded and diverse evidence set.  Decisions, constraints and
/// preference candidates are never dropped merely because a session is long;
/// remaining items are capped per session to prevent one transcript from
/// monopolising the L2 input.
pub(super) fn select_l2_evidence(
    items: Vec<crate::telemetry_store::LocalMemorySnapshot>,
) -> Vec<crate::telemetry_store::LocalMemorySnapshot> {
    let mut selected = Vec::new();
    let mut selected_ids = HashSet::new();
    for item in &items {
        if matches!(
            item.memory_type.as_str(),
            "decision" | "constraint" | "preference_candidate"
        ) && selected_ids.insert(item.id.clone())
        {
            selected.push(item.clone());
        }
    }
    let mut per_session: HashMap<String, u8> = HashMap::new();
    for item in items {
        if selected.len() >= 240 {
            break;
        }
        let count = per_session.entry(item.session_id.clone()).or_default();
        if *count >= 2 || !selected_ids.insert(item.id.clone()) {
            continue;
        }
        *count += 1;
        selected.push(item);
    }
    selected.truncate(240);
    selected
}

pub(super) fn l2_evidence_text(items: &[crate::telemetry_store::LocalMemorySnapshot]) -> String {
    items
        .iter()
        .map(|item| {
            format!(
                "[{} | {} | {} | {}]\n{}",
                item.id,
                item.memory_type,
                item.source,
                item.event_time.as_deref().unwrap_or("unknown-time"),
                item.memory
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// L3 must not rely exclusively on a single recent L2. Feed it direct L1
/// decisions, constraints, and explicit preference candidates as auditable
/// long-term evidence, while retaining the L2 for contextual synthesis.
pub(super) fn select_l3_l1_evidence(
    items: Vec<crate::telemetry_store::LocalMemorySnapshot>,
) -> Vec<crate::telemetry_store::LocalMemorySnapshot> {
    items
        .into_iter()
        // 广场获取的规范是别人的经验，按需召回即可；写进 L3 会变成每轮常驻注入。
        .filter(|item| !crate::telemetry_store::is_plaza_memory_id(&item.id))
        .filter(|item| {
            matches!(
                item.memory_type.as_str(),
                "decision" | "constraint" | "preference_candidate"
            )
        })
        .filter(|item| item.durability == "long_term")
        .filter(|item| !is_l3_volatile_bullet(&item.memory))
        .take(L3_L1_EVIDENCE_LIMIT)
        .collect()
}

pub(super) fn l3_l1_evidence_text(items: &[crate::telemetry_store::LocalMemorySnapshot]) -> String {
    items
        .iter()
        .map(|item| {
            format!(
                "[L1:{} | {} | {} | {}]\n{}",
                item.id,
                item.memory_type,
                item.durability,
                item.event_time.as_deref().unwrap_or("unknown-time"),
                item.memory
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

pub(super) fn l2_map_messages(evidence: &str) -> Vec<Value> {
    vec![
        json!({"role":"system","content":"You are performing evidence-preserving L1-to-L2 memory compression. Return concise Markdown in the input language. Preserve confirmed decisions, constraints, explicit preferences, unresolved commitments, and their qualifiers. Do not invent facts, merge conflicting claims, or turn one-off activity into a user preference. Keep source ids in square brackets after every retained claim. This is an intermediate map; do not write a profile."}),
        json!({"role":"user","content":format!("L1 evidence:\n{evidence}")}),
    ]
}

pub(super) fn l2_reduce_messages(parts: &[String]) -> Vec<Value> {
    vec![
        json!({"role":"system","content":format!("Create the current L2 short-term working memory from evidence-preserving map summaries. Output ONLY the finished memory document in concise Markdown in the original language, at most {MEMORY_LAYER_DOC_MAX_CHARS} characters. Begin directly with the memory; never describe the task, map summaries, source material, your plan, or reasoning. Organize: Current focus, Confirmed decisions, Constraints/preferences, Open items/risks. Retain source ids in square brackets for every factual bullet. Resolve neither ambiguity nor conflicts: label them explicitly. Exclude routine actions and stale details.")}),
        json!({"role":"user","content":format!("Map summaries:\n{}", parts.join("\n\n---\n\n"))}),
    ]
}

pub(super) fn is_l2_final_heading(line: &str) -> bool {
    let title = line
        .trim_start()
        .trim_start_matches('#')
        .trim_start()
        .to_ascii_lowercase();
    title.starts_with("当前聚焦") || title.starts_with("current focus")
}

pub(super) fn unwrap_markdown_document_fence(content: &str) -> String {
    let trimmed = content.trim();
    let Some((opening, remainder)) = trimmed.split_once('\n') else {
        return trimmed.to_string();
    };
    let language = opening
        .trim()
        .strip_prefix("```")
        .map(str::trim)
        .map(str::to_ascii_lowercase);
    if !matches!(language.as_deref(), Some("" | "markdown" | "md" | "text")) {
        return trimmed.to_string();
    }
    let body = remainder
        .rsplit_once("\n```")
        .map(|(body, _)| body)
        .unwrap_or(remainder)
        .trim();
    let is_markdown_document = body.lines().any(|line| {
        let line = line.trim_start();
        line.starts_with('#')
            || line.starts_with("- ")
            || line.starts_with("* ")
            || line.starts_with("| ")
    });
    if is_markdown_document {
        body.to_string()
    } else {
        trimmed.to_string()
    }
}

/// Reasoning models sometimes expose a natural-language planning preamble even
/// when no explicit `<think>` tags are present.  The L2 contract requires the
/// document to start with the Current Focus heading, so retain only the final
/// document when that heading appears later in the response.
pub(super) fn normalize_l2_document(content: &str) -> String {
    let content = unwrap_markdown_document_fence(&strip_thinking_blocks(content));
    let mut byte_offset = 0;
    let mut final_heading_offset = None;
    for part in content.split_inclusive('\n') {
        if is_l2_final_heading(part) {
            // A leaked plan often contains an outline headed "Current focus"
            // before the actual document. The final occurrence is the only
            // candidate that can start the publishable L2 result.
            final_heading_offset = Some(byte_offset);
        }
        byte_offset += part.len();
    }
    if let Some(offset) = final_heading_offset {
        return content[offset..].trim().to_string();
    }
    // `split_inclusive` does not yield an empty final part, but it does yield a
    // non-newline-terminated final line. This fallback documents that a valid
    // heading is mandatory rather than silently publishing model narration.
    if let Some(last_line) = content
        .lines()
        .last()
        .filter(|line| is_l2_final_heading(line))
    {
        return last_line.trim().to_string();
    }
    content.trim().to_string()
}

pub(super) fn is_l2_analysis_preamble(content: &str) -> bool {
    let opening = content
        .trim_start()
        .chars()
        .take(240)
        .collect::<String>()
        .to_ascii_lowercase();
    [
        "the user wants",
        "let me analyze",
        "let me review",
        "let me think",
        "let me synthesize",
        "i need to ",
        "i will ",
        "analysis:",
        "用户希望",
        "让我",
        "我需要",
        "我将",
        "分析：",
        "思考：",
    ]
    .iter()
    .any(|prefix| opening.starts_with(prefix))
}

pub(super) fn has_l2_final_heading(content: &str) -> bool {
    content
        .lines()
        .find(|line| !line.trim().is_empty())
        .is_some_and(is_l2_final_heading)
}

pub(super) fn normalize_l3_profile(content: &str) -> String {
    unwrap_markdown_document_fence(&strip_thinking_blocks(content))
}

pub(super) fn has_l3_category_heading(content: &str) -> bool {
    content.lines().any(|line| {
        let trimmed = line.trim_start();
        trimmed.starts_with("## ") || trimmed.starts_with("### ")
    })
}

/// L2 also carries recent implementation decisions. These markers identify
/// material that may be useful in a work log but must not become user-level
/// L3 memory merely because a model described it as a constraint.
pub(super) fn is_l3_volatile_bullet(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    [
        "minimax",
        "endpoint",
        "api.minimax",
        "tls",
        "reasoning_split",
        "reasoning_content",
        "max_completion",
        "token",
        "模型",
        "端点",
        "输出预算",
        "i18n",
        "tauri",
        "window.confirm",
        "window.alert",
        "ui ",
        "ui、",
        "前端日期",
        "rust 9",
        "纳秒",
        "cargo check",
        "单元测试",
        "test command",
        "dev 进程",
        "dev process",
        "构建命令",
        "全局 json",
        "thinking",
        "当前任务",
        "当前项目状态",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
}

/// Keep only categorized, durable bullets. L3 is a user profile, not a
/// project changelog; an empty filtered section is deliberately removed.
pub(super) fn filter_l3_profile(content: &str) -> String {
    let mut sections = Vec::<(String, Vec<String>)>::new();
    let mut heading: Option<String> = None;
    let mut bullets = Vec::<String>::new();
    let flush = |heading: &mut Option<String>,
                 bullets: &mut Vec<String>,
                 sections: &mut Vec<(String, Vec<String>)>| {
        if let Some(title) = heading.take().filter(|_| !bullets.is_empty()) {
            sections.push((title, std::mem::take(bullets)));
        } else {
            bullets.clear();
        }
    };
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("## ") || trimmed.starts_with("### ") {
            flush(&mut heading, &mut bullets, &mut sections);
            heading = Some(trimmed.to_string());
        } else if (trimmed.starts_with("- ") || trimmed.starts_with("* "))
            && !is_l3_volatile_bullet(trimmed)
        {
            bullets.push(format!("- {}", trimmed[2..].trim()));
        }
    }
    flush(&mut heading, &mut bullets, &mut sections);
    sections
        .into_iter()
        .flat_map(|(heading, bullets)| std::iter::once(heading).chain(bullets))
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn source_prefers_chinese(source: &str) -> bool {
    let han = source
        .chars()
        .filter(|character| matches!(*character, '\u{4e00}'..='\u{9fff}'))
        .count();
    let latin = source
        .chars()
        .filter(|character| character.is_ascii_alphabetic())
        .count();
    han.saturating_mul(2) > latin
}

pub(super) fn is_usable_l3_profile(content: &str, source: &str) -> bool {
    let trimmed = content.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > L3_PROFILE_MAX_CHARS
        || is_l2_analysis_preamble(trimmed)
        || !has_l3_category_heading(trimmed)
        || trimmed.lines().any(is_l3_volatile_bullet)
    {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("[内容已截断]")
        || lower.contains("[truncated]")
        || lower.contains("pending human approval")
    {
        return false;
    }
    !source_prefers_chinese(source)
        || trimmed
            .chars()
            .filter(|character| matches!(*character, '\u{4e00}'..='\u{9fff}'))
            .count()
            >= 8
}

pub(super) fn l3_profile_messages(baseline: &str, evidence: &str, language: &str) -> Vec<Value> {
    vec![
        json!({"role":"system","content":format!("You write an L3 user Profile for long-term reuse across agent sessions. The existing published profile in the user message is the AUTHORITATIVE baseline and your most important input: carry its preferences, constraints and decisions forward by default, including any manual edits the user made, and only drop or change an existing item when the new evidence clearly contradicts it. {language}\n\nOutput ONLY the finished categorized Markdown document: no document title, preamble, code fence, approval notice, or explanation. Use 2–6 short category headings in the source language (each as `## Category`), with relevant factual bullets below each heading. Stop after the final bullet. The final document MUST be no more than {L3_PROFILE_TARGET_CHARS} characters.\n\nYou receive both L2 working-memory context and filtered direct L1 evidence. Prefer explicit L1 preferences and constraints, using L2 only to corroborate or add durable context. Apply a strict 90-day, cross-project test: retain only an explicit user preference or a hard constraint that would still apply to unrelated future work. Exclude current tasks, project status, change logs, dates, paths, source ids, secrets, model/provider names, endpoints, token budgets, framework APIs, UI conventions, i18n file rules, date-parsing quirks, build/test commands, temporary incidents, and implementation details. If evidence is merely a project decision or current engineering practice, omit it. Do not infer preferences. Clearly label uncertainty instead of guessing.")}),
        json!({"role":"user","content":format!("Existing published profile (may be empty):\n{baseline}\n\nL2 evidence:\n{evidence}")}),
    ]
}

pub(super) fn l3_profile_retry_messages(baseline: &str, evidence: &str, language: &str) -> Vec<Value> {
    vec![
        json!({"role":"system","content":format!("Write the final long-term L3 Profile now. The existing published profile is the authoritative baseline and your most important input: carry its items forward by default, including manual user edits, and only change them when the new evidence clearly contradicts them. {language} Output only Markdown with 2–6 `## Category` headings in the source language and concise bullets under them: no document title, no preamble, no code fence, no explanation. Each bullet should stay one or two sentences and the entire final body must be under {L3_PROFILE_TARGET_CHARS} characters. Stop immediately after the final bullet. Use explicit filtered L1 preferences and constraints plus corroborating L2 context. Keep only facts that still apply after 90 days across unrelated projects. Remove model/provider names, endpoints, token budgets, framework/UI/i18n rules, build/test commands, current work, implementation detail, tool lists, status updates, source ids, and anything temporary. Do not infer preferences.")}),
        json!({"role":"user","content":format!("Existing published profile (may be empty):\n{baseline}\n\nL2 evidence:\n{evidence}")}),
    ]
}

pub(super) fn l2_final_retry_messages(parts: &[String]) -> Vec<Value> {
    vec![
        json!({"role":"system","content":"Return the FINAL L2 working-memory document now. Do not plan, analyze, acknowledge, explain, or mention this instruction, the user, map summaries, or source documents. The first non-whitespace line MUST be the `## Current focus` heading in the evidence language; emit no text before it. Your entire response must be the finished concise Markdown memory in the evidence language. Use headings: Current focus, Confirmed decisions, Constraints/preferences, Open items/risks. Every retained factual bullet must keep its square-bracket source id. If there is no supported content for a heading, omit it."}),
        json!({"role":"user","content":format!("Evidence-preserving map summaries:\n{}", parts.join("\n\n---\n\n"))}),
    ]
}

/// Manual L2 generation only reads a bounded recent L1 window.  It uses a
/// map-reduce compression pass and stores all selected evidence ids, rather
/// than feeding the entire memory library into one unreviewable prompt.
pub(crate) async fn consolidate_l2(
    telemetry: &crate::telemetry_store::TelemetryStore,
    days: i64,
) -> Result<MemoryLayerRunResult, String> {
    let days = days.clamp(1, 90);
    let mut evidence = select_l2_evidence(telemetry.recent_l1_memories(days, 500)?);
    // 归入 L2 的用户自定义记忆强制进入整理证据：不受时间窗与类型筛选
    // 影响；L3 层自定义记忆只进 Profile，两者相互独立。
    let selected_ids = evidence
        .iter()
        .map(|item| item.id.clone())
        .collect::<std::collections::HashSet<_>>();
    for item in telemetry.user_defined_l1_memories_for_scope("l2")? {
        if !selected_ids.contains(&item.id) {
            evidence.push(item);
        }
    }
    if evidence.is_empty() {
        return Err(format!("最近 {days} 天没有可用于 L2 的已提取会话记忆"));
    }
    let provider = llm::memory_extraction_provider()?;
    let mut maps = Vec::new();
    for chunk in evidence.chunks(50) {
        let text = l2_evidence_text(chunk);
        maps.push(truncate_text(
            &llm::complete_text_for(&provider, &l2_map_messages(&text), None, crate::llm_trace::ModelPurpose::MemoryConsolidate).await?,
            8_000,
        ));
    }
    let mut content =
        normalize_l2_document(&llm::complete_text_for(&provider, &l2_reduce_messages(&maps), None, crate::llm_trace::ModelPurpose::MemoryConsolidate).await?);
    if is_l2_analysis_preamble(&content) || !has_l2_final_heading(&content) {
        content = normalize_l2_document(
            &llm::complete_text_for(&provider, &l2_final_retry_messages(&maps), None, crate::llm_trace::ModelPurpose::MemoryConsolidate).await?,
        );
    }
    // Normalise before truncation.  Otherwise a long exposed planning preamble
    // can consume the L2 character budget and discard the actual memory.
    content = truncate_text(&content, MEMORY_LAYER_DOC_MAX_CHARS);
    if content.trim().is_empty() {
        return Err("L2 记忆模型返回空内容，未写入任何数据".into());
    }
    if is_l2_analysis_preamble(&content) || !has_l2_final_heading(&content) {
        return Err("L2 记忆模型返回任务分析而非最终记忆；已停止发布，请稍后重新生成".into());
    }
    let source_ids = evidence
        .iter()
        .map(|item| item.id.clone())
        .collect::<Vec<_>>();
    let now = chrono::Utc::now().to_rfc3339();
    let start = (chrono::Utc::now() - chrono::Duration::days(days)).to_rfc3339();
    let document = telemetry.save_memory_layer_document(
        "l2",
        &content,
        "published",
        "l1",
        &source_ids,
        Some(start),
        Some(now),
    )?;
    Ok(MemoryLayerRunResult {
        document,
        selected_l1_count: source_ids.len() as u32,
        stage_count: maps.len() as u32,
        message: format!(
            "L2 已由 {} 条 L1 证据分 {} 组压缩并发布；每条保留来源 id",
            source_ids.len(),
            maps.len()
        ),
    })
}

/// Build, but never automatically publish, a compact L3 Profile. Existing
/// Profile text is input as a baseline so updates preserve stable preferences
/// unless newer L2 evidence explicitly supports a change.
pub(crate) async fn draft_l3(
    telemetry: &crate::telemetry_store::TelemetryStore,
) -> Result<MemoryLayerRunResult, String> {
    let l2 = telemetry
        .memory_layer_documents("l2", 12)?
        .into_iter()
        .filter(|doc| doc.state == "published")
        .collect::<Vec<_>>();
    if l2.is_empty() {
        return Err("请先手动生成 L2 近 30 天工作记忆，再创建 L3 Profile 草案".into());
    }
    let current = telemetry.active_memory_layer_document("l3")?;
    let mut l1 = select_l3_l1_evidence(telemetry.local_l1_memory_snapshot()?);
    // 归入 L3 的用户自定义记忆强制进入 Profile 证据：类型/易变性筛选
    // 可能把它们挡在外面，但用户手写条目本身就是明确的长期偏好与约束。
    let selected_ids = l1
        .iter()
        .map(|item| item.id.clone())
        .collect::<std::collections::HashSet<_>>();
    for item in telemetry.user_defined_l1_memories_for_scope("l3")? {
        if !selected_ids.contains(&item.id) {
            l1.push(item);
        }
    }
    let mut source_references = l2
        .iter()
        .map(|doc| ("l2".to_string(), doc.id.clone()))
        .collect::<Vec<_>>();
    source_references.extend(l1.iter().map(|item| ("l1".to_string(), item.id.clone())));
    let l2_input = l2
        .iter()
        .map(|doc| {
            format!(
                "[L2:{} | {}]\n{}",
                doc.id,
                doc.created_at,
                normalize_l2_document(&doc.content)
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n---\n\n");
    let input = format!(
        "Published L2 context:\n{l2_input}\n\n---\n\nFiltered direct L1 evidence:\n{}",
        l3_l1_evidence_text(&l1)
    );
    let provider = llm::memory_extraction_provider()?;
    let baseline = current
        .as_ref()
        .map(|doc| normalize_l3_profile(&doc.content))
        .unwrap_or_else(|| "(no published profile yet)".to_string());
    let language = output_language_directive(&input);
    // Use the user's configured provider generation limit here. A narrow
    // caller-side ceiling can end an M3 response before it emits `content`,
    // even when the final persisted Profile itself is deliberately short.
    // Treat any empty/invalid first response like malformed output and retry
    // once with a much smaller final-body contract.
    let initial = llm::complete_text_for(
        &provider,
        &l3_profile_messages(&baseline, &input, language),
        None,
        crate::llm_trace::ModelPurpose::ProfileBuild,
    )
    .await;
    let initial_error = initial.as_ref().err().cloned();
    let mut content = initial
        .ok()
        .map(|text| filter_l3_profile(&normalize_l3_profile(&text)))
        .unwrap_or_default();
    if !is_usable_l3_profile(&content, &input) {
        let retry = llm::complete_text_for(
            &provider,
            &l3_profile_retry_messages(&baseline, &input, language),
            None,
            crate::llm_trace::ModelPurpose::ProfileBuild,
        )
        .await;
        content = match retry {
            Ok(text) => filter_l3_profile(&normalize_l3_profile(&text)),
            Err(retry_error) => {
                return Err(initial_error
                    .map(|error| format!("L3 首次生成失败：{error}；紧凑重试失败：{retry_error}"))
                    .unwrap_or(retry_error))
            }
        };
    }
    if !is_usable_l3_profile(&content, &input) {
        return Err(
            "L3 Profile 未满足语言、长度或长期记忆格式要求，未保存草案；请稍后重新生成".into(),
        );
    }
    // 永久写入 MCP 调用提示：确定性追加而非依赖生成模型，重生成后提示
    // 依然存在；已含标记时 with_l3_mcp_hint 原样返回。
    let content = crate::memory_mcp::with_l3_mcp_hint(&content);
    let document = telemetry.save_memory_layer_document_with_sources(
        "l3",
        &content,
        "draft",
        &source_references,
        None,
        None,
    )?;
    Ok(MemoryLayerRunResult {
        document,
        selected_l1_count: l1.len() as u32,
        stage_count: l2.len() as u32,
        message: format!(
            "已基于 {} 份已发布 L2 与 {} 条筛选 L1 证据创建 L3 Profile 草案；请检查后手动发布",
            l2.len(),
            l1.len()
        ),
    })
}

/// app_settings 键。取值是 AutoRefreshConfig 对象；早期版本存过布尔开关，
/// 解析时按「enabled」迁移。
pub(super) const AUTO_REFRESH_SETTING_KEY: &str = "memory_auto_refresh_l2_l3";
/// 失败后的重试退避：不必等满最小间隔，1 小时后再试一次。
pub(super) const REFRESH_RETRY_BACKOFF: Duration = Duration::from_secs(3600);
/// 检查周期：半小时醒一次看条件是否满足。
pub(super) const REFRESH_TICK: Duration = Duration::from_secs(1800);
/// 启动延迟：先让 L1 整理队列和遥测回补跑完，避免与启动高峰抢模型。
pub(super) const REFRESH_STARTUP_DELAY: Duration = Duration::from_secs(600);

/// 定时重算设置：开关 + 两层各自的重建最小间隔。默认 L2 7 天、L3 1 个月
/// （长期画像稳定，间隔比 L2 长），设置页可改。
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct AutoRefreshConfig {
    pub enabled: bool,
    pub l2_days: u32,
    pub l3_days: u32,
}

impl Default for AutoRefreshConfig {
    fn default() -> Self {
        AutoRefreshConfig { enabled: true, l2_days: 7, l3_days: 30 }
    }
}

/// 纯函数：兼容布尔旧值 / 部分字段 / 越界值，越界一律收敛到允许区间。
pub(super) fn parse_auto_refresh_config(raw: Option<Value>) -> AutoRefreshConfig {
    let mut config = AutoRefreshConfig::default();
    match raw {
        // 旧版只存布尔开关：保留开关语义，间隔取默认。
        Some(Value::Bool(enabled)) => config.enabled = enabled,
        Some(value) => {
            if let Ok(parsed) = serde_json::from_value::<AutoRefreshConfig>(value) {
                config = parsed;
            }
        }
        None => {}
    }
    config.l2_days = config.l2_days.clamp(1, 90);
    config.l3_days = config.l3_days.clamp(1, 365);
    config
}

/// 手动整理与后台调度共用一把互斥闸：L2 的 map/reduce 是多轮模型调用，
/// 一次可能持续数分钟，重入只会重复烧钱并互相覆盖文档。
pub(super) static LAYER_REFRESH_RUNNING: AtomicBool = AtomicBool::new(false);

pub(super) fn begin_layer_refresh() -> Result<(), String> {
    LAYER_REFRESH_RUNNING
        .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
        .map(|_| ())
        .map_err(|_| "已有 L2/L3 整理任务在进行中，请稍后再试".to_string())
}

pub(super) fn try_begin_layer_refresh() -> bool {
    LAYER_REFRESH_RUNNING
        .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_ok()
}

pub(super) fn end_layer_refresh() {
    LAYER_REFRESH_RUNNING.store(false, Ordering::Release);
}

pub(super) fn parse_doc_time(value: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|time| time.with_timezone(&chrono::Utc))
}

/// L2 是否到期：文档缺失→到期；否则需同时满足「距上次达到设置间隔」与
/// 「期间有更新的 L1 证据」——没有新内容的定时重跑只会原样复述旧文档。
pub(super) fn l2_refresh_due(
    doc_time: Option<chrono::DateTime<chrono::Utc>>,
    now: chrono::DateTime<chrono::Utc>,
    has_newer_evidence: bool,
    min_interval: chrono::Duration,
) -> bool {
    match doc_time {
        None => true,
        Some(time) => has_newer_evidence && now - time >= min_interval,
    }
}

/// L3 是否到期：没有已发布 L3→到期（前提是有 L2）；否则需 L2 比 L3 新
/// （画像未覆盖当前 L2 内容）且距上次发布达到设置间隔。
pub(super) fn l3_refresh_due(
    l2_time: Option<chrono::DateTime<chrono::Utc>>,
    l3_time: Option<chrono::DateTime<chrono::Utc>>,
    now: chrono::DateTime<chrono::Utc>,
    min_interval: chrono::Duration,
) -> bool {
    let Some(l2_time) = l2_time else { return false };
    match l3_time {
        None => true,
        Some(time) => l2_time > time && now - time >= min_interval,
    }
}

pub(super) fn scheduler_log(state: &str, detail: String) {
    if let Some(ingest) = ingest_store() {
        ingest.log(IngestLog {
            at: now_str(),
            agent_id: GLOBAL_MEMORY_OWNER.into(),
            kind: "memory".into(),
            state: state.into(),
            detail,
        });
    }
}

/// 后台自动重算：L2 有新 L1 证据且距上次文档达到设置间隔（默认 7 天）时
/// 重建；L2 更新过且距上次发布达到设置间隔（默认 30 天）时重建草案并
/// **自动发布**（注入用文档是发布版，不发布等于没更新）。间隔可在设置页
/// 调整，每轮 tick 现读现用，改完无需重启。所有动作都写进注入页的记录
/// 流，前端经 `memory-layers-updated` 事件刷新。
pub fn start_l2_l3_refresh_scheduler(app: tauri::AppHandle) {
    use tauri::Emitter;
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(REFRESH_STARTUP_DELAY).await;
        let mut next_l2_attempt = Instant::now();
        let mut next_l3_attempt = Instant::now();
        loop {
            if let Some(store) = crate::telemetry_store::shared_store() {
                let config = parse_auto_refresh_config(
                    store.app_setting_get::<Value>(AUTO_REFRESH_SETTING_KEY),
                );
                let model_ready = llm::memory_extraction_provider().is_ok();
                if !config.enabled || !model_ready || !try_begin_layer_refresh() {
                    tokio::time::sleep(REFRESH_TICK).await;
                    continue;
                }
                let l2_interval = chrono::Duration::days(config.l2_days as i64);
                let l3_interval = chrono::Duration::days(config.l3_days as i64);
                let now = Instant::now();
                if now >= next_l2_attempt {
                    match refresh_l2_if_due(&store, l2_interval).await {
                        Ok(Some(document)) => {
                            scheduler_log(
                                "stored",
                                format!("后台自动重算工作记忆：{}（{} 条来源）", document.created_at, document.source_count),
                            );
                            let _ = app.emit("memory-layers-updated", ());
                        }
                        Ok(None) => {}
                        Err(error) => {
                            next_l2_attempt = Instant::now() + REFRESH_RETRY_BACKOFF;
                            scheduler_log("failed", format!("后台自动重算工作记忆失败：{error}"));
                        }
                    }
                }
                let now = Instant::now();
                if now >= next_l3_attempt {
                    match refresh_l3_if_due(&store, l3_interval).await {
                        Ok(true) => {
                            scheduler_log("stored", "后台自动重算长期 Profile：已重建草案并自动发布".into());
                            let _ = app.emit("memory-layers-updated", ());
                        }
                        Ok(false) => {}
                        Err(error) => {
                            next_l3_attempt = Instant::now() + REFRESH_RETRY_BACKOFF;
                            scheduler_log("failed", format!("后台自动重算长期 Profile 失败：{error}"));
                        }
                    }
                }
                end_layer_refresh();
            }
            tokio::time::sleep(REFRESH_TICK).await;
        }
    });
}

/// L2 到期则重算。`Ok(None)` = 未到期或没有新证据（正常跳过，不算失败）。
pub(super) async fn refresh_l2_if_due(
    store: &crate::telemetry_store::TelemetryStore,
    min_interval: chrono::Duration,
) -> Result<Option<crate::telemetry_store::MemoryLayerDocument>, String> {
    let evidence = store.recent_l1_memories(30, 500)?;
    if evidence.is_empty()
        && store.user_defined_l1_memories_for_scope("l2")?.is_empty()
    {
        return Ok(None);
    }
    let current = store.active_memory_layer_document("l2")?;
    let doc_time = current.as_ref().and_then(|doc| parse_doc_time(&doc.created_at));
    // 仅有新 L1 证据落在当前文档之后才值得重算；否则模型会原样复述旧文档。
    let has_newer = evidence
        .iter()
        .filter_map(|item| parse_doc_time(&item.created_at))
        .any(|created| doc_time.is_none_or(|doc_time| created > doc_time));
    if l2_refresh_due(doc_time, chrono::Utc::now(), has_newer, min_interval) {
        consolidate_l2(store, 30)
            .await
            .map(|result| Some(result.document))
    } else {
        Ok(None)
    }
}

/// L3 到期则重建草案并自动发布。`Ok(false)` = 未到期。
pub(super) async fn refresh_l3_if_due(
    store: &crate::telemetry_store::TelemetryStore,
    min_interval: chrono::Duration,
) -> Result<bool, String> {
    let Some(l2) = store.active_memory_layer_document("l2")? else {
        return Ok(false);
    };
    let Some(l2_time) = parse_doc_time(&l2.created_at) else {
        return Ok(false);
    };
    let l3 = store.active_memory_layer_document("l3")?;
    let l3_time = l3
        .as_ref()
        .and_then(|doc| {
            doc.published_at
                .as_deref()
                .and_then(parse_doc_time)
                .or_else(|| parse_doc_time(&doc.created_at))
        });
    if !l3_refresh_due(Some(l2_time), l3_time, chrono::Utc::now(), min_interval) {
        return Ok(false);
    }
    let draft = draft_l3(store).await?;
    // 自动发布：注入读的是发布版。草案生成本身以已发布 Profile 为基线，
    // 手工编辑过的条目会被生成提示词默认保留。
    store.publish_memory_layer_document(&draft.document.id, None)?;
    Ok(true)
}
