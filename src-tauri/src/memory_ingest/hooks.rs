//! External Agent hook installation, uninstallation, and status detection.

use super::*;

/// Stable marker used to recognise entries injected by HiveDock.  Do not
/// use the HTTP address here: the hook server port is user configurable.
pub(super) const HOOK_MARKER: &str = "X-Agent-Manager-Hook";
pub(super) const CLAUDE_SETTINGS: &str = ".claude/settings.json";
pub(super) const CODEX_HOOKS: &str = ".codex/hooks.json";
pub(super) const WORKBUDDY_SETTINGS: &str = ".workbuddy/settings.json";
pub(super) const GEMINI_SETTINGS: &str = ".gemini/settings.json";
pub(super) const ANTIGRAVITY_HOOKS: &str = ".gemini/config/hooks.json";
/// Antigravity hooks.json 按命名 hook 分组；我们占用一个稳定键，卸载只删该键。
pub(super) const ANTIGRAVITY_HOOK_KEY: &str = "hivedock-memory";
/// 旧版 Antigravity 命名 hook 键：安装时自动迁移清理，卸载与状态探测同步兼容。
pub(super) const LEGACY_ANTIGRAVITY_HOOK_KEY: &str = "vibe-assistant-memory";
/// Kimi 桌面端每次同步都会整体重写自己的 config.toml（其中的 `[[hooks]]`
/// 随之丢失），因此 Hook 通过托管插件清单的 `hooks` 字段交付；桌面端引擎
/// 与独立 CLI 都从 `plugins/installed.json` 登记的插件加载 Hook。
pub(super) const KIMI_HOOK_PLUGIN_ID: &str = "hivedock-memory-hooks";
/// Copilot 从 `<COPILOT_HOME>/hooks/*.json` 加载个人 Hook；这份文件整份归我们。
pub(super) const COPILOT_HOOK_FILE: &str = "hivedock-memory.json";
/// 外部 Agent 等待单个 Hook 的上限（秒）。curl 自身 5 秒超时，这里留出进程
/// 启动余量；MiniMax Code 要求 1–10 秒。
const HOOK_TIMEOUT_SECS: u64 = 10;

pub(super) fn agent_settings_path(agent_type: &str) -> Option<PathBuf> {
    match agent_type {
        // Qoder 国际版在 ~/.qoder，国内版在 ~/.qoder-cn；由注册表按实际
        // 活动目录（含用户覆盖）选出配置主目录。
        "qoder" => {
            return crate::agent_sources::config_home("qoder").map(|home| home.join("settings.json"))
        }
        // ZCode 的用户级 Hook 与 MCP 同在 <ZCode 主目录>/cli/config.json。
        "zcode" => {
            return crate::agent_sources::config_home("zcode")
                .map(|home| home.join("cli").join("config.json"))
        }
        // MiniMax Code 的用户 Hook 在数据目录（可迁移）下的 hooks.json。
        "minimax" => {
            return crate::agent_sources::config_home("minimax").map(|home| home.join("hooks.json"))
        }
        "copilot" => {
            return crate::agent_sources::config_home("copilot")
                .map(|home| home.join("hooks").join(COPILOT_HOOK_FILE))
        }
        _ => {}
    }
    let relative = match agent_type {
        "claude" => CLAUDE_SETTINGS,
        "codex" => CODEX_HOOKS,
        "workbuddy" => WORKBUDDY_SETTINGS,
        // Gemini CLI 的 hooks 与 mcpServers 同住 ~/.gemini/settings.json。
        "gemini" => GEMINI_SETTINGS,
        // Antigravity 的全局生命周期钩子在 ~/.gemini/config/hooks.json。
        "antigravity" => ANTIGRAVITY_HOOKS,
        _ => return None,
    };
    dirs_next::home_dir().map(|h| h.join(relative))
}

/// 各 Agent 的“每轮提问”hook 事件名。Claude 系是 UserPromptSubmit；
/// Gemini CLI 在模型介入前触发 BeforeAgent；Antigravity 在每次调用前触发
/// PreInvocation。三者共用同一注入端点，仅事件名与响应信封不同。
pub(super) fn per_turn_hook_event(agent_type: &str) -> &'static str {
    match agent_type {
        "gemini" => "BeforeAgent",
        "antigravity" => "PreInvocation",
        _ => "UserPromptSubmit",
    }
}

pub(super) fn hook_command(agent_type: &str) -> Result<String, String> {
    let url = format!(
        "http://127.0.0.1:{}/memory/hook?source={agent_type}",
        crate::agent_http::AGENT_HTTP_PORT
    );
    let marker = format!(r#" -H "{HOOK_MARKER}: 1""#);

    if cfg!(windows) {
        Ok(format!(
            r#"curl.exe -fsS --max-time 5 -X POST "{url}" -H "Content-Type: application/json" --data-binary "@-" -o NUL{marker}"#
        ))
    } else {
        Ok(format!(
            r#"curl -fsS --max-time 5 -X POST '{url}' -H 'Content-Type: application/json' --data-binary '@-' -o /dev/null{marker}"#
        ))
    }
}

/// SessionStart 注入 hook：拉取 L3 长期记忆 + L2 近 30 天工作记忆合并写到
/// stdout。stdin 的事件 JSON 一并送到端点，供会话级门控识别 session_id。
/// 端点按来源返回 Claude 形态的结构化 JSON。
pub(super) fn hook_inject_command(agent_type: &str) -> String {
    let url = format!(
        "http://127.0.0.1:{}/memory/context?source={agent_type}&event=SessionStart",
        crate::agent_http::AGENT_HTTP_PORT
    );
    let marker = format!(r#" -H "{HOOK_MARKER}: 1""#);
    if cfg!(windows) {
        format!(r#"curl.exe -fsS --max-time 5 -X POST "{url}" -H "Content-Type: application/json" --data-binary "@-"{marker}"#)
    } else {
        format!(r#"curl -fsS --max-time 5 -X POST '{url}' -H 'Content-Type: application/json' --data-binary '@-' {marker}"#)
    }
}

/// 每轮提问注入 hook：与 UserPromptSubmit 等价的事件（见 per_turn_hook_event）
/// 由同一 POST 完成记忆沉淀与 L3 注入，避免 stdin 被第一条命令消费后丢失
/// session_id。端点按会话和内容指纹门控；写出成功后才更新门控和 Hook 账本。
/// 应用未运行时 curl 失败，不阻断提问。
pub(super) fn hook_prompt_command(agent_type: &str) -> Result<String, String> {
    let inject_url = format!(
        "http://127.0.0.1:{}/memory/context?source={agent_type}&event={}",
        crate::agent_http::AGENT_HTTP_PORT,
        per_turn_hook_event(agent_type),
    );
    let marker = format!(r#" -H "{HOOK_MARKER}: 1""#);
    if cfg!(windows) {
        Ok(format!(r#"curl.exe -fsS --max-time 5 -X POST "{inject_url}" -H "Content-Type: application/json" --data-binary "@-"{marker}"#))
    } else {
        Ok(format!(r#"curl -fsS --max-time 5 -X POST '{inject_url}' -H 'Content-Type: application/json' --data-binary '@-' {marker}"#))
    }
}

/// 某事件应登记的命令：SessionStart 与每轮提问事件走注入端点，其余走采集端点。
fn command_for_event(agent_type: &str, event: &str) -> Result<String, String> {
    if event == "SessionStart" {
        Ok(hook_inject_command(agent_type))
    } else if event == per_turn_hook_event(agent_type) {
        hook_prompt_command(agent_type)
    } else {
        hook_command(agent_type)
    }
}

/// Install hooks for an adapter that implements the command-hook shape.  The
/// configuration paths stay explicit per harness; one Agent is never written
/// into another Agent's settings file.
pub(super) fn install_hook_for(agent_type: String) -> Result<Vec<String>, String> {
    match agent_type.as_str() {
        "claude" | "qoder" | "codex" | "workbuddy" | "gemini" | "zcode" | "minimax" => {
            install_command_hooks(&agent_type)
        }
        // DSH 无命令式 Hook：注入由 cordis pre-step 插件承载（见 dsh_injection）。
        "dsh" => crate::dsh_injection::install(),
        // Antigravity 的 hooks.json 是“命名 hook → 扁平 handler 数组”形状，
        // 与 Claude 系的事件分组结构不同，走独立安装器。
        "antigravity" => install_antigravity_hooks(),
        "kimi" => install_kimi_hook_plugin(),
        "copilot" => install_copilot_hooks(),
        other => Err(format!("暂不支持的 Agent 类型: {other}")),
    }
}

/// 某 Agent 需要登记的 hook 事件集：(事件, 是否注入类命令)。Claude 系用
/// 四事件全集；Gemini CLI 用 BeforeAgent 每轮注入 + 沉淀提问、AfterAgent
/// 在回合结束时带回 `prompt_response`（Stop 的等价事件）。ZCode、MiniMax
/// Code、Kimi、Copilot 不装 PostToolUse：它只刷新会话活跃时间，却要在每次
/// 工具调用时多起一个进程。
pub(super) fn command_hook_events(agent_type: &str) -> Vec<(&'static str, bool)> {
    match agent_type {
        "gemini" => vec![("BeforeAgent", true), ("SessionStart", true), ("AfterAgent", false)],
        "zcode" | "minimax" | "kimi" | "copilot" => vec![
            ("UserPromptSubmit", true),
            ("Stop", false),
            ("SessionStart", true),
        ],
        _ => vec![
            (per_turn_hook_event(agent_type), true),
            ("PostToolUse", false),
            ("Stop", false),
            ("SessionStart", true),
        ],
    }
}

/// Claude 系 hooks 配置在各 Agent 间的结构差异。
struct CommandHookLayout {
    /// 事件映射（事件名 → 分组数组）所在的节点路径。
    events_path: &'static [&'static str],
    /// 需要置为 true 的 Hook 总开关；没有总开关的 Agent 为 None。
    enable_flag: Option<&'static [&'static str]>,
    /// 每个 handler 在 type/command 之外需要的字段。
    handler_extra: Value,
}

fn command_hook_layout(agent_type: &str) -> CommandHookLayout {
    match agent_type {
        // ZCode：hooks.events 下按事件分组，hooks.enabled 必须为 true 才执行。
        // 其 schema 严格校验，handler 只写它认识的字段；onError=allow 保证
        // HiveDock 未运行时不阻断会话。
        "zcode" => CommandHookLayout {
            events_path: &["hooks", "events"],
            enable_flag: Some(&["hooks", "enabled"]),
            handler_extra: json!({"timeoutMs": HOOK_TIMEOUT_SECS * 1000, "onError": "allow"}),
        },
        // MiniMax Code：hooks.json 顶层 enabled=true 才执行用户 Hook；
        // timeout 以秒计且限定 1–10。
        "minimax" => CommandHookLayout {
            events_path: &["hooks"],
            enable_flag: Some(&["enabled"]),
            handler_extra: json!({"timeout": HOOK_TIMEOUT_SECS}),
        },
        _ => CommandHookLayout {
            events_path: &["hooks"],
            enable_flag: None,
            handler_extra: json!({}),
        },
    }
}

fn value_at<'a>(root: &'a Value, path: &[&str]) -> Option<&'a Value> {
    path.iter().try_fold(root, |node, key| node.get(*key))
}

fn value_at_mut<'a>(root: &'a mut Value, path: &[&str]) -> Option<&'a mut Value> {
    path.iter().try_fold(root, |node, key| node.get_mut(*key))
}

/// 事件映射里是否还有不属于 HiveDock 的 Hook。
fn has_foreign_hooks(events: &Value) -> bool {
    events.as_object().is_some_and(|events| {
        events.values().any(|items| {
            items
                .as_array()
                .is_some_and(|items| items.iter().any(|item| !contains_marker(item)))
        })
    })
}

/// 事件映射里是否还有任何 Hook。
fn has_any_hooks(events: &Value) -> bool {
    events.as_object().is_some_and(|events| {
        events
            .values()
            .any(|items| items.as_array().is_some_and(|items| !items.is_empty()))
    })
}

/// 逐级取出（必要时创建）对象节点。安装前已由 validate_hook_structure 拒绝
/// 路径上的非对象值，这里的替换只作为不可达情况的兜底。
fn object_at_mut<'a>(root: &'a mut Value, path: &[&str]) -> &'a mut Value {
    let mut node = root;
    for key in path {
        if !node.is_object() {
            *node = json!({});
        }
        let object = node.as_object_mut().expect("node was just made an object");
        let child = object.entry(key.to_string()).or_insert_with(|| json!({}));
        if !child.is_object() {
            *child = json!({});
        }
        node = child;
    }
    node
}

fn contains_marker(item: &Value) -> bool {
    serde_json::to_string(item)
        .map(|text| text.contains(HOOK_MARKER))
        .unwrap_or(false)
}

/// 注入类事件还要求命令是新版注入形态；旧版命令不计入，引导升级。
fn is_current_inject_item(item: &Value) -> bool {
    serde_json::to_string(item)
        .map(|item| {
            item.contains(HOOK_MARKER)
                && item.contains("memory/context?source=")
                && item.contains("-X POST")
                && item.contains("--data-binary")
        })
        .unwrap_or(false)
}

/// 读取要写入 Hook 的配置文件。只有文件不存在或内容为空时才从空对象开始。
/// 读取失败（被占用、无权限、非 UTF-8）、不是合法 JSON 或顶层不是对象时一律
/// 拒绝写入：这些文件还承载 MCP、权限、模型等设置，用只含 hooks 的新内容
/// 覆盖会让它们全部丢失。Gemini CLI 允许 settings.json 带注释，严格 JSON
/// 解析器读不了它，同样不能当成空文件处理。
fn read_settings_for_install(path: &Path) -> Result<Value, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(json!({})),
        Err(error) => return Err(format!("读取 {} 失败，未修改文件：{error}", path.display())),
    };
    // Windows 编辑器常写入 UTF-8 BOM，严格 JSON 解析器不接受它。
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    if text.trim().is_empty() {
        return Ok(json!({}));
    }
    match serde_json::from_str::<Value>(text) {
        Ok(value) if value.is_object() => Ok(value),
        Ok(_) => Err(format!("{} 的顶层不是 JSON 对象，未修改文件", path.display())),
        Err(error) => Err(format!(
            "{} 不是有效的 JSON（{error}），可能含注释或语法错误，未修改文件。请修正后再安装",
            path.display()
        )),
    }
}

/// 安装会写入的节点必须是预期类型：hooks 路径上已有的值必须是对象，
/// 已有的事件配置必须是数组，总开关所在节点必须是对象。否则拒绝写入，
/// 不把用户的配置替换成空对象或空数组。
fn validate_hook_structure(settings: &Value, agent_type: &str, layout: &CommandHookLayout, path: &Path) -> Result<(), String> {
    let invalid = |key: String, expected: &str| {
        format!("{} 中的 {key} 不是{expected}，未修改文件。请修正后再安装", path.display())
    };
    let mut node = settings;
    for (depth, key) in layout.events_path.iter().enumerate() {
        match node.get(*key) {
            None => break,
            Some(child) if child.is_object() => node = child,
            Some(_) => return Err(invalid(layout.events_path[..=depth].join("."), "对象")),
        }
        if depth + 1 == layout.events_path.len() {
            for (event, _) in command_hook_events(agent_type) {
                if node.get(event).is_some_and(|items| !items.is_array()) {
                    return Err(invalid(format!("{}.{event}", layout.events_path.join(".")), "数组"));
                }
            }
        }
    }
    if let Some((_, parents)) = layout.enable_flag.and_then(|flag| flag.split_last()) {
        let mut node = settings;
        for (depth, key) in parents.iter().enumerate() {
            match node.get(*key) {
                None => break,
                Some(child) if child.is_object() => node = child,
                Some(_) => return Err(invalid(parents[..=depth].join("."), "对象")),
            }
        }
    }
    Ok(())
}

pub(super) fn install_command_hooks(agent_type: &str) -> Result<Vec<String>, String> {
    let path = agent_settings_path(agent_type).ok_or("无法定位用户主目录")?;
    install_command_hooks_at(agent_type, &path)
}

fn install_command_hooks_at(agent_type: &str, path: &Path) -> Result<Vec<String>, String> {
    let layout = command_hook_layout(agent_type);
    let mut settings = read_settings_for_install(path)?;
    validate_hook_structure(&settings, agent_type, &layout, path)?;
    // 总开关被用户显式关闭时，打开它会连带启用用户自己停用的 Hook；
    // 此时不替用户做决定。开关缺省（多数 Agent 默认关闭）或没有其他 Hook
    // 时才由我们打开。
    if let Some(flag) = layout.enable_flag {
        let disabled = value_at(&settings, flag).and_then(Value::as_bool) == Some(false);
        let foreign = value_at(&settings, layout.events_path).is_some_and(has_foreign_hooks);
        if disabled && foreign {
            return Err(format!(
                "{} 中的 Hook 总开关已被关闭，且还配置了其他 Hook；打开总开关会一并启用它们，未修改文件。请先自行打开总开关再安装",
                path.display()
            ));
        }
    }

    let hooks = object_at_mut(&mut settings, layout.events_path);
    let mut installed = Vec::new();
    // SessionStart 注入 L3+L2；每轮提问事件（per_turn_hook_event）单次 POST
    // 完成沉淀与 L3 更新。两者均传递事件 JSON，以便端点按 session_id 独立门控。
    for (event, is_inject) in command_hook_events(agent_type) {
        let hook_command_for_event = command_for_event(agent_type, event)?;
        // 已有的该事件配置保留；若未包含我们的 hook 则追加
        let existing = hooks.get(event).cloned().unwrap_or_else(|| json!([]));
        let contains_ours = contains_marker(&existing);
        if contains_ours && !is_inject {
            continue;
        }
        let mut arr = existing.as_array().cloned().unwrap_or_default();
        // 注入命令可能随版本演进（例如补充 source 标识、升级为每轮注入）；
        // 始终把我们旧版的注入 hook 替换为最新命令，其余事件的已有配置保持不动。
        if is_inject {
            arr.retain(|item| !contains_marker(item));
        }
        let mut handler = json!({"type": "command", "command": hook_command_for_event});
        if let (Some(handler), Some(extra)) = (handler.as_object_mut(), layout.handler_extra.as_object()) {
            for (key, value) in extra {
                handler.insert(key.clone(), value.clone());
            }
        }
        arr.push(json!({ "hooks": [handler] }));
        hooks[event] = Value::Array(arr);
        installed.push(event.to_string());
    }
    if let Some(flag) = layout.enable_flag {
        if let Some((last, parents)) = flag.split_last() {
            object_at_mut(&mut settings, parents)[*last] = json!(true);
        }
    }

    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(
        path,
        serde_json::to_string_pretty(&settings).map_err(|e| e.to_string())?,
    )
    .map_err(|e| format!("写入 {} 失败: {e}", path.display()))?;
    Ok(installed)
}

/// Antigravity hooks.json：顶层是「命名 hook → 事件 → 扁平 handler 数组」，
/// SessionStart / PreInvocation 等生命周期事件不使用 matcher/hooks 分组。
/// 我们独占 `hivedock-memory` 一个命名 hook，重装即覆盖，卸载只删该键，
/// 用户其余命名 hook 原样保留。
pub(super) fn install_antigravity_hooks() -> Result<Vec<String>, String> {
    let path = agent_settings_path("antigravity").ok_or("无法定位用户主目录")?;
    // 其余命名 hook 都在同一个文件里，读不了或解析不了时绝不能覆盖。
    let mut settings = read_settings_for_install(&path)?;
    let inject_command = hook_inject_command("antigravity");
    let prompt_command = hook_prompt_command("antigravity")?;
    if let Some(object) = settings.as_object_mut() {
        object.remove(LEGACY_ANTIGRAVITY_HOOK_KEY);
    }
    settings[ANTIGRAVITY_HOOK_KEY] = json!({
        "SessionStart": [{"type": "command", "command": inject_command}],
        "PreInvocation": [{"type": "command", "command": prompt_command}],
    });
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(
        &path,
        serde_json::to_string_pretty(&settings).map_err(|e| e.to_string())?,
    )
    .map_err(|e| format!("写入 {} 失败: {e}", path.display()))?;
    Ok(vec!["SessionStart".into(), "PreInvocation".into()])
}

// ── Kimi：托管插件交付 Hook ──────────────────────────────────────────────────

/// 每个真实存在的 Kimi 主目录（桌面端引擎目录、独立 CLI 目录）各放一份插件。
fn kimi_hook_plugin_roots() -> Vec<PathBuf> {
    crate::agent_sources::kimi_code_homes()
        .into_iter()
        .map(|home| home.join("plugins").join("managed").join(KIMI_HOOK_PLUGIN_ID))
        .collect()
}

/// Kimi 插件清单的 `hooks` 是扁平数组：`{event, command, timeout(秒)}`，
/// 与 config.toml 的 `[[hooks]]` 同一 schema（严格校验，不写额外字段）。
fn install_kimi_hook_plugin() -> Result<Vec<String>, String> {
    let roots = kimi_hook_plugin_roots();
    if roots.is_empty() {
        return Err("无法定位 Kimi Code 主目录".into());
    }
    let mut hooks = Vec::new();
    let mut events = Vec::new();
    for (event, _) in command_hook_events("kimi") {
        hooks.push(json!({
            "event": event,
            "command": command_for_event("kimi", event)?,
            "timeout": HOOK_TIMEOUT_SECS,
        }));
        events.push(event.to_string());
    }
    let manifest = json!({
        "$schema": "https://kimi.com/schemas/kimi.plugin.schema.json",
        "name": KIMI_HOOK_PLUGIN_ID,
        "version": "1.0.0",
        "description": "HiveDock memory capture and injection hooks",
        "hooks": hooks,
    });
    let text = serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?;
    for root in &roots {
        std::fs::create_dir_all(root).map_err(|e| format!("创建 {} 失败: {e}", root.display()))?;
        let manifest_path = root.join("kimi.plugin.json");
        std::fs::write(&manifest_path, &text)
            .map_err(|e| format!("写入 {} 失败: {e}", manifest_path.display()))?;
        crate::agent_sources::kimi_register_local_plugin(root, KIMI_HOOK_PLUGIN_ID)?;
    }
    Ok(events)
}

fn uninstall_kimi_hook_plugin() -> Result<(), String> {
    for root in kimi_hook_plugin_roots() {
        crate::agent_sources::kimi_unregister_local_plugin(&root, KIMI_HOOK_PLUGIN_ID)?;
        let manifest_path = root.join("kimi.plugin.json");
        if manifest_path.is_file() {
            std::fs::remove_file(&manifest_path)
                .map_err(|e| format!("删除 {} 失败: {e}", manifest_path.display()))?;
        }
        // 只在插件目录已空时移除目录本身，不动用户放进来的其他文件。
        let _ = std::fs::remove_dir(&root);
    }
    Ok(())
}

/// 已登记且清单含我们命令的事件；多个 Kimi 主目录取交集，任一缺失都提示修复。
fn kimi_hook_plugin_events() -> Vec<String> {
    let mut common: Option<Vec<String>> = None;
    for root in kimi_hook_plugin_roots() {
        let registered = crate::agent_sources::kimi_local_plugin_enabled(&root, KIMI_HOOK_PLUGIN_ID);
        let manifest = std::fs::read_to_string(root.join("kimi.plugin.json"))
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok());
        let hooks = manifest
            .as_ref()
            .and_then(|manifest| manifest.get("hooks"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let events = command_hook_events("kimi")
            .into_iter()
            .filter(|(event, is_inject)| {
                registered
                    && hooks.iter().any(|hook| {
                        hook.get("event").and_then(Value::as_str) == Some(*event)
                            && if *is_inject { is_current_inject_item(hook) } else { contains_marker(hook) }
                    })
            })
            .map(|(event, _)| event.to_string())
            .collect::<Vec<_>>();
        common = Some(match common {
            None => events,
            Some(previous) => previous.into_iter().filter(|event| events.contains(event)).collect(),
        });
    }
    common.unwrap_or_default()
}

// ── Copilot：个人 Hook 文件 ──────────────────────────────────────────────────

/// Copilot 在 Windows 上用 PowerShell 执行命令型 Hook。PowerShell 会按控制台
/// 代码页转码管道文本，中文载荷与注入内容都会被破坏；这里直接以字节流读取
/// stdin、POST 并原样写回 stdout，完全绕开文本编码。
fn copilot_powershell_command(url: &str, forward_output: bool) -> String {
    let write = if forward_output {
        "$o=[Console]::OpenStandardOutput();$o.Write($r,0,$r.Length);$o.Flush();"
    } else {
        ""
    };
    format!(
        "$m=New-Object IO.MemoryStream;[Console]::OpenStandardInput().CopyTo($m);$w=New-Object Net.WebClient;$w.Proxy=$null;$w.Headers.Add('Content-Type','application/json');$w.Headers.Add('{HOOK_MARKER}','1');try{{$r=$w.UploadData('{url}','POST',$m.ToArray());{write}}}catch{{}}"
    )
}

fn copilot_bash_command(url: &str, forward_output: bool) -> String {
    let output = if forward_output { "" } else { " -o /dev/null" };
    format!(
        r#"curl -fsS --max-time 5 -X POST '{url}' -H 'Content-Type: application/json' --data-binary '@-'{output} -H "{HOOK_MARKER}: 1""#
    )
}

/// 事件名用 PascalCase：Copilot 据此按 Claude/VS Code 兼容格式下发
/// snake_case 载荷（hook_event_name、session_id、prompt），并解析
/// `hookSpecificOutput.additionalContext`，与其余 Agent 共用同一端点契约。
fn install_copilot_hooks() -> Result<Vec<String>, String> {
    let path = agent_settings_path("copilot").ok_or("无法定位 Copilot 配置目录")?;
    let port = crate::agent_http::AGENT_HTTP_PORT;
    let mut hooks = serde_json::Map::new();
    let mut events = Vec::new();
    for (event, is_inject) in command_hook_events("copilot") {
        let url = if is_inject {
            format!("http://127.0.0.1:{port}/memory/context?source=copilot&event={event}")
        } else {
            format!("http://127.0.0.1:{port}/memory/hook?source=copilot")
        };
        hooks.insert(
            event.to_string(),
            json!([{
                "type": "command",
                "bash": copilot_bash_command(&url, is_inject),
                "powershell": copilot_powershell_command(&url, is_inject),
                "timeoutSec": HOOK_TIMEOUT_SECS,
            }]),
        );
        events.push(event.to_string());
    }
    let document = json!({"version": 1, "hooks": hooks});
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建 {} 失败: {e}", parent.display()))?;
    }
    std::fs::write(
        &path,
        serde_json::to_string_pretty(&document).map_err(|e| e.to_string())?,
    )
    .map_err(|e| format!("写入 {} 失败: {e}", path.display()))?;
    Ok(events)
}

fn copilot_hook_events() -> Vec<String> {
    let Some(document) = agent_settings_path("copilot")
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
    else {
        return Vec::new();
    };
    command_hook_events("copilot")
        .into_iter()
        .filter(|(event, is_inject)| {
            document
                .get("hooks")
                .and_then(|hooks| hooks.get(*event))
                .and_then(Value::as_array)
                .is_some_and(|items| {
                    items.iter().any(|item| {
                        let text = serde_json::to_string(item).unwrap_or_default();
                        let endpoint = if *is_inject { "memory/context?source=copilot" } else { "memory/hook?source=copilot" };
                        text.contains(HOOK_MARKER) && text.contains(endpoint)
                    })
                })
        })
        .map(|(event, _)| event.to_string())
        .collect()
}

/// 卸载本工具注入的 hook 回调（只移除包含 memory/hook 的命令，保留其他配置）。
pub(super) fn uninstall_hook_for(agent_type: String) -> Result<(), String> {
    if agent_type == "dsh" {
        return crate::dsh_injection::uninstall();
    }
    if agent_type == "kimi" {
        return uninstall_kimi_hook_plugin();
    }
    // Copilot 的 Hook 文件整份归我们，卸载即删除该文件。
    if agent_type == "copilot" {
        if let Some(path) = agent_settings_path("copilot").filter(|path| path.is_file()) {
            std::fs::remove_file(&path).map_err(|e| format!("删除 {} 失败: {e}", path.display()))?;
        }
        return Ok(());
    }
    // Antigravity：只移除自己的命名 hook 键。
    if agent_type == "antigravity" {
        let path = agent_settings_path("antigravity").ok_or("无法定位用户主目录")?;
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Ok(());
        };
        let Ok(mut settings) = serde_json::from_str::<Value>(&text) else {
            return Ok(());
        };
        if let Some(object) = settings.as_object_mut() {
            object.remove(ANTIGRAVITY_HOOK_KEY);
            object.remove(LEGACY_ANTIGRAVITY_HOOK_KEY);
        }
        std::fs::write(
            &path,
            serde_json::to_string_pretty(&settings).map_err(|e| e.to_string())?,
        )
        .map_err(|e| format!("写入 {} 失败: {e}", path.display()))?;
        return Ok(());
    }
    if !matches!(
        agent_type.as_str(),
        "claude" | "qoder" | "codex" | "workbuddy" | "gemini" | "zcode" | "minimax"
    ) {
        return Ok(());
    }
    let path = agent_settings_path(&agent_type).ok_or("无法定位用户主目录")?;
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Ok(());
    };
    let Ok(mut settings) = serde_json::from_str::<Value>(&text) else {
        return Ok(());
    };
    let layout = command_hook_layout(&agent_type);
    let mut node = &mut settings;
    for key in layout.events_path {
        let Some(child) = node.get_mut(*key) else {
            return Ok(());
        };
        node = child;
    }
    let hooks = node;
    if !hooks.is_object() {
        return Ok(());
    }
    let watched: Vec<&str> = command_hook_events(&agent_type)
        .into_iter()
        .map(|(event, _)| event)
        .collect();
    for event in watched {
        if let Some(arr) = hooks.get_mut(event) {
            if let Some(list) = arr.as_array_mut() {
                list.retain(|item| !contains_marker(item));
            }
        }
    }
    // 还有用户自己的 Hook 时总开关保持原样；一个 Hook 都不剩时移除开关，
    // 恢复安装前的缺省（关闭）状态。
    let remaining = has_any_hooks(hooks);
    if !remaining {
        if let Some((last, parents)) = layout.enable_flag.and_then(|flag| flag.split_last()) {
            if let Some(parent) = value_at_mut(&mut settings, parents).and_then(Value::as_object_mut) {
                parent.remove(*last);
            }
        }
    }
    std::fs::write(
        &path,
        serde_json::to_string_pretty(&settings).map_err(|e| e.to_string())?,
    )
    .map_err(|e| format!("写入 {} 失败: {e}", path.display()))?;
    Ok(())
}

#[derive(serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub struct HookStatus {
    pub installed: bool,
    pub agent_type: String,
    pub events: Vec<String>,
}

/// 全部应装事件都在位才算安装完成；缺任何一个（含新版本新增的采集事件）
/// 都让界面提示修复。
fn status_from_events(agent_type: String, events: Vec<String>) -> HookStatus {
    let installed = command_hook_events(&agent_type)
        .iter()
        .all(|(event, _)| events.iter().any(|installed| installed == event));
    HookStatus {
        installed,
        agent_type,
        events,
    }
}

/// 检查某类 Agent 是否已安装记忆 hook。
pub(super) fn hook_status_for(agent_type: String) -> Result<HookStatus, String> {
    if agent_type == "dsh" {
        let (installed, events) = crate::dsh_injection::status();
        return Ok(HookStatus {
            installed,
            agent_type,
            events,
        });
    }
    if agent_type == "kimi" {
        let events = kimi_hook_plugin_events();
        return Ok(status_from_events(agent_type, events));
    }
    if agent_type == "copilot" {
        let events = copilot_hook_events();
        return Ok(status_from_events(agent_type, events));
    }
    // Antigravity：状态在命名 hook 键下，事件名即 SessionStart / PreInvocation。
    if agent_type == "antigravity" {
        if let Some(path) = agent_settings_path("antigravity") {
            if let Ok(text) = std::fs::read_to_string(&path) {
                let Ok(settings) = serde_json::from_str::<Value>(&text) else {
                    return Ok(HookStatus { installed: false, agent_type, events: vec![] });
                };
                let named = settings
                    .get(ANTIGRAVITY_HOOK_KEY)
                    .or_else(|| settings.get(LEGACY_ANTIGRAVITY_HOOK_KEY))
                    .unwrap_or(&Value::Null);
                let events = ["SessionStart", "PreInvocation"]
                    .iter()
                    .filter(|event| {
                        named
                            .get(*event)
                            .and_then(Value::as_array)
                            .map(|items| items.iter().any(is_current_inject_item))
                            .unwrap_or(false)
                    })
                    .map(|s| s.to_string())
                    .collect::<Vec<_>>();
                return Ok(HookStatus {
                    installed: events.iter().any(|event| event == "SessionStart")
                        && events.iter().any(|event| event == "PreInvocation"),
                    agent_type,
                    events,
                });
            }
        }
        return Ok(HookStatus { installed: false, agent_type, events: vec![] });
    }
    if matches!(
        agent_type.as_str(),
        "claude" | "qoder" | "codex" | "workbuddy" | "gemini" | "zcode" | "minimax"
    ) {
        if let Some(path) = agent_settings_path(&agent_type) {
            if let Ok(text) = std::fs::read_to_string(&path) {
                let Ok(settings) = serde_json::from_str::<Value>(&text) else {
                    return Ok(HookStatus {
                        installed: false,
                        agent_type,
                        events: vec![],
                    });
                };
                let layout = command_hook_layout(&agent_type);
                // 有总开关的 Agent，开关关闭时我们的 Hook 不会执行。
                let enabled = layout.enable_flag.is_none_or(|flag| {
                    value_at(&settings, flag).and_then(Value::as_bool) == Some(true)
                });
                let hooks = value_at(&settings, layout.events_path);
                let events = command_hook_events(&agent_type)
                    .into_iter()
                    .filter(|(e, is_inject)| {
                        enabled
                            && hooks
                                .and_then(|hooks| hooks.get(*e))
                                .and_then(Value::as_array)
                                .map(|items| {
                                    items.iter().any(|item| {
                                        if *is_inject { is_current_inject_item(item) } else { contains_marker(item) }
                                    })
                                })
                                .unwrap_or(false)
                    })
                    .map(|(event, _)| event.to_string())
                    .collect::<Vec<_>>();
                return Ok(status_from_events(agent_type, events));
            }
        }
    }
    Ok(HookStatus {
        installed: false,
        agent_type,
        events: vec![],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_hook_nodes_are_created_and_read_back() {
        let mut settings = json!({"mcp": {"servers": {}}, "hooks": {"timeoutMs": 60000}});
        object_at_mut(&mut settings, &["hooks", "events"])["Stop"] = json!([]);
        assert_eq!(value_at(&settings, &["hooks", "events", "Stop"]), Some(&json!([])));
        // 同级的其他配置原样保留。
        assert_eq!(settings["hooks"]["timeoutMs"], 60000);
        assert_eq!(settings["mcp"], json!({"servers": {}}));
    }

    fn temp_settings(content: Option<&[u8]>) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("hook-install-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        if let Some(content) = content {
            std::fs::write(&path, content).unwrap();
        }
        (dir, path)
    }

    #[test]
    fn unreadable_or_malformed_configs_are_never_overwritten() {
        let cases: [(&str, &[u8]); 4] = [
            // Gemini CLI strips comments before parsing; strict JSON cannot.
            ("gemini", b"{\n  // keep me\n  \"mcpServers\": {}\n}"),
            ("claude", b"{\"model\": \"opus\",}"),
            ("claude", b"[1, 2]"),
            // UTF-16 BOM: not readable as UTF-8 text.
            ("claude", b"\xff\xfe{\x00}\x00"),
        ];
        for (agent, content) in cases {
            let (dir, path) = temp_settings(Some(content));
            assert!(install_command_hooks_at(agent, &path).is_err(), "{agent}: {}", String::from_utf8_lossy(content));
            assert_eq!(std::fs::read(&path).unwrap(), content, "the file must stay byte-identical");
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn unexpected_hook_structure_is_refused_instead_of_replaced() {
        let cases = [
            ("claude", json!({"hooks": "disabled"})),
            ("claude", json!({"hooks": {"Stop": {"command": "echo mine"}}})),
            ("zcode", json!({"hooks": {"events": []}})),
        ];
        for (agent, value) in cases {
            let text = serde_json::to_string_pretty(&value).unwrap();
            let (dir, path) = temp_settings(Some(text.as_bytes()));
            assert!(install_command_hooks_at(agent, &path).is_err(), "{agent}: {value}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn valid_missing_blank_and_bom_configs_install_and_keep_existing_settings() {
        let original = "\u{feff}{\"model\": \"opus\", \"hooks\": {\"Stop\": [{\"hooks\": [{\"type\": \"command\", \"command\": \"echo mine\"}]}]}}";
        let (dir, path) = temp_settings(Some(original.as_bytes()));
        assert_eq!(install_command_hooks_at("claude", &path).unwrap().len(), 4);
        let written: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(written["model"], "opus");
        let stop = written["hooks"]["Stop"].as_array().unwrap();
        assert_eq!(stop.len(), 2);
        assert!(!contains_marker(&stop[0]) && contains_marker(&stop[1]));
        std::fs::remove_dir_all(dir).unwrap();
        for content in [None, Some(&b"  \n"[..])] {
            let (dir, path) = temp_settings(content);
            install_command_hooks_at("claude", &path).unwrap();
            let written: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            assert!(written["hooks"]["SessionStart"].is_array());
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn foreign_hooks_are_told_apart_from_ours() {
        let ours = json!({"hooks": [{"type": "command", "command": format!("curl -H \"{HOOK_MARKER}: 1\"")}]});
        let theirs = json!({"hooks": [{"type": "command", "command": "echo hi"}]});
        assert!(!has_foreign_hooks(&json!({"Stop": [ours.clone()]})));
        assert!(has_foreign_hooks(&json!({"Stop": [ours.clone(), theirs.clone()]})));
        assert!(has_any_hooks(&json!({"Stop": [ours]})));
        assert!(!has_any_hooks(&json!({"Stop": [], "SessionStart": []})));
        let mut settings = json!({"hooks": {"enabled": true, "events": {}}});
        value_at_mut(&mut settings, &["hooks"]).and_then(Value::as_object_mut).unwrap().remove("enabled");
        assert_eq!(settings, json!({"hooks": {"events": {}}}));
    }

    #[test]
    fn new_agents_skip_post_tool_use_and_gemini_captures_after_agent() {
        for agent in ["zcode", "minimax", "kimi", "copilot"] {
            let events = command_hook_events(agent);
            assert!(events.iter().all(|(event, _)| *event != "PostToolUse"), "{agent}");
            assert!(events.contains(&("Stop", false)), "{agent}");
            assert!(events.contains(&("UserPromptSubmit", true)), "{agent}");
            assert!(events.contains(&("SessionStart", true)), "{agent}");
        }
        assert!(command_hook_events("gemini").contains(&("AfterAgent", false)));
        assert_eq!(command_hook_events("claude").len(), 4);
    }

    #[test]
    fn status_requires_every_event_including_new_capture_events() {
        let partial = status_from_events("gemini".into(), vec!["BeforeAgent".into(), "SessionStart".into()]);
        assert!(!partial.installed);
        let complete = status_from_events(
            "gemini".into(),
            vec!["BeforeAgent".into(), "SessionStart".into(), "AfterAgent".into()],
        );
        assert!(complete.installed);
    }

    #[test]
    fn copilot_powershell_hook_streams_bytes_and_only_injects_when_asked() {
        let url = "http://127.0.0.1:9420/memory/context?source=copilot&event=SessionStart";
        let inject = copilot_powershell_command(url, true);
        assert!(inject.contains(HOOK_MARKER) && inject.contains(url));
        assert!(inject.contains("OpenStandardInput") && inject.contains("OpenStandardOutput"));
        assert!(inject.ends_with("}catch{}"));
        let capture = copilot_powershell_command(url, false);
        assert!(!capture.contains("OpenStandardOutput"));
        assert!(copilot_bash_command(url, false).contains("-o /dev/null"));
        assert!(!copilot_bash_command(url, true).contains("-o /dev/null"));
    }
}
