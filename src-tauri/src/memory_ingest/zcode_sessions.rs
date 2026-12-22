//! ZCode 自有引擎（zcode-agent）的会话读取。
//!
//! ZCode 把对话存在 SQLite：`<ZCode CLI 目录>/db/db.sqlite`，其中 `session`
//! 是会话，`message.data` 带 `role` 与 `semantics`，`part.data` 按 `type`
//! 拆分正文（text / reasoning / tool / step-* …）。`~/.zcode/v2/agent-config/
//! claude` 下的 JSONL 是 ZCode 从 Claude Code 导入的历史
//! （`migrationSource = claudeCode`），已由 claude 来源采集，不在这里读取。
//!
//! 一个数据库装着全部会话，无法套用“一文件一会话”的文件清单；这里把每个
//! 会话映射成一条虚拟 `TranscriptFile`（路径为 `<db.sqlite>/<session id>`，
//! size 为消息数，mtime 为会话最近更新时间），复用同一套扫描检查点与 L0 入账。

use super::*;
use crate::telemetry_store::TranscriptFile;
use rusqlite::{Connection, OpenFlags};
use std::time::{SystemTime, UNIX_EPOCH};

const ZCODE_DB_FILE: &str = "db.sqlite";
/// 单次清单列出的会话上限（按最近更新排序），与文件型来源的扫描预算同量级。
const ZCODE_SESSION_LIST_LIMIT: usize = 2_000;

/// 从生效的转录根目录解析 ZCode 数据库。用户覆盖目录时可以选数据库文件本身、
/// 它所在的 `db` 目录、`cli` 目录或整个 `.zcode` 根目录；ZCode 配置了
/// `storage.sessionDbPath` 时，其文件名同样参与匹配。
pub(super) fn zcode_database_paths() -> Vec<PathBuf> {
    let configured_name = crate::agent_sources::zcode_session_db_path()
        .and_then(|path| path.file_name().map(|name| name.to_os_string()));
    let mut found = Vec::new();
    for root in crate::agent_sources::transcript_roots("zcode") {
        let mut candidates = vec![root.clone()];
        if let Some(name) = configured_name.as_ref() {
            candidates.push(root.join(name));
        }
        candidates.extend([
            root.join(ZCODE_DB_FILE),
            root.join("db").join(ZCODE_DB_FILE),
            root.join("cli").join("db").join(ZCODE_DB_FILE),
        ]);
        let database = candidates.into_iter().find(|path| path.is_file());
        if let Some(database) = database {
            if !found.contains(&database) {
                found.push(database);
            }
        }
    }
    found
}

/// 虚拟转录路径是否指向 ZCode 数据库里的一个会话（父路径是数据库文件，
/// 而 JSONL 转录的父路径是目录）。
pub(super) fn is_database_session(path: &Path) -> bool {
    path.parent().is_some_and(Path::is_file)
}

fn open_database(path: &Path) -> Result<Connection, String> {
    // 只读打开：ZCode 运行时持有写连接（WAL），这里绝不写入它的数据库。
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| format!("打开 ZCode 会话库失败（{}）：{error}", path.display()))?;
    conn.busy_timeout(std::time::Duration::from_secs(2))
        .map_err(|error| error.to_string())?;
    Ok(conn)
}

/// 旧版本 ZCode 的表可能缺少后加的列（sequence、parent_id 等），查询前先探测。
fn has_column(conn: &Connection, table: &str, column: &str) -> bool {
    let Ok(mut statement) = conn.prepare(&format!("PRAGMA table_info({table})")) else {
        return false;
    };
    let Ok(rows) = statement.query_map([], |row| row.get::<_, String>(1)) else {
        return false;
    };
    // 先落到局部变量：2021 版次下尾表达式的临时迭代器会晚于 statement 释放。
    let found = rows.flatten().any(|name| name == column);
    found
}

fn epoch_millis(value: i64) -> SystemTime {
    UNIX_EPOCH + std::time::Duration::from_millis(value.max(0) as u64)
}

fn list_database_sessions(database: &Path) -> Result<Vec<TranscriptFile>, String> {
    let conn = open_database(database)?;
    let mut filters = Vec::new();
    // 子代理会话是主会话的操作细节，不单独进入记忆；已删除会话不再采集。
    if has_column(&conn, "session", "parent_id") {
        filters.push("s.parent_id IS NULL");
    }
    if has_column(&conn, "session", "time_deleted") {
        filters.push("s.time_deleted IS NULL");
    }
    let where_clause = if filters.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", filters.join(" AND "))
    };
    // 流式补写或编辑只更新 part 行，检查点必须同时看 part 的更新时间。
    let sql = format!(
        "SELECT s.id,
                MAX(COALESCE(s.time_updated, 0), COALESCE(m.updated, 0), COALESCE(p.updated, 0)),
                COALESCE(m.message_count, 0)
           FROM session s
           LEFT JOIN (SELECT session_id, MAX(time_updated) AS updated, COUNT(*) AS message_count
                        FROM message GROUP BY session_id) m ON m.session_id = s.id
           LEFT JOIN (SELECT session_id, MAX(time_updated) AS updated
                        FROM part GROUP BY session_id) p ON p.session_id = s.id
           {where_clause}
          ORDER BY s.time_updated DESC
          LIMIT {ZCODE_SESSION_LIST_LIMIT}"
    );
    let mut statement = conn.prepare(&sql).map_err(|error| error.to_string())?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?, row.get::<_, i64>(2)?))
        })
        .map_err(|error| error.to_string())?;
    let mut files = Vec::new();
    for row in rows {
        let (session_id, updated, message_count) = row.map_err(|error| error.to_string())?;
        if session_id.trim().is_empty() || message_count <= 0 {
            continue;
        }
        files.push(TranscriptFile {
            source: "zcode".into(),
            path: database.join(&session_id),
            session_id,
            size: message_count as u64,
            modified: epoch_millis(updated),
        });
    }
    Ok(files)
}

/// 所有生效 ZCode 数据库中的会话清单。单个数据库读失败只记日志，不影响其他来源。
pub(super) fn zcode_session_inventory() -> Vec<TranscriptFile> {
    let mut files = Vec::new();
    for database in zcode_database_paths() {
        match list_database_sessions(&database) {
            Ok(mut sessions) => files.append(&mut sessions),
            Err(error) => eprintln!("[memory-ingest] zcode session list failed: {error}"),
        }
    }
    files
}

/// 运行时注入的上下文（环境、技能清单、日期、提醒等）在 ZCode 里也存为
/// user 消息，但带 `semantics.origin = agent_runtime` / 隐藏可见性，part 上
/// 还有 `synthetic: true`。这些不是对话内容，全部剔除。
fn is_runtime_message(message: &Value) -> bool {
    let Some(semantics) = message.get("semantics") else {
        return false;
    };
    semantics.get("origin").and_then(Value::as_str) == Some("agent_runtime")
        || semantics.get("transcriptVisibility").and_then(Value::as_str) == Some("hidden")
}

/// 读取一个 ZCode 会话的 user/assistant 正文。只保留非合成的 text 片段；
/// reasoning、工具调用与步骤标记不进入记忆。
pub(super) fn read_zcode_session(path: &Path) -> Result<Vec<(String, String)>, String> {
    let database = path.parent().ok_or("ZCode 会话路径缺少数据库")?;
    let session_id = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("ZCode 会话路径缺少会话 id")?;
    let conn = open_database(database)?;
    let message_order = if has_column(&conn, "message", "sequence") {
        "m.sequence, m.time_created, m.id"
    } else {
        "m.time_created, m.id"
    };
    let part_order = if has_column(&conn, "part", "sequence") {
        "p.sequence, p.time_created, p.id"
    } else {
        "p.time_created, p.id"
    };
    let sql = format!(
        "SELECT m.id, m.data, p.data FROM message m JOIN part p ON p.message_id = m.id
          WHERE m.session_id = ?1 ORDER BY {message_order}, {part_order}"
    );
    let mut statement = conn.prepare(&sql).map_err(|error| error.to_string())?;
    let rows = statement
        .query_map([session_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?))
        })
        .map_err(|error| error.to_string())?;

    let mut messages = Vec::new();
    let mut total_chars = 0usize;
    // 同一条消息的多个 text 片段合并为一条，消息切换时落入结果。
    let mut current: Option<(String, String, Vec<String>)> = None;
    // 被剔除的消息只解析一次，其后续片段直接跳过。
    let mut skipped_message: Option<String> = None;
    fn flush(
        current: &mut Option<(String, String, Vec<String>)>,
        messages: &mut Vec<(String, String)>,
        total_chars: &mut usize,
    ) {
        if let Some((_, role, texts)) = current.take() {
            if !texts.is_empty() {
                append_native_message(messages, total_chars, &role, texts.join("\n"));
            }
        }
    }
    for row in rows {
        if messages.len() >= NATIVE_SESSION_MAX_MESSAGES || total_chars >= NATIVE_SESSION_MAX_CHARS {
            break;
        }
        let (message_id, message_data, part_data) = row.map_err(|error| error.to_string())?;
        if current.as_ref().is_some_and(|(id, _, _)| id != &message_id) {
            flush(&mut current, &mut messages, &mut total_chars);
        }
        if skipped_message.as_deref() == Some(message_id.as_str()) {
            continue;
        }
        if current.is_none() {
            let role = serde_json::from_str::<Value>(&message_data)
                .ok()
                .filter(|message| !is_runtime_message(message))
                .and_then(|message| {
                    message
                        .get("role")
                        .and_then(Value::as_str)
                        .filter(|role| matches!(*role, "user" | "assistant"))
                        .map(str::to_string)
                });
            let Some(role) = role else {
                skipped_message = Some(message_id);
                continue;
            };
            current = Some((message_id.clone(), role, Vec::new()));
        }
        let Ok(part) = serde_json::from_str::<Value>(&part_data) else {
            continue;
        };
        if part.get("type").and_then(Value::as_str) != Some("text")
            || part.get("synthetic").and_then(Value::as_bool) == Some(true)
            || part.get("ignored").and_then(Value::as_bool) == Some(true)
        {
            continue;
        }
        let text = part.get("text").and_then(Value::as_str).unwrap_or("").trim();
        if !text.is_empty() {
            if let Some((_, _, texts)) = current.as_mut() {
                texts.push(text.to_string());
            }
        }
    }
    flush(&mut current, &mut messages, &mut total_chars);
    Ok(messages)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("zcode-sessions-{}", uuid::Uuid::new_v4().simple()));
        let database = root.join("cli").join("db").join(ZCODE_DB_FILE);
        std::fs::create_dir_all(database.parent().unwrap()).unwrap();
        let conn = Connection::open(&database).unwrap();
        conn.execute_batch(
            "CREATE TABLE session (id TEXT PRIMARY KEY, parent_id TEXT, time_created INTEGER, time_updated INTEGER, time_deleted INTEGER);
             CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT, time_created INTEGER, time_updated INTEGER, data TEXT, sequence INTEGER);
             CREATE TABLE part (id TEXT PRIMARY KEY, message_id TEXT, session_id TEXT, time_created INTEGER, time_updated INTEGER, data TEXT, sequence INTEGER);
             INSERT INTO session VALUES ('sess_main', NULL, 1, 10, NULL), ('sess_child', 'sess_main', 1, 10, NULL), ('sess_gone', NULL, 1, 10, 20);
             INSERT INTO message VALUES
               ('m1', 'sess_main', 1, 1, '{\"role\":\"user\",\"semantics\":{\"origin\":\"real_user\"}}', 0),
               ('m2', 'sess_main', 2, 2, '{\"role\":\"user\",\"semantics\":{\"origin\":\"agent_runtime\",\"transcriptVisibility\":\"hidden\"}}', 1),
               ('m3', 'sess_main', 3, 30, '{\"role\":\"assistant\"}', 2),
               ('c1', 'sess_child', 1, 1, '{\"role\":\"user\"}', 0),
               ('g1', 'sess_gone', 1, 1, '{\"role\":\"user\"}', 0);
             INSERT INTO part VALUES
               ('p1', 'm1', 'sess_main', 1, 1, '{\"type\":\"text\",\"text\":\"保留这个决定\"}', 0),
               ('p2', 'm2', 'sess_main', 2, 2, '{\"type\":\"text\",\"text\":\"# Environment\",\"synthetic\":true}', 0),
               ('p3', 'm3', 'sess_main', 3, 3, '{\"type\":\"reasoning\",\"text\":\"思考\"}', 0),
               ('p4', 'm3', 'sess_main', 3, 3, '{\"type\":\"tool\"}', 1),
               ('p5', 'm3', 'sess_main', 3, 3, '{\"type\":\"text\",\"text\":\"已使用 SQLite。\"}', 2),
               ('p6', 'm3', 'sess_main', 3, 3, '{\"type\":\"text\",\"text\":\"提醒\",\"synthetic\":true}', 3);",
        )
        .unwrap();
        (root, database)
    }

    #[test]
    fn lists_only_live_top_level_sessions_with_message_checkpoints() {
        let (root, database) = fixture();
        let sessions = list_database_sessions(&database).unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].session_id, "sess_main");
        assert_eq!(sessions[0].path, database.join("sess_main"));
        assert_eq!(sessions[0].size, 3);
        // 会话行未更新时，消息的更新时间仍会推进检查点。
        assert_eq!(sessions[0].modified, epoch_millis(30));
        assert!(is_database_session(&sessions[0].path));
        // 只补写 part 也必须推进检查点。
        Connection::open(&database)
            .unwrap()
            .execute("UPDATE part SET time_updated = 40 WHERE id = 'p5'", [])
            .unwrap();
        assert_eq!(list_database_sessions(&database).unwrap()[0].modified, epoch_millis(40));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn reads_real_dialogue_and_drops_runtime_reasoning_and_tool_parts() {
        let (root, database) = fixture();
        let messages = read_zcode_session(&database.join("sess_main")).unwrap();
        assert_eq!(
            messages,
            vec![
                ("user".to_string(), "保留这个决定".to_string()),
                ("assistant".to_string(), "已使用 SQLite。".to_string()),
            ]
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
