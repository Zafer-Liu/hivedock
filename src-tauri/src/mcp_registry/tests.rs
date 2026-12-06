use super::*;
use crate::mcp_probe_protocol::ProbeGeneration;
use std::path::PathBuf;

fn snapshots(fixtures: &[(&str, Value)]) -> HashMap<String, Result<Map<String, Value>, String>> {
    fixtures.iter().map(|(agent, servers)|
        (agent.to_string(), Ok(servers.as_object().unwrap().clone()))).collect()
}

#[test]
fn scan_preserves_same_name_sources_and_marks_versions_without_leaking_secrets() {
    let sources = snapshots(&[
        ("claude_cli", json!({"demo": {"command": "node", "env": {"TOKEN": "secret-a"}}})),
        ("qoder", json!({"demo": {"command": "node", "env": {"TOKEN": "secret-b"}}})),
        ("kimi", json!({"demo": {"type": "stdio", "command": "node", "env": {"TOKEN": "secret-a"}, "description": "noise"}})),
    ]);
    let catalog = vec![entry_from_config("demo", "claude_cli", &sources["claude_cli"].as_ref().unwrap()["demo"]).unwrap()];
    let found = collect_import_candidates(&catalog, &sources, &[]).candidates;
    assert_eq!(found.len(), 3);
    assert!(found.iter().all(|candidate| candidate.variant_count == 2 && candidate.already_in_catalog));
    let qoder = found.iter().find(|candidate| candidate.agent == "qoder").unwrap();
    assert_eq!(qoder.catalog_state, "differs");
    assert_eq!(qoder.differing_fields, vec!["env"]);
    assert_eq!(qoder.peer_differing_fields, vec!["env"]);
    let claude = found.iter().find(|candidate| candidate.agent == "claude_cli").unwrap();
    let kimi = found.iter().find(|candidate| candidate.agent == "kimi").unwrap();
    assert_eq!(claude.variant, kimi.variant);
    assert_ne!(claude.variant, qoder.variant);
    assert_eq!(kimi.catalog_state, "matches");
    let statuses = collect_agent_statuses(&catalog, &sources, &[]);
    let serialized = serde_json::to_string(&statuses).unwrap();
    assert!(!serialized.contains("secret-a") && !serialized.contains("secret-b"));
    assert_eq!(statuses.iter().find(|status| status.agent == "qoder").unwrap().state, "differs");
}

#[test]
fn scan_keeps_new_conflicting_versions_and_skips_both_memory_names() {
    let sources = snapshots(&[
        ("claude_cli", json!({"demo": {"command": "node"}, MEMORY_SERVER_NAME: {"command": "node"}, LEGACY_MEMORY_SERVER_NAMES[0]: {"command": "node"}, LEGACY_MEMORY_SERVER_NAMES[1]: {"command": "node"}})),
        ("qoder", json!({"demo": {"command": "npx"}})),
    ]);
    let found = collect_import_candidates(&[], &sources, &[]).candidates;
    assert_eq!(found.len(), 2);
    assert!(found.iter().all(|candidate| candidate.catalog_state == "new" && candidate.variant_count == 2));
}

#[test]
fn statuses_include_unmanaged_matches_but_only_assigned_missing_configs() {
    let catalog = vec![McpCatalogEntry {
        name: "demo".into(), command: "node".into(), assigned_agents: vec!["claude_cli".into()], ..Default::default()
    }];
    let sources = snapshots(&[
        ("claude_cli", json!({})), ("qoder", json!({"demo": {"command": "node"}})), ("kimi", json!({})),
    ]);
    let statuses = collect_agent_statuses(&catalog, &sources, &[]);
    assert_eq!(statuses.len(), 2);
    assert_eq!(statuses.iter().find(|status| status.agent == "claude_cli").unwrap().state, "missing");
    assert_eq!(statuses.iter().find(|status| status.agent == "qoder").unwrap().state, "installed");
}

#[test]
fn unreadable_source_is_unavailable_and_does_not_hide_other_statuses() {
    let catalog = vec![McpCatalogEntry { name: "demo".into(), command: "node".into(), ..Default::default() }];
    let mut sources = snapshots(&[("qoder", json!({"demo": {"command": "npx"}}))]);
    sources.insert("kimi".into(), Err("invalid JSON".into()));
    let statuses = collect_agent_statuses(&catalog, &sources, &[]);
    assert_eq!(statuses.iter().find(|status| status.agent == "qoder").unwrap().state, "differs");
    let unreadable = statuses.iter().find(|status| status.agent == "kimi").unwrap();
    assert_eq!(unreadable.state, "unavailable");
    assert!(unreadable.error.is_some());
    let scan = collect_import_candidates(&catalog, &sources, &[]);
    assert_eq!(scan.candidates.len(), 1);
    assert_eq!(scan.candidates[0].agent, "qoder");
    assert_eq!(scan.issues.len(), 1);
    assert_eq!(scan.issues[0].agent, "kimi");
    assert!(scan.issues[0].name.is_none());
}

#[test]
fn malformed_server_does_not_hide_healthy_servers_from_the_same_source() {
    let sources = snapshots(&[("kimi", json!({
        "broken": {"args": ["x"], "env": {"TOKEN": "do-not-expose"}},
        "healthy": {"command": "node"}
    }))]);
    let scan = collect_import_candidates(&[], &sources, &[]);
    assert_eq!(scan.candidates.len(), 1);
    assert_eq!(scan.candidates[0].entry.name, "healthy");
    assert_eq!(scan.issues.len(), 1);
    assert_eq!(scan.issues[0].agent, "kimi");
    assert_eq!(scan.issues[0].name.as_deref(), Some("broken"));
    assert!(!serde_json::to_string(&scan.issues).unwrap().contains("do-not-expose"));
}

#[test]
fn scan_with_only_failed_sources_returns_issues_rather_than_a_clean_empty_result() {
    let sources = HashMap::from([
        ("codex_cli".into(), Err("invalid TOML".into())),
        ("qoder".into(), Err("invalid JSON".into())),
    ]);
    let scan = collect_import_candidates(&[], &sources, &[]);
    assert!(scan.candidates.is_empty());
    assert_eq!(scan.issues.len(), 2);
    assert!(scan.issues.iter().all(|issue| issue.name.is_none()));
    assert_eq!(scan.issues.iter().filter(|issue| issue.agent == "codex_cli").count(), 1);
}

#[test]
fn codex_shared_config_is_one_import_source_and_two_status_targets() {
    let sources = snapshots(&[("codex_cli", json!({"demo": {"command": "node"}}))]);
    let found = collect_import_candidates(&[], &sources, &[]).candidates;
    assert_eq!(found.len(), 1);
    let statuses = collect_agent_statuses(&[found[0].entry.clone()], &sources, &[]);
    assert_eq!(statuses.len(), 2);
    assert!(statuses.iter().any(|status| status.agent == "codex_desktop" && status.state == "installed"));
}

#[test]
fn differences_compare_connection_fields_and_ignore_order_and_metadata() {
    let first = json!({"command": "node", "args": ["a", "b"], "env": {"B": "2", "A": "1"}});
    let same = json!({"type": "stdio", "command": "node", "args": ["a", "b"], "env": {"A": "1", "B": "2"}, "enabled": false, "description": "noise"});
    assert!(configuration_differences(&first, &same).is_empty());
    let changed = json!({"command": "npx", "args": ["b", "a"]});
    assert_eq!(configuration_differences(&first, &changed), vec!["args", "command", "env"]);
    assert_eq!(configuration_differences(
        &json!({"type": "sse", "url": "https://one", "headers": {"Authorization": "secret"}}),
        &json!({"type": "http", "url": "https://two", "headers": {"Authorization": "changed"}})), vec!["headers", "transport", "url"]);
}

#[test]
fn windows_launch_equivalence_is_shared_by_status_scan_and_comparison() {
    let entry = McpCatalogEntry {
        name: "demo".into(), command: "npx".into(),
        args: vec!["-y".into(), "@playwright/mcp".into(), r"C:\Tools\browser.exe".into()],
        env: BTreeMap::from([("TOKEN".into(), "same".into())]),
        assigned_agents: vec!["qoder".into()], ..Default::default()
    };
    let node = json!({"command": "cmd.exe", "args": ["/c", "npx", "-y", "@playwright/mcp", "C:/Tools/browser.exe"], "env": {"TOKEN": "same"}});
    assert!(entry_matches_config("qoder", &entry, &node));
    assert!(configuration_differences(&agent_entry_value("qoder", &entry), &node).is_empty());
    let sources = snapshots(&[("qoder", json!({"demo": node}))]);
    assert_eq!(collect_agent_statuses(&[entry.clone()], &sources, &[])[0].state, "installed");
    assert_eq!(collect_import_candidates(&[entry.clone()], &sources, &[]).candidates[0].catalog_state, "matches");
    let comparison = configuration_comparison("demo", Some(entry), &sources, &[]).unwrap();
    assert_eq!(comparison.sources.iter().find(|source| source.agent == "qoder").unwrap().state, "installed");
    assert!(configuration_differences(&json!({"command": r"C:\Tools\node.exe"}),
        &json!({"command": "C:/Tools/node.exe"})).is_empty());
}

#[test]
fn shell_expansion_custom_wrappers_and_environment_changes_are_not_equivalent() {
    let direct = json!({"command": "npx", "args": ["-y", "demo"]});
    for wrapped in [
        json!({"command": "cmd", "args": ["/c", "npx -y demo"]}),
        json!({"command": "cmd", "args": ["/d", "/c", "npx", "-y", "demo"]}),
        json!({"command": "powershell", "args": ["-Command", "npx", "-y", "demo"]}),
        json!({"command": "cmd", "args": ["/c", "npx", "-y", "demo"], "env": {"TOKEN": "changed"}}),
    ] { assert!(!configuration_differences(&direct, &wrapped).is_empty()); }
    for token in ["%PACKAGE%", "!PACKAGE!", "demo&exit", "a b", "demo|exit", "demo^x", "(demo)"] {
        let direct = json!({"command": "npx", "args": [token]});
        let wrapped = json!({"command": "cmd", "args": ["/c", "npx", token]});
        assert!(!configuration_differences(&direct, &wrapped).is_empty());
    }
    assert!(!configuration_differences(&json!({"command": "node", "args": [r"relative\file.js"]}),
        &json!({"command": "node", "args": ["relative/file.js"]})).is_empty());
}

#[test]
fn detached_observations_require_confirmed_idle_and_preserve_custom_or_proxy_nodes() {
    let (_directory, manifest, canonical) = synthetic_observation();
    let entry = McpCatalogEntry { name: "demo".into(), command: "node".into(), ..Default::default() };
    for current in [None, Some(&canonical)] {
        assert!(detached_observation(&manifest, Some(&entry), current, Some(0), 0));
        assert!(!detached_observation(&manifest, Some(&entry), current, None, 0));
        assert!(!detached_observation(&manifest, Some(&entry), current, Some(1), 0));
        assert!(!detached_observation(&manifest, Some(&entry), current, Some(0), 1));
    }
    assert!(!detached_observation(&manifest, Some(&entry), Some(&proxy_entry(&manifest)), Some(0), 0));
    assert!(!detached_observation(&manifest, Some(&entry), Some(&json!({"command": "custom"})), Some(0), 0));
    let mut preparing = manifest.clone();
    preparing.phase = "preparing".into();
    preparing.previous_proxy_command = Some("old-launcher".into());
    let mut previous = preparing.clone();
    previous.proxy_command = "old-launcher".into();
    assert!(!detached_observation(&preparing, Some(&entry), Some(&proxy_entry(&previous)), Some(0), 0));
    let sources = snapshots(&[("claude_desktop", json!({"demo": canonical}))]);
    assert_eq!(collect_import_candidates(&[entry], &sources, &[manifest]).candidates.len(), 1);
}

#[test]
fn orphan_proxy_is_never_an_adoptable_upstream_configuration() {
    let node = json!({"command": "old-launcher", "args": ["--mcp-relay", "orphan"]});
    let sources = snapshots(&[("qoder", json!({"demo": node}))]);
    assert!(collect_import_candidates(&[], &sources, &[]).candidates.is_empty());
    let comparison = configuration_comparison("demo", None, &sources, &[]).unwrap();
    let source = comparison.sources.iter().find(|source| source.agent == "qoder").unwrap();
    assert_eq!(source.state, "differs");
    assert!(source.entry.is_none());
}

#[test]
fn stale_proxy_fingerprint_is_not_installed_or_adoptable_in_comparison() {
    let (_directory, manifest, _) = synthetic_observation();
    let entry = McpCatalogEntry { name: "demo".into(), command: "changed".into(),
        assigned_agents: vec!["claude_desktop".into()], ..Default::default() };
    let sources = snapshots(&[("claude_desktop", json!({"demo": proxy_entry(&manifest)}))]);
    let status = collect_agent_statuses(&[entry.clone()], &sources, &[manifest.clone()]);
    assert_eq!(status[0].state, "differs");
    assert!(status[0].differing_fields.is_empty(), "proxy fields are not upstream evidence");
    assert!(status[0].error.as_ref().unwrap().contains("观测代理需要恢复"));
    let comparison = configuration_comparison("demo", Some(entry), &sources, &[manifest]).unwrap();
    let source = comparison.sources.iter().find(|source| source.agent == "claude_desktop").unwrap();
    assert_eq!(source.state, "differs");
    assert!(source.entry.is_none());
    assert!(comparison.blocked_reason.is_some());
}

#[test]
fn managed_observation_proxy_is_not_reported_as_a_config_variant() {
    let (_directory, manifest, _) = synthetic_observation();
    let entry = McpCatalogEntry {
        name: "demo".into(), command: "node".into(),
        assigned_agents: vec!["claude_desktop".into()], ..Default::default()
    };
    let sources = snapshots(&[("claude_desktop", json!({"demo": proxy_entry(&manifest)}))]);
    let status = collect_agent_statuses(&[entry.clone()], &sources, &[manifest.clone()]);
    assert_eq!(status[0].state, "installed");
    assert!(status[0].differing_fields.is_empty());
    assert!(collect_import_candidates(&[entry.clone()], &sources, &[manifest.clone()]).candidates.is_empty());
    let mut changed = entry;
    changed.args.push("updated.js".into());
    let status = collect_agent_statuses(&[changed], &sources, &[manifest]);
    assert_eq!(status[0].state, "differs");
}

#[test]
fn arbitration_revision_changes_only_when_the_reviewed_service_changes() {
    let original = snapshots(&[("qoder", json!({
        "demo": {"command": "node", "env": {"TOKEN": "private-value"}},
        "other": {"command": "old"}
    }))]);
    let revision = comparison_revision("demo", None, &original, &[]).unwrap();
    let mut changed = original.clone();
    changed.get_mut("qoder").unwrap().as_mut().unwrap().insert("other".into(), json!({"command": "new"}));
    assert_eq!(comparison_revision("demo", None, &changed, &[]).unwrap(), revision);
    changed.get_mut("qoder").unwrap().as_mut().unwrap().insert("demo".into(), json!({"command": "npx"}));
    assert_ne!(comparison_revision("demo", None, &changed, &[]).unwrap(), revision);
    assert_eq!(revision.len(), 64);
    assert!(!revision.contains("private-value"));
}

#[test]
fn arbitration_comparison_preserves_unimported_sources_and_unreadable_states() {
    let mut sources = snapshots(&[
        ("qoder", json!({"demo": {"command": "node"}})),
        ("kimi", json!({"demo": {"command": "npx"}})),
    ]);
    sources.insert("claude_cli".into(), Err("invalid JSON".into()));
    let comparison = configuration_comparison("demo", None, &sources, &[]).unwrap();
    assert!(comparison.catalog.is_none());
    assert_eq!(comparison.sources.iter().filter(|source| source.state == "unmanaged").count(), 2);
    let unreadable = comparison.sources.iter().find(|source| source.agent == "claude_cli").unwrap();
    assert_eq!(unreadable.state, "unavailable");
    assert!(unreadable.entry.is_none() && unreadable.error.is_some());
}

#[test]
fn arbitration_proxy_is_not_an_adoptable_source_and_revision_order_is_stable() {
    let (_directory, manifest, _) = synthetic_observation();
    let entry = McpCatalogEntry {
        name: "demo".into(), command: "node".into(),
        assigned_agents: vec!["claude_desktop".into()], ..Default::default()
    };
    let sources = snapshots(&[("claude_desktop", json!({"demo": proxy_entry(&manifest)}))]);
    let mut other = manifest.clone();
    other.agent = "qoder".into();
    other.id = "other".into();
    let first = configuration_comparison("demo", Some(entry.clone()), &sources, &[manifest.clone(), other.clone()]).unwrap();
    let second = configuration_comparison("demo", Some(entry), &sources, &[other, manifest]).unwrap();
    assert_eq!(first.revision, second.revision);
    assert!(first.blocked_reason.is_some());
    let proxy = first.sources.iter().find(|source| source.agent == "claude_desktop").unwrap();
    assert_eq!(proxy.state, "observed");
    assert!(proxy.observed);
}

fn legacy(text: &str) -> Vec<McpCatalogEntry> {
    parse_legacy_config(text).unwrap()
}

#[test]
fn migration_merges_same_configuration_without_losing_assignments() {
    let entries = legacy(r#"{"mcpServers":{"Demo":{"command":"node","args":["server.js"],"env":{"B":"2","A":"1"},"description":"legacy"}}}"#);
    let mut central = entries[0].clone();
    central.transport.clear(); // 空 transport 与 stdio 等价。
    central.description = "central".into();
    central.created_at = "before".into();
    central.assigned_agents = vec!["qoder".into(), "claude_cli".into()];
    let mut catalog = vec![central.clone()];
    assert!(merge_legacy_entries(&mut catalog, entries, "now").is_empty());
    assert_eq!(catalog.len(), 1);
    assert_eq!(serde_json::to_value(&catalog[0]).unwrap(), serde_json::to_value(central).unwrap());
}

#[test]
fn migration_conflicts_keep_both_and_reserve_original_names() {
    let entries = legacy(r#"{"mcpServers":{
        "Demo":{"command":"node","env":{"TOKEN":"env-secret"},"headers":{"Authorization":"header-secret"}},
        "legacy-Demo":{"command":"reserved"}
    }}"#);
    let mut central = entries[0].clone();
    central.name = "Demo".into();
    central.command = "central".into();
    central.assigned_agents = vec!["qoder".into()];
    let mut catalog = vec![central.clone()];
    let report = merge_legacy_entries(&mut catalog, entries, "now");
    assert_eq!(catalog.len(), 3);
    assert_eq!(find_entry(&catalog, "Demo").unwrap().command, "central");
    assert_eq!(find_entry(&catalog, "Demo").unwrap().assigned_agents, central.assigned_agents);
    assert_eq!(find_entry(&catalog, "legacy-Demo").unwrap().command, "reserved");
    let copy = find_entry(&catalog, "legacy-Demo-2").unwrap();
    assert_eq!(copy.env["TOKEN"], "env-secret");
    assert_eq!(copy.headers["Authorization"], "header-secret");
    assert!(copy.assigned_agents.is_empty());
    assert_eq!(report.len(), 1);
    assert!(report[0].contains("\"Demo\""));
    assert!(report[0].contains("\"legacy-Demo-2\""));
    assert!(!report[0].contains("env-secret"));
    assert!(!report[0].contains("header-secret"));
}

#[test]
fn migration_retry_reuses_existing_conflict_copy() {
    let entries = legacy(r#"{"mcpServers":{"Demo":{"command":"legacy"},"legacy-Demo":{"command":"reserved"}}}"#);
    let mut catalog = vec![McpCatalogEntry {
        name: "Demo".into(), command: "central".into(), ..Default::default()
    }];
    let first_report = merge_legacy_entries(&mut catalog, entries.clone(), "first");
    // 模拟目录已持久化、迁移标记尚未写入的重试；配置匹配仍能去重。
    let persisted = serde_json::to_string(&catalog).unwrap();
    let mut retry: Vec<McpCatalogEntry> = serde_json::from_str(&persisted).unwrap();
    let retry_report = merge_legacy_entries(&mut retry, entries, "retry");
    assert_eq!(retry_report, first_report);
    assert_eq!(serde_json::to_string(&retry).unwrap(), persisted);
}

#[test]
fn migration_preserves_case_and_old_names_remain_editable() {
    let entries = legacy(r#"{"mcpServers":{"Demo":{"command":"node"},"demo":{"command":"node"}," Old MCP ":{"command":"node"}}}"#);
    let mut catalog = Vec::new();
    assert!(merge_legacy_entries(&mut catalog, entries, "created").is_empty());
    assert_eq!(catalog.len(), 3);
    assert!(find_entry(&catalog, "Demo").is_ok());
    assert!(find_entry(&catalog, "demo").is_ok());
    let old = catalog.iter_mut().find(|entry| entry.name == " Old MCP ").unwrap();
    old.assigned_agents = vec!["qoder".into()];
    let update = McpCatalogEntry {
        name: old.name.clone(), command: "updated".into(), ..Default::default()
    };
    let updated = upsert_entry(&mut catalog, update, "edited").unwrap();
    assert_eq!(updated.name, " Old MCP ");
    assert_eq!(updated.created_at, "created");
    assert_eq!(updated.assigned_agents, vec!["qoder"]);
    assert_eq!(catalog.len(), 3);
    assert!(upsert_entry(&mut catalog, McpCatalogEntry {
        name: "New MCP".into(), command: "node".into(), ..Default::default()
    }, "now").is_err());
}

#[test]
fn migration_preserves_remote_and_auxiliary_fields() {
    for (fields, expected) in [
        (json!({"transport":"sse", "type":"sse"}), "sse"),
        (json!({"transport":"sse"}), "sse"),
        (json!({"type":"http"}), "http"),
        (json!({}), "http"),
    ] {
        let mut config = json!({
            "url":"https://example.com/mcp", "headers":{"Authorization":"secret"},
            "command":"node", "args":["a","b"], "env":{"TOKEN":"value"}, "description":"remote"
        });
        config.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
        let text = json!({"mcpServers":{"Remote":config}}).to_string();
        let entry = legacy(&text).remove(0);
        assert_eq!(entry.name, "Remote");
        assert_eq!(entry.transport, expected);
        assert_eq!(normalize_transport(&entry.transport), expected);
        assert_eq!(entry.url, "https://example.com/mcp");
        assert_eq!(entry.headers["Authorization"], "secret");
        assert_eq!(entry.command, "node");
        assert_eq!(entry.args, vec!["a", "b"]);
        assert_eq!(entry.env["TOKEN"], "value");
        assert_eq!(entry.description, "remote");
        let mut changed = entry.clone();
        changed.headers.insert("Authorization".into(), "different".into());
        assert!(!same_configuration(&entry, &changed));
        let mut changed = entry.clone();
        changed.env.insert("TOKEN".into(), "different".into());
        assert!(!same_configuration(&entry, &changed));
    }
}

#[test]
fn migration_rejects_corrupt_or_lossy_configuration_without_exposing_values() {
    for text in ["", "   ", "{", "null", "[]", r#"{"mcpServers":null}"#,
                 r#"{"mcpServers":[]}"#, r#"{"mcpServers":{"bad":{}}}"#,
                 r#"{"mcpServers":{"bad":{"command":"node","args":[1]}}}"#,
                 r#"{"mcpServers":{"bad":{"command":"node","env":{"TOKEN":7}}}}"#,
                 r#"{"mcpServers":{"bad":{"command":"node","headers":"header-secret"}}}"#,
                 r#"{"mcpServers":{"bad":{"type":"ftp","url":"https://example.com"}}}"#,
                 r#"{"mcpServers":{"bad":{"transport":"sse","type":"http","url":"https://example.com"}}}"#] {
        let error = parse_legacy_config(text).unwrap_err();
        assert!(!error.contains("header-secret"));
    }
    assert!(legacy("{}").is_empty());
    assert!(legacy(r#"{"mcpServers":{}}"#).is_empty());
}

#[test]
fn upsert_accepts_http_and_rejects_unknown_transport() {
    let mut catalog = Vec::new();
    let entry = McpCatalogEntry {
        name: "remote".into(), transport: "http".into(),
        url: "https://example.com/mcp".into(), ..Default::default()
    };
    assert_eq!(upsert_entry(&mut catalog, entry.clone(), "now").unwrap().transport, "http");
    let invalid = McpCatalogEntry { transport: "ftp".into(), ..entry };
    assert!(upsert_entry(&mut catalog, invalid, "later").is_err());
    assert_eq!(catalog[0].transport, "http");
    assert!(!supports_transport("claude_cli", "ftp"));
}

#[test]
fn explicit_import_preserves_old_names_and_merges_assignments() {
    let entry = legacy(r#"{"mcpServers":{" Old MCP ":{"command":"node"}}}"#).remove(0);
    let mut catalog = Vec::new();
    let imported = import_entry(&mut catalog, entry.clone(), "qoder", "first").unwrap();
    assert_eq!(imported.name, " Old MCP ");
    let imported = import_entry(&mut catalog, entry.clone(), "claude_desktop", "second").unwrap();
    assert_eq!(imported.assigned_agents, vec!["claude_desktop", "qoder"]);
    let repeated = import_entry(&mut catalog, entry, "claude_desktop", "third").unwrap();
    assert_eq!(repeated.assigned_agents, imported.assigned_agents);
    assert_eq!(catalog.len(), 1);
    assert_eq!(repeated.created_at, "first");
    let edited = upsert_entry(&mut catalog, McpCatalogEntry {
        name: " Old MCP ".into(), command: "updated".into(), ..Default::default()
    }, "edited").unwrap();
    assert_eq!(edited.assigned_agents, imported.assigned_agents);
}

#[test]
fn names_must_be_lowercase_ids() {
    assert!(valid_name("playwright"));
    assert!(valid_name("my-mcp_2"));
    assert!(!valid_name(""));
    assert!(!valid_name("My MCP"));
    assert!(!valid_name("服务器"));
}

#[test]
fn minimax_stdio_entry_has_type_and_enabled() {
    let entry = McpCatalogEntry {
        name: "demo".into(),
        transport: "stdio".into(),
        command: "npx".into(),
        args: vec!["-y".into(), "@playwright/mcp".into()],
        ..Default::default()
    };
    let value = agent_entry_value("minimax", &entry);
    assert_eq!(value["type"], "stdio");
    assert_eq!(value["enabled"], true);
    assert_eq!(value["command"], "npx");
    // 非 minimax 的文件型 Agent 不带 type/enabled
    let plain = agent_entry_value("qoder", &entry);
    assert!(plain.get("type").is_none());
    assert!(plain.get("enabled").is_none());
}

#[test]
fn zcode_entry_keeps_minimal_shape() {
    let entry = McpCatalogEntry {
        name: "demo".into(),
        transport: "stdio".into(),
        command: "npx".into(),
        args: vec!["-y".into(), "x".into()],
        description: "描述".into(),
        ..Default::default()
    };
    let value = agent_entry_value("zcode", &entry);
    assert_eq!(value["command"], "npx");
    // zcode schema 未文档化扩展键：不写 description/type/enabled。
    assert!(value.get("description").is_none());
    assert!(value.get("type").is_none());
    // 用户手工配置的最小 command/args 形状应视为已安装。
    let configured = json!({"command": "npx", "args": ["-y", "x"]});
    assert!(entry_matches_config("zcode", &entry, &configured));
    // zcode 仅支持 stdio。
    assert!(supports_transport("zcode", "stdio"));
    assert!(!supports_transport("zcode", "http"));
}

#[test]
fn gemini_and_antigravity_entries_keep_minimal_shape() {
    let entry = McpCatalogEntry {
        name: "demo".into(),
        transport: "stdio".into(),
        command: "npx".into(),
        args: vec!["-y".into(), "x".into()],
        description: "描述".into(),
        ..Default::default()
    };
    for agent in ["gemini", "antigravity"] {
        let value = agent_entry_value(agent, &entry);
        assert_eq!(value["command"], "npx");
        // Gemini settings.json / Antigravity mcp_config.json 的 schema
        // 未文档化 description 扩展键：不写 description/type/enabled。
        assert!(value.get("description").is_none(), "{agent}");
        assert!(value.get("type").is_none(), "{agent}");
        let configured = json!({"command": "npx", "args": ["-y", "x"]});
        assert!(entry_matches_config(agent, &entry, &configured));
        // 远程形态与中央目录 {type,url} 不一致，v1 仅开放 stdio。
        assert!(supports_transport(agent, "stdio"));
        assert!(!supports_transport(agent, "http"));
        assert!(!supports_transport(agent, "sse"));
    }
}

#[test]
fn claude_desktop_remote_entry_uses_type_url() {
    let entry = McpCatalogEntry {
        name: "remote".into(),
        transport: "sse".into(),
        url: "https://example.com/sse".into(),
        ..Default::default()
    };
    let value = agent_entry_value("claude_desktop", &entry);
    assert_eq!(value["type"], "sse");
    assert_eq!(value["url"], "https://example.com/sse");
}

#[test]
fn shape_comparison_ignores_noise_and_key_order() {
    let expected = json!({"type": "stdio", "command": "npx", "args": ["-y", "x"], "env": {"A": "1", "B": "2"}});
    // 配置侧：多了 enabled/description、env 键序不同、type 缺省 → 仍视为一致
    let configured = json!({"command": "npx", "args": ["-y", "x"], "env": {"B": "2", "A": "1"}, "enabled": true, "description": "whatever"});
    assert!(value_equal(
        &normalized_shape(&expected),
        &normalized_shape(&configured)
    ));
    // 参数不同 → 不一致
    let drifted = json!({"type": "stdio", "command": "npx", "args": ["-y", "y"], "env": {"A": "1", "B": "2"}});
    assert!(!value_equal(
        &normalized_shape(&expected),
        &normalized_shape(&drifted)
    ));
}

#[test]
fn imports_stdio_and_remote_shapes() {
    let stdio = json!({"command": "npx", "args": ["-y", "@playwright/mcp"], "env": {"K": "V"}});
    let entry = entry_from_config("playwright", "claude_cli", &stdio).unwrap();
    assert_eq!(entry.transport, "stdio");
    assert_eq!(entry.command, "npx");
    assert_eq!(entry.env.get("K").map(String::as_str), Some("V"));
    assert_eq!(entry.assigned_agents, vec!["claude_cli".to_string()]);

    let remote = json!({"type": "sse", "url": "https://example.com/sse"});
    let entry = entry_from_config("remote", "claude_desktop", &remote).unwrap();
    assert_eq!(entry.transport, "sse");
    assert_eq!(entry.url, "https://example.com/sse");

    // 畸形条目必须向调用方报告，不能伪装成扫描无结果。
    let error = entry_from_config("broken", "kimi", &json!({"args": ["x"]})).unwrap_err();
    assert!(error.contains("kimi"));
    assert!(error.contains("broken"));
}

fn synthetic_observation() -> (tempfile::TempDir, ObservationManifest, Value) {
    let directory = tempfile::tempdir().unwrap();
    let config_path = directory.path().join("agent.json");
    let entry = McpCatalogEntry {
        name: "demo".into(), command: "node".into(),
        assigned_agents: vec!["claude_desktop".into()], ..Default::default()
    };
    let canonical = observation_canonical("claude_desktop", &entry);
    std::fs::write(&config_path, serde_json::to_string(&json!({
        "mcpServers": {"demo": canonical}, "theme": "light"
    })).unwrap()).unwrap();
    let manifest = ObservationManifest {
        relay_runtime: None,
        id: uuid::Uuid::new_v4().to_string(), name: "demo".into(), agent: "claude_desktop".into(),
        config_path, fingerprint: observation_fingerprint("claude_desktop", &entry),
        proxy_command: directory.path().join("launcher").to_string_lossy().into_owned(),
        relay_command: None, previous_proxy_command: None, previous_relay_command: None, omitted_args: false, phase: "active".into(),
    };
    (directory, manifest, canonical)
}


fn test_probe_candidate(directory: &Path, sequence: u64) -> ProbeGeneration {
    let payload = format!("isolated probe fixture {sequence}");
    let digest = format!("{:x}", Sha256::digest(payload.as_bytes()));
    let relays = directory.join("mcp-relays");
    std::fs::create_dir_all(&relays).unwrap();
    let filename = format!("mcp-relay-{digest}{}", if cfg!(windows) { ".exe" } else { "" });
    let command = relays.join(filename);
    std::fs::write(&command, payload).unwrap();
    ProbeGeneration {
        command: command.to_string_lossy().into_owned(), digest,
        info: crate::mcp_probe_protocol::ProbeInfo {
            schema: 1, launcher_abi: 1, generation_resolution: 1,
            version: "1.2.3".into(), build_sequence: sequence,
        },
        published_at_ms: 0, retire_after_ms: None,
    }
}

fn legacy_binding_upgrade(manifest: &ObservationManifest) -> ObservationManifest {
    let mut next = manifest.clone();
    next.previous_proxy_command = Some(manifest.proxy_command.clone());
    next.previous_relay_command = manifest.relay_command.clone();
    next.proxy_command = "new-launcher".into();
    next.relay_command = Some("new-relay".into());
    next.phase = "preparing".into();
    next
}

fn test_probe_entry() -> McpCatalogEntry {
    McpCatalogEntry { name: "demo".into(), command: "node".into(),
        assigned_agents: vec!["claude_desktop".into()], ..Default::default() }
}

#[test]
fn legacy_binding_history_recovers_either_installed_endpoint() {
    for relay in [None, Some("old-relay".to_string())] {
        let (_directory, mut old, canonical) = synthetic_observation();
        old.relay_command = relay.clone();
        patch_observation_node(&old, &canonical, &proxy_entry(&old)).unwrap();
        let staged = legacy_binding_upgrade(&old);
        let rollback = recover_upgrade_node(&staged, Some(&proxy_entry(&old))).unwrap();
        assert_eq!(rollback.proxy_command, old.proxy_command);
        assert_eq!(rollback.relay_command, old.relay_command);
        let committed = recover_upgrade_node(&staged, Some(&proxy_entry(&staged))).unwrap();
        assert_eq!(committed.phase, "active");
        assert_eq!(committed.proxy_command, "new-launcher");
        assert_eq!(committed.relay_command.as_deref(), Some("new-relay"));
        assert_eq!(read_observation_node(&old.agent, &old.config_path, &old.name).unwrap(), Some(proxy_entry(&old)));
    }
}


#[test]
fn automatic_probe_updates_a_b_c_preserve_cached_binding_and_client_bytes() {
    let (directory, mut manifest, canonical) = synthetic_observation();
    manifest.relay_command = Some("old-relay".into());
    manifest.previous_proxy_command = Some("historical-launcher".into());
    manifest.previous_relay_command = Some("historical-relay".into());
    patch_observation_node(&manifest, &canonical, &proxy_entry(&manifest)).unwrap();
    let raw = format!(" {{ \"mcpServers\" : {{ \"demo\" : {} }}, \"theme\" : \"light\" }}\n", serde_json::to_string(&proxy_entry(&manifest)).unwrap());
    std::fs::write(&manifest.config_path, &raw).unwrap();
    let original = manifest.clone();
    let routing = directory.path().join("routing.json");
    for sequence in 1..=3 {
        let candidate = test_probe_candidate(directory.path(), sequence);
        assert!(publish_probe_manifest(&manifest, &test_probe_entry(), &candidate, sequence * 1000,
            |next| save_observation_at(&routing, next)).unwrap());
        manifest = serde_json::from_slice(&std::fs::read(&routing).unwrap()).unwrap();
        assert_eq!(manifest.relay_runtime.as_ref().unwrap().revision, sequence);
        assert_eq!(manifest.relay_runtime.as_ref().unwrap().preferred, candidate.digest);
        assert_eq!(manifest.relay_command.as_ref(), Some(&candidate.command));
        assert_eq!(manifest.proxy_command, original.proxy_command);
        assert_eq!(manifest.id, original.id);
        assert_eq!(manifest.fingerprint, original.fingerprint);
        assert_eq!(manifest.previous_proxy_command, original.previous_proxy_command);
        assert_eq!(manifest.previous_relay_command, original.previous_relay_command);
        assert_eq!(std::fs::read_to_string(&manifest.config_path).unwrap(), raw);
    }
    let runtime = manifest.relay_runtime.as_ref().unwrap();
    let a = test_probe_candidate(directory.path(), 1);
    assert!(runtime.selected_generation(&a.digest, 4000).is_ok());
    assert!(!publish_probe_manifest(&manifest, &test_probe_entry(), &a, 5000,
        |_| panic!("an old runtime must never overwrite the new preference")).unwrap());
}


#[test]
fn probe_publication_save_failure_preserves_last_published_preference() {
    let (directory, mut manifest, canonical) = synthetic_observation();
    manifest.relay_command = Some("old-relay".into());
    patch_observation_node(&manifest, &canonical, &proxy_entry(&manifest)).unwrap();
    let before_client = std::fs::read(&manifest.config_path).unwrap();
    let routing = directory.path().join("routing.json");
    let a = test_probe_candidate(directory.path(), 1);
    publish_probe_manifest(&manifest, &test_probe_entry(), &a, 1000,
        |next| save_observation_at(&routing, next)).unwrap();
    manifest = serde_json::from_slice(&std::fs::read(&routing).unwrap()).unwrap();
    let before_runtime = std::fs::read(&routing).unwrap();
    let b = test_probe_candidate(directory.path(), 2);
    let result = publish_probe_manifest(&manifest, &test_probe_entry(), &b, 2000,
        |_| Err("simulated atomic save failure".into()));
    assert!(result.is_err());
    assert_eq!(std::fs::read(&routing).unwrap(), before_runtime);
    assert_eq!(std::fs::read(&manifest.config_path).unwrap(), before_client);
}


#[test]
fn legacy_binding_recovery_rejects_custom_nodes_and_missing_old_relay_is_compatible() {
    let (_directory, manifest, canonical) = synthetic_observation();
    let staged = legacy_binding_upgrade(&manifest);
    assert!(recover_upgrade_node(&staged, Some(&json!({"command": "custom"}))).is_err());
    let mut legacy = serde_json::to_value(&staged).unwrap();
    legacy.as_object_mut().unwrap().remove("previous_relay_command");
    legacy.as_object_mut().unwrap().remove("relay_runtime");
    let legacy: ObservationManifest = serde_json::from_value(legacy).unwrap();
    let restored = recover_upgrade_node(&legacy, Some(&proxy_entry(&manifest))).unwrap();
    assert!(restored.relay_command.is_none());
    assert_eq!(restored.phase, "active");
    assert_eq!(read_observation_node(&manifest.agent, &manifest.config_path, &manifest.name).unwrap(), Some(canonical));
}


#[test]
fn stale_binding_snapshot_cannot_downgrade_published_probe() {
    let (directory, mut manifest, canonical) = synthetic_observation();
    manifest.relay_command = Some("old-relay".into());
    patch_observation_node(&manifest, &canonical, &proxy_entry(&manifest)).unwrap();
    let before_client = std::fs::read(&manifest.config_path).unwrap();
    let routing = directory.path().join("routing.json");
    let a = test_probe_candidate(directory.path(), 1);
    publish_probe_manifest(&manifest, &test_probe_entry(), &a, 1000,
        |next| save_observation_at(&routing, next)).unwrap();
    let stale: ObservationManifest = serde_json::from_slice(&std::fs::read(&routing).unwrap()).unwrap();
    let c = test_probe_candidate(directory.path(), 3);
    publish_probe_manifest(&stale, &test_probe_entry(), &c, 3000,
        |next| save_observation_at(&routing, next)).unwrap();
    save_observation_at(&routing, &stale).unwrap();
    let persisted: ObservationManifest = serde_json::from_slice(&std::fs::read(&routing).unwrap()).unwrap();
    assert_eq!(persisted.relay_runtime.as_ref().unwrap().preferred, c.digest);
    assert_eq!(persisted.relay_command.as_ref(), Some(&c.command));
    assert_eq!(std::fs::read(&manifest.config_path).unwrap(), before_client);
    let mut historical = legacy_binding_upgrade(&stale);
    historical.relay_runtime = persisted.relay_runtime.clone();
    historical.relay_command = persisted.relay_command.clone();
    historical.phase = "active".into();
    let recovered = recover_upgrade_node(&historical, Some(&proxy_entry(&stale))).unwrap();
    assert_eq!(recovered.proxy_command, stale.proxy_command);
    assert_eq!(recovered.relay_runtime, persisted.relay_runtime);
    assert_eq!(recovered.relay_command, persisted.relay_command);
}


#[test]
fn automatic_probe_publication_never_overwrites_a_server_config_update() {
    let (directory, manifest, canonical) = synthetic_observation();
    patch_observation_node(&manifest, &canonical, &proxy_entry(&manifest)).unwrap();
    let updated = json!({"command": "new-server", "args": ["--new-syntax"]});
    patch_observation_node(&manifest, &proxy_entry(&manifest), &updated).unwrap();
    let before = std::fs::read(&manifest.config_path).unwrap();
    let candidate = test_probe_candidate(directory.path(), 2);
    assert!(publish_probe_manifest(&manifest, &test_probe_entry(), &candidate, 1000,
        |_| panic!("client drift must not be rewritten or published")).is_err());
    assert_eq!(std::fs::read(&manifest.config_path).unwrap(), before);
    let mut changed = test_probe_entry(); changed.command = "new-server".into();
    assert!(publish_probe_manifest(&manifest, &changed, &candidate, 1000,
        |_| panic!("upstream authorization cannot be guessed")).is_err());
}

#[test]
fn probe_control_lock_serializes_independent_writer_handles() {
    let directory = tempfile::tempdir().unwrap();
    let first = control_file_lock(directory.path(), std::time::Duration::ZERO).unwrap();
    assert!(control_file_lock(directory.path(), std::time::Duration::ZERO).is_err());
    drop(first);
    assert!(control_file_lock(directory.path(), std::time::Duration::ZERO).is_ok());
}


#[test]
fn probe_version_updates_do_not_invalidate_server_configuration_comparison() {
    let (directory, mut manifest, _canonical) = synthetic_observation();
    let entry = test_probe_entry();
    let sources = snapshots(&[("claude_desktop", json!({"demo": proxy_entry(&manifest)}))]);
    let first = comparison_revision("demo", Some(&entry), &sources, &[manifest.clone()]).unwrap();
    let candidate = test_probe_candidate(directory.path(), 2);
    manifest = prepare_probe_publication(&manifest, &candidate, 1000).unwrap().unwrap();
    let next = comparison_revision("demo", Some(&entry), &sources, &[manifest]).unwrap();
    assert_eq!(first, next, "the probe is not part of the upstream configuration version");
}

#[test]
fn observation_is_ready_before_the_client_can_launch_its_new_entry() {
    let (directory, mut manifest, canonical) = synthetic_observation();
    manifest.phase = "preparing".into();
    let routing = directory.path().join("routing.json");
    save_observation_at(&routing, &manifest).unwrap();
    activate_ready_observation(&manifest, &canonical, |ready| {
        assert_eq!(ready.phase, "active");
        assert_eq!(read_observation_node(&manifest.agent, &manifest.config_path, &manifest.name).unwrap(), Some(canonical.clone()));
        save_observation_at(&routing, ready)
    }, || {
        let ready: ObservationManifest = serde_json::from_slice(&std::fs::read(&routing).unwrap()).unwrap();
        assert_eq!(ready.phase, "active");
        assert_eq!(read_observation_node(&manifest.agent, &manifest.config_path, &manifest.name).unwrap(), Some(proxy_entry(&manifest)));
    }).unwrap();
}

#[test]
fn interrupted_activation_finishes_metadata_without_rewriting_the_client() {
    let (_directory, mut manifest, canonical) = synthetic_observation();
    manifest.phase = "preparing".into();
    patch_observation_node(&manifest, &canonical, &proxy_entry(&manifest)).unwrap();
    let before = std::fs::read(&manifest.config_path).unwrap();
    let current = read_observation_node(&manifest.agent, &manifest.config_path, &manifest.name).unwrap();
    let mut saved = false;
    assert!(recover_observation_metadata(&manifest, &test_probe_entry(), current.as_ref(), |ready| {
        assert_eq!(ready.phase, "active"); saved = true; Ok(())
    }, |_| panic!("an installed proxy cannot be discarded")).unwrap());
    assert!(saved);
    assert_eq!(std::fs::read(&manifest.config_path).unwrap(), before);
    let mut removed = false;
    assert!(recover_observation_metadata(&manifest, &test_probe_entry(), Some(&canonical),
        |_| panic!("an unpublished entry needs no active route"), |_| { removed = true; Ok(()) }).unwrap());
    assert!(removed);
}

#[test]
fn explicit_stop_releases_old_observation_without_overwriting_user_direct_configuration() {
    let (_directory, manifest, canonical) = synthetic_observation();
    let custom = json!({"command": "new-server", "args": ["--new-syntax"], "env": {"CUSTOM": "value"}});
    patch_observation_node(&manifest, &canonical, &custom).unwrap();
    let before = std::fs::read(&manifest.config_path).unwrap();
    let mut removed = false;
    assert!(release_detached_observation_node(&manifest, Some(&custom), |_| { removed = true; Ok(()) }).unwrap());
    assert!(removed);
    assert_eq!(std::fs::read(&manifest.config_path).unwrap(), before);
    assert!(!release_detached_observation_node(&manifest, Some(&proxy_entry(&manifest)),
        |_| panic!("a proxy must use the verified restore path")).unwrap());
    assert!(release_detached_observation_node(&manifest, Some(&json!({"args": []})),
        |_| panic!("invalid direct configuration must remain recoverable")).is_err());
}

#[test]
fn damaged_optional_reminders_do_not_hide_healthy_records_or_mutate_files() {
    let (directory, manifest, _canonical) = synthetic_observation();
    let notices = directory.path().join("reminders");
    std::fs::create_dir(&notices).unwrap();
    save_observation_at(&notices.join(format!("{}.json", manifest.id)), &manifest).unwrap();
    let damaged = notices.join(format!("{}.json", uuid::Uuid::new_v4()));
    std::fs::write(&damaged, b"{").unwrap();
    std::fs::write(notices.join("not-an-assignment.json"), b"{}").unwrap();
    assert_eq!(parameter_issues_at(&notices), vec![manifest]);
    assert_eq!(std::fs::read(&damaged).unwrap(), b"{");
    assert!(parameter_issues_at(&directory.path().join("absent")).is_empty());
    assert!(parameter_issues_at(&damaged).is_empty());
}

#[test]
fn parameter_recovery_request_survives_a_busy_writer_without_touching_the_client() {
    let (directory, manifest, canonical) = synthetic_observation();
    let entry = test_probe_entry();
    patch_observation_node(&manifest, &canonical, &proxy_entry(&manifest)).unwrap();
    let before = std::fs::read(&manifest.config_path).unwrap();
    let root = directory.path().join("observations");
    let held = control_file_lock(&root, std::time::Duration::ZERO).unwrap();
    let notices = root.join("configuration-required");
    let launch = RelayLaunch { server_name: entry.name.clone(), command: entry.command.clone(),
        args: entry.args.clone(), env: entry.env.clone(), runtime_digest: None };
    queue_parameter_configuration_at(&notices, &manifest.id, &launch, &[manifest.clone()], &[entry.clone()]).unwrap();
    assert!(control_file_lock(&root, std::time::Duration::ZERO).is_err());
    assert_eq!(observation_manifests_at(&notices).unwrap(), vec![manifest.clone()]);
    assert_eq!(std::fs::read(&manifest.config_path).unwrap(), before);
    drop(held);
    assert!(control_file_lock(&root, std::time::Duration::ZERO).is_ok());
    let mut corrected = entry;
    corrected.args.push("--new-syntax".into());
    assert!(queue_parameter_configuration_at(&notices, &manifest.id, &launch, &[manifest.clone()], &[corrected]).is_err());
}

#[test]
fn parameter_error_disables_the_exact_proxy_and_keeps_a_durable_reminder() {
    let (directory, manifest, canonical) = synthetic_observation();
    let entry = test_probe_entry();
    patch_observation_node(&manifest, &canonical, &proxy_entry(&manifest)).unwrap();
    let notices = directory.path().join("configuration-required");
    std::fs::create_dir(&notices).unwrap();
    let notice = notices.join(format!("{}.json", manifest.id));
    save_observation_at(&notice, &manifest).unwrap();
    let mut removed = false;
    disable_parameter_issue(&manifest, &manifest, &entry, |next| {
        assert_eq!(next.phase, "recovery");
        Ok(())
    }, |_| { removed = true; Ok(()) }).unwrap();
    assert!(removed);
    assert_eq!(read_observation_node(&manifest.agent, &manifest.config_path, &manifest.name).unwrap(), Some(canonical));
    assert_eq!(read_json_config(&manifest.config_path).unwrap()["theme"], "light");
    assert_eq!(observation_manifests_at(&notices).unwrap(), vec![manifest]);
}

#[test]
fn parameter_error_does_not_replace_new_bindings_upstream_or_custom_client_edits() {
    for change in ["binding", "upstream", "client"] {
        let (_directory, mut manifest, canonical) = synthetic_observation();
        let issue = manifest.clone();
        let mut entry = test_probe_entry();
        patch_observation_node(&manifest, &canonical, &proxy_entry(&manifest)).unwrap();
        match change {
            "binding" => { manifest.id = uuid::Uuid::new_v4().to_string(); },
            "upstream" => { entry.args.push("--new-syntax".into()); },
            _ => { patch_observation_node(&manifest, &proxy_entry(&manifest), &json!({"command": "user-edited"})).unwrap(); },
        }
        let before = std::fs::read(&manifest.config_path).unwrap();
        assert!(disable_parameter_issue(&issue, &manifest, &entry,
            |_| panic!("stale or custom configurations must not be saved"),
            |_| panic!("stale or custom bindings must not be removed")).is_err());
        assert_eq!(std::fs::read(&manifest.config_path).unwrap(), before);
    }
}

#[test]
fn parameter_disable_failures_remain_recoverable_and_retry_idempotently() {
    let (_directory, manifest, canonical) = synthetic_observation();
    let entry = test_probe_entry();
    patch_observation_node(&manifest, &canonical, &proxy_entry(&manifest)).unwrap();
    assert!(disable_parameter_issue(&manifest, &manifest, &entry,
        |_| Err("cannot save recovery".into()), |_| panic!("must retain the manifest")).is_err());
    assert_eq!(read_observation_node(&manifest.agent, &manifest.config_path, &manifest.name).unwrap(), Some(proxy_entry(&manifest)));
    assert!(disable_parameter_issue(&manifest, &manifest, &entry,
        |_| Ok(()), |_| Err("cannot remove manifest".into())).is_err());
    assert_eq!(read_observation_node(&manifest.agent, &manifest.config_path, &manifest.name).unwrap(), Some(canonical));
    disable_parameter_issue(&manifest, &manifest, &entry,
        |_| panic!("a restored direct node needs no second write"), |_| Ok(())).unwrap();
}

#[test]
fn parameter_reminder_waits_for_changed_configuration_to_reach_the_client() {
    let (_directory, manifest, canonical) = synthetic_observation();
    let entry = test_probe_entry();
    assert!(parameter_configuration_required(&manifest, &entry, Some(&canonical)));
    let mut corrected = entry.clone();
    corrected.args.push("--new-syntax".into());
    assert!(parameter_configuration_required(&manifest, &corrected, Some(&canonical)));
    assert!(!parameter_configuration_required(&manifest, &corrected,
        Some(&observation_canonical(&manifest.agent, &corrected))));
}

#[test]
fn disable_restores_either_recorded_proxy_but_rejects_a_changed_upstream() {
    for previous in [false, true] {
        let (_directory, mut manifest, canonical) = synthetic_observation();
        let entry = McpCatalogEntry { name: "demo".into(), command: "node".into(), ..Default::default() };
        manifest.previous_proxy_command = Some("previous-launcher".into());
        manifest.previous_relay_command = Some("previous-relay".into());
        let installed = if previous { previous_observation_endpoint(&manifest).unwrap() } else { manifest.clone() };
        patch_observation_node(&manifest, &canonical, &proxy_entry(&installed)).unwrap();
        let mut changed = entry.clone();
        changed.args.push("changed.js".into());
        assert!(restore_observation_node(&manifest, &changed, |_| panic!("changed upstream must not be saved")).is_err());
        let mut saved = false;
        restore_observation_node(&manifest, &entry, |state| {
            assert_eq!(state.phase, "recovery");
            saved = true;
            Ok(())
        }).unwrap();
        assert!(saved);
        assert_eq!(read_observation_node(&manifest.agent, &manifest.config_path, &manifest.name).unwrap(), Some(canonical));
        assert_eq!(read_json_config(&manifest.config_path).unwrap()["theme"], "light");
    }
}

#[test]
fn recovery_requires_confirmed_idle_and_readable_fallback_state() {
    assert!(require_idle_observation(Some(0), Ok(0)).is_ok());
    for active in [None, Some(1), Some(-1)] {
        assert!(require_idle_observation(active, Ok(0)).is_err());
    }
    assert!(require_idle_observation(Some(0), Ok(1)).is_err());
    assert!(require_idle_observation(Some(0), Err("unreadable".into())).is_err());
    let directory = tempfile::tempdir().unwrap();
    assert_eq!(fallback_connections_at(directory.path(), "assignment", 20_000).unwrap(), 0);
    let heartbeat = directory.path().join("123.json");
    std::fs::write(&heartbeat, b"invalid").unwrap();
    assert!(fallback_connections_at(directory.path(), "assignment", 20_000).is_err());
    std::fs::write(&heartbeat, serde_json::to_vec(&json!({
        "assignment_id": "assignment", "pid": 123, "last_seen_unix_ms": 15_000
    })).unwrap()).unwrap();
    assert_eq!(fallback_connections_at(directory.path(), "assignment", 20_000).unwrap(), 1);
    assert_eq!(fallback_connections_at(directory.path(), "assignment", 30_000).unwrap(), 0);
}

fn synthetic_orphan() -> (tempfile::TempDir, PathBuf, McpCatalogEntry, ObservationManifest, Value) {
    let (directory, mut manifest, canonical) = synthetic_observation();
    let launchers = directory.path().join("mcp-launchers");
    std::fs::create_dir(&launchers).unwrap();
    let bytes = b"fixture launcher, never executed";
    let digest = format!("{:x}", Sha256::digest(bytes));
    let filename = if cfg!(windows) { format!("mcp-launcher-{digest}.exe") } else { format!("mcp-launcher-{digest}") };
    let launcher = launchers.join(filename);
    std::fs::write(&launcher, bytes).unwrap();
    manifest.proxy_command = launcher.to_string_lossy().into_owned();
    manifest.phase = "recovery".into();
    let current = proxy_entry(&manifest);
    patch_observation_node(&manifest, &canonical, &current).unwrap();
    let entry = McpCatalogEntry { name: "demo".into(), command: "node".into(),
        assigned_agents: vec!["claude_desktop".into()], ..Default::default() };
    (directory, launchers, entry, manifest, current)
}

#[test]
fn orphan_recovery_is_non_launchable_and_restores_catalog_before_fresh_enable() {
    let (_directory, launchers, entry, original, current) = synthetic_orphan();
    let recovery = orphaned_observation(&original.agent, &entry, &original.config_path, &current, &[], &launchers).unwrap();
    assert_eq!(recovery.id, original.id);
    assert_eq!(recovery.phase, "recovery");
    assert!(recovery.relay_command.is_none());
    assert!(restore_observation_node(&recovery, &entry, |_| Err("simulated recovery save failure".into())).is_err());
    assert_eq!(read_observation_node(&original.agent, &original.config_path, &original.name).unwrap(), Some(current));
    let mut saved = Vec::new();
    restore_observation_node(&recovery, &entry, |state| { saved.push(state.clone()); Ok(()) }).unwrap();
    assert_eq!(saved.len(), 1);
    let canonical = observation_canonical(&original.agent, &entry);
    assert_eq!(read_observation_node(&original.agent, &original.config_path, &original.name).unwrap(), Some(canonical.clone()));
    let mut fresh = original.clone();
    fresh.id = uuid::Uuid::new_v4().to_string();
    fresh.relay_command = Some("current-relay".into());
    fresh.phase = "preparing".into();
    activate_observation_node(&fresh, &canonical, || {}).unwrap();
    let node = read_observation_node(&original.agent, &original.config_path, &original.name).unwrap().unwrap();
    assert_eq!(node, proxy_entry(&fresh));
    assert_ne!(node["args"][1], original.id);
    assert_eq!(read_json_config(&original.config_path).unwrap()["theme"], "light");
}

#[test]
fn orphan_repair_rejects_custom_nodes_conflicting_ids_and_untrusted_launchers() {
    let (_directory, launchers, entry, original, current) = synthetic_orphan();
    let validate = |node: &Value, manifests: &[ObservationManifest]| {
        orphaned_observation(&original.agent, &entry, &original.config_path, node, manifests, &launchers)
    };
    let mut custom = current.clone();
    custom["env"] = json!({"TOKEN": "private"});
    assert!(validate(&custom, &[]).is_err());
    let mut bad_id = current.clone();
    bad_id["args"][1] = json!("invalid");
    assert!(validate(&bad_id, &[]).is_err());
    let mut conflict = original.clone();
    conflict.name = "another-service".into();
    assert!(validate(&current, &[conflict]).is_err());
    let mut foreign = current.clone();
    foreign["command"] = json!(launchers.parent().unwrap().join("foreign-launcher").to_string_lossy());
    assert!(validate(&foreign, &[]).is_err());
    let mut malformed = current.clone();
    let filename = format!("mcp-launcher-{}{}", "g".repeat(64), if cfg!(windows) { ".exe" } else { "" });
    malformed["command"] = json!(launchers.join(filename).to_string_lossy());
    assert!(validate(&malformed, &[]).is_err());
    let mut invalid_entry = entry.clone();
    invalid_entry.command.clear();
    assert!(orphaned_observation(&original.agent, &invalid_entry, &original.config_path, &current, &[], &launchers).is_err());
    std::fs::write(&original.proxy_command, b"changed executable").unwrap();
    assert!(validate(&current, &[]).is_err());
    std::fs::remove_file(&original.proxy_command).unwrap();
    assert!(validate(&current, &[]).is_ok(), "missing owned launcher may be restored, never executed");
    assert_eq!(read_observation_node(&original.agent, &original.config_path, &original.name).unwrap(), Some(current));
}

#[test]
fn explicit_disable_recovers_a_displaced_launcher_without_inventing_a_relay() {
    let (_directory, launchers, entry, installed, current) = synthetic_orphan();
    let mut stale = installed.clone();
    stale.proxy_command = "unrecorded-new-launcher".into();
    stale.relay_command = Some("unrecorded-new-relay".into());
    stale.phase = "active".into();
    let recovery = displaced_observation(&stale, &entry, &current, &launchers).unwrap();
    assert_eq!(recovery.id, stale.id);
    assert_eq!(recovery.phase, "recovery");
    assert!(recovery.relay_command.is_none());
    restore_observation_node(&recovery, &entry, |_| Ok(())).unwrap();
    assert_eq!(read_observation_node(&installed.agent, &installed.config_path, &installed.name).unwrap(),
        Some(observation_canonical(&installed.agent, &entry)));
}

#[test]
fn displaced_launcher_recovery_rejects_another_assignment_and_changed_catalog() {
    let (_directory, launchers, entry, installed, current) = synthetic_orphan();
    let mut another = installed.clone();
    another.id = uuid::Uuid::new_v4().to_string();
    assert!(displaced_observation(&another, &entry, &current, &launchers).is_err());
    let mut changed = entry.clone();
    changed.args.push("changed.js".into());
    assert!(displaced_observation(&installed, &changed, &current, &launchers).is_err());
    assert_eq!(read_observation_node(&installed.agent, &installed.config_path, &installed.name).unwrap(), Some(current));
}

#[test]
fn orphan_restoration_preserves_a_custom_edit_after_recovery_save() {
    let (_directory, launchers, entry, original, current) = synthetic_orphan();
    let recovery = orphaned_observation(&original.agent, &entry, &original.config_path, &current, &[], &launchers).unwrap();
    let result = restore_observation_node(&recovery, &entry, |_| {
        patch_observation_node(&original, &current, &json!({"command": "custom"}))
    });
    assert!(result.is_err());
    assert_eq!(read_json_config(&original.config_path).unwrap()["mcpServers"]["demo"]["command"], "custom");
}

#[test]
fn observation_retry_recovers_original_and_preserves_other_fields() {
    let (_directory, manifest, canonical) = synthetic_observation();
    let mut checks = 0;
    activate_observation_node(&manifest, &canonical, || {
        checks += 1;
        if checks == 1 {
            let mut config = read_json_config(&manifest.config_path).unwrap();
            config["mcpServers"]["demo"] = canonical.clone();
            config["unrelated"] = json!("saved");
            std::fs::write(&manifest.config_path, serde_json::to_string(&config).unwrap()).unwrap();
        }
    }).unwrap();
    let config = read_json_config(&manifest.config_path).unwrap();
    assert_eq!(config["mcpServers"]["demo"], proxy_entry(&manifest));
    assert_eq!(config["unrelated"], "saved");
    patch_observation_node(&manifest, &proxy_entry(&manifest), &canonical).unwrap();
    assert_eq!(read_observation_node(&manifest.agent, &manifest.config_path, &manifest.name).unwrap(), Some(canonical));
}

#[test]
fn observation_retry_stops_after_repeated_reverts() {
    let (_directory, manifest, canonical) = synthetic_observation();
    let result = activate_observation_node(&manifest, &canonical, || {
        let mut config = read_json_config(&manifest.config_path).unwrap();
        config["mcpServers"]["demo"] = canonical.clone();
        std::fs::write(&manifest.config_path, serde_json::to_string(&config).unwrap()).unwrap();
    });
    assert!(result.unwrap_err().contains("反复恢复"));
    assert_eq!(read_observation_node(&manifest.agent, &manifest.config_path, &manifest.name).unwrap(), Some(canonical));
}

#[test]
fn observation_retry_rejects_custom_node() {
    let (_directory, manifest, canonical) = synthetic_observation();
    let result = activate_observation_node(&manifest, &canonical, || {
        let mut config = read_json_config(&manifest.config_path).unwrap();
        config["mcpServers"]["demo"] = json!({"command": "custom"});
        std::fs::write(&manifest.config_path, serde_json::to_string(&config).unwrap()).unwrap();
    });
    assert!(result.unwrap_err().contains("未覆盖用户修改"));
    assert_eq!(read_json_config(&manifest.config_path).unwrap()["mcpServers"]["demo"]["command"], "custom");
    assert!(patch_observation_node(&manifest, &canonical, &proxy_entry(&manifest)).is_err());
}

#[test]
fn observation_preserves_codex_shape_and_other_tables() {
    let entry = McpCatalogEntry {
        name: "demo".into(), command: "node".into(),
        env: BTreeMap::from([("TOKEN".into(), "private".into())]),
        ..Default::default()
    };
    let manifest = ObservationManifest {
        relay_runtime: None,
        id: uuid::Uuid::new_v4().to_string(), name: entry.name.clone(),
        agent: "codex_cli".into(), config_path: PathBuf::from("config.toml"),
        fingerprint: observation_fingerprint("codex_cli", &entry),
        proxy_command: "relay.exe".into(), relay_command: None,
        previous_proxy_command: None, previous_relay_command: None, omitted_args: true, phase: "active".into(),
    };
    let original = "# keep this comment\n[mcp_servers.demo]\ncommand = \"node\"\nenv = { TOKEN = \"private\" }\n\n[features]\nflag = true\n";
    let canonical = canonical_for_manifest(&manifest, &entry);
    assert!(canonical.get("args").is_none());
    let wrapped = patch_codex_node(original, &manifest, &proxy_entry(&manifest)).unwrap();
    assert!(wrapped.contains("# keep this comment"));
    assert!(wrapped.contains("[features]\nflag = true"));
    let restored = patch_codex_node(&wrapped, &manifest, &canonical).unwrap();
    assert_eq!(restored, original.replace("[mcp_servers.demo]\ncommand = \"node\"\nenv = { TOKEN = \"private\" }\n", &codex_node_lines(&manifest, &canonical).unwrap()));
    assert_eq!(physical_target("codex_desktop"), "codex_cli");
}

// Run explicitly against an existing Claude Desktop configuration after
// registering web-search-prime in the central catalog for this smoke test.
#[tokio::test]
#[ignore]
async fn smoke_claude_desktop_observation_toggle() {
    assert_eq!(std::env::var("VIBE_OBSERVATION_TOGGLE_SMOKE").as_deref(), Ok("1"));
    crate::telemetry_store::init_shared(crate::telemetry_store::TelemetryStore::new().unwrap());
    let path = observation_config_path("claude_desktop").unwrap();
    let original = read_json_config(&path).unwrap();
    let original_node = original["mcpServers"]["web-search-prime"].clone();
    assert!(original_node.is_object());
    assert!(!observation_manifests().unwrap().iter().any(|m|
        m.name == "web-search-prime" && m.agent == "claude_desktop"));

    let enabled = mcp_observation_set("web-search-prime".into(), "claude_desktop".into(), true).await;
    let mut checked = Err("Enabling observation failed".to_string());
    if let Ok(status) = &enabled {
        checked = (|| -> Result<(), String> {
            if status.state != "awaiting_connection" { return Err("Unexpected enabled status".into()); }
            let manifests = observation_manifests()?;
            let manifest = manifests.iter().find(|m|
                m.name == "web-search-prime" && m.agent == "claude_desktop")
                .ok_or("Observation manifest missing")?;
            if manifest.phase != "active" || manifest.relay_command.is_none() {
                return Err("Observation manifest not active".into());
            }
            let current = read_json_config(&path)?;
            if current["mcpServers"]["web-search-prime"] != proxy_entry(manifest) {
                return Err("Launcher entry not installed".into());
            }
            let mut expected = original.clone();
            expected["mcpServers"]["web-search-prime"] = proxy_entry(manifest);
            if current != expected { return Err("Unrelated configuration changed on enable".into()); }
            Ok(())
        })();
    }
    // Always attempt the real disable path, even if an intermediate check fails.
    let disabled = if observation_manifests().unwrap().iter().any(|m|
        m.name == "web-search-prime" && m.agent == "claude_desktop") {
        mcp_observation_set("web-search-prime".into(), "claude_desktop".into(), false).await
    } else { Err("Observation manifest missing after enable".into()) };
    let final_config = read_json_config(&path).unwrap();
    assert_eq!(final_config, original, "Configuration values changed after disable");
    assert_eq!(final_config["mcpServers"]["web-search-prime"], original_node);
    assert!(!observation_manifests().unwrap().iter().any(|m|
        m.name == "web-search-prime" && m.agent == "claude_desktop"));
    assert!(checked.is_ok(), "{}", checked.unwrap_err());
    assert_eq!(disabled.unwrap().state, "off");
    println!("observation_toggle: enabled_launcher=true, disabled_original_node=true, other_nodes_unchanged=true, manifest_removed=true");
}

#[test]
fn observation_canonical_rejects_extra_fields_and_keeps_minimax_shape() {
    let entry = McpCatalogEntry { name: "demo".into(), command: "node".into(), ..Default::default() };
    let canonical = observation_canonical("minimax", &entry);
    assert_eq!(canonical["type"], "stdio");
    assert_eq!(canonical["enabled"], true);
    assert!(canonical_matches("minimax", &entry, &canonical));
    let mut altered = canonical;
    altered["extra"] = json!("custom");
    assert!(!canonical_matches("minimax", &entry, &altered));
}
