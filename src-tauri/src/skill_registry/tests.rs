use super::*;

#[test]
fn plaza_card_publishes_to_claude_and_resyncs_only_when_needed() {
    let temp = tempfile::tempdir().unwrap();
    let plaza = temp.path().join("shared-skills/plaza");
    let claude = temp.path().join(".claude/skills");
    let title = "去除中文 AI 写作痕迹";
    let summary = "示例: 写作 # 检查";
    let save = |body: &str| save_plaza_skill(&plaza, "writing-review", title, summary, body, None, &[]);
    let name = save("第一版").unwrap();
    assert_eq!(name, "writing-review");
    let source = plaza.join(&name).join("SKILL.md");
    let local = claude.join(&name).join("SKILL.md");
    let publish = || {
        let item = publish_at(&source, PLAZA_SKILL_SOURCE, vec!["claude".into(), "claude".into()]).unwrap();
        deploy_published_skill(item, |target| {
            assert_eq!(target, "claude");
            Ok(claude.clone())
        })
    };
    let result = publish();
    assert_eq!(result.item.description, summary);
    assert_eq!(result.item.origin, "plaza");
    assert_eq!(result.item.assigned_agents, ["claude"]);
    assert!(matches!(result.deployments.as_slice(), [SkillDeployment::Synced { .. }]));
    assert_eq!(std::fs::read(&source).unwrap(), std::fs::read(&local).unwrap());
    assert!(!claude.join(&name).join("manifest.json").exists());
    let text = std::fs::read_to_string(&local).unwrap();
    let header = text.strip_prefix("---\n").unwrap().split_once("\n---").unwrap().0;
    let yaml = yaml_rust2::YamlLoader::load_from_str(header).unwrap();
    assert_eq!(yaml[0]["name"].as_str(), Some(name.as_str()));
    assert_eq!(yaml[0]["description"].as_str(), Some(summary));

    save("第一版").unwrap();
    assert_eq!(read_manifest(&source, &result.item.hash).status, "published");
    assert!(matches!(publish().deployments.as_slice(), [SkillDeployment::Unchanged { .. }]));
    // 另一张卡片不能借用同一目录名覆盖已装备的版本。
    assert!(save_plaza_skill(&plaza, "other-card", title, summary, "其他", Some(&name), &[]).is_err());
    save("第二版").unwrap();
    let updated = publish();
    assert_eq!(updated.item.version, 2);
    assert!(matches!(updated.deployments.as_slice(), [SkillDeployment::Synced { .. }]));
    assert!(std::fs::read_to_string(&local).unwrap().contains("第二版"));

    std::fs::write(&local, "local edits").unwrap();
    assert!(matches!(publish().deployments.as_slice(), [SkillDeployment::Failed { .. }]));
    assert_eq!(std::fs::read_to_string(local).unwrap(), "local edits");
}

#[test]
fn plaza_scripts_reach_workbuddy_and_claude_even_when_only_the_script_changes() {
    use crate::hive_plaza_cards::PlazaSkillFile;
    let temp = tempfile::tempdir().unwrap();
    let plaza = temp.path().join("shared-skills/plaza");
    let body = "Use scripts/tools/check.py";
    let path = plaza.join("AI/SKILL.md");
    // 模拟旧版从广场获取的，仅有正文、没有卡片 id 的已部署技能。
    write_safely(&path, b"---\nname: AI\ndescription: Review\n---\n\n# Review\n\nUse scripts/tools/check.py\n").unwrap();
    let mut manifest = default_manifest(&dir_hash(path.parent().unwrap()).unwrap());
    manifest.origin = PLAZA_SKILL_SOURCE.into();
    write_manifest(&path, &manifest).unwrap();
    let targets = ["workbuddy", "claude"];
    let root = |target: &str| temp.path().join(format!(".{target}/skills"));
    let publish = || {
        let item = publish_at(&path, PLAZA_SKILL_SOURCE, targets.iter().map(|s| s.to_string()).collect()).unwrap();
        let report = deploy_published_skill(item, |target| Ok(root(target)));
        assert_eq!(report.deployments.len(), 2);
        assert!(report.deployments.iter().all(|r| matches!(r, SkillDeployment::Synced { .. })));
    };
    publish();
    for (revision, text) in [(2, "# first\n"), (3, "# revised\n")] {
        let mut files = vec![PlazaSkillFile { path: "scripts/tools/check.py".into(), content: text.into() }];
        if revision == 2 {
            files.push(PlazaSkillFile { path: "references/old.md".into(), content: "v2".into() });
        }
        save_plaza_skill(&plaza, "review", "Review", "", body, Some("AI"), &files).unwrap();
        let item = with_manifest(parse_skill(&path, PLAZA_SKILL_SOURCE).unwrap(), &path);
        assert_eq!(item.status, "draft");
        assert_eq!(item.version, revision);
        assert!(item.files.iter().any(|p| p == "scripts/tools/check.py"));
        publish();
        for target in targets {
            let dest = root(target).join("AI");
            assert_eq!(std::fs::read_to_string(dest.join("scripts/tools/check.py")).unwrap(), text);
            assert_eq!(dest.join("references/old.md").exists(), revision == 2);
            assert!(!dest.join(".versions").exists());
            assert_eq!(dir_hash(&dest).unwrap(), item.hash);
        }
    }
    assert_eq!(std::fs::read_dir(version_root(&path)).unwrap().count(), 2);
}

#[test]
fn legacy_plaza_name_and_partial_failures_are_reported_per_target() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("plaza/AI/SKILL.md");
    write_safely(&path, b"---\nname: AI\ndescription: existing card\n---\nbody").unwrap();
    let item = publish_at(&path, PLAZA_SKILL_SOURCE, vec!["claude".into(), "antigravity".into()]).unwrap();
    let result = deploy_published_skill(item, |target| match target {
        "claude" => Ok(temp.path().join("claude-work/skills")),
        _ => Err("unavailable".into()),
    });
    let file = temp.path().join("claude-work/skills/AI/SKILL.md");
    assert!(file.is_file());
    let report = serde_json::to_value(&result).unwrap();
    assert_eq!(report["deployments"][0]["state"], "failed");
    assert_eq!(report["deployments"][1]["target"], "claude");
    assert_eq!(report["deployments"][1]["state"], "synced");
    // Windows 的 display() 会保留传入的正斜杠；按路径组件而不是字符串比较。
    let deployed = report["deployments"][1]["path"].as_str().unwrap();
    assert_eq!(Path::new(deployed), file.as_path());
}

#[test]
fn preview_never_schedules_unassigned_skills_or_the_clients_own_source() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("plaza/demo/SKILL.md");
    write_safely(&path, b"---\nname: demo\n---\nbody").unwrap();
    let root = temp.path().join("claude/skills");
    let assigned = publish_at(&path, PLAZA_SKILL_SOURCE, vec!["claude".into()]).unwrap();
    let mut unassigned = assigned.clone();
    unassigned.assigned_agents = vec!["antigravity".into()];
    let mut own = assigned.clone();
    own.source = "claude".into();
    let mut draft = assigned.clone();
    draft.status = "draft".into();
    let preview = preview_for("claude", &root, vec![unassigned, own, draft, assigned.clone()]).unwrap();
    assert_eq!(preview.create.len(), 1);
    assert_eq!(preview.create[0].source, "plaza");
    assert!(preview.missing.is_empty() && preview.conflict.is_empty());
    std::fs::create_dir_all(root.join("demo")).unwrap();
    let preview = preview_for("claude", &root, vec![assigned]).unwrap();
    assert_eq!(preview.missing.len(), 1);
    assert!(preview.create.is_empty());
}
