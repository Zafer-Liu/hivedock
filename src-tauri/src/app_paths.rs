//! One directory-selection policy for the desktop, headless commands and the
//! separately built MCP launcher. Discovery never creates or migrates data.
use std::{fs, io, path::{Path, PathBuf}};

const CURRENT: &str = "hivedock";
const LEGACY: &str = "agent-manager";
const MIGRATING: &str = ".hivedock-local-migration";

pub fn config_root() -> Result<PathBuf, String> { resolve(dirs_next::config_dir()) }
pub fn data_root() -> Result<PathBuf, String> { resolve(dirs_next::data_dir()) }
pub fn data_local_root() -> Result<PathBuf, String> { resolve(dirs_next::data_local_dir()) }

pub fn startup_webview_root() -> Result<Option<PathBuf>, String> {
    config_root()?;
    data_root()?;
    data_local_root()?;
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    {
        let base = dirs_next::data_local_dir().ok_or("无法定位 HiveDock WebView 数据目录")?;
        return webview_root_in(&base).map(Some);
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    Ok(None)
}

#[cfg(any(test, target_os = "windows", target_os = "linux"))]
fn webview_root_in(base: &Path) -> Result<PathBuf, String> {
    resolve_pair(base, "com.hivedock.desktop", "com.agentmanager.desktop", ".hivedock-webview-migration", |current, legacy| {
        // tauri-plugin-http initializes its own cookie jar via app_cache_dir
        // before the setup hook. This file is not a browser profile, even if
        // the HTTP client has since populated it. Don't move or overwrite it.
        match (has_webview_data(&current)?, has_webview_data(&legacy)?) {
            (false, true) => Ok(legacy),
            (true, true) => Err(conflict(&current, &legacy)),
            _ => Ok(current),
        }
    })
}

#[cfg(any(test, target_os = "windows", target_os = "linux"))]
fn has_webview_data(path: &Path) -> Result<bool, String> {
    let inspect = || -> io::Result<bool> {
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            if entry.file_name() != ".cookies" || !entry.file_type()?.is_file() {
                return Ok(true);
            }
        }
        Ok(false)
    };
    inspect().map_err(|error| format!("读取 WebView 目录 {} 失败：{error}", path.display()))
}

fn resolve(base: Option<PathBuf>) -> Result<PathBuf, String> {
    let base = base.ok_or("无法定位 HiveDock 的系统数据目录")?;
    resolve_in(&base)
}

pub(crate) fn resolve_in(base: &Path) -> Result<PathBuf, String> {
    resolve_pair(base, CURRENT, LEGACY, MIGRATING, |current, legacy| Err(conflict(&current, &legacy)))
}

fn conflict(current: &Path, legacy: &Path) -> String {
    format!("发现两份独立的 HiveDock 数据，拒绝自动选择或合并：{} 和 {}", legacy.display(), current.display())
}

fn resolve_pair(
    base: &Path,
    current: &str,
    legacy: &str,
    marker: &str,
    choose_independent: impl FnOnce(PathBuf, PathBuf) -> Result<PathBuf, String>,
) -> Result<PathBuf, String> {
    if stat(&base.join(marker))?.is_some() {
        return Err(format!("HiveDock 本地数据正在迁移或迁移尚未恢复：{}", base.display()));
    }
    let current = base.join(current);
    let legacy = base.join(legacy);
    match (directory(&current)?, directory(&legacy)?) {
        (true, true) => {
            // Canonicalize only for comparison. New paths use the HiveDock name;
            // old MCP configurations can still reach the same files via the alias.
            let a = current.canonicalize().map_err(|error| error.to_string())?;
            let b = legacy.canonicalize().map_err(|error| error.to_string())?;
            if a != b {
                return choose_independent(current, legacy);
            }
            Ok(current)
        }
        (false, true) => Ok(legacy),
        _ => Ok(current),
    }
}

fn stat(path: &Path) -> Result<Option<fs::Metadata>, String> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("读取 {} 失败：{error}", path.display())),
    }
}

fn directory(path: &Path) -> Result<bool, String> {
    if stat(path)?.is_none() { return Ok(false); }
    // A dangling compatibility link or a file at either name is an error, not
    // a reason to initialize a new, empty store.
    match fs::metadata(path) {
        Ok(metadata) if metadata.is_dir() => Ok(true),
        Ok(_) => Err(format!("HiveDock 数据路径不是目录：{}", path.display())),
        Err(error) => Err(format!("无法读取 HiveDock 数据目录 {}：{error}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_selects_hivedock_and_existing_stays_on_legacy_until_migrated() {
        let tmp = tempfile::tempdir().unwrap();
        let current = tmp.path().join(CURRENT);
        let legacy = tmp.path().join(LEGACY);
        assert_eq!(resolve_in(tmp.path()).unwrap(), current);
        assert!(!current.exists());
        fs::create_dir(&legacy).unwrap();
        assert_eq!(resolve_in(tmp.path()).unwrap(), legacy);
        fs::create_dir(&current).unwrap();
        assert!(resolve_in(tmp.path()).is_err());
    }

    #[test]
    fn legacy_webview_wins_over_the_http_plugin_scaffold_but_not_a_real_profile() {
        let tmp = tempfile::tempdir().unwrap();
        let current = tmp.path().join("com.hivedock.desktop");
        let legacy = tmp.path().join("com.agentmanager.desktop");
        fs::create_dir_all(legacy.join("EBWebView")).unwrap();
        assert_eq!(webview_root_in(tmp.path()).unwrap(), legacy);

        fs::create_dir(&current).unwrap();
        fs::write(current.join(".cookies"), b"").unwrap();
        assert_eq!(webview_root_in(tmp.path()).unwrap(), legacy);
        fs::write(current.join(".cookies"), b"[]").unwrap();
        assert_eq!(webview_root_in(tmp.path()).unwrap(), legacy);

        fs::create_dir(current.join("EBWebView")).unwrap();
        assert!(webview_root_in(tmp.path()).is_err());
    }

    #[test]
    fn interrupted_migration_stops_discovery() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join(MIGRATING), b"pending").unwrap();
        assert!(resolve_in(tmp.path()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_legacy_alias_is_the_same_store_not_a_conflict() {
        let tmp = tempfile::tempdir().unwrap();
        let current = tmp.path().join(CURRENT);
        let legacy = tmp.path().join(LEGACY);
        fs::create_dir(&current).unwrap();
        std::os::unix::fs::symlink(&current, &legacy).unwrap();
        assert_eq!(resolve_in(tmp.path()).unwrap(), current);
        fs::remove_dir(&current).unwrap();
        assert!(resolve_in(tmp.path()).is_err());
    }
}
