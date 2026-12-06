//! DeepSeek Harness 的 MCP 调用观测插件（cordis）。
//!
//! 【遗留模块】新安装一律走统一桥接插件 `dsh-agent-manager-bridge`
//! （见 `dsh_bridge.rs`）；本模块仅保留两用途：安装/卸载供迁移清理旧条目，
//! `parse_observation`/`record_observation` 继续服务 HTTP 端点
//! （bridge 插件上报的 payload 与旧插件完全同构）。
//!
//! DSH 没有外部进程式 Hook，但 cordis 插件可以监听 `session/event`：每条
//! `tool/call` 与 `tool/result` 都会经过事件总线（与 AcpBridge、工具恢复等
//! 内置插件使用同一条通道）。本模块把观测插件分发到 desktop profile：
//!
//! - 插件文件：`<dshHome>/profiles/desktop/plugins/agent-manager-mcp-observe.mjs`
//! - patch 条目：`- insert: [{id: agent-manager-mcp-observe, ...}]`
//!   （相对模块说明符按 profile 目录解析，无需 pnpm/package.json 改动）
//!
//! 插件只上报调用边界（MCP 服务名、工具名、成功/失败），绝不上报工具参数
//! 或返回正文；数据经 HiveDock 本地 HTTP（`POST /mcp/observation?source=dsh`）
//! 写入 `mcp_call_observations`，origin 为 `dsh_plugin`。
//! `cordis.patch.yml` 被热重载，条目写入后运行中的 DSH 即时生效。

use std::path::PathBuf;

use serde_json::Value;
use sha2::{Digest, Sha256};

/// cordis patch 条目与插件文件共用的稳定 id。
pub(crate) const PLUGIN_ENTRY_ID: &str = "agent-manager-mcp-observe";
const PLUGIN_FILE_NAME: &str = "agent-manager-mcp-observe.mjs";

// ── 路径 ──────────────────────────────────────────────────────────────────────

pub(crate) fn plugin_path() -> Option<PathBuf> {
    crate::dsh_mcp::desktop_profile_dir().map(|dir| dir.join("plugins").join(PLUGIN_FILE_NAME))
}

// ── 遗留 patch 条目移除（卸载迁移用） ─────────────────────────────────────────

/// 删除含本插件 id 的顶层条目；其余内容逐字节保留。
fn rewrite_observation_items(text: &str) -> Result<String, String> {
    let lines: Vec<&str> = text.lines().collect();
    let items = crate::dsh_mcp::split_top_items(text);
    let mut removed: Vec<(usize, usize)> = Vec::new();
    for item in &items {
        let block = crate::dsh_mcp::item_block(text, item)?;
        if block.contains(PLUGIN_ENTRY_ID) {
            removed.push((item.start, item.end));
        }
    }
    let mut output: Vec<&str> = Vec::with_capacity(lines.len());
    for (index, line) in lines.iter().enumerate() {
        if removed.iter().any(|(start, end)| index >= *start && index < *end) {
            continue;
        }
        output.push(line);
    }
    Ok(output.join("\n"))
}

// ── 对外操作 ──────────────────────────────────────────────────────────────────

/// 卸载：移除 patch 条目与插件文件。
pub(crate) fn uninstall() -> Result<(), String> {
    let patch = crate::dsh_mcp::patch_path_or_error()?;
    if let Ok(text) = std::fs::read_to_string(&patch) {
        let updated = rewrite_observation_items(&text)?;
        crate::dsh_mcp::write_atomically(&patch, &updated)?;
    }
    if let Some(plugin) = plugin_path() {
        let _ = std::fs::remove_file(plugin);
    }
    Ok(())
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct DshObservationStatus {
    pub installed: bool,
    pub entry_id: String,
    pub plugin_path: Option<String>,
    pub events: Vec<String>,
}

pub(crate) fn observed_events() -> Vec<String> {
    vec!["tool/call".to_string(), "tool/result".to_string()]
}

/// (installed, events)：条目与插件文件都在位才算已安装。
pub(crate) fn status() -> DshObservationStatus {
    let entry_present = crate::dsh_mcp::patch_path()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .map(|text| {
            crate::dsh_mcp::split_top_items(&text)
                .iter()
                .filter_map(|item| crate::dsh_mcp::item_block(&text, item).ok())
                .any(|block| block.contains(PLUGIN_ENTRY_ID))
        })
        .unwrap_or(false);
    let plugin = plugin_path();
    let file_present = plugin.as_ref().is_some_and(|path| path.is_file());
    DshObservationStatus {
        installed: entry_present && file_present,
        entry_id: PLUGIN_ENTRY_ID.to_string(),
        plugin_path: plugin.map(|path| path.to_string_lossy().into_owned()),
        events: observed_events(),
    }
}

// ── 插件回传载荷 ──────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DshObservationPhase {
    Start,
    End,
}

#[derive(Debug, Clone)]
pub(crate) struct DshObservation {
    pub phase: DshObservationPhase,
    pub observation_key: String,
    pub session_id: String,
    pub occurred_at: String,
    pub server: String,
    pub tool: String,
    pub status: Option<&'static str>,
    pub category: Option<&'static str>,
    pub error_phase: Option<&'static str>,
    pub failure_kind: Option<&'static str>,
    pub error_code: Option<i64>,
    pub error_reason: Option<String>,
}

const ERROR_CATEGORIES: [&str; 6] = [
    "tool_error",
    "mcp_error",
    "protocol_error",
    "disconnect",
    "timeout",
    "unknown_error",
];
const ERROR_PHASES: [&str; 3] = ["request", "response", "transport"];
const FAILURE_KINDS: [&str; 5] = [
    "parse_error",
    "rpc_error",
    "tool_error",
    "transport_closed",
    "unknown",
];

/// Bound one control-character-free text field; empty or oversized input is a
/// malformed report, never a reason to drop the whole batch.
fn text_field(value: &Value, key: &str, max_chars: usize) -> Result<String, String> {
    let raw = value.get(key).and_then(Value::as_str).unwrap_or("");
    let cleaned: String = raw.chars().filter(|ch| !ch.is_control()).collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() || cleaned.chars().count() > max_chars {
        return Err(format!("invalid {key}"));
    }
    Ok(cleaned.to_string())
}

/// MCP server names are restricted to the same alphabet DSH accepts in
/// `serverName`, so the stored name cannot smuggle paths or quoting.
fn server_field(value: &Value) -> Result<String, String> {
    let raw = text_field(value, "server", 64)?;
    if !raw
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.'))
    {
        return Err("invalid server".into());
    }
    Ok(raw)
}

fn optional_choice(
    value: &Value,
    key: &str,
    allowed: &[&'static str],
) -> Result<Option<&'static str>, String> {
    match value.get(key).and_then(Value::as_str) {
        None => Ok(None),
        Some(raw) => allowed
            .iter()
            .copied()
            .find(|candidate| *candidate == raw)
            .map(Some)
            .ok_or_else(|| format!("invalid {key}")),
    }
}

pub(crate) fn parse_observation(body: &str) -> Result<DshObservation, String> {
    let value: Value =
        serde_json::from_str(body).map_err(|error| format!("invalid JSON: {error}"))?;
    let phase = match value.get("event").and_then(Value::as_str).unwrap_or("") {
        "call_start" => DshObservationPhase::Start,
        "call_end" => DshObservationPhase::End,
        _ => return Err("unsupported observation event".into()),
    };
    let session_id = text_field(&value, "session_id", 128)?;
    let call_id = text_field(&value, "call_id", 256)?;
    let server = server_field(&value)?;
    let tool = text_field(&value, "tool", 128)?;
    let occurred_at = match value.get("occurred_at").and_then(Value::as_str) {
        Some(raw) if !raw.trim().is_empty() => chrono::DateTime::parse_from_rfc3339(raw.trim())
            .map(|time| {
                time.with_timezone(&chrono::Utc)
                    .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
            })
            .map_err(|_| "invalid occurred_at".to_string())?,
        _ => chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
    };
    let mut status = None;
    let mut category = None;
    let mut error_phase = None;
    let mut failure_kind = None;
    let mut error_code = None;
    let mut error_reason = None;
    if phase == DshObservationPhase::End {
        status = Some(match value.get("status").and_then(Value::as_str) {
            Some("success") => "success",
            Some("failed") => "failed",
            _ => return Err("call_end requires status success|failed".into()),
        });
        category = optional_choice(&value, "error_category", &ERROR_CATEGORIES)?;
        error_phase = optional_choice(&value, "error_phase", &ERROR_PHASES)?;
        failure_kind = optional_choice(&value, "failure_kind", &FAILURE_KINDS)?;
        error_code = value.get("error_code").and_then(Value::as_i64);
        error_reason = value
            .get("error_reason")
            .and_then(Value::as_str)
            .map(|raw| {
                raw.chars()
                    .filter(|ch| !ch.is_control())
                    .take(160)
                    .collect::<String>()
            })
            .filter(|reason| !reason.trim().is_empty());
        if status == Some("failed") && category.is_none() {
            category = Some("tool_error");
            error_phase = error_phase.or(Some("response"));
            failure_kind = failure_kind.or(Some("tool_error"));
        }
        if status == Some("success") {
            category = None;
            error_phase = None;
            failure_kind = None;
            error_code = None;
            error_reason = None;
        }
    }
    Ok(DshObservation {
        phase,
        observation_key: observation_key(&session_id, &call_id),
        session_id,
        occurred_at,
        server,
        tool,
        status,
        category,
        error_phase,
        failure_kind,
        error_code,
        error_reason,
    })
}

/// Session and call ids are length-prefixed before hashing so a colon inside
/// either id cannot collide two different calls onto one observation key.
fn observation_key(session_id: &str, call_id: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(b"dsh:");
    digest.update(session_id.len().to_string().as_bytes());
    digest.update(b":");
    digest.update(session_id.as_bytes());
    digest.update(b":");
    digest.update(call_id.len().to_string().as_bytes());
    digest.update(b":");
    digest.update(call_id.as_bytes());
    format!("plugin:{}", hex_lower(&digest.finalize()))
}

fn hex_lower(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(output, "{byte:02x}");
    }
    output
}

/// Store one parsed report: starts insert a pending row, ends complete it (or
/// insert a completed row when the start report never arrived).
pub(crate) fn record_observation(
    store: &crate::telemetry_store::TelemetryStore,
    observation: &DshObservation,
) -> Result<(), String> {
    match observation.phase {
        DshObservationPhase::Start => store.record_dsh_plugin_call(
            &observation.observation_key,
            &observation.session_id,
            &observation.occurred_at,
            &observation.server,
            &observation.tool,
        ),
        DshObservationPhase::End => store.finish_dsh_plugin_call(
            &observation.observation_key,
            &observation.session_id,
            &observation.occurred_at,
            &observation.server,
            &observation.tool,
            observation.status.unwrap_or("success"),
            observation.category,
            observation.error_phase,
            observation.failure_kind,
            observation.error_code,
            observation.error_reason.as_deref(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn call_start_parses_without_result_fields() {
        let observation = parse_observation(
            r#"{"event":"call_start","session_id":"s1","call_id":"c1","server":"github","tool":"create_issue"}"#,
        )
        .expect("start report must parse");
        assert_eq!(observation.phase, DshObservationPhase::Start);
        assert_eq!(observation.server, "github");
        assert_eq!(observation.status, None);
        assert!(observation.observation_key.starts_with("plugin:"));
    }

    #[test]
    fn call_end_defaults_failure_metadata() {
        let observation = parse_observation(
            r#"{"event":"call_end","session_id":"s1","call_id":"c1","server":"github","tool":"create_issue","status":"failed"}"#,
        )
        .expect("end report must parse");
        assert_eq!(observation.status, Some("failed"));
        assert_eq!(observation.category, Some("tool_error"));
        assert_eq!(observation.failure_kind, Some("tool_error"));
    }

    #[test]
    fn success_clears_error_metadata() {
        let observation = parse_observation(
            r#"{"event":"call_end","session_id":"s1","call_id":"c1","server":"github","tool":"create_issue","status":"success","error_reason":"ignored"}"#,
        )
        .expect("end report must parse");
        assert_eq!(observation.category, None);
        assert_eq!(observation.error_reason, None);
    }

    #[test]
    fn server_identifier_rejects_path_characters() {
        assert!(parse_observation(
            r#"{"event":"call_start","session_id":"s1","call_id":"c1","server":"../etc","tool":"x"}"#
        )
        .is_err());
    }

    #[test]
    fn observation_key_is_stable_and_collision_resistant() {
        let first = observation_key("s1", "c1");
        assert_eq!(first, observation_key("s1", "c1"));
        assert_ne!(observation_key("a:b", "c"), first);
        assert_ne!(observation_key("a", "b:c"), first);
    }
}
