//! 蜂巢广场的文档导入：把 Markdown、Word（.docx / .doc）与 RTF 转成卡片正文，
//! 并给出可编辑的记忆条目候选。
//!
//! 本模块只做「文件 → 文本」的确定性转换，不依赖记忆库、网络或模型；
//! 卡片校验与写入由 `hive_plaza_cards` 负责。所有解析都有大小与字符上限，
//! 失败时整次导入报错，不产出半截内容。

use serde::Serialize;
use std::io::Read;

const MAX_IMPORT_BYTES: u64 = 10 * 1024 * 1024;
const MAX_OUTPUT_CHARS: usize = 100_000;
const MAX_ITEMS: usize = 50;
const MAX_ITEM_CHARS: usize = 2_000;

#[derive(Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct PlazaDocumentImport {
    /// `markdown` / `docx` / `rtf` / `doc-heuristic` / `text`
    pub format: String,
    pub title: String,
    pub body_md: String,
    pub suggested_items: Vec<String>,
    /// 解析受限时的说明（如旧版 .doc 只能提取部分文本）。
    pub notice: Option<String>,
}

fn allowed_extension(name: &str) -> Result<&'static str, String> {
    let extension = std::path::Path::new(name)
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match extension.as_str() {
        "md" | "markdown" => Ok("md"),
        "txt" => Ok("txt"),
        "docx" => Ok("docx"),
        "doc" => Ok("doc"),
        "rtf" => Ok("rtf"),
        other => Err(format!("不支持的文件类型「.{other}」，可用 Markdown、TXT、Word（.docx / .doc）或 RTF")),
    }
}

/// 文件主名作为标题：去掉扩展名，去掉首尾空白。
fn file_stem(name: &str) -> String {
    std::path::Path::new(name)
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or(name)
        .trim()
        .to_string()
}

/// UTF-8 优先；非法 UTF-8 视为 GB18030（中文文档常见）。
fn decode_text(bytes: &[u8]) -> String {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_string(),
        Err(_) => encoding_rs::GB18030.decode(bytes).0.into_owned(),
    }
}

fn normalize_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// 截断到卡片正文上限，保留可读前缀。
fn clamp_body(text: String) -> (String, Option<String>) {
    if text.chars().count() <= MAX_OUTPUT_CHARS {
        return (text, None);
    }
    let mut body: String = text.chars().take(MAX_OUTPUT_CHARS).collect();
    body.push_str("\n\n[内容超过导入上限，已截断]");
    (body, Some("文档较长，正文已截断到 100000 字符".into()))
}

/// 从 Markdown 第一行一级标题取标题。
fn markdown_title(text: &str) -> Option<String> {
    text.lines()
        .map(str::trim_start)
        .find_map(|line| line.strip_prefix("# ").map(str::trim))
        .filter(|title| !title.is_empty())
        .map(|title| title.chars().take(120).collect())
}

/// 提取记忆条目候选：列表项优先，其次是正文段落；标题、代码块与表格不参与。
pub(crate) fn extract_items(markdown: &str) -> Vec<String> {
    let mut items: Vec<String> = Vec::new();
    let mut paragraph = String::new();
    let mut in_fence = false;

    fn push(items: &mut Vec<String>, candidate: String) {
        let text = candidate.split_whitespace().collect::<Vec<_>>().join(" ");
        if text.chars().count() < 2 || items.iter().any(|existing| existing == &text) {
            return;
        }
        if items.len() < MAX_ITEMS {
            items.push(text.chars().take(MAX_ITEM_CHARS).collect());
        }
    }

    // 段落内换行：中英文混排时按空白连接即可（中文之间不会插入空格）。
    fn join_line(paragraph: &mut String, line: &str) {
        if !paragraph.is_empty() {
            let previous = paragraph.chars().last();
            let next = line.chars().next();
            let needs_space = matches!((previous, next), (Some(a), Some(b)) if a.is_ascii_alphanumeric() && b.is_ascii_alphanumeric());
            if needs_space {
                paragraph.push(' ');
            }
        }
        paragraph.push_str(line.trim());
    }

    for raw_line in markdown.lines() {
        let line = raw_line.trim_end();
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if trimmed.is_empty() {
            if !paragraph.is_empty() {
                push(&mut items, std::mem::take(&mut paragraph));
            }
            continue;
        }
        if trimmed.starts_with('#') || trimmed.starts_with('|') || trimmed.starts_with("---") {
            if !paragraph.is_empty() {
                push(&mut items, std::mem::take(&mut paragraph));
            }
            continue;
        }
        if let Some(item) = list_marker(trimmed) {
            if !paragraph.is_empty() {
                push(&mut items, std::mem::take(&mut paragraph));
            }
            push(&mut items, item.to_string());
            continue;
        }
        let content = trimmed.strip_prefix("> ").unwrap_or(trimmed);
        join_line(&mut paragraph, content);
    }
    if !paragraph.is_empty() {
        push(&mut items, paragraph);
    }
    items
}

/// 识别 `- `、`* `、`+ `、`1. `、`1) ` 与任务列表标记。
fn list_marker(line: &str) -> Option<&str> {
    for marker in ["- [ ] ", "- [x] ", "- ", "* ", "+ "] {
        if let Some(rest) = line.strip_prefix(marker) {
            return Some(rest.trim());
        }
    }
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    if digits > 0 {
        let rest = &line[digits..];
        if let Some(rest) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")) {
            return Some(rest.trim());
        }
    }
    None
}

/// 解析 `word/document.xml`：段落保留，标题样式映射为 Markdown 标题，
/// 编号段落映射为列表项，制表符与换行保留。
fn docx_markdown(bytes: &[u8]) -> Result<String, String> {
    use quick_xml::events::Event;

    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))
        .map_err(|error| format!("不是有效的 .docx 文件：{error}"))?;
    let mut entry = archive
        .by_name("word/document.xml")
        .map_err(|_| ".docx 中缺少 word/document.xml，可能不是 Word 文档".to_string())?;
    if entry.size() > MAX_IMPORT_BYTES {
        return Err("文档正文超过导入上限".into());
    }
    let mut xml = String::new();
    entry.read_to_string(&mut xml).map_err(|error| format!("读取 .docx 正文失败：{error}"))?;

    let mut reader = quick_xml::Reader::from_str(&xml);
    let mut paragraphs: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut style = String::new();
    let mut listed = false;
    let mut in_paragraph = false;
    let mut in_text = false;

    loop {
        let event = reader.read_event().map_err(|error| format!("解析 .docx 正文失败：{error}"))?;
        let empty = matches!(&event, Event::Empty(_));
        match event {
            Event::Start(tag) | Event::Empty(tag) => {
                match tag.local_name().as_ref() {
                    b"p" => {
                        in_paragraph = true;
                        current.clear();
                        style.clear();
                        listed = false;
                    }
                    b"t" if !empty => in_text = true,
                    // 空元素不会收到 End 事件，`<w:tab/>`、`<w:br/>` 在这里直接写入。
                    b"tab" => current.push('\t'),
                    b"br" | b"cr" => current.push('\n'),
                    _ => {}
                }
                match tag.local_name().as_ref() {
                    b"pStyle" | b"tblStyle" => {
                        for attribute in tag.attributes().flatten() {
                            if attribute.key.local_name().as_ref() == b"val" {
                                style = attribute.unescape_value().unwrap_or_default().to_string();
                            }
                        }
                    }
                    b"numPr" => listed = true,
                    _ => {}
                }
            }
            Event::End(tag) => match tag.local_name().as_ref() {
                b"t" => in_text = false,
                b"p" => {
                    if in_paragraph {
                        emit_paragraph(&mut paragraphs, &current, &style, listed);
                        in_paragraph = false;
                    }
                }
                _ => {}
            },
            Event::Text(text) if in_text => {
                let raw = String::from_utf8_lossy(&text);
                let decoded = match quick_xml::escape::unescape(&raw) {
                    Ok(value) => value.into_owned(),
                    Err(_) => raw.into_owned(),
                };
                current.push_str(&decoded);
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(paragraphs.join("\n\n"))
}

fn emit_paragraph(paragraphs: &mut Vec<String>, text: &str, style: &str, listed: bool) {
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    if let Some(level) = heading_level(style) {
        paragraphs.push(format!("{} {text}", "#".repeat(level)));
    } else if listed {
        paragraphs.push(format!("- {text}"));
    } else {
        paragraphs.push(text.to_string());
    }
}

fn heading_level(style: &str) -> Option<usize> {
    let lower = style.to_ascii_lowercase();
    let digits = lower.strip_prefix("heading")?.trim();
    let level = digits.chars().next()?.to_digit(10)? as usize;
    (1..=6).contains(&level).then_some(level)
}

/// RTF 转纯文本：处理段落、制表、`\uN` 与 `\'hh` 转义；表格、图片等目标组跳过。
fn rtf_to_text(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut output = String::new();
    let mut index = 0;
    let mut ignore_depth: Option<usize> = None;
    let mut depth = 0usize;
    let mut pending = Vec::<u8>::new();
    let mut skip_unicode_fallback = 0usize;
    // `\ucN` 指定 `\uN` 之后要跳过的替代字符数，默认 1。
    let mut unicode_fallback_count = 1usize;

    const IGNORED_DESTINATIONS: &[&str] = &[
        "fonttbl", "colortbl", "stylesheet", "info", "pict", "header", "footer", "footnote",
        "object", "themedata", "colorschememapping", "datastore", "latentstyles",
    ];

    fn flush_hex(output: &mut String, pending: &mut Vec<u8>) {
        if pending.is_empty() {
            return;
        }
        let decoded = encoding_rs::GB18030.decode(pending).0.into_owned();
        output.push_str(&decoded);
        pending.clear();
    }

    while index < bytes.len() {
        let byte = bytes[index];
        match byte {
            b'{' => {
                depth += 1;
                index += 1;
            }
            b'}' => {
                if ignore_depth == Some(depth) {
                    ignore_depth = None;
                }
                depth = depth.saturating_sub(1);
                index += 1;
            }
            b'\\' if index + 1 < bytes.len() => {
                let next = bytes[index + 1];
                match next {
                    b'\\' | b'{' | b'}' => {
                        if ignore_depth.is_none() {
                            output.push(next as char);
                        }
                        index += 2;
                    }
                    b'\'' => {
                        if let (Some(high), Some(low)) = (bytes.get(index + 2), bytes.get(index + 3)) {
                            if let Ok(value) = u8::from_str_radix(
                                &format!("{}{}", *high as char, *low as char), 16,
                            ) {
                                if ignore_depth.is_none() {
                                    if skip_unicode_fallback > 0 {
                                        skip_unicode_fallback -= 1;
                                    } else {
                                        pending.push(value);
                                    }
                                }
                            }
                            index += 4;
                        } else {
                            index += 2;
                        }
                    }
                    b'*' => {
                        if depth > 0 {
                            ignore_depth = Some(depth);
                        }
                        index += 2;
                    }
                    _ if next.is_ascii_alphabetic() => {
                        flush_hex(&mut output, &mut pending);
                        let start = index + 1;
                        let mut end = start;
                        while end < bytes.len() && bytes[end].is_ascii_alphabetic() {
                            end += 1;
                        }
                        let word = &source[start..end];
                        let mut number_start = end;
                        while number_start < bytes.len() && (bytes[number_start].is_ascii_digit() || bytes[number_start] == b'-') {
                            number_start += 1;
                        }
                        let number = source[end..number_start].parse::<i32>().ok();
                        // 控制词后的一个空格是分隔符，不属于正文。
                        let mut after = number_start;
                        if bytes.get(after) == Some(&b' ') {
                            after += 1;
                        }
                        index = after;
                        if ignore_depth.is_some() {
                            continue;
                        }
                        if IGNORED_DESTINATIONS.contains(&word) {
                            if depth > 0 {
                                ignore_depth = Some(depth);
                            }
                            continue;
                        }
                        match word {
                            "par" | "line" => {
                                flush_hex(&mut output, &mut pending);
                                output.push('\n');
                            }
                            "tab" => {
                                flush_hex(&mut output, &mut pending);
                                output.push('\t');
                            }
                            "u" => {
                                flush_hex(&mut output, &mut pending);
                                let value = number.unwrap_or(0);
                                let code = if value < 0 { value + 65536 } else { value } as u32;
                                if let Some(character) = char::from_u32(code) {
                                    output.push(character);
                                }
                                skip_unicode_fallback = unicode_fallback_count;
                            }
                            "uc" => {
                                unicode_fallback_count = number.unwrap_or(1).max(0) as usize;
                            }
                            _ => {}
                        }
                    }
                    _ => {
                        index += 1;
                    }
                }
            }
            b'\r' | b'\n' => {
                index += 1;
            }
            _ => {
                if ignore_depth.is_none() {
                    flush_hex(&mut output, &mut pending);
                    // RTF 正文按字节写入；非 ASCII 内容由 \'hh 或 \uN 承载。
                    if skip_unicode_fallback > 0 {
                        // Unicode 转义之后的替代字符只占位，不输出。
                        skip_unicode_fallback -= 1;
                    } else if byte.is_ascii() {
                        output.push(byte as char);
                    }
                }
                index += 1;
            }
        }
    }
    flush_hex(&mut output, &mut pending);
    normalize_newlines(&output)
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

/// 旧版 .doc 是 OLE2 复合文档，没有稳定的纯文本入口。这里按 UTF-16LE 文本段
/// 做启发式提取：只保留连续可打印片段，结果可能缺少格式与部分内容。
fn doc_heuristic_text(bytes: &[u8]) -> String {
    fn text_like(character: char) -> bool {
        character == '\t'
            || character == '\n'
            || character == '\r'
            || (' '..='\u{7e}').contains(&character)
            || ('\u{3000}'..='\u{303f}').contains(&character)
            || ('\u{4e00}'..='\u{9fff}').contains(&character)
            || ('\u{ff00}'..='\u{ffef}').contains(&character)
    }

    let mut runs: Vec<String> = Vec::new();
    let mut index = 0;
    while index + 1 < bytes.len() {
        let unit = u16::from_le_bytes([bytes[index], bytes[index + 1]]);
        let Some(character) = char::from_u32(unit as u32) else {
            index += 2;
            continue;
        };
        if !text_like(character) {
            index += 2;
            continue;
        }
        let mut run = String::new();
        let mut cursor = index;
        while cursor + 1 < bytes.len() {
            let unit = u16::from_le_bytes([bytes[cursor], bytes[cursor + 1]]);
            let Some(character) = char::from_u32(unit as u32) else { break };
            if !text_like(character) {
                break;
            }
            run.push(character);
            cursor += 2;
        }
        if run.chars().filter(|c| !c.is_whitespace()).count() >= 8 {
            runs.push(run);
            index = cursor;
        } else {
            index += 2;
        }
    }
    runs.join("\n")
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn parse_document(name: &str, bytes: &[u8]) -> Result<PlazaDocumentImport, String> {
    let kind = allowed_extension(name)?;
    let stem = file_stem(name);
    let (format, body, notice) = match kind {
        "md" | "txt" => {
            let text = normalize_newlines(&decode_text(bytes));
            (if kind == "md" { "markdown" } else { "text" }, text, None)
        }
        "docx" => ("docx", docx_markdown(bytes)?, None),
        "rtf" => ("rtf", rtf_to_text(&normalize_newlines(&decode_text(bytes))), None),
        "doc" => {
            if bytes.starts_with(b"{\\rtf") {
                ("rtf", rtf_to_text(&normalize_newlines(&decode_text(bytes))), None)
            } else if bytes.starts_with(&[0xD0, 0xCF, 0x11, 0xE0]) {
                (
                    "doc-heuristic",
                    doc_heuristic_text(bytes),
                    Some("旧版 .doc 为二进制格式，这里只提取了可识别的文本片段；请检查内容，建议另存为 .docx 或 Markdown 后导入".into()),
                )
            } else if let Ok(text) = std::str::from_utf8(bytes) {
                ("text", normalize_newlines(text), None)
            } else {
                (
                    "doc-heuristic",
                    doc_heuristic_text(bytes),
                    Some("无法识别该 .doc 的结构，只提取了可读文本片段；建议另存为 .docx 后导入".into()),
                )
            }
        }
        _ => unreachable!("allowed_extension 已限制取值范围"),
    };
    let body = body.trim().to_string();
    if body.is_empty() {
        return Err("文档中没有可读取的文本".into());
    }
    let (body, truncation) = clamp_body(body);
    let notice = match (notice, truncation) {
        (Some(first), Some(second)) => Some(format!("{first}；{second}")),
        (Some(first), None) => Some(first),
        (None, Some(second)) => Some(second),
        (None, None) => None,
    };
    let title = markdown_title(&body).unwrap_or_else(|| stem.chars().take(120).collect());
    let suggested_items = extract_items(&body);
    Ok(PlazaDocumentImport {
        format: format.to_string(),
        title,
        body_md: body,
        suggested_items,
        notice,
    })
}

fn import_path(path: &str) -> Result<PlazaDocumentImport, String> {
    let path = std::path::Path::new(path);
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or_else(|| "文件路径无效".to_string())?;
    let metadata = std::fs::metadata(path).map_err(|error| format!("无法读取文件：{error}"))?;
    if !metadata.is_file() {
        return Err("请选择一个文件".into());
    }
    if metadata.len() > MAX_IMPORT_BYTES {
        return Err(format!("文件超过 {} MB", MAX_IMPORT_BYTES / 1024 / 1024));
    }
    let bytes = std::fs::read(path).map_err(|error| format!("无法读取文件：{error}"))?;
    parse_document(name, &bytes)
}

/// 读取用户选择的文档并转换为卡片正文与条目候选。
#[tauri::command]
pub async fn hive_plaza_document_import(path: String) -> Result<PlazaDocumentImport, String> {
    tauri::async_runtime::spawn_blocking(move || import_path(&path))
        .await
        .map_err(|error| error.to_string())?
}

#[cfg(test)]
mod tests {
    use super::{extract_items, parse_document};

    fn docx_fixture(paragraph_xml: &str) -> Vec<u8> {
        use std::io::Write;
        let mut buffer = std::io::Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut buffer);
            writer
                .start_file("word/document.xml", zip::write::SimpleFileOptions::default())
                .unwrap();
            writer
                .write_all(format!(
                    r#"<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{paragraph_xml}</w:body></w:document>"#
                ).as_bytes())
                .unwrap();
            writer.finish().unwrap();
        }
        buffer.into_inner()
    }

    #[test]
    fn extracts_list_items_and_paragraphs_but_skips_headings_and_code() {
        let markdown = "# 标题\n\n这是第一段说明，\n分成两行。\n\n- 不使用破折号\n* 段落之间不加过渡句\n1. 不添加底纹\n\n```\n- 代码里的示例不算\n```\n";
        let items = extract_items(markdown);
        assert_eq!(items, vec![
            "这是第一段说明，分成两行。".to_string(),
            "不使用破折号".to_string(),
            "段落之间不加过渡句".to_string(),
            "不添加底纹".to_string(),
        ]);
        assert_eq!(extract_items("- 重复\n- 重复\n"), vec!["重复".to_string()]);
    }

    #[test]
    fn markdown_and_text_import_use_heading_title() {
        let document = parse_document("notes.md", "# 写作规范\n\n- 约束一\n- 约束二\n".as_bytes()).unwrap();
        assert_eq!(document.format, "markdown");
        assert_eq!(document.title, "写作规范");
        assert_eq!(document.suggested_items, vec!["约束一".to_string(), "约束二".to_string()]);

        let from_name = parse_document("随笔.txt", "没有标题的正文。".as_bytes()).unwrap();
        assert_eq!(from_name.title, "随笔");
        assert!(parse_document("empty.md", b"   ").is_err());
        assert!(parse_document("slide.pptx", b"x").is_err());
    }

    #[test]
    fn docx_keeps_paragraphs_headings_and_list_items() {
        let bytes = docx_fixture(
            r#"<w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>写作规范</w:t></w:r></w:p>
               <w:p><w:pPr><w:numPr><w:ilvl w:val="0"/></w:numPr></w:pPr><w:r><w:t>不使用</w:t><w:t>破折号</w:t></w:r></w:p>
               <w:p><w:r><w:t xml:space="preserve">普通段落</w:t></w:r></w:p>"#,
        );
        let document = parse_document("规范.docx", &bytes).unwrap();
        assert_eq!(document.format, "docx");
        assert_eq!(document.title, "写作规范");
        assert!(document.body_md.contains("# 写作规范"));
        assert!(document.body_md.contains("- 不使用破折号"));
        assert!(document.body_md.contains("普通段落"));
    }

    #[test]
    fn rtf_and_binary_doc_paths_are_detected() {
        let rtf = br"{\rtf1\ansi \'c4\'e3\'ba\'c3}";
        let document = parse_document("note.rtf", rtf).unwrap();
        assert_eq!(document.format, "rtf");
        assert!(document.body_md.contains("你好"), "{}", document.body_md);

        let mut binary = vec![0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1, 0, 0, 0, 0];
        for character in "这段文字应当能从旧版文档中提取出来".chars() {
            let mut buffer = [0u16; 2];
            for unit in character.encode_utf16(&mut buffer).iter() {
                binary.extend_from_slice(&unit.to_le_bytes());
            }
        }
        let document = parse_document("old.doc", &binary).unwrap();
        assert_eq!(document.format, "doc-heuristic");
        assert!(document.body_md.contains("这段文字"));
        assert!(document.notice.is_some());
    }
}
