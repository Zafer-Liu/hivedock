//! 跨 Agent 的 MCP 服务器中央注册表（「MCP 库」）。
//!
//! 与 Skill 库不同，MCP 条目没有文件负载——配置本身就是数据，因此整个
//! 目录存放在 SQLite `app_setting`（键 `mcp_catalog`）。装备 = 把条目写入
//! 各 Agent 的 MCP 配置（文件型 JSON，或 codex/claude CLI 的用户级注册表），
//! 卸载 = 移除对应键。状态检查只读配置文件（毫秒级），不 spawn CLI；
//! 写 CLI 型 Agent 时走子进程（与 memory_mcp 的安装流程一致）。

use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use sha2::{Digest, Sha256};

use crate::mcp_probe_protocol::ProbeRuntime;
use crate::memory_mcp::agent_label;

const MCP_CATALOG_SETTING_KEY: &str = "mcp_catalog";
const MCP_MIGRATION_SETTING_KEY: &str = "mcp_catalog_legacy_migration_v1";
/// 共享记忆 MCP 的服务器名：导入时跳过，避免把开发期运行副本收编入库。
const MEMORY_SERVER_NAME: &str = "hivedock-memory";
/// 旧服务名：中央目录中的历史条目在加载时自动改名为新名称，导入/观测/卸载同步兼容。
const LEGACY_MEMORY_SERVER_NAMES: &[&str] = &["Vibe-Assistant-memory", "agent-manager-memory"];

fn is_legacy_memory_server_name(name: &str) -> bool {
    LEGACY_MEMORY_SERVER_NAMES.contains(&name)
}

fn is_memory_server_name(name: &str) -> bool {
    name == MEMORY_SERVER_NAME || is_legacy_memory_server_name(name)
}

#[derive(Serialize, Deserialize)]
struct CatalogMigration {
    completed: bool,
    report: Vec<String>,
}

// ── 数据模型 ──────────────────────────────────────────────────────────────────

/// MCP 库的一个条目。name 即各 Agent 配置里的服务器 id。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct McpCatalogEntry {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// "stdio" | "sse" | "http"；空串按 stdio 处理。
    #[serde(default)]
    pub transport: String,
    /// stdio 启动命令（如 npx / node / uvx）。
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// sse / http 远程地址。
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// 已装备的 Agent（MemoryMcpTarget id）。codex_cli/codex_desktop 共用
    /// 同一 codex 用户级注册表，装备时二者等价，这里保留用户勾选的原样。
    #[serde(default)]
    pub assigned_agents: Vec<String>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

/// 一个库条目在某个已装备 Agent 上的状态。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct McpAgentStatus {
    pub name: String,
    pub agent: String,
    /// "installed" | "missing" | "differs" | "unavailable"
    pub state: String,
    /// Only field names; never include credential values in status payloads.
    pub differing_fields: Vec<String>,
    pub error: Option<String>,
}

/// 「从 Agent 导入」发现的候选：来自某个 Agent 的现有配置。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct McpImportCandidate {
    pub agent: String,
    pub entry: McpCatalogEntry,
    pub already_in_catalog: bool,
    /// "new" | "matches" | "differs", relative to the central catalog.
    pub catalog_state: String,
    pub differing_fields: Vec<String>,
    pub variant: usize,
    pub variant_count: usize,
    pub peer_differing_fields: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct McpImportIssue {
    pub agent: String,
    pub name: Option<String>,
    pub message: String,
}

#[derive(Debug, Default, Serialize)]
pub struct McpImportScan {
    pub candidates: Vec<McpImportCandidate>,
    pub issues: Vec<McpImportIssue>,
}

#[derive(Debug, Clone, Serialize)]
pub struct McpComparisonSource {
    pub agent: String,
    pub entry: Option<McpCatalogEntry>,
    pub state: String,
    pub assigned: bool,
    pub observed: bool,
    pub error: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct McpConfigurationComparison {
    pub name: String,
    pub catalog: Option<McpCatalogEntry>,
    pub sources: Vec<McpComparisonSource>,
    pub revision: String,
    pub blocked_reason: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct McpArbitrationResult {
    pub entry: McpCatalogEntry,
    pub catalog_updated: bool,
    pub applied_agents: Vec<String>,
    pub errors: Vec<McpImportIssue>,
}

const MCP_TARGETS: [&str; 12] = [
    "claude_cli", "claude_desktop", "codex_cli", "codex_desktop",
    "qoder", "workbuddy", "minimax", "kimi", "zcode", "dsh",
    "gemini", "antigravity",
];

// ── 目标与 transport 能力 ─────────────────────────────────────────────────────

fn is_mcp_target(agent: &str) -> bool {
    matches!(
        agent,
        "codex_cli"
            | "claude_cli"
            | "codex_desktop"
            | "claude_desktop"
            | "qoder"
            | "workbuddy"
            | "minimax"
            | "kimi"
            | "zcode"
            | "dsh"
            | "gemini"
            | "antigravity"
    )
}

/// stdio 所有目标可用；sse/http 仅 Claude 系支持（其余 Agent 的 mcp.json
/// 远程 MCP 格式未文档化，v1 不冒险写入；zcode 同理，仅 stdio）。
/// DeepSeek Harness 例外：dsh-mcp-client 原生支持 Streamable HTTP
/// （registry 的 "http"），不支持 sse。
/// Gemini CLI 与 Antigravity 的远程形态（httpUrl / url）与中央目录的
/// {type,url} 形状不一致，v1 同 zcode 一样仅开放 stdio。
fn supports_transport(agent: &str, transport: &str) -> bool {
    match transport {
        "stdio" => is_mcp_target(agent),
        "sse" => matches!(agent, "claude_cli" | "claude_desktop"),
        "http" => matches!(agent, "claude_cli" | "claude_desktop" | "dsh"),
        _ => false,
    }
}

pub(crate) fn normalize_transport(transport: &str) -> &str {
    if transport.is_empty() {
        "stdio"
    } else {
        transport
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

// ── 目录存取（SQLite app_setting） ───────────────────────────────────────────

// Store 的 Option 读取接口会吞掉数据库/JSON 错误；此处必须区分不存在与损坏。
fn read_setting<T: DeserializeOwned>(conn: &Connection, key: &str) -> Result<Option<T>, String> {
    let text: Option<String> = conn
        .query_row(
            "SELECT value_json FROM app_settings WHERE setting_key = ?1",
            params![key],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| format!("读取 MCP 设置失败：{error}"))?;
    text.map(|text| {
        serde_json::from_str(&text).map_err(|_| format!("MCP 设置 {key} 已损坏，未修改目录"))
    })
    .transpose()
}

fn write_setting<T: Serialize + ?Sized>(
    conn: &Connection,
    key: &str,
    value: &T,
) -> Result<(), String> {
    let text = serde_json::to_string(value).map_err(|_| "MCP 设置序列化失败".to_string())?;
    conn.execute(
        "INSERT INTO app_settings (setting_key, value_json, updated_at)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(setting_key) DO UPDATE SET
           value_json = excluded.value_json, updated_at = excluded.updated_at",
        params![key, text, chrono::Utc::now().to_rfc3339()],
    )
    .map_err(|error| format!("保存 MCP 设置失败：{error}"))?;
    Ok(())
}

/// 连接锁 + IMMEDIATE 事务串行化首次迁移及所有目录读改写。
/// 目录和完成标记同事务提交；任意读取/写入失败均回滚，不能把损坏当成空库。
fn with_catalog<T>(
    write: bool,
    action: impl FnOnce(&mut Vec<McpCatalogEntry>, &CatalogMigration) -> Result<T, String>,
) -> Result<T, String> {
    let store = crate::telemetry_store::shared_store().ok_or("本地数据库不可用")?;
    let mut conn = store.conn.lock().map_err(|_| "MCP 数据库锁不可用")?;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|error| format!("打开 MCP 目录事务失败：{error}"))?;
    let stored: Option<Vec<McpCatalogEntry>> = read_setting(&tx, MCP_CATALOG_SETTING_KEY)?;
    let previous: Option<CatalogMigration> = read_setting(&tx, MCP_MIGRATION_SETTING_KEY)?;
    let migrated = previous.as_ref().is_some_and(|state| state.completed);
    if migrated && stored.is_none() {
        return Err("MCP 迁移已完成但中央目录缺失，未修改目录".into());
    }
    let mut catalog = stored.unwrap_or_default();
    let state = if migrated {
        previous.ok_or("MCP 迁移状态缺失")?
    } else {
        // Reuse this transaction's connection; locking shared_store again would deadlock.
        let path = crate::memory_mcp::claude_desktop_config_path_with_connection(&tx)?;
        let legacy = match std::fs::read_to_string(&path) {
            Ok(text) => parse_legacy_config(&text)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(format!("读取旧 MCP 配置失败：{error}")),
        };
        CatalogMigration {
            completed: true,
            report: merge_legacy_entries(&mut catalog, legacy, &chrono::Utc::now().to_rfc3339()),
        }
    };
    // Older builds registered a disposable memory runtime in the catalog. Keep the
    // assignment list, but migrate that specific built-in entry to the stable launcher.
    let memory_migrated = migrate_legacy_memory_entry(&mut catalog)?;
    let result = action(&mut catalog, &state)?;
    if write || !migrated || memory_migrated {
        write_setting(&tx, MCP_CATALOG_SETTING_KEY, &catalog)?;
    }
    if !migrated {
        write_setting(&tx, MCP_MIGRATION_SETTING_KEY, &state)?;
    }
    tx.commit().map_err(|error| format!("提交 MCP 目录失败：{error}"))?;
    Ok(result)
}

fn migrate_legacy_memory_entry(catalog: &mut [McpCatalogEntry]) -> Result<bool, String> {
    let Some(entry) = catalog.iter_mut().find(|entry| is_memory_server_name(&entry.name)) else {
        return Ok(false);
    };
    let legacy_runtime = Path::new(&entry.command).file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with("agent-manager-memory-") && name.ends_with(".exe"));
    let changed = is_legacy_memory_server_name(&entry.name);
    if normalize_transport(&entry.transport) != "stdio" || !legacy_runtime
        || entry.args != ["--mcp-memory"] || !entry.env.is_empty()
    {
        if changed {
            entry.name = MEMORY_SERVER_NAME.into();
            entry.updated_at = chrono::Utc::now().to_rfc3339();
            return Ok(true);
        }
        return Ok(false);
    }
    entry.name = MEMORY_SERVER_NAME.into();
    entry.command = crate::memory_mcp::registered_command()?;
    entry.updated_at = chrono::Utc::now().to_rfc3339();
    Ok(true)
}

fn read_catalog() -> Result<Vec<McpCatalogEntry>, String> {
    with_catalog(false, |catalog, _| Ok(catalog.clone()))
}

fn same_configuration(a: &McpCatalogEntry, b: &McpCatalogEntry) -> bool {
    normalize_transport(&a.transport) == normalize_transport(&b.transport)
        && a.command == b.command
        && a.args == b.args
        && a.env == b.env
        && a.url == b.url
        && a.headers == b.headers
}

fn merge_legacy_entries(
    catalog: &mut Vec<McpCatalogEntry>,
    mut legacy: Vec<McpCatalogEntry>,
    now: &str,
) -> Vec<String> {
    legacy.sort_by(|a, b| a.name.cmp(&b.name));
    let mut conflicts = Vec::new();
    // 先保留所有原名，避免冲突副本抢占尚未迁入的 legacy-* 原名。
    for mut entry in legacy {
        match catalog.iter_mut().find(|existing| existing.name == entry.name) {
            Some(existing) if same_configuration(existing, &entry) => {
                if existing.description.is_empty() {
                    existing.description = entry.description;
                }
                // 中央条目的 assigned_agents/时间戳保持原样。
            }
            Some(_) => conflicts.push(entry),
            None => {
                entry.created_at = now.to_string();
                entry.updated_at = now.to_string();
                catalog.push(entry);
            }
        }
    }
    let mut report = Vec::new();
    for mut entry in conflicts {
        let original = entry.name.clone();
        let base = format!("legacy-{original}");
        let mut candidate = base.clone();
        let mut suffix = 2;
        loop {
            match catalog.iter().find(|existing| existing.name == candidate) {
                // 即使重试时目录已包含副本，也复用配置相同的稳定名称。
                Some(existing) if same_configuration(existing, &entry) => break,
                Some(_) => {
                    candidate = format!("{base}-{suffix}");
                    suffix += 1;
                }
                None => {
                    entry.name = candidate.clone();
                    entry.created_at = now.to_string();
                    entry.updated_at = now.to_string();
                    catalog.push(entry);
                    break;
                }
            }
        }
        // 不输出 env/header/url/command 或描述，报告只包含名称映射。
        report.push(format!(
            "旧 MCP {original:?} 与中央目录同名但配置不同，已保留为 {candidate:?}；请核对引用原名的旧工作流。"
        ));
    }
    report
}

fn find_entry(catalog: &[McpCatalogEntry], name: &str) -> Result<McpCatalogEntry, String> {
    catalog
        .iter()
        .find(|entry| entry.name == name)
        .cloned()
        .ok_or_else(|| format!("MCP 库中不存在 {name}"))
}

/// 把 agent 加入/移出条目的 assigned_agents（去重排序）后写回目录。
fn save_assignment(name: &str, agent: &str, equipped: bool) -> Result<McpCatalogEntry, String> {
    with_catalog(true, |catalog, _| {
        let entry = catalog.iter_mut().find(|entry| entry.name == name)
            .ok_or_else(|| format!("MCP 库中不存在 {name}"))?;
        if equipped {
            if !entry.assigned_agents.iter().any(|a| a == agent) {
                entry.assigned_agents.push(agent.to_string());
                entry.assigned_agents.sort();
                entry.assigned_agents.dedup();
            }
        } else {
            entry.assigned_agents.retain(|a| a != agent);
        }
        entry.updated_at = chrono::Utc::now().to_rfc3339();
        Ok(entry.clone())
    })
}

mod adapters;
mod observation;
#[cfg(test)]
mod tests;

use adapters::*;
use observation::*;
pub(crate) use adapters::memory_configuration;
pub(crate) use observation::{
    disable_observation_after_argument_error, has_probe_observations, lock_observation_writes,
    prepare_memory_observation_install, publish_probe_candidate, relay_launch,
    repair_orphaned_memory_relay, resume_observation_transitions, retry_parameter_configuration,
};

#[tauri::command]
pub async fn mcp_observation_status_all() -> Result<Vec<McpObservationStatus>, String> {
    let catalog = read_catalog()?;
    let manifests = observation_manifests()?;
    let issues = parameter_issues()?;
    let mut statuses = Vec::with_capacity(manifests.len());
    for manifest in &manifests {
        let mut status = observation_status(manifest, &catalog);
        if issues.iter().any(|issue| parameter_issue_matches(issue, manifest)) {
            // A durable notice exists but its proxy has not yet been restored.
            // Do not claim observation was disabled when a write failed.
            status.state = "configuration_error".into();
        }
        statuses.push(status);
    }
    for entry in &catalog {
        for agent in &entry.assigned_agents {
            let physical = physical_target(agent);
            if statuses.iter().any(|status| status.name == entry.name && status.agent == physical) { continue; }
            statuses.push(McpObservationStatus {
                name: entry.name.clone(), agent: physical.to_string(),
                state: if normalize_transport(&entry.transport) == "stdio" && is_mcp_target(agent) && agent != "dsh" {
                    let path = observation_config_path(physical).ok();
                    let node = path.as_ref().and_then(|path| read_observation_node(physical, path, &entry.name).ok().flatten());
                    let proxy = node.as_ref().is_some_and(is_observation_proxy_node);
                    let issue = issues.iter().any(|issue| issue.name == entry.name && issue.agent == physical
                        && path.as_ref() == Some(&issue.config_path)
                        && parameter_configuration_required(issue, entry, node.as_ref()));
                    if proxy { "drifted" } else if issue { "configuration_required" } else { "off" }
                } else { "unsupported" }.into(),
                active_connections: 0, probe_version: None, pending_probe_connections: 0, probe_update_error: None,
            });
        }
    }
    statuses.sort_by(|a, b| (&a.name, &a.agent).cmp(&(&b.name, &b.agent)));
    Ok(statuses)
}

#[tauri::command]
pub async fn mcp_observation_set(name: String, agent: String, enabled: bool) -> Result<McpObservationStatus, String> {
    let _guard = lock_observation_writes()?;
    if !is_mcp_target(&agent) { return Err("此 Agent 不支持 MCP observation".into()); }
    if agent == "dsh" {
        // dsh 的 MCP 调用观测来自本地转录扫描（tool/call × tool/result 配对），
        // stdio 中继观测没有增量价值，也不往 YAML patch 里包代理。
        return Err("DeepSeek Harness 的 MCP 调用由本地转录扫描观测，无需 stdio 中继".into());
    }
    if is_memory_server_name(&name) {
        return Err("共享记忆 MCP 不支持观测：调用统计由服务端自行记录".into());
    }
    let physical = physical_target(&agent).to_string();
    let catalog = read_catalog()?;
    let entry = find_entry(&catalog, &name)?;
    if normalize_transport(&entry.transport) != "stdio" { return Err("仅支持 stdio MCP observation".into()); }
    if !entry.assigned_agents.iter().any(|assigned| physical_target(assigned) == physical) {
        return Err("此 MCP 尚未装备到该 Agent".into());
    }
    retire_detached_observations(&catalog)?;
    let manifests = observation_manifests()?;
    let mut existing = manifests.iter().find(|manifest| manifest.name == name && manifest.agent == physical).cloned();
    if existing.is_none() {
        let path = observation_config_path(&physical)?;
        let current = match std::fs::metadata(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => return Err("MCP 配置不可读，未恢复代理".into()),
            Ok(_) => read_observation_node(&physical, &path, &name)?,
        };
        if let Some(current) = current {
            if is_observation_proxy_node(&current) {
                if catalog.iter().filter(|entry| entry.name == name).count() != 1 {
                    return Err("MCP 资源库条目不唯一，未恢复代理".into());
                }
                let root = observation_root()?;
                let launchers = root.parent().ok_or("MCP observation 目录无效")?.join("mcp-launchers");
                let orphan = orphaned_observation(&physical, &entry, &path, &current, &manifests, &launchers)?;
                ensure_observation_idle(&orphan.id)?;
                // Never make a guessed relay active. Persist only a recovery
                // descriptor before replacing the exact orphan with catalog data.
                save_observation(&orphan)?;
                existing = Some(orphan);
            }
        }
    }
    if enabled && existing.as_ref().is_some_and(|manifest|
        manifest.phase == "recovery" && manifest.relay_command.is_none() && manifest.previous_proxy_command.is_none()) {
        let recovery = existing.as_ref().unwrap();
        if recovery.config_path != observation_config_path(&physical)? {
            return Err("MCP 配置路径已变化，未恢复代理".into());
        }
        ensure_observation_idle(&recovery.id)?;
        restore_observation_node(recovery, &entry, save_observation)?;
        remove_observation(recovery)?;
        existing = None;
    }
    if enabled {
        if let Some(manifest) = existing {
            let current = recover_upgrade(&manifest, &catalog, true)?;
            if current.phase != "active" || current.config_path != observation_config_path(&physical)?
                || current.fingerprint != observation_fingerprint(&physical, &entry)
                || !Path::new(&current.proxy_command).is_file()
                || current.relay_command.as_ref().is_none_or(|command| !Path::new(command).is_file())
            {
                return Err("MCP 原始配置或观测程序已变化，无法重试观测".into());
            }
            let node = read_observation_node(&physical, &current.config_path, &name)?;
            if node.as_ref().is_some_and(|node| proxy_matches(node, &current)) {
                clear_parameter_issues(&name, &physical)?;
                return Ok(observation_status(&current, &catalog));
            }
            let canonical = canonical_for_manifest(&current, &entry);
            if node.as_ref() != Some(&canonical) {
                return Err("MCP 配置已变化，未覆盖用户修改".into());
            }
            if let Err(error) = activate_observation(&current, &canonical) {
                // The original node is unambiguous; a custom edit or unreadable
                // config keeps the manifest so that disable can recover safely.
                if read_observation_node(&physical, &current.config_path, &name).ok().flatten().as_ref() == Some(&canonical) {
                    remove_observation(&current)?;
                }
                return Err(error);
            }
            clear_parameter_issues(&name, &physical)?;
            return Ok(observation_status(&current, &catalog));
        }
        let path = observation_config_path(&physical)?;
        let candidate = crate::mcp_probe_updater::candidate()?;
        let runtime = ProbeRuntime::publish(None, None, &candidate, probe_now_ms()?).map_err(str::to_string)?;
        let mut manifest = ObservationManifest {
            relay_runtime: runtime,
            id: uuid::Uuid::new_v4().to_string(), name: name.clone(), agent: physical.clone(),
            config_path: path.clone(), fingerprint: observation_fingerprint(&physical, &entry),
            proxy_command: crate::mcp_launcher_installation::launcher_executable()?,
            relay_command: Some(candidate.command),
            previous_proxy_command: None, previous_relay_command: None, omitted_args: false, phase: "preparing".into(),
        };
        let current = read_observation_node(&manifest.agent, &path, &name)?
            .ok_or("源 Agent 中的 MCP 已不存在")?;
        if !canonical_matches(&manifest.agent, &entry, &current) {
            return Err("MCP 配置与目录不一致，未启用观察".into());
        }
        manifest.omitted_args = current.get("args").is_none();
        save_observation(&manifest)?;
        if let Err(error) = activate_observation(&manifest, &current) {
            // Keep uncertain states recoverable; only remove a manifest when
            // the node is exactly the original configuration it recorded.
            if read_observation_node(&manifest.agent, &path, &name).ok().flatten().as_ref() == Some(&current) {
                remove_observation(&manifest)?;
            }
            return Err(error);
        }
        let mut ready = manifest;
        ready.phase = "active".into();
        // activate_observation persisted readiness before publishing the client
        // entry; a second write here would only add another failure window.
        clear_parameter_issues(&name, &physical)?;
        Ok(observation_status(&ready, &catalog))
    } else if let Some(manifest) = existing {
        if manifest.config_path != observation_config_path(&manifest.agent)? {
            return Err("MCP 配置路径已变化，未覆盖用户修改".into());
        }
        let current = read_observation_node(&manifest.agent, &manifest.config_path, &manifest.name)?;
        if release_detached_observation_node(&manifest, current.as_ref(), remove_observation)? {
            return Ok(McpObservationStatus { name, agent: physical, state: "off".into(), active_connections: 0,
                probe_version: None, pending_probe_connections: 0, probe_update_error: None });
        }
        let displaced = current.as_ref().is_some_and(|node| is_observation_proxy_node(node)
            && !proxy_matches(node, &manifest)
            && !previous_observation_endpoint(&manifest).is_some_and(|previous| proxy_matches(node, &previous)));
        let manifest = if displaced {
            ensure_observation_idle(&manifest.id)?;
            let root = observation_root()?;
            let launchers = root.parent().ok_or("MCP observation 目录无效")?.join("mcp-launchers");
            displaced_observation(&manifest, &entry, current.as_ref().unwrap(), &launchers)?
        } else { manifest };
        restore_observation_node(&manifest, &entry, save_observation)?;
        remove_observation(&manifest)?;
        // Disabling releases editing but does not repair incompatible arguments.
        // Keep the durable reminder if the editor is cancelled or saving fails.
        Ok(McpObservationStatus { name, agent: physical, state: "off".into(), active_connections: 0, probe_version: None, pending_probe_connections: 0, probe_update_error: None })
    } else {
        Ok(McpObservationStatus { name, agent: physical, state: "off".into(), active_connections: 0, probe_version: None, pending_probe_connections: 0, probe_update_error: None })
    }
}

// ── Tauri 命令 ────────────────────────────────────────────────────────────────

#[tauri::command]
pub async fn mcp_catalog_list() -> Result<Vec<McpCatalogEntry>, String> {
    read_catalog()
}

#[tauri::command]
pub async fn mcp_catalog_migration_report() -> Result<Vec<String>, String> {
    with_catalog(false, |_, state| Ok(state.report.clone()))
}

#[tauri::command]
pub async fn mcp_catalog_upsert(entry: McpCatalogEntry) -> Result<McpCatalogEntry, String> {
    upsert_catalog_entry(entry)
}

/// Explicit import re-reads the selected source and records its existing assignment.
/// Ordinary edits cannot create or restore stale assignment claims.
#[tauri::command]
pub async fn mcp_catalog_import(name: String, agent: String) -> Result<McpCatalogEntry, String> {
    if !is_mcp_target(&agent) || is_memory_server_name(&name) {
        return Err("不支持导入该 MCP 配置".into());
    }
    let _observation_guard = guarded_observation(&name, None)?;
    let servers = read_agent_mcp_servers(&agent)?;
    let value = servers.get(&name).ok_or("源 Agent 中的 MCP 已不存在，请重新扫描")?;
    let entry = entry_from_config(&name, &agent, value)?;
    with_catalog(true, |catalog, _| {
        import_entry(catalog, entry, &agent, &chrono::Utc::now().to_rfc3339())
    })
}

fn import_entry(
    catalog: &mut Vec<McpCatalogEntry>,
    mut entry: McpCatalogEntry,
    agent: &str,
    now: &str,
) -> Result<McpCatalogEntry, String> {
    validate_configuration(&entry)?;
    if entry.name.trim().is_empty() || !is_mcp_target(agent) {
        return Err("MCP 名称或来源无效".into());
    }
    if catalog.iter().any(|existing| existing.name == entry.name) {
        entry = upsert_entry(catalog, entry, now)?;
        if !entry.assigned_agents.iter().any(|assigned| assigned == agent) {
            entry.assigned_agents.push(agent.to_string());
            entry.assigned_agents.sort();
        }
        if let Some(slot) = catalog.iter_mut().find(|existing| existing.name == entry.name) {
            *slot = entry.clone();
        }
    } else {
        // Imported names may predate the lowercase naming convention.
        entry.created_at = now.to_string();
        entry.updated_at = now.to_string();
        entry.assigned_agents = vec![agent.to_string()];
        catalog.push(entry.clone());
    }
    Ok(entry)
}

pub(crate) fn upsert_catalog_entry(entry: McpCatalogEntry) -> Result<McpCatalogEntry, String> {
    let _observation_guard = guarded_observation(&entry.name, None)?;
    with_catalog(true, |catalog, _| {
        upsert_entry(catalog, entry, &chrono::Utc::now().to_rfc3339())
    })
}

fn upsert_entry(
    catalog: &mut Vec<McpCatalogEntry>,
    entry: McpCatalogEntry,
    now: &str,
) -> Result<McpCatalogEntry, String> {
    // 先精确匹配，保留迁入旧名称的大小写、空格等；仅新建名称执行规则。
    let name = if catalog.iter().any(|existing| existing.name == entry.name) {
        entry.name.clone()
    } else {
        entry.name.trim().to_string()
    };
    let existing = catalog.iter().find(|existing| existing.name == name);
    if existing.is_none() && !valid_name(&name) {
        return Err("名称只能包含小写字母、数字、- 和 _".into());
    }
    validate_configuration(&entry)?;
    let transport = normalize_transport(&entry.transport).to_string();
    let created_at = existing
        .map(|entry| entry.created_at.clone())
        .filter(|time| !time.is_empty())
        .unwrap_or_else(|| now.to_string());
    // 编辑配置（包括旧 IPC）不能抹掉实际已分发的关系；卸载由 unequip 负责。
    let assigned = if let Some(existing) = existing {
        existing.assigned_agents.clone()
    } else {
        let mut assigned: Vec<String> = entry.assigned_agents.into_iter()
            .filter(|agent| is_mcp_target(agent) && supports_transport(agent, &transport))
            .collect();
        assigned.sort();
        assigned.dedup();
        assigned
    };
    let next = McpCatalogEntry {
        name: name.clone(),
        description: entry.description.trim().to_string(),
        transport,
        command: entry.command.trim().to_string(),
        args: entry.args,
        env: entry.env,
        url: entry.url.trim().to_string(),
        headers: entry.headers,
        assigned_agents: assigned,
        created_at,
        updated_at: now.to_string(),
    };
    match catalog.iter_mut().find(|e| e.name == name) {
        Some(slot) => *slot = next.clone(),
        None => catalog.push(next.clone()),
    }
    Ok(next)
}

/// 删除库条目。已写入各 Agent 的配置不动（与 Skill 删除语义一致），
/// 需要先在装备对话框逐个卸载。
#[tauri::command]
pub async fn mcp_catalog_delete(name: String) -> Result<(), String> {
    delete_catalog_entry(&name)
}

pub(crate) fn delete_catalog_entry(name: &str) -> Result<(), String> {
    let _observation_guard = guarded_observation(name, None)?;
    with_catalog(true, |catalog, _| {
        let before = catalog.len();
        catalog.retain(|entry| entry.name != name);
        if catalog.len() == before {
            return Err(format!("MCP 库中不存在 {name}"));
        }
        Ok(())
    })
}

/// 装备：写入目标 Agent 配置，并把 agent 记入 assigned_agents。
#[tauri::command]
pub async fn mcp_equip(name: String, agent: String) -> Result<McpCatalogEntry, String> {
    if !is_mcp_target(&agent) {
        return Err(format!("暂不支持 {agent} 的 MCP 配置"));
    }
    let _observation_guard = guarded_observation(&name, Some(&agent))?;
    // Read under the same lock as the write. A queued equip must not apply an
    // entry read before a concurrent catalog edit or arbitration completed.
    let catalog = read_catalog()?;
    let entry = find_entry(&catalog, &name)?;
    if !supports_transport(&agent, normalize_transport(&entry.transport)) {
        return Err(format!("{} 不支持该 transport", agent_label(&agent)));
    }
    apply_equip(&agent, &entry)?;
    save_assignment(&name, &agent, true)
}

/// 卸载：从目标 Agent 配置移除，并从 assigned_agents 去掉。
#[tauri::command]
pub async fn mcp_unequip(name: String, agent: String) -> Result<McpCatalogEntry, String> {
    if !is_mcp_target(&agent) {
        return Err(format!("暂不支持 {agent} 的 MCP 配置"));
    }
    let _observation_guard = guarded_observation(&name, Some(&agent))?;
    // Validate existence inside the write lock, before any external side effect.
    find_entry(&read_catalog()?, &name)?;
    apply_unequip(&agent, &name)?;
    save_assignment(&name, &agent, false)
}

/// 比较目录与所有 Agent 的现有配置；未纳管但同名的配置也参与比较。
#[tauri::command]
pub async fn mcp_status_all() -> Result<Vec<McpAgentStatus>, String> {
    let catalog = read_catalog()?;
    let snapshots = read_mcp_snapshots();
    let observation = observation_manifests()?;
    Ok(collect_agent_statuses(&catalog, &snapshots, &observation))
}

/// 保留每个 Agent 的同名服务器，并标记相对中央目录的差异及配置版本。
#[tauri::command]
pub async fn mcp_import_from_agents() -> Result<McpImportScan, String> {
    let catalog = read_catalog()?;
    let snapshots = read_mcp_snapshots();
    let observation = observation_manifests()?;
    Ok(collect_import_candidates(&catalog, &snapshots, &observation))
}

fn comparison_revision(
    name: &str,
    catalog: Option<&McpCatalogEntry>,
    snapshots: &HashMap<String, Result<Map<String, Value>, String>>,
    observation: &[ObservationManifest],
) -> Result<String, String> {
    // Hash the reviewed service only, in fixed physical-source order. Never log values.
    let sources: Vec<Value> = MCP_TARGETS.into_iter().filter(|agent| *agent != "codex_desktop")
        .map(|agent| match snapshots.get(agent) {
            Some(Ok(servers)) => json!({"agent": agent, "value": servers.get(name)}),
            Some(Err(error)) => json!({"agent": agent, "error": error}),
            None => json!({"agent": agent, "unread": true}),
        }).collect();
    let mut manifests: Vec<_> = observation.iter().filter(|manifest| manifest.name == name).collect();
    manifests.sort_by(|a, b| a.agent.cmp(&b.agent).then(a.id.cmp(&b.id)));
    let bindings: Vec<_> = manifests.iter().map(|manifest| json!({
        "id": manifest.id, "name": manifest.name, "agent": manifest.agent,
        "config_path": manifest.config_path, "fingerprint": manifest.fingerprint,
        "proxy_command": manifest.proxy_command, "omitted_args": manifest.omitted_args,
        "phase": manifest.phase,
    })).collect();
    let bytes = serde_json::to_vec(&json!({"catalog": catalog, "sources": sources, "observation": bindings}))
        .map_err(|_| "无法生成 MCP 对比版本".to_string())?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

fn configuration_comparison(
    name: &str,
    catalog: Option<McpCatalogEntry>,
    snapshots: &HashMap<String, Result<Map<String, Value>, String>>,
    observation: &[ObservationManifest],
) -> Result<McpConfigurationComparison, String> {
    let revision = comparison_revision(name, catalog.as_ref(), snapshots, observation)?;
    let mut sources = Vec::new();
    for agent in MCP_TARGETS.into_iter().filter(|agent| *agent != "codex_desktop") {
        let assigned = catalog.as_ref().is_some_and(|entry| entry.assigned_agents.iter()
            .any(|target| physical_target(target) == agent));
        let manifest = observation.iter().find(|manifest| manifest.name == name && manifest.agent == agent);
        let mut source = McpComparisonSource {
            agent: agent.into(), entry: None, state: "missing".into(), assigned,
            observed: manifest.is_some(), error: None,
        };
        match snapshots.get(agent) {
            Some(Err(error)) => { source.state = "unavailable".into(); source.error = Some(error.clone()); }
            Some(Ok(servers)) => if let Some(value) = servers.get(name) {
                if is_observation_proxy_node(value) || manifest.is_some_and(|manifest| proxy_matches(value, manifest)) {
                    // The relay is not an adoptable upstream configuration.
                    if manifest.is_some_and(|manifest| catalog.as_ref()
                        .is_some_and(|entry| observation_matches_entry(manifest, entry, value))) {
                        source.state = "observed".into();
                        source.entry = catalog.clone();
                    } else {
                        source.state = "differs".into();
                        source.error = Some("观测代理的原始配置已变化，请先关闭观察或恢复配置".into());
                    }
                } else {
                    match entry_from_config(name, agent, value) {
                        Ok(entry) => {
                            source.state = if catalog.is_none() { "unmanaged".into() }
                            else if catalog.as_ref().is_some_and(|central| entry_matches_config(agent, central, value)) {
                                "installed".into()
                            } else { "differs".into() };
                            source.entry = Some(entry);
                        }
                        Err(error) => { source.state = "unavailable".into(); source.error = Some(error); }
                    }
                }
            },
            None => { source.state = "unavailable".into(); source.error = Some("未读取该来源".into()); }
        }
        sources.push(source);
    }
    let blocked_reason = observation.iter().any(|manifest| manifest.name == name)
        .then(|| "此服务存在观测或恢复记录。可先选择可读取的版本；应用前请关闭观测并重新读取对比。".into());
    Ok(McpConfigurationComparison { name: name.into(), catalog, sources, revision, blocked_reason })
}

#[tauri::command]
pub async fn mcp_configuration_compare(name: String) -> Result<McpConfigurationComparison, String> {
    if name.trim().is_empty() || is_memory_server_name(&name) {
        return Err("不支持仲裁该 MCP 服务".into());
    }
    let catalog = read_catalog()?.into_iter().find(|entry| entry.name == name);
    configuration_comparison(&name, catalog, &read_mcp_snapshots(), &observation_manifests()?)
}

/// Explicit version arbitration. Only reviewed target files may be replaced.
#[tauri::command]
pub async fn mcp_configuration_resolve(
    name: String, revision: String, source: Option<String>, targets: Vec<String>,
) -> Result<McpArbitrationResult, String> {
    if name.trim().is_empty() || is_memory_server_name(&name) {
        return Err("不支持仲裁该 MCP 服务".into());
    }
    let _guard = guarded_observation(&name, None)?;
    let catalog = read_catalog()?.into_iter().find(|entry| entry.name == name);
    let snapshots = read_mcp_snapshots();
    let observation = observation_manifests()?;
    if revision != comparison_revision(&name, catalog.as_ref(), &snapshots, &observation)? {
        return Err("配置已在对比后发生变化，请重新读取对比再应用，未执行本次仲裁。".into());
    }
    let source = source.map(|agent| physical_target(&agent).to_string());
    let selected = match source.as_deref() {
        None => catalog.clone().ok_or("资源库中没有该服务，请选择 Agent 版本")?,
        Some(agent) => {
            if !is_mcp_target(agent) { return Err("无效的 MCP 仲裁来源".into()); }
            let servers = snapshots.get(agent).ok_or("未读取仲裁来源")?
                .as_ref().map_err(|_| "仲裁来源不可读，请重新检查")?;
            let node = servers.get(&name).ok_or("来源服务已不存在")?;
            if is_observation_proxy_node(node) { return Err("观测代理不能作为原始 MCP 配置导入".into()); }
            entry_from_config(&name, agent, node)?
        }
    };
    let mut targets: Vec<String> = targets.into_iter().map(|agent| physical_target(&agent).to_string()).collect();
    targets.sort();
    targets.dedup();
    targets.retain(|agent| Some(agent.as_str()) != source.as_deref());
    if source.is_none() && targets.is_empty() { return Err("请选择需要同步资源库版本的 Agent".into()); }
    for agent in &targets {
        if !is_mcp_target(agent) || !supports_transport(agent, normalize_transport(&selected.transport)) {
            return Err(format!("{} 不支持所选 MCP 配置，未执行本次仲裁", agent_label(agent)));
        }
        let servers = snapshots.get(agent).and_then(|snapshot| snapshot.as_ref().ok())
            .ok_or_else(|| format!("{} 配置不可读，未执行本次仲裁", agent_label(agent)))?;
        if let Some(value) = servers.get(&name) {
            entry_from_config(&name, agent, value)
                .map_err(|_| format!("{} 的现有服务配置无效，请先修复后重新对比", agent_label(agent)))?;
        }
    }
    let catalog_updated = source.is_some();
    let mut saved = with_catalog(catalog_updated, |entries, _| {
        let current = entries.iter().find(|entry| entry.name == name);
        let current_value = serde_json::to_value(current).map_err(|_| "无法校验当前资源库配置")?;
        let reviewed_value = serde_json::to_value(catalog.as_ref()).map_err(|_| "无法校验对比版本")?;
        if current_value != reviewed_value {
            return Err("资源库已变化，请重新读取对比，未执行本次仲裁。".into());
        }
        if let Some(agent) = source.as_deref() {
            import_entry(entries, selected.clone(), agent, &chrono::Utc::now().to_rfc3339())
        } else { Ok(selected.clone()) }
    })?;
    let mut applied_agents = Vec::new();
    let mut errors = Vec::new();
    for agent in targets {
        let apply = (|| -> Result<McpCatalogEntry, String> {
            let before = snapshots.get(&agent).and_then(|snapshot| snapshot.as_ref().ok())
                .and_then(|servers| servers.get(&name));
            let current = read_agent_mcp_servers(&agent)?;
            if current.get(&name) != before { return Err("目标配置已变化，请重新对比；未覆盖此 Agent".into()); }
            if !current.get(&name).is_some_and(|value| entry_matches_config(&agent, &selected, value)) {
                apply_equip(&agent, &selected)?;
            }
            let configured = read_agent_mcp_servers(&agent)?;
            if !configured.get(&name).is_some_and(|value| entry_matches_config(&agent, &selected, value)) {
                return Err("写入后校验不一致，请重新检查该 Agent 配置".into());
            }
            save_assignment(&name, &agent, true)
        })();
        match apply {
            Ok(entry) => { saved = entry; applied_agents.push(agent); }
            Err(message) => errors.push(McpImportIssue { agent, name: Some(name.clone()), message }),
        }
    }
    Ok(McpArbitrationResult { entry: saved, catalog_updated, applied_agents, errors })
}
