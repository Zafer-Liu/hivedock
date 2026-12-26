//! Bounded reads for the authoritative local memory inventory and its user state.

use super::{LocalMemory, LocalMemoryStats, MemoryImportance, TelemetryStore};
use rusqlite::{params_from_iter, Connection, Row, ToSql};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

const MEMORY_PAGE_LIMIT: u32 = 500;
const IMPORTANCE_BATCH_LIMIT: usize = 400;
const MEMORY_INVENTORY_CHANGED_PREFIX: &str = "MEMORY_INVENTORY_CHANGED:";

/// Called in the v2 migration transaction after projections initialize revisions.
pub(super) fn initialize(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS app_data_revisions (
             domain TEXT PRIMARY KEY, revision INTEGER NOT NULL
         );
         INSERT OR IGNORE INTO app_data_revisions(domain, revision) VALUES ('memory_inventory', 0);
         CREATE TRIGGER IF NOT EXISTS revision_memory_inventory_insert AFTER INSERT ON local_memory_items BEGIN
             UPDATE app_data_revisions SET revision = revision + 1 WHERE domain = 'memory_inventory';
         END;
         CREATE TRIGGER IF NOT EXISTS revision_memory_inventory_update AFTER UPDATE ON local_memory_items
         WHEN OLD.id IS NOT NEW.id OR OLD.memory IS NOT NEW.memory
           OR OLD.memory_type IS NOT NEW.memory_type OR OLD.durability IS NOT NEW.durability
           OR OLD.user_defined IS NOT NEW.user_defined OR OLD.updated_at IS NOT NEW.updated_at
           OR OLD.event_time IS NOT NEW.event_time BEGIN
             UPDATE app_data_revisions SET revision = revision + 1 WHERE domain = 'memory_inventory';
         END;
         CREATE TRIGGER IF NOT EXISTS revision_memory_inventory_delete AFTER DELETE ON local_memory_items BEGIN
             UPDATE app_data_revisions SET revision = revision + 1 WHERE domain = 'memory_inventory';
         END;",
    ).map_err(|error| error.to_string())
}

/// A separate revision keeps domain writes from invalidating legacy inventory pages.
/// Catalog identity changes can also expose or hide a link left by an older writer.
pub(super) fn initialize_browse(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        "INSERT OR IGNORE INTO app_data_revisions(domain, revision) VALUES ('memory_domain_links', 0);
         CREATE INDEX IF NOT EXISTS idx_memory_browse_domain_members
             ON local_memory_domains(domain_id, memory_id);",
    ).map_err(|error| error.to_string())?;
    for (table, update) in [("local_memory_domains", "UPDATE"), ("memory_domains", "UPDATE OF id")] {
        for (suffix, event) in [("insert", "INSERT"), ("update", update), ("delete", "DELETE")] {
            conn.execute_batch(&format!(
                "CREATE TRIGGER IF NOT EXISTS revision_browse_{table}_{suffix} AFTER {event} ON {table} BEGIN
                     UPDATE app_data_revisions SET revision = revision + 1 WHERE domain = 'memory_domain_links';
                 END;"
            )).map_err(|error| error.to_string())?;
        }
    }
    Ok(())
}

const MEMORY_COLUMNS: &str = "m.id, m.memory, m.memory_type, m.durability, m.user_defined, m.updated_at, m.event_time";
const MEMORY_ORDER: &str = "m.user_defined DESC, m.updated_at DESC, m.id DESC";
// Start a scoped read from registered membership IDs. IN counts an item once
// even when multiple assignment sources link it to the same topic.
const DOMAIN_FILTER: &str = "m.id IN (SELECT md.memory_id FROM local_memory_domains md
                                            JOIN memory_domains d ON d.id = md.domain_id WHERE d.id = ?)";

fn normalize_browse_memory_type(memory_type: Option<&str>) -> Result<Option<&'static str>, String> {
    let Some(raw) = memory_type.map(str::trim).filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all")) else {
        return Ok(None);
    };
    match raw.to_ascii_lowercase().as_str() {
        "fact" | "conversation" => Ok(Some("fact")),
        "decision" => Ok(Some("decision")),
        "constraint" => Ok(Some("constraint")),
        "preference" | "preference_candidate" | "profile" => Ok(Some("preference_candidate")),
        "open_item" => Ok(Some("open_item")),
        "summary" => Ok(Some("summary")),
        other => Err(format!("无效的记忆类型筛选：{other}")),
    }
}

fn browse_memory_type_sql(canonical: &str) -> &'static str {
    match canonical {
        "preference_candidate" => "lower(m.memory_type) IN ('preference_candidate', 'preference', 'profile')",
        "fact" => "lower(m.memory_type) IN ('fact', 'conversation')",
        "decision" => "lower(m.memory_type) = 'decision'",
        "constraint" => "lower(m.memory_type) = 'constraint'",
        "open_item" => "lower(m.memory_type) = 'open_item'",
        "summary" => "lower(m.memory_type) = 'summary'",
        _ => "1",
    }
}

fn local_memory_row(row: &Row<'_>) -> rusqlite::Result<LocalMemory> {
    Ok(LocalMemory {
        id: row.get(0)?,
        memory: row.get(1)?,
        memory_type: row.get(2)?,
        durability: row.get(3)?,
        user_defined: row.get::<_, i64>(4)? != 0,
        last_update_at: row.get(5)?,
        event_time: row.get(6)?,
        score: None,
    })
}

/// The last emitted ordering key and the inventory revision of the traversal.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryPageCursor {
    pub user_defined: bool,
    pub updated_at: String,
    pub id: String,
    /// Decimal i64 encoded as a string so JavaScript preserves it exactly.
    pub revision: String,
}

#[derive(Serialize)]
pub struct MemoryPage {
    pub items: Vec<LocalMemory>,
    pub next_cursor: Option<MemoryPageCursor>,
}

/// Revision and rows share one short read transaction. An inventory mutation
/// between pages invalidates the cursor instead of silently moving rows past it.
#[tauri::command]
pub async fn local_memory_page(
    state: tauri::State<'_, TelemetryStore>,
    cursor: Option<MemoryPageCursor>,
    limit: Option<u32>,
) -> Result<MemoryPage, String> {
    let store = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        store.with_read_connection(|conn| local_memory_page_on(conn, cursor.as_ref(), limit))
    })
    .await
    .map_err(|error| error.to_string())?
}

fn local_memory_page_on(
    conn: &Connection,
    cursor: Option<&MemoryPageCursor>,
    limit: Option<u32>,
) -> Result<MemoryPage, String> {
    let transaction = conn.unchecked_transaction().map_err(|error| error.to_string())?;
    let page = inventory_page(&transaction, None, None, cursor, limit)?;
    transaction.commit().map_err(|error| error.to_string())?;
    Ok(page)
}

fn data_revision(conn: &Connection, domain: &str) -> Result<i64, String> {
    conn.query_row("SELECT revision FROM app_data_revisions WHERE domain = ?1", [domain], |row| row.get(0))
        .map_err(|error| error.to_string())
}

fn parse_cursor_revision(value: &str) -> Result<i64, String> {
    value.parse::<i64>().ok().filter(|revision| *revision >= 0)
        .ok_or_else(|| "memory page cursor revision must be a nonnegative integer".to_string())
}

/// Both callers hold a read transaction across the revision check and the page.
fn inventory_page(
    conn: &Connection,
    domain: Option<&str>,
    memory_type: Option<&str>,
    cursor: Option<&MemoryPageCursor>,
    limit: Option<u32>,
) -> Result<MemoryPage, String> {
    let limit = limit.unwrap_or(MEMORY_PAGE_LIMIT);
    if !(1..=MEMORY_PAGE_LIMIT).contains(&limit) {
        return Err(format!("memory page limit must be between 1 and {MEMORY_PAGE_LIMIT}"));
    }
    if cursor.is_some_and(|cursor| cursor.updated_at.is_empty() || cursor.id.is_empty()) {
        return Err("memory page cursor must contain a timestamp and id".into());
    }
    let cursor_revision = cursor.map(|cursor| parse_cursor_revision(&cursor.revision)).transpose()?;
    let revision = data_revision(conn, "memory_inventory")?;
    if cursor_revision.is_some_and(|expected| expected != revision) {
        return Err(format!("{MEMORY_INVENTORY_CHANGED_PREFIX} inventory changed; restart from the first page"));
    }

    let mut bindings: Vec<&dyn ToSql> = Vec::with_capacity(5);
    let mut clauses: Vec<&str> = Vec::with_capacity(3);
    if let Some(id) = &domain {
        bindings.push(id);
        clauses.push(DOMAIN_FILTER);
    }
    if let Some(canonical_type) = memory_type {
        clauses.push(browse_memory_type_sql(canonical_type));
    }
    let filter = if clauses.is_empty() {
        "WHERE 1".to_string()
    } else {
        format!("WHERE {}", clauses.join(" AND "))
    };
    let after = if let Some(key) = cursor {
        bindings.extend_from_slice(&[&key.user_defined, &key.updated_at, &key.id]);
        "AND (m.user_defined, m.updated_at, m.id) < (?, ?, ?)"
    } else {
        ""
    };
    // One lookahead row distinguishes a final full page from a continuing page.
    let read_limit = i64::from(limit) + 1;
    bindings.push(&read_limit);
    let sql = format!("SELECT {MEMORY_COLUMNS} FROM local_memory_items m {filter} {after} ORDER BY {MEMORY_ORDER} LIMIT ?");
    let mut statement = conn.prepare_cached(&sql).map_err(|error| error.to_string())?;
    let rows = statement.query_map(params_from_iter(bindings), local_memory_row).map_err(|error| error.to_string())?;
    let mut items = rows.collect::<rusqlite::Result<Vec<_>>>().map_err(|error| error.to_string())?;
    let next_cursor = if items.len() > limit as usize {
        items.pop();
        items.last().map(|item| MemoryPageCursor {
            user_defined: item.user_defined,
            updated_at: item.last_update_at.clone(),
            id: item.id.clone(),
            revision: revision.to_string(),
        })
    } else {
        None
    };
    Ok(MemoryPage { items, next_cursor })
}

/// The renderer passes the serialized cursor back verbatim. Revisions never go
/// through a JavaScript number, and a cursor belongs to exactly one selection.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryBrowseCursor {
    domain_id: String,
    #[serde(default)]
    memory_type: Option<String>,
    links_revision: String,
    position: MemoryPageCursor,
}

#[derive(Serialize)]
pub struct MemoryBrowsePage {
    pub items: Vec<LocalMemory>,
    pub next_cursor: Option<MemoryBrowseCursor>,
    pub links: HashMap<String, Vec<String>>,
}

fn browse_domain(domain_id: &str) -> Option<&str> {
    (domain_id != "all").then_some(domain_id)
}

#[tauri::command]
pub async fn local_memory_browse_page(
    state: tauri::State<'_, TelemetryStore>,
    domain_id: String,
    memory_type: Option<String>,
    cursor: Option<MemoryBrowseCursor>,
    limit: Option<u32>,
) -> Result<MemoryBrowsePage, String> {
    let store = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        store.with_read_connection(|conn| {
            local_memory_browse_page_on_filtered(conn, &domain_id, memory_type.as_deref(), cursor.as_ref(), limit)
        })
    })
    .await
    .map_err(|error| error.to_string())?
}

#[cfg(test)]
fn local_memory_browse_page_on(
    conn: &Connection,
    domain_id: &str,
    cursor: Option<&MemoryBrowseCursor>,
    limit: Option<u32>,
) -> Result<MemoryBrowsePage, String> {
    local_memory_browse_page_on_filtered(conn, domain_id, None, cursor, limit)
}

fn local_memory_browse_page_on_filtered(
    conn: &Connection,
    domain_id: &str,
    memory_type: Option<&str>,
    cursor: Option<&MemoryBrowseCursor>,
    limit: Option<u32>,
) -> Result<MemoryBrowsePage, String> {
    let normalized_type = normalize_browse_memory_type(memory_type)?;
    if cursor.is_some_and(|cursor| cursor.domain_id != domain_id) {
        return Err(format!("{MEMORY_INVENTORY_CHANGED_PREFIX} domain changed; restart from the first page"));
    }
    if cursor.is_some_and(|cursor| cursor.memory_type.as_deref() != normalized_type) {
        return Err(format!("{MEMORY_INVENTORY_CHANGED_PREFIX} memory_type changed; restart from the first page"));
    }
    let expected_links = cursor.map(|cursor| parse_cursor_revision(&cursor.links_revision)).transpose()?;
    let transaction = conn.unchecked_transaction().map_err(|error| error.to_string())?;
    let links_revision = data_revision(&transaction, "memory_domain_links")?;
    if expected_links.is_some_and(|expected| expected != links_revision) {
        return Err(format!("{MEMORY_INVENTORY_CHANGED_PREFIX} domain links changed; restart from the first page"));
    }
    let position = cursor.map(|cursor| &cursor.position);
    let page = inventory_page(&transaction, browse_domain(domain_id), normalized_type, position, limit)?;
    let links = page_domain_links(&transaction, &page.items)?;
    transaction.commit().map_err(|error| error.to_string())?;
    let next_cursor = page.next_cursor.map(|position| MemoryBrowseCursor {
        domain_id: domain_id.to_owned(),
        memory_type: normalized_type.map(str::to_owned),
        links_revision: links_revision.to_string(),
        position,
    });
    Ok(MemoryBrowsePage { items: page.items, next_cursor, links })
}

fn page_domain_links(conn: &Connection, items: &[LocalMemory]) -> Result<HashMap<String, Vec<String>>, String> {
    let mut links = HashMap::<String, Vec<String>>::new();
    if items.is_empty() {
        return Ok(links);
    }
    let placeholders = vec!["?"; items.len()].join(",");
    let mut statement = conn.prepare(&format!(
        "SELECT md.memory_id, md.domain_id FROM local_memory_domains md
           JOIN memory_domains d ON d.id = md.domain_id
          WHERE md.memory_id IN ({placeholders})
          GROUP BY md.memory_id, md.domain_id
          ORDER BY md.memory_id, MAX(md.weight) DESC, md.domain_id"
    )).map_err(|error| error.to_string())?;
    let ids = items.iter().map(|item| item.id.as_str());
    let rows = statement.query_map(params_from_iter(ids), |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))
        .map_err(|error| error.to_string())?;
    for row in rows {
        let (memory_id, domain_id) = row.map_err(|error| error.to_string())?;
        links.entry(memory_id).or_default().push(domain_id);
    }
    Ok(links)
}

#[tauri::command]
pub async fn local_memory_browse_stats(
    state: tauri::State<'_, TelemetryStore>,
    domain_id: String,
    memory_type: Option<String>,
) -> Result<LocalMemoryStats, String> {
    let store = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        store.with_read_connection(|conn| {
            memory_stats_on_filtered(conn, browse_domain(&domain_id), memory_type.as_deref())
        })
    })
    .await
    .map_err(|error| error.to_string())?
}

pub(super) fn memory_stats_on(conn: &Connection, domain: Option<&str>) -> Result<LocalMemoryStats, String> {
    memory_stats_on_filtered(conn, domain, None)
}

pub(super) fn memory_stats_on_filtered(
    conn: &Connection,
    domain: Option<&str>,
    memory_type: Option<&str>,
) -> Result<LocalMemoryStats, String> {
    let normalized_type = normalize_browse_memory_type(memory_type)?;
    // The old global SQL folded durability to lowercase. The domain view in
    // MemoryCenter compared durability literally after filtering its inventory.
    let durability = if domain.is_some() { "m.durability" } else { "lower(m.durability)" };
    let mut clauses: Vec<&str> = Vec::with_capacity(2);
    if domain.is_some() {
        clauses.push(DOMAIN_FILTER);
    }
    if let Some(canonical_type) = normalized_type {
        clauses.push(browse_memory_type_sql(canonical_type));
    }
    let filter = if clauses.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", clauses.join(" AND "))
    };
    let sql = format!(
        "SELECT COUNT(*), COUNT(*) FILTER (WHERE lower(m.memory_type) IN ('preference', 'profile', 'constraint')),
                COUNT(*) FILTER (WHERE {durability} = 'session'),
                COUNT(*) FILTER (WHERE {durability} = 'short_term'),
                COUNT(*) FILTER (WHERE {durability} = 'long_term')
           FROM local_memory_items m {filter}"
    );
    conn.query_row(&sql, params_from_iter(domain), |row| {
        let total: i64 = row.get(0)?;
        let preferences: i64 = row.get(1)?;
        Ok(LocalMemoryStats {
            total, facts: total - preferences, preferences,
            session_only: row.get(2)?, short_term: row.get(3)?, long_term: row.get(4)?,
        })
    }).map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn local_memory_user_items(state: tauri::State<'_, TelemetryStore>) -> Result<Vec<LocalMemory>, String> {
    let store = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || store.with_read_connection(|conn| local_memory_user_items_on(conn)))
        .await.map_err(|error| error.to_string())?
}

fn local_memory_user_items_on(conn: &Connection) -> Result<Vec<LocalMemory>, String> {
    let sql = format!("SELECT {MEMORY_COLUMNS} FROM local_memory_items m WHERE m.user_defined = 1 ORDER BY {MEMORY_ORDER}");
    let mut statement = conn.prepare(&sql).map_err(|error| error.to_string())?;
    let rows = statement.query_map([], local_memory_row).map_err(|error| error.to_string())?;
    rows.collect::<rusqlite::Result<Vec<_>>>().map_err(|error| error.to_string())
}

/// Merge local importance and peer user state using bounded IN queries. Missing
/// local records remain absent; replay the input to preserve order and duplicates.
pub(super) fn importance_records_on(
    conn: &Connection,
    ids: &[String],
) -> Result<Vec<MemoryImportance>, String> {
    let mut seen = HashSet::new();
    let unique_ids: Vec<&String> = ids.iter().filter(|id| seen.insert(id.as_str())).collect();
    let mut records = HashMap::new();
    for batch in unique_ids.chunks(IMPORTANCE_BATCH_LIMIT) {
        let placeholders = vec!["?"; batch.len()].join(",");
        let mut statement = conn.prepare(&format!(
            "SELECT memory_id, score, supporting_sessions, supporting_agents, duplicate_count,
                    recall_count, pinned, updated_at, pinned_updated_at
               FROM memory_importance WHERE memory_id IN ({placeholders})",
        )).map_err(|error| error.to_string())?;
        let rows = statement.query_map(params_from_iter(batch.iter().map(|id| id.as_str())), |row| {
            Ok(MemoryImportance {
                memory_id: row.get(0)?,
                score: row.get(1)?,
                supporting_sessions: row.get(2)?,
                supporting_agents: row.get(3)?,
                duplicate_count: row.get(4)?,
                recall_count: row.get(5)?,
                pinned: row.get::<_, i64>(6)? != 0,
                updated_at: row.get(7)?,
                pinned_updated_at: row.get(8)?,
            })
        }).map_err(|error| error.to_string())?;
        // The previous per-id query omitted local rows it could not decode.
        for record in rows.filter_map(Result::ok) {
            records.insert(record.memory_id.clone(), record);
        }
        let peer_ids: Vec<&String> = batch.iter().copied().filter(|id| records.contains_key(*id)).collect();
        if peer_ids.is_empty() {
            continue;
        }
        let placeholders = vec!["?"; peer_ids.len()].join(",");
        let mut statement = conn.prepare(&format!(
            "SELECT memory_id, pinned, pinned_updated_at, recall_count, recall_updated_at
               FROM memory_user_state_peer WHERE memory_id IN ({placeholders})
              ORDER BY memory_id, rowid",
        )).map_err(|error| error.to_string())?;
        let rows = statement.query_map(params_from_iter(peer_ids.iter().map(|id| id.as_str())), |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)? != 0,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, Option<String>>(4)?,
            ))
        }).map_err(|error| error.to_string())?;
        for row in rows {
            let (memory_id, peer_pinned, peer_pinned_at, peer_recall, _) = row.map_err(|error| error.to_string())?;
            if let Some(record) = records.get_mut(&memory_id) {
                record.recall_count += peer_recall;
                if let Some(peer_at) = peer_pinned_at.as_deref() {
                    let local_newer = record.pinned_updated_at.as_deref()
                        .is_some_and(|local_at| local_at >= peer_at);
                    if !local_newer {
                        record.pinned = peer_pinned;
                        record.pinned_updated_at = peer_pinned_at;
                    }
                }
            }
        }
    }
    Ok(ids.iter().filter_map(|id| records.get(id).cloned()).collect())
}

#[cfg(test)]
#[path = "memory_queries_tests.rs"]
mod tests;
