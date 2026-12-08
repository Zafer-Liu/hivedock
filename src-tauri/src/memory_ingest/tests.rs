static MANUAL_EXTRACTION_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

use super::{
    filter_l3_profile, has_l2_final_heading, hook_inject_command, hook_prompt_command,
    is_l2_analysis_preamble, is_usable_l3_profile, normalize_l2_document,
    output_language_directive, parse_typed_l1_candidates, read_antigravity_session,
    read_claude_session, read_claude_turn, read_codex_session, read_codex_turn,
    read_gemini_session, read_qoder_session, read_workbuddy_session,
    select_l2_evidence, strip_memory_thinking,
    unwrap_markdown_document_fence,
};

#[test]
fn manual_extraction_can_be_cancelled_and_restarted() {
    let _lock = MANUAL_EXTRACTION_TEST_LOCK.lock().unwrap();
    let first = super::ManualExtractionGuard::start().unwrap();
    assert!(!first.cancelled());
    assert!(super::ManualExtractionGuard::start().is_err());
    assert!(super::memory_ingest_cancel_organize());
    assert!(first.cancelled());
    drop(first);
    assert!(!super::memory_ingest_cancel_organize());
    let second = super::ManualExtractionGuard::start().unwrap();
    assert!(!second.cancelled());
}

#[tokio::test]
async fn manual_extraction_interrupts_pending_request() {
    let _lock = MANUAL_EXTRACTION_TEST_LOCK.lock().unwrap();
    let run = super::ManualExtractionGuard::start().unwrap();
    let waiting = async {
        run.wait_for_cancel().await;
        run.cancelled()
    };
    assert!(super::memory_ingest_cancel_organize());
    assert!(tokio::time::timeout(std::time::Duration::from_secs(1), waiting).await.unwrap());
    assert!(tokio::time::timeout(
        std::time::Duration::from_secs(1),
        run.extract("cancelled request never reaches the model"),
    ).await.unwrap().is_none());
}

#[test]
fn prompt_hook_posts_event_once_for_ingest_and_injection() {
    let command = hook_prompt_command("qoder").expect("command must build");
    assert!(command.contains("/memory/context?source=qoder&event=UserPromptSubmit"));
    assert!(command.contains("X-Agent-Manager-Hook: 1"));
    assert!(command.contains("-X POST"));
    assert!(command.contains("--data-binary"));
    assert!(!command.contains("/memory/hook?source="));
}

#[test]
fn session_start_and_prompt_hooks_request_distinct_context_scopes() {
    let session = hook_inject_command("claude");
    let prompt = hook_prompt_command("claude").expect("command must build");
    assert!(session.contains("event=SessionStart"));
    assert!(!session.contains("event=UserPromptSubmit"));
    assert!(prompt.contains("event=UserPromptSubmit"));
}

#[test]
fn assistant_thinking_is_removed_before_l0_and_l1_processing() {
    assert_eq!(
        strip_memory_thinking("assistant", "<think>内部推理</think>最终结论"),
        "最终结论"
    );
    assert_eq!(
        strip_memory_thinking("user", "<think>这是用户原文</think>"),
        "<think>这是用户原文</think>"
    );
}

#[test]
fn layer_refresh_due_predicates_match_scheduler_intent() {
    use super::{l2_refresh_due, l3_refresh_due, parse_doc_time};
    use chrono::DateTime;
    // 库里实际存的两种 rfc3339 形态（7 位与 6 位纳秒）都必须能解析。
    let seven = parse_doc_time("2026-10-04T02:53:24.592798300+00:00").expect("7-digit nanos");
    let six = parse_doc_time("2026-09-21T15:12:36.673637+00:00").expect("6-digit nanos");
    assert_eq!(seven.timestamp() % 60, 24);
    assert_eq!(six.timestamp() % 60, 36);
    assert!(parse_doc_time("garbage").is_none());

    let now = DateTime::parse_from_rfc3339("2026-10-04T12:00:00+00:00")
        .unwrap()
        .with_timezone(&chrono::Utc);
    let day = chrono::Duration::days(1);
    let l2_default = chrono::Duration::days(7);
    let l3_default = chrono::Duration::days(30);

    // L2：没有文档 → 到期（有证据时的前置检查在调用方）。
    assert!(l2_refresh_due(None, now, false, l2_default));
    // 文档年轻（即使有新证据）→ 不到期。
    assert!(!l2_refresh_due(Some(now - chrono::Duration::hours(13)), now, true, l2_default));
    // 到达间隔但没有新证据 → 不到期（不重复烧模型复述旧文档）。
    assert!(!l2_refresh_due(Some(now - l2_default), now, false, l2_default));
    // 到达间隔且有新证据 → 到期。
    assert!(l2_refresh_due(Some(now - l2_default), now, true, l2_default));
    assert!(l2_refresh_due(Some(now - l2_default - day), now, true, l2_default));
    // 无效时间戳按「无文档」处理 → 到期（重算后写回有效时间自愈）。
    assert!(l2_refresh_due(None, now, true, day));

    // L3：没有 L2 → 永不到期。
    assert!(!l3_refresh_due(None, None, now, l3_default));
    // 有 L2 没 L3 → 到期。
    assert!(l3_refresh_due(Some(now - day), None, now, l3_default));
    // L3 比 L2 新（画像已覆盖 L2 内容）→ 不到期，即使过了间隔。
    assert!(!l3_refresh_due(
        Some(now - day),
        Some(now - chrono::Duration::hours(1)),
        now,
        l3_default
    ));
    // L2 比 L3 新但距上次发布未到间隔 → 不到期。
    let old_l3 = now - chrono::Duration::days(10);
    assert!(!l3_refresh_due(Some(now - day), Some(old_l3), now, l3_default));
    // L2 比 L3 新且到达间隔 → 到期。
    assert!(l3_refresh_due(
        Some(now - day),
        Some(now - l3_default - day),
        now,
        l3_default
    ));
    // 间隔改成 7 天后，同一状态即到期：配置即时生效。
    assert!(l3_refresh_due(Some(now - day), Some(old_l3), now, chrono::Duration::days(7)));
}

#[test]
fn auto_refresh_config_parsing_covers_defaults_migration_and_clamps() {
    use super::{parse_auto_refresh_config, AutoRefreshConfig};
    // 无存储值 → 默认：开、L2 7 天、L3 30 天。
    assert_eq!(
        parse_auto_refresh_config(None),
        AutoRefreshConfig { enabled: true, l2_days: 7, l3_days: 30 }
    );
    // 旧版布尔开关：只迁移 enabled，间隔用默认。
    assert_eq!(
        parse_auto_refresh_config(Some(serde_json::json!(false))),
        AutoRefreshConfig { enabled: false, l2_days: 7, l3_days: 30 }
    );
    // 完整对象原样读取。
    assert_eq!(
        parse_auto_refresh_config(Some(serde_json::json!({
            "enabled": false, "l2_days": 3, "l3_days": 90
        }))),
        AutoRefreshConfig { enabled: false, l2_days: 3, l3_days: 90 }
    );
    // 越界与损坏值收敛：间隔夹到允许区间，垃圾 JSON 回退默认。
    assert_eq!(parse_auto_refresh_config(Some(serde_json::json!({
        "enabled": true, "l2_days": 0, "l3_days": 9999
    }))).l2_days, 1);
    assert_eq!(parse_auto_refresh_config(Some(serde_json::json!({
        "enabled": true, "l2_days": 0, "l3_days": 9999
    }))).l3_days, 365);
    assert_eq!(
        parse_auto_refresh_config(Some(serde_json::json!("garbage"))),
        AutoRefreshConfig { enabled: true, l2_days: 7, l3_days: 30 }
    );
}

#[test]
fn typed_l1_parser_preserves_the_model_type() {
    let memories = parse_typed_l1_candidates(
        r#"{"memories":[{"content":"会话摘要","type":"summary","durability":"session"},{"content":"用户要求中文输出","type":"preference_candidate","durability":"long_term"}]}"#,
    ).unwrap();
    assert_eq!(memories.len(), 2);
    assert_eq!(memories[1].memory_type, "preference_candidate");
    assert_eq!(memories[1].durability, "long_term");
}

#[test]
fn typed_l1_parser_repairs_common_contract_drift() {
    // summary 不在首位 → 移到首位。
    let memories = parse_typed_l1_candidates(
        r#"{"memories":[{"content":"事实","type":"fact","durability":"short_term"},{"content":"摘要","type":"summary","durability":"session"}]}"#,
    ).unwrap();
    assert_eq!(memories[0].memory_type, "summary");
    // 超过 3 条 → 截断为 summary + 2 条。
    let memories = parse_typed_l1_candidates(
        r#"{"memories":[
            {"content":"a","type":"fact","durability":"short_term"},
            {"content":"b","type":"fact","durability":"short_term"},
            {"content":"c","type":"fact","durability":"short_term"},
            {"content":"s","type":"summary","durability":"session"}]}"#,
    )
    .unwrap();
    assert_eq!(memories.len(), 3);
    assert_eq!(memories[0].memory_type, "summary");
    // undetermined / 缺失 durability → 保守 short_term（summary 恒为 session）。
    let memories = parse_typed_l1_candidates(
        r#"{"memories":[{"content":"摘要","type":"summary","durability":"undetermined"},{"content":"事实","type":"fact"}]}"#,
    ).unwrap();
    assert_eq!(memories[0].durability, "session");
    assert_eq!(memories[1].durability, "short_term");
    // 别名归一化。
    let memories = parse_typed_l1_candidates(
        r#"{"memories":[{"content":"长期偏好","type":"preference_candidate","durability":"Long-Term"}]}"#,
    ).unwrap();
    assert_eq!(memories[0].durability, "long_term");
}

#[test]
fn typed_l1_parser_tolerates_wrapped_or_bare_array_output() {
    // 前后带说明文字 + 代码块。
    let memories = parse_typed_l1_candidates(
        "整理结果如下：\n```json\n{\"memories\":[{\"content\":\"摘要\",\"type\":\"summary\",\"durability\":\"session\"}]}\n```\n以上。",
    ).unwrap();
    assert_eq!(memories.len(), 1);
    // 裸数组。
    let memories = parse_typed_l1_candidates(
        r#"[{"content":"摘要","type":"summary","durability":"session"}]"#,
    )
    .unwrap();
    assert_eq!(memories.len(), 1);
    // 完全无法解析 → 报错。
    assert!(parse_typed_l1_candidates("我认为这次会话没有值得记录的内容。").is_err());
}

#[test]
fn typed_l1_parser_accepts_memory_singular_key() {
    // 模型偶发把键名写成单数 `memory`；与 `memories` 同义，不应整批拒绝。
    let memories = parse_typed_l1_candidates(
        r#"{"memory":[{"content":"摘要","type":"summary","durability":"session"},{"content":"事实","type":"fact","durability":"short_term"}]}"#,
    )
    .unwrap();
    assert_eq!(memories.len(), 2);
    assert_eq!(memories[0].memory_type, "summary");
    // 包在说明文字里的单数键同样要能救回来。
    let memories = parse_typed_l1_candidates(
        "好的，以下是整理结果：{\"memory\":[{\"content\":\"摘要\",\"type\":\"summary\",\"durability\":\"session\"}]} 希望有帮助",
    )
    .unwrap();
    assert_eq!(memories.len(), 1);
}

#[test]
fn typed_l1_parser_recovers_truncated_json() {
    // MiniMax-M3 实测失败形态：输出在 max_tokens 或服务端处被截断，
    // JSON 断在字符串中间，括号不闭合。完整的元素必须被救回。
    let full = r#"{"memories":[{"content":"本地与云端长期记忆同步漏拉的根因已定位并修复：旧拉取算法把最大 revision 当作全局游标","type":"summary","durability":"session"},{"content":"拉取游标改为按设备分别记录","type":"decision","durability":"short_term"}]}"#;
    // 断在第 2 个元素的 content 字符串中间。
    let truncated = &full[..full.find("按设备").unwrap() + 6];
    let memories = parse_typed_l1_candidates(truncated).unwrap();
    assert_eq!(memories.len(), 1);
    assert_eq!(memories[0].memory_type, "summary");
    assert!(memories[0].content.contains("旧拉取算法"));
    // 断在第 1 个元素里 → 无完整元素，仍报错（错误里带原文片段）。
    let head = &full[..full.find("旧拉取算法").unwrap()];
    let error = match parse_typed_l1_candidates(head) {
        Err(error) => error,
        Ok(_) => panic!("fully truncated output must fail"),
    };
    assert!(error.contains("输出开头"), "got: {error}");
}

#[test]
fn contract_failure_error_carries_output_excerpt() {
    // 失败原因里必须带模型原文片段：l1_error_detail 只存错误消息时，
    // 无法事后定位模型实际输出了什么。
    let error = match parse_typed_l1_candidates("这段对话只是一次性的 Docker 排查，没有需要沉淀的内容。") {
        Err(error) => error,
        Ok(_) => panic!("prose output must fail the contract"),
    };
    assert!(
        error.contains("Docker 排查"),
        "error should quote the model output, got: {error}"
    );
    // 换行压平 + 超长截断，保证单条错误不超过存储上限太多。
    let long = format!("{}\n{}", "很长的说明。".repeat(40), "结尾");
    let error = match parse_typed_l1_candidates(&long) {
        Err(error) => error,
        Ok(_) => panic!("long prose must fail"),
    };
    assert!(!error.contains('\n'), "excerpt must be flattened to one line");
    assert!(error.chars().count() < 300, "error stays bounded, got {} chars", error.chars().count());
    // 数组解析成功但没有任何可用条目时同样附原文。
    let error = match parse_typed_l1_candidates(r#"{"memories":[{"content":"","type":"summary"}]}"#) {
        Err(error) => error,
        Ok(_) => panic!("no usable items must fail"),
    };
    assert!(error.contains("输出开头"), "empty-candidates error should quote output, got: {error}");
}

#[test]
fn l1_repair_round_messages_carry_previous_output_and_contract() {
    // 空输出无从改写：不发起修复轮，直接沿用原始契约错误。
    assert!(super::l1_repair_messages("").is_none());
    assert!(super::l1_repair_messages("  \n\t ").is_none());
    let messages = super::l1_repair_messages(
        "这次对话只是一次性的 Docker 排查，没有需要沉淀的内容。",
    )
    .expect("prose output should get a repair round");
    assert_eq!(messages.len(), 2);
    let system = messages[0]["content"].as_str().unwrap();
    // 修复提示词必须重申核心契约：首条 summary、最多 3 条、纯 JSON。
    assert!(system.contains("summary"), "repair prompt must restate summary-first rule");
    assert!(system.contains("最多 3 条"), "repair prompt must restate the 3-item cap");
    assert!(system.contains("不要代码块"), "repair prompt must demand bare JSON");
    assert!(system.contains("memories"), "repair prompt must show the contract shape");
    // 用户消息原样携带首轮输出：修复轮据此改写，不重读会话正文。
    assert_eq!(
        messages[1]["content"].as_str().unwrap(),
        "这次对话只是一次性的 Docker 排查，没有需要沉淀的内容。"
    );
    // 修复轮的产出仍走同一个宽容解析器：模型按提示词输出即可被接受。
    let repaired = r#"{"memories":[{"content":"会话完成了一次 Docker 排查并给出结论","type":"summary","durability":"session"}]}"#;
    assert!(parse_typed_l1_candidates(repaired).is_ok());
}

#[test]
fn l2_selection_retains_critical_evidence_before_session_cap() {
    let row = |id: &str, memory_type: &str, session_id: &str| {
        crate::telemetry_store::LocalMemorySnapshot {
            id: id.into(),
            source_event_key: "event".into(),
            ordinal: 0,
            memory: id.into(),
            memory_type: memory_type.into(),
            durability: "short_term".into(),
            source: "codex".into(),
            session_id: session_id.into(),
            user_defined: false,
            event_time: Some("2026-08-16T00:00:00Z".into()),
            created_at: "2026-08-16T00:00:00Z".into(),
            updated_at: "2026-08-16T00:00:00Z".into(),
        }
    };
    let output = select_l2_evidence(vec![
        row("a", "fact", "s1"),
        row("b", "fact", "s1"),
        row("c", "fact", "s1"),
        row("d", "constraint", "s1"),
    ]);
    assert!(output.iter().any(|item| item.id == "d"));
    assert!(output.len() <= 3);
}

#[test]
fn l2_rejects_task_narration_but_keeps_final_memory_markdown() {
    assert!(is_l2_analysis_preamble("The user wants me to create an L2 short-term working memory from the provided map summaries."));
    assert!(is_l2_analysis_preamble("Let me analyze the three sources:"));
    assert!(!is_l2_analysis_preamble(
        "## Current focus\n\n- 完成 L2 记忆整理 [l1:123]"
    ));
}

#[test]
fn l2_discards_untagged_reasoning_before_the_final_heading() {
    let model_output = "The user wants me to create an L2 memory. Let me analyze the sources.\n\n## Current focus\nThis is only the planned outline.\n\nLet me draft it now.\n\n## 当前聚焦\n- 修复记忆提取 [l1:1]";
    let document = normalize_l2_document(model_output);
    assert_eq!(document, "## 当前聚焦\n- 修复记忆提取 [l1:1]");
    assert!(has_l2_final_heading(&document));
    assert!(!is_l2_analysis_preamble(&document));
}

#[test]
fn unwraps_a_fence_that_wraps_an_entire_memory_document() {
    assert_eq!(
        unwrap_markdown_document_fence("```markdown\n# Profile\n\n- 使用 SQLite\n```"),
        "# Profile\n\n- 使用 SQLite",
    );
}

#[test]
fn l3_rejects_truncated_or_wrong_language_profiles() {
    let chinese_evidence = "用户偏好中文，长期使用 SQLite";
    assert!(!is_usable_l3_profile(
        "## Collaboration\n- Use SQLite\n[内容已截断]",
        chinese_evidence
    ));
    assert!(!is_usable_l3_profile(
        "## Collaboration\n- Use SQLite as the durable ledger.",
        chinese_evidence
    ));
    assert!(is_usable_l3_profile(
        "## 协作偏好\n- 默认使用中文沟通。",
        chinese_evidence
    ));
    assert!(!is_usable_l3_profile(
        "- 默认使用中文沟通。",
        chinese_evidence
    ));
}

#[test]
fn l3_accepts_a_complete_final_body_within_its_persisted_limit() {
    let chinese_evidence = "用户偏好中文，长期使用 SQLite";
    let complete_profile = format!("## 协作偏好\n- {}", "持久偏好。".repeat(900));
    assert!(is_usable_l3_profile(&complete_profile, chinese_evidence));
}

#[test]
fn l3_removes_volatile_project_details_before_persistence() {
    let profile = "## 模型与端点\n- MiniMax 默认端点 api.minimaxi.com。\n## 长期约束\n- 助手只能通过本地项目和数据库进行诊断。\n## 代码约定\n- i18n 键必须同时维护。";
    assert_eq!(
        filter_l3_profile(profile),
        "## 长期约束\n- 助手只能通过本地项目和数据库进行诊断。"
    );
}

#[test]
fn memory_output_language_follows_the_captured_conversation() {
    assert!(output_language_directive("请把记忆整理成中文").contains("中文"));
    assert!(
        output_language_directive("Please retain this project decision").contains("English")
    );
    assert!(output_language_directive("用户偏好中文并使用 SQLite MCP Server").contains("中文"));
}

#[test]
fn missing_hook_transcript_can_be_recovered_when_the_file_reappears() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("restored-session.jsonl");
    let payload = serde_json::json!({
        "session_id": "restored-session", "prompt_id": "p-1",
        "transcript_path": path, "last_assistant_message": "retained fallback",
    });
    assert_eq!(read_claude_turn(&path, "p-1").unwrap_err().kind(), std::io::ErrorKind::NotFound);
    assert!(super::missing_hook_transcript("claude", &payload).is_some());
    let discovered = std::collections::HashMap::new();
    assert!(super::read_hook_transcript_with_paths("claude", &payload, &discovered).is_none());
    assert_eq!(payload["last_assistant_message"], "retained fallback");

    std::fs::write(&path, [
        serde_json::json!({"type":"user","promptId":"p-1","message":{"role":"user","content":"Recovered prompt"}}).to_string(),
        serde_json::json!({"type":"assistant","message":{"role":"assistant","content":"Recovered response"}}).to_string(),
    ].join("\n")).unwrap();
    assert!(super::missing_hook_transcript("claude", &payload).is_none());
    assert_eq!(super::read_hook_transcript_with_paths("claude", &payload, &discovered).unwrap(), vec![
        ("user".into(), "Recovered prompt".into()),
        ("assistant".into(), "Recovered response".into()),
    ]);
}

#[test]
fn relocated_hook_transcript_matches_the_original_session_and_turn() {
    let directory = tempfile::tempdir().unwrap();
    let stale = directory.path().join("removed").join("session.jsonl");
    let relocated = directory.path().join("session.jsonl");
    std::fs::write(&relocated, [
        serde_json::json!({"type":"user","promptId":"p-1","message":{"role":"user","content":"Original prompt"}}).to_string(),
        serde_json::json!({"type":"assistant","message":{"role":"assistant","content":"Original response"}}).to_string(),
        serde_json::json!({"type":"user","promptId":"p-2","message":{"role":"user","content":"Other turn"}}).to_string(),
    ].join("\n")).unwrap();
    let payload = serde_json::json!({
        "session_id": "session", "prompt_id": "p-1", "transcript_path": stale,
    });
    let missing = super::missing_hook_transcript("claude", &payload).unwrap();
    assert_eq!(missing.0, "claude");
    assert_eq!(missing.1, "session");
    let discovered = std::collections::HashMap::from([
        (("claude".into(), "session".into()), relocated),
    ]);
    assert_eq!(super::read_hook_transcript_with_paths("claude", &payload, &discovered).unwrap(), vec![
        ("user".into(), "Original prompt".into()),
        ("assistant".into(), "Original response".into()),
    ]);
    let other_session = serde_json::json!({
        "session_id": "another-session", "prompt_id": "p-1", "transcript_path": stale,
    });
    assert!(super::read_hook_transcript_with_paths("claude", &other_session, &discovered).is_none());
}

#[test]
fn readable_hook_path_takes_priority_over_another_receipts_discovered_copy() {
    let directory = tempfile::tempdir().unwrap();
    let current = directory.path().join("current.jsonl");
    let other = directory.path().join("copy.jsonl");
    for (path, text) in [(&current, "Current prompt"), (&other, "Other copy")] {
        std::fs::write(path, serde_json::json!({
            "type":"user", "promptId":"p-1", "message":{"role":"user", "content":text},
        }).to_string()).unwrap();
    }
    let payload = serde_json::json!({
        "session_id":"session", "prompt_id":"p-1", "transcript_path":current,
    });
    let discovered = std::collections::HashMap::from([
        (("claude".into(), "session".into()), other),
    ]);
    assert_eq!(super::read_hook_transcript_with_paths("claude", &payload, &discovered).unwrap(), vec![
        ("user".into(), "Current prompt".into()),
    ]);
}

#[test]
fn hook_transcript_discovery_requires_a_session_and_turn_identifier() {
    let directory = tempfile::tempdir().unwrap();
    let missing = directory.path().join("missing.jsonl");
    let no_turn = serde_json::json!({"session_id":"session", "transcript_path":missing});
    let no_session = serde_json::json!({"prompt_id":"p-1", "transcript_path":missing});
    let empty_turn = serde_json::json!({"session_id":"session", "prompt_id":" ", "transcript_path":missing});
    assert!(super::missing_hook_transcript("claude", &no_turn).is_none());
    assert!(super::missing_hook_transcript("claude", &no_session).is_none());
    assert!(super::missing_hook_transcript("claude", &empty_turn).is_none());
    assert!(super::missing_hook_transcript("qoder", &no_turn).is_none());
}

#[test]
fn hook_transcript_readers_preserve_non_missing_io_errors_and_size_limits() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("invalid.jsonl");
    std::fs::write(&path, [0xff, b'\n']).unwrap();
    assert_eq!(read_claude_turn(&path, "p-1").unwrap_err().kind(), std::io::ErrorKind::InvalidData);
    assert_eq!(read_codex_turn(&path, "turn-1").unwrap_err().kind(), std::io::ErrorKind::InvalidData);
    let large = directory.path().join("large.jsonl");
    std::fs::File::create(&large).unwrap().set_len(256 * 1024 * 1024 + 1).unwrap();
    let error = read_claude_turn(&large, "p-1").unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert!(error.to_string().contains("256 MB"));
    assert_eq!(read_codex_turn(&large, "turn-1").unwrap_err().kind(), std::io::ErrorKind::InvalidData);
}

#[test]
fn claude_transcript_reader_uses_one_prompt_turn_and_skips_tool_result_rows() {
    let path = std::env::temp_dir().join(format!(
        "agent-manager-transcript-{}.jsonl",
        uuid::Uuid::new_v4()
    ));
    let rows = [
        serde_json::json!({"type":"user", "promptId":"p-1", "message":{"role":"user", "content":"remember this project decision"}}),
        serde_json::json!({"type":"assistant", "message":{"role":"assistant", "content":[{"type":"text", "text":"I will use SQLite."}]}}),
        serde_json::json!({"type":"user", "sourceToolAssistantUUID":"tool-1", "message":{"role":"user", "content":[{"type":"tool_result", "content":"large output"}]}}),
        serde_json::json!({"type":"assistant", "message":{"role":"assistant", "content":[{"type":"text", "text":"The migration is complete."}]}}),
        serde_json::json!({"type":"user", "promptId":"p-2", "message":{"role":"user", "content":"a different turn"}}),
    ];
    std::fs::write(
        &path,
        rows.iter()
            .map(serde_json::Value::to_string)
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .unwrap();
    assert_eq!(
        read_claude_turn(&path, "p-1").unwrap(),
        vec![
            ("user".into(), "remember this project decision".into()),
            ("assistant".into(), "I will use SQLite.".into()),
            ("assistant".into(), "The migration is complete.".into()),
        ]
    );
    let _ = std::fs::remove_file(path);
}

#[test]
fn codex_transcript_reader_uses_only_the_hook_turn_dialogue() {
    let path = std::env::temp_dir().join(format!(
        "agent-manager-codex-transcript-{}.jsonl",
        uuid::Uuid::new_v4()
    ));
    let rows = [
        serde_json::json!({"type":"event_msg", "payload":{"type":"task_started", "turn_id":"turn-1"}}),
        serde_json::json!({"type":"response_item", "payload":{"type":"message", "role":"user", "content":[{"type":"input_text", "text":"Persist this decision"}], "internal_chat_message_metadata_passthrough":{"turn_id":"turn-1"}}}),
        serde_json::json!({"type":"response_item", "payload":{"type":"function_call", "name":"shell", "arguments":"secret tool details", "internal_chat_message_metadata_passthrough":{"turn_id":"turn-1"}}}),
        serde_json::json!({"type":"response_item", "payload":{"type":"message", "role":"assistant", "content":[{"type":"output_text", "text":"I will use the shared skill library."}], "internal_chat_message_metadata_passthrough":{"turn_id":"turn-1"}}}),
        serde_json::json!({"type":"response_item", "payload":{"type":"message", "role":"user", "content":[{"type":"input_text", "text":"Different request"}], "internal_chat_message_metadata_passthrough":{"turn_id":"turn-2"}}}),
    ];
    std::fs::write(
        &path,
        rows.iter()
            .map(serde_json::Value::to_string)
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .unwrap();
    assert_eq!(
        read_codex_turn(&path, "turn-1").unwrap(),
        vec![
            ("user".into(), "Persist this decision".into()),
            (
                "assistant".into(),
                "I will use the shared skill library.".into()
            ),
        ]
    );
    let _ = std::fs::remove_file(path);
}

#[test]
fn qoder_native_reader_keeps_dialogue_and_skips_non_dialogue_rows() {
    let path = std::env::temp_dir().join(format!(
        "agent-manager-qoder-transcript-{}.jsonl",
        uuid::Uuid::new_v4()
    ));
    let rows = [
        serde_json::json!({"type":"user", "uuid":"u-1", "message":{"content":[{"content":"记住本项目使用 SQLite"}]}}),
        serde_json::json!({"type":"tool", "uuid":"tool-1", "message":{"content":"secret tool payload"}}),
        serde_json::json!({"type":"assistant", "uuid":"a-1", "message":{"content":[{"content":"已记录并会写入本地账本。"}]}}),
        serde_json::json!({"type":"assistant", "uuid":"a-1", "message":{"content":[{"content":"重复行"}]}}),
    ];
    std::fs::write(
        &path,
        rows.iter()
            .map(serde_json::Value::to_string)
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .unwrap();
    assert_eq!(
        read_qoder_session(&path).unwrap(),
        vec![
            ("user".into(), "记住本项目使用 SQLite".into()),
            ("assistant".into(), "已记录并会写入本地账本。".into()),
        ]
    );
    let _ = std::fs::remove_file(path);
}

#[test]
fn gemini_native_reader_extracts_dialogue_only() {
    let path = std::env::temp_dir().join(format!(
        "agent-manager-gemini-transcript-{}.jsonl",
        uuid::Uuid::new_v4()
    ));
    let rows = [
        // 首行是会话元数据，不是消息。
        serde_json::json!({"sessionId":"s-1", "projectHash":"h-1"}),
        serde_json::json!({"id":"u-1", "type":"user", "content":[{"text":"记住本项目使用 pnpm"}]}),
        serde_json::json!({"id":"g-1", "type":"gemini", "content":[{"text":"已记录。"}], "toolCalls":[{"name":"run_shell_command"}], "thoughts":[]}),
        // $set / $patch 类控制记录没有 type 字段，直接跳过。
        serde_json::json!({"$set": {"lastUpdated": "2026-11-03T00:00:00Z"}}),
    ];
    std::fs::write(
        &path,
        rows.iter()
            .map(serde_json::Value::to_string)
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .unwrap();
    assert_eq!(
        read_gemini_session(&path).unwrap(),
        vec![
            ("user".into(), "记住本项目使用 pnpm".into()),
            ("assistant".into(), "已记录。".into()),
        ]
    );
    let _ = std::fs::remove_file(path);
}

#[test]
fn antigravity_native_reader_reads_role_and_type_shapes() {
    let path = std::env::temp_dir().join(format!(
        "agent-manager-antigravity-transcript-{}.jsonl",
        uuid::Uuid::new_v4()
    ));
    let rows = [
        // message.role 形态。
        serde_json::json!({"message": {"role": "user", "content": [{"text": "整理这个仓库"}]}}),
        // 顶层 type 形态（与 Gemini 转录同构）。
        serde_json::json!({"type": "gemini", "content": [{"text": "开始整理。"}]}),
        // 工具轨迹不进入记忆。
        serde_json::json!({"message": {"role": "assistant", "content": [{"type": "tool_use", "text": "secret"}]}}),
    ];
    std::fs::write(
        &path,
        rows.iter()
            .map(serde_json::Value::to_string)
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .unwrap();
    assert_eq!(
        read_antigravity_session(&path).unwrap(),
        vec![
            ("user".into(), "整理这个仓库".into()),
            ("assistant".into(), "开始整理。".into()),
        ]
    );
    let _ = std::fs::remove_file(path);
}

#[test]
fn native_session_readers_extract_only_dialogue_across_agent_formats() {
    let claude = std::env::temp_dir().join(format!(
        "agent-manager-claude-session-{}.jsonl",
        uuid::Uuid::new_v4()
    ));
    std::fs::write(&claude, [
        serde_json::json!({"type":"user","uuid":"u-1","message":{"role":"user","content":"保留这个决定"}}).to_string(),
        serde_json::json!({"type":"assistant","uuid":"a-1","message":{"role":"assistant","content":[{"type":"text","text":"使用 SQLite"}]}}).to_string(),
        serde_json::json!({"type":"user","sourceToolAssistantUUID":"tool-1","message":{"role":"user","content":"工具回显"}}).to_string(),
    ].join("\n")).unwrap();
    assert_eq!(read_claude_session(&claude).unwrap().len(), 2);

    let codex = std::env::temp_dir().join(format!(
        "agent-manager-codex-session-{}.jsonl",
        uuid::Uuid::new_v4()
    ));
    std::fs::write(&codex, [
        serde_json::json!({"type":"response_item","payload":{"type":"message","id":"u-1","role":"user","content":[{"type":"input_text","text":"记住配置"}]}}).to_string(),
        serde_json::json!({"type":"response_item","payload":{"type":"function_call","id":"tool-1","arguments":"secret"}}).to_string(),
        serde_json::json!({"type":"response_item","payload":{"type":"message","id":"a-1","role":"assistant","content":[{"type":"output_text","text":"已完成"}]}}).to_string(),
    ].join("\n")).unwrap();
    assert_eq!(read_codex_session(&codex).unwrap().len(), 2);

    let workbuddy = std::env::temp_dir().join(format!(
        "agent-manager-workbuddy-session-{}.jsonl",
        uuid::Uuid::new_v4()
    ));
    std::fs::write(&workbuddy, [
        serde_json::json!({"id":"u-1","type":"user","message":{"content":"讨论需求"}}).to_string(),
        serde_json::json!({"id":"tool-1","type":"tool","message":{"content":"工具数据"}}).to_string(),
        serde_json::json!({"id":"a-1","type":"assistant","message":{"content":[{"text":"给出方案"}]}}).to_string(),
    ].join("\n")).unwrap();
    assert_eq!(read_workbuddy_session(&workbuddy).unwrap().len(), 2);

    for path in [claude, codex, workbuddy] {
        let _ = std::fs::remove_file(path);
    }
}

#[test]
fn qoder_reader_drops_tool_calls_results_and_thinking_blocks() {
    let path = std::env::temp_dir().join(format!(
        "agent-manager-qoder-clean-{}.jsonl",
        uuid::Uuid::new_v4()
    ));
    let rows = [
        // 真实用户消息：纯字符串 content。
        serde_json::json!({"type":"user", "uuid":"u-1", "message":{"role":"user", "content":"记忆中心只保留对话"}}),
        // 工具调用：type=tool_use，携带完整参数 JSON。
        serde_json::json!({"type":"assistant", "uuid":"a-1", "message":{"role":"assistant", "content":[{"type":"tool_use", "id":"call_1", "name":"Bash", "input":{"command":"secret command"}}]}}),
        // 助手思考块。
        serde_json::json!({"type":"assistant", "uuid":"a-2", "message":{"role":"assistant", "content":[{"type":"thinking", "thinking":"secret reasoning"}]}}),
        // 助手正文。
        serde_json::json!({"type":"assistant", "uuid":"a-3", "message":{"role":"assistant", "content":[{"type":"text", "text":"好的，只保留用户与回复。"}]}}),
        // 工具结果：伪装成 user，带 tool_use_id / type=tool_result。
        serde_json::json!({"type":"user", "uuid":"u-2", "message":{"role":"user", "content":[{"type":"tool_result", "tool_use_id":"call_1", "is_error":false, "content":"Command completed. secret output"}]}}),
    ];
    std::fs::write(
        &path,
        rows.iter()
            .map(serde_json::Value::to_string)
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .unwrap();
    assert_eq!(
        read_qoder_session(&path).unwrap(),
        vec![
            ("user".into(), "记忆中心只保留对话".into()),
            ("assistant".into(), "好的，只保留用户与回复。".into()),
        ]
    );
    let _ = std::fs::remove_file(path);
}
