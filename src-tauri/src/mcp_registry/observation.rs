//! MCP stdio observation control plane: manifests, probe publication, transition recovery, and status.

use super::*;
use crate::mcp_probe_protocol::{merge_runtime, ProbeGeneration, ProbeRuntime};
use crate::memory_mcp::{servers_map, servers_map_mut};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

// ── MCP stdio observation control plane ────────────────────────────────────

/// The relay receives only an opaque id. Its original command and environment
/// come from the catalog after checking the pinned fingerprint; the manifest
/// therefore never duplicates credentials in a separate, less protected file.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct ObservationManifest {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) agent: String,
    pub(super) config_path: PathBuf,
    pub(super) fingerprint: String,
    pub(super) proxy_command: String,
    #[serde(default)]
    pub(super) relay_command: Option<String>,
    #[serde(default)]
    pub(super) relay_runtime: Option<ProbeRuntime>,
    #[serde(default)]
    pub(super) previous_proxy_command: Option<String>,
    #[serde(default)]
    pub(super) previous_relay_command: Option<String>,
    #[serde(default)]
    pub(super) omitted_args: bool,
    pub(super) phase: String, // preparing | active | recovery
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct McpObservationStatus {
    pub name: String,
    pub agent: String,
    pub state: String,
    pub active_connections: i64,
    pub probe_version: Option<String>,
    pub pending_probe_connections: i64,
    pub probe_update_error: Option<String>,
}

pub struct RelayLaunch {
    pub server_name: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub runtime_digest: Option<String>,
}

pub(super) fn observation_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

pub(crate) struct ObservationWriteGuard<'a> {
    _local: std::sync::MutexGuard<'a, ()>,
    _file: std::fs::File,
}

pub(super) fn control_file_lock(root: &Path, timeout: std::time::Duration) -> Result<std::fs::File, String> {
    std::fs::create_dir_all(root).map_err(|_| "MCP 控制目录不可用")?;
    let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false)
        .open(root.join(".writer.lock")).map_err(|_| "MCP 控制锁不可用")?;
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) if std::time::Instant::now() < deadline =>
                std::thread::sleep(std::time::Duration::from_millis(10)),
            Err(std::fs::TryLockError::WouldBlock) => return Err("MCP 控制层忙，请稍后重试".into()),
            Err(std::fs::TryLockError::Error(_)) => return Err("MCP 控制锁不可用".into()),
        }
    }
}

pub(crate) fn lock_observation_writes() -> Result<ObservationWriteGuard<'static>, String> {
    let local = observation_lock().lock().map_err(|_| "MCP observation 锁不可用")?;
    let file = control_file_lock(&observation_root()?, std::time::Duration::from_secs(2))?;
    Ok(ObservationWriteGuard { _local: local, _file: file })
}

pub(super) fn physical_target(agent: &str) -> &str {
    if matches!(agent, "codex_cli" | "codex_desktop") { "codex_cli" } else { agent }
}

pub(super) fn observation_root() -> Result<PathBuf, String> {
    crate::app_paths::config_root().map(|dir| dir.join("mcp-observation"))
}

/// 旧版本曾允许对共享记忆 MCP（agent-manager-memory）启用观测：配置被包成
/// relay 代理，而记忆服务器不在 MCP 目录里，应用换代后 assignment 无法再
/// 解析，客户端便断连，且状态页永远卡在「配置已变化」。这些遗留观测一律
/// 退役——把配置节点恢复为稳定启动器直连，再删除观测状态。共享记忆的调用
/// 统计由服务端自己记录，不需要也不允许观测（见 `mcp_observation_set`）。
/// Restore only orphaned shared-memory relays installed by this application's launcher.
/// A live assignment stays untouched, as does any relay whose provenance is unclear.
pub(crate) fn repair_orphaned_memory_relay(agent: &str, launcher: &str) -> Result<(), String> {
    if !matches!(agent, "claude_desktop" | "kimi" | "qoder" | "workbuddy" | "minimax" | "zcode" | "gemini" | "antigravity") {
        return Ok(());
    }
    let _guard = lock_observation_writes()?;
    let path = observation_config_path(agent)?;
    if !path.is_file() { return Ok(()); }
    let found = std::iter::once(MEMORY_SERVER_NAME)
        .chain(LEGACY_MEMORY_SERVER_NAMES.iter().copied())
        .find_map(|server_name| {
            read_observation_node(agent, &path, server_name)
                .transpose()
                .map(|res| res.map(|node| (server_name, node)))
        })
        .transpose()?;
    let Some((matched_name, current)) = found else { return Ok(()) };
    let Some(args) = current.get("args").and_then(Value::as_array) else { return Ok(()) };
    if args.len() != 2 || args[0] != "--mcp-relay" { return Ok(()); }
    let Some(id) = args[1].as_str().filter(|id| uuid::Uuid::parse_str(id).is_ok()) else { return Ok(()) };
    let Some(command) = current.get("command").and_then(Value::as_str) else { return Ok(()) };
    let registered = Path::new(launcher);
    let proxy = Path::new(command);
    let owned_launcher = proxy.parent() == registered.parent()
        && proxy.file_name().and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("mcp-launcher-") && name.ends_with(".exe"));
    if !owned_launcher || observation_root()?.join(format!("{id}.json")).exists() {
        return Ok(());
    }
    let manifest = ObservationManifest {
        relay_runtime: None,
        id: id.to_string(), name: matched_name.into(), agent: agent.into(),
        config_path: path, fingerprint: String::new(), proxy_command: command.into(),
        relay_command: None, previous_proxy_command: None, previous_relay_command: None, omitted_args: false,
        phase: "recovery".into(),
    };
    let replacement = crate::memory_mcp::file_server_entry(agent, launcher);
    patch_observation_node(&manifest, &current, &replacement)
}

pub(crate) fn prepare_memory_observation_install(agent: &str) -> Result<(), String> {
    let _guard = lock_observation_writes()?;
    retire_memory_observation(agent);
    Ok(())
}

pub(super) fn retire_memory_observation(agent: &str) {
    let Ok(manifests) = observation_manifests() else { return };
    for manifest in manifests {
        if manifest.agent != physical_target(agent) { continue; }
        if !is_memory_server_name(&manifest.name) { continue; }
        let Ok(launcher) = crate::memory_mcp::registered_command() else { continue };
        let mut node = crate::memory_mcp::file_server_entry(&manifest.agent, &launcher);
        if manifest.agent.starts_with("codex") {
            if let Some(fields) = node.as_object_mut() { fields.remove("description"); }
        }
        if observation_config_path(&manifest.agent).ok().as_ref() != Some(&manifest.config_path)
            || crate::telemetry_store::shared_store()
                .and_then(|store| store.proxy_active_connections(&manifest.id).ok()) != Some(0)
            || fallback_connections(&manifest.id) > 0 { continue; }
        let current = read_observation_node(&manifest.agent, &manifest.config_path, &manifest.name);
        match current {
            Ok(Some(current)) if proxy_matches(&current, &manifest) => {
                if patch_observation_node(&manifest, &current, &node).is_err() { continue; }
            }
            Ok(Some(current)) if current == node => {},
            _ => continue,
        }
        let _ = remove_observation(&manifest);
    }
}

pub(super) fn observation_manifests() -> Result<Vec<ObservationManifest>, String> {
    observation_manifests_at(&observation_root()?)
}

pub(super) fn observation_manifests_at(root: &Path) -> Result<Vec<ObservationManifest>, String> {
    let files = match std::fs::read_dir(root) {
        Ok(files) => files,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err("读取 MCP observation 状态失败".into()),
    };
    let mut manifests = Vec::new();
    for file in files {
        let file = file.map_err(|_| "读取 MCP observation 状态失败")?;
        if file.path().extension().is_some_and(|ext| ext == "json") {
            if file.file_type().map_err(|_| "读取 MCP observation 状态失败")?.is_symlink() {
                return Err("MCP observation 状态路径无效".into());
            }
            let bytes = std::fs::read(file.path()).map_err(|_| "读取 MCP observation 状态失败")?;
            let manifest: ObservationManifest = serde_json::from_slice(&bytes)
                .map_err(|_| "MCP observation 状态已损坏，请手动恢复")?;
            if uuid::Uuid::parse_str(&manifest.id).is_err()
                || file.file_name().to_string_lossy() != format!("{}.json", manifest.id)
                || !matches!(manifest.phase.as_str(), "preparing" | "active" | "recovery")
            {
                return Err("MCP observation 状态已损坏，请手动恢复".into());
            }
            manifests.push(manifest);
        }
    }
    Ok(manifests)
}

pub(super) fn save_observation(manifest: &ObservationManifest) -> Result<(), String> {
    let root = observation_root()?;
    std::fs::create_dir_all(&root).map_err(|_| "无法创建 MCP observation 状态目录")?;
    save_observation_at(&root.join(format!("{}.json", manifest.id)), manifest)
}

pub(super) fn save_observation_at(path: &Path, manifest: &ObservationManifest) -> Result<(), String> {
    let mut next = manifest.clone();
    match std::fs::read(path) {
        Ok(bytes) => {
            let current: ObservationManifest = serde_json::from_slice(&bytes).map_err(|_| "MCP observation 状态已损坏")?;
            if current.id != next.id || current.name != next.name || current.agent != next.agent {
                return Err("MCP observation 绑定已变化".into());
            }
            next.relay_runtime = merge_runtime(next.relay_runtime.as_ref(), current.relay_runtime.as_ref())
                .map_err(str::to_string)?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {},
        Err(_) => return Err("MCP observation 状态不可读".into()),
    }
    if let Some(runtime) = &next.relay_runtime {
        next.relay_command = Some(runtime.preferred_generation().map_err(str::to_string)?.command.clone());
    }
    let parent = path.parent().ok_or("MCP observation 目录无效")?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent).map_err(|_| "无法准备 MCP observation 状态")?;
    serde_json::to_writer(&mut temporary, &next).map_err(|_| "无法编码 MCP observation 状态")?;
    use std::io::Write;
    temporary.flush().map_err(|_| "无法保存 MCP observation 状态")?;
    temporary.as_file().sync_all().map_err(|_| "无法保存 MCP observation 状态")?;
    temporary.persist(path).map_err(|_| "无法保存 MCP observation 状态")?;
    Ok(())
}

pub(super) fn remove_observation(manifest: &ObservationManifest) -> Result<(), String> {
    remove_observation_at(&observation_root()?, manifest)
}

pub(super) fn remove_observation_at(root: &Path, manifest: &ObservationManifest) -> Result<(), String> {
    std::fs::remove_file(root.join(format!("{}.json", manifest.id)))
        .map_err(|_| "无法移除 MCP observation 状态".into())
}

pub(super) fn observation_canonical(agent: &str, entry: &McpCatalogEntry) -> Value {
    let mut value = agent_entry_value(agent, entry);
    if agent.starts_with("codex") { value.as_object_mut().unwrap().remove("description"); }
    value
}

pub(super) fn observation_fingerprint(agent: &str, entry: &McpCatalogEntry) -> String {
    let canonical = observation_canonical(agent, entry);
    let bytes = serde_json::to_vec(&canonical).unwrap_or_default();
    format!("{:x}", Sha256::digest(bytes))
}

pub(super) fn observation_config_path(agent: &str) -> Result<PathBuf, String> {
    if agent.starts_with("codex") {
        codex_config_path().ok_or_else(|| "无法定位 Codex MCP 配置".into())
    } else {
        json_config_path(agent)?.ok_or_else(|| "无法定位 Agent MCP 配置".into())
    }
}

pub(super) fn proxy_entry(manifest: &ObservationManifest) -> Value {
    let mut value = json!({"command": manifest.proxy_command, "args": ["--mcp-relay", manifest.id]});
    if manifest.agent == "minimax" {
        value["type"] = json!("stdio");
        value["enabled"] = json!(true);
    }
    value
}

pub(super) fn previous_observation_endpoint(manifest: &ObservationManifest) -> Option<ObservationManifest> {
    let mut previous = manifest.clone();
    previous.proxy_command = manifest.previous_proxy_command.clone()?;
    previous.relay_command = manifest.previous_relay_command.clone();
    Some(previous)
}

pub(super) fn is_observation_proxy_node(value: &Value) -> bool {
    value.get("args").and_then(Value::as_array)
        .is_some_and(|args| args.first().is_some_and(|arg| arg == "--mcp-relay"))
}

pub(super) fn proxy_matches(value: &Value, manifest: &ObservationManifest) -> bool {
    value_equal(value, &proxy_entry(manifest))
}

/// Keep the pinned fingerprint exact: normalization is for comparing direct
/// configurations, never for silently changing a running relay's upstream.
pub(super) fn observation_matches_entry(manifest: &ObservationManifest, entry: &McpCatalogEntry, node: &Value) -> bool {
    manifest.phase == "active" && normalize_transport(&entry.transport) == "stdio"
        && observation_fingerprint(&manifest.agent, entry) == manifest.fingerprint
        && entry.assigned_agents.iter().any(|agent| physical_target(agent) == manifest.agent)
        && proxy_matches(node, manifest)
}

pub(super) fn canonical_for_manifest(manifest: &ObservationManifest, entry: &McpCatalogEntry) -> Value {
    let mut canonical = observation_canonical(&manifest.agent, entry);
    if manifest.omitted_args { canonical.as_object_mut().unwrap().remove("args"); }
    canonical
}

pub(super) fn canonical_matches(agent: &str, entry: &McpCatalogEntry, value: &Value) -> bool {
    // Exact equality avoids losing optional fields and custom behavior.
    let canonical = observation_canonical(agent, entry);
    if value_equal(value, &canonical) { return true; }
    // Codex CLI commonly omits args when empty. Record that shape so disable
    // restores the exact original JSON/TOML value.
    if agent.starts_with("codex") && entry.args.is_empty() {
        let mut omitted = canonical;
        omitted.as_object_mut().unwrap().remove("args");
        return value_equal(value, &omitted);
    }
    false
}

pub(super) fn read_observation_node(agent: &str, path: &Path, name: &str) -> Result<Option<Value>, String> {
    if agent.starts_with("codex") {
        let text = std::fs::read_to_string(path).map_err(|_| "读取 Codex MCP 配置失败")?;
        let config: toml::Table = text.parse().map_err(|_| "Codex MCP 配置 TOML 损坏")?;
        let node = config.get("mcp_servers").and_then(|value| value.as_table()).and_then(|servers| servers.get(name));
        node.map(|node| serde_json::to_value(node).map_err(|_| "Codex MCP 配置转换失败".into())).transpose()
    } else {
        let config = read_json_config(path)?;
        Ok(servers_map(&config, agent).and_then(|servers| servers.get(name)).cloned())
    }
}

pub(super) fn toml_header_path(line: &str) -> Option<Vec<String>> {
    let header = line.trim();
    if !header.starts_with('[') || header.starts_with("[[") || !header.ends_with(']') { return None; }
    let sample = format!("{header}\n_observation_probe = true\n");
    let parsed: toml::Table = sample.parse().ok()?;
    let mut table = &parsed;
    let mut path = Vec::new();
    loop {
        if table.contains_key("_observation_probe") { return Some(path); }
        let (key, child) = table.iter().next()?;
        path.push(key.clone());
        table = child.as_table()?;
    }
}

pub(super) fn toml_literal(value: &str) -> String { toml::Value::String(value.to_string()).to_string() }

pub(super) fn codex_node_lines(manifest: &ObservationManifest, node: &Value) -> Result<String, String> {
    let command = node.get("command").and_then(Value::as_str).ok_or("MCP command 格式无效")?;
    let mut lines = format!("[mcp_servers.{}]\ncommand = {}\n", toml_literal(&manifest.name), toml_literal(command));
    if let Some(args) = node.get("args") {
        let args = args.as_array().ok_or("MCP args 格式无效")?;
        let args: Option<Vec<String>> = args.iter().map(|arg| arg.as_str().map(toml_literal)).collect();
        lines.push_str(&format!("args = [{}]\n", args.ok_or("MCP args 格式无效")?.join(", ")));
    }
    if let Some(env) = node.get("env") {
        let env = env.as_object().ok_or("MCP env 格式无效")?;
        let fields: Option<Vec<String>> = env.iter().map(|(key, value)|
            value.as_str().map(|value| format!("{} = {}", toml_literal(key), toml_literal(value)))
        ).collect();
        lines.push_str(&format!("env = {{ {} }}\n", fields.ok_or("MCP env 格式无效")?.join(", ")));
    }
    Ok(lines)
}

pub(super) fn patch_codex_node(text: &str, manifest: &ObservationManifest, replacement: &Value) -> Result<String, String> {
    // Locate a dedicated [mcp_servers.name] section and all of its child
    // tables; preserve every byte outside that section (including comments).
    let mut offset = 0;
    let mut start = None;
    let mut end = None;
    let mut in_target = false;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            let path = toml_header_path(trimmed).ok_or("Codex MCP 表头不受支持，请手动恢复")?;
            let target = path.len() >= 2 && path[0] == "mcp_servers" && path[1] == manifest.name;
            if target && start.is_none() {
                if path.len() != 2 { return Err("Codex MCP 表头不受支持，请手动恢复".into()); }
                start = Some(offset);
            } else if in_target && !target && end.is_none() {
                end = Some(offset);
            } else if target && end.is_some() {
                return Err("Codex MCP 表分散，无法安全修改".into());
            }
            in_target = target;
        }
        offset += line.len();
    }
    let start = start.ok_or("Codex MCP 必须使用独立服务器表，无法安全修改")?;
    let end = end.unwrap_or(text.len());
    let mut next = String::with_capacity(text.len() + 128);
    next.push_str(&text[..start]);
    next.push_str(&codex_node_lines(manifest, replacement)?);
    if text[start..end].ends_with("\n\n") {
        next.push('\n');
    }
    next.push_str(&text[end..]);
    next.parse::<toml::Table>().map_err(|_| "Codex MCP 修改未通过 TOML 验证")?;
    Ok(next)
}

pub(super) fn atomic_observation_write(path: &Path, text: &str) -> Result<(), String> {
    let parent = path.parent().ok_or("MCP 配置目录无效")?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)
        .map_err(|_| "无法准备 MCP 配置更新")?;
    use std::io::Write;
    let permissions = std::fs::metadata(path).map_err(|_| "无法读取 MCP 配置权限")?.permissions();
    temporary.as_file().set_permissions(permissions).map_err(|_| "无法保持 MCP 配置权限")?;
    temporary.write_all(text.as_bytes()).map_err(|_| "无法写入 MCP 配置更新")?;
    temporary.as_file().sync_all().map_err(|_| "无法同步 MCP 配置更新")?;
    temporary.persist(path).map_err(|_| "无法提交 MCP 配置更新")?;
    Ok(())
}

pub(super) fn patch_observation_node(manifest: &ObservationManifest, expected: &Value, replacement: &Value) -> Result<(), String> {
    let path = &manifest.config_path;
    for _ in 0..3 {
        let original = std::fs::read_to_string(path).map_err(|_| "读取 MCP 配置失败")?;
        let next = if manifest.agent.starts_with("codex") {
            let config: toml::Table = original.parse().map_err(|_| "Codex MCP 配置 TOML 损坏")?;
            let current = config.get("mcp_servers").and_then(toml::Value::as_table)
                .and_then(|servers| servers.get(&manifest.name))
                .map(|node| serde_json::to_value(node).map_err(|_| "Codex MCP 配置转换失败".to_string()))
                .transpose()?;
            if current.as_ref() != Some(expected) { return Err("MCP 配置已漂移，未覆盖用户修改".into()); }
            patch_codex_node(&original, manifest, replacement)?
        } else {
            let mut config = parse_json_config(&original)?;
            let servers = servers_map_mut(&mut config, &manifest.agent)?;
            if servers.get(&manifest.name) != Some(expected) { return Err("MCP 配置已漂移，未覆盖用户修改".into()); }
            servers.insert(manifest.name.clone(), replacement.clone());
            serde_json::to_string_pretty(&config).map_err(|_| "无法编码 MCP 配置".to_string())?
        };
        if std::fs::read_to_string(path).map_err(|_| "读取 MCP 配置失败")? != original { continue; }
        atomic_observation_write(path, &next)?;
        let installed = read_observation_node(&manifest.agent, path, &manifest.name)?;
        if installed.as_ref() != Some(replacement) { return Err("MCP 配置更新验证失败".into()); }
        return Ok(());
    }
    Err("MCP 配置在更新时持续变化，请重试".into())
}

pub(super) fn activate_observation_node(manifest: &ObservationManifest, canonical: &Value, mut pause: impl FnMut()) -> Result<(), String> {
    let proxy = proxy_entry(manifest);
    for attempt in 0..2 {
        patch_observation_node(manifest, canonical, &proxy)?;
        for _ in 0..3 {
            pause();
            let current = read_observation_node(&manifest.agent, &manifest.config_path, &manifest.name)?;
            if current.as_ref() == Some(&proxy) { continue; }
            if current.as_ref() == Some(canonical) {
                if attempt == 0 { break; }
                return Err("MCP 配置被反复恢复为原命令，观测未启用".into());
            }
            return Err("MCP 配置已变化，未覆盖用户修改".into());
        }
        // Only retry a node that reverted exactly to its recorded original.
        if read_observation_node(&manifest.agent, &manifest.config_path, &manifest.name)?.as_ref() == Some(&proxy) {
            return Ok(());
        }
    }
    Err("MCP 配置被反复恢复为原命令，观测未启用".into())
}

pub(super) fn activate_ready_observation(
    manifest: &ObservationManifest, canonical: &Value,
    mut save: impl FnMut(&ObservationManifest) -> Result<(), String>, pause: impl FnMut(),
) -> Result<(), String> {
    // Client watchers can spawn the launcher immediately after the config write.
    // Its manifest must already be resolvable before that entry becomes visible.
    let mut ready = manifest.clone();
    ready.phase = "active".into();
    save(&ready)?;
    activate_observation_node(&ready, canonical, pause)
}

pub(super) fn activate_observation(manifest: &ObservationManifest, canonical: &Value) -> Result<(), String> {
    activate_ready_observation(manifest, canonical, save_observation, wait_for_client)
}

pub(super) fn wait_for_client() {
    std::thread::sleep(std::time::Duration::from_millis(120));
}

// The caller owns the observation write lock and resolves the client and
// launcher paths. Keep the on-disk transition independent of the global store.
pub(super) fn enable_new_observation(
    mut manifest: ObservationManifest, entry: &McpCatalogEntry,
    mut save: impl FnMut(&ObservationManifest) -> Result<(), String>,
    remove: impl FnOnce(&ObservationManifest) -> Result<(), String>, pause: impl FnMut(),
) -> Result<ObservationManifest, String> {
    let read = || read_observation_node(&manifest.agent, &manifest.config_path, &manifest.name);
    let current = read()?.ok_or("源 Agent 中的 MCP 已不存在")?;
    if !canonical_matches(&manifest.agent, entry, &current) {
        return Err("MCP 配置与目录不一致，未启用观察".into());
    }
    manifest.omitted_args = current.get("args").is_none();
    save(&manifest)?;
    if let Err(error) = activate_ready_observation(&manifest, &current, save, pause) {
        // Keep uncertain states recoverable; remove only a never-published binding.
        if read().ok().flatten().as_ref() == Some(&current) { remove(&manifest)?; }
        return Err(error);
    }
    // Readiness was persisted before publishing the client entry.
    manifest.phase = "active".into();
    Ok(manifest)
}

pub(super) fn restore_and_remove_observation(
    manifest: &ObservationManifest, entry: &McpCatalogEntry,
    save: impl FnMut(&ObservationManifest) -> Result<(), String>,
    remove: impl FnOnce(&ObservationManifest) -> Result<(), String>,
) -> Result<(), String> {
    restore_observation_node(manifest, entry, save)?;
    remove(manifest)
}

pub(super) fn observation_catalog() -> Result<Vec<McpCatalogEntry>, String> {
    if crate::telemetry_store::shared_store().is_some() { read_catalog() }
    else {
        // The --mcp-relay process does not initialize Tauri's shared store.
        // Its read only lookup uses a separate connection to the same database.
        let store = crate::telemetry_store::TelemetryStore::new()
            .map_err(|_| "无法读取 MCP 目录")?;
        let conn = store.conn.lock().map_err(|_| "MCP 数据库锁不可用")?;
        read_setting(&conn, MCP_CATALOG_SETTING_KEY)?.ok_or_else(|| "MCP 目录缺失".into())
    }
}

pub fn relay_launch(assignment_id: &str) -> Result<RelayLaunch, String> {
    let id = uuid::Uuid::parse_str(assignment_id).map_err(|_| "MCP relay id 无效")?;
    let path = observation_root()?.join(format!("{id}.json"));
    let metadata = std::fs::symlink_metadata(&path).map_err(|_| "MCP relay assignment 不可读")?;
    if !metadata.is_file() || metadata.file_type().is_symlink() { return Err("MCP relay assignment 路径无效".into()); }
    let manifest: ObservationManifest = serde_json::from_slice(&std::fs::read(&path).map_err(|_| "MCP relay assignment 不可读")?)
        .map_err(|_| "MCP relay assignment 无效")?;
    if manifest.id != id.to_string() { return Err("MCP relay assignment id 不一致".into()); }
    if manifest.phase != "active" { return Err("MCP relay assignment 尚未就绪".into()); }
    if manifest.relay_command.is_some() {
        let fallback = crate::mcp_fallback_resolver::resolve_fallback_for_relay(assignment_id)
            .map_err(|_| "MCP relay assignment 已变化".to_string())?;
        let expected = std::fs::canonicalize(&fallback.relay_command)
            .map_err(|_| "MCP relay 程序不可用")?;
        if std::env::current_exe().and_then(std::fs::canonicalize).map_err(|_| "MCP relay 程序不可用")? != expected {
            return Err("MCP relay 程序已变化".into());
        }
        return Ok(RelayLaunch { server_name: manifest.name, command: fallback.command, args: fallback.args, env: fallback.env, runtime_digest: fallback.runtime_digest });
    }
    let entry = find_entry(&observation_catalog()?, &manifest.name)
        .map_err(|_| "MCP relay 原始配置已缺失")?;
    if !entry.assigned_agents.iter().any(|agent| physical_target(agent) == manifest.agent) {
        return Err("MCP relay 装备状态已改变".into());
    }
    if observation_fingerprint(&manifest.agent, &entry) != manifest.fingerprint
        || normalize_transport(&entry.transport) != "stdio"
    { return Err("MCP relay 原始配置已改变".into()); }
    if observation_config_path(&manifest.agent)? != manifest.config_path
        || !read_observation_node(&manifest.agent, &manifest.config_path, &manifest.name)?
            .as_ref().is_some_and(|node| proxy_matches(node, &manifest))
    { return Err("MCP relay 配置已漂移".into()); }
    Ok(RelayLaunch { server_name: entry.name, command: entry.command, args: entry.args, env: entry.env, runtime_digest: None })
}

pub(super) fn guarded_observation(name: &str, agent: Option<&str>) -> Result<ObservationWriteGuard<'static>, String> {
    let guard = lock_observation_writes()?;
    retire_detached_observations(&read_catalog()?)?;
    if observation_manifests()?.iter().any(|manifest| manifest.name == name &&
        agent.is_none_or(|agent| physical_target(agent) == manifest.agent)) {
        return Err("MCP 正在观察或等待恢复，请先关闭观察".into());
    }
    Ok(guard)
}

pub(super) fn probe_now_ms() -> Result<u64, String> {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .ok().and_then(|time| u64::try_from(time.as_millis()).ok()).ok_or_else(|| "probe_clock_unavailable".into())
}

pub(crate) fn has_probe_observations() -> Result<bool, String> {
    Ok(observation_manifests()?.iter().any(|m| m.phase == "active" && m.relay_command.is_some()
        && !is_memory_server_name(&m.name)))
}

pub(super) fn prepare_probe_publication(
    manifest: &ObservationManifest, candidate: &ProbeGeneration, now_ms: u64,
) -> Result<Option<ObservationManifest>, String> {
    let legacy = manifest.relay_command.as_deref().filter(|path|
        crate::mcp_probe_protocol::digest_from_path(Path::new(path)).is_ok());
    let runtime = ProbeRuntime::publish(manifest.relay_runtime.as_ref(), legacy, candidate, now_ms)
        .map_err(str::to_string)?;
    let Some(runtime) = runtime else {
        // Heal only the legacy pointer alias, never the client or upstream.
        if let Some(runtime) = &manifest.relay_runtime {
            let preferred = &runtime.preferred_generation().map_err(str::to_string)?.command;
            if manifest.relay_command.as_ref() != Some(preferred) {
                let mut next = manifest.clone(); next.relay_command = Some(preferred.clone());
                return Ok(Some(next));
            }
        }
        return Ok(None);
    };
    let mut next = manifest.clone();
    next.relay_command = Some(runtime.preferred_generation().map_err(str::to_string)?.command.clone());
    next.relay_runtime = Some(runtime);
    Ok(Some(next))
}

pub(super) fn publish_probe_manifest(
    manifest: &ObservationManifest, entry: &McpCatalogEntry, candidate: &ProbeGeneration, now_ms: u64,
    mut save: impl FnMut(&ObservationManifest) -> Result<(), String>,
) -> Result<bool, String> {
    if manifest.phase != "active" || manifest.fingerprint != observation_fingerprint(&manifest.agent, entry)
        || normalize_transport(&entry.transport) != "stdio"
        || !entry.assigned_agents.iter().any(|agent| physical_target(agent) == manifest.agent) {
        return Err("probe_binding_changed".into());
    }
    let next = prepare_probe_publication(manifest, candidate, now_ms)?;
    let Some(next) = next else { return Ok(false) };
    let node = read_observation_node(&manifest.agent, &manifest.config_path, &manifest.name)?;
    if !node.as_ref().is_some_and(|node| proxy_matches(node, manifest)) {
        return Err("probe_client_drifted".into());
    }
    save(&next)?;
    Ok(true)
}

pub(super) fn probe_catalog_snapshot() -> Result<Vec<McpCatalogEntry>, String> {
    let root = observation_root()?;
    let path = root.parent().ok_or("probe_catalog_unavailable")?.join("telemetry.sqlite3");
    let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| "probe_catalog_unavailable")?;
    conn.busy_timeout(std::time::Duration::from_millis(500)).map_err(|_| "probe_catalog_unavailable")?;
    let migration = read_setting::<CatalogMigration>(&conn, MCP_MIGRATION_SETTING_KEY)
        .map_err(|_| "probe_catalog_invalid")?;
    if !migration.is_some_and(|migration| migration.completed) { return Err("probe_catalog_not_ready".into()); }
    read_setting(&conn, MCP_CATALOG_SETTING_KEY).map_err(|_| "probe_catalog_invalid".to_string())?
        .ok_or_else(|| "probe_catalog_unavailable".into())
}

pub(crate) fn publish_probe_candidate(candidate: &ProbeGeneration) -> Result<crate::mcp_probe_updater::UpdateReport, String> {
    let root = observation_root()?;
    let relays = root.parent().ok_or("probe_directory_invalid")?.join("mcp-relays");
    crate::mcp_probe_protocol::verify_file(&candidate.command, &candidate.digest, &relays).map_err(str::to_string)?;
    let _guard = lock_observation_writes()?;
    let catalog = probe_catalog_snapshot()?;
    let manifests = observation_manifests()?;
    let now = probe_now_ms()?;
    let mut report = crate::mcp_probe_updater::UpdateReport::default();
    for manifest in manifests {
        if manifest.phase != "active" || manifest.relay_command.is_none()
            || is_memory_server_name(&manifest.name) { continue; }
        let result = (|| -> Result<(), String> {
            if catalog.iter().filter(|entry| entry.name == manifest.name).count() != 1 {
                return Err("probe_catalog_ambiguous".into());
            }
            let entry = find_entry(&catalog, &manifest.name)?;
            crate::mcp_fallback_resolver::verify_client_path(&manifest.agent, &manifest.config_path)?;
            let node = read_observation_node(&manifest.agent, &manifest.config_path, &manifest.name)?.ok_or("probe_client_missing")?;
            let launchers = root.parent().ok_or("probe_directory_invalid")?.join("mcp-launchers");
            let owned = owned_observation_proxy(&manifest.agent, &entry, &manifest.config_path, &node, &launchers)?;
            if owned.id != manifest.id || owned.proxy_command != manifest.proxy_command { return Err("probe_client_drifted".into()); }
            if publish_probe_manifest(&manifest, &entry, candidate, now, save_observation)? { report.published += 1; }
            Ok(())
        })();
        if let Err(reason) = result { report.errors.insert(manifest.id, reason); }
    }
    Ok(report)
}

pub(super) fn recover_upgrade(manifest: &ObservationManifest, catalog: &[McpCatalogEntry], allow_config_write: bool) -> Result<ObservationManifest, String> {
    if !matches!(manifest.phase.as_str(), "preparing" | "active") {
        return Ok(manifest.clone());
    }
    if manifest.previous_proxy_command.is_none() {
        return if allow_config_write { recover_drifted_proxy(manifest, catalog) } else { Ok(manifest.clone()) };
    }
    let entry = find_entry(catalog, &manifest.name)?;
    if manifest.fingerprint != observation_fingerprint(&manifest.agent, &entry)
        || normalize_transport(&entry.transport) != "stdio"
        || !entry.assigned_agents.iter().any(|agent| physical_target(agent) == manifest.agent)
        || !manifest.config_path.is_absolute()
        || manifest.config_path != observation_config_path(&manifest.agent)? {
        return Err("MCP 原始配置已变化，无法恢复代理升级".into());
    }
    let current = read_observation_node(&manifest.agent, &manifest.config_path, &manifest.name)?;
    // Direct configurations belong to explicit retry/disable, not auto-recovery.
    if current.as_ref() == Some(&canonical_for_manifest(manifest, &entry)) { return Ok(manifest.clone()); }
    let recovered = match recover_upgrade_node(manifest, current.as_ref()) {
        Ok(recovered) => recovered,
        // Unrecorded client-node replacement requires an explicit retry. A
        // status refresh must not switch the launch command behind a client.
        Err(_) if allow_config_write => return recover_drifted_proxy(manifest, catalog),
        Err(error) => return Err(error),
    };
    if &recovered != manifest {
        ensure_observation_idle(&manifest.id)?;
        save_observation(&recovered)?;
    }
    Ok(recovered)
}

/// A stale client can write back a proxy node from an older generation of
/// the same assignment UUID — including generations this manifest never
/// recorded (fresh assignments keep no previous pair). The node is still
/// provably application-owned (exact shape, managed hash-named launcher),
/// so converge it forward to the current endpoints instead of leaving the
/// assignment permanently unresolvable. The old launcher itself is never
/// adopted: its generation's relay pairing is unknown.
pub(super) fn recover_drifted_proxy(manifest: &ObservationManifest, catalog: &[McpCatalogEntry]) -> Result<ObservationManifest, String> {
    if manifest.phase != "active"
        || manifest.relay_command.as_ref().is_none_or(|command| command.is_empty()) {
        return Ok(manifest.clone());
    }
    let entry = match find_entry(catalog, &manifest.name) {
        Ok(entry) => entry,
        Err(_) => return Ok(manifest.clone()),
    };
    if manifest.fingerprint != observation_fingerprint(&manifest.agent, &entry)
        || normalize_transport(&entry.transport) != "stdio"
        || !entry.assigned_agents.iter().any(|agent| physical_target(agent) == manifest.agent)
        || !manifest.config_path.is_absolute()
        || manifest.config_path != observation_config_path(&manifest.agent)? {
        return Ok(manifest.clone());
    }
    let current = read_observation_node(&manifest.agent, &manifest.config_path, &manifest.name)?;
    let Some(current) = current else { return Ok(manifest.clone()) };
    if proxy_matches(&current, manifest) { return Ok(manifest.clone()); }
    // Direct configurations and custom nodes belong to explicit retry/disable;
    // only an application-owned proxy of this very assignment converges.
    if current == canonical_for_manifest(manifest, &entry) || !is_observation_proxy_node(&current) {
        return Ok(manifest.clone());
    }
    let launchers = observation_root()?
        .parent().ok_or("MCP observation 目录无效")?
        .join("mcp-launchers");
    let owned = match owned_observation_proxy(&manifest.agent, &entry, &manifest.config_path, &current, &launchers) {
        Ok(owned) => owned,
        Err(_) => return Ok(manifest.clone()),
    };
    if owned.id != manifest.id { return Ok(manifest.clone()); }
    ensure_observation_idle(&manifest.id)?;
    patch_observation_node(manifest, &current, &proxy_entry(manifest))?;
    Ok(manifest.clone())
}

pub(super) fn recover_upgrade_node(manifest: &ObservationManifest, current: Option<&Value>) -> Result<ObservationManifest, String> {
    let mut active = manifest.clone();
    active.phase = "active".into();
    // Relay-only upgrades have identical proxy nodes: prefer the new relay.
    if current == Some(&proxy_entry(manifest)) { return Ok(active); }
    if let Some(mut previous) = previous_observation_endpoint(manifest) {
        if current == Some(&proxy_entry(&previous)) {
            previous.phase = "active".into();
            previous.previous_proxy_command = Some(manifest.proxy_command.clone());
            previous.previous_relay_command = manifest.relay_command.clone();
            if manifest.relay_runtime.is_some() { previous.relay_command = manifest.relay_command.clone(); }
            return Ok(previous);
        }
    }
    Err("MCP 配置已漂移，无法恢复代理升级".into())
}

pub(super) fn require_idle_observation(active: Option<i64>, fallback: Result<i64, String>) -> Result<(), String> {
    if active != Some(0) || fallback? != 0 {
        return Err("MCP 仍有活动连接或连接状态未知，请断开后重试".into());
    }
    Ok(())
}

pub(super) fn ensure_observation_idle(assignment_id: &str) -> Result<(), String> {
    let active = crate::telemetry_store::shared_store()
        .and_then(|store| store.proxy_active_connections(assignment_id).ok());
    require_idle_observation(active, checked_fallback_connections(assignment_id))
}

pub(super) fn fallback_connections(assignment_id: &str) -> i64 {
    checked_fallback_connections(assignment_id).unwrap_or(0)
}

pub(super) fn checked_fallback_connections(assignment_id: &str) -> Result<i64, String> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| "MCP fallback 时钟不可用")?.as_millis();
    fallback_connections_at(&observation_root()?.join("fallback").join(assignment_id), assignment_id, now)
}

pub(super) fn fallback_connections_at(root: &Path, assignment_id: &str, now: u128) -> Result<i64, String> {
    #[derive(Deserialize)]
    struct Heartbeat { assignment_id: String, pid: u32, last_seen_unix_ms: u64 }
    let files = match std::fs::read_dir(root) {
        Ok(files) => files,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(_) => return Err("MCP fallback 连接状态不可读".into()),
    };
    let mut active = 0;
    for file in files {
        let file = file.map_err(|_| "MCP fallback 连接状态不可读")?;
        let path = file.path();
        // Ignore atomic-write temporary files, not malformed heartbeat records.
        if path.extension().is_none_or(|extension| extension != "json") { continue; }
        let pid = path.file_stem().and_then(|name| name.to_str()).and_then(|name| name.parse::<u32>().ok())
            .ok_or("MCP fallback 连接状态无效")?;
        if !file.file_type().map_err(|_| "MCP fallback 连接状态不可读")?.is_file() {
            return Err("MCP fallback 连接状态路径无效".into());
        }
        let bytes = std::fs::read(&path).map_err(|_| "MCP fallback 连接状态不可读")?;
        let state: Heartbeat = serde_json::from_slice(&bytes).map_err(|_| "MCP fallback 连接状态无效")?;
        if state.assignment_id != assignment_id || state.pid != pid || state.last_seen_unix_ms == 0 {
            return Err("MCP fallback 连接状态无效".into());
        }
        if now < u128::from(state.last_seen_unix_ms) { return Err("MCP fallback 时钟状态无效".into()); }
        if now - u128::from(state.last_seen_unix_ms) <= 10_000 { active += 1; }
    }
    Ok(active)
}

/// Recognize only exact, application-owned orphan proxies. The descriptor is
/// recovery-only: the lost relay identity is never inferred or made launchable.
pub(super) fn owned_observation_proxy(
    agent: &str, entry: &McpCatalogEntry, path: &Path, current: &Value, launchers: &Path,
) -> Result<ObservationManifest, String> {
    validate_configuration(entry)?;
    let command = current.get("command").and_then(Value::as_str).ok_or("MCP 孤儿代理命令无效")?;
    let args = current.get("args").and_then(Value::as_array).ok_or("MCP 孤儿代理参数无效")?;
    if args.len() != 2 || args[0] != "--mcp-relay" { return Err("MCP 孤儿代理参数无效".into()); }
    let id = args[1].as_str().ok_or("MCP 孤儿代理 id 无效")?;
    let uuid = uuid::Uuid::parse_str(id).map_err(|_| "MCP 孤儿代理 id 无效")?;
    if uuid.to_string() != id || !path.is_absolute()
        || normalize_transport(&entry.transport) != "stdio"
        || !entry.assigned_agents.iter().any(|assigned| physical_target(assigned) == agent)
        || is_observation_proxy_node(&observation_canonical(agent, entry)) {
        return Err("MCP 孤儿代理与资源库装备关系不一致".into());
    }
    let manifest = ObservationManifest {
        relay_runtime: None,
        id: id.into(), name: entry.name.clone(), agent: agent.into(), config_path: path.into(),
        fingerprint: observation_fingerprint(agent, entry), proxy_command: command.into(),
        relay_command: None, previous_proxy_command: None, previous_relay_command: None,
        omitted_args: false, phase: "recovery".into(),
    };
    if current != &proxy_entry(&manifest) { return Err("MCP 代理包含自定义配置，未覆盖用户修改".into()); }
    let executable = Path::new(command);
    let parent = executable.parent().ok_or("MCP launcher 路径无效")?;
    if !executable.is_absolute()
        || parent.canonicalize().map_err(|_| "MCP launcher 目录不可读")?
            != launchers.canonicalize().map_err(|_| "MCP launcher 目录不可读")? {
        return Err("MCP 代理不属于本应用，未覆盖配置".into());
    }
    let name = executable.file_name().and_then(|name| name.to_str()).ok_or("MCP launcher 文件名无效")?;
    let stem = if cfg!(windows) { name.strip_suffix(".exe").ok_or("MCP launcher 文件名无效")? } else { name };
    let digest = stem.strip_prefix("mcp-launcher-").ok_or("MCP launcher 文件名无效")?;
    if digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)) {
        return Err("MCP launcher 文件名无效".into());
    }
    match std::fs::symlink_metadata(executable) {
        Ok(metadata) if metadata.is_file() && !metadata.file_type().is_symlink() => {
            let bytes = std::fs::read(executable).map_err(|_| "MCP launcher 不可读")?;
            if format!("{:x}", Sha256::digest(bytes)) != digest { return Err("MCP launcher 文件校验失败".into()); }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {},
        _ => return Err("MCP launcher 路径无效".into()),
    }
    Ok(manifest)
}

pub(super) fn orphaned_observation(
    agent: &str, entry: &McpCatalogEntry, path: &Path, current: &Value,
    manifests: &[ObservationManifest], launchers: &Path,
) -> Result<ObservationManifest, String> {
    let manifest = owned_observation_proxy(agent, entry, path, current, launchers)?;
    if manifests.iter().any(|existing| existing.id == manifest.id || (existing.name == entry.name && existing.agent == agent)) {
        return Err("MCP assignment 已存在，请刷新状态后重试".into());
    }
    let assignment = launchers.parent().ok_or("MCP launcher 目录无效")?
        .join("mcp-observation").join(format!("{}.json", manifest.id));
    match std::fs::symlink_metadata(assignment) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {},
        _ => return Err("MCP assignment 已存在或状态不可读".into()),
    }
    Ok(manifest)
}

/// Explicit disable may restore a displaced, owned launcher for the same UUID.
/// It never re-authorizes that launcher or infers its missing relay identity.
pub(super) fn displaced_observation(
    manifest: &ObservationManifest, entry: &McpCatalogEntry, current: &Value, launchers: &Path,
) -> Result<ObservationManifest, String> {
    if manifest.name != entry.name || manifest.fingerprint != observation_fingerprint(&manifest.agent, entry) {
        return Err("MCP 原始配置已变化，未恢复代理".into());
    }
    let recovery = owned_observation_proxy(&manifest.agent, entry, &manifest.config_path, current, launchers)?;
    if recovery.id != manifest.id { return Err("MCP assignment 已变化，未覆盖配置".into()); }
    Ok(recovery)
}

/// Explicit stop can release bookkeeping after the client has already moved to
/// a valid direct configuration. Preserve those bytes; never restore old values.
pub(super) fn release_detached_observation_node(
    manifest: &ObservationManifest, current: Option<&Value>,
    mut remove: impl FnMut(&ObservationManifest) -> Result<(), String>,
) -> Result<bool, String> {
    if let Some(node) = current {
        if is_observation_proxy_node(node) { return Ok(false); }
        entry_from_config(&manifest.name, &manifest.agent, node)
            .map_err(|_| "当前直连配置无效，请先修复该客户端配置")?;
    }
    remove(manifest)?;
    Ok(true)
}

pub(super) fn restore_observation_node(
    manifest: &ObservationManifest, entry: &McpCatalogEntry,
    mut save: impl FnMut(&ObservationManifest) -> Result<(), String>,
) -> Result<(), String> {
    validate_configuration(entry)?;
    if manifest.fingerprint != observation_fingerprint(&manifest.agent, entry) {
        return Err("MCP 原始配置已漂移，未覆盖用户修改".into());
    }
    let current = read_observation_node(&manifest.agent, &manifest.config_path, &manifest.name)?;
    let canonical = canonical_for_manifest(manifest, entry);
    if current.as_ref() == Some(&canonical) { return Ok(()); }
    let proxy = current.as_ref().is_some_and(|node| proxy_matches(node, manifest)
        || previous_observation_endpoint(manifest).is_some_and(|previous| proxy_matches(node, &previous)));
    if !proxy { return Err("MCP 配置已漂移，未覆盖用户修改".into()); }
    let mut recovery = manifest.clone();
    recovery.phase = "recovery".into();
    save(&recovery)?;
    patch_observation_node(&recovery, current.as_ref().unwrap(), &canonical)
}

/// Finish only metadata for interrupted transitions; this worker never changes
/// a client node. A custom edit stays available for explicit stop/arbitration.
pub(super) fn recover_observation_metadata(
    manifest: &ObservationManifest, entry: &McpCatalogEntry, current: Option<&Value>,
    mut save: impl FnMut(&ObservationManifest) -> Result<(), String>,
    mut remove: impl FnMut(&ObservationManifest) -> Result<(), String>,
) -> Result<bool, String> {
    if !matches!(manifest.phase.as_str(), "preparing" | "recovery") { return Ok(false); }
    if manifest.fingerprint != observation_fingerprint(&manifest.agent, entry)
        || normalize_transport(&entry.transport) != "stdio"
        || !entry.assigned_agents.iter().any(|agent| physical_target(agent) == manifest.agent) {
        return Err("observation_transition_binding_changed".into());
    }
    if current == Some(&canonical_for_manifest(manifest, entry)) {
        remove(manifest)?;
        return Ok(true);
    }
    if manifest.phase == "preparing" && current.is_some_and(|node| proxy_matches(node, manifest)
        || previous_observation_endpoint(manifest).is_some_and(|previous| proxy_matches(node, &previous))) {
        let ready = recover_upgrade_node(manifest, current)?;
        save(&ready)?;
        return Ok(true);
    }
    Ok(false)
}

pub(crate) fn resume_observation_transitions() -> Result<crate::mcp_probe_updater::UpdateReport, String> {
    if !observation_manifests()?.iter().any(|manifest| matches!(manifest.phase.as_str(), "preparing" | "recovery")) {
        return Ok(Default::default());
    }
    let _guard = lock_observation_writes()?;
    let catalog = observation_catalog()?;
    let mut report = crate::mcp_probe_updater::UpdateReport::default();
    for manifest in observation_manifests()? {
        if !matches!(manifest.phase.as_str(), "preparing" | "recovery") { continue; }
        let result = (|| -> Result<bool, String> {
            if observation_config_path(&manifest.agent)? != manifest.config_path
                || catalog.iter().filter(|entry| entry.name == manifest.name).count() != 1 {
                return Err("observation_transition_binding_changed".into());
            }
            let entry = find_entry(&catalog, &manifest.name)?;
            let current = read_observation_node(&manifest.agent, &manifest.config_path, &manifest.name)?;
            recover_observation_metadata(&manifest, &entry, current.as_ref(), save_observation, remove_observation)
        })();
        match result {
            Ok(true) => report.transitions_recovered += 1,
            Ok(false) => {},
            Err(_) => { report.errors.insert(manifest.id, "observation_transition_recovery_pending".into()); },
        }
    }
    Ok(report)
}

/// Durable, credential-free reminders live outside the active manifest directory.
/// Keep the old binding through editing and cancellation; re-enabling clears it.
pub(super) fn parameter_issues_root() -> Result<PathBuf, String> {
    Ok(observation_root()?.join("configuration-required"))
}

pub(super) fn warn_parameter_issue_unavailable() {
    static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        eprintln!("[mcp observation] ignoring unreadable configuration reminder");
    }
}

/// Reminders are optional evidence, unlike authoritative routing manifests.
/// A damaged historical record must not disable every status/update operation.
/// Reading never deletes or rewrites the damaged file.
pub(super) fn parameter_issues_at(root: &Path) -> Vec<ObservationManifest> {
    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(_) => { warn_parameter_issue_unavailable(); return Vec::new(); },
    };
    let mut issues = Vec::new();
    for entry in entries {
        let Ok(entry) = entry else { warn_parameter_issue_unavailable(); continue; };
        let path = entry.path();
        if path.extension().is_none_or(|extension| extension != "json") { continue; }
        let issue = entry.file_type().ok().filter(|kind| kind.is_file() && !kind.is_symlink())
            .and_then(|_| std::fs::read(&path).ok())
            .and_then(|bytes| serde_json::from_slice::<ObservationManifest>(&bytes).ok())
            .filter(|issue| uuid::Uuid::parse_str(&issue.id).ok().is_some_and(|id| id.to_string() == issue.id)
                && path.file_stem().and_then(|stem| stem.to_str()) == Some(issue.id.as_str())
                && matches!(issue.phase.as_str(), "preparing" | "active" | "recovery"));
        match issue {
            Some(issue) => issues.push(issue),
            None => warn_parameter_issue_unavailable(),
        }
    }
    issues
}

pub(super) fn parameter_issues() -> Result<Vec<ObservationManifest>, String> {
    Ok(parameter_issues_at(&parameter_issues_root()?))
}

pub(super) fn parameter_issue_matches(issue: &ObservationManifest, manifest: &ObservationManifest) -> bool {
    issue.id == manifest.id && issue.name == manifest.name && issue.agent == manifest.agent
        && issue.config_path == manifest.config_path && issue.fingerprint == manifest.fingerprint
        && issue.proxy_command == manifest.proxy_command && issue.omitted_args == manifest.omitted_args
}

pub(super) fn clear_parameter_issues(name: &str, agent: &str) -> Result<(), String> {
    let root = parameter_issues_root()?;
    for issue in parameter_issues()?.into_iter().filter(|issue| issue.name == name && issue.agent == agent) {
        match std::fs::remove_file(root.join(format!("{}.json", issue.id))) {
            Ok(()) => {},
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {},
            Err(_) => return Err("无法清除 MCP 重新配置提醒".into()),
        }
    }
    Ok(())
}

pub(super) fn disable_parameter_issue(
    issue: &ObservationManifest, manifest: &ObservationManifest, entry: &McpCatalogEntry,
    save: impl FnMut(&ObservationManifest) -> Result<(), String>,
    remove: impl FnMut(&ObservationManifest) -> Result<(), String>,
) -> Result<(), String> {
    if !parameter_issue_matches(issue, manifest) || !matches!(manifest.phase.as_str(), "active" | "recovery")
        || !entry.assigned_agents.iter().any(|agent| physical_target(agent) == manifest.agent) {
        return Err("parameter_issue_binding_changed".into());
    }
    restore_and_remove_observation(manifest, entry, save, remove)
}

/// Caller holds the control lock. Only exact, unchanged application-owned nodes
/// may be restored. Running processes are left alone; removal releases editing.
pub(super) fn disable_parameter_issues_locked(
    issues: &[ObservationManifest], manifests: &[ObservationManifest], catalog: &[McpCatalogEntry],
) -> crate::mcp_probe_updater::UpdateReport {
    let mut report = crate::mcp_probe_updater::UpdateReport::default();
    for issue in issues {
        let Some(manifest) = manifests.iter().find(|manifest| manifest.id == issue.id) else { continue };
        let result = (|| -> Result<(), String> {
            if observation_config_path(&manifest.agent)? != manifest.config_path {
                return Err("parameter_issue_binding_changed".into());
            }
            if catalog.iter().filter(|entry| entry.name == manifest.name).count() != 1 {
                return Err("parameter_issue_catalog_ambiguous".into());
            }
            let entry = find_entry(catalog, &manifest.name)?;
            disable_parameter_issue(issue, manifest, &entry, save_observation, remove_observation)?;
            report.configuration_stopped += 1;
            Ok(())
        })();
        if result.is_err() {
            // Error strings from configuration parsers may contain private paths.
            report.errors.insert(manifest.id.clone(), "parameter_observation_disable_pending".into());
        }
    }
    report
}

pub(crate) fn retry_parameter_configuration() -> Result<crate::mcp_probe_updater::UpdateReport, String> {
    if parameter_issues()?.is_empty() { return Ok(Default::default()); }
    let _guard = lock_observation_writes()?;
    Ok(disable_parameter_issues_locked(&parameter_issues()?, &observation_manifests()?, &observation_catalog()?))
}

/// Queue evidence independently of the writer lock. A busy CLI operation must
/// not discard the request when the failed relay exits. These snapshots grant
/// no write authority: the locked recovery revalidates every binding and node.
pub(super) fn queue_parameter_configuration_at(
    root: &Path, assignment: &str, launch: &RelayLaunch,
    manifests: &[ObservationManifest], catalog: &[McpCatalogEntry],
) -> Result<(), String> {
    let source = manifests.iter().find(|manifest| manifest.id == assignment && manifest.phase == "active")
        .ok_or("parameter_issue_assignment_unavailable")?;
    let entry = find_entry(catalog, &source.name)?;
    if source.name != launch.server_name || entry.command != launch.command
        || entry.args != launch.args || entry.env != launch.env
        || observation_fingerprint(&source.agent, &entry) != source.fingerprint {
        return Err("parameter_issue_upstream_changed".into());
    }
    std::fs::create_dir_all(root).map_err(|_| "parameter_issue_directory_unavailable")?;
    // All targets use this catalog command. Disable their matching probes so
    // editing the one shared entry does not get blocked by another client.
    for manifest in manifests.iter().filter(|manifest| manifest.name == source.name && manifest.phase == "active") {
        if observation_fingerprint(&manifest.agent, &entry) != manifest.fingerprint { continue; }
        save_observation_at(&root.join(format!("{}.json", manifest.id)), manifest)?;
    }
    Ok(())
}

/// Invoked only after a relay proves a startup argument error. A stale failing
/// process cannot undo a newer user configuration or replacement assignment.
pub(crate) fn disable_observation_after_argument_error(assignment: &str, launch: &RelayLaunch) -> Result<(), String> {
    queue_parameter_configuration_at(&parameter_issues_root()?, assignment, launch,
        &observation_manifests()?, &observation_catalog()?)?;
    let _guard = lock_observation_writes()?;
    // Re-read after acquiring the lock: queuing may have overlapped a user edit.
    let report = disable_parameter_issues_locked(&parameter_issues()?, &observation_manifests()?, &observation_catalog()?);
    if report.errors.is_empty() { Ok(()) } else { Err("parameter_observation_disable_pending".into()) }
}

pub(super) fn parameter_configuration_required(issue: &ObservationManifest, entry: &McpCatalogEntry, current: Option<&Value>) -> bool {
    // Saving a new catalog entry alone is not enough: wait until the corrected
    // configuration is applied to the client, or observation is explicitly enabled.
    issue.fingerprint == observation_fingerprint(&issue.agent, entry)
        || !current.is_some_and(|node| canonical_matches(&issue.agent, entry, node))
}

/// A detached manifest can be retired without touching the Agent file. Keep
/// unknown/live sessions, custom nodes, unreadable files and either endpoint of
/// an interrupted proxy upgrade recoverable.
pub(super) fn detached_observation(
    manifest: &ObservationManifest, entry: Option<&McpCatalogEntry>,
    current: Option<&Value>, active: Option<i64>, fallback: i64,
) -> bool {
    if active != Some(0) || fallback != 0 { return false; }
    let Some(current) = current else { return true; };
    if proxy_matches(current, manifest) { return false; }
    if previous_observation_endpoint(manifest).is_some_and(|previous| proxy_matches(current, &previous)) { return false; }
    // A relay-shaped node must never become an adoptable direct source.
    if is_observation_proxy_node(current) { return false; }
    entry.is_some_and(|entry| entry_matches_config(&manifest.agent, entry, current))
}

/// Caller holds observation_lock. Only delete unused manifests; never rewrite
/// custom configurations, switch relay endpoints or restart a live connection.
pub(super) fn retire_detached_observations(catalog: &[McpCatalogEntry]) -> Result<(), String> {
    for manifest in observation_manifests()? {
        if observation_config_path(&manifest.agent).ok().as_ref() != Some(&manifest.config_path) { continue; }
        let current = match std::fs::metadata(&manifest.config_path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => continue,
            Ok(_) => match read_observation_node(&manifest.agent, &manifest.config_path, &manifest.name) {
                Ok(current) => current,
                Err(_) => continue,
            },
        };
        let active = crate::telemetry_store::shared_store()
            .and_then(|store| store.proxy_active_connections(&manifest.id).ok());
        if detached_observation(&manifest, catalog.iter().find(|entry| entry.name == manifest.name),
            current.as_ref(), active, fallback_connections(&manifest.id)) {
            remove_observation(&manifest)?;
        }
    }
    Ok(())
}

pub(super) fn observation_binding_state(
    manifest: &ObservationManifest, catalog: &[McpCatalogEntry], expected_path: Option<&Path>,
) -> &'static str {
    let entry = catalog.iter().find(|entry| entry.name == manifest.name);
    let valid = entry.is_some_and(|entry| observation_fingerprint(&manifest.agent, entry) == manifest.fingerprint
        && normalize_transport(&entry.transport) == "stdio"
        && entry.assigned_agents.iter().any(|agent| physical_target(agent) == manifest.agent))
        && expected_path == Some(manifest.config_path.as_path());
    let current = read_observation_node(&manifest.agent, &manifest.config_path, &manifest.name).ok().flatten();
    let proxy = current.as_ref().is_some_and(|node| proxy_matches(node, manifest));
    let canonical = entry.is_some_and(|entry| current.as_ref().is_some_and(|node| value_equal(node, &canonical_for_manifest(manifest, entry))));
    if manifest.phase != "active" && valid && canonical { "recovery" }
    else if !valid || (!proxy && !canonical) || !Path::new(&manifest.proxy_command).is_file() { "drifted" }
    else if manifest.phase != "active" { "recovery" }
    else if !proxy { "drifted" }
    else { "awaiting_connection" }
}

pub(super) fn observation_status(manifest: &ObservationManifest, catalog: &[McpCatalogEntry]) -> McpObservationStatus {
    let path = observation_config_path(&manifest.agent).ok();
    let state = observation_binding_state(manifest, catalog, path.as_deref());
    let active_connections = if state == "awaiting_connection" {
        crate::telemetry_store::shared_store()
            .and_then(|store| store.proxy_active_connections(&manifest.id).ok())
            .unwrap_or(0)
    } else { 0 };
    let preferred = manifest.relay_runtime.as_ref().and_then(|runtime| runtime.preferred_generation().ok());
    let mut tracking_error = None;
    let pending = preferred.map(|generation| {
        let current = crate::mcp_probe_connections::current_connections(&manifest.id, &generation.digest)
            .unwrap_or_else(|_| { tracking_error = Some("probe_tracking_unconfirmed".to_string()); HashSet::new() });
        crate::telemetry_store::shared_store().and_then(|store|
            store.proxy_pending_probe_connections(&manifest.id, &current).ok()).unwrap_or_else(|| {
                tracking_error = Some("probe_tracking_unconfirmed".to_string()); active_connections
            })
    }).unwrap_or(0);
    McpObservationStatus {
        name: manifest.name.clone(), agent: manifest.agent.clone(),
        state: if state == "awaiting_connection" && fallback_connections(&manifest.id) > 0 { "fallback" }
            else if active_connections > 0 { "observing" }
            else { state }.into(),
        active_connections,
        probe_version: preferred.map(|generation| format!("{} / {}", generation.info.version, &generation.digest[..8])),
        pending_probe_connections: if preferred.is_some() { pending + fallback_connections(&manifest.id) } else { 0 },
        probe_update_error: crate::mcp_probe_updater::last_error(&manifest.id).or(tracking_error),
    }
}
