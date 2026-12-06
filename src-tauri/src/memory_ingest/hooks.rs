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

pub(super) fn agent_settings_path(agent_type: &str) -> Option<PathBuf> {
    if agent_type == "qoder" {
        // Qoder 国际版在 ~/.qoder，国内版在 ~/.qoder-cn；由注册表按实际
        // 活动目录（含用户覆盖）选出配置主目录。
        return crate::agent_sources::config_home("qoder").map(|home| home.join("settings.json"));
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

/// Install hooks for an adapter that implements the command-hook shape.  The
/// configuration paths stay explicit per harness; one Agent is never written
/// into another Agent's settings file.
pub(super) fn install_hook_for(agent_type: String) -> Result<Vec<String>, String> {
    match agent_type.as_str() {
        "claude" | "qoder" | "codex" | "workbuddy" | "gemini" => install_command_hooks(&agent_type),
        // DSH 无命令式 Hook：注入由 cordis pre-step 插件承载（见 dsh_injection）。
        "dsh" => crate::dsh_injection::install(),
        // Antigravity 的 hooks.json 是“命名 hook → 扁平 handler 数组”形状，
        // 与 Claude 系的事件分组结构不同，走独立安装器。
        "antigravity" => install_antigravity_hooks(),
        other => Err(format!("暂不支持的 Agent 类型: {other}")),
    }
}

/// 某 Agent 需要登记的 hook 事件集：(事件, 是否注入类命令)。Claude 系用
/// 四事件全集；Gemini CLI 无 Stop/PostToolUse 等价物，采集由转录扫描负责，
/// 只装 SessionStart（会话启动注入）与 BeforeAgent（每轮注入 + 沉淀）。
pub(super) fn command_hook_events(agent_type: &str) -> Vec<(&'static str, bool)> {
    match agent_type {
        "gemini" => vec![("BeforeAgent", true), ("SessionStart", true)],
        _ => vec![
            (per_turn_hook_event(agent_type), true),
            ("PostToolUse", false),
            ("Stop", false),
            ("SessionStart", true),
        ],
    }
}

pub(super) fn install_command_hooks(agent_type: &str) -> Result<Vec<String>, String> {
    let path = agent_settings_path(agent_type).ok_or("无法定位用户主目录")?;
    let mut settings: Value = std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| json!({}));

    let hooks = settings
        .get_mut("hooks")
        .map(|h| h.take())
        .unwrap_or_else(|| json!({}));
    let mut hooks = if hooks.is_object() { hooks } else { json!({}) };

    let command = hook_command(agent_type)?;
    let inject_command = hook_inject_command(agent_type);
    let prompt_command = hook_prompt_command(agent_type)?;
    let mut installed = Vec::new();
    // SessionStart 注入 L3+L2；每轮提问事件（per_turn_hook_event）单次 POST
    // 完成沉淀与 L3 更新。两者均传递事件 JSON，以便端点按 session_id 独立门控。
    let per_turn = per_turn_hook_event(agent_type);
    for (event, is_inject) in command_hook_events(agent_type) {
        let hook_command_for_event = if event == "SessionStart" {
            &inject_command
        } else if event == per_turn {
            &prompt_command
        } else {
            &command
        };
        // 已有的该事件配置保留；若未包含我们的 hook 则追加
        let existing = hooks.get(event).cloned().unwrap_or_else(|| json!([]));
        let contains_ours = serde_json::to_string(&existing)
            .map(|s| s.contains(HOOK_MARKER))
            .unwrap_or(false);
        if contains_ours && !is_inject {
            continue;
        }
        let mut arr = if existing.is_array() {
            existing.as_array().unwrap().clone()
        } else {
            vec![]
        };
        // 注入命令可能随版本演进（例如补充 source 标识、升级为每轮注入）；
        // 始终把我们旧版的注入 hook 替换为最新命令，其余事件的已有配置保持不动。
        if is_inject {
            arr.retain(|item| {
                serde_json::to_string(item)
                    .map(|s| !s.contains(HOOK_MARKER))
                    .unwrap_or(true)
            });
        }
        arr.push(json!({
            "hooks": [{"type": "command", "command": hook_command_for_event}]
        }));
        hooks[event] = Value::Array(arr);
        installed.push(event.to_string());
    }

    settings["hooks"] = hooks;
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(
        &path,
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
    let mut settings: Value = std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| json!({}));
    if !settings.is_object() {
        return Err(format!("{} 不是 JSON 对象，未修改文件", path.display()));
    }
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

/// 卸载本工具注入的 hook 回调（只移除包含 memory/hook 的命令，保留其他配置）。
pub(super) fn uninstall_hook_for(agent_type: String) -> Result<(), String> {
    if agent_type == "dsh" {
        return crate::dsh_injection::uninstall();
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
        "claude" | "qoder" | "codex" | "workbuddy" | "gemini"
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
    let Some(hooks) = settings.get_mut("hooks") else {
        return Ok(());
    };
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
                list.retain(|item| {
                    serde_json::to_string(item)
                        .map(|s| !s.contains(HOOK_MARKER))
                        .unwrap_or(true)
                });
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

/// 检查某类 Agent 是否已安装记忆 hook。
pub(super) async fn hook_status_for(agent_type: String) -> Result<HookStatus, String> {
    if agent_type == "dsh" {
        let (installed, events) = crate::dsh_injection::status();
        return Ok(HookStatus {
            installed,
            agent_type,
            events,
        });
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
                            .map(|items| {
                                items.iter().any(|item| {
                                    serde_json::to_string(item)
                                        .map(|item| {
                                            item.contains(HOOK_MARKER)
                                                && item.contains("memory/context?source=")
                                                && item.contains("-X POST")
                                                && item.contains("--data-binary")
                                        })
                                        .unwrap_or(false)
                                })
                            })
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
        "claude" | "qoder" | "codex" | "workbuddy" | "gemini"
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
                // 注入类事件（SessionStart / 每轮提问事件）还要求命令是新版
                // 注入形态；旧版命令不计入，引导升级。
                let inject_events: Vec<&str> = command_hook_events(&agent_type)
                    .into_iter()
                    .filter(|(_, is_inject)| *is_inject)
                    .map(|(event, _)| event)
                    .collect();
                let events = command_hook_events(&agent_type)
                    .into_iter()
                    .filter(|(e, is_inject)| {
                        settings
                            .get("hooks")
                            .and_then(|hooks| hooks.get(*e))
                            .and_then(Value::as_array)
                            .map(|items| {
                                items.iter().any(|item| {
                                    serde_json::to_string(item)
                                        .map(|item| {
                                            item.contains(HOOK_MARKER)
                                                && (!is_inject
                                                    || (item.contains("memory/context?source=")
                                                        && item.contains("-X POST")
                                                        && item.contains("--data-binary")))
                                        })
                                        .unwrap_or(false)
                                })
                            })
                            .unwrap_or(false)
                    })
                    .map(|(event, _)| event.to_string())
                    .collect::<Vec<_>>();
                return Ok(HookStatus {
                    installed: inject_events
                        .iter()
                        .all(|event| events.iter().any(|installed| installed == event)),
                    agent_type,
                    events,
                });
            }
        }
    }
    Ok(HookStatus {
        installed: false,
        agent_type,
        events: vec![],
    })
}
