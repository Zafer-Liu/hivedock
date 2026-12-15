//! 将已校验的附件写入同一磁盘上的空目录，再整包替换；历史版本不参与内容哈希。
use super::*;
use crate::hive_plaza_cards::PlazaSkillFile;
use std::fs;
use std::io::Write;

pub(super) fn install(
    dest: &Path,
    card_id: &str,
    content: &str,
    legacy: &str,
    files: &[PlazaSkillFile],
) -> Result<(), String> {
    crate::hive_plaza_cards::validate_skill_files(files)?;
    let root = dest.parent().ok_or("广场技能目录无效")?;
    fs::create_dir_all(root).map_err(|e| e.to_string())?;
    let stage = tempfile::tempdir_in(root).map_err(|e| e.to_string())?;
    // 临时目录下再嵌套一层，避免技能列表扫描到尚未完成的 SKILL.md。
    let next = stage.path().join("next");
    fs::create_dir(&next).map_err(|e| e.to_string())?;
    let next_file = next.join("SKILL.md");
    fs::write(&next_file, content).map_err(|e| e.to_string())?;
    for file in files {
        let target = next.join(&file.path);
        fs::create_dir_all(target.parent().ok_or("附件路径无效")?).map_err(|e| e.to_string())?;
        fs::OpenOptions::new().write(true).create_new(true).open(&target)
            .and_then(|mut out| out.write_all(file.content.as_bytes()))
            .map_err(|e| format!("无法写入附件 {}：{e}", file.path))?;
    }
    let next_hash = dir_hash(&next)?;
    let replacing = dest.try_exists().map_err(|e| e.to_string())?;
    let mut manifest = if replacing {
        let path = dest.join("SKILL.md");
        let previous_hash = equipment_tree_hash(dest)?;
        let mut previous = read_manifest(&path, &previous_hash);
        let same_legacy = previous.plaza_card_id.is_none()
            && previous.origin == PLAZA_SKILL_SOURCE
            && skill_dir_files(dest)?.len() == 1
            && fs::read_to_string(&path).is_ok_and(|text| text == legacy);
        if previous.plaza_card_id.as_deref() != Some(card_id) && !same_legacy {
            return Err("技能库中已有同名技能，请使用其他技能名".into());
        }
        if previous_hash == next_hash {
            return Ok(());
        }
        let versions = version_root(&path);
        fs::create_dir_all(&versions).map_err(|e| e.to_string())?;
        let base = dest.canonicalize().map_err(|e| e.to_string())?;
        if versions.canonicalize().map_err(|e| e.to_string())? != base.join(".versions") {
            return Err("技能快照目录不能是链接".into());
        }
        let snapshot = versions.join(format!("v{}-{}", previous.version, &previous_hash[..12]));
        // 在空目录完成快照，不向既有快照中的路径写入文件。
        if snapshot.try_exists().map_err(|e| e.to_string())? {
            if equipment_tree_hash(&snapshot)? != previous_hash {
                return Err("已有同名快照内容不一致，请检查技能目录".into());
            }
        } else {
            let backup = stage.path().join("snapshot");
            copy_dir_contents(dest, &backup)?;
            fs::rename(backup, snapshot).map_err(|e| e.to_string())?;
        }
        previous.version += 1;
        previous.status = "draft".into();
        previous.updated_at = chrono::Utc::now().to_rfc3339();
        previous
    } else {
        default_manifest(&next_hash)
    };
    manifest.current_hash = next_hash;
    manifest.origin = PLAZA_SKILL_SOURCE.into();
    manifest.plaza_card_id = Some(card_id.into());
    write_manifest(&next_file, &manifest)?;
    if !replacing {
        return fs::rename(next, dest).map_err(|e| e.to_string());
    }

    // Windows 不能直接覆盖非空目录。切换失败时连同历史一起回滚，绝不清理唯一副本。
    let old = stage.path().join("old");
    fs::rename(dest, &old).map_err(|e| e.to_string())?;
    let history = old.join(".versions");
    let moved = next.join(".versions");
    if let Err(error) = fs::rename(&history, &moved).and_then(|_| fs::rename(&next, dest)) {
        let restored = (!moved.exists() || fs::rename(&moved, &history).is_ok()) && fs::rename(&old, dest).is_ok();
        if !restored {
            return Err(format!("恢复旧技能失败，已保留备份 {}：{error}", stage.keep().display()));
        }
        return Err(format!("更新技能失败，已恢复旧版本：{error}"));
    }
    Ok(())
}
