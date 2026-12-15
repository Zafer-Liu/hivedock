//! 广场技能附件只传可审阅的 UTF-8 文本。选取、预览和安装均不执行脚本。
use super::{PlazaCard, MAX_BODY_CHARS, MAX_CARD_BYTES};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::Path;

const ROOTS: &[&str] = &["scripts", "references", "assets", "templates"];
const MAX_FILES: usize = 64;
const MAX_DEPTH: usize = 8;
const MAX_FILE_BYTES: usize = 128 * 1024;
const FOOTER: &str = "```hivedock-skill-files-v1 sha256=";

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlazaSkillFile {
    pub path: String,
    pub content: String,
}

#[derive(Serialize)]
pub struct PlazaSkillImport {
    title: String,
    summary: String,
    body_md: Option<String>,
    skill_files: Vec<PlazaSkillFile>,
}

// 所有平台都按 Windows 和 Unix 的共同约束校验，避免在另一台设备上改变路径含义。
fn safe_part(part: &str) -> bool {
    let stem = part.split('.').next().unwrap_or("").trim_end().to_ascii_lowercase();
    !part.is_empty()
        && !part.starts_with(['.', ' '])
        && !part.ends_with(['.', ' '])
        && !part.chars().any(|c| c.is_control() || "\\/:*?\"<>|".contains(c))
        && !matches!(stem.as_str(), "aux" | "con" | "nul" | "prn" | "conin$" | "conout$")
        && !["com", "lpt"].iter().any(|prefix| {
            stem.strip_prefix(*prefix).is_some_and(|n| n.chars().count() == 1 && "0123456789¹²³".contains(n))
        })
        && !matches!(part.to_ascii_lowercase().as_str(), "skill.md" | "__pycache__" | "node_modules")
        && !part.to_ascii_lowercase().ends_with(".tmp")
}

fn validate_path(path: &str) -> Result<(), String> {
    let parts = path.split('/').collect::<Vec<_>>();
    let extension = path.rsplit_once('.').map(|(_, ext)| ext.to_ascii_lowercase()).unwrap_or_default();
    if path.len() > 240 || !(2..=MAX_DEPTH).contains(&parts.len()) || !ROOTS.contains(&parts[0])
        || !parts.iter().all(|part| safe_part(part))
    {
        return Err("技能附件路径无效，请使用 scripts/、references/、assets/ 或 templates/ 下的相对路径".into());
    }
    if !matches!(extension.as_str(),
        "py" | "pyi" | "js" | "mjs" | "cjs" | "ts" | "tsx" | "jsx" | "sh" | "bash" | "zsh"
        | "ps1" | "psm1" | "cmd" | "bat" | "rb" | "pl" | "lua" | "r" | "go" | "rs" | "php"
        | "md" | "txt" | "json" | "jsonl" | "yaml" | "yml" | "toml" | "csv" | "tsv" | "xml"
        | "html" | "css" | "sql" | "jinja" | "jinja2" | "j2" | "tmpl" | "ini")
    {
        return Err(format!("不支持的技能附件类型：{path}，请改为单独添加所需的文本脚本"));
    }
    Ok(())
}

pub(crate) fn validate(files: &[PlazaSkillFile]) -> Result<(), String> {
    if files.len() > MAX_FILES {
        return Err(format!("技能附件最多 {MAX_FILES} 个"));
    }
    let mut names = HashSet::new();
    let mut total = 0;
    for file in files {
        validate_path(&file.path)?;
        if !names.insert(file.path.to_lowercase()) {
            return Err(format!("技能附件路径重复：{}", file.path));
        }
        total += file.content.len();
        if file.content.len() > MAX_FILE_BYTES || total > MAX_CARD_BYTES || file.content.contains('\0') {
            return Err("技能附件必须为 UTF-8 文本，单文件不超过 128 KB，整张卡片不超过 256 KB".into());
        }
    }
    for name in &names {
        if name.match_indices('/').any(|(i, _)| names.contains(&name[..i])) {
            return Err(format!("技能附件的目录和文件同名：{name}"));
        }
    }
    Ok(())
}

// v1 在线接口只约定文档字段。在线传输时用带校验值的公开 Markdown 代码块，
// 本地 JSON 则保留独立的 skill_files，附件不会混入正文、复制或记忆提炼。
pub(super) fn encode_online(mut card: PlazaCard) -> Result<serde_json::Value, String> {
    if !card.skill_files.is_empty() {
        let json = serde_json::to_string(&card.skill_files).map_err(|e| e.to_string())?;
        let digest = Sha256::digest(json.as_bytes());
        card.body_md.push_str(&format!("\n\n{FOOTER}{digest:x}\n{json}\n```"));
        card.skill_files.clear();
        if card.body_md.chars().count() > MAX_BODY_CHARS {
            return Err("正文和脚本打包后超过在线广场 10 万字符上限，请精简附件或导出卡片文件".into());
        }
    }
    let value = serde_json::to_value(card).map_err(|e| e.to_string())?;
    if value.to_string().len() > MAX_CARD_BYTES {
        return Err("卡片打包后超过 256 KB，请精简附件或导出卡片文件".into());
    }
    Ok(value)
}

pub(super) fn decode(card: &mut PlazaCard) -> Result<(), String> {
    if let Some((body, footer)) = card.body_md.trim_end().split_once(FOOTER) {
        let (digest, json) = footer.strip_suffix("\n```").and_then(|s| s.split_once('\n'))
            .ok_or("广场技能附件不完整，请重新获取")?;
        if !card.skill_files.is_empty() || digest != format!("{:x}", Sha256::digest(json.as_bytes())) {
            return Err("广场技能附件重复或校验失败，请重新获取".into());
        }
        card.skill_files = serde_json::from_str(json).map_err(|_| "广场技能附件格式错误")?;
        card.body_md = body.trim_end().to_string();
    }
    validate(&card.skill_files)?;
    card.skill_files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(())
}

fn metadata(path: &Path) -> Result<fs::Metadata, String> {
    let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err("请移除技能目录中的链接或重解析点".into());
        }
    }
    if !meta.is_file() && !meta.is_dir() {
        return Err("技能包不支持链接或特殊文件".into());
    }
    Ok(meta)
}

fn read_text(path: &Path) -> Result<String, String> {
    let meta = metadata(path)?;
    if !meta.is_file() || meta.len() > MAX_FILE_BYTES as u64 {
        return Err("请选择不超过 128 KB 的普通文本文件".into());
    }
    let mut text = String::new();
    fs::File::open(path).map_err(|e| e.to_string())?.take((MAX_FILE_BYTES + 1) as u64)
        .read_to_string(&mut text).map_err(|_| "无法读取技能文件，请确认文件为 UTF-8 文本")?;
    if text.len() > MAX_FILE_BYTES || text.contains('\0') {
        return Err("技能文件过大或不是文本".into());
    }
    Ok(text)
}

fn add_file(files: &mut Vec<PlazaSkillFile>, path: &Path, relative: String) -> Result<(), String> {
    validate_path(&relative)?;
    files.push(PlazaSkillFile { path: relative, content: read_text(path)? });
    validate(files)
}

fn collect(root: &Path, prefix: &str, files: &mut Vec<PlazaSkillFile>, budget: &mut usize) -> Result<(), String> {
    if !metadata(root)?.is_dir() || prefix.split('/').count() >= MAX_DEPTH {
        return Err(format!("技能附件目录无效或嵌套过深：{prefix}"));
    }
    for entry in fs::read_dir(root).map_err(|e| e.to_string())? {
        *budget = budget.checked_sub(1).ok_or("技能目录中条目过多")?;
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name().into_string().map_err(|_| "附件文件名不是 UTF-8")?;
        if name.starts_with('.') || matches!(name.as_str(), "node_modules" | "__pycache__") || name.ends_with(".pyc") {
            continue;
        }
        if !safe_part(&name) {
            return Err("技能目录中有不支持的文件名".into());
        }
        let relative = format!("{prefix}/{name}");
        if metadata(&entry.path())?.is_dir() {
            collect(&entry.path(), &relative, files, budget)?;
        } else {
            add_file(files, &entry.path(), relative)?;
        }
    }
    Ok(())
}

pub(super) fn import(paths: &[String], folder: bool) -> Result<PlazaSkillImport, String> {
    if paths.is_empty() || paths.len() > MAX_FILES || (folder && paths.len() != 1) {
        return Err("请选择一个技能目录或最多 64 个脚本".into());
    }
    let mut result = PlazaSkillImport { title: String::new(), summary: String::new(), body_md: None, skill_files: vec![] };
    if folder {
        let root = Path::new(&paths[0]);
        if !metadata(root)?.is_dir() {
            return Err("请选择包含 SKILL.md 的技能目录".into());
        }
        let document = read_text(&root.join("SKILL.md")).map_err(|e| format!("读取 SKILL.md 失败：{e}"))?;
        let document = document.trim_start_matches('\u{feff}').replace("\r\n", "\n");
        // 只提取展示信息和说明正文，绝不激活第三方 frontmatter 中的 hooks 等配置。
        let mut body = document.as_str();
        if let Some((head, rest)) = body.strip_prefix("---\n").and_then(|s| s.split_once("\n---\n")) {
            if let Some(meta) = yaml_rust2::YamlLoader::load_from_str(head).ok().and_then(|docs| docs.into_iter().next()) {
                result.title = meta["name"].as_str().unwrap_or_default().chars().take(80).collect();
                result.summary = meta["description"].as_str().unwrap_or_default().chars().take(200).collect();
            }
            body = rest;
        }
        if result.title.is_empty() {
            result.title = root.file_name().and_then(|v| v.to_str()).unwrap_or_default().chars().take(80).collect();
        }
        result.body_md = Some(body.trim().to_string());
        let mut budget = 512;
        for prefix in ROOTS {
            let dir = root.join(prefix);
            if dir.try_exists().map_err(|e| e.to_string())? {
                collect(&dir, prefix, &mut result.skill_files, &mut budget)?;
            }
        }
    } else {
        for selected in paths {
            let path = Path::new(selected);
            let name = path.file_name().and_then(|v| v.to_str()).ok_or("脚本文件名无效")?;
            add_file(&mut result.skill_files, path, format!("scripts/{name}"))?;
        }
    }
    result.skill_files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_folder_preserves_paths_but_not_host_metadata() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::write(root.join("SKILL.md"), "---\r\nname: review\r\ndescription: Check\r\n---\r\nSee scripts/nested/check.py").unwrap();
        fs::create_dir_all(root.join("scripts/nested")).unwrap();
        fs::write(root.join("scripts/nested/check.py"), "# 检查\n").unwrap();
        fs::write(root.join("scripts/.env"), "excluded").unwrap();
        fs::write(root.join("manifest.json"), "{}").unwrap();
        let imported = import(&[root.display().to_string()], true).unwrap();
        assert_eq!(imported.title, "review");
        assert_eq!(imported.body_md.as_deref(), Some("See scripts/nested/check.py"));
        assert_eq!(imported.skill_files.len(), 1);
        assert_eq!(imported.skill_files[0].path, "scripts/nested/check.py");
        assert_eq!(imported.skill_files[0].content, "# 检查\n");
        let script = root.join("scripts/nested/check.py").display().to_string();
        let standalone = import(&[script], false).unwrap();
        assert!(standalone.body_md.is_none());
        assert_eq!(standalone.skill_files[0].path, "scripts/check.py");
    }

    #[cfg(unix)]
    #[test]
    fn folder_selection_rejects_symlinks() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::write(root.join("SKILL.md"), "Review").unwrap();
        fs::create_dir(root.join("scripts")).unwrap();
        std::os::unix::fs::symlink(root.join("SKILL.md"), root.join("scripts/link.py")).unwrap();
        assert!(import(&[root.display().to_string()], true).is_err());
    }
}
