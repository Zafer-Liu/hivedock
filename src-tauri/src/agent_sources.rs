//! 受支持 Agent 的统一数据源注册表。
//!
//! 每种 Agent 的转录目录、MCP 配置文件与 Hook 能力集中在这里定义。
//! 默认路径按当前操作系统用户自动探测；不同设备上安装位置不同时，用户可以在
//! 记忆中心把某个 Agent 的目录改到真实位置，覆盖值持久化在
//! `agent_source_paths.json`（属于当前操作系统用户，不属于任何项目目录）。

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// 全部受支持的会话/Token 来源。
pub const AGENT_SOURCE_IDS: [&str; 11] = [
    "codex",
    "claude",
    "qoder",
    "workbuddy",
    "minimax",
    "kimi",
    "copilot",
    "zcode",
    "dsh",
    "gemini",
    "antigravity",
];

pub fn is_supported_source(id: &str) -> bool {
    AGENT_SOURCE_IDS.contains(&id)
}

pub fn agent_label(id: &str) -> &'static str {
    match id {
        "codex" => "Codex",
        "claude" => "Claude Code",
        "qoder" => "Qoder",
        "workbuddy" => "WorkBuddy",
        "minimax" => "MiniMax Code",
        "kimi" => "Kimi",
        "copilot" => "GitHub Copilot",
        // ZCode（Claude Code 兼容引擎）：目录 ~/.zcode。
        "zcode" => "ZCode",
        // DeepSeek Harness：数据根目录 ~/.dsh（$DSH_HOME 可覆盖）。
        "dsh" => "DeepSeek Harness",
        "gemini" => "Gemini CLI",
        "antigravity" => "Antigravity",
        _ => "Agent",
    }
}

/// 该 Agent 是否支持注入式采集/注入。全部来源都提供等价的安装面：
/// Claude 系与 ZCode / MiniMax Code 写各自的 hooks 配置，Kimi 通过托管插件
/// 清单交付 Hook，Copilot 写个人 Hook 文件，DSH 通过 cordis pre-step 插件
/// 承载等价注入（见 dsh_injection）。
pub fn supports_hooks(id: &str) -> bool {
    matches!(
        id,
        "codex"
            | "claude"
            | "qoder"
            | "workbuddy"
            | "minimax"
            | "kimi"
            | "copilot"
            | "zcode"
            | "dsh"
            | "gemini"
            | "antigravity"
    )
}

// ── 跨设备路径覆盖 ────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AgentSourceOverride {
    /// 自定义转录根目录；None 表示使用自动探测的默认目录。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript_roots: Option<Vec<String>>,
    /// 自定义配置主目录（用于定位 MCP 配置等）；None 表示使用默认目录。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_home: Option<String>,
    /// None keeps the default (enabled when a transcript reader exists).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scan_enabled: Option<bool>,
}

fn overrides_path() -> Result<PathBuf, String> {
    Ok(crate::app_paths::config_root()?.join("agent_source_paths.json"))
}

fn read_overrides() -> HashMap<String, AgentSourceOverride> {
    overrides_path().ok()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn write_overrides(overrides: &HashMap<String, AgentSourceOverride>) -> Result<(), String> {
    let path = overrides_path()?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    std::fs::write(
        &path,
        serde_json::to_string_pretty(overrides).map_err(|error| error.to_string())?,
    )
    .map_err(|error| format!("写入 {} 失败：{error}", path.display()))
}

fn override_for(id: &str) -> AgentSourceOverride {
    read_overrides().remove(id).unwrap_or_default()
}

// ── 默认目录探测 ──────────────────────────────────────────────────────────────

fn home() -> Option<PathBuf> {
    dirs_next::home_dir()
}

/// Kimi 桌面端把数据根登记在 `%APPDATA%/kimi-desktop/daimon-storage.json` 的
/// `shareDir` 字段；会话转录在 `<shareDir>/daimon/runtime/kimi-code/home` 下。
/// 独立 Kimi Code CLI 则使用 `~/.kimi-code`。两者都会探测，跨设备无需改代码。
fn kimi_code_home_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(app_data) = std::env::var("APPDATA") {
        let marker = PathBuf::from(app_data)
            .join("kimi-desktop")
            .join("daimon-storage.json");
        if let Some(share_dir) = std::fs::read_to_string(&marker)
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            .and_then(|value| {
                value
                    .get("shareDir")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string)
            })
        {
            candidates.push(
                PathBuf::from(share_dir)
                    .join("daimon")
                    .join("runtime")
                    .join("kimi-code")
                    .join("home"),
            );
        }
    }
    if let Some(home) = home() {
        candidates.push(home.join(".kimi-code"));
    }
    candidates
}

fn kimi_code_home() -> Option<PathBuf> {
    let candidates = kimi_code_home_candidates();
    // 优先返回真实存在的候选；都不存在时返回第一个，让界面显示默认探测目标。
    candidates
        .iter()
        .find(|path| path.is_dir())
        .cloned()
        .or_else(|| candidates.into_iter().next())
}

/// DeepSeek Harness 的数据根目录：显式 `$DSH_HOME` 优先（空白视为未设置），
/// 其次默认 `~/.dsh`。会话转录在 `<home>/sessions`，用户 Skill 在
/// `<home>/skills`，与 harness 自身 `dsh-home-paths` 的解析规则一致。
pub(crate) fn dsh_home() -> Option<PathBuf> {
    if let Ok(configured) = std::env::var("DSH_HOME") {
        let trimmed = configured.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    home().map(|home| home.join(".dsh"))
}

fn non_empty_env_path(key: &str) -> Option<PathBuf> {
    std::env::var(key)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// MiniMax Code 的数据目录（会话、hooks.json、config.yaml、插件都在其中）。
/// 解析顺序与 MiniMax 自身一致：`$MINIMAX_DATA_DIR` → `$MAVIS_DATA_DIR` →
/// 桌面端配置 `localRuntimeDataParentDir`（数据目录为 `<parent>/.minimax`）→
/// 默认 `~/.minimax`。
pub(crate) fn minimax_home() -> Option<PathBuf> {
    non_empty_env_path("MINIMAX_DATA_DIR")
        .or_else(|| non_empty_env_path("MAVIS_DATA_DIR"))
        .or_else(|| minimax_desktop_data_parent().map(|parent| parent.join(".minimax")))
        .or_else(|| home().map(|home| home.join(".minimax")))
}

/// 桌面端配置文件名随地区与环境变化（如 `minimax-agent-cn-config.json`），
/// 取最近修改且设置了数据目录的一个；键可能在根级或 `config` 节点下。
fn minimax_desktop_data_parent() -> Option<PathBuf> {
    let directory = dirs_next::config_dir()?.join("MiniMax");
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for entry in std::fs::read_dir(directory).ok()?.flatten() {
        let path = entry.path();
        let is_config = path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.ends_with("config.json"));
        if !is_config {
            continue;
        }
        let Some(value) = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        else {
            continue;
        };
        let parent = value
            .get("localRuntimeDataParentDir")
            .or_else(|| value.get("config").and_then(|config| config.get("localRuntimeDataParentDir")))
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|parent| !parent.is_empty());
        let Some(parent) = parent else {
            continue;
        };
        let modified = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .unwrap_or(std::time::UNIX_EPOCH);
        if best.as_ref().is_none_or(|(time, _)| modified > *time) {
            best = Some((modified, PathBuf::from(parent)));
        }
    }
    best.map(|(_, parent)| parent)
}

/// ZCode 主目录（`~/.zcode`）：自有引擎的数据在其 `cli/` 下（会话库
/// `cli/db/db.sqlite`、MCP 与 Hook 配置 `cli/config.json`）。ZCode 的
/// `dataBaseDir` 只迁移 `v2/` 与 `workspace/`，`cli/` 始终在用户主目录。
pub(crate) fn zcode_home() -> Option<PathBuf> {
    home().map(|home| home.join(".zcode"))
}

/// 展开 ZCode 配置里以 `~` 开头的路径；相对路径按 ZCode CLI 目录解析。
fn zcode_expand_path(raw: &str, cli_home: &Path) -> Option<PathBuf> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    if raw == "~" {
        return home();
    }
    if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        return home().map(|home| home.join(rest));
    }
    let path = PathBuf::from(raw);
    Some(if path.is_absolute() { path } else { cli_home.join(path) })
}

/// ZCode 会话库位置，优先级与 ZCode 自身一致：`$ZCODE_SESSION_DB_PATH` /
/// `$ZCODE_SESSION_DB` → `cli/config.json` 的 `storage.sessionDbPath` →
/// 默认 `<ZCode 主目录>/cli/db/db.sqlite`。
pub(crate) fn zcode_session_db_path() -> Option<PathBuf> {
    let zcode = config_home("zcode")?;
    let cli_home = zcode.join("cli");
    for key in ["ZCODE_SESSION_DB_PATH", "ZCODE_SESSION_DB"] {
        if let Some(path) = std::env::var(key).ok().and_then(|raw| zcode_expand_path(&raw, &cli_home)) {
            return Some(path);
        }
    }
    let configured = std::fs::read_to_string(cli_home.join("config.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|config| {
            config
                .get("storage")
                .and_then(|storage| storage.get("sessionDbPath"))
                .and_then(serde_json::Value::as_str)
                .and_then(|raw| zcode_expand_path(raw, &cli_home))
        });
    Some(configured.unwrap_or_else(|| cli_home.join("db").join("db.sqlite")))
}

/// GitHub Copilot 的配置根目录：`$COPILOT_HOME`，否则 `~/.copilot`。
pub(crate) fn copilot_home() -> Option<PathBuf> {
    non_empty_env_path("COPILOT_HOME").or_else(|| home().map(|home| home.join(".copilot")))
}

/// 共享 agent 配置根目录（`$DSH_AGENTS_HOME` 或 `~/.agents`）：DSH 的
/// skill-filesystem 也会扫描其中的 `skills/`（rank 500，用户共享层）。
fn dsh_agents_home() -> Option<PathBuf> {
    if let Ok(configured) = std::env::var("DSH_AGENTS_HOME") {
        let trimmed = configured.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    home().map(|home| home.join(".agents"))
}

/// Qoder 国际版数据在 `~/.qoder`，国内版在 `~/.qoder-cn`，两个版本可能
/// 同时安装。转录扫描会覆盖两个候选；配置定位则从其中选出活跃的一个。
fn qoder_home_candidates() -> Vec<PathBuf> {
    home()
        .map(|home| vec![home.join(".qoder"), home.join(".qoder-cn")])
        .unwrap_or_default()
}

/// 目录下是否存在真实会话转录（`projects/**/*.jsonl`），遍历有上限。
fn qoder_has_transcripts(home_dir: &Path) -> bool {
    let mut pending = vec![home_dir.join("projects")];
    let mut visited = 0usize;
    while let Some(directory) = pending.pop() {
        if visited >= 2_000 {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            visited += 1;
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
                continue;
            }
            if path.extension().and_then(|ext| ext.to_str()) == Some("jsonl") {
                return true;
            }
        }
    }
    false
}

/// 选出实际在用的 Qoder 配置主目录：有真实会话转录的优先；都有或都没有
/// 时取 settings.json 最近修改的；完全无法判断时回退到国际版路径。
fn qoder_home() -> Option<PathBuf> {
    let score = |dir: &Path| -> (bool, u64) {
        let modified = std::fs::metadata(dir.join("settings.json"))
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|duration| duration.as_secs())
            .unwrap_or(0);
        (qoder_has_transcripts(dir), modified)
    };
    let mut best: Option<PathBuf> = None;
    for candidate in qoder_home_candidates() {
        best = match best {
            None => Some(candidate),
            Some(current) if score(&candidate) > score(&current) => Some(candidate),
            current => current,
        };
    }
    best
}

fn default_transcript_roots(id: &str) -> Vec<PathBuf> {
    let Some(home) = home() else {
        return Vec::new();
    };
    match id {
        "codex" => vec![
            home.join(".codex").join("sessions"),
            home.join(".codex").join("archived_sessions"),
        ],
        "claude" => vec![home.join(".claude").join("projects")],
        "qoder" => qoder_home_candidates()
            .into_iter()
            .map(|home| home.join("projects"))
            .collect(),
        "workbuddy" => vec![home.join(".workbuddy").join("projects")],
        "minimax" => minimax_home()
            .map(|minimax| vec![minimax.join("v2").join("sessions")])
            .unwrap_or_default(),
        "kimi" => kimi_code_home_candidates()
            .into_iter()
            .map(|home| home.join("sessions"))
            .collect(),
        // GitHub Copilot（桌面端内置 Copilot CLI 引擎）的会话事件流：
        // <COPILOT_HOME>/session-state/<会话 id>/events.jsonl。data.db 只有
        // 桌面端自身的会话元数据，不含对话正文。
        "copilot" => copilot_home()
            .map(|copilot| vec![copilot.join("session-state")])
            .unwrap_or_default(),
        // ZCode 自有引擎的会话在 SQLite：<ZCode 主目录>/cli/db/db.sqlite
        // （读取见 memory_ingest::zcode_sessions）。~/.zcode/v2/agent-config/
        // claude 下的 JSONL 是 ZCode 从 Claude Code 导入的历史，归 claude 来源。
        // 根直接指向数据库文件：文件清单不会遍历它，sessionDbPath 指到大目录
        // 时也不会把其中任意 JSONL 误当成 ZCode 对话。
        "zcode" => zcode_session_db_path().map(|database| vec![database]).unwrap_or_default(),
        // DeepSeek Harness 会话：`<dshHome>/sessions/<workspace-slug>/
        // session-<uuid>/session.vN.jsonl.zstd`（zstd 多帧压缩 JSONL）。
        "dsh" => dsh_home()
            .map(|dsh| vec![dsh.join("sessions")])
            .unwrap_or_default(),
        "gemini" => vec![home.join(".gemini").join("tmp")],
        "antigravity" => vec![
            home.join(".gemini").join("antigravity"),
            home.join(".gemini").join("antigravity-cli"),
            home.join(".gemini").join("antigravity-ide"),
        ],
        _ => Vec::new(),
    }
}

fn default_config_home(id: &str) -> Option<PathBuf> {
    match id {
        "qoder" => qoder_home(),
        "minimax" => minimax_home(),
        "kimi" => kimi_code_home(),
        "copilot" => copilot_home(),
        "zcode" => zcode_home(),
        "dsh" => dsh_home(),
        "gemini" => home().map(|home| home.join(".gemini")),
        "antigravity" => home().map(|home| home.join(".gemini").join("config")),
        _ => None,
    }
}

// ── 对外解析 ─────────────────────────────────────────────────────────────────

/// 该 Agent 当前生效的转录根目录（用户覆盖优先，其次自动探测默认）。
pub fn transcript_roots(id: &str) -> Vec<PathBuf> {
    let override_value = override_for(id).transcript_roots;
    if let Some(roots) = override_value {
        if !roots.is_empty() {
            return roots.into_iter().map(PathBuf::from).collect();
        }
    }
    default_transcript_roots(id)
}

pub fn transcript_scan_enabled(id: &str) -> bool {
    is_supported_source(id) && override_for(id).scan_enabled.unwrap_or(true)
}

/// 该 Agent 的配置主目录（MCP 配置等），同样支持跨设备覆盖。
pub fn config_home(id: &str) -> Option<PathBuf> {
    if let Some(config_home) = override_for(id).config_home {
        if !config_home.trim().is_empty() {
            return Some(PathBuf::from(config_home));
        }
    }
    default_config_home(id)
}

/// 文件型 MCP 配置的位置。返回 None 表示该 Agent 通过 CLI 注册。
pub fn mcp_config_path(id: &str) -> Option<PathBuf> {
    match id {
        "qoder" | "minimax" | "kimi" => config_home(id).map(|home| home.join("mcp.json")),
        "workbuddy" => home().map(|home| home.join(".workbuddy").join(".mcp.json")),
        // ZCode 的 MCP 服务器登记在 cli/config.json 的 mcp.servers 节点。
        "zcode" => config_home(id).map(|home| home.join("cli").join("config.json")),
        // DeepSeek Harness 的 MCP 走 desktop profile 的 cordis patch 层
        // （YAML，非 JSON）；路径供界面展示与状态定位，读写见 dsh_mcp。
        "dsh" => crate::dsh_mcp::patch_path(),
        "gemini" => config_home(id).map(|home| home.join("settings.json")),
        "antigravity" => config_home(id).map(|home| home.join("mcp_config.json")),
        _ => None,
    }
}

// ── Skill 路径解析 ────────────────────────────────────────────────────────────

fn claude_skill_home(home: &Path, configured: Option<std::ffi::OsString>) -> PathBuf {
    // 不把空值或相对路径解析到桌面应用的工作目录下。
    configured
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(".claude"))
}

/// 该 Agent 的配置主目录，补齐 default_config_home 未覆盖的 codex/claude/workbuddy。
fn resolved_config_home(id: &str) -> Option<PathBuf> {
    // Antigravity 例外：config_home 指向 ~/.gemini/config（只放 MCP 配置），
    // 而 Skill 有自己的用户层 ~/.gemini/antigravity/skills，与内置层
    // ~/.gemini/antigravity/builtin/skills 并列。~/.gemini/skills 是 Gemini CLI
    // 的目录，Antigravity 不读它。
    if id == "antigravity" {
        return home().map(|home| home.join(".gemini").join("antigravity"));
    }
    if let Some(home) = config_home(id) {
        return Some(home);
    }
    let home = home()?;
    Some(match id {
        "codex" => std::env::var("CODEX_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|_| home.join(".codex")),
        // 应用内显式配置已在上面优先处理；扫描与部署都要跟随 Claude Code 的配置目录。
        "claude" => claude_skill_home(&home, std::env::var_os("CLAUDE_CONFIG_DIR")),
        "workbuddy" => home.join(".workbuddy"),
        "qoder" => qoder_home().unwrap_or_else(|| home.join(".qoder")),
        "minimax" => minimax_home().unwrap_or_else(|| home.join(".minimax")),
        "kimi" => kimi_code_home().unwrap_or_else(|| home.join(".kimi-code")),
        "zcode" => zcode_home().unwrap_or_else(|| home.join(".zcode")),
        // dsh 的 default_config_home 已覆盖；此处兜底默认 ~/.dsh。
        "dsh" => dsh_home().unwrap_or_else(|| home.join(".dsh")),
        // antigravity 在上面的例外分支里返回，不会走到这里。
        "gemini" => home.join(".gemini"),
        _ => return None,
    })
}

/// 每个 Agent 需要扫描 SKILL.md 的根目录列表（用于从 Agent 目录导入）。
pub fn skill_scan_roots(id: &str) -> Vec<PathBuf> {
    let Some(home) = resolved_config_home(id) else {
        return Vec::new();
    };
    match id {
        "codex" | "claude" => vec![home.join("skills")],
        "qoder" => qoder_home_candidates()
            .into_iter()
            .flat_map(|base| [base.join("plugins").join("cache"), base.join("skills")])
            .collect(),
        "workbuddy" => vec![home.join("skills"), home.join("plugins").join("cache")],
        "minimax" => vec![home.join(".builtin-skills"), home.join("plugins")],
        "kimi" => vec![home.join("plugins")],
        "copilot" => vec![home.join("skills")],
        // ZCode 的 Skill 与 Claude Code 同构：~/.zcode/skills/<name>/SKILL.md。
        "zcode" => vec![home.join("skills")],
        // DeepSeek Harness 与 Claude Code 的 Skill 同构（<name>/SKILL.md）；
        // 除 <dshHome>/skills 外还扫描共享 agents 根 ~/.agents/skills
        // （skill-filesystem 的 rank 500 用户层），两个根都可能存在技能。
        "dsh" => {
            let mut roots = vec![home.join("skills")];
            if let Some(agents) = dsh_agents_home() {
                let shared = agents.join("skills");
                if shared != home.join("skills") {
                    roots.push(shared);
                }
            }
            roots
        }
        "gemini" | "antigravity" => {
            // 两个客户端都用 `<name>/SKILL.md`：Gemini CLI 读 ~/.gemini/skills，
            // Antigravity 读 ~/.gemini/antigravity/skills（见 resolved_config_home），
            // 此外还可能有共享别名 ~/.agents/skills。此处的局部 `home`（PathBuf）
            // 遮蔽了模块级 home() 函数，取用户主目录须直接用 dirs_next::home_dir()。
            let mut roots = vec![home.join("skills")];
            if let Some(user_home) = dirs_next::home_dir() {
                let shared = user_home.join(".agents").join("skills");
                if shared != home.join("skills") {
                    roots.push(shared);
                }
            }
            roots
        }
        _ => Vec::new(),
    }
}

/// Kimi 只加载以插件形式注册（`kimi.plugin.json` 清单声明 `skills` 字段 +
/// `plugins/installed.json` 登记启用）的 Skill，不扫描 `home/skills` 下的
/// 独立目录。共享库同步到 Kimi 时统一打包为托管插件「agent-manager-skills」，
/// 该插件根目录内的 `skills/` 即同步目标。
pub fn kimi_skill_plugin_root() -> Option<PathBuf> {
    kimi_code_home().map(|home| {
        home.join("plugins")
            .join("managed")
            .join("agent-manager-skills")
    })
}

/// 所有真实存在的 Kimi Code 主目录（桌面端引擎目录与独立 CLI 的 `~/.kimi-code`
/// 可能并存）；都不存在时返回默认探测目标，便于首次安装。
pub(crate) fn kimi_code_homes() -> Vec<PathBuf> {
    let candidates = kimi_code_home_candidates();
    let existing = candidates.iter().filter(|path| path.is_dir()).cloned().collect::<Vec<_>>();
    if existing.is_empty() {
        candidates.into_iter().take(1).collect()
    } else {
        existing
    }
}

/// `<home>/plugins/managed/<id>` 托管插件所在的 Kimi 主目录。
fn kimi_home_of_managed_plugin(plugin_root: &Path) -> Result<PathBuf, String> {
    plugin_root
        .ancestors()
        .nth(3)
        .map(Path::to_path_buf)
        .ok_or_else(|| "cannot resolve kimi home from plugin root".to_string())
}

/// 在 `<home>/plugins/installed.json` 登记（或刷新）一个 local-path 托管插件。
/// 已有登记项的其余字段原样保留，只刷新 root / enabled / updatedAt。
pub(crate) fn kimi_register_local_plugin(plugin_root: &Path, id: &str) -> Result<(), String> {
    let installed_path = kimi_home_of_managed_plugin(plugin_root)?
        .join("plugins")
        .join("installed.json");
    // 文件里登记着用户的全部插件：读不了或结构异常时拒绝写入，
    // 不能用只含本插件的新文件覆盖它。
    let mut installed: serde_json::Value = match std::fs::read_to_string(&installed_path) {
        Ok(text) if text.trim().is_empty() => serde_json::json!({"version": 1, "plugins": []}),
        Ok(text) => serde_json::from_str(&text)
            .map_err(|_| format!("{} 不是有效的 JSON，未修改文件", installed_path.display()))?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            serde_json::json!({"version": 1, "plugins": []})
        }
        Err(error) => return Err(format!("读取 {} 失败：{error}", installed_path.display())),
    };
    let object = installed
        .as_object_mut()
        .ok_or_else(|| format!("{} 不是 JSON 对象，未修改文件", installed_path.display()))?;
    let plugins = object
        .entry("plugins".to_string())
        .or_insert_with(|| serde_json::json!([]))
        .as_array_mut()
        .ok_or_else(|| format!("{} 的 plugins 不是数组，未修改文件", installed_path.display()))?;
    let position = plugins
        .iter()
        .position(|p| p.get("id").and_then(|v| v.as_str()) == Some(id));
    let mut merged = position.map(|index| plugins[index].clone()).unwrap_or_else(|| {
        serde_json::json!({
            "id": id,
            "source": "local-path",
            "enabled": true,
        })
    });
    {
        let obj = merged.as_object_mut().ok_or("installed.json 插件项格式异常")?;
        let now = chrono::Utc::now().to_rfc3339();
        let root_string = plugin_root.to_string_lossy().to_string();
        obj.insert("root".into(), serde_json::json!(root_string.clone()));
        obj.insert("enabled".into(), serde_json::json!(true));
        obj.insert("updatedAt".into(), serde_json::json!(now.clone()));
        obj.entry("installedAt".to_string())
            .or_insert_with(|| serde_json::json!(now));
        obj.entry("originalSource".to_string())
            .or_insert_with(|| serde_json::json!(root_string));
    }
    match position {
        Some(index) => plugins[index] = merged,
        None => plugins.push(merged),
    }
    if let Some(parent) = installed_path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    std::fs::write(
        &installed_path,
        serde_json::to_string_pretty(&installed).map_err(|e| e.to_string())?,
    )
    .map_err(|e| format!("写入 {} 失败：{e}", installed_path.display()))
}

/// 撤销托管插件登记；文件不存在或没有该项时视为已撤销。
pub(crate) fn kimi_unregister_local_plugin(plugin_root: &Path, id: &str) -> Result<(), String> {
    let installed_path = kimi_home_of_managed_plugin(plugin_root)?
        .join("plugins")
        .join("installed.json");
    let Ok(text) = std::fs::read_to_string(&installed_path) else {
        return Ok(());
    };
    let Ok(mut installed) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Ok(());
    };
    let Some(plugins) = installed.get_mut("plugins").and_then(|p| p.as_array_mut()) else {
        return Ok(());
    };
    let before = plugins.len();
    plugins.retain(|p| p.get("id").and_then(|v| v.as_str()) != Some(id));
    if plugins.len() == before {
        return Ok(());
    }
    std::fs::write(
        &installed_path,
        serde_json::to_string_pretty(&installed).map_err(|e| e.to_string())?,
    )
    .map_err(|e| format!("写入 {} 失败：{e}", installed_path.display()))
}

/// 托管插件是否已登记且启用。
pub(crate) fn kimi_local_plugin_enabled(plugin_root: &Path, id: &str) -> bool {
    let Ok(home) = kimi_home_of_managed_plugin(plugin_root) else {
        return false;
    };
    std::fs::read_to_string(home.join("plugins").join("installed.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|installed| installed.get("plugins").and_then(|p| p.as_array()).cloned())
        .is_some_and(|plugins| {
            plugins.iter().any(|p| {
                p.get("id").and_then(|v| v.as_str()) == Some(id)
                    && p.get("enabled").and_then(|v| v.as_bool()) != Some(false)
            })
        })
}

/// 把共享库中的 Skill 同步回某个 Agent 时写入的目录，统一为 `<config_home>/skills`。
/// Kimi 例外：写入托管插件的 `skills/` 子目录（见 `kimi_skill_plugin_root`）。
pub fn skill_target_root(id: &str) -> Option<PathBuf> {
    if id == "kimi" {
        return kimi_skill_plugin_root().map(|root| root.join("skills"));
    }
    resolved_config_home(id).map(|home| home.join("skills"))
}

/// 从转录文件路径推导稳定会话 id。
pub fn session_id_for_path(source: &str, path: &Path) -> Option<String> {
    let stem = path.file_stem()?.to_str()?.trim();
    match source {
        "codex" => {
            // Codex 文件名 rollout-<timestamp>-<uuid>.jsonl，末尾 UUID 即会话 id。
            if stem.len() >= 36 {
                let suffix = &stem[stem.len() - 36..];
                if uuid::Uuid::parse_str(suffix).is_ok() {
                    return Some(suffix.to_string());
                }
            }
            (!stem.is_empty()).then_some(stem.to_string())
        }
        "minimax" => {
            // <root>/YYYY/MM/DD/<时间>-session_<id>/messages.jsonl
            if stem == "messages" {
                return path
                    .parent()
                    .and_then(|dir| dir.file_name())
                    .and_then(|name| name.to_str())
                    .map(str::to_string);
            }
            (!stem.is_empty()).then_some(stem.to_string())
        }
        "kimi" => {
            // <home>/sessions/<workspace>/<conv-id>/agents/main/wire.jsonl
            if stem == "wire" {
                return path
                    .parent() // main
                    .and_then(Path::parent) // agents
                    .and_then(Path::parent) // <conv-id>
                    .and_then(|dir| dir.file_name())
                    .and_then(|name| name.to_str())
                    .map(str::to_string);
            }
            (!stem.is_empty()).then_some(stem.to_string())
        }
        "dsh" => {
            // <dshHome>/sessions/<workspace-slug>/session-<uuid>/session.vN.jsonl.zstd
            // 会话 id 是目录名（session-<uuid>）。同一目录可能保留多个格式
            // 代际（v0…v4 共存），只认最高一代，旧代文件返回 None 跳过。
            let raw_stem = path.file_stem()?.to_str()?.trim();
            let stem = raw_stem.strip_suffix(".jsonl").unwrap_or(raw_stem);
            if crate::dsh_transcript::generation_of(stem).is_some()
                && crate::dsh_transcript::is_latest_generation(path)
            {
                return path
                    .parent()
                    .and_then(|dir| dir.file_name())
                    .and_then(|name| name.to_str())
                    .map(str::to_string);
            }
            None
        }
        "copilot" => {
            // <COPILOT_HOME>/session-state/<会话 UUID>/events.jsonl。会话目录下的
            // files/、research/ 可能有用户自己的 JSONL，只认事件流本身。
            if stem != "events" {
                return None;
            }
            path.parent()
                .and_then(|dir| dir.file_name())
                .and_then(|name| name.to_str())
                .filter(|name| uuid::Uuid::parse_str(name).is_ok())
                .map(str::to_string)
        }
        "gemini" => {
            // Gemini CLI session: session-<timestamp>-<shortId>.jsonl or <safeSessionId>.jsonl
            if stem.starts_with("session-") {
                if let Some(short_id) = stem.rsplit('-').next() {
                    if !short_id.is_empty() {
                        return Some(short_id.to_string());
                    }
                }
            }
            (!stem.is_empty()).then_some(stem.to_string())
        }
        "antigravity" => {
            // Antigravity sessions: <workspace>/.gemini/antigravity/transcript.jsonl
            if stem == "transcript" {
                if let Some(ws_dir) = path.parent().and_then(Path::parent).and_then(Path::parent) {
                    if let Some(name) = ws_dir.file_name().and_then(|n| n.to_str()) {
                        return Some(name.to_string());
                    }
                }
            }
            (!stem.is_empty()).then_some(stem.to_string())
        }
        _ => (!stem.is_empty()).then_some(stem.to_string()),
    }
}

// ── Tauri 命令：记忆中心的数据目录设置 ────────────────────────────────────────

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct AgentSourcePathInfo {
    pub path: String,
    pub exists: bool,
    pub is_override: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct AgentSourceInfo {
    pub id: String,
    pub label: String,
    pub supports_hooks: bool,
    pub supports_transcript_scan: bool,
    pub scan_enabled: bool,
    pub transcript_roots: Vec<AgentSourcePathInfo>,
    pub default_transcript_roots: Vec<String>,
    pub mcp_config_path: Option<String>,
}

pub fn agent_source_info(id: &str) -> Option<AgentSourceInfo> {
    if !is_supported_source(id) {
        return None;
    }
    let has_override = override_for(id).transcript_roots.is_some();
    Some(AgentSourceInfo {
        id: id.into(),
        label: agent_label(id).into(),
        supports_hooks: supports_hooks(id),
        supports_transcript_scan: true,
        scan_enabled: transcript_scan_enabled(id),
        transcript_roots: transcript_roots(id)
            .into_iter()
            .map(|path| AgentSourcePathInfo {
                // ZCode 的默认根是会话库文件本身。
                exists: path.is_dir() || (id == "zcode" && path.is_file()),
                is_override: has_override,
                path: path.to_string_lossy().to_string(),
            })
            .collect(),
        default_transcript_roots: default_transcript_roots(id)
            .into_iter()
            .map(|path| path.to_string_lossy().to_string())
            .collect(),
        mcp_config_path: mcp_config_path(id).map(|path| path.to_string_lossy().to_string()),
    })
}

#[tauri::command]
pub async fn agent_sources_list() -> Result<Vec<AgentSourceInfo>, String> {
    // Discovering configuration paths can walk transcript directories. Never do
    // it on the desktop event loop, even when the list is refreshed manually.
    tauri::async_runtime::spawn_blocking(|| {
        AGENT_SOURCE_IDS.iter().filter_map(|id| agent_source_info(id)).collect()
    }).await.map_err(|error| error.to_string())
}

/// 设置或清除某个 Agent 的跨设备路径覆盖。两个字段都传 None/空即恢复自动探测。
#[tauri::command]
pub fn agent_source_set_override(
    app: tauri::AppHandle,
    id: String,
    transcript_roots: Option<Vec<String>>,
    config_home: Option<String>,
) -> Result<AgentSourceInfo, String> {
    if !is_supported_source(&id) {
        return Err(format!("暂不支持的 Agent 来源：{id}"));
    }
    let mut overrides = read_overrides();
    let cleaned_roots = transcript_roots
        .map(|roots| {
            roots
                .into_iter()
                .map(|root| root.trim().to_string())
                .filter(|root| !root.is_empty())
                .collect::<Vec<_>>()
        })
        .filter(|roots| !roots.is_empty());
    let cleaned_home = config_home
        .map(|home| home.trim().to_string())
        .filter(|home| !home.is_empty());
    let scan_enabled = overrides.get(&id).and_then(|value| value.scan_enabled);
    if cleaned_roots.is_none() && cleaned_home.is_none() && scan_enabled.is_none() {
        overrides.remove(&id);
    } else {
        overrides.insert(
            id.clone(),
            AgentSourceOverride {
                transcript_roots: cleaned_roots,
                config_home: cleaned_home,
                scan_enabled,
            },
        );
    }
    write_overrides(&overrides)?;
    let info = agent_source_info(&id).ok_or_else(|| format!("暂不支持的 Agent 来源：{id}"))?;
    if transcript_scan_enabled(&id) {
        crate::telemetry_store::trigger_local_ledger_scan(app);
    }
    Ok(info)
}

#[tauri::command]
pub fn agent_source_set_scan_enabled(app: tauri::AppHandle, id: String, enabled: bool) -> Result<AgentSourceInfo, String> {
    if !is_supported_source(&id) {
        return Err(format!("暂不支持本地转录扫描：{id}"));
    }
    let mut overrides = read_overrides();
    let entry = overrides.entry(id.clone()).or_default();
    entry.scan_enabled = if enabled { None } else { Some(false) };
    if entry.scan_enabled.is_none() && entry.transcript_roots.is_none() && entry.config_home.is_none() {
        overrides.remove(&id);
    }
    write_overrides(&overrides)?;
    let info = agent_source_info(&id).ok_or_else(|| format!("暂不支持的 Agent 来源：{id}"))?;
    if enabled {
        crate::telemetry_store::trigger_local_ledger_scan(app);
    }
    Ok(info)
}

#[cfg(test)]
mod tests {
    use super::session_id_for_path;
    use std::path::Path;

    #[test]
    fn claude_skills_follow_the_config_directory() {
        let home = std::env::temp_dir();
        let custom = home.join("claude-work");
        assert_eq!(super::claude_skill_home(&home, Some(custom.clone().into_os_string())), custom);
        for configured in [None, Some("".into()), Some("relative".into())] {
            assert_eq!(super::claude_skill_home(&home, configured), home.join(".claude"));
        }
    }

    #[test]
    fn minimax_session_id_comes_from_the_session_directory() {
        let path = Path::new(
            "C:/Users/test/.minimax/v2/sessions/2026/08/18/08-51-37-739-session_bXZzXzE5/messages.jsonl",
        );
        assert_eq!(
            session_id_for_path("minimax", path).as_deref(),
            Some("08-51-37-739-session_bXZzXzE5")
        );
    }

    #[test]
    fn kimi_session_id_comes_from_the_conversation_directory() {
        let path = Path::new(
            "F:/KimiData/daimon-share/daimon/runtime/kimi-code/home/sessions/wd_demo/conv-abc123/agents/main/wire.jsonl",
        );
        assert_eq!(
            session_id_for_path("kimi", path).as_deref(),
            Some("conv-abc123")
        );
    }

    #[test]
    fn codex_session_id_keeps_the_trailing_uuid() {
        let path = Path::new(
            "C:/Users/test/.codex/sessions/2026/08/18/rollout-2026-08-18T08-00-00-019f8e90-36f5-71a2-bddf-f0fe9ee23b57.jsonl",
        );
        assert_eq!(
            session_id_for_path("codex", path).as_deref(),
            Some("019f8e90-36f5-71a2-bddf-f0fe9ee23b57")
        );
    }

    #[test]
    fn dsh_session_id_comes_from_the_session_directory() {
        // 旧代际存在时被跳过，只有目录内最高一代产出会话 id。
        let directory = std::env::temp_dir().join(format!(
            "dsh-session-id-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let session_dir = directory.join("session-ae727f3e-6e3f-4b87-97de-ca5da89d2973");
        std::fs::create_dir_all(&session_dir).unwrap();
        std::fs::write(session_dir.join("session.v3.jsonl.zstd"), []).unwrap();
        let v4 = session_dir.join("session.v4.jsonl.zstd");
        std::fs::write(&v4, []).unwrap();
        assert_eq!(
            session_id_for_path("dsh", &v4).as_deref(),
            Some("session-ae727f3e-6e3f-4b87-97de-ca5da89d2973")
        );
        assert!(session_id_for_path(
            "dsh",
            &session_dir.join("session.v3.jsonl.zstd")
        )
        .is_none());
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn copilot_session_id_comes_only_from_the_session_event_log() {
        let session = "c96d5d72-5c45-4b63-81a5-9b50f3cde5cd";
        let events = format!("C:/Users/test/.copilot/session-state/{session}/events.jsonl");
        assert_eq!(session_id_for_path("copilot", Path::new(&events)).as_deref(), Some(session));
        let user_file = format!("C:/Users/test/.copilot/session-state/{session}/files/data.jsonl");
        assert!(session_id_for_path("copilot", Path::new(&user_file)).is_none());
        let nested = format!("C:/Users/test/.copilot/session-state/{session}/files/export/events.jsonl");
        assert!(session_id_for_path("copilot", Path::new(&nested)).is_none());
    }

    #[test]
    fn gemini_session_id_extracts_short_id() {
        let path = Path::new("C:/Users/test/.gemini/tmp/worker-2/chats/session-2026-11-03T19-04-a1b2c3d4.jsonl");
        assert_eq!(session_id_for_path("gemini", path).as_deref(), Some("a1b2c3d4"));
    }

    #[test]
    fn antigravity_session_id_extracts_from_workspace_or_stem() {
        let path = Path::new("F:/Projects/my-app/.gemini/antigravity/transcript.jsonl");
        assert_eq!(session_id_for_path("antigravity", path).as_deref(), Some("my-app"));
    }
}
