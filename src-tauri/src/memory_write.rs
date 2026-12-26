//! Shared local MCP memory write/forget engine used by:
//! - stdio MCP server (`memory_mcp.rs`)
//! - local HTTP bridge (`agent_http.rs`)
//! - desktop Tauri commands (policy, review inbox, undo, restore)

use std::collections::HashSet;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tauri::Emitter;

use crate::telemetry_store::mcp_write::McpWriteQueueItem;
use crate::telemetry_store::{
    is_plaza_memory_id, normalize_l1_memory_type, user_defined_memory_scope, MemoryDomain,
    TelemetryStore, PLAZA_DOMAIN_ID,
};
use crate::thinking::strip_thinking_blocks;

const MAX_CONTENT_CHARS: usize = 2_000;
const MAX_REASON_CHARS: usize = 500;
const RATE_LIMIT_PER_MIN: i64 = 15;
const RATE_LIMIT_PER_DAY: i64 = 200;
const SIMILAR_THRESHOLD: f64 = 0.45;

pub(crate) fn sanitize_client_tag(client_name: &str) -> String {
    let cleaned: String = client_name
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .take(40)
        .collect();
    if cleaned.is_empty() {
        "external".to_string()
    } else {
        cleaned.to_ascii_lowercase()
    }
}

pub(crate) fn normalize_scope(raw: Option<&str>) -> Result<&'static str, String> {
    match raw.unwrap_or("l1").trim().to_ascii_lowercase().as_str() {
        "" | "l1" => Ok("l1"),
        "l2" => Ok("l2"),
        "l3" => Ok("l3"),
        other => Err(format!(
            "无效的 scope：{other}（可选：l1 按需事实记忆 / l2 近期工作记忆 / l3 常驻规则与偏好）"
        )),
    }
}

pub(crate) fn default_scope_for_type(memory_type: &str) -> &'static str {
    match memory_type {
        "constraint" | "preference_candidate" => "l3",
        _ => "l1",
    }
}

pub(crate) fn default_pinned_for_type(memory_type: &str) -> bool {
    matches!(memory_type, "constraint" | "preference_candidate")
}

pub(crate) fn normalize_write_type(raw: Option<&str>) -> Result<&'static str, String> {
    let value = raw.unwrap_or("fact").trim();
    if value.is_empty() {
        return Ok("fact");
    }
    let normalized = normalize_l1_memory_type(value);
    if normalized == "summary" {
        return Err(
            "不支持写入 summary 类型，请选择 fact / preference / constraint / decision / open_item"
                .into(),
        );
    }
    Ok(normalized)
}

pub(crate) fn parse_event_time(raw: Option<&str>) -> Result<Option<String>, String> {
    let Some(text) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if text.len() == 10 && text.as_bytes()[4] == b'-' && text.as_bytes()[7] == b'-' {
        chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d")
            .map_err(|_| format!("event_time 日期格式无效：{text}（请使用 YYYY-MM-DD 或 RFC3339）"))?;
        return Ok(Some(format!("{text}T00:00:00Z")));
    }
    let dt = chrono::DateTime::parse_from_rfc3339(text)
        .map_err(|_| format!("event_time 时间格式无效：{text}（请使用 YYYY-MM-DD 或 RFC3339）"))?;
    Ok(Some(dt.with_timezone(&chrono::Utc).to_rfc3339()))
}

fn has_prefix_run(text: &str, prefix: &str, min_len: usize, valid: impl Fn(char) -> bool) -> bool {
    let mut start = 0;
    while let Some(pos) = text[start..].find(prefix) {
        let rest = &text[start + pos + prefix.len()..];
        let count = rest.chars().take_while(|&c| valid(c)).count();
        if count >= min_len {
            return true;
        }
        start += pos + prefix.len();
    }
    false
}

/// Hard-reject plaintext credentials/keys so Agents never persist secrets into
/// shared memory or cloud vaults.
pub(crate) fn detect_secret_pattern(content: &str) -> Option<&'static str> {
    if content.contains("-----BEGIN ") && content.contains("PRIVATE KEY-----") {
        return Some("私钥块");
    }
    if has_prefix_run(content, "sk-ant-", 20, |c| {
        c.is_ascii_alphanumeric() || c == '_' || c == '-'
    }) || has_prefix_run(content, "sk-", 20, |c| {
        c.is_ascii_alphanumeric() || c == '_' || c == '-'
    }) {
        return Some("API Key (sk-*)");
    }
    for prefix in ["ghp_", "gho_", "github_pat_"] {
        if has_prefix_run(content, prefix, 20, |c| c.is_ascii_alphanumeric() || c == '_') {
            return Some("GitHub Token");
        }
    }
    if has_prefix_run(content, "AKIA", 16, |c| {
        c.is_ascii_uppercase() || c.is_ascii_digit()
    }) {
        return Some("AWS Access Key");
    }
    for prefix in ["xoxb-", "xoxp-", "xoxa-", "xoxr-", "xoxs-"] {
        if has_prefix_run(content, prefix, 15, |c| c.is_ascii_alphanumeric() || c == '-') {
            return Some("Slack Token");
        }
    }
    if has_prefix_run(content, "AIza", 30, |c| {
        c.is_ascii_alphanumeric() || c == '_' || c == '-'
    }) {
        return Some("Google API Key");
    }
    if has_prefix_run(content, "vault-", 32, |c| c.is_ascii_hexdigit()) {
        return Some("Vault PAT");
    }
    let lower = content.to_ascii_lowercase();
    if has_prefix_run(&lower, "bearer ", 24, |c| !c.is_whitespace()) {
        return Some("Bearer Token");
    }
    None
}

pub(crate) fn normalize_for_dedup(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_end_matches(['。', '.', '!', '！', '?', '？', ';', '；'])
        .to_lowercase()
}

fn similarity_grams(text: &str) -> HashSet<String> {
    let norm = normalize_for_dedup(text);
    let mut grams = HashSet::new();
    for word in norm.split_whitespace() {
        let chars: Vec<char> = word.chars().collect();
        if chars.len() >= 2 && word.is_ascii() {
            grams.insert(word.to_string());
        } else {
            for w in chars.windows(2) {
                grams.insert(w.iter().collect());
            }
            if chars.len() == 1 {
                grams.insert(chars[0].to_string());
            }
        }
    }
    grams
}

fn jaccard_similarity(a: &HashSet<String>, b: &HashSet<String>) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let inter = a.intersection(b).count() as f64;
    let union = a.union(b).count() as f64;
    if union == 0.0 {
        0.0
    } else {
        inter / union
    }
}

fn resolve_domains(
    requested: Option<&Value>,
    content: &str,
    catalog: &[MemoryDomain],
) -> Result<Vec<String>, String> {
    if let Some(val) = requested {
        let Some(arr) = val.as_array() else {
            return Err("domains 必须是字符串数组".into());
        };
        if arr.len() > 2 {
            return Err("domains 最多指定 2 个领域 ID".into());
        }
        let mut out = Vec::new();
        for entry in arr {
            let Some(id) = entry.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                return Err("domains 中不能包含空值".into());
            };
            if id == PLAZA_DOMAIN_ID {
                return Err("不允许将 MCP 记忆标记为 square_acquisition 来源".into());
            }
            if !catalog.iter().any(|d| d.id == id && d.enabled) {
                return Err(format!("无效或已禁用的领域 ID：{id}（请先调用 list_memory_domains）"));
            }
            if !out.iter().any(|existing| existing == id) {
                out.push(id.to_string());
            }
        }
        return Ok(out);
    }

    // Fast deterministic domain auto-matching by name/alias (max 2, zero LLM cost).
    let lower = content.to_lowercase();
    let mut hits: Vec<(usize, String)> = Vec::new();
    for domain in catalog {
        if !domain.enabled
            || matches!(
                domain.id.as_str(),
                "general" | "unclassified" | PLAZA_DOMAIN_ID
            )
        {
            continue;
        }
        let mut score = 0usize;
        let name_lower = domain.name.trim().to_lowercase();
        if name_lower.chars().count() >= 2 && lower.contains(&name_lower) {
            score += 2;
        }
        for alias in &domain.aliases {
            let al = alias.trim().to_lowercase();
            if al.chars().count() >= 2 && lower.contains(&al) {
                score += 1;
            }
        }
        if score > 0 {
            hits.push((score, domain.id.clone()));
        }
    }
    hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    Ok(hits.into_iter().take(2).map(|(_, id)| id).collect())
}

fn check_rate_limit(store: &TelemetryStore) -> Result<(), String> {
    let (per_min, per_day) = store.mcp_recent_write_counts()?;
    if per_min >= RATE_LIMIT_PER_MIN {
        return Err(format!(
            "写入过于频繁（最近 1 分钟已执行 {per_min} 次，上限 {RATE_LIMIT_PER_MIN}），请稍后再试"
        ));
    }
    if per_day >= RATE_LIMIT_PER_DAY {
        return Err(format!(
            "今日 MCP 写入次数已达上限（{per_day}/{RATE_LIMIT_PER_DAY}）"
        ));
    }
    Ok(())
}

fn find_similar_existing(
    store: &TelemetryStore,
    content: &str,
    exclude_id: Option<&str>,
) -> Vec<Value> {
    let target_norm = normalize_for_dedup(content);
    let target_grams = similarity_grams(content);
    let Ok(items) = store.user_defined_l1_memories() else {
        return Vec::new();
    };
    let mut scored: Vec<(f64, Value)> = Vec::new();
    for item in items {
        if is_plaza_memory_id(&item.id) {
            continue;
        }
        if exclude_id.is_some_and(|ex| ex == item.id) {
            continue;
        }
        if normalize_for_dedup(&item.memory) == target_norm {
            continue;
        }
        let sim = jaccard_similarity(&target_grams, &similarity_grams(&item.memory));
        if sim >= SIMILAR_THRESHOLD {
            scored.push((
                sim,
                json!({
                    "id": item.id,
                    "scope": user_defined_memory_scope(&item.id),
                    "content": item.memory,
                    "similarity": (sim * 100.0).round() / 100.0,
                }),
            ));
        }
    }
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    scored.into_iter().take(3).map(|(_, v)| v).collect()
}

fn generate_mcp_memory_id(scope: &str, now: &str) -> String {
    let nonce = uuid::Uuid::new_v4();
    let digest = Sha256::digest(format!("mcp-write:{scope}:{now}:{nonce}").as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    format!("local-user-{scope}:{}", &hex[..24])
}

fn maybe_refresh_semantic_index(store: &TelemetryStore) {
    if tokio::runtime::Handle::try_current().is_ok() {
        let _ = crate::memory_backend::queue_refined_l1_index(store.clone());
    }
}

pub(crate) fn save_memory_with_store(
    store: &TelemetryStore,
    arguments: &Value,
    client_name: &str,
    bypass_policy: bool,
) -> Result<Value, String> {
    let policy = if bypass_policy {
        "direct".to_string()
    } else {
        store.mcp_memory_write_policy()
    };
    if policy == "disabled" {
        return Err("用户已在 HiveDock 中关闭 MCP 写入记忆功能".into());
    }
    if !bypass_policy {
        check_rate_limit(store)?;
    }

    let raw_content = arguments
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or("");
    let cleaned = strip_thinking_blocks(raw_content);
    let content = cleaned.trim();
    if content.is_empty() {
        return Err("content 不能为空".into());
    }
    let char_count = content.chars().count();
    if char_count > MAX_CONTENT_CHARS {
        return Err(format!(
            "content 超过长度上限（{char_count} / {MAX_CONTENT_CHARS} 字符），请提炼为简洁、自包含的陈述"
        ));
    }
    if let Some(secret_kind) = detect_secret_pattern(content) {
        return Err(format!(
            "检测到疑似明文凭据（{secret_kind}），已拒绝写入共享记忆。请改为记录凭据所在位置或环境变量名称"
        ));
    }

    let memory_type = normalize_write_type(arguments.get("memory_type").and_then(Value::as_str))?;
    let explicit_scope = arguments
        .get("scope")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let scope = match explicit_scope {
        Some(raw) => normalize_scope(Some(raw))?,
        None => default_scope_for_type(memory_type),
    };
    let parsed_event_time = parse_event_time(arguments.get("event_time").and_then(Value::as_str))?;
    let pinned_opt = arguments.get("pinned").and_then(Value::as_bool);
    let effective_pinned = pinned_opt.unwrap_or_else(|| default_pinned_for_type(memory_type));
    let replaces_id = arguments
        .get("replaces_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let catalog = store.memory_domains()?;
    let explicit_domains = arguments.get("domains").is_some();
    let domain_source = if explicit_domains { "manual" } else { "auto" };
    let domains = resolve_domains(arguments.get("domains"), content, &catalog)?;

    if let Some(target_id) = replaces_id {
        if is_plaza_memory_id(target_id) {
            return Err("广场获取的记忆不支持通过 MCP 覆盖修改".into());
        }
        let Some((existing, _, _)) = store.find_l1_memory_by_id(target_id)? else {
            return Err("未找到 replaces_id 对应的记忆，请先调用 recall_memory 确认 ID".into());
        };
        if !existing.user_defined {
            return Err("replaces_id 仅允许更新用户/MCP 自定义记忆，不能覆盖自动提取账本".into());
        }
    }

    let now = chrono::Utc::now().to_rfc3339();
    let event_time = parsed_event_time.clone().unwrap_or_else(|| now.clone());

    if policy == "review" {
        let request_id = format!("mcpq:{}", uuid::Uuid::new_v4());
        let effective_scope = replaces_id
            .map(user_defined_memory_scope)
            .unwrap_or(scope)
            .to_string();
        store.enqueue_mcp_write(&McpWriteQueueItem {
            id: request_id.clone(),
            action: "save".to_string(),
            status: "pending".to_string(),
            client_name: client_name.to_string(),
            target_memory_id: replaces_id.map(str::to_string),
            scope: effective_scope.clone(),
            memory_type: memory_type.to_string(),
            content: content.to_string(),
            domains: domains.clone(),
            pinned: effective_pinned,
            event_time: Some(event_time.clone()),
            reason: None,
            created_at: now,
            resolved_at: None,
        })?;
        return Ok(json!({
            "status": "pending_review",
            "request_id": request_id,
            "scope": effective_scope,
            "memory_type": memory_type,
            "content": content,
            "domains": domains,
            "pinned": effective_pinned,
            "event_time": event_time,
            "replaces_id": replaces_id,
        }));
    }

    if let Some(target_id) = replaces_id {
        let updated = store.update_mcp_user_memory(
            target_id,
            content,
            memory_type,
            parsed_event_time.as_deref(),
            explicit_domains.then_some(domains.as_slice()),
            pinned_opt,
        )?;
        let (_, final_domains, final_pinned) = store
            .find_l1_memory_by_id(target_id)?
            .unwrap_or_else(|| {
                (
                    crate::telemetry_store::LocalMemorySnapshot {
                        id: updated.id.clone(),
                        source_event_key: String::new(),
                        ordinal: 0,
                        memory: updated.memory.clone(),
                        memory_type: updated.memory_type.clone(),
                        durability: updated.durability.clone(),
                        source: String::new(),
                        session_id: String::new(),
                        user_defined: true,
                        event_time: updated.event_time.clone(),
                        created_at: String::new(),
                        updated_at: updated.last_update_at.clone(),
                    },
                    domains.clone(),
                    pinned_opt.unwrap_or(false),
                )
            });
        maybe_refresh_semantic_index(store);
        return Ok(json!({
            "status": "updated",
            "id": updated.id,
            "replaced_id": target_id,
            "scope": user_defined_memory_scope(&updated.id),
            "memory_type": updated.memory_type,
            "content": updated.memory,
            "domains": final_domains,
            "pinned": final_pinned,
            "event_time": updated.event_time,
            "similar_existing": [],
        }));
    }

    // Exact normalized deduplication within the same scope.
    let norm_content = normalize_for_dedup(content);
    let existing_same = store
        .user_defined_l1_memories()?
        .into_iter()
        .find(|item| {
            !is_plaza_memory_id(&item.id)
                && user_defined_memory_scope(&item.id) == scope
                && normalize_for_dedup(&item.memory) == norm_content
        });
    if let Some(existing) = existing_same {
        store.touch_mcp_user_memory(&existing.id, pinned_opt.filter(|&p| p))?;
        let (_, existing_domains, existing_pinned) = store
            .find_l1_memory_by_id(&existing.id)?
            .map(|(_, d, p)| ((), d, p))
            .unwrap_or(((), domains, pinned_opt.unwrap_or(false)));
        return Ok(json!({
            "status": "deduplicated",
            "id": existing.id,
            "scope": scope,
            "memory_type": existing.memory_type,
            "content": existing.memory,
            "domains": existing_domains,
            "pinned": existing_pinned,
            "event_time": existing.event_time,
            "similar_existing": [],
        }));
    }

    let similar_existing = find_similar_existing(store, content, None);
    let id = generate_mcp_memory_id(scope, &now);
    let source = format!("mcp:{}", sanitize_client_tag(client_name));
    let pinned = effective_pinned;
    let saved = store.insert_mcp_user_memory(
        &id,
        content,
        memory_type,
        scope,
        &source,
        &event_time,
        &domains,
        domain_source,
        pinned,
    )?;
    let mut final_domains = domains;
    if !explicit_domains {
        if let Ok(Some((snapshot, _, _))) = store.find_l1_memory_by_id(&saved.id) {
            crate::memory_domain::spawn_best_effort_domain_classify(store.clone(), snapshot);
            if let Ok(Some((_, refreshed_domains, _))) = store.find_l1_memory_by_id(&saved.id) {
                final_domains = refreshed_domains;
            }
        }
    }
    maybe_refresh_semantic_index(store);

    Ok(json!({
        "status": "created",
        "id": saved.id,
        "scope": scope,
        "memory_type": saved.memory_type,
        "content": saved.memory,
        "domains": final_domains,
        "domain_source": domain_source,
        "pinned": pinned,
        "event_time": saved.event_time,
        "similar_existing": similar_existing,
    }))
}

pub(crate) fn forget_memory_with_store(
    store: &TelemetryStore,
    arguments: &Value,
    client_name: &str,
    bypass_policy: bool,
) -> Result<Value, String> {
    let policy = if bypass_policy {
        "direct".to_string()
    } else {
        store.mcp_memory_write_policy()
    };
    if policy == "disabled" {
        return Err("用户已在 HiveDock 中关闭 MCP 写入/遗忘记忆功能".into());
    }
    if !bypass_policy {
        check_rate_limit(store)?;
    }

    let memory_id = arguments
        .get("memory_id")
        .or_else(|| arguments.get("id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "memory_id 不能为空".to_string())?;
    if memory_id.len() > 512 || memory_id.contains('*') || memory_id.contains('%') {
        return Err("memory_id 格式无效（不支持通配符批量删除）".into());
    }
    if is_plaza_memory_id(memory_id) {
        return Err("广场获取的记忆请在蜂巢广场中整卡卸载，不支持单条遗忘".into());
    }
    let reason = arguments
        .get("reason")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(MAX_REASON_CHARS).collect::<String>());

    let Some((existing, domains, pinned)) = store.find_l1_memory_by_id(memory_id)? else {
        return Err("未找到该记忆 ID，请先通过 recall_memory 确认".into());
    };
    let scope = if existing.user_defined {
        user_defined_memory_scope(memory_id).to_string()
    } else {
        "l1".to_string()
    };

    if policy == "review" {
        let request_id = format!("mcpq:{}", uuid::Uuid::new_v4());
        store.enqueue_mcp_write(&McpWriteQueueItem {
            id: request_id.clone(),
            action: "forget".to_string(),
            status: "pending".to_string(),
            client_name: client_name.to_string(),
            target_memory_id: Some(memory_id.to_string()),
            scope: scope.clone(),
            memory_type: existing.memory_type.clone(),
            content: existing.memory.clone(),
            domains,
            pinned,
            event_time: existing.event_time.clone(),
            reason: reason.clone(),
            created_at: chrono::Utc::now().to_rfc3339(),
            resolved_at: None,
        })?;
        return Ok(json!({
            "status": "pending_review",
            "request_id": request_id,
            "id": memory_id,
            "scope": scope,
            "target_content": existing.memory,
            "reason": reason,
        }));
    }

    store.delete_local_l1_memory(memory_id)?;
    maybe_refresh_semantic_index(store);

    Ok(json!({
        "status": "forgotten",
        "id": memory_id,
        "scope": scope,
        "memory_type": existing.memory_type,
        "deleted_content": existing.memory,
        "event_time": existing.event_time,
        "domains": domains,
        "pinned": pinned,
        "reason": reason,
    }))
}

#[tauri::command]
pub fn mcp_memory_write_policy_get(
    telemetry: tauri::State<'_, TelemetryStore>,
) -> String {
    telemetry.mcp_memory_write_policy()
}

#[tauri::command]
pub fn mcp_memory_write_policy_set(
    telemetry: tauri::State<'_, TelemetryStore>,
    policy: String,
) -> Result<String, String> {
    telemetry.set_mcp_memory_write_policy(&policy)
}

#[tauri::command]
pub async fn mcp_memory_write_queue_list(
    telemetry: tauri::State<'_, TelemetryStore>,
    status: Option<String>,
) -> Result<Vec<McpWriteQueueItem>, String> {
    let store = telemetry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || store.list_mcp_write_queue(status.as_deref()))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn mcp_memory_write_queue_resolve(
    app: tauri::AppHandle,
    telemetry: tauri::State<'_, TelemetryStore>,
    id: String,
    approve: bool,
) -> Result<Value, String> {
    let store = telemetry.inner().clone();
    let result = tauri::async_runtime::spawn_blocking(move || -> Result<Value, String> {
        let Some(item) = store.get_mcp_write_queue_item(&id)? else {
            return Err("未找到对应的待确认写入请求".into());
        };
        if item.status != "pending" {
            return Err("该请求已处理，不能重复操作".into());
        }
        if !approve {
            store.mark_mcp_write_queue_resolved(&id, "rejected")?;
            return Ok(json!({ "status": "rejected", "request_id": id }));
        }
        let outcome = if item.action == "forget" {
            let args = json!({
                "memory_id": item.target_memory_id,
                "reason": item.reason,
            });
            forget_memory_with_store(&store, &args, &item.client_name, true)?
        } else {
            let mut args = json!({
                "content": item.content,
                "memory_type": item.memory_type,
                "scope": item.scope,
                "pinned": item.pinned,
            });
            if !item.domains.is_empty() {
                args["domains"] = json!(item.domains);
            }
            if let Some(et) = item.event_time {
                args["event_time"] = json!(et);
            }
            if let Some(rep) = item.target_memory_id {
                args["replaces_id"] = json!(rep);
            }
            save_memory_with_store(&store, &args, &item.client_name, true)?
        };
        store.mark_mcp_write_queue_resolved(&id, "approved")?;
        Ok(outcome)
    })
    .await
    .map_err(|e| e.to_string())??;
    let _ = app.emit("memory-vault-updated", ());
    let _ = app.emit("telemetry-updated", ());
    Ok(result)
}

#[tauri::command]
pub async fn mcp_memory_undo_write(
    app: tauri::AppHandle,
    telemetry: tauri::State<'_, TelemetryStore>,
    memory_id: String,
) -> Result<(), String> {
    let store = telemetry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let Some((existing, _, _)) = store.find_l1_memory_by_id(&memory_id)? else {
            return Err("该记忆已不存在或已被删除".into());
        };
        if !existing.user_defined {
            return Err("仅支持撤回自定义/MCP 写入记忆".into());
        }
        store.delete_local_l1_memory(&memory_id)
    })
    .await
    .map_err(|e| e.to_string())??;
    let _ = app.emit("memory-vault-updated", ());
    Ok(())
}

#[tauri::command]
pub async fn mcp_memory_restore_forgotten(
    app: tauri::AppHandle,
    telemetry: tauri::State<'_, TelemetryStore>,
    content: String,
    memory_type: Option<String>,
    scope: Option<String>,
    event_time: Option<String>,
    domains: Option<Vec<String>>,
    pinned: Option<bool>,
) -> Result<Value, String> {
    let store = telemetry.inner().clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let mut args = json!({
            "content": content,
            "memory_type": memory_type.unwrap_or_else(|| "fact".into()),
            "scope": scope.unwrap_or_else(|| "l1".into()),
            "pinned": pinned.unwrap_or(false),
        });
        if let Some(et) = event_time {
            args["event_time"] = json!(et);
        }
        if let Some(doms) = domains {
            if !doms.is_empty() {
                args["domains"] = json!(doms);
            }
        }
        save_memory_with_store(&store, &args, "restore", true)
    })
    .await
    .map_err(|e| e.to_string())??;
    let _ = app.emit("memory-vault-updated", ());
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_detector_blocks_common_credentials_and_allows_normal_memories() {
        assert!(detect_secret_pattern("sk-1234567890abcdefghijklmnop").is_some());
        assert!(detect_secret_pattern("ghp_1234567890abcdefghijklmnop").is_some());
        assert!(detect_secret_pattern("AKIAIOSFODNN7EXAMPLE").is_some());
        assert!(detect_secret_pattern("-----BEGIN RSA PRIVATE KEY-----\nabc").is_some());
        assert!(detect_secret_pattern("Authorization: Bearer eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9").is_some());
        assert!(detect_secret_pattern("API Key 存放在 ~/.config/hivedock.env 的 OPENAI_API_KEY 中").is_none());
        assert!(detect_secret_pattern("用户偏好 Rust 代码默认开启 clippy 严格检查").is_none());
    }

    #[test]
    fn save_dedup_update_review_and_forget_lifecycle() {
        let store = TelemetryStore::in_memory();

        // 1. Create l1 fact memory with pinned + event_time.
        let r1 = save_memory_with_store(
            &store,
            &json!({
                "content": "测试服务器内网地址是 10.0.1.5。",
                "memory_type": "fact",
                "scope": "l1",
                "pinned": true,
                "event_time": "2026-12-20"
            }),
            "Claude Code",
            false,
        )
        .unwrap();
        assert_eq!(r1["status"], "created");
        let id = r1["id"].as_str().unwrap().to_string();
        assert!(id.starts_with("local-user-l1:"));
        assert_eq!(r1["pinned"], true);
        assert_eq!(r1["event_time"], "2026-12-20T00:00:00Z");
        // l1 custom memory must NOT appear in l3 prompt injection scope.
        assert!(store.user_defined_l1_memories_for_scope("l3").unwrap().is_empty());

        // 2. Duplicate normalized content deduplicates instead of creating a second row.
        let r2 = save_memory_with_store(
            &store,
            &json!({ "content": "测试服务器内网地址是 10.0.1.5", "scope": "l1" }),
            "Claude Code",
            false,
        )
        .unwrap();
        assert_eq!(r2["status"], "deduplicated");
        assert_eq!(r2["id"], id);

        // 3. replaces_id updates the existing memory in place.
        let r3 = save_memory_with_store(
            &store,
            &json!({
                "content": "测试服务器内网地址已改为 10.0.1.9",
                "replaces_id": id
            }),
            "Claude Code",
            false,
        )
        .unwrap();
        assert_eq!(r3["status"], "updated");
        assert_eq!(r3["id"], id);
        assert_eq!(r3["content"], "测试服务器内网地址已改为 10.0.1.9");

        // 4. Review policy queues instead of writing directly.
        store.set_mcp_memory_write_policy("review").unwrap();
        let queued = save_memory_with_store(
            &store,
            &json!({ "content": "默认用中文回复所有说明", "scope": "l3", "memory_type": "preference" }),
            "Antigravity",
            false,
        )
        .unwrap();
        assert_eq!(queued["status"], "pending_review");
        assert_eq!(store.list_mcp_write_queue(Some("pending")).unwrap().len(), 1);
        assert!(store.user_defined_l1_memories_for_scope("l3").unwrap().is_empty());

        // 5. Secret rejection works even in review mode.
        let secret_err = save_memory_with_store(
            &store,
            &json!({ "content": "密钥是 sk-1234567890abcdefghijklmnop" }),
            "Antigravity",
            false,
        );
        assert!(secret_err.is_err());

        // 6. forget_memory in direct mode deletes user memory and returns snapshot.
        store.set_mcp_memory_write_policy("direct").unwrap();
        let forgot = forget_memory_with_store(
            &store,
            &json!({ "memory_id": id, "reason": "用户不再使用该服务器" }),
            "Claude Code",
            false,
        )
        .unwrap();
        assert_eq!(forgot["status"], "forgotten");
        assert_eq!(forgot["deleted_content"], "测试服务器内网地址已改为 10.0.1.9");
        assert!(store.find_l1_memory_by_id(&id).unwrap().is_none());

        // 7. Disabled policy blocks both save and forget.
        store.set_mcp_memory_write_policy("disabled").unwrap();
        assert!(save_memory_with_store(&store, &json!({ "content": "不应写入" }), "Test", false).is_err());
    }

    #[test]
    fn constraint_and_preference_default_to_l3_pinned_and_track_domain_source() {
        let store = TelemetryStore::in_memory();
        let c = save_memory_with_store(
            &store,
            &json!({
                "content": "工作项目禁止直接推送 main 分支",
                "memory_type": "constraint"
            }),
            "Codex CLI",
            false,
        )
        .unwrap();
        assert_eq!(c["status"], "created");
        assert_eq!(c["scope"], "l3");
        assert_eq!(c["pinned"], true);
        assert_eq!(c["domain_source"], "auto");
        assert!(c["id"].as_str().unwrap().starts_with("local-user-l3:"));

        let p = save_memory_with_store(
            &store,
            &json!({
                "content": "默认用简体中文回复",
                "memory_type": "preference"
            }),
            "Codex CLI",
            false,
        )
        .unwrap();
        assert_eq!(p["scope"], "l3");
        assert_eq!(p["pinned"], true);

        // Explicit scope/pinned overrides win.
        let override_c = save_memory_with_store(
            &store,
            &json!({
                "content": "临时项目规则仅在需要时召回",
                "memory_type": "constraint",
                "scope": "l1",
                "pinned": false,
                "domains": ["work"]
            }),
            "Codex CLI",
            false,
        )
        .unwrap();
        assert_eq!(override_c["scope"], "l1");
        assert_eq!(override_c["pinned"], false);
        assert_eq!(override_c["domain_source"], "manual");
        let manual_ids = store.memory_ids_with_manual_domains().unwrap();
        assert!(manual_ids.contains(override_c["id"].as_str().unwrap()));
        assert!(!manual_ids.contains(c["id"].as_str().unwrap()));
    }
}
