//! Configuration export / import for cross-device migration.
//!
//! Exports a ZIP containing telemetry.sqlite3, shared-skills/, and
//! memory-backups/ — everything needed to reproduce the app state on
//! another machine.

use std::fs;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use rusqlite::{backup, Connection};
use serde::Serialize;
use tauri::State;
use zip::ZipArchive;
use zip::ZipWriter;

use crate::telemetry_store::TelemetryStore;

const DB_FILENAME: &str = "telemetry.sqlite3";
const SKILLS_DIR: &str = "shared-skills";
const BACKUPS_DIR: &str = "memory-backups";
const HISTORY_ARCHIVE_DIR: &str = crate::telemetry_store::history_archive::ARCHIVE_DIR_NAME;
const MANIFEST_FILENAME: &str = "manifest.json";
const ARCHIVE_VERSION: u32 = 2;

fn data_dir() -> Result<PathBuf, String> {
    crate::app_paths::data_root()
}

#[derive(Serialize)]
pub struct ExportManifest {
    version: u32,
    created_at: String,
    app_version: String,
    tables: Vec<String>,
    skill_count: usize,
    backup_count: usize,
    pub(crate) archive_shard_count: usize,
}

/// Recursively add a directory to a ZIP archive.
fn add_dir_to_zip<W: Write + std::io::Seek>(
    zip: &mut ZipWriter<W>,
    base: &Path,
    zip_prefix: &str,
) -> Result<usize, String> {
    let mut count = 0usize;
    if !base.exists() {
        return Ok(0);
    }
    let options = zip::write::SimpleFileOptions::default();
    for entry in walkdir(base)? {
        let rel = entry.strip_prefix(base).map_err(|e| e.to_string())?;
        let zip_name = if zip_prefix.is_empty() {
            rel.to_string_lossy().replace('\\', "/")
        } else {
            format!(
                "{}/{}",
                zip_prefix,
                rel.to_string_lossy().replace('\\', "/")
            )
        };
        if entry.is_dir() {
            zip.add_directory(&zip_name, options)
                .map_err(|e| e.to_string())?;
            continue;
        }
        zip.start_file(&zip_name, options)
            .map_err(|e| e.to_string())?;
        let mut f = fs::File::open(&entry).map_err(|e| e.to_string())?;
        let mut buf = Vec::with_capacity(8192);
        f.read_to_end(&mut buf).map_err(|e| e.to_string())?;
        zip.write_all(&buf).map_err(|e| e.to_string())?;
        count += 1;
    }
    Ok(count)
}

/// Simple recursive directory walker that returns all paths (files + dirs).
fn walkdir(root: &Path) -> Result<Vec<PathBuf>, String> {
    let mut result = Vec::new();
    walkdir_inner(root, &mut result)?;
    result.sort();
    Ok(result)
}

fn walkdir_inner(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|e| e.to_string())?;
    for entry in entries.flatten() {
        let path = entry.path();
        out.push(path.clone());
        if path.is_dir() {
            walkdir_inner(&path, out)?;
        }
    }
    Ok(())
}

#[tauri::command]
pub fn config_export(
    dest_path: String,
    store: State<'_, TelemetryStore>,
) -> Result<ExportManifest, String> {
    let dir = data_dir()?;
    export_bundle_from_dir(&dir, Path::new(&dest_path), store.inner())
}

pub(crate) fn export_bundle_from_dir(
    dir: &Path,
    dest_path: &Path,
    store: &TelemetryStore,
) -> Result<ExportManifest, String> {
    let db_path = dir.join(DB_FILENAME);
    let archive_path = dir.join(HISTORY_ARCHIVE_DIR);

    // Flush WAL and verify referenced history archive shards before exporting
    // so backups always contain a consistent, readable database + shard set.
    {
        let conn = store
            .conn
            .lock()
            .map_err(|_| "database lock poisoned".to_string())?;
        let verify = crate::telemetry_store::history_archive::verify_shards_on(&conn, &archive_path)?;
        if !verify.issues.is_empty() {
            return Err(format!(
                "历史归档分片完整性校验失败，已中止导出：{}",
                verify.issues.join("; ")
            ));
        }
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .map_err(|e| e.to_string())?;
    }

    // Create the ZIP at a temp path first, then move to the target.
    let tmp =
        tempfile::NamedTempFile::new().map_err(|e| format!("failed to create temp file: {e}"))?;
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(tmp.path())
        .map_err(|e| e.to_string())?;
    let mut zip = ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default();

    // 1. Database file
    let mut tables = Vec::new();
    if db_path.exists() {
        zip.start_file(DB_FILENAME, options)
            .map_err(|e| e.to_string())?;
        let mut f = fs::File::open(&db_path).map_err(|e| e.to_string())?;
        let mut buf = [0u8; 65536];
        loop {
            let n = f.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            zip.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        }

        // Collect table names for the manifest.
        if let Ok(conn) = Connection::open(&db_path) {
            let mut stmt = conn
                .prepare("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name")
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(|e| e.to_string())?;
            for row in rows.flatten() {
                tables.push(row);
            }
        }
    }

    // 2. Shared skills directory
    let skills_path = dir.join(SKILLS_DIR);
    let skill_count = add_dir_to_zip(&mut zip, &skills_path, SKILLS_DIR)?;

    // 3. Memory backups directory
    let backups_path = dir.join(BACKUPS_DIR);
    let backup_count = add_dir_to_zip(&mut zip, &backups_path, BACKUPS_DIR)?;

    // 4. History archive shards directory (skip .tmp staging directory)
    let archive_shard_count = add_archive_shards_to_zip(&mut zip, &archive_path)?;

    // 5. Manifest
    let manifest = ExportManifest {
        version: ARCHIVE_VERSION,
        created_at: chrono::Utc::now().to_rfc3339(),
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        tables,
        skill_count,
        backup_count,
        archive_shard_count,
    };
    zip.start_file(MANIFEST_FILENAME, options)
        .map_err(|e| e.to_string())?;
    let manifest_json = serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?;
    zip.write_all(manifest_json.as_bytes())
        .map_err(|e| e.to_string())?;

    zip.finish().map_err(|e| e.to_string())?;

    // Move temp file to destination (handles cross-volume via copy fallback).
    if fs::rename(tmp.path(), dest_path).is_err() {
        fs::copy(tmp.path(), dest_path).map_err(|e| format!("failed to write output: {e}"))?;
        let _ = fs::remove_file(tmp.path());
    }

    Ok(manifest)
}

fn add_archive_shards_to_zip<W: Write + std::io::Seek>(
    zip: &mut ZipWriter<W>,
    archive_root: &Path,
) -> Result<usize, String> {
    if !archive_root.exists() {
        return Ok(0);
    }
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Stored);
    let mut count = 0usize;
    for entry in walkdir(archive_root)? {
        let rel = entry.strip_prefix(archive_root).map_err(|e| e.to_string())?;
        let rel_norm = rel.to_string_lossy().replace('\\', "/");
        if rel_norm == ".tmp" || rel_norm.starts_with(".tmp/") {
            continue;
        }
        let zip_name = format!("{HISTORY_ARCHIVE_DIR}/{rel_norm}");
        if entry.is_dir() {
            zip.add_directory(&zip_name, options)
                .map_err(|e| e.to_string())?;
            continue;
        }
        zip.start_file(&zip_name, options)
            .map_err(|e| e.to_string())?;
        let mut f = fs::File::open(&entry).map_err(|e| e.to_string())?;
        let mut buf = [0u8; 65536];
        loop {
            let n = f.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            zip.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        }
        count += 1;
    }
    Ok(count)
}

#[derive(Serialize)]
pub struct ImportResult {
    pub tables_restored: usize,
    pub skills_restored: usize,
    pub backups_restored: usize,
    pub archive_shards_restored: usize,
    pub app_restart_required: bool,
}

#[tauri::command]
pub fn config_import(
    source_path: String,
    store: State<'_, TelemetryStore>,
) -> Result<ImportResult, String> {
    let dir = data_dir()?;
    import_bundle_into_dir(&dir, Path::new(&source_path), store.inner())
}

pub(crate) fn import_bundle_into_dir(
    dir: &Path,
    source_path: &Path,
    store: &TelemetryStore,
) -> Result<ImportResult, String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;

    // Open the ZIP archive.
    let file = fs::File::open(source_path).map_err(|e| e.to_string())?;
    let mut archive = ZipArchive::new(file).map_err(|e| e.to_string())?;

    // Stage archive shards first so we can verify every shard referenced by
    // the imported database BEFORE touching live DB or live archive files.
    let staging_archive = dir.join(format!(".{HISTORY_ARCHIVE_DIR}-staging-{}", uuid::Uuid::new_v4()));
    let archive_shards_restored = match extract_dir(&mut archive, HISTORY_ARCHIVE_DIR, &staging_archive) {
        Ok(count) => count,
        Err(error) => {
            let _ = fs::remove_dir_all(&staging_archive);
            return Err(error);
        }
    };

    // Extract the database to a temp file, verify shard integrity against the
    // staged archive root, then use SQLite Backup API to replace live DB contents.
    let mut tables_restored = 0usize;
    let db_result = (|| -> Result<(), String> {
        if let Ok(mut entry) = archive.by_name(DB_FILENAME) {
            let tmp = tempfile::NamedTempFile::new().map_err(|e| format!("temp file: {e}"))?;
            let mut out = fs::File::create(tmp.path()).map_err(|e| e.to_string())?;
            let mut buf = [0u8; 65536];
            loop {
                let n = entry.read(&mut buf).map_err(|e| e.to_string())?;
                if n == 0 {
                    break;
                }
                out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
            }
            drop(out);

            let src_conn = Connection::open(tmp.path()).map_err(|e| e.to_string())?;
            // Verify archive shard integrity BEFORE mutating live DB or live shards.
            let verify = crate::telemetry_store::history_archive::verify_shards_on(&src_conn, &staging_archive)?;
            if !verify.issues.is_empty() {
                return Err(format!(
                    "备份中的历史归档分片完整性校验失败，已中止恢复：{}",
                    verify.issues.join("; ")
                ));
            }

            let count: i64 = src_conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table'",
                    [],
                    |row| row.get(0),
                )
                .map_err(|e| e.to_string())?;
            tables_restored = count as usize;

            let mut dst_conn = store
                .conn
                .lock()
                .map_err(|_| "database lock poisoned".to_string())?;
            let backup = backup::Backup::new(&src_conn, &mut *dst_conn).map_err(|e| e.to_string())?;
            backup
                .run_to_completion(100, std::time::Duration::from_millis(250), None)
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    })();

    if let Err(error) = db_result {
        let _ = fs::remove_dir_all(&staging_archive);
        return Err(error);
    }

    // Swap verified archive shards into place after DB restore succeeds.
    let live_archive = dir.join(HISTORY_ARCHIVE_DIR);
    if archive_shards_restored > 0 && staging_archive.exists() {
        let old_archive = dir.join(format!(".{HISTORY_ARCHIVE_DIR}-old-{}", uuid::Uuid::new_v4()));
        swap_archive_directory(&live_archive, &staging_archive, &old_archive)?;
    } else {
        let _ = fs::remove_dir_all(&staging_archive);
    }

    // Extract shared-skills/ and memory-backups/ directories.
    let skills_restored = extract_dir(&mut archive, SKILLS_DIR, &dir.join(SKILLS_DIR))?;
    let backups_restored = extract_dir(&mut archive, BACKUPS_DIR, &dir.join(BACKUPS_DIR))?;

    // 恢复的数据库带着源机器的云端设备身份。若源机仍在同步，两台机器会争用
    // 同一个单写者聚合对象；轮换身份并让旧身份退休，避免互相覆盖。
    if tables_restored > 0 {
        store.invalidate_read_connections()?;
        crate::cloud_sync::retire_cloud_device_identity(store)?;
    }

    Ok(ImportResult {
        tables_restored,
        skills_restored,
        backups_restored,
        archive_shards_restored,
        app_restart_required: true,
    })
}

/// Extract all entries whose name starts with `prefix/` into `dest_dir`.
/// Returns the number of files written.
fn extract_dir<R: Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    prefix: &str,
    dest_dir: &Path,
) -> Result<usize, String> {
    let mut count = 0usize;

    // Collect matching entry names first (avoids holding a borrow while writing).
    let names: Vec<String> = (0..archive.len())
        .filter_map(|i| {
            let entry = archive.by_index(i).ok()?;
            let name = entry.name().to_string();
            if name.starts_with(&format!("{}/", prefix)) || name == prefix {
                Some(name)
            } else {
                None
            }
        })
        .collect();

    // Validate every destination before writing anything. Entry names come
    // from the imported bundle, so `prefix/../../x`, `prefix/..\\..\\x`
    // (after backslash normalization) or `prefix//abs/x` must not escape
    // dest_dir, and a bad entry must not leave a half-restored directory.
    let mut plan: Vec<(&String, PathBuf)> = Vec::new();
    for name in &names {
        let rel = name.strip_prefix(&format!("{}/", prefix)).unwrap_or("");
        if rel.is_empty() {
            continue;
        }
        plan.push((name, validated_dest_path(dest_dir, name, rel)?));
    }

    if plan.is_empty() {
        return Ok(0);
    }

    fs::create_dir_all(dest_dir).map_err(|e| e.to_string())?;

    for (name, dest_path) in &plan {

        // Directory entry.
        if name.ends_with('/') {
            fs::create_dir_all(dest_path).map_err(|e| e.to_string())?;
            continue;
        }

        if let Some(parent) = dest_path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }

        let mut entry = archive.by_name(name).map_err(|e| e.to_string())?;
        let mut out = fs::File::create(dest_path).map_err(|e| e.to_string())?;
        let mut buf = [0u8; 65536];
        loop {
            let n = entry.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        }
        count += 1;
    }

    Ok(count)
}

fn swap_archive_directory(
    live_archive: &Path,
    staging_archive: &Path,
    old_archive: &Path,
) -> Result<(), String> {
    swap_archive_directory_with(live_archive, staging_archive, old_archive, |from, to| {
        fs::rename(from, to)
    })
}

pub(crate) fn swap_archive_directory_with<F>(
    live_archive: &Path,
    staging_archive: &Path,
    old_archive: &Path,
    mut move_dir: F,
) -> Result<(), String>
where
    F: FnMut(&Path, &Path) -> std::io::Result<()>,
{
    let had_live = live_archive.exists();
    if had_live {
        move_dir(live_archive, old_archive)
            .map_err(|e| format!("切换历史归档目录失败：{e}"))?;
    }
    if let Err(error) = move_dir(staging_archive, live_archive) {
        if had_live && old_archive.exists() && !live_archive.exists() {
            let _ = fs::rename(old_archive, live_archive);
        }
        let _ = fs::remove_dir_all(staging_archive);
        return Err(format!("写入历史归档目录失败：{error}"));
    }
    if had_live {
        let _ = fs::remove_dir_all(old_archive);
    }
    Ok(())
}

/// Resolve one bundle entry to its restore path, rejecting anything that
/// would land outside `dest_dir`. Mirrors `safe_relative_path` in
/// skill_marketplace.rs and `resolve_shard_path` in history_archive.rs.
fn validated_dest_path(dest_dir: &Path, name: &str, rel: &str) -> Result<PathBuf, String> {
    let normalized = rel.replace('\\', "/");
    let rel_path = Path::new(&normalized);
    if rel_path.is_absolute()
        || rel_path
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(format!("备份包包含不安全路径：{name}"));
    }
    Ok(dest_dir.join(rel_path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validated_dest_path_rejects_entries_escaping_dest_dir() {
        let dest = Path::new("/data/shared-skills");
        for (name, rel) in [
            ("shared-skills/../../evil.txt", "../../evil.txt"),
            ("shared-skills/..\\..\\evil.txt", "..\\..\\evil.txt"),
            ("shared-skills//tmp/evil.txt", "/tmp/evil.txt"),
            ("shared-skills/./evil.txt", "./evil.txt"),
        ] {
            assert!(
                validated_dest_path(dest, name, rel).is_err(),
                "{name} must be rejected"
            );
        }
    }

    #[test]
    fn validated_dest_path_keeps_normal_entries_inside_dest_dir() {
        let dest = Path::new("/data/shared-skills");
        assert_eq!(
            validated_dest_path(dest, "shared-skills/ok/SKILL.md", "ok/SKILL.md").unwrap(),
            dest.join("ok").join("SKILL.md")
        );
        assert_eq!(
            validated_dest_path(dest, "shared-skills/ok/", "ok/").unwrap(),
            dest.join("ok")
        );
    }
}
