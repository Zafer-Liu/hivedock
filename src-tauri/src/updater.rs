use serde::{Deserialize, Serialize};
#[cfg(not(windows))]
use tauri_plugin_shell::ShellExt;

const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
// Replace with the actual GitHub owner/repo before publishing
const GITHUB_REPO: &str = "Zafer-Liu/hivedock";

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct VersionInfo {
    pub current: String,
    pub latest: String,
    pub has_update: bool,
    pub release_url: String,
    /// Direct download URL of the matching platform installer asset (falls back to the release page).
    pub download_url: String,
    pub release_notes: String,
    pub published_at: String,
}

/// Pick the best installer asset for the given OS and architecture.
fn pick_installer_for(assets: &[serde_json::Value], os: &str, arch: &str) -> Option<String> {
    let is_arm64 = |name: &str| name.contains("aarch64") || name.contains("arm64");
    let is_x64 = |name: &str| {
        name.contains("x86_64")
            || name.contains("amd64")
            || name.contains("x64")
            || name.contains("intel")
    };
    let is_universal = |name: &str| name.contains("universal");

    let score = |name: &str| -> Option<u8> {
        let lower = name.to_lowercase();
        if [".sig", ".blockmap", ".sha256", ".txt", ".json", ".zip", ".tar.gz"]
            .iter()
            .any(|ext| lower.ends_with(ext))
        {
            return None;
        }
        match os {
            "windows" => {
                let is_exe = lower.ends_with(".exe");
                let is_msi = lower.ends_with(".msi");
                if !is_exe && !is_msi {
                    return None;
                }
                if (arch == "x86_64" && is_arm64(&lower) && !is_x64(&lower))
                    || (arch == "aarch64" && is_x64(&lower) && !is_arm64(&lower))
                {
                    return None;
                }
                let mut s = 1u8;
                if lower.contains("setup") {
                    s += 4; // NSIS "-setup.exe"
                }
                if (arch == "x86_64" && is_x64(&lower))
                    || (arch == "aarch64" && is_arm64(&lower))
                {
                    s += 2;
                }
                if is_exe {
                    s += 1;
                }
                Some(s)
            }
            "macos" => {
                if !lower.ends_with(".dmg") {
                    return None;
                }
                match arch {
                    "aarch64" => {
                        if is_x64(&lower) && !is_arm64(&lower) {
                            return None;
                        }
                        if is_arm64(&lower) {
                            Some(6)
                        } else if is_universal(&lower) {
                            Some(3)
                        } else {
                            Some(1)
                        }
                    }
                    "x86_64" => {
                        if is_arm64(&lower) && !is_x64(&lower) {
                            return None;
                        }
                        if is_x64(&lower) {
                            Some(6)
                        } else if is_universal(&lower) {
                            Some(3)
                        } else {
                            Some(1)
                        }
                    }
                    _ => None,
                }
            }
            "linux" => {
                let base = if lower.ends_with(".appimage") {
                    4u8
                } else if lower.ends_with(".deb") {
                    2u8
                } else {
                    return None;
                };
                if (arch == "x86_64" && is_arm64(&lower) && !is_x64(&lower))
                    || (arch == "aarch64" && is_x64(&lower) && !is_arm64(&lower))
                {
                    return None;
                }
                let mut s = base;
                if (arch == "x86_64" && is_x64(&lower))
                    || (arch == "aarch64" && is_arm64(&lower))
                {
                    s += 2;
                }
                Some(s)
            }
            _ => None,
        }
    };
    assets
        .iter()
        .filter_map(|a| {
            let name = a["name"].as_str()?;
            let url = a["browser_download_url"].as_str()?;
            score(name).map(|s| (s, url))
        })
        .max_by_key(|(s, _)| *s)
        .map(|(_, url)| url.to_string())
}

/// Pick the best installer asset for the current runtime OS and architecture.
fn pick_platform_installer(assets: &[serde_json::Value]) -> Option<String> {
    pick_installer_for(assets, std::env::consts::OS, std::env::consts::ARCH)
}

/// Compare two semver strings, returns true if `a` is strictly newer than `b`.
fn is_newer(a: &str, b: &str) -> bool {
    let parse = |s: &str| -> (u64, u64, u64) {
        let parts: Vec<&str> = s.trim_start_matches('v').split('.').collect();
        let n = |i: usize| parts.get(i).and_then(|p| p.parse().ok()).unwrap_or(0);
        (n(0), n(1), n(2))
    };
    parse(a) > parse(b)
}

/// Fetch the latest release info from GitHub.
/// Uses reqwest which is already declared in Cargo.toml.
#[tauri::command]
pub async fn check_for_update() -> Result<VersionInfo, String> {
    let url = format!(
        "https://api.github.com/repos/{}/releases/latest",
        GITHUB_REPO
    );

    let client = crate::network_proxy::builder()
        .user_agent(format!("HiveDock/{}", CURRENT_VERSION))
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(|e| format!("Failed to build HTTP client: {}", e))?;

    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("Network error: {}", e))?;

    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        return Err(format!("GitHub API returned status {}", status));
    }

    let json: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| format!("Failed to parse response: {}", e))?;

    let latest_tag = json["tag_name"]
        .as_str()
        .unwrap_or("")
        .trim_start_matches('v')
        .to_string();

    let release_url = json["html_url"].as_str().unwrap_or("").to_string();

    let release_notes = json["body"].as_str().unwrap_or("").to_string();

    let published_at = json["published_at"].as_str().unwrap_or("").to_string();

    let has_update = !latest_tag.is_empty() && is_newer(&latest_tag, CURRENT_VERSION);

    // Prefer a direct installer asset so the browser starts downloading immediately.
    let download_url = json["assets"]
        .as_array()
        .and_then(|assets| pick_platform_installer(assets))
        .unwrap_or_else(|| release_url.clone());

    Ok(VersionInfo {
        current: CURRENT_VERSION.to_string(),
        latest: latest_tag,
        has_update,
        release_url,
        download_url,
        release_notes,
        published_at,
    })
}

fn external_web_url(raw: &str) -> Result<reqwest::Url, String> {
    const INVALID: &str = "Expected an absolute HTTP or HTTPS URL";
    if !(raw.starts_with("https://") || raw.starts_with("http://"))
        || raw.chars().any(|c| c.is_control() || c == '\\')
    {
        return Err(INVALID.into());
    }
    let url = reqwest::Url::parse(raw).map_err(|_| INVALID)?;
    if url.host_str().is_none() || !url.username().is_empty() || url.password().is_some() {
        return Err(INVALID.into());
    }
    Ok(url)
}

/// Hand the web URL to Windows' protocol activation service from the foreground
/// WebView's UI thread. Await acknowledgement without blocking its message loop.
#[cfg(windows)]
async fn launch_web_url(app: tauri::AppHandle, url: reqwest::Url) -> Result<(), String> {
    use windows::{core::HSTRING, Foundation::Uri, System::Launcher};
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.run_on_main_thread(move || {
        let pending = Uri::CreateUri(&HSTRING::from(url.as_str()))
            .and_then(|uri| Launcher::LaunchUriAsync(&uri));
        let _ = tx.send(pending);
    })
    .map_err(|_| "Browser activation could not be scheduled")?;
    let activation_error = |e: windows::core::Error| {
        format!(
            "Windows browser activation failed (0x{:08X})",
            e.code().0 as u32
        )
    };
    let pending = rx
        .await
        .map_err(|_| "Browser activation was interrupted")?
        .map_err(activation_error)?;
    if pending.await.map_err(activation_error)? {
        Ok(())
    } else {
        Err("Windows did not accept the web link; open it in your browser".into())
    }
}

#[cfg(not(windows))]
#[allow(deprecated)]
async fn launch_web_url(app: tauri::AppHandle, url: reqwest::Url) -> Result<(), String> {
    app.shell()
        .open(url.as_str(), None)
        .map_err(|e| format!("Failed to open URL: {e}"))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub enum WebLinkAction {
    Opened,
    #[cfg(windows)]
    OpenManually,
}

#[tauri::command]
pub async fn open_external_url(
    app: tauri::AppHandle,
    url: String,
) -> Result<WebLinkAction, String> {
    let url = external_web_url(&url)?;
    #[cfg(windows)]
    {
        let scheme = url.scheme().to_owned();
        let safe = tauri::async_runtime::spawn_blocking(move || {
            crate::windows_browser::can_activate(&scheme)
        })
        .await
        .unwrap_or(false);
        if !safe {
            return Ok(WebLinkAction::OpenManually);
        }
    }
    launch_web_url(app, url).await?;
    Ok(WebLinkAction::Opened)
}

#[cfg(test)]
mod tests {
    use super::{external_web_url, is_newer, pick_installer_for};
    use serde_json::json;

    fn sample_v220_assets() -> Vec<serde_json::Value> {
        vec![
            json!({
                "name": "HiveDock_2.2.0_aarch64.dmg",
                "browser_download_url": "https://example.com/HiveDock_2.2.0_aarch64.dmg"
            }),
            json!({
                "name": "HiveDock_2.2.0_amd64.AppImage",
                "browser_download_url": "https://example.com/HiveDock_2.2.0_amd64.AppImage"
            }),
            json!({
                "name": "HiveDock_2.2.0_amd64.deb",
                "browser_download_url": "https://example.com/HiveDock_2.2.0_amd64.deb"
            }),
            json!({
                "name": "HiveDock_2.2.0_x64-setup.exe",
                "browser_download_url": "https://example.com/HiveDock_2.2.0_x64-setup.exe"
            }),
            json!({
                "name": "HiveDock_2.2.0_x64.dmg",
                "browser_download_url": "https://example.com/HiveDock_2.2.0_x64.dmg"
            }),
        ]
    }

    #[test]
    fn picks_matching_installer_from_v220_assets() {
        let assets = sample_v220_assets();
        assert_eq!(
            pick_installer_for(&assets, "windows", "x86_64").as_deref(),
            Some("https://example.com/HiveDock_2.2.0_x64-setup.exe")
        );
        assert_eq!(
            pick_installer_for(&assets, "macos", "aarch64").as_deref(),
            Some("https://example.com/HiveDock_2.2.0_aarch64.dmg")
        );
        assert_eq!(
            pick_installer_for(&assets, "macos", "x86_64").as_deref(),
            Some("https://example.com/HiveDock_2.2.0_x64.dmg")
        );
        assert_eq!(
            pick_installer_for(&assets, "linux", "x86_64").as_deref(),
            Some("https://example.com/HiveDock_2.2.0_amd64.AppImage")
        );
        assert_eq!(pick_installer_for(&assets, "linux", "aarch64"), None);
    }

    #[test]
    fn falls_back_to_deb_when_appimage_is_absent() {
        let assets = vec![
            json!({
                "name": "HiveDock_2.2.0_amd64.deb",
                "browser_download_url": "https://example.com/HiveDock_2.2.0_amd64.deb"
            }),
            json!({
                "name": "HiveDock_2.2.0_amd64.AppImage.sig",
                "browser_download_url": "https://example.com/HiveDock_2.2.0_amd64.AppImage.sig"
            }),
        ];
        assert_eq!(
            pick_installer_for(&assets, "linux", "x86_64").as_deref(),
            Some("https://example.com/HiveDock_2.2.0_amd64.deb")
        );
    }

    #[test]
    fn compares_semver_strings() {
        assert!(is_newer("2.2.0", "2.1.3"));
        assert!(is_newer("v2.2.1", "2.2.0"));
        assert!(!is_newer("2.2.0", "2.2.0"));
        assert!(!is_newer("2.1.9", "2.2.0"));
    }

    #[test]
    fn browser_activation_accepts_web_links_only() {
        for valid in [
            "https://api.oplist.org/",
            "https://github.com/a/b?x=1&y=2#asset",
            "http://127.0.0.1:8000/",
        ] {
            assert_eq!(external_web_url(valid).unwrap().as_str(), valid);
        }
        for invalid in [
            "file:///C:/",
            "ms-settings:defaultapps",
            "https://",
            "https://user:secret@example.com/",
            "https://example.com/\0",
            "https://example.com/\\path",
        ] {
            assert!(external_web_url(invalid).is_err());
        }
    }
}

/// Return just the current app version (useful for the About panel without a network call).
#[tauri::command]
pub fn get_app_version() -> String {
    CURRENT_VERSION.to_string()
}
