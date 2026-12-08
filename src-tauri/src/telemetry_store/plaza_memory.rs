//! 蜂巢广场获取的记忆：整卡安装、卸载与已获取清单。
//!
//! 记忆条目写入 local_memory_items：id 为 `plaza:<card_id>:<序号>`，
//! source_event_key 为 `plaza:<card_id>`，user_defined=1、source='plaza'。
//! 每条挂「广场获取」与用户所选主题标签（source='manual'）。
//! 安装记录保存在 plaza_installations；该表在首次使用时创建，不为可选功能
//! 升级整库结构版本。

use super::{TelemetryStore, PLAZA_DOMAIN_ID, PLAZA_MEMORY_ID_PREFIX};
use rusqlite::{params, Connection, TransactionBehavior};

const PLAZA_DOMAIN_NAME: &str = "广场获取";
const PLAZA_DOMAIN_DESCRIPTION: &str = "从蜂巢广场获取的经验与规范；仅标记来源，不参与自动路由。";
const PLAZA_DOMAIN_ALIASES: &str = r#"["Square Acquisition","蜂巢广场","广场"]"#;

/// 一条待写入的广场记忆（调用方已完成校验与类型规范化）。
pub(crate) struct PlazaMemoryDraft {
    pub content: String,
    pub memory_type: String,
}

pub(crate) struct PlazaCardInstall<'a> {
    pub card_id: &'a str,
    pub version: i64,
    pub content_sha256: &'a str,
    pub card_json: &'a str,
    pub items: &'a [PlazaMemoryDraft],
    pub topic_ids: &'a [String],
    /// `published`：本机发布；`imported`：从文件或他人分享获取。
    pub origin: &'a str,
}

#[derive(Clone)]
pub(crate) struct PlazaInstallation {
    pub card_id: String,
    pub version: i64,
    pub content_sha256: String,
    pub card_json: String,
    pub topic_ids: Vec<String>,
    pub installed_at: String,
    pub updated_at: String,
    /// `published`：本机发布；`imported`：从文件或他人分享获取。
    pub origin: String,
    /// 安装时实际写入的条目数；仅保存卡片时为 0。
    pub item_count: i64,
    /// 本机发布过这张卡。
    pub published: bool,
    /// 本机获取过这张卡（写入过记忆）。
    pub acquired: bool,
    /// 当前仍存在的记忆条数（用户可在记忆中心单独删除）。
    pub memory_count: i64,
}

fn ensure_schema(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS plaza_installations (
           card_id TEXT PRIMARY KEY,
           version INTEGER NOT NULL,
           content_sha256 TEXT NOT NULL,
           card_json TEXT NOT NULL,
           topic_ids_json TEXT NOT NULL DEFAULT '[]',
           installed_at TEXT NOT NULL,
           updated_at TEXT NOT NULL,
           origin TEXT NOT NULL DEFAULT 'imported',
           item_count INTEGER NOT NULL DEFAULT 0,
           published INTEGER NOT NULL DEFAULT 0,
           acquired INTEGER NOT NULL DEFAULT 0
         );",
    )
    .map_err(|error| error.to_string())?;
    // 早期版本建表时没有 origin：就地补列，避免升级整库结构版本。
    let has_origin: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('plaza_installations') WHERE name = 'origin')",
            [],
            |row| row.get(0),
        )
        .map_err(|error| error.to_string())?;
    if !has_origin {
        conn.execute(
            "ALTER TABLE plaza_installations ADD COLUMN origin TEXT NOT NULL DEFAULT 'imported'",
            [],
        )
        .map_err(|error| error.to_string())?;
    }
    let has_item_count: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('plaza_installations') WHERE name = 'item_count')",
            [],
            |row| row.get(0),
        )
        .map_err(|error| error.to_string())?;
    if !has_item_count {
        conn.execute(
            "ALTER TABLE plaza_installations ADD COLUMN item_count INTEGER NOT NULL DEFAULT 0",
            [],
        )
        .map_err(|error| error.to_string())?;
    }
    // 发布与获取是两个独立状态：同一张卡可以既被本人发布，又被本人获取。
    // 旧行按 origin 回填一次，之后只看这两个标记。
    let has_flags: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('plaza_installations') WHERE name = 'published')",
            [],
            |row| row.get(0),
        )
        .map_err(|error| error.to_string())?;
    if !has_flags {
        conn.execute(
            "ALTER TABLE plaza_installations ADD COLUMN published INTEGER NOT NULL DEFAULT 0",
            [],
        )
        .map_err(|error| error.to_string())?;
        conn.execute(
            "ALTER TABLE plaza_installations ADD COLUMN acquired INTEGER NOT NULL DEFAULT 0",
            [],
        )
        .map_err(|error| error.to_string())?;
        conn.execute("UPDATE plaza_installations SET published = 1 WHERE origin = 'published'", [])
            .map_err(|error| error.to_string())?;
        conn.execute("UPDATE plaza_installations SET acquired = 1 WHERE origin <> 'published'", [])
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn memory_key(card_id: &str) -> String {
    format!("{PLAZA_MEMORY_ID_PREFIX}{card_id}")
}

fn memory_ids_for_key(conn: &Connection, key: &str) -> Result<Vec<String>, String> {
    let mut statement = conn
        .prepare("SELECT id FROM local_memory_items WHERE source_event_key = ?1 AND user_defined = 1")
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map([key], |row| row.get::<_, String>(0))
        .map_err(|error| error.to_string())?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|error| error.to_string())
}

/// 删除一张卡的全部记忆。标签与分类状态随外键级联；重要度记录没有外键，单独清理。
fn delete_card_memories(conn: &Connection, key: &str) -> Result<usize, String> {
    let ids = memory_ids_for_key(conn, key)?;
    let removed = conn
        .execute(
            "DELETE FROM local_memory_items WHERE source_event_key = ?1 AND user_defined = 1",
            [key],
        )
        .map_err(|error| error.to_string())?;
    for id in &ids {
        conn.execute("DELETE FROM memory_importance WHERE memory_id = ?1", [id])
            .map_err(|error| error.to_string())?;
    }
    Ok(removed)
}

impl TelemetryStore {
    /// 安装或重装一张广场卡片：整卡替换其记忆条目，并挂「广场获取」与所选主题。
    pub(crate) fn install_plaza_card(&self, install: &PlazaCardInstall<'_>) -> Result<usize, String> {
        let topic_ids_json = serde_json::to_string(install.topic_ids).map_err(|error| error.to_string())?;
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        ensure_schema(&conn)?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| error.to_string())?;
        let now = chrono::Utc::now().to_rfc3339();
        // 只接受两个来源值，避免前端传入任意文本。
        let origin = if install.origin == "published" { "published" } else { "imported" };
        // 获取者必须自己选主题：命令层已经拦过，存储层再守一道，
        // 免得其他调用方绕过界面写入没有任何主题的广场记忆。
        if install.topic_ids.is_empty() {
            return Err("请至少选择一个主题标签".into());
        }
        // 来源标签按需创建；若曾被同步删除，清除墓碑后恢复，避免下次同步再次删掉。
        tx.execute(
            "INSERT OR IGNORE INTO memory_domains
               (id, name, kind, description, aliases_json, enabled, created_at, updated_at)
             VALUES (?1, ?2, 'builtin', ?3, ?4, 1, ?5, ?5)",
            params![PLAZA_DOMAIN_ID, PLAZA_DOMAIN_NAME, PLAZA_DOMAIN_DESCRIPTION, PLAZA_DOMAIN_ALIASES, now],
        )
        .map_err(|error| error.to_string())?;
        tx.execute(
            "DELETE FROM memory_domain_tombstones WHERE domain_id = ?1",
            [PLAZA_DOMAIN_ID],
        )
        .map_err(|error| error.to_string())?;
        for topic in install.topic_ids {
            if matches!(topic.as_str(), "general" | "unclassified") || topic == PLAZA_DOMAIN_ID {
                return Err("主题标签不能是通用、未分类或广场获取".into());
            }
            let available: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM memory_domains WHERE id = ?1 AND enabled = 1)",
                    [topic],
                    |row| row.get(0),
                )
                .map_err(|error| error.to_string())?;
            if !available {
                return Err("选择的主题标签已不存在或已停用，请刷新后重试".into());
            }
        }
        let key = memory_key(install.card_id);
        delete_card_memories(&tx, &key)?;
        let domains = std::iter::once(PLAZA_DOMAIN_ID)
            .chain(install.topic_ids.iter().map(String::as_str))
            .collect::<Vec<_>>();
        for (ordinal, item) in install.items.iter().enumerate() {
            let id = format!("{key}:{ordinal}");
            tx.execute(
                "INSERT INTO local_memory_items
                   (id, source_event_key, ordinal, memory, memory_type, durability, source,
                    session_id, user_defined, event_time, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, 'long_term', 'plaza', ?2, 1, ?6, ?6, ?6)",
                params![id, key, ordinal as i64, item.content, item.memory_type, now],
            )
            .map_err(|error| error.to_string())?;
            for &domain in &domains {
                tx.execute(
                    "INSERT OR IGNORE INTO local_memory_domains
                       (memory_id, domain_id, weight, source, created_at, updated_at)
                     VALUES (?1, ?2, 1.0, 'manual', ?3, ?3)",
                    params![id, domain, now],
                )
                .map_err(|error| error.to_string())?;
            }
        }
        tx.execute(
            "INSERT INTO plaza_installations
               (card_id, version, content_sha256, card_json, topic_ids_json, installed_at, updated_at, origin, item_count, acquired)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, ?7, ?8, 1)
             ON CONFLICT(card_id) DO UPDATE SET
               version = excluded.version,
               content_sha256 = excluded.content_sha256,
               card_json = excluded.card_json,
               topic_ids_json = excluded.topic_ids_json,
               updated_at = excluded.updated_at,
               origin = excluded.origin,
               item_count = excluded.item_count,
               acquired = 1",
            params![
                install.card_id,
                install.version,
                install.content_sha256,
                install.card_json,
                topic_ids_json,
                now,
                origin,
                install.items.len() as i64
            ],
        )
        .map_err(|error| error.to_string())?;
        tx.commit().map_err(|error| error.to_string())?;
        Ok(install.items.len())
    }

    /// 只更新卡片记录（发布新版本）：不触碰已写入的记忆、主题与条目计数。
    pub(crate) fn save_plaza_card(&self, install: &PlazaCardInstall<'_>) -> Result<(), String> {
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        ensure_schema(&conn)?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| error.to_string())?;
        let now = chrono::Utc::now().to_rfc3339();
        let origin = if install.origin == "published" { "published" } else { "imported" };
        tx.execute(
            "INSERT INTO plaza_installations
               (card_id, version, content_sha256, card_json, topic_ids_json, installed_at, updated_at, origin, item_count, published)
             VALUES (?1, ?2, ?3, ?4, '[]', ?5, ?5, ?6, 0, 1)
             ON CONFLICT(card_id) DO UPDATE SET
               version = excluded.version,
               content_sha256 = excluded.content_sha256,
               card_json = excluded.card_json,
               updated_at = excluded.updated_at,
               origin = excluded.origin,
               published = 1",
            params![
                install.card_id,
                install.version,
                install.content_sha256,
                install.card_json,
                now,
                origin
            ],
        )
        .map_err(|error| error.to_string())?;
        tx.commit().map_err(|error| error.to_string())
    }

    /// 卸载整张卡片：删除其全部记忆与安装记录，返回删除的记忆条数。
    pub(crate) fn uninstall_plaza_card(&self, card_id: &str) -> Result<usize, String> {
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        ensure_schema(&conn)?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| error.to_string())?;
        let removed = delete_card_memories(&tx, &memory_key(card_id))?;
        let installed = tx
            .execute("DELETE FROM plaza_installations WHERE card_id = ?1", [card_id])
            .map_err(|error| error.to_string())?;
        if removed == 0 && installed == 0 {
            return Err("未找到该广场卡片，可能已被卸载".into());
        }
        tx.commit().map_err(|error| error.to_string())?;
        Ok(removed)
    }

    /// 已获取的卡片，最近更新的在前。
    pub(crate) fn plaza_installations(&self) -> Result<Vec<PlazaInstallation>, String> {
        let conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        ensure_schema(&conn)?;
        let mut statement = conn
            .prepare(
                "SELECT p.card_id, p.version, p.content_sha256, p.card_json, p.topic_ids_json,
                        p.installed_at, p.updated_at, p.origin, p.item_count, p.published, p.acquired,
                        (SELECT COUNT(*) FROM local_memory_items m
                          WHERE m.source_event_key = ?1 || p.card_id AND m.user_defined = 1)
                   FROM plaza_installations p
                  ORDER BY p.updated_at DESC, p.card_id",
            )
            .map_err(|error| error.to_string())?;
        let rows = statement
            .query_map([PLAZA_MEMORY_ID_PREFIX], |row| {
                let topic_ids_json: String = row.get(4)?;
                Ok(PlazaInstallation {
                    card_id: row.get(0)?,
                    version: row.get(1)?,
                    content_sha256: row.get(2)?,
                    card_json: row.get(3)?,
                    topic_ids: serde_json::from_str(&topic_ids_json).unwrap_or_default(),
                    installed_at: row.get(5)?,
                    updated_at: row.get(6)?,
                    origin: row.get(7)?,
                    item_count: row.get(8)?,
                    published: row.get::<_, i64>(9)? != 0,
                    acquired: row.get::<_, i64>(10)? != 0,
                    memory_count: row.get(11)?,
                })
            })
            .map_err(|error| error.to_string())?;
        rows.collect::<Result<Vec<_>, _>>().map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::{PlazaCardInstall, PlazaMemoryDraft};
    use crate::telemetry_store::{TelemetryStore, PLAZA_DOMAIN_ID};

    fn drafts(contents: &[&str]) -> Vec<PlazaMemoryDraft> {
        contents
            .iter()
            .map(|content| PlazaMemoryDraft { content: content.to_string(), memory_type: "constraint".into() })
            .collect()
    }

    fn install(store: &TelemetryStore, items: &[PlazaMemoryDraft], topics: &[String]) -> Result<usize, String> {
        store.install_plaza_card(&PlazaCardInstall {
            card_id: "ai-writing-style",
            version: 1,
            content_sha256: "hash",
            card_json: "{}",
            items,
            topic_ids: topics,
            origin: "published",
        })
    }

    #[test]
    fn install_tags_memories_and_keeps_them_out_of_injection_and_cloud_export() {
        let store = TelemetryStore::in_memory();
        let topics = vec!["work".to_string()];
        assert_eq!(install(&store, &drafts(&["不使用破折号", "段落之间不加过渡句"]), &topics).unwrap(), 2);

        let memories = store.user_defined_l1_memories().unwrap();
        let ids = memories.iter().map(|item| item.id.as_str()).collect::<Vec<_>>();
        assert!(ids.contains(&"plaza:ai-writing-style:0") && ids.contains(&"plaza:ai-writing-style:1"));
        assert!(memories.iter().all(|item| item.source == "plaza" && item.durability == "long_term"));
        // 不进入 L2/L3 注入，也不随云端记忆库上传。
        assert!(store.user_defined_l1_memories_for_scope("l3").unwrap().is_empty());
        assert!(store.user_defined_l1_memories_for_scope("l2").unwrap().is_empty());
        assert!(store.cloud_user_defined_l1_memories().unwrap().is_empty());

        let domains = store.memory_domains().unwrap();
        let plaza = domains.iter().find(|domain| domain.id == PLAZA_DOMAIN_ID).unwrap();
        assert_eq!(plaza.memory_count, 2);
        assert_eq!(domains.iter().find(|domain| domain.id == "work").unwrap().memory_count, 2);

        let records = store.plaza_installations().unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].memory_count, 2);
        assert_eq!(records[0].topic_ids, topics);
        assert_eq!(records[0].origin, "published");
        assert_eq!(records[0].item_count, 2);
        assert!(records[0].acquired && !records[0].published);
    }

    #[test]
    fn reinstall_replaces_items_and_uninstall_removes_everything() {
        let store = TelemetryStore::in_memory();
        let topics = vec!["study".to_string()];
        install(&store, &drafts(&["a", "b", "c"]), &topics).unwrap();
        install(&store, &drafts(&["only"]), &topics).unwrap();
        let memories = store.user_defined_l1_memories().unwrap();
        assert_eq!(memories.len(), 1);
        assert_eq!(memories[0].memory, "only");

        assert_eq!(store.uninstall_plaza_card("ai-writing-style").unwrap(), 1);
        assert!(store.user_defined_l1_memories().unwrap().is_empty());
        assert!(store.plaza_installations().unwrap().is_empty());
        assert!(store.uninstall_plaza_card("ai-writing-style").is_err());
    }

    #[test]
    fn install_requires_an_enabled_topic_that_is_not_a_fallback() {
        let store = TelemetryStore::in_memory();
        let items = drafts(&["x"]);
        assert!(install(&store, &items, &[]).is_err());
        assert!(install(&store, &items, &["general".to_string()]).is_err());
        assert!(install(&store, &items, &[PLAZA_DOMAIN_ID.to_string()]).is_err());
        assert!(install(&store, &items, &["missing-topic".to_string()]).is_err());
        // 校验失败的安装不留下任何记忆。
        assert!(store.user_defined_l1_memories().unwrap().is_empty());
    }
}
