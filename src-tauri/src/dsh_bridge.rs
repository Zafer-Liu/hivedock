//! DeepSeek Harness 统一桥接插件的接入管理，兼容 Vibe Assistant 与 HiveDock 包名。
//!
//! 独立开源插件仓库以 npm bundle 形态发布。desktop profile 被 dsh 桌面版
//! （Electron）独占管理——`dsh plugin add` CLI 会拒绝写入——因此安装走
//! 桌面 UI 内部的同一机制：在 profile 目录用 pnpm 装包 + 写
//! `dsh.profile.bundles` 声明（等价于 Plugins → Add plugin 的落盘结果）。
//! HiveDock 不再往 profile 写插件本体，只负责：
//!
//! - 调 pnpm 安装/卸载（`--save-exact` 精确版本，规避 pnpm 24h 最新版延迟）；
//! - 迁移：移除旧内嵌注入/观测插件与记忆 MCP 注册（用户已拍板默认移除，
//!   逃生口是随时可在 MCP 页重装记忆服务器）；
//! - 特性覆盖：按 cordis「后层按行整体替换 config」的分层规则，在 profile
//!   用户层 `cordis.patch.yml` 写同 id 覆盖行，调整 endpoint/快照/特性开关；
//! - 状态探测：读 profile `package.json` 的 bundles 声明与 node_modules 安装态。
//!
//! 快照文件路径沿用旧注入插件的位置（`plugins/vibe-assistant-memory-snapshot.md`）。
//! 清理旧内嵌注入插件时保留已经生成的离线快照。

use std::io::{ErrorKind, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use yaml_rust2::parser::{Event, Parser};
use yaml_rust2::{Yaml, YamlEmitter, YamlLoader};

use crate::dsh_mcp::{append_item, patch_path_or_error, write_atomically};
use crate::process_util::no_window;

const LEGACY_PACKAGE: &str = "dsh-vibe-assistant-bridge";
const HIVEDOCK_PACKAGE: &str = "dsh-hivedock-bridge";
const LEGACY_PIN: &str = "0.1.0";
// Set only after verifying a published release and its DSH bundle/feature contract.
// A pinned build converts on an explicit enable call with DSH closed, so the
// host reads the updated manifest and patch together at startup.
const HIVEDOCK_PIN: Option<&str> = None;
const BRIDGE_PACKAGES: [&str; 2] = [LEGACY_PACKAGE, HIVEDOCK_PACKAGE];
const PROFILE_EDIT_FILE: &str = ".hivedock-bridge-profile-edit.json";
const SNAPSHOT_BACKUP_FILE: &str = ".hivedock-bridge-snapshot-backup";
static BRIDGE_OPERATIONS: Mutex<()> = Mutex::new(());
/// pnpm 冷启动要解析依赖树，给足首次安装时间。
const CLI_TIMEOUT: Duration = Duration::from_secs(300);
/// 子进程输出的保留尾部（报错时给用户看的是末段，不是开头）。
const OUTPUT_TAIL_BYTES: usize = 8 * 1024;

// ── 路径 ──────────────────────────────────────────────────────────────────────

fn profile_dir() -> Option<PathBuf> {
    crate::dsh_mcp::desktop_profile_dir()
}

fn snapshot_path() -> Option<PathBuf> {
    crate::dsh_injection::snapshot_path()
}

fn read_optional(path: &Path) -> Result<Option<String>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("读取 {} 失败：{error}", path.display())),
    }
}

fn remove_if_present(path: &Path) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("移除 {} 失败：{error}", path.display())),
    }
}

// ── 特性开关 ──────────────────────────────────────────────────────────────────

/// 插件六能力中可独立启停的五组（注入、观测、用量上报、收集触发、原生工具）。
/// 覆盖行未写或缺失时默认全开，与插件自身默认一致。
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct DshBridgeFeatures {
    pub injection: bool,
    pub observation: bool,
    pub usage: bool,
    pub collect: bool,
    pub tools: bool,
}

impl Default for DshBridgeFeatures {
    fn default() -> Self {
        Self {
            injection: true,
            observation: true,
            usage: true,
            collect: true,
            tools: true,
        }
    }
}

fn patch_items(text: &str) -> Result<Vec<Yaml>, String> {
    let mut docs = YamlLoader::load_from_str(text).map_err(|error| format!("解析 DSH patch 失败：{error}"))?;
    match docs.len() {
        0 => Ok(Vec::new()),
        1 => match docs.pop() {
            Some(Yaml::Array(items)) => Ok(items),
            _ => Err("DSH patch 根节点必须是列表".into()),
        },
        _ => Err("DSH patch 必须是单个 YAML 文档".into()),
    }
}

fn plugin_rows(item: &Yaml) -> &[Yaml] {
    match item["insert"].as_vec() {
        Some(rows) => rows,
        None => std::slice::from_ref(item),
    }
}

fn is_bridge_row(row: &Yaml) -> bool {
    row["name"].as_str().is_some_and(|name| BRIDGE_PACKAGES.contains(&name))
        || matches!(row["id"].as_str(), Some("vibe-assistant-bridge" | "hivedock-bridge"))
}

fn active_override<'a>(items: &'a [Yaml], bundle: &InstalledBundle) -> Result<Option<&'a Yaml>, String> {
    let mut entries = items.iter().flat_map(plugin_rows).filter(|row| {
        is_bridge_row(row) || row["id"].as_str() == bundle.row["id"].as_str()
    });
    let Some(row) = entries.next() else { return Ok(None) };
    if entries.next().is_some()
        || row["id"] != bundle.row["id"]
        || row["name"].as_str().is_some_and(|name| name != bundle.package)
    {
        return Err("DSH bridge 覆盖项冲突，请在 DSH profile 中保留与已声明 bundle 对应的覆盖项".into());
    }
    Ok(Some(row))
}

fn read_features(row: &Yaml) -> DshBridgeFeatures {
    let features = &row["config"]["features"];
    let enabled = |key: &str| features[key].as_bool() != Some(false);
    DshBridgeFeatures {
        injection: enabled("injection"),
        observation: enabled("observation"),
        usage: enabled("usage"),
        collect: enabled("collect"),
        tools: enabled("tools"),
    }
}

/// Only regenerate a standalone bridge entry. Preserve other YAML byte-for-byte.
fn rewrite_bridge_items(text: &str, bundle: Option<&InstalledBundle>) -> Result<String, String> {
    let items = patch_items(text)?;
    let is_bridge = |row: &Yaml| {
        is_bridge_row(row) || bundle.is_some_and(|bundle| row["id"] == bundle.row["id"])
    };
    let mut kept = items.clone();
    let mut output = text.to_string();
    let spans = crate::dsh_mcp::split_top_items(text);
    for (index, item) in items.iter().enumerate().rev() {
        let rows = plugin_rows(item);
        if !rows.iter().any(is_bridge) {
            continue;
        }
        if rows.len() != 1 || item["insert"].as_vec().is_some() && item.as_hash().map_or(0, |map| map.len()) != 1 {
            return Err("DSH bridge 与其他 patch 配置在同一条目中，请先将其移至独立条目".into());
        }
        let span = spans.get(index).ok_or("无法定位独立的 DSH bridge 覆盖项")?;
        let offset = |line| text.split_inclusive('\n').take(line).map(str::len).sum::<usize>();
        let range = offset(span.start)..offset(span.end);
        let block = &text[range.clone()];
        if patch_items(block)?.as_slice() != std::slice::from_ref(item) {
            return Err("无法无损定位 DSH bridge 覆盖项".into());
        }
        let mut parser = Parser::new_from_str(block);
        loop {
            let (event, _) = parser.next_token().map_err(|error| error.to_string())?;
            match event {
                Event::StreamEnd => break,
                Event::Alias(_) => return Err("DSH bridge 覆盖项包含 YAML 标签、锚点或别名".into()),
                Event::Scalar(_, _, anchor, tag) | Event::MappingStart(anchor, tag)
                | Event::SequenceStart(anchor, tag) if anchor != 0 || tag.is_some() => {
                    return Err("DSH bridge 覆盖项包含 YAML 标签、锚点或别名".into());
                }
                _ => {}
            }
        }
        output.replace_range(range, "");
        kept.remove(index);
    }
    if patch_items(&output)? != kept {
        return Err("无法在保留其他 DSH patch 配置的情况下更新 bridge".into());
    }
    Ok(output)
}

/// Cordis replaces the entire config for this ID. Carry forward existing config keys.
fn render_override(
    bundle: &InstalledBundle,
    source: &Yaml,
    features: DshBridgeFeatures,
) -> Result<String, String> {
    let mut row = source.as_hash().cloned().ok_or("DSH bridge 覆盖项必须是映射")?;
    let key = |name: &str| Yaml::String(name.into());
    row.insert(key("id"), bundle.row["id"].clone());
    row.insert(key("name"), Yaml::String(bundle.package.into()));
    let config = row.entry(key("config")).or_insert_with(|| Yaml::Hash(Default::default()));
    let Yaml::Hash(config) = config else { return Err("DSH bridge config 必须是映射".into()) };
    let snapshot_key = key("snapshotPath");
    let use_default = match config.get(&snapshot_key) {
        Some(Yaml::String(value)) => value.trim().is_empty(),
        None => true,
        _ => false,
    };
    if use_default {
        let snapshot = snapshot_path().ok_or("无法定位 DeepSeek Harness 配置目录（~/.dsh）")?;
        config.insert(snapshot_key, Yaml::String(snapshot.to_string_lossy().into_owned()));
    }
    let flags = config.entry(key("features")).or_insert_with(|| Yaml::Hash(Default::default()));
    let Yaml::Hash(flags) = flags else { return Err("DSH bridge features 必须是映射".into()) };
    for (name, enabled) in [
        ("injection", features.injection),
        ("observation", features.observation),
        ("usage", features.usage),
        ("collect", features.collect),
        ("tools", features.tools),
    ] {
        flags.insert(key(name), Yaml::Boolean(enabled));
    }
    let mut wrapper = yaml_rust2::yaml::Hash::new();
    wrapper.insert(key("insert"), Yaml::Array(vec![Yaml::Hash(row)]));
    let items = vec![Yaml::Hash(wrapper)];
    let mut text = String::new();
    YamlEmitter::new(&mut text).dump(&Yaml::Array(items.clone()))
        .map_err(|error| error.to_string())?;
    let entry = text.strip_prefix("---\n").unwrap_or(&text);
    if patch_items(entry)? != items {
        return Err("无法无损写回 DSH bridge 覆盖项".into());
    }
    Ok(entry.to_string())
}

fn append_override(mut text: String, entry: &str) -> Result<String, String> {
    let mut items = patch_items(&text)?;
    if text.trim() == "[]" {
        text.clear();
    }
    items.extend(patch_items(entry)?);
    let output = append_item(text, entry);
    if patch_items(&output)? != items {
        return Err("无法向现有 DSH patch 添加 bridge 覆盖项".into());
    }
    Ok(output)
}

// ── 状态探测 ──────────────────────────────────────────────────────────────────

#[derive(Clone, Serialize)]
pub struct DshBridgeStatus {
    pub installed: bool,
    pub rename_available: bool,
    pub version: Option<String>,
    pub detail: String,
    pub features: DshBridgeFeatures,
    /// 旧内嵌注入插件仍在位（应执行一键接入完成迁移）。
    pub legacy_memory_inject: bool,
    /// 旧内嵌观测插件仍在位。
    pub legacy_mcp_observe: bool,
}

fn declared_package(entry: &Value) -> Option<&'static str> {
    let spec = entry.as_str().or_else(|| entry.get("name").and_then(Value::as_str))?;
    BRIDGE_PACKAGES.into_iter().find(|package| {
        spec == *package || spec.strip_prefix(*package)
            .and_then(|suffix| suffix.strip_prefix('@')).is_some_and(|version| !version.is_empty())
    })
}

fn bundle_entries(profile: &Value) -> Result<&Vec<Value>, String> {
    profile.pointer("/dsh/profile/bundles").and_then(Value::as_array)
        .ok_or_else(|| "desktop profile package.json 缺少 dsh.profile.bundles".into())
}

fn bridge_declaration(profile: &Value) -> Result<Option<(usize, &'static str)>, String> {
    let mut declarations = bundle_entries(profile)?.iter().enumerate()
        .filter_map(|(index, entry)| declared_package(entry).map(|package| (index, package)));
    let first = declarations.next();
    if declarations.next().is_some() {
        return Err("DSH profile 声明了多个 bridge bundle，请在 DSH 的 Plugins 页只保留一个".into());
    }
    Ok(first)
}

struct InstalledBundle {
    package: &'static str,
    version: String,
    row: Yaml,
}

fn read_installed(dir: &Path, package: &'static str) -> Result<Option<InstalledBundle>, String> {
    let root = dir.join("node_modules").join(package);
    let manifest = root.join("package.json");
    let Some(text) = read_optional(&manifest)? else { return Ok(None) };
    let metadata: Value = serde_json::from_str(&text)
        .map_err(|error| format!("解析 {} 失败：{error}", manifest.display()))?;
    if metadata.get("name").and_then(Value::as_str) != Some(package) {
        return Err(format!("{} 的实际包名与 bundle 声明不符", manifest.display()));
    }
    let version = metadata.get("version").and_then(Value::as_str).filter(|version| !version.is_empty())
        .ok_or("DSH bridge package.json 缺少版本")?;
    let patch = metadata.pointer("/dsh/bundle/patch").and_then(Value::as_str)
        .map(Path::new).ok_or("DSH bridge package.json 缺少 dsh.bundle.patch")?;
    if !patch.components().all(|part| matches!(part, Component::CurDir | Component::Normal(_))) {
        return Err("DSH bridge 的 bundle patch 必须位于包内".into());
    }
    let text = read_optional(&root.join(patch))?.ok_or("DSH bridge 的 bundle patch 文件缺失")?;
    let items = patch_items(&text)?;
    let mut rows = items.iter().flat_map(plugin_rows).filter(|row| is_bridge_row(row));
    let row = rows.next().filter(|row| row["name"].as_str() == Some(package)
        && row["id"].as_str().is_some_and(|id| !id.is_empty()))
        .ok_or("DSH bridge 的 bundle patch 缺少与包名匹配的插件项")?;
    if rows.next().is_some() {
        return Err("DSH bridge 的 bundle patch 声明了多个 bridge 插件项".into());
    }
    Ok(Some(InstalledBundle { package, version: version.into(), row: row.clone() }))
}

fn read_profile(path: &Path) -> Result<(String, Value), String> {
    let text = read_optional(path)?.ok_or("请先启动 DeepSeek Harness 以初始化 desktop profile")?;
    let profile = serde_json::from_str(&text)
        .map_err(|error| format!("解析 {} 失败：{error}", path.display()))?;
    Ok((text, profile))
}

fn status() -> DshBridgeStatus {
    let mut status = DshBridgeStatus {
        installed: false,
        rename_available: false,
        version: None,
        detail: String::new(),
        features: DshBridgeFeatures::default(),
        legacy_memory_inject: crate::dsh_injection::status().0,
        legacy_mcp_observe: crate::dsh_observe::status().installed,
    };
    let resolve = || -> Result<Option<(InstalledBundle, DshBridgeFeatures)>, String> {
        let dir = profile_dir().ok_or("无法定位 DeepSeek Harness 配置目录（~/.dsh）")?;
        if dir.join(PROFILE_EDIT_FILE).exists() || dir.join(SNAPSHOT_BACKUP_FILE).exists() {
            return Err("DSH bridge profile 更新中或上次更新中断；重试操作以恢复".into());
        }
        let manifest = dir.join("package.json");
        if !manifest.exists() {
            return Ok(None);
        }
        let (_, profile) = read_profile(&manifest)?;
        let Some((_, package)) = bridge_declaration(&profile)? else { return Ok(None) };
        let bundle = read_installed(&dir, package)?
            .ok_or_else(|| format!("{package} 已声明但 node_modules 缺失；请重试一键接入或在 DSH 中修复"))?;
        let text = read_optional(&patch_path_or_error()?)?.unwrap_or_default();
        let items = patch_items(&text)?;
        let features = read_features(active_override(&items, &bundle)?.unwrap_or(&bundle.row));
        Ok(Some((bundle, features)))
    };
    match resolve() {
        Ok(Some((bundle, features))) => {
            status.installed = true;
            status.rename_available = bundle.package == LEGACY_PACKAGE && HIVEDOCK_PIN.is_some();
            status.version = Some(bundle.version);
            status.features = features;
            status.detail = format!("已在 desktop profile 声明并安装 node_modules/{}", bundle.package);
        }
        Ok(None) => status.detail = "未安装；可一键接入或在 DSH 的 Plugins 页手动添加".into(),
        Err(error) => status.detail = error,
    }
    status
}

// ── pnpm 目录级安装 ───────────────────────────────────────────────────────────

/// 持续排空子进程输出并只保留尾部，防止管道写满导致子进程卡死。
fn spawn_tail_capture<R: Read + Send + 'static>(reader: R) -> std::sync::mpsc::Receiver<String> {
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut reader = reader;
        let mut buf = Vec::new();
        let _ = reader.read_to_end(&mut buf);
        let tail: Vec<u8> = if buf.len() > OUTPUT_TAIL_BYTES {
            buf[buf.len() - OUTPUT_TAIL_BYTES..].to_vec()
        } else {
            buf
        };
        let _ = sender.send(String::from_utf8_lossy(&tail).into_owned());
    });
    receiver
}

/// 在 desktop profile 目录内运行 pnpm（等价于 dsh 桌面版 Add plugin 的落盘
/// 行为：装包进 node_modules + 写 dependencies；bundles 声明由我们补上）。
fn run_pnpm(args: &[&str]) -> Result<String, String> {
    let dir = profile_dir().ok_or("无法定位 DeepSeek Harness 配置目录（~/.dsh）")?;
    let cli_args: Vec<String> = args.iter().map(|arg| (*arg).to_string()).collect();
    let mut command = crate::mcp_stdio_relay::child_command("pnpm", &cli_args)?;
    command
        .current_dir(&dir)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .stdin(std::process::Stdio::null());
    no_window(&mut command);
    let mut child = command.spawn().map_err(|error| {
        format!(
            "无法启动 pnpm（{error}）。请确认已安装 pnpm（Node.js 附带 corepack 可启用），也可在 DSH 的 Plugins 页管理 bridge"
        )
    })?;
    let stdout_rx = spawn_tail_capture(child.stdout.take().expect("pnpm stdout 已接管"));
    let stderr_rx = spawn_tail_capture(child.stderr.take().expect("pnpm stderr 已接管"));
    let deadline = Instant::now() + CLI_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(exit)) => {
                let stdout = stdout_rx.recv().unwrap_or_default();
                let stderr = stderr_rx.recv().unwrap_or_default();
                let tail = if stderr.trim().is_empty() { stdout } else { stderr };
                if exit.success() {
                    return Ok(tail);
                }
                return Err(format!(
                    "pnpm 失败（退出码 {:?}）：{}。可在 DSH 的 Plugins 页管理 bridge",
                    exit.code(),
                    tail.trim()
                ));
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!(
                        "pnpm 超时（{} 秒）。可在 DSH 的 Plugins 页管理 bridge",
                        CLI_TIMEOUT.as_secs()
                    ));
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("等待 pnpm 退出失败：{error}"));
            }
        }
    }
}

fn bundle_entries_mut(profile: &mut Value) -> Result<&mut Vec<Value>, String> {
    profile.pointer_mut("/dsh/profile/bundles").and_then(Value::as_array_mut)
        .ok_or_else(|| "desktop profile package.json 缺少 dsh.profile.bundles".into())
}

fn rename_declaration(entry: &mut Value, package: &str, version: &str) {
    let new_name = |old: &str| {
        Value::String(if old.contains('@') { format!("{package}@{version}") } else { package.into() })
    };
    match entry {
        Value::String(old) => *entry = new_name(old),
        Value::Object(object) => {
            if let Some(old) = object.get("name").and_then(Value::as_str) {
                object.insert("name".into(), new_name(old));
            }
            if let Some(value) = object.get_mut("version") {
                *value = Value::String(version.into());
            }
        }
        _ => {}
    }
}

#[derive(Serialize, Deserialize)]
struct ProfileEdit {
    before_manifest: String,
    after_manifest: String,
    before_patch: Option<String>,
    neutral_patch: Option<String>,
    after_patch: Option<String>,
}

impl ProfileEdit {
    /// Remove the old override before swapping bundles. Publish the new override last.
    fn publish(self, dir: &Path, patch: &Path) -> Result<(), String> {
        let manifest = dir.join("package.json");
        let journal = dir.join(PROFILE_EDIT_FILE);
        if read_optional(&manifest)?.as_ref() != Some(&self.before_manifest)
            || read_optional(patch)? != self.before_patch
        {
            return Err("DSH profile 在操作期间已修改，请重试".into());
        }
        if self.before_manifest == self.after_manifest {
            return replace_patch(patch, &self.before_patch, &self.after_patch);
        }
        if self.before_patch == self.after_patch && self.before_patch == self.neutral_patch {
            return write_atomically(&manifest, &self.after_manifest);
        }
        let record = serde_json::to_string(&self).map_err(|error| error.to_string())?;
        write_atomically(&journal, &record)?;
        let result = (|| {
            replace_patch(patch, &self.before_patch, &self.neutral_patch)?;
            if read_optional(&manifest)?.as_ref() != Some(&self.before_manifest) {
                return Err("DSH profile package.json 在操作期间已修改".into());
            }
            write_atomically(&manifest, &self.after_manifest)?;
            replace_patch(patch, &self.neutral_patch, &self.after_patch)
        })();
        if let Err(error) = result {
            return match recover_profile_edit(dir, patch) {
                Ok(()) => Err(error),
                Err(recovery) => Err(format!("{error}；DSH profile 恢复失败：{recovery}")),
            };
        }
        remove_if_present(&journal)
    }
}

fn replace_patch(path: &Path, before: &Option<String>, after: &Option<String>) -> Result<(), String> {
    if &read_optional(path)? != before {
        return Err("DSH patch 在操作期间已修改，请重试".into());
    }
    if before == after {
        return Ok(());
    }
    match after {
        Some(text) => write_atomically(path, text),
        None => remove_if_present(path),
    }
}

/// Roll back incomplete changes on retry. A committed change only needs journal cleanup.
fn recover_profile_edit(dir: &Path, patch: &Path) -> Result<(), String> {
    let journal = dir.join(PROFILE_EDIT_FILE);
    let Some(text) = read_optional(&journal)? else { return Ok(()) };
    let edit: ProfileEdit = serde_json::from_str(&text)
        .map_err(|error| format!("解析 {} 失败：{error}", journal.display()))?;
    let manifest = dir.join("package.json");
    let current_manifest = read_optional(&manifest)?;
    let current_patch = read_optional(patch)?;
    let is_before = current_manifest.as_ref() == Some(&edit.before_manifest);
    let is_after = current_manifest.as_ref() == Some(&edit.after_manifest);
    if (is_after && current_patch == edit.after_patch) || (is_before && current_patch == edit.before_patch) {
        return remove_if_present(&journal);
    }
    if (is_before || is_after) && current_patch == edit.neutral_patch {
        if !is_before {
            write_atomically(&manifest, &edit.before_manifest)?;
        }
        replace_patch(patch, &current_patch, &edit.before_patch)?;
        return remove_if_present(&journal);
    }
    Err(format!("DSH profile 已有其他修改，请检查 {} 后手动恢复；现有配置已保留", journal.display()))
}

// ── 安装 / 卸载 / 迁移 ────────────────────────────────────────────────────────

fn recover_snapshot(dir: &Path, snapshot: &Path) -> Result<(), String> {
    let backup = dir.join(SNAPSHOT_BACKUP_FILE);
    if let Some(text) = read_optional(&backup)? {
        if read_optional(snapshot)?.is_none() {
            write_atomically(snapshot, &text)?;
        }
        remove_if_present(&backup)?;
    }
    Ok(())
}

fn migrate_injection(dir: &Path) -> Result<(), String> {
    let snapshot = snapshot_path().ok_or("无法定位 DeepSeek Harness 记忆快照")?;
    if crate::dsh_injection::status().0 {
        // The embedded uninstall deletes the shared snapshot too.
        if let Some(text) = read_optional(&snapshot)? {
            write_atomically(&dir.join(SNAPSHOT_BACKUP_FILE), &text)?;
        }
        let uninstall = crate::dsh_injection::uninstall();
        recover_snapshot(dir, &snapshot)?;
        uninstall?;
    }
    if read_optional(&snapshot)?.is_none() {
        crate::dsh_injection::refresh_snapshot(&crate::memory_mcp::hook_session_start_context("dsh").0)?;
    }
    Ok(())
}

/// 迁移旧内嵌插件与记忆 MCP 注册。各项失败只记录，不阻断安装结果。
fn migrate_legacy(dir: &Path) -> Vec<String> {
    let mut notes = Vec::new();
    if let Err(error) = crate::dsh_observe::uninstall() {
        notes.push(format!("移除旧观测插件失败：{error}"));
    }
    if let Err(error) = migrate_injection(dir) {
        notes.push(format!("迁移旧注入插件及快照失败：{error}"));
    }
    // 用户决策：插件原生工具接管召回后，默认移除 dsh 里的记忆 MCP 注册
    // （逃生口：MCP 页随时可重装）。
    for name in std::iter::once(crate::memory_mcp::server_name())
        .chain(crate::memory_mcp::legacy_server_names().iter().copied())
    {
        if let Err(error) = crate::dsh_mcp::remove_server(name) {
            notes.push(format!("移除记忆 MCP 注册（{name}）失败：{error}"));
        }
    }
    notes
}

fn declared_version(entry: &Value) -> Option<&str> {
    entry.get("version").and_then(Value::as_str).or_else(|| {
        let spec = entry.as_str().or_else(|| entry.get("name").and_then(Value::as_str))?;
        spec.split_once('@').map(|(_, version)| version)
    })
}

fn manifest_text(profile: &Value) -> Result<String, String> {
    serde_json::to_string_pretty(profile).map(|text| text + "\n").map_err(|error| error.to_string())
}

fn install_impl(dir: &Path, patch: &Path) -> Result<DshBridgeStatus, String> {
    let manifest = dir.join("package.json");
    let (mut before_manifest, mut profile) = read_profile(&manifest)?;
    let current = bridge_declaration(&profile)?;
    let default_package = if HIVEDOCK_PIN.is_some() { HIVEDOCK_PACKAGE } else { LEGACY_PACKAGE };
    let package = match current {
        Some((_, LEGACY_PACKAGE)) | None => default_package,
        Some((_, package)) => package,
    };
    let converting = current.is_some_and(|(_, current_package)| current_package != package);
    let pin = if package == HIVEDOCK_PACKAGE { HIVEDOCK_PIN } else { Some(LEGACY_PIN) };
    let before_patch = read_optional(patch)?;
    let patch_text = before_patch.as_deref().unwrap_or_default();
    let edits = patch_items(patch_text)?;
    let source = if converting {
        let legacy = read_installed(dir, LEGACY_PACKAGE)?.ok_or("请先修复旧 DSH bridge，以便保留其配置")?;
        let row = active_override(&edits, &legacy)?.unwrap_or(&legacy.row).clone();
        let neutral = before_patch.as_ref().map(|text| rewrite_bridge_items(text, Some(&legacy))).transpose()?;
        Some((row, neutral))
    } else {
        let mut overrides = edits.iter().flat_map(plugin_rows).filter(|row| is_bridge_row(row));
        if let Some(row) = overrides.next() {
            if overrides.next().is_some() || row["name"].as_str().is_some_and(|name| name != package) {
                return Err("DSH bridge 覆盖项冲突，请检查 desktop profile 的 cordis.patch.yml".into());
            }
        }
        None
    };

    // Stage dependencies first. A failed or interrupted pnpm call leaves the existing
    // bundle declaration and patch in place. A retry can reuse the staged exact pin.
    let existing = match read_installed(dir, package) {
        Ok(bundle) => bundle,
        Err(_) if pin.is_some() => None,
        Err(error) => return Err(error),
    };
    let bundle = if let Some(bundle) = existing.filter(|bundle| {
        let dependency = profile.get("dependencies").and_then(|deps| deps.get(package)).and_then(Value::as_str);
        (current.is_some() && !converting) || (pin == Some(bundle.version.as_str()) && dependency == pin)
    }) {
        bundle
    } else {
        let version = pin.ok_or_else(|| format!("{package} 尚无 HiveDock 固定版本，请在 DSH 的 Plugins 页修复"))?;
        let bundles = bundle_entries(&profile)?;
        if !converting && current.and_then(|(index, _)| declared_version(&bundles[index]))
            .is_some_and(|declared| declared != version)
        {
            return Err("desktop profile 声明了其他 DSH bridge 版本，请在 DSH 的 Plugins 页修复".into());
        }
        let spec = format!("{package}@{version}");
        run_pnpm(&["add", "--save-exact", &spec]).map_err(|error| format!("安装 {spec} 失败：{error}"))?;
        let (text, updated) = read_profile(&manifest)?;
        if bundle_entries(&updated)? != bundles {
            return Err("DSH bundle 声明在安装期间已修改，请重试".into());
        }
        before_manifest = text;
        profile = updated;
        read_installed(dir, package)?.filter(|bundle| bundle.version == version)
            .ok_or_else(|| format!("pnpm 完成但无法验证已安装 {spec}"))?
    };

    let (neutral_patch, after_patch) = if let Some((row, neutral)) = source {
        let entry = render_override(&bundle, &row, read_features(&row))?;
        let text = neutral.clone().unwrap_or_else(|| crate::dsh_mcp::new_file_header().into());
        (neutral, Some(append_override(text, &entry)?))
    } else {
        active_override(&edits, &bundle)?;
        (before_patch.clone(), before_patch.clone())
    };
    let after_manifest = if converting {
        let (index, _) = current.ok_or("缺少待转换的 DSH bridge 声明")?;
        rename_declaration(&mut bundle_entries_mut(&mut profile)?[index], package, &bundle.version);
        manifest_text(&profile)?
    } else if current.is_none() {
        bundle_entries_mut(&mut profile)?.push(Value::String(package.into()));
        manifest_text(&profile)?
    } else {
        before_manifest.clone()
    };
    ProfileEdit { before_manifest, after_manifest, before_patch, neutral_patch, after_patch }
        .publish(dir, patch)?;

    let notes = if converting { Vec::new() } else { migrate_legacy(dir) };
    let mut result = status();
    if !result.installed {
        return Err(format!(
            "无法确认 DSH bridge 配置：{}",
            result.detail
        ));
    }
    if !notes.is_empty() {
        result.detail = format!("{}；迁移提示：{}", result.detail, notes.join("；"));
    }
    Ok(result)
}

fn uninstall_impl(dir: &Path, patch: &Path) -> Result<DshBridgeStatus, String> {
    let (before_manifest, mut profile) = read_profile(&dir.join("package.json"))?;
    let bundles = bundle_entries_mut(&mut profile)?;
    let original_len = bundles.len();
    bundles.retain(|entry| declared_package(entry).is_none());
    let after_manifest = if bundles.len() == original_len { before_manifest.clone() } else { manifest_text(&profile)? };
    let before_patch = read_optional(patch)?;
    let after_patch = before_patch.as_ref().map(|text| rewrite_bridge_items(text, None)).transpose()?;
    ProfileEdit { before_manifest, after_manifest, before_patch, neutral_patch: after_patch.clone(), after_patch }
        .publish(dir, patch)?;

    let mut args = vec!["remove"];
    for package in BRIDGE_PACKAGES {
        if ["dependencies", "devDependencies", "optionalDependencies"].iter().any(|&key| {
            profile.get(key).and_then(|deps| deps.get(package)).is_some()
        }) {
            args.push(package);
        }
    }
    if args.len() > 1 {
        run_pnpm(&args).map_err(|error| format!("DSH bridge 已禁用；清理 npm 依赖失败：{error}"))?;
    }
    // 覆盖行与离线快照随插件一起清理；记忆 MCP 注册不自动恢复
    //（需要时在 MCP 页重新一键安装即可）。
    if let Some(snapshot) = snapshot_path() {
        remove_if_present(&snapshot)?;
    }
    Ok(status())
}

fn write_features(dir: &Path, patch: &Path, features: DshBridgeFeatures) -> Result<DshBridgeStatus, String> {
    let manifest = dir.join("package.json");
    let (before_manifest, profile) = read_profile(&manifest)?;
    let (_, package) = bridge_declaration(&profile)?.ok_or("请先安装 DSH bridge")?;
    let bundle = read_installed(dir, package)?.ok_or("请先修复 DSH bridge 的安装")?;
    let before = read_optional(patch)?;
    let text = before.as_deref().unwrap_or_else(|| crate::dsh_mcp::new_file_header());
    let items = patch_items(text)?;
    let row = active_override(&items, &bundle)?.unwrap_or(&bundle.row);
    let entry = render_override(&bundle, row, features)?;
    let updated = append_override(rewrite_bridge_items(text, Some(&bundle))?, &entry)?;
    if read_optional(&manifest)?.as_ref() != Some(&before_manifest) {
        return Err("DSH bundle 声明在操作期间已修改，请重试".into());
    }
    replace_patch(patch, &before, &Some(updated))?;
    Ok(status())
}

fn with_bridge_operation(
    operation: impl FnOnce(&Path, &Path) -> Result<DshBridgeStatus, String>,
) -> Result<DshBridgeStatus, String> {
    let _guard = BRIDGE_OPERATIONS.lock().map_err(|_| "DSH bridge 操作锁已中断")?;
    let dir = profile_dir().ok_or("无法定位 DeepSeek Harness 配置目录（~/.dsh）")?;
    let patch = patch_path_or_error()?;
    recover_profile_edit(&dir, &patch)?;
    if let Some(snapshot) = snapshot_path() {
        recover_snapshot(&dir, &snapshot)?;
    }
    operation(&dir, &patch)
}

// ── Tauri 命令 ────────────────────────────────────────────────────────────────

#[tauri::command]
pub fn dsh_bridge_status() -> DshBridgeStatus {
    status()
}

#[tauri::command]
pub async fn dsh_bridge_set(app: tauri::AppHandle, enabled: bool) -> Result<DshBridgeStatus, String> {
    let status = tauri::async_runtime::spawn_blocking(move || {
        with_bridge_operation(if enabled { install_impl } else { uninstall_impl })
    })
    .await
    .map_err(|_| "dsh 桥接任务中断".to_string())??;
    if enabled {
        crate::telemetry_store::trigger_local_ledger_scan(app);
    }
    Ok(status)
}

#[tauri::command]
pub async fn dsh_bridge_features(features: DshBridgeFeatures) -> Result<DshBridgeStatus, String> {
    tauri::async_runtime::spawn_blocking(move || {
        with_bridge_operation(|dir, patch| write_features(dir, patch, features))
    })
    .await
    .map_err(|_| "dsh 桥接任务中断".to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn bundle(package: &'static str, id: &str) -> InstalledBundle {
        let text = format!("- id: {id}\n  name: {package}\n");
        InstalledBundle { package, version: "0.1.0".into(), row: patch_items(&text).unwrap().remove(0) }
    }

    #[test]
    fn rendering_renamed_override_preserves_settings_and_flags() {
        let target = bundle(HIVEDOCK_PACKAGE, "hivedock-bridge");
        let source = patch_items(r#"
- id: vibe-assistant-bridge
  name: dsh-vibe-assistant-bridge
  config:
    endpoint: http://127.0.0.1:9420
    snapshotPath: 'C:\Users\t\.dsh\plugins\vibe-assistant-memory-snapshot.md'
    timeoutMs: 3500
    features:
      observation: false
      collect: false
      tools: "false"
"#).unwrap();
        let entry = render_override(&target, &source[0], read_features(&source[0])).unwrap();
        let items = patch_items(&entry).unwrap();
        let row = active_override(&items, &target).unwrap().unwrap();
        assert_eq!(row["config"]["snapshotPath"], source[0]["config"]["snapshotPath"]);
        assert_eq!(row["config"]["timeoutMs"].as_i64(), Some(3500));
        assert_eq!(row["config"]["endpoint"].as_str(), Some("http://127.0.0.1:9420"));
        let features = read_features(row);
        assert!(features.injection && features.usage && features.tools);
        assert!(!features.observation && !features.collect);
        assert!(active_override(&items, &bundle(LEGACY_PACKAGE, "vibe-assistant-bridge")).is_err());
    }

    #[test]
    fn rewrite_preserves_unrelated_patch_text_and_refuses_a_shared_entry() {
        let prefix = "# user comment\n- id: ui-chat\n  name: ui-chat\n\n";
        let suffix = "# another entry\n- id: next\n  name: another-plugin\n";
        let bridge = "- insert:\n    - id: hivedock-bridge\n      name: dsh-hivedock-bridge\n";
        let text = format!("{prefix}{bridge}{suffix}");
        assert_eq!(rewrite_bridge_items(&text, None).unwrap(), format!("{prefix}{suffix}"));
        assert!(rewrite_bridge_items(&format!("{bridge}    - id: other-plugin\n"), None).is_err());
    }

    #[test]
    fn bundle_declarations_accept_both_names_and_reject_duplicates() {
        for package in BRIDGE_PACKAGES {
            for entry in [json!(package), json!(format!("{package}@1.2.3")), json!({"name": package, "version": "1.2.3"})] {
                let profile = json!({"dsh": {"profile": {"bundles": ["@deepseek-ai/dsh-base", entry]}}});
                assert_eq!(bridge_declaration(&profile).unwrap(), Some((1, package)));
            }
        }
        let mut entry = json!({"name": format!("{LEGACY_PACKAGE}@0.1.0"), "version": "0.1.0", "extra": true});
        rename_declaration(&mut entry, HIVEDOCK_PACKAGE, "1.2.3");
        assert_eq!(entry, json!({"name": format!("{HIVEDOCK_PACKAGE}@1.2.3"), "version": "1.2.3", "extra": true}));
        let conflict = json!({"dsh": {"profile": {"bundles": [entry, LEGACY_PACKAGE]}}});
        assert!(bridge_declaration(&conflict).is_err());
    }

    #[test]
    fn retry_rolls_back_an_interrupted_bundle_switch() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = dir.path().join("package.json");
        let patch = dir.path().join("cordis.patch.yml");
        let journal = dir.path().join(PROFILE_EDIT_FILE);
        let edit = ProfileEdit {
            before_manifest: "old manifest".into(),
            after_manifest: "new manifest".into(),
            before_patch: Some("old override".into()),
            neutral_patch: Some("# no bridge override".into()),
            after_patch: Some("new override".into()),
        };
        write_atomically(&manifest, &edit.after_manifest).unwrap();
        write_atomically(&patch, "# concurrent change").unwrap();
        write_atomically(&journal, &serde_json::to_string(&edit).unwrap()).unwrap();
        assert!(recover_profile_edit(dir.path(), &patch).is_err());
        assert_eq!(read_optional(&patch).unwrap().as_deref(), Some("# concurrent change"));

        write_atomically(&patch, edit.neutral_patch.as_deref().unwrap()).unwrap();
        recover_profile_edit(dir.path(), &patch).unwrap();
        assert_eq!(read_optional(&manifest).unwrap(), Some(edit.before_manifest));
        assert_eq!(read_optional(&patch).unwrap(), edit.before_patch);
        assert!(!journal.exists());
    }
}
