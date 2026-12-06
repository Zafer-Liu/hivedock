//! Sharded, verifiable external archival for cold historical telemetry payloads.
//!
//! Design contract (see docs/34-history-detail-archival-proposal.md):
//! - Phase 1 externalizes only historical `agent_events.payload_json` (strictly
//!   `event_type = 'PostToolUse'`) and historical `mcp_access_logs.detail`.
//! - Never deletes `agent_events` rows or alters projection/usage/memory counts.
//! - Archive is opt-in and never runs automatically on upgrade or startup.
//! - Writes independent Zstd frames to a temp file, fsyncs, verifies SHA-256,
//!   atomically renames into `<archive_root>/<YYYY-MM>/`, and only then commits
//!   references + hot-field replacement inside a short `BEGIN IMMEDIATE`
//!   transaction with optimistic content-hash verification.
//! - Missing/corrupt archive shards always return an explicit error on read.

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use super::TelemetryStore;

pub(crate) const ARCHIVE_DIR_NAME: &str = "history-archive";
const ARCHIVE_FORMAT_VERSION: u32 = 1;
const ARCHIVE_COMPRESSION: &str = "zstd";
const DEFAULT_RETENTION_DAYS: u32 = 30;
const DEFAULT_BATCH_ROWS: u32 = 2000;
const MAX_SHARD_ROWS: usize = 500;
const MAX_SHARD_RAW_BYTES: usize = 16 * 1024 * 1024;
const ACTIVE_SESSION_WINDOW_HOURS: i64 = 1;
const ZSTD_LEVEL: i32 = 3;
/// PostToolUse payloads at or below this threshold (including rows already
/// compacted at Hook ingest) are smaller than the archive ref + placeholder
/// overhead, so archiving them would save zero or negative space.
const MIN_ARCHIVE_PAYLOAD_BYTES: i64 = 512;

static MAINTENANCE_BUSY: AtomicBool = AtomicBool::new(false);

struct MaintenanceGuard;

impl MaintenanceGuard {
    fn try_acquire() -> Result<Self, String> {
        MAINTENANCE_BUSY
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| Self)
            .map_err(|_| "已有存储归档或压缩维护任务正在运行，请稍后再试".to_string())
    }
}

impl Drop for MaintenanceGuard {
    fn drop(&mut self) {
        MAINTENANCE_BUSY.store(false, Ordering::Release);
    }
}

/// Called inside the atomic v10 -> v11 schema migration transaction.
/// Creates only the archive manifest/reference tables; never modifies existing data.
pub(super) fn initialize(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS history_archive_shards (
             shard_id TEXT PRIMARY KEY,
             format_version INTEGER NOT NULL DEFAULT 1,
             compression TEXT NOT NULL DEFAULT 'zstd',
             relative_path TEXT NOT NULL UNIQUE,
             sha256 TEXT NOT NULL,
             record_count INTEGER NOT NULL,
             raw_bytes INTEGER NOT NULL,
             compressed_bytes INTEGER NOT NULL,
             batch_id TEXT NOT NULL,
             created_at TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS history_archive_refs (
             table_name TEXT NOT NULL CHECK(table_name IN ('agent_events', 'mcp_access_logs')),
             record_key TEXT NOT NULL,
             column_name TEXT NOT NULL CHECK(column_name IN ('payload_json', 'detail')),
             shard_id TEXT NOT NULL REFERENCES history_archive_shards(shard_id),
             byte_offset INTEGER NOT NULL,
             frame_bytes INTEGER NOT NULL,
             raw_bytes INTEGER NOT NULL,
             content_sha256 TEXT NOT NULL,
             archived_at TEXT NOT NULL,
             PRIMARY KEY(table_name, record_key, column_name)
         );
         CREATE INDEX IF NOT EXISTS idx_history_archive_refs_shard
             ON history_archive_refs(shard_id);",
    )
    .map_err(|error| error.to_string())
}

#[derive(Serialize, Deserialize)]
struct ShardRecordEnvelope {
    v: u32,
    table: String,
    key: String,
    column: String,
    raw_bytes: usize,
    sha256: String,
    content: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct ArchiveExclusionSummary {
    pub too_recent: u64,
    pub active_session: u64,
    pub pending_extraction: u64,
    pub missing_usage: u64,
    pub non_post_tool_use: u64,
    pub already_archived: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct StorageMetrics {
    pub main_db_bytes: u64,
    pub wal_bytes: u64,
    pub page_size: u64,
    pub page_count: u64,
    pub freelist_count: u64,
    pub reclaimable_bytes: u64,
    pub archive_shard_count: u64,
    pub archive_disk_bytes: u64,
    pub archive_raw_bytes: u64,
    pub archived_event_rows: u64,
    pub archived_mcp_log_rows: u64,
    pub disk_available_bytes: Option<u64>,
    pub compact_disk_budget_ok: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct HistoryArchivePreview {
    pub retention_days: u32,
    pub cutoff_utc: String,
    pub eligible_event_rows: u64,
    pub eligible_event_bytes: u64,
    pub eligible_mcp_log_rows: u64,
    pub eligible_mcp_log_bytes: u64,
    pub event_exclusions: ArchiveExclusionSummary,
    pub mcp_log_too_recent: u64,
    pub mcp_log_already_archived: u64,
    pub storage: StorageMetrics,
}

#[derive(Clone, Debug, Serialize)]
pub struct HistoryArchiveRunReport {
    pub batch_id: String,
    pub archived_events: u64,
    pub archived_mcp_logs: u64,
    pub skipped_concurrent: u64,
    pub shards_written: u64,
    pub raw_bytes_archived: u64,
    pub compressed_bytes_written: u64,
    pub has_more: bool,
    pub elapsed_ms: u64,
    pub storage: StorageMetrics,
}

#[derive(Clone, Debug, Serialize)]
pub struct HistoryArchiveRestoreReport {
    pub restored_events: u64,
    pub restored_mcp_logs: u64,
    pub restored_bytes: u64,
    pub has_more: bool,
    pub elapsed_ms: u64,
    pub storage: StorageMetrics,
}

#[derive(Clone, Debug, Serialize)]
pub struct HistoryArchiveVerifyReport {
    pub verified_shards: u64,
    pub verified_refs: u64,
    pub issues: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct HistoryArchiveOrphanReport {
    pub removed_shard_rows: u64,
    pub removed_files: u64,
    pub reclaimed_bytes: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct DatabaseCompactReport {
    pub before_main_bytes: u64,
    pub after_main_bytes: u64,
    pub before_wal_bytes: u64,
    pub after_wal_bytes: u64,
    pub before_freelist_count: u64,
    pub after_freelist_count: u64,
    pub reclaimed_bytes: i64,
    pub elapsed_ms: u64,
}

/// Resolve the database file path for `main` if backed by disk (None for in-memory DBs).
pub(crate) fn main_database_path(conn: &Connection) -> Result<Option<PathBuf>, String> {
    let mut stmt = conn
        .prepare("PRAGMA database_list")
        .map_err(|error| error.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            Ok((row.get::<_, String>(1)?, row.get::<_, String>(2)?))
        })
        .map_err(|error| error.to_string())?;
    for row in rows {
        let (name, file) = row.map_err(|error| error.to_string())?;
        if name == "main" {
            return Ok((!file.is_empty()).then(|| PathBuf::from(file)));
        }
    }
    Ok(None)
}

/// Resolve the archive root alongside the active SQLite database so isolated
/// test databases automatically isolate their archive shards too.
pub(crate) fn archive_root_for_connection(conn: &Connection) -> Result<PathBuf, String> {
    if let Some(db_path) = main_database_path(conn)? {
        if let Some(parent) = db_path.parent() {
            return Ok(parent.join(ARCHIVE_DIR_NAME));
        }
    }
    Ok(crate::app_paths::config_root()?.join(ARCHIVE_DIR_NAME))
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

fn file_sha256_and_len(path: &Path) -> Result<(String, u64), String> {
    let mut file = File::open(path)
        .map_err(|error| format!("打开归档分片失败 {}: {error}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65_536];
    let mut total = 0u64;
    loop {
        let read = file
            .read(&mut buf)
            .map_err(|error| format!("读取归档分片失败 {}: {error}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
        total += read as u64;
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok((hex, total))
}

/// Reject absolute paths or `..` components inside stored `relative_path`.
pub(crate) fn resolve_shard_path(archive_root: &Path, relative_path: &str) -> Result<PathBuf, String> {
    let rel = Path::new(relative_path);
    if rel.is_absolute() || relative_path.is_empty() {
        return Err(format!("非法归档分片路径：{relative_path}"));
    }
    for component in rel.components() {
        match component {
            Component::Normal(_) => {}
            _ => return Err(format!("非法归档分片路径：{relative_path}")),
        }
    }
    Ok(archive_root.join(rel))
}

/// Compact replacement JSON for archived `PostToolUse` rows. Preserves
/// lightweight locator fields so existing hot queries (e.g. transcript path
/// discovery) continue working without reading cold archive shards.
fn archived_post_tool_use_placeholder(original_json: &str, content_sha256: &str) -> String {
    let mut out = Map::new();
    out.insert("__hivedock_archived__".into(), Value::Bool(true));
    out.insert("archive_sha256".into(), Value::String(content_sha256.to_string()));
    if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(original_json) {
        for key in ["hook_event_name", "session_id", "transcript_path", "tool_name"] {
            if let Some(value) = map.get(key).filter(|v| v.is_string()) {
                out.insert(key.into(), value.clone());
            }
        }
    }
    Value::Object(out).to_string()
}

fn month_bucket(occurred_at: &str) -> String {
    let prefix = occurred_at.get(0..7).unwrap_or("");
    if prefix.len() == 7
        && prefix.as_bytes()[4] == b'-'
        && prefix[0..4].bytes().all(|b| b.is_ascii_digit())
        && prefix[5..7].bytes().all(|b| b.is_ascii_digit())
    {
        prefix.to_string()
    } else {
        "undated".to_string()
    }
}

fn available_disk_bytes(path: &Path) -> Option<u64> {
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let disks = sysinfo::Disks::new_with_refreshed_list();
    disks
        .iter()
        .filter(|disk| canonical.starts_with(disk.mount_point()))
        .max_by_key(|disk| disk.mount_point().as_os_str().len())
        .map(|disk| disk.available_space())
}

fn collect_storage_metrics(conn: &Connection, archive_root: &Path) -> Result<StorageMetrics, String> {
    let page_size: u64 = conn
        .pragma_query_value(None, "page_size", |row| row.get::<_, i64>(0))
        .map_err(|e| e.to_string())?
        .max(0) as u64;
    let page_count: u64 = conn
        .pragma_query_value(None, "page_count", |row| row.get::<_, i64>(0))
        .map_err(|e| e.to_string())?
        .max(0) as u64;
    let freelist_count: u64 = conn
        .pragma_query_value(None, "freelist_count", |row| row.get::<_, i64>(0))
        .map_err(|e| e.to_string())?
        .max(0) as u64;

    let (main_db_bytes, wal_bytes, disk_available_bytes) = if let Some(db_path) = main_database_path(conn)? {
        let main_len = fs::metadata(&db_path).map(|m| m.len()).unwrap_or(page_count * page_size);
        let mut wal_os = db_path.as_os_str().to_os_string();
        wal_os.push("-wal");
        let wal_len = fs::metadata(PathBuf::from(wal_os)).map(|m| m.len()).unwrap_or(0);
        let avail = db_path.parent().and_then(available_disk_bytes);
        (main_len, wal_len, avail)
    } else {
        (page_count * page_size, 0, None)
    };

    let (archive_shard_count, archive_disk_bytes, archive_raw_bytes): (i64, i64, i64) = conn
        .query_row(
            "SELECT COUNT(DISTINCT s.shard_id),
                    COALESCE(SUM(s.compressed_bytes), 0),
                    COALESCE(SUM(s.raw_bytes), 0)
               FROM history_archive_shards s
              WHERE EXISTS (SELECT 1 FROM history_archive_refs r WHERE r.shard_id = s.shard_id)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .map_err(|e| e.to_string())?;
    let (archived_event_rows, archived_mcp_log_rows): (i64, i64) = conn
        .query_row(
            "SELECT COUNT(*) FILTER (WHERE table_name = 'agent_events'),
                    COUNT(*) FILTER (WHERE table_name = 'mcp_access_logs')
               FROM history_archive_refs",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(|e| e.to_string())?;

    // Check archive root disk availability as fallback if DB is in-memory.
    let disk_available_bytes = disk_available_bytes.or_else(|| {
        archive_root
            .parent()
            .filter(|p| p.exists())
            .and_then(available_disk_bytes)
    });
    let required_compact = main_db_bytes.saturating_add(wal_bytes).saturating_mul(22) / 10;
    let compact_disk_budget_ok = disk_available_bytes.is_some_and(|avail| avail >= required_compact);

    Ok(StorageMetrics {
        main_db_bytes,
        wal_bytes,
        page_size,
        page_count,
        freelist_count,
        reclaimable_bytes: freelist_count.saturating_mul(page_size),
        archive_shard_count: archive_shard_count.max(0) as u64,
        archive_disk_bytes: archive_disk_bytes.max(0) as u64,
        archive_raw_bytes: archive_raw_bytes.max(0) as u64,
        archived_event_rows: archived_event_rows.max(0) as u64,
        archived_mcp_log_rows: archived_mcp_log_rows.max(0) as u64,
        disk_available_bytes,
        compact_disk_budget_ok,
    })
}

/// Transparently read one archived payload from disk and verify its envelope
/// and SHA-256 digest. Returns `Ok(None)` only when no archive reference exists.
/// Missing or corrupt shards ALWAYS return `Err`, never `Ok(None)`.
pub(crate) fn read_archived_content_on(
    conn: &Connection,
    archive_root: &Path,
    table_name: &str,
    record_key: &str,
    column_name: &str,
) -> Result<Option<String>, String> {
    let row: Option<(String, i64, i64, i64, String)> = conn
        .query_row(
            "SELECT s.relative_path, r.byte_offset, r.frame_bytes, r.raw_bytes, r.content_sha256
               FROM history_archive_refs r
               JOIN history_archive_shards s ON s.shard_id = r.shard_id
              WHERE r.table_name = ?1 AND r.record_key = ?2 AND r.column_name = ?3",
            params![table_name, record_key, column_name],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
        )
        .optional()
        .map_err(|error| error.to_string())?;
    let Some((relative_path, byte_offset, frame_bytes, raw_bytes, expected_sha)) = row else {
        return Ok(None);
    };
    if byte_offset < 0 || frame_bytes <= 0 || raw_bytes < 0 {
        return Err(format!("归档引用元数据无效（{relative_path}）"));
    }
    let shard_path = resolve_shard_path(archive_root, &relative_path)?;
    let mut file = File::open(&shard_path).map_err(|error| {
        format!(
            "归档分片缺失或无法读取（{relative_path}）：{error}"
        )
    })?;
    file.seek(SeekFrom::Start(byte_offset as u64))
        .map_err(|error| format!("定位归档分片失败（{relative_path}）：{error}"))?;
    let mut compressed = vec![0u8; frame_bytes as usize];
    file.read_exact(&mut compressed)
        .map_err(|error| format!("读取归档分片帧失败（{relative_path}）：{error}"))?;
    let decompressed = zstd::stream::decode_all(&compressed[..])
        .map_err(|error| format!("解压归档分片帧失败（{relative_path}）：{error}"))?;
    let envelope: ShardRecordEnvelope = serde_json::from_slice(&decompressed)
        .map_err(|error| format!("解析归档记录失败（{relative_path}）：{error}"))?;
    if envelope.v != ARCHIVE_FORMAT_VERSION
        || envelope.table != table_name
        || envelope.key != record_key
        || envelope.column != column_name
    {
        return Err(format!("归档记录标识不匹配（{relative_path}）"));
    }
    if envelope.content.len() != raw_bytes as usize || envelope.raw_bytes != raw_bytes as usize {
        return Err(format!("归档记录长度校验失败（{relative_path}）"));
    }
    let actual_sha = sha256_hex(envelope.content.as_bytes());
    if actual_sha != expected_sha || envelope.sha256 != expected_sha {
        return Err(format!("归档记录摘要校验失败（{relative_path}）"));
    }
    Ok(Some(envelope.content))
}

/// Helper used by `mcp_access_logs` and `estimate_usage_from_event_payload`.
/// If `current_value` is archived (a ref row exists), transparently restores it
/// from the shard and errors loudly if the shard is missing or corrupt.
pub(crate) fn resolve_hot_or_archived(
    conn: &Connection,
    table_name: &str,
    record_key: &str,
    column_name: &str,
    hot_value: Option<String>,
) -> Result<Option<String>, String> {
    let has_ref: bool = conn
        .query_row(
            "SELECT EXISTS(
                 SELECT 1 FROM history_archive_refs
                  WHERE table_name = ?1 AND record_key = ?2 AND column_name = ?3
             )",
            params![table_name, record_key, column_name],
            |row| row.get(0),
        )
        .map_err(|error| error.to_string())?;
    if !has_ref {
        return Ok(hot_value);
    }
    let archive_root = archive_root_for_connection(conn)?;
    read_archived_content_on(conn, &archive_root, table_name, record_key, column_name)
}

#[derive(Clone)]
struct ArchiveCandidate {
    table_name: &'static str,
    record_key: String,
    column_name: &'static str,
    month: String,
    content: String,
    content_sha256: String,
}

struct WrittenShardRecord {
    candidate: ArchiveCandidate,
    byte_offset: u64,
    frame_bytes: u64,
}

struct WrittenShard {
    shard_id: String,
    relative_path: String,
    sha256: String,
    raw_bytes: u64,
    compressed_bytes: u64,
    records: Vec<WrittenShardRecord>,
}

fn write_shard_file(
    archive_root: &Path,
    batch_id: &str,
    month: &str,
    part: usize,
    candidates: Vec<ArchiveCandidate>,
) -> Result<WrittenShard, String> {
    let tmp_dir = archive_root.join(".tmp");
    let month_dir = archive_root.join(month);
    fs::create_dir_all(&tmp_dir)
        .map_err(|error| format!("创建归档临时目录失败 {}: {error}", tmp_dir.display()))?;
    fs::create_dir_all(&month_dir)
        .map_err(|error| format!("创建归档月份目录失败 {}: {error}", month_dir.display()))?;

    let shard_id = format!("{month}-{}-{part:03}", &batch_id[..8.min(batch_id.len())]);
    let relative_path = format!("{month}/{shard_id}.jsonl.zst");
    let tmp_path = tmp_dir.join(format!("{shard_id}-{}.tmp", uuid::Uuid::new_v4()));
    let final_path = month_dir.join(format!("{shard_id}.jsonl.zst"));

    let write_result = (|| -> Result<WrittenShard, String> {
        let mut file = File::create(&tmp_path)
            .map_err(|error| format!("创建归档临时文件失败 {}: {error}", tmp_path.display()))?;
        let mut offset = 0u64;
        let mut total_raw = 0u64;
        let mut hasher = Sha256::new();
        let mut written_records = Vec::with_capacity(candidates.len());

        for candidate in candidates {
            let raw_bytes = candidate.content.len();
            let envelope = ShardRecordEnvelope {
                v: ARCHIVE_FORMAT_VERSION,
                table: candidate.table_name.to_string(),
                key: candidate.record_key.clone(),
                column: candidate.column_name.to_string(),
                raw_bytes,
                sha256: candidate.content_sha256.clone(),
                content: candidate.content.clone(),
            };
            let mut line = serde_json::to_vec(&envelope).map_err(|error| error.to_string())?;
            line.push(b'\n');
            let frame = zstd::stream::encode_all(&line[..], ZSTD_LEVEL)
                .map_err(|error| format!("Zstd 压缩归档帧失败：{error}"))?;
            file.write_all(&frame)
                .map_err(|error| format!("写入归档分片失败：{error}"))?;
            hasher.update(&frame);
            let frame_len = frame.len() as u64;
            written_records.push(WrittenShardRecord {
                candidate,
                byte_offset: offset,
                frame_bytes: frame_len,
            });
            offset += frame_len;
            total_raw += raw_bytes as u64;
        }
        file.sync_all()
            .map_err(|error| format!("刷新归档分片到磁盘失败：{error}"))?;
        drop(file);

        // Verify the staged shard before atomic rename.
        let (disk_sha, disk_len) = file_sha256_and_len(&tmp_path)?;
        let digest = hasher.finalize();
        let mut expected_sha = String::with_capacity(digest.len() * 2);
        for byte in digest {
            use std::fmt::Write;
            let _ = write!(&mut expected_sha, "{byte:02x}");
        }
        if disk_sha != expected_sha || disk_len != offset {
            return Err("归档临时分片写入校验不一致，已中止提交".into());
        }

        // Atomic rename on the same volume.
        fs::rename(&tmp_path, &final_path).map_err(|error| {
            format!(
                "原子重命名归档分片失败 {} -> {}: {error}",
                tmp_path.display(),
                final_path.display()
            )
        })?;

        Ok(WrittenShard {
            shard_id,
            relative_path,
            sha256: expected_sha,
            raw_bytes: total_raw,
            compressed_bytes: offset,
            records: written_records,
        })
    })();

    if write_result.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_result
}

/// Preloaded session/reference sets shared by `preview_on` and
/// `collect_archive_candidates`. Eliminates O(M^2) correlated subqueries on
/// large sessions (`unfinished_sessions` would otherwise re-scan every row of a
/// session for every PostToolUse row in that session).
struct EligibilitySets {
    usage_sessions: HashSet<(String, String)>,
    active_sessions: HashSet<(String, String)>,
    unfinished_sessions: HashSet<(String, String)>,
    archived_event_keys: HashSet<String>,
    archived_mcp_keys: HashSet<String>,
}

impl EligibilitySets {
    fn load(conn: &Connection, active_cutoff: &str) -> Result<Self, String> {
        let mut usage_sessions: HashSet<(String, String)> = HashSet::new();
        {
            let mut stmt = conn
                .prepare("SELECT source, session_id FROM session_token_usage")
                .map_err(|e| e.to_string())?;
            for row in stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .map_err(|e| e.to_string())?
            {
                usage_sessions.insert(row.map_err(|e| e.to_string())?);
            }
        }
        {
            let mut stmt = conn
                .prepare("SELECT DISTINCT source, session_id FROM usage_records")
                .map_err(|e| e.to_string())?;
            for row in stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .map_err(|e| e.to_string())?
            {
                usage_sessions.insert(row.map_err(|e| e.to_string())?);
            }
        }

        let mut active_sessions: HashSet<(String, String)> = HashSet::new();
        {
            let mut stmt = conn
                .prepare("SELECT DISTINCT source, session_id FROM agent_events WHERE occurred_at >= ?1")
                .map_err(|e| e.to_string())?;
            for row in stmt
                .query_map([active_cutoff], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })
                .map_err(|e| e.to_string())?
            {
                active_sessions.insert(row.map_err(|e| e.to_string())?);
            }
        }

        let mut unfinished_sessions: HashSet<(String, String)> = HashSet::new();
        {
            let mut stmt = conn
                .prepare(
                    "SELECT DISTINCT source, session_id FROM agent_events
                      WHERE l1_state IN ('pending', 'retrying', 'failed')",
                )
                .map_err(|e| e.to_string())?;
            for row in stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .map_err(|e| e.to_string())?
            {
                unfinished_sessions.insert(row.map_err(|e| e.to_string())?);
            }
        }

        let mut archived_event_keys: HashSet<String> = HashSet::new();
        let mut archived_mcp_keys: HashSet<String> = HashSet::new();
        {
            let mut stmt = conn
                .prepare("SELECT table_name, record_key FROM history_archive_refs")
                .map_err(|e| e.to_string())?;
            for row in stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .map_err(|e| e.to_string())?
            {
                let (table_name, record_key) = row.map_err(|e| e.to_string())?;
                if table_name == "agent_events" {
                    archived_event_keys.insert(record_key);
                } else if table_name == "mcp_access_logs" {
                    archived_mcp_keys.insert(record_key);
                }
            }
        }

        Ok(Self {
            usage_sessions,
            active_sessions,
            unfinished_sessions,
            archived_event_keys,
            archived_mcp_keys,
        })
    }
}

/// Single-pass preview using SQLite O(1) `octet_length()` (reads record headers
/// without paging in multi-GB overflow chains) and preloaded session sets.
pub(crate) fn preview_on(
    conn: &Connection,
    archive_root: &Path,
    retention_days: u32,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<HistoryArchivePreview, String> {
    let retention_days = retention_days.clamp(1, 3650);
    let cutoff = (now - chrono::Duration::days(i64::from(retention_days)))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let active_cutoff = (now - chrono::Duration::hours(ACTIVE_SESSION_WINDOW_HOURS))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

    let sets = EligibilitySets::load(conn, &active_cutoff)?;

    let mut eligible_event_rows = 0u64;
    let mut eligible_event_bytes = 0u64;
    let mut non_post_tool_use = 0u64;
    let already_archived = sets.archived_event_keys.len() as u64;
    let mut too_recent = 0u64;
    let mut active_session = 0u64;
    let mut pending_extraction = 0u64;
    let mut missing_usage = 0u64;

    {
        let mut stmt = conn
            .prepare(
                "SELECT event_key, source, session_id, event_type, occurred_at,
                        conversation_state, l1_state, COALESCE(octet_length(payload_json), 0)
                   FROM agent_events",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, i64>(7)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        for row in rows {
            let (event_key, source, session_id, event_type, occurred_at, conv_state, l1_state, payload_bytes) =
                row.map_err(|e| e.to_string())?;
            if event_type != "PostToolUse" {
                non_post_tool_use += 1;
                continue;
            }
            if sets.archived_event_keys.contains(&event_key) {
                continue;
            }
            if payload_bytes <= MIN_ARCHIVE_PAYLOAD_BYTES {
                continue;
            }
            if occurred_at.as_str() >= cutoff.as_str() {
                too_recent += 1;
                continue;
            }
            let session_key = (source, session_id);
            let is_active = sets.active_sessions.contains(&session_key);
            let is_pending = matches!(l1_state.as_str(), "pending" | "retrying" | "failed")
                || sets.unfinished_sessions.contains(&session_key);
            let has_usage = sets.usage_sessions.contains(&session_key);
            if is_active {
                active_session += 1;
            }
            if is_pending {
                pending_extraction += 1;
            }
            if !has_usage {
                missing_usage += 1;
            }
            if conv_state != "purged" && !is_active && !is_pending && has_usage {
                eligible_event_rows += 1;
                eligible_event_bytes += payload_bytes.max(0) as u64;
            }
        }
    }

    let mut eligible_mcp_log_rows = 0u64;
    let mut eligible_mcp_log_bytes = 0u64;
    let mut mcp_log_too_recent = 0u64;
    let mcp_log_already_archived = sets.archived_mcp_keys.len() as u64;
    {
        let mut stmt = conn
            .prepare(
                "SELECT CAST(id AS TEXT), occurred_at, COALESCE(octet_length(detail), 0)
                   FROM mcp_access_logs
                  WHERE detail IS NOT NULL",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        for row in rows {
            let (id_key, occurred_at, detail_bytes) = row.map_err(|e| e.to_string())?;
            if detail_bytes <= 0 || sets.archived_mcp_keys.contains(&id_key) {
                continue;
            }
            if occurred_at.as_str() >= cutoff.as_str() {
                mcp_log_too_recent += 1;
            } else {
                eligible_mcp_log_rows += 1;
                eligible_mcp_log_bytes += detail_bytes as u64;
            }
        }
    }

    let storage = collect_storage_metrics(conn, archive_root)?;
    Ok(HistoryArchivePreview {
        retention_days,
        cutoff_utc: cutoff,
        eligible_event_rows,
        eligible_event_bytes,
        eligible_mcp_log_rows,
        eligible_mcp_log_bytes,
        event_exclusions: ArchiveExclusionSummary {
            too_recent,
            active_session,
            pending_extraction,
            missing_usage,
            non_post_tool_use,
            already_archived,
        },
        mcp_log_too_recent,
        mcp_log_already_archived,
        storage,
    })
}

fn collect_archive_candidates(
    conn: &Connection,
    cutoff: &str,
    active_cutoff: &str,
    max_rows: usize,
) -> Result<(Vec<ArchiveCandidate>, bool), String> {
    let sets = EligibilitySets::load(conn, active_cutoff)?;
    let mut selected_events: Vec<(i64, String, String)> = Vec::new();
    let mut has_more = false;

    // Walk `idx_agent_events_occurred` in chronological order without touching
    // `payload_json` overflow pages; fetch full payloads by PK only for the
    // selected `max_rows` candidates.
    {
        let mut stmt = conn
            .prepare(
                "SELECT id, event_key, source, session_id, event_type, occurred_at,
                        conversation_state, l1_state, COALESCE(octet_length(payload_json), 0)
                   FROM agent_events
                  WHERE occurred_at < ?1
                  ORDER BY occurred_at ASC, id ASC",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([cutoff], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, i64>(8)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        for row in rows {
            let (id, event_key, source, session_id, event_type, occurred_at, conv_state, l1_state, payload_bytes) =
                row.map_err(|e| e.to_string())?;
            if event_type != "PostToolUse"
                || conv_state == "purged"
                || payload_bytes <= MIN_ARCHIVE_PAYLOAD_BYTES
                || matches!(l1_state.as_str(), "pending" | "retrying" | "failed")
                || sets.archived_event_keys.contains(&event_key)
            {
                continue;
            }
            let session_key = (source, session_id);
            if sets.active_sessions.contains(&session_key)
                || sets.unfinished_sessions.contains(&session_key)
                || !sets.usage_sessions.contains(&session_key)
            {
                continue;
            }
            if selected_events.len() >= max_rows {
                has_more = true;
                break;
            }
            selected_events.push((id, event_key, occurred_at));
        }
    }

    let mut candidates = Vec::with_capacity(selected_events.len());
    if !selected_events.is_empty() {
        let mut fetch_stmt = conn
            .prepare("SELECT payload_json FROM agent_events WHERE id = ?1")
            .map_err(|e| e.to_string())?;
        for (id, event_key, occurred_at) in selected_events {
            let payload_json: String = fetch_stmt
                .query_row([id], |row| row.get(0))
                .map_err(|e| e.to_string())?;
            let content_sha256 = sha256_hex(payload_json.as_bytes());
            candidates.push(ArchiveCandidate {
                table_name: "agent_events",
                record_key: event_key,
                column_name: "payload_json",
                month: month_bucket(&occurred_at),
                content: payload_json,
                content_sha256,
            });
        }
    }

    let remaining = max_rows.saturating_sub(candidates.len());
    let mut selected_mcp: Vec<(i64, String)> = Vec::new();
    {
        let mut stmt = conn
            .prepare(
                "SELECT id, occurred_at, COALESCE(octet_length(detail), 0)
                   FROM mcp_access_logs
                  WHERE occurred_at < ?1 AND detail IS NOT NULL
                  ORDER BY occurred_at ASC, id ASC",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([cutoff], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        for row in rows {
            let (id, occurred_at, detail_bytes) = row.map_err(|e| e.to_string())?;
            if detail_bytes <= 0 || sets.archived_mcp_keys.contains(&id.to_string()) {
                continue;
            }
            if selected_mcp.len() >= remaining {
                has_more = true;
                break;
            }
            selected_mcp.push((id, occurred_at));
        }
    }

    if !selected_mcp.is_empty() {
        let mut fetch_stmt = conn
            .prepare("SELECT detail FROM mcp_access_logs WHERE id = ?1")
            .map_err(|e| e.to_string())?;
        for (id, occurred_at) in selected_mcp {
            let Some(detail): Option<String> = fetch_stmt
                .query_row([id], |row| row.get(0))
                .map_err(|e| e.to_string())?
            else {
                continue;
            };
            let content_sha256 = sha256_hex(detail.as_bytes());
            candidates.push(ArchiveCandidate {
                table_name: "mcp_access_logs",
                record_key: id.to_string(),
                column_name: "detail",
                month: month_bucket(&occurred_at),
                content: detail,
                content_sha256,
            });
        }
    }

    Ok((candidates, has_more))
}

fn partition_candidates(candidates: Vec<ArchiveCandidate>) -> Vec<(String, usize, Vec<ArchiveCandidate>)> {
    let mut by_month: BTreeMap<String, Vec<ArchiveCandidate>> = BTreeMap::new();
    for candidate in candidates {
        by_month.entry(candidate.month.clone()).or_default().push(candidate);
    }
    let mut partitions = Vec::new();
    for (month, month_items) in by_month {
        let mut chunk = Vec::new();
        let mut chunk_bytes = 0usize;
        let mut part = 0usize;
        for item in month_items {
            let item_bytes = item.content.len();
            if !chunk.is_empty()
                && (chunk.len() >= MAX_SHARD_ROWS || chunk_bytes + item_bytes > MAX_SHARD_RAW_BYTES)
            {
                partitions.push((month.clone(), part, std::mem::take(&mut chunk)));
                chunk_bytes = 0;
                part += 1;
            }
            chunk_bytes += item_bytes;
            chunk.push(item);
        }
        if !chunk.is_empty() {
            partitions.push((month, part, chunk));
        }
    }
    partitions
}

struct ShardCommitTotals {
    archived_events: u64,
    archived_mcp_logs: u64,
    skipped_concurrent: u64,
    shards_written: u64,
    raw_bytes_archived: u64,
    compressed_bytes_written: u64,
}

fn commit_written_shard(
    conn: &mut Connection,
    batch_id: &str,
    written: &WrittenShard,
) -> Result<ShardCommitTotals, String> {
    let committed_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    tx.execute(
        "INSERT INTO history_archive_shards
         (shard_id, format_version, compression, relative_path, sha256,
          record_count, raw_bytes, compressed_bytes, batch_id, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            written.shard_id,
            ARCHIVE_FORMAT_VERSION as i64,
            ARCHIVE_COMPRESSION,
            written.relative_path,
            written.sha256,
            written.records.len() as i64,
            written.raw_bytes as i64,
            written.compressed_bytes as i64,
            batch_id,
            committed_at,
        ],
    )
    .map_err(|e| e.to_string())?;

    let mut totals = ShardCommitTotals {
        archived_events: 0,
        archived_mcp_logs: 0,
        skipped_concurrent: 0,
        shards_written: 0,
        raw_bytes_archived: 0,
        compressed_bytes_written: 0,
    };
    let mut committed_in_shard = 0u64;
    for record in &written.records {
        let c = &record.candidate;
        let current: Option<String> = match c.table_name {
            "agent_events" => tx
                .query_row(
                    "SELECT payload_json FROM agent_events WHERE event_key = ?1",
                    [&c.record_key],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|e| e.to_string())?,
            "mcp_access_logs" => tx
                .query_row(
                    "SELECT detail FROM mcp_access_logs WHERE id = CAST(?1 AS INTEGER)",
                    [&c.record_key],
                    |row| row.get::<_, Option<String>>(0),
                )
                .optional()
                .map_err(|e| e.to_string())?
                .flatten(),
            _ => None,
        };
        // Optimistic CAS check: if Hook or another writer changed this row
        // while the shard was being compressed, do NOT overwrite new content.
        let Some(current) = current else {
            totals.skipped_concurrent += 1;
            continue;
        };
        if sha256_hex(current.as_bytes()) != c.content_sha256 {
            totals.skipped_concurrent += 1;
            continue;
        }
        let already: bool = tx
            .query_row(
                "SELECT EXISTS(
                     SELECT 1 FROM history_archive_refs
                      WHERE table_name = ?1 AND record_key = ?2 AND column_name = ?3
                 )",
                params![c.table_name, c.record_key, c.column_name],
                |row| row.get(0),
            )
            .map_err(|e| e.to_string())?;
        if already {
            totals.skipped_concurrent += 1;
            continue;
        }

        tx.execute(
            "INSERT INTO history_archive_refs
             (table_name, record_key, column_name, shard_id, byte_offset,
              frame_bytes, raw_bytes, content_sha256, archived_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                c.table_name,
                c.record_key,
                c.column_name,
                written.shard_id,
                record.byte_offset as i64,
                record.frame_bytes as i64,
                c.content.len() as i64,
                c.content_sha256,
                committed_at,
            ],
        )
        .map_err(|e| e.to_string())?;

        match c.table_name {
            "agent_events" => {
                let placeholder = archived_post_tool_use_placeholder(&c.content, &c.content_sha256);
                tx.execute(
                    "UPDATE agent_events SET payload_json = ?1 WHERE event_key = ?2",
                    params![placeholder, c.record_key],
                )
                .map_err(|e| e.to_string())?;
                totals.archived_events += 1;
            }
            "mcp_access_logs" => {
                tx.execute(
                    "UPDATE mcp_access_logs SET detail = NULL WHERE id = CAST(?1 AS INTEGER)",
                    [&c.record_key],
                )
                .map_err(|e| e.to_string())?;
                totals.archived_mcp_logs += 1;
            }
            _ => {}
        }
        totals.raw_bytes_archived += c.content.len() as u64;
        committed_in_shard += 1;
    }

    if committed_in_shard == 0 {
        tx.rollback().map_err(|e| e.to_string())?;
    } else {
        tx.commit().map_err(|e| e.to_string())?;
        totals.shards_written = 1;
        totals.compressed_bytes_written = written.compressed_bytes;
    }
    Ok(totals)
}

#[cfg(test)]
pub(crate) fn run_archive_on(
    conn: &mut Connection,
    archive_root: &Path,
    retention_days: u32,
    max_rows: u32,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<HistoryArchiveRunReport, String> {
    let started = Instant::now();
    let retention_days = retention_days.clamp(1, 3650);
    let max_rows = max_rows.clamp(1, 10_000) as usize;
    let cutoff = (now - chrono::Duration::days(i64::from(retention_days)))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let active_cutoff = (now - chrono::Duration::hours(ACTIVE_SESSION_WINDOW_HOURS))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let batch_id = uuid::Uuid::new_v4().to_string();

    let (candidates, has_more) = collect_archive_candidates(conn, &cutoff, &active_cutoff, max_rows)?;
    let partitions = partition_candidates(candidates);

    let mut archived_events = 0u64;
    let mut archived_mcp_logs = 0u64;
    let mut skipped_concurrent = 0u64;
    let mut shards_written = 0u64;
    let mut raw_bytes_archived = 0u64;
    let mut compressed_bytes_written = 0u64;

    for (month, part, chunk) in partitions {
        let written = write_shard_file(archive_root, &batch_id, &month, part, chunk)?;
        let totals = commit_written_shard(conn, &batch_id, &written)?;
        archived_events += totals.archived_events;
        archived_mcp_logs += totals.archived_mcp_logs;
        skipped_concurrent += totals.skipped_concurrent;
        shards_written += totals.shards_written;
        raw_bytes_archived += totals.raw_bytes_archived;
        compressed_bytes_written += totals.compressed_bytes_written;
    }

    let storage = collect_storage_metrics(conn, archive_root)?;
    Ok(HistoryArchiveRunReport {
        batch_id,
        archived_events,
        archived_mcp_logs,
        skipped_concurrent,
        shards_written,
        raw_bytes_archived,
        compressed_bytes_written,
        has_more,
        elapsed_ms: started.elapsed().as_millis() as u64,
        storage,
    })
}

/// Lock-yielding store runner: releases the SQLite connection lock while
/// compressing and fsyncing shards so foreground reads/hooks are never blocked.
/// When `yield_when_busy` is true (background scheduler), yields early between
/// shards whenever a foreground reader/writer acquires a connection lock.
pub(super) fn run_archive_on_store_with_options(
    store: &TelemetryStore,
    retention_days: u32,
    max_rows: u32,
    now: chrono::DateTime<chrono::Utc>,
    yield_when_busy: bool,
    inter_shard_pause: std::time::Duration,
) -> Result<(HistoryArchiveRunReport, bool), String> {
    let started = Instant::now();
    let retention_days = retention_days.clamp(1, 3650);
    let max_rows = max_rows.clamp(1, 10_000) as usize;
    let cutoff = (now - chrono::Duration::days(i64::from(retention_days)))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let active_cutoff = (now - chrono::Duration::hours(ACTIVE_SESSION_WINDOW_HOURS))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let batch_id = uuid::Uuid::new_v4().to_string();

    let (archive_root, candidates, mut has_more) = store.with_read_connection(|conn| {
        let root = archive_root_for_connection(conn)?;
        let (candidates, has_more) = collect_archive_candidates(conn, &cutoff, &active_cutoff, max_rows)?;
        Ok((root, candidates, has_more))
    })?;
    let partitions = partition_candidates(candidates);

    let mut archived_events = 0u64;
    let mut archived_mcp_logs = 0u64;
    let mut skipped_concurrent = 0u64;
    let mut shards_written = 0u64;
    let mut raw_bytes_archived = 0u64;
    let mut compressed_bytes_written = 0u64;
    let mut yielded_early = false;

    for (month, part, chunk) in partitions {
        if yield_when_busy && store.is_foreground_busy() {
            has_more = true;
            yielded_early = true;
            break;
        }
        // Disk IO and Zstd compression happen completely outside the SQLite lock.
        let written = write_shard_file(&archive_root, &batch_id, &month, part, chunk)?;
        let totals = {
            let mut conn = store
                .conn
                .lock()
                .map_err(|_| "telemetry store lock poisoned".to_string())?;
            commit_written_shard(&mut conn, &batch_id, &written)?
        };
        archived_events += totals.archived_events;
        archived_mcp_logs += totals.archived_mcp_logs;
        skipped_concurrent += totals.skipped_concurrent;
        shards_written += totals.shards_written;
        raw_bytes_archived += totals.raw_bytes_archived;
        compressed_bytes_written += totals.compressed_bytes_written;
        // Yield briefly between shards so foreground UI/hook writers can proceed.
        std::thread::yield_now();
        if !inter_shard_pause.is_zero() {
            std::thread::sleep(inter_shard_pause);
        }
    }

    let storage = store.with_read_connection(|conn| collect_storage_metrics(conn, &archive_root))?;
    Ok((
        HistoryArchiveRunReport {
            batch_id,
            archived_events,
            archived_mcp_logs,
            skipped_concurrent,
            shards_written,
            raw_bytes_archived,
            compressed_bytes_written,
            has_more,
            elapsed_ms: started.elapsed().as_millis() as u64,
            storage,
        },
        yielded_early,
    ))
}

fn run_archive_on_store(
    store: &TelemetryStore,
    retention_days: u32,
    max_rows: u32,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<HistoryArchiveRunReport, String> {
    let (report, _) = run_archive_on_store_with_options(
        store,
        retention_days,
        max_rows,
        now,
        false,
        std::time::Duration::ZERO,
    )?;
    Ok(report)
}

/// Restore archived records back into SQLite (verifying SHA-256 for every row
/// before committing), then remove their archive refs. Shard files are left
/// intact until orphan reconciliation runs explicitly.
pub(crate) fn restore_archive_on(
    conn: &mut Connection,
    archive_root: &Path,
    max_rows: u32,
) -> Result<HistoryArchiveRestoreReport, String> {
    let started = Instant::now();
    let max_rows = max_rows.clamp(1, 10_000) as usize;
    let mut refs = Vec::new();
    let mut has_more = false;
    {
        let mut stmt = conn
            .prepare(
                "SELECT table_name, record_key, column_name
                   FROM history_archive_refs
                  ORDER BY archived_at DESC, table_name, record_key
                  LIMIT ?1",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([(max_rows + 1) as i64], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        for row in rows {
            let item = row.map_err(|e| e.to_string())?;
            if refs.len() >= max_rows {
                has_more = true;
                break;
            }
            refs.push(item);
        }
    }

    let mut restored_events = 0u64;
    let mut restored_mcp_logs = 0u64;
    let mut restored_bytes = 0u64;

    for chunk in refs.chunks(MAX_SHARD_ROWS) {
        let mut hydrated = Vec::with_capacity(chunk.len());
        for (table, key, column) in chunk {
            let content = read_archived_content_on(conn, archive_root, table, key, column)?
                .ok_or_else(|| format!("归档引用在恢复期间消失：{table}/{key}/{column}"))?;
            hydrated.push((table.as_str(), key.as_str(), column.as_str(), content));
        }

        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        for (table, key, column, content) in hydrated {
            match table {
                "agent_events" => {
                    tx.execute(
                        "UPDATE agent_events SET payload_json = ?1 WHERE event_key = ?2",
                        params![content, key],
                    )
                    .map_err(|e| e.to_string())?;
                    restored_events += 1;
                }
                "mcp_access_logs" => {
                    tx.execute(
                        "UPDATE mcp_access_logs SET detail = ?1 WHERE id = CAST(?2 AS INTEGER)",
                        params![content, key],
                    )
                    .map_err(|e| e.to_string())?;
                    restored_mcp_logs += 1;
                }
                _ => {}
            }
            restored_bytes += content.len() as u64;
            tx.execute(
                "DELETE FROM history_archive_refs
                  WHERE table_name = ?1 AND record_key = ?2 AND column_name = ?3",
                params![table, key, column],
            )
            .map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())?;
    }

    let storage = collect_storage_metrics(conn, archive_root)?;
    Ok(HistoryArchiveRestoreReport {
        restored_events,
        restored_mcp_logs,
        restored_bytes,
        has_more,
        elapsed_ms: started.elapsed().as_millis() as u64,
        storage,
    })
}

/// Verify integrity (existence, size, SHA-256) of every referenced archive shard.
pub(crate) fn verify_shards_on(
    conn: &Connection,
    archive_root: &Path,
) -> Result<HistoryArchiveVerifyReport, String> {
    let table_exists: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='history_archive_shards')",
            [],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())?;
    if !table_exists {
        return Ok(HistoryArchiveVerifyReport {
            verified_shards: 0,
            verified_refs: 0,
            issues: Vec::new(),
        });
    }

    let mut stmt = conn
        .prepare(
            "SELECT s.shard_id, s.relative_path, s.sha256, s.compressed_bytes, COUNT(r.record_key)
               FROM history_archive_shards s
               JOIN history_archive_refs r ON r.shard_id = s.shard_id
              GROUP BY s.shard_id",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, i64>(4)?,
            ))
        })
        .map_err(|e| e.to_string())?;

    let mut verified_shards = 0u64;
    let mut verified_refs = 0u64;
    let mut issues = Vec::new();
    for row in rows {
        let (shard_id, relative_path, expected_sha, expected_bytes, ref_count) =
            row.map_err(|e| e.to_string())?;
        let path = match resolve_shard_path(archive_root, &relative_path) {
            Ok(path) => path,
            Err(error) => {
                issues.push(format!("{shard_id}: {error}"));
                continue;
            }
        };
        match file_sha256_and_len(&path) {
            Ok((actual_sha, actual_len)) => {
                if actual_len as i64 != expected_bytes || actual_sha != expected_sha {
                    issues.push(format!(
                        "{relative_path}: 校验不一致（期望 {expected_bytes}B/{}，实际 {actual_len}B/{}）",
                        &expected_sha[..12.min(expected_sha.len())],
                        &actual_sha[..12.min(actual_sha.len())],
                    ));
                } else {
                    verified_shards += 1;
                    verified_refs += ref_count.max(0) as u64;
                }
            }
            Err(error) => issues.push(format!("{relative_path}: {error}")),
        }
    }

    Ok(HistoryArchiveVerifyReport {
        verified_shards,
        verified_refs,
        issues,
    })
}

/// Remove only shards with ZERO active references in `history_archive_refs`,
/// plus unreferenced files on disk under `archive_root`. Never deletes by age.
pub(crate) fn reconcile_orphans_on(
    conn: &mut Connection,
    archive_root: &Path,
) -> Result<HistoryArchiveOrphanReport, String> {
    let referenced_paths: HashSet<String> = {
        let mut stmt = conn
            .prepare(
                "SELECT DISTINCT s.relative_path
                   FROM history_archive_shards s
                   JOIN history_archive_refs r ON r.shard_id = s.shard_id",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<HashSet<_>, _>>()
            .map_err(|e| e.to_string())?
    };

    let removed_shard_rows = conn
        .execute(
            "DELETE FROM history_archive_shards
              WHERE NOT EXISTS (
                  SELECT 1 FROM history_archive_refs r WHERE r.shard_id = history_archive_shards.shard_id
              )",
            [],
        )
        .map_err(|e| e.to_string())? as u64;

    let mut removed_files = 0u64;
    let mut reclaimed_bytes = 0u64;
    if archive_root.exists() {
        let mut stack = vec![archive_root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let entries = match fs::read_dir(&dir) {
                Ok(entries) => entries,
                Err(_) => continue,
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                let Ok(rel) = path.strip_prefix(archive_root) else { continue };
                let rel_norm = rel.to_string_lossy().replace('\\', "/");
                if !referenced_paths.contains(&rel_norm) {
                    let size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                    if fs::remove_file(&path).is_ok() {
                        removed_files += 1;
                        reclaimed_bytes += size;
                    }
                }
            }
        }
    }

    Ok(HistoryArchiveOrphanReport {
        removed_shard_rows,
        removed_files,
        reclaimed_bytes,
    })
}

/// Explicit standalone database compaction (`wal_checkpoint(TRUNCATE)` + `VACUUM`).
/// Enforces a 2.2x disk free-space budget so VACUUM never exhausts the volume.
pub(crate) fn compact_database_on(
    conn: &Connection,
    archive_root: &Path,
) -> Result<DatabaseCompactReport, String> {
    let started = Instant::now();
    let before = collect_storage_metrics(conn, archive_root)?;
    if let Some(avail) = before.disk_available_bytes {
        let required = before.main_db_bytes.saturating_add(before.wal_bytes).saturating_mul(22) / 10;
        if avail < required {
            return Err(format!(
                "磁盘可用空间不足以安全执行主库收缩：需要约 {} MiB，当前可用 {} MiB",
                required.div_ceil(1024 * 1024),
                avail / (1024 * 1024),
            ));
        }
    }

    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); VACUUM; PRAGMA wal_checkpoint(TRUNCATE);")
        .map_err(|error| format!("主库收缩失败：{error}"))?;
    let after = collect_storage_metrics(conn, archive_root)?;
    let before_total = before.main_db_bytes.saturating_add(before.wal_bytes) as i64;
    let after_total = after.main_db_bytes.saturating_add(after.wal_bytes) as i64;
    Ok(DatabaseCompactReport {
        before_main_bytes: before.main_db_bytes,
        after_main_bytes: after.main_db_bytes,
        before_wal_bytes: before.wal_bytes,
        after_wal_bytes: after.wal_bytes,
        before_freelist_count: before.freelist_count,
        after_freelist_count: after.freelist_count,
        reclaimed_bytes: before_total - after_total,
        elapsed_ms: started.elapsed().as_millis() as u64,
    })
}

// ---------------------------------------------------------------------------
// Tauri IPC commands (explicit opt-in maintenance; never run on startup)
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn telemetry_history_archive_preview(
    state: tauri::State<'_, TelemetryStore>,
    retention_days: Option<u32>,
) -> Result<HistoryArchivePreview, String> {
    let store = state.inner().clone();
    let days = retention_days.unwrap_or(DEFAULT_RETENTION_DAYS);
    tauri::async_runtime::spawn_blocking(move || {
        store.with_read_connection(|conn| {
            let root = archive_root_for_connection(conn)?;
            preview_on(conn, &root, days, chrono::Utc::now())
        })
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn telemetry_history_archive_run(
    state: tauri::State<'_, TelemetryStore>,
    retention_days: Option<u32>,
    max_rows: Option<u32>,
) -> Result<HistoryArchiveRunReport, String> {
    let store = state.inner().clone();
    let days = retention_days.unwrap_or(DEFAULT_RETENTION_DAYS);
    let rows = max_rows.unwrap_or(DEFAULT_BATCH_ROWS);
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = MaintenanceGuard::try_acquire()?;
        run_archive_on_store(&store, days, rows, chrono::Utc::now())
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn telemetry_history_archive_restore(
    state: tauri::State<'_, TelemetryStore>,
    max_rows: Option<u32>,
) -> Result<HistoryArchiveRestoreReport, String> {
    let store = state.inner().clone();
    let rows = max_rows.unwrap_or(DEFAULT_BATCH_ROWS);
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = MaintenanceGuard::try_acquire()?;
        let mut conn = store
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        let root = archive_root_for_connection(&conn)?;
        restore_archive_on(&mut conn, &root, rows)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn telemetry_history_archive_verify(
    state: tauri::State<'_, TelemetryStore>,
) -> Result<HistoryArchiveVerifyReport, String> {
    let store = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        store.with_read_connection(|conn| {
            let root = archive_root_for_connection(conn)?;
            verify_shards_on(conn, &root)
        })
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn telemetry_history_archive_reconcile_orphans(
    state: tauri::State<'_, TelemetryStore>,
) -> Result<HistoryArchiveOrphanReport, String> {
    let store = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = MaintenanceGuard::try_acquire()?;
        let mut conn = store
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        let root = archive_root_for_connection(&conn)?;
        reconcile_orphans_on(&mut conn, &root)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn telemetry_database_compact(
    state: tauri::State<'_, TelemetryStore>,
) -> Result<DatabaseCompactReport, String> {
    let store = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = MaintenanceGuard::try_acquire()?;
        let report = {
            let conn = store
                .conn
                .lock()
                .map_err(|_| "telemetry store lock poisoned".to_string())?;
            let root = archive_root_for_connection(&conn)?;
            compact_database_on(&conn, &root)?
        };
        store.invalidate_read_connections()?;
        Ok(report)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[path = "history_archive_scheduler.rs"]
pub(crate) mod scheduler;

pub use scheduler::start_history_archive_scheduler;

#[cfg(test)]
#[path = "history_archive_tests.rs"]
mod tests;
