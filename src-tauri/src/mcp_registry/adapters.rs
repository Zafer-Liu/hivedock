//! Per-Agent MCP configuration file adapters (JSON, TOML, DSH YAML) and equip/unequip writers.

use super::*;
use crate::memory_mcp::{cli_detail, desktop_config_path, run_agent_cli, servers_map, servers_map_mut};
use std::path::PathBuf;

// ── 各 Agent 配置的读写 ──────────────────────────────────────────────────────

/// 文件型 JSON 配置的位置。claude_desktop/qoder/... 复用 memory_mcp 的解析
/// （含跨设备目录覆盖）；claude_cli 的 user scope 存在 `~/.claude.json`；
/// gemini 的 mcpServers 在 ~/.gemini/settings.json，antigravity 在
/// ~/.gemini/config/mcp_config.json（均经 agent_sources 统一解析）。
pub(super) fn json_config_path(agent: &str) -> Result<Option<PathBuf>, String> {
    match agent {
        "claude_desktop" | "qoder" | "workbuddy" | "minimax" | "kimi" | "zcode"
        | "gemini" | "antigravity" => {
            desktop_config_path(agent)
        }
        "claude_cli" => Ok(dirs_next::home_dir().map(|home| home.join(".claude.json"))),
        _ => Ok(None),
    }
}

pub(super) fn codex_config_path() -> Option<PathBuf> {
    if let Ok(home) = std::env::var("CODEX_HOME") {
        if !home.trim().is_empty() {
            return Some(PathBuf::from(home).join("config.toml"));
        }
    }
    dirs_next::home_dir().map(|home| home.join(".codex").join("config.toml"))
}

/// 读某 Agent 当前的全部 MCP 服务器定义（name → 配置 Value）。
/// 只读文件：codex 解析 config.toml，其余读 JSON 的服务器映射节点
/// （zcode 嵌套在 mcp.servers，其余为根级 mcpServers）；
/// dsh 解析 cordis.patch.yml 中的 dsh-mcp-client 条目（规范 JSON 形状）。
pub(super) fn read_agent_mcp_servers(agent: &str) -> Result<Map<String, Value>, String> {
    if agent == "dsh" {
        return crate::dsh_mcp::read_servers();
    }
    if agent.starts_with("codex") {
        let path = codex_config_path().ok_or("无法定位 Codex MCP 配置")?;
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Map::new()),
            Err(error) => return Err(format!("读取 Codex MCP 配置失败：{error}")),
        };
        let table = text.parse::<toml::Table>().map_err(|_| "Codex MCP 配置 TOML 损坏")?;
        let Some(servers) = table.get("mcp_servers") else {
            return Ok(Map::new());
        };
        serde_json::to_value(servers).map_err(|_| "Codex MCP 配置转换失败")?
            .as_object().cloned().ok_or_else(|| "Codex mcp_servers 必须是对象".into())
    } else {
        let path = json_config_path(agent)?.ok_or("无法定位 Agent MCP 配置")?;
        let config = read_json_config(&path)?;
        let container = if agent == "zcode" {
            match config.get("mcp") {
                Some(value) if !value.is_object() => return Err("zcode mcp 必须是对象".into()),
                Some(value) => value.get("servers"),
                None => None,
            }
        } else {
            config.get("mcpServers")
        };
        if container.is_some_and(|value| !value.is_object()) {
            return Err(format!("{agent} MCP 服务器映射必须是对象"));
        }
        Ok(servers_map(&config, agent).cloned().unwrap_or_default())
    }
}

/// Shared-memory status uses the same read-only paths and parsers as the MCP
/// library, including CLI registries and the DSH patch layer.
pub(crate) fn memory_configuration(agent: &str) -> Result<(PathBuf, Option<Value>), String> {
    let path = if agent == "dsh" {
        crate::dsh_mcp::patch_path_or_error()?
    } else {
        observation_config_path(agent)?
    };
    let servers = read_agent_mcp_servers(agent)?;
    let entry = servers.get(MEMORY_SERVER_NAME)
        .or_else(|| LEGACY_MEMORY_SERVER_NAMES.iter().find_map(|legacy| servers.get(*legacy)))
        .cloned();
    Ok((path, entry))
}

/// 库条目 → 某 Agent JSON 配置里的 mcpServers 条目形状。
/// minimax 需要 type/enabled；claude 系远程用 {type,url,headers}。
pub(super) fn agent_entry_value(agent: &str, entry: &McpCatalogEntry) -> Value {
    let transport = normalize_transport(&entry.transport);
    let mut value = json!({});
    if transport == "stdio" {
        value["command"] = json!(entry.command);
        value["args"] = json!(entry.args);
        if !entry.env.is_empty() {
            value["env"] = json!(entry.env);
        }
        if agent == "minimax" {
            value["type"] = json!("stdio");
            value["enabled"] = json!(true);
        }
    } else {
        value["type"] = json!(transport);
        value["url"] = json!(entry.url);
        if !entry.headers.is_empty() {
            value["headers"] = json!(entry.headers);
        }
        if agent == "minimax" {
            value["enabled"] = json!(true);
        }
    }
    if !entry.description.is_empty()
        && !matches!(agent, "zcode" | "dsh" | "gemini" | "antigravity")
    {
        // zcode / dsh-mcp-client / Gemini settings.json / Antigravity
        // mcp_config.json 的服务器 schema 均未文档化 description 扩展键，
        // 保持最小形状。
        value["description"] = json!(entry.description);
    }
    value
}

pub(super) fn config_field<T: DeserializeOwned + Default>(value: &Value, key: &str) -> Result<T, String> {
    match value.get(key) {
        None => Ok(T::default()),
        Some(field) => serde_json::from_value(field.clone())
            .map_err(|_| format!("MCP 字段 {key} 类型无效")),
    }
}

pub(super) fn checked_transport(transport: &str) -> Result<&str, String> {
    match normalize_transport(transport) {
        transport @ ("stdio" | "sse" | "http") => Ok(transport),
        _ => Err("transport 仅支持 stdio、sse 或 http".into()),
    }
}

pub(super) fn config_transport(value: &Value) -> Result<String, String> {
    let transport: String = config_field(value, "transport")?;
    let kind: String = config_field(value, "type")?;
    if !transport.is_empty() {
        checked_transport(&transport)?;
    }
    if !kind.is_empty() {
        checked_transport(&kind)?;
    }
    if !transport.is_empty() && !kind.is_empty() && transport != kind {
        return Err("MCP transport 与 type 不一致".into());
    }
    if !transport.is_empty() {
        return Ok(transport);
    }
    if !kind.is_empty() {
        return Ok(kind);
    }
    let url: String = config_field(value, "url")?;
    Ok(if url.is_empty() { "stdio" } else { "http" }.into())
}

pub(super) fn validate_configuration(entry: &McpCatalogEntry) -> Result<(), String> {
    let transport = checked_transport(&entry.transport)?;
    if transport == "stdio" && entry.command.trim().is_empty() {
        return Err("stdio 服务器必须提供启动命令".into());
    }
    if transport != "stdio" && entry.url.trim().is_empty() {
        return Err("远程服务器必须提供 URL".into());
    }
    Ok(())
}

pub(super) fn parse_config_entry(name: &str, value: &Value) -> Result<McpCatalogEntry, String> {
    if !value.is_object() {
        return Err("MCP 条目必须是对象".into());
    }
    // 严格解析所有运行字段，不按 transport 丢弃另一组字段，也不静默滤掉坏值。
    let entry = McpCatalogEntry {
        name: name.to_string(),
        transport: config_transport(value)?,
        description: config_field(value, "description")?,
        command: config_field(value, "command")?,
        args: config_field(value, "args")?,
        env: config_field(value, "env")?,
        url: config_field(value, "url")?,
        headers: config_field(value, "headers")?,
        ..Default::default()
    };
    validate_configuration(&entry)?;
    Ok(entry)
}

pub(super) fn parse_json_config(text: &str) -> Result<Value, String> {
    // serde 的错误消息可能包含配置值，因此不把反序列化详情带给 UI。
    let config: Value = serde_json::from_str(text)
        .map_err(|_| "MCP 配置为空或 JSON 损坏，未修改配置".to_string())?;
    if !config.is_object() {
        return Err("MCP 配置根节点必须是对象".into());
    }
    Ok(config)
}

pub(super) fn read_json_config(path: &Path) -> Result<Value, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => parse_json_config(&text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(json!({})),
        Err(error) => Err(format!("读取 MCP 配置失败：{error}")),
    }
}

pub(super) fn parse_legacy_config(text: &str) -> Result<Vec<McpCatalogEntry>, String> {
    let config = parse_json_config(text)?;
    let Some(servers) = config.get("mcpServers") else {
        return Ok(Vec::new()); // 合法的 Claude 配置可能尚无 MCP 节点。
    };
    let servers = servers.as_object().ok_or("旧 MCP 配置 mcpServers 必须是对象")?;
    servers.iter().map(|(name, value)| {
        parse_config_entry(name, value)
            .map_err(|error| format!("旧 MCP {name:?} 无法迁移：{error}"))
    }).collect()
}

/// 从 Agent 配置反推库条目；transport/type/URL 推断与 legacy 迁移一致。
pub(super) fn entry_from_config(name: &str, agent: &str, value: &Value) -> Result<McpCatalogEntry, String> {
    let mut entry = parse_config_entry(name, value)
        .map_err(|error| format!("{agent} MCP {name:?} 无法导入：{error}"))?;
    // 显式导入才标记装备；legacy 管理文件不代表当前 Agent 分发状态。
    entry.assigned_agents = vec![agent.to_string()];
    Ok(entry)
}

/// Normalize only unambiguous Windows absolute paths. Relative paths, URLs,
/// option values and arbitrary strings retain their original meaning.
pub(super) fn normalized_windows_path(value: &str) -> String {
    // Extended/device namespaces do not share ordinary Win32 slash semantics.
    if value.starts_with(r"\\?\") || value.starts_with(r"\\.\") { return value.to_string(); }
    let bytes = value.as_bytes();
    let drive_absolute = bytes.len() >= 3 && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':' && matches!(bytes[2], b'/' | b'\\');
    if drive_absolute || value.starts_with("\\\\") {
        value.replace('\\', "/")
    } else { value.to_string() }
}

pub(super) fn simple_npx_token(value: &str) -> bool {
    !value.is_empty() && !value.chars().any(|c| c.is_whitespace()
        || matches!(c, '&' | '|' | '<' | '>' | '^' | '%' | '!' | '"' | '\'' | '(' | ')'))
}

/// cmd /c npx is a common Windows launch shim. Do not unwrap general shells,
/// command strings, shell expansion, extra flags or executable paths from PATH.
pub(super) fn normalized_stdio_launch(value: &Value) -> (Value, Value) {
    let mut command = value.get("command").cloned().unwrap_or(json!(""));
    let mut args = value.get("args").cloned().unwrap_or(json!([]));
    if let (Some(executable), Some(tokens)) = (command.as_str(), args.as_array()) {
        if matches!(executable.to_ascii_lowercase().as_str(), "cmd" | "cmd.exe")
            && tokens.len() >= 2
            && tokens[0].as_str().is_some_and(|token| token.eq_ignore_ascii_case("/c"))
            && tokens[1].as_str().is_some_and(|token| matches!(token, "npx" | "npx.cmd"))
            && tokens.iter().skip(2).all(|token| token.as_str().is_some_and(simple_npx_token))
        {
            command = json!("npx");
            args = Value::Array(tokens[2..].to_vec());
        }
    }
    if let Some(executable) = command.as_str() {
        command = json!(normalized_windows_path(executable));
    }
    if let Some(tokens) = args.as_array_mut() {
        for token in tokens {
            if let Some(text) = token.as_str() { *token = json!(normalized_windows_path(text)); }
        }
    }
    (command, args)
}

/// 忽略 description/enabled 等噪音，只保留语义字段并补默认值的形状。
pub(super) fn normalized_shape(value: &Value) -> Value {
    let transport = match config_transport(value) {
        Ok(transport) => transport,
        Err(_) => return json!({"invalid_transport": true}),
    };
    let mut shape = json!({ "type": transport });
    if transport == "stdio" {
        let (command, args) = normalized_stdio_launch(value);
        shape["command"] = command;
        shape["args"] = args;
        shape["env"] = value.get("env").cloned().unwrap_or(json!({}));
    } else {
        shape["url"] = value.get("url").cloned().unwrap_or(json!(""));
        shape["headers"] = value.get("headers").cloned().unwrap_or(json!({}));
    }
    shape
}

/// 语义相等：对象按键比较（与键序无关），数组与标量按值比较。
pub(super) fn value_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).is_some_and(|w| value_equal(v, w)))
        }
        _ => a == b,
    }
}

pub(super) fn entry_matches_config(agent: &str, entry: &McpCatalogEntry, configured: &Value) -> bool {
    let expected = agent_entry_value(agent, entry);
    value_equal(&normalized_shape(&expected), &normalized_shape(configured))
}

pub(super) fn configuration_differences(expected: &Value, configured: &Value) -> Vec<String> {
    let expected = normalized_shape(expected);
    let configured = normalized_shape(configured);
    let fields: std::collections::BTreeSet<_> = expected.as_object().unwrap().keys()
        .chain(configured.as_object().unwrap().keys()).collect();
    fields.into_iter().filter(|key| expected.get(*key) != configured.get(*key))
        .map(|key| if key == "type" { "transport".into() } else { key.clone() }).collect()
}

/// Every physical configuration is read once, including files not managed by us.
pub(super) fn read_mcp_snapshots() -> HashMap<String, Result<Map<String, Value>, String>> {
    let mut snapshots = HashMap::new();
    for agent in MCP_TARGETS {
        let physical = physical_target(agent);
        snapshots.entry(physical.to_string()).or_insert_with(|| read_agent_mcp_servers(physical));
    }
    snapshots
}

pub(super) fn collect_agent_statuses(
    catalog: &[McpCatalogEntry],
    snapshots: &HashMap<String, Result<Map<String, Value>, String>>,
    observation: &[ObservationManifest],
) -> Vec<McpAgentStatus> {
    let mut result = Vec::new();
    for entry in catalog {
        for agent in MCP_TARGETS {
            let assigned = entry.assigned_agents.iter().any(|target| target == agent);
            let Some(snapshot) = snapshots.get(physical_target(agent)) else { continue };
            let (state, differing_fields, error) = match snapshot {
                Err(error) => ("unavailable", Vec::new(), Some(error.clone())),
                Ok(servers) => match servers.get(&entry.name) {
                    None if !assigned => continue,
                    None => ("missing", Vec::new(), None),
                    Some(configured) => {
                        let observed_match = observation.iter().any(|manifest| manifest.name == entry.name
                            && manifest.agent == physical_target(agent)
                            && observation_matches_entry(manifest, entry, configured));
                        let matches = observed_match || entry_matches_config(agent, entry, configured);
                        let proxy_needs_recovery = !matches && is_observation_proxy_node(configured);
                        let fields = if matches || proxy_needs_recovery { Vec::new() } else {
                            configuration_differences(&agent_entry_value(agent, entry), configured)
                        };
                        let error = proxy_needs_recovery.then(||
                            "观测代理需要恢复；上游配置差异尚未确认。请在对比与仲裁中关闭观测并重新读取。".into());
                        (if matches { "installed" } else { "differs" }, fields, error)
                    }
                },
            };
            result.push(McpAgentStatus {
                name: entry.name.clone(), agent: agent.into(), state: state.into(), differing_fields, error,
            });
        }
    }
    result
}

pub(super) fn collect_import_candidates(
    catalog: &[McpCatalogEntry],
    snapshots: &HashMap<String, Result<Map<String, Value>, String>>,
    observation: &[ObservationManifest],
) -> McpImportScan {
    let mut result = Vec::new();
    let mut issues = Vec::new();
    // Each name keeps every source. Codex CLI/Desktop deliberately share one source.
    for agent in MCP_TARGETS.into_iter().filter(|agent| *agent != "codex_desktop") {
        let Some(snapshot) = snapshots.get(agent) else { continue };
        let servers = match snapshot {
            Ok(servers) => servers,
            Err(error) => {
                issues.push(McpImportIssue { agent: agent.into(), name: None, message: error.clone() });
                continue;
            }
        };
        for (name, value) in servers {
            if is_memory_server_name(name) { continue }
            if is_observation_proxy_node(value) || observation.iter().any(|manifest| manifest.name == *name
                && manifest.agent == physical_target(agent) && proxy_matches(value, manifest)) {
                continue;
            }
            let entry = match entry_from_config(name, agent, value) {
                Ok(entry) => entry,
                Err(error) => {
                    issues.push(McpImportIssue { agent: agent.into(), name: Some(name.clone()), message: error });
                    continue;
                }
            };
            let central = catalog.iter().find(|existing| existing.name == *name);
            let fields = central.map(|central| configuration_differences(&agent_entry_value(agent, central), value))
                .unwrap_or_default();
            result.push(McpImportCandidate {
                agent: agent.into(), entry, already_in_catalog: central.is_some(),
                catalog_state: if central.is_none() { "new" } else if fields.is_empty() { "matches" } else { "differs" }.into(),
                differing_fields: fields, variant: 0, variant_count: 0, peer_differing_fields: Vec::new(),
            });
        }
    }
    let mut variants: HashMap<String, Vec<Value>> = HashMap::new();
    for candidate in &mut result {
        let shape = normalized_shape(&agent_entry_value(&candidate.agent, &candidate.entry));
        let shapes = variants.entry(candidate.entry.name.clone()).or_default();
        let index = match shapes.iter().position(|existing| value_equal(existing, &shape)) {
            Some(index) => index,
            None => { shapes.push(shape); shapes.len() - 1 }
        };
        candidate.variant = index + 1;
    }
    for candidate in &mut result {
        let shapes = &variants[&candidate.entry.name];
        candidate.variant_count = shapes.len();
        candidate.peer_differing_fields = shapes.iter().skip(1)
            .flat_map(|shape| configuration_differences(&shapes[0], shape))
            .collect::<std::collections::BTreeSet<_>>().into_iter().collect();
    }
    result.sort_by(|a, b| a.entry.name.cmp(&b.entry.name).then(a.agent.cmp(&b.agent)));
    McpImportScan { candidates: result, issues }
}

// ── 装备 / 卸载的写入路径 ────────────────────────────────────────────────────

pub(super) fn write_json_entry(agent: &str, name: &str, entry_value: &Value) -> Result<(), String> {
    let path = json_config_path(agent)?.ok_or("无法定位 MCP 配置文件")?;
    let mut config = read_json_config(&path)?;
    let servers = servers_map_mut(&mut config, agent)?;
    servers.insert(name.to_string(), entry_value.clone());
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    std::fs::write(
        &path,
        serde_json::to_string_pretty(&config).map_err(|error| error.to_string())?,
    )
    .map_err(|error| format!("写入 {} 失败：{error}", path.display()))
}

pub(super) fn remove_json_entry(agent: &str, name: &str) -> Result<(), String> {
    let path = json_config_path(agent)?.ok_or("无法定位 MCP 配置文件")?;
    let mut config = read_json_config(&path)?;
    servers_map_mut(&mut config, agent)?.remove(name);
    std::fs::write(
        &path,
        serde_json::to_string_pretty(&config).map_err(|error| error.to_string())?,
    )
    .map_err(|error| format!("写入 {} 失败：{error}", path.display()))
}

/// claude/codex CLI 型装备：先移除旧配置再 add（覆盖式，与
/// memory_mcp_install 一致）。Codex env 走 `--env K=V`，Claude 走 `-e K=V`；
/// 远程走 `--transport`。
pub(super) fn cli_equip(agent: &str, entry: &McpCatalogEntry) -> Result<(), String> {
    let cli = if agent.starts_with("codex") {
        "codex"
    } else {
        "claude"
    };
    let transport = normalize_transport(&entry.transport);
    let _ = run_agent_cli(cli, &["mcp".into(), "remove".into(), entry.name.clone()]);
    let mut args = vec!["mcp".into(), "add".into()];
    if agent == "claude_cli" {
        args.push("--scope".into());
        args.push("user".into());
        if transport != "stdio" {
            args.push("--transport".into());
            args.push(transport.to_string());
        }
    } else if transport != "stdio" {
        return Err("Codex 暂不支持远程 MCP 装备".into());
    }
    for (key, value) in &entry.env {
        args.push(if cli == "codex" { "--env" } else { "-e" }.into());
        args.push(format!("{key}={value}"));
    }
    args.push(entry.name.clone());
    if transport == "stdio" {
        args.push("--".into());
        args.push(entry.command.clone());
        args.extend(entry.args.iter().cloned());
    } else {
        args.push(entry.url.clone());
        for (key, value) in &entry.headers {
            args.push("--header".into());
            args.push(format!("{key}: {value}"));
        }
    }
    let output = run_agent_cli(cli, &args)?;
    if !output.status.success() {
        return Err(format!(
            "配置 {} MCP 失败：{}",
            agent_label(agent),
            cli_detail(&output)
        ));
    }
    Ok(())
}

pub(super) fn apply_equip(agent: &str, entry: &McpCatalogEntry) -> Result<(), String> {
    validate_configuration(entry)?;
    if agent == "claude_cli" || agent.starts_with("codex") {
        cli_equip(agent, entry)
    } else if agent == "dsh" {
        let server = crate::dsh_mcp::DshMcpServer::from_catalog(entry)?;
        crate::dsh_mcp::write_server(&server)
    } else {
        write_json_entry(agent, &entry.name, &agent_entry_value(agent, entry))
    }
}

pub(super) fn apply_unequip(agent: &str, name: &str) -> Result<(), String> {
    if agent == "claude_cli" || agent.starts_with("codex") {
        let cli = if agent.starts_with("codex") {
            "codex"
        } else {
            "claude"
        };
        let output = run_agent_cli(cli, &["mcp".into(), "remove".into(), name.to_string()])?;
        if !output.status.success() {
            return Err(format!(
                "移除 {} MCP 失败：{}",
                agent_label(agent),
                cli_detail(&output)
            ));
        }
        Ok(())
    } else if agent == "dsh" {
        crate::dsh_mcp::remove_server(name)
    } else {
        remove_json_entry(agent, name)
    }
}
