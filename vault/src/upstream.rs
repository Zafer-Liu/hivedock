//! Bidirectional upstream `vault.amv` (`AMVAULT1`) envelope bridge for Mode 2
//! (Baidu Netdisk via OpenList / WebDAV / local file).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reqwest::{header, Client, Method, StatusCode};
use serde::Serialize;
use tokio::sync::{Mutex as AsyncMutex, Notify};

use crate::crypto::{decode_envelope, encode_envelope, sha256_hex};
use crate::store::{self, MergeStats, SharedStore};

const DEFAULT_INTERVAL_SECS: u64 = 60;
const MIN_INTERVAL_SECS: u64 = 15;
const MAX_INTERVAL_SECS: u64 = 3600;
const PUSH_DEBOUNCE_MS: u64 = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpstreamKind {
    WebDav,
    File,
}

impl UpstreamKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::WebDav => "webdav",
            Self::File => "file",
        }
    }
}

#[derive(Debug, Clone)]
pub struct UpstreamConfig {
    pub kind: UpstreamKind,
    /// WebDAV base or file URL when `kind == WebDav`; filesystem path when `kind == File`.
    pub target: String,
    pub user: Option<String>,
    pub password: Option<String>,
    pub interval_secs: u64,
    pub push_enabled: bool,
}

impl UpstreamConfig {
    pub fn from_env() -> Option<Self> {
        let raw_kind = std::env::var("VAULT_UPSTREAM_KIND")
            .ok()
            .map(|s| s.trim().to_ascii_lowercase())
            .unwrap_or_default();
        let kind = match raw_kind.as_str() {
            "" | "none" | "off" | "direct" => return None,
            "webdav" => UpstreamKind::WebDav,
            "file" => UpstreamKind::File,
            other => {
                crate::log_warn("upstream", &format!("unknown VAULT_UPSTREAM_KIND={other:?}; upstream bridge disabled"));
                return None;
            }
        };
        let target = std::env::var("VAULT_UPSTREAM_URL")
            .ok()
            .or_else(|| std::env::var("VAULT_UPSTREAM_PATH").ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())?;
        let user = std::env::var("VAULT_UPSTREAM_USER")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let password = std::env::var("VAULT_UPSTREAM_PASSWORD")
            .ok()
            .filter(|s| !s.is_empty());
        let interval_secs = std::env::var("VAULT_UPSTREAM_INTERVAL_SECS")
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(DEFAULT_INTERVAL_SECS)
            .clamp(MIN_INTERVAL_SECS, MAX_INTERVAL_SECS);
        let push_enabled = !matches!(
            std::env::var("VAULT_UPSTREAM_PUSH")
                .ok()
                .map(|s| s.trim().to_ascii_lowercase())
                .as_deref(),
            Some("false") | Some("0") | Some("off") | Some("no")
        );
        Some(Self {
            kind,
            target,
            user,
            password,
            interval_secs,
            push_enabled,
        })
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct UpstreamStatus {
    pub kind: String,
    pub push_enabled: bool,
    pub interval_secs: u64,
    pub active_path_hint: Option<String>,
    pub last_sync_at: Option<String>,
    pub last_pull_at: Option<String>,
    pub last_push_at: Option<String>,
    pub last_error: Option<String>,
    pub last_pulled_objects: usize,
    pub last_pulled_tombstones: usize,
    pub syncing: bool,
}

impl UpstreamStatus {
    pub fn disabled() -> Self {
        Self {
            kind: "none".into(),
            push_enabled: false,
            interval_secs: 0,
            active_path_hint: None,
            last_sync_at: None,
            last_pull_at: None,
            last_push_at: None,
            last_error: None,
            last_pulled_objects: 0,
            last_pulled_tombstones: 0,
            syncing: false,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SyncOutcome {
    pub skipped: bool,
    pub pulled_objects: usize,
    pub pulled_tombstones: usize,
    pub pushed: bool,
    pub revision: i64,
    pub active_path_hint: Option<String>,
}

#[derive(Default)]
struct SyncCursor {
    last_etag: Option<String>,
    last_synced_rev: i64,
    resolved_url: Option<String>,
    active_path_hint: Option<String>,
    last_sync_at: Option<String>,
    last_pull_at: Option<String>,
    last_push_at: Option<String>,
    last_error: Option<String>,
    last_pulled_objects: usize,
    last_pulled_tombstones: usize,
    syncing: bool,
}

pub struct UpstreamBridge {
    config: UpstreamConfig,
    store: SharedStore,
    key: [u8; 32],
    client: Client,
    sync_lock: AsyncMutex<()>,
    push_notify: Arc<Notify>,
    cursor: Mutex<SyncCursor>,
    invalidate_cb: Arc<dyn Fn() + Send + Sync>,
}

fn is_loopback_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("http://")
        .or_else(|| lower.strip_prefix("https://"))
        .unwrap_or(&lower);
    let host_port = rest.split('/').next().unwrap_or("");
    let host = if let Some(bracketed) = host_port.strip_prefix('[') {
        bracketed.split(']').next().unwrap_or("")
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

fn build_http_client(target: &str) -> Result<Client, String> {
    let mut builder = Client::builder().timeout(Duration::from_secs(60));
    if is_loopback_url(target) {
        builder = builder.no_proxy();
    }
    builder
        .build()
        .map_err(|e| format!("failed to build upstream HTTP client: {e}"))
}

fn webdav_candidates(raw_url: &str) -> Vec<(String, String)> {
    let trimmed = raw_url.trim().trim_end_matches('/');
    let lower = trimmed.to_ascii_lowercase();
    if lower.ends_with(".amv") {
        let hint = trimmed
            .rsplit('/')
            .next()
            .unwrap_or("vault.amv")
            .to_string();
        return vec![(trimmed.to_string(), hint)];
    }
    if lower.ends_with("/dav/baidu") {
        return vec![
            (
                format!("{trimmed}/HiveDock/vault.amv"),
                "HiveDock/vault.amv".into(),
            ),
            (
                format!("{trimmed}/VibeAssistant/agent-manager/vault.amv"),
                "VibeAssistant/agent-manager/vault.amv".into(),
            ),
        ];
    }
    vec![(format!("{trimmed}/vault.amv"), "vault.amv".into())]
}

fn parent_dir_url(file_url: &str) -> Option<String> {
    let (scheme_and_rest, _) = file_url.rsplit_once('/')?;
    if scheme_and_rest.ends_with(":/") || scheme_and_rest.is_empty() {
        return None;
    }
    Some(format!("{scheme_and_rest}/"))
}

/// Extract `DAV:getetag` from a WebDAV `PROPFIND` XML body without pulling in an XML crate.
fn extract_dav_getetag(xml: &str) -> Option<String> {
    let lower = xml.to_ascii_lowercase();
    let mut offset = 0usize;
    while let Some(rel) = lower[offset..].find("getetag") {
        let tag_pos = offset + rel;
        // Verify this is an opening tag (<getetag...> or <D:getetag...>), not a closing tag.
        let before = &lower[..tag_pos];
        let Some(lt) = before.rfind('<') else {
            offset = tag_pos + 7;
            continue;
        };
        if before[lt + 1..].trim_start().starts_with('/') {
            offset = tag_pos + 7;
            continue;
        }
        let Some(gt_rel) = lower[tag_pos..].find('>') else {
            break;
        };
        let content_start = tag_pos + gt_rel + 1;
        if lower[tag_pos..content_start].ends_with("/>") {
            offset = content_start;
            continue;
        }
        let Some(end_lt_rel) = lower[content_start..].find('<') else {
            break;
        };
        let raw = xml[content_start..content_start + end_lt_rel]
            .trim()
            .replace("&quot;", "\"");
        if !raw.is_empty() {
            return Some(raw);
        }
        offset = content_start + end_lt_rel;
    }
    None
}

fn normalize_etag(raw: &str) -> &str {
    let trimmed = raw.trim();
    trimmed
        .strip_prefix("W/")
        .unwrap_or(trimmed)
        .trim_matches('"')
}

fn etags_equal(a: &str, b: &str) -> bool {
    normalize_etag(a) == normalize_etag(b)
}

fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339()
}

fn atomic_write_file(path: &Path, data: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create upstream parent dir: {e}"))?;
        }
    }
    let tmp_name = format!(
        ".{}.tmp.{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("vault.amv"),
        std::process::id()
    );
    let tmp_path = path.with_file_name(tmp_name);
    std::fs::write(&tmp_path, data)
        .map_err(|e| format!("failed to write upstream temp file: {e}"))?;
    std::fs::rename(&tmp_path, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp_path);
        format!("failed to rename upstream temp file: {e}")
    })
}

enum PropfindResult {
    Found(Option<String>),
    NotFound,
    Unsupported,
}

impl UpstreamBridge {
    pub fn new(
        config: UpstreamConfig,
        store: SharedStore,
        key: [u8; 32],
        invalidate_cb: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Self, String> {
        let client = build_http_client(&config.target)?;
        Ok(Self {
            config,
            store,
            key,
            client,
            sync_lock: AsyncMutex::new(()),
            push_notify: Arc::new(Notify::new()),
            cursor: Mutex::new(SyncCursor::default()),
            invalidate_cb,
        })
    }

    pub fn notify_push(&self) {
        if self.config.push_enabled {
            self.push_notify.notify_one();
        }
    }

    pub fn status(&self) -> UpstreamStatus {
        let guard = self.cursor.lock().unwrap();
        UpstreamStatus {
            kind: self.config.kind.as_str().into(),
            push_enabled: self.config.push_enabled,
            interval_secs: self.config.interval_secs,
            active_path_hint: guard.active_path_hint.clone(),
            last_sync_at: guard.last_sync_at.clone(),
            last_pull_at: guard.last_pull_at.clone(),
            last_push_at: guard.last_push_at.clone(),
            last_error: guard.last_error.clone(),
            last_pulled_objects: guard.last_pulled_objects,
            last_pulled_tombstones: guard.last_pulled_tombstones,
            syncing: guard.syncing,
        }
    }

    pub fn spawn_loop(self: &Arc<Self>) {
        let bridge = Arc::clone(self);
        tokio::spawn(async move {
            let _ = bridge.sync_once_with_trigger("startup").await;
            let mut ticker = tokio::time::interval(Duration::from_secs(bridge.config.interval_secs));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            // Consume the immediate first tick so we don't double-sync right after startup.
            ticker.tick().await;
            loop {
                tokio::select! {
                    _ = ticker.tick() => {
                        let _ = bridge.sync_once_with_trigger("periodic").await;
                    }
                    _ = bridge.push_notify.notified() => {
                        tokio::time::sleep(Duration::from_millis(PUSH_DEBOUNCE_MS)).await;
                        let _ = bridge.sync_once_with_trigger("debounced_push").await;
                    }
                }
            }
        });
    }

    #[allow(dead_code)]
    pub async fn sync_once(&self) -> Result<SyncOutcome, String> {
        self.sync_once_with_trigger("manual").await
    }

    pub async fn sync_once_with_trigger(&self, trigger: &str) -> Result<SyncOutcome, String> {
        let _guard = self.sync_lock.lock().await;
        let started = std::time::Instant::now();
        {
            let mut c = self.cursor.lock().unwrap();
            c.syncing = true;
        }
        let result = match self.config.kind {
            UpstreamKind::File => self.sync_file().await,
            UpstreamKind::WebDav => self.sync_webdav().await,
        };
        let ms = started.elapsed().as_millis();
        let kind_str = self.config.kind.as_str();
        {
            let mut c = self.cursor.lock().unwrap();
            c.syncing = false;
            match &result {
                Ok(out) => {
                    c.last_error = None;
                    c.last_sync_at = Some(now_rfc3339());
                    if !out.skipped {
                        c.last_pull_at = c.last_sync_at.clone();
                        c.last_pulled_objects = out.pulled_objects;
                        c.last_pulled_tombstones = out.pulled_tombstones;
                    }
                    if out.pushed {
                        c.last_push_at = c.last_sync_at.clone();
                    }
                    if out.active_path_hint.is_some() {
                        c.active_path_hint = out.active_path_hint.clone();
                    }
                    let hint = out.active_path_hint.as_deref().unwrap_or("-");
                    crate::log_info(
                        "upstream",
                        &format!(
                            "trigger={trigger} kind={kind_str} skipped={} pulled_obj={} pulled_tomb={} pushed={} rev={} path={hint} ms={ms}",
                            out.skipped, out.pulled_objects, out.pulled_tombstones, out.pushed, out.revision
                        ),
                    );
                }
                Err(err) => {
                    c.last_error = Some(err.clone());
                    crate::log_warn(
                        "upstream",
                        &format!("trigger={trigger} kind={kind_str} ok=false ms={ms} err={err}"),
                    );
                }
            }
        }
        result
    }

    async fn sync_file(&self) -> Result<SyncOutcome, String> {
        let path = PathBuf::from(&self.config.target);
        let hint = path
            .file_name()
            .and_then(|n| n.to_str())
            .map(|s| s.to_string());
        let local_rev_before = store::current_revision(&self.store);
        let (last_etag, last_synced_rev) = {
            let c = self.cursor.lock().unwrap();
            (c.last_etag.clone(), c.last_synced_rev)
        };

        let existing_bytes = match std::fs::read(&path) {
            Ok(bytes) => Some(bytes),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            Err(err) => return Err(format!("upstream file read failed: {err}")),
        };
        let remote_hash = existing_bytes.as_deref().map(sha256_hex);

        if let (Some(ref prev_etag), Some(ref cur_hash)) = (&last_etag, &remote_hash) {
            if prev_etag == cur_hash && local_rev_before == last_synced_rev {
                return Ok(SyncOutcome {
                    skipped: true,
                    pulled_objects: 0,
                    pulled_tombstones: 0,
                    pushed: false,
                    revision: local_rev_before,
                    active_path_hint: hint,
                });
            }
        }

        let base_envelope = match existing_bytes.as_deref() {
            Some(bytes) => Some(decode_envelope(&self.key, bytes)?),
            None => None,
        };
        let stats = match base_envelope.as_ref() {
            Some(env) => store::merge_envelope(&self.store, env)?,
            None => MergeStats::default(),
        };
        if stats.pulled_objects > 0 || stats.pulled_tombstones > 0 {
            (self.invalidate_cb)();
        }

        let mut pushed = false;
        let mut final_etag = remote_hash;
        if self.config.push_enabled {
            let (next_env, changed) =
                store::export_merged_envelope(&self.store, base_envelope.as_ref())?;
            if changed {
                let encoded = encode_envelope(&self.key, &next_env)?;
                atomic_write_file(&path, &encoded)?;
                final_etag = Some(sha256_hex(&encoded));
                pushed = true;
            }
        }

        let rev_after = store::current_revision(&self.store);
        {
            let mut c = self.cursor.lock().unwrap();
            c.last_etag = final_etag;
            c.last_synced_rev = rev_after;
        }
        Ok(SyncOutcome {
            skipped: false,
            pulled_objects: stats.pulled_objects,
            pulled_tombstones: stats.pulled_tombstones,
            pushed,
            revision: rev_after,
            active_path_hint: hint,
        })
    }

    fn apply_auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if let Some(ref user) = self.config.user {
            req.basic_auth(user, self.config.password.as_deref())
        } else {
            req
        }
    }

    async fn propfind_etag(&self, url: &str) -> Result<PropfindResult, String> {
        let method = Method::from_bytes(b"PROPFIND").unwrap();
        let body = r#"<?xml version="1.0" encoding="utf-8"?><propfind xmlns="DAV:"><prop><getetag/></prop></propfind>"#;
        let resp = self
            .apply_auth(
                self.client
                    .request(method, url)
                    .header("Depth", "0")
                    .header(header::CONTENT_TYPE, "application/xml; charset=utf-8")
                    .body(body),
            )
            .send()
            .await
            .map_err(|e| format!("upstream PROPFIND failed: {e}"))?;
        match resp.status() {
            StatusCode::NOT_FOUND => Ok(PropfindResult::NotFound),
            StatusCode::METHOD_NOT_ALLOWED | StatusCode::NOT_IMPLEMENTED => {
                Ok(PropfindResult::Unsupported)
            }
            s if s.is_success() || s == StatusCode::MULTI_STATUS => {
                let header_etag = resp
                    .headers()
                    .get(header::ETAG)
                    .and_then(|v| v.to_str().ok())
                    .map(|s| s.trim().to_string());
                let text = resp.text().await.unwrap_or_default();
                let etag = extract_dav_getetag(&text).or(header_etag);
                Ok(PropfindResult::Found(etag))
            }
            s => Err(format!("upstream PROPFIND returned HTTP {}", s.as_u16())),
        }
    }

    async fn resolve_webdav_target(&self) -> Result<(String, String, PropfindResult), String> {
        if let (Some(url), Some(hint)) = {
            let c = self.cursor.lock().unwrap();
            (c.resolved_url.clone(), c.active_path_hint.clone())
        } {
            let pf = self.propfind_etag(&url).await?;
            return Ok((url, hint, pf));
        }

        let candidates = webdav_candidates(&self.config.target);
        let mut first_candidate: Option<(String, String, PropfindResult)> = None;
        for (url, hint) in candidates {
            let pf = self.propfind_etag(&url).await?;
            match pf {
                PropfindResult::Found(_) => {
                    let mut c = self.cursor.lock().unwrap();
                    c.resolved_url = Some(url.clone());
                    c.active_path_hint = Some(hint.clone());
                    return Ok((url, hint, pf));
                }
                PropfindResult::Unsupported => {
                    let mut c = self.cursor.lock().unwrap();
                    c.resolved_url = Some(url.clone());
                    c.active_path_hint = Some(hint.clone());
                    return Ok((url, hint, PropfindResult::Unsupported));
                }
                PropfindResult::NotFound => {
                    if first_candidate.is_none() {
                        first_candidate = Some((url, hint, PropfindResult::NotFound));
                    }
                }
            }
        }
        let (url, hint, pf) = first_candidate.unwrap();
        let mut c = self.cursor.lock().unwrap();
        c.resolved_url = Some(url.clone());
        c.active_path_hint = Some(hint.clone());
        Ok((url, hint, pf))
    }

    async fn get_webdav(&self, url: &str) -> Result<Option<(Vec<u8>, Option<String>)>, String> {
        let resp = self
            .apply_auth(self.client.get(url))
            .send()
            .await
            .map_err(|e| format!("upstream GET failed: {e}"))?;
        match resp.status() {
            StatusCode::NOT_FOUND => Ok(None),
            s if s.is_success() => {
                let etag = resp
                    .headers()
                    .get(header::ETAG)
                    .and_then(|v| v.to_str().ok())
                    .map(|s| s.trim().to_string());
                let bytes = resp
                    .bytes()
                    .await
                    .map_err(|e| format!("upstream GET body failed: {e}"))?;
                Ok(Some((bytes.to_vec(), etag)))
            }
            s => Err(format!("upstream GET returned HTTP {}", s.as_u16())),
        }
    }

    async fn mkcol_parent(&self, file_url: &str) {
        let Some(parent) = parent_dir_url(file_url) else {
            return;
        };
        let method = Method::from_bytes(b"MKCOL").unwrap();
        let _ = self.apply_auth(self.client.request(method, &parent)).send().await;
    }

    async fn put_webdav(
        &self,
        url: &str,
        bytes: Vec<u8>,
        remote_exists: bool,
        etag: Option<&str>,
    ) -> Result<PutResult, String> {
        let mut tried_mkcol = false;
        loop {
            let mut req = self
                .apply_auth(self.client.put(url))
                .header(header::CONTENT_TYPE, "application/octet-stream")
                .body(bytes.clone());
            if let Some(tag) = etag {
                req = req.header(header::IF_MATCH, tag);
            } else if !remote_exists {
                req = req.header(header::IF_NONE_MATCH, "*");
            }
            let resp = req
                .send()
                .await
                .map_err(|e| format!("upstream PUT failed: {e}"))?;
            match resp.status() {
                StatusCode::PRECONDITION_FAILED => return Ok(PutResult::PreconditionFailed),
                StatusCode::NOT_FOUND | StatusCode::CONFLICT if !tried_mkcol => {
                    tried_mkcol = true;
                    self.mkcol_parent(url).await;
                    continue;
                }
                s if s.is_success() => {
                    let new_etag = resp
                        .headers()
                        .get(header::ETAG)
                        .and_then(|v| v.to_str().ok())
                        .map(|s| s.trim().to_string());
                    return Ok(PutResult::Written(new_etag));
                }
                s => return Err(format!("upstream PUT returned HTTP {}", s.as_u16())),
            }
        }
    }

    async fn sync_webdav(&self) -> Result<SyncOutcome, String> {
        let mut attempt = 0;
        loop {
            let local_rev_before = store::current_revision(&self.store);
            let (last_etag, last_synced_rev) = {
                let c = self.cursor.lock().unwrap();
                (c.last_etag.clone(), c.last_synced_rev)
            };

            let (url, hint, pf) = self.resolve_webdav_target().await?;
            let pf_etag = match &pf {
                PropfindResult::Found(e) => e.clone(),
                _ => None,
            };

            if attempt == 0 {
                if let (Some(ref prev), Some(ref cur)) = (&last_etag, &pf_etag) {
                    if etags_equal(prev, cur) && local_rev_before == last_synced_rev {
                        return Ok(SyncOutcome {
                            skipped: true,
                            pulled_objects: 0,
                            pulled_tombstones: 0,
                            pushed: false,
                            revision: local_rev_before,
                            active_path_hint: Some(hint),
                        });
                    }
                }
            }

            let (remote_exists, base_envelope, get_etag) = match pf {
                PropfindResult::NotFound => (false, None, None),
                _ => match self.get_webdav(&url).await? {
                    Some((bytes, etag)) => {
                        let env = decode_envelope(&self.key, &bytes)?;
                        (true, Some(env), etag)
                    }
                    None => (false, None, None),
                },
            };
            let effective_etag = pf_etag.or(get_etag);

            let stats = match base_envelope.as_ref() {
                Some(env) => store::merge_envelope(&self.store, env)?,
                None => MergeStats::default(),
            };
            if stats.pulled_objects > 0 || stats.pulled_tombstones > 0 {
                (self.invalidate_cb)();
            }

            let mut pushed = false;
            let mut final_etag = effective_etag.clone();
            if self.config.push_enabled {
                let (next_env, changed) =
                    store::export_merged_envelope(&self.store, base_envelope.as_ref())?;
                if changed {
                    let encoded = encode_envelope(&self.key, &next_env)?;
                    match self
                        .put_webdav(&url, encoded, remote_exists, effective_etag.as_deref())
                        .await?
                    {
                        PutResult::Written(new_etag) => {
                            pushed = true;
                            final_etag = new_etag;
                            if final_etag.is_none() {
                                if let Ok(PropfindResult::Found(tag)) = self.propfind_etag(&url).await {
                                    final_etag = tag;
                                }
                            }
                        }
                        PutResult::PreconditionFailed if attempt == 0 => {
                            attempt += 1;
                            continue;
                        }
                        PutResult::PreconditionFailed => {
                            return Err("upstream ETag precondition failed after retry (HTTP 412)".into());
                        }
                    }
                }
            }

            let rev_after = store::current_revision(&self.store);
            {
                let mut c = self.cursor.lock().unwrap();
                c.last_etag = final_etag;
                c.last_synced_rev = rev_after;
            }
            return Ok(SyncOutcome {
                skipped: false,
                pulled_objects: stats.pulled_objects,
                pulled_tombstones: stats.pulled_tombstones,
                pushed,
                revision: rev_after,
                active_path_hint: Some(hint),
            });
        }
    }
}

enum PutResult {
    Written(Option<String>),
    PreconditionFailed,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::{b64_encode, vault_encrypt, vault_key, EnvelopeObject, VaultEnvelope};
    use axum::{
        body::Bytes,
        extract::State,
        http::{HeaderMap, StatusCode},
        response::{IntoResponse, Response},
        routing::any,
        Router,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn make_encrypted_obj(key: &[u8; 32], obj_key: &str, plain: &str, updated_at: &str, rev: i64) -> EnvelopeObject {
        let hash = sha256_hex(plain.as_bytes());
        let sealed = vault_encrypt(key, plain.as_bytes()).unwrap();
        EnvelopeObject {
            key: obj_key.into(),
            revision: rev,
            content_hash: hash,
            payload: b64_encode(&sealed),
            updated_at: updated_at.into(),
            device_id: "desktop-test".into(),
        }
    }

    #[tokio::test]
    async fn file_upstream_bidirectional_merge_and_push() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!(
                "hivedock-vault-upstream-test-{}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
        std::fs::create_dir_all(&dir).unwrap();
        let file_path = dir.join("vault.amv");
        let key = vault_key("test-sync-pw");

        // Seed upstream envelope with an L3 document.
        let initial_env = VaultEnvelope {
            format: 1,
            revision: 5,
            objects: vec![make_encrypted_obj(&key, "l3:published", "desktop v1", "2026-12-20T00:00:00Z", 5)],
            tombstones: vec![],
        };
        std::fs::write(&file_path, encode_envelope(&key, &initial_env).unwrap()).unwrap();

        let store = Arc::new(store::open(":memory:").unwrap());
        let invalidated = Arc::new(AtomicUsize::new(0));
        let inv_cb = {
            let c = Arc::clone(&invalidated);
            Arc::new(move || {
                c.fetch_add(1, Ordering::SeqCst);
            })
        };
        let cfg = UpstreamConfig {
            kind: UpstreamKind::File,
            target: file_path.to_string_lossy().to_string(),
            user: None,
            password: None,
            interval_secs: 60,
            push_enabled: true,
        };
        let bridge = UpstreamBridge::new(cfg, store.clone(), key, inv_cb).unwrap();

        // 1. Pull merges desktop v1 into empty local store without pushing back.
        let out = bridge.sync_once().await.unwrap();
        assert_eq!(out.pulled_objects, 1);
        assert!(!out.pushed);
        assert!(!out.skipped);
        assert_eq!(invalidated.load(Ordering::SeqCst), 1);
        assert!(store::get_object(&store, "l3:published").is_some());

        // 2. Second sync with identical file and rev skips completely.
        let out2 = bridge.sync_once().await.unwrap();
        assert!(out2.skipped);

        // 3. Mobile writes a new memory locally -> sync pushes it back to vault.amv.
        let plain = r#"{"content":"mobile rule","memory_type":"constraint","updated_at":"2026-12-25T10:00:00Z"}"#;
        let sealed = vault_encrypt(&key, plain.as_bytes()).unwrap();
        store::put_object(
            &store,
            "l1-user:mob-1",
            0,
            sha256_hex(plain.as_bytes()),
            sealed,
            "2026-12-25T10:00:00Z",
            "cloud-mcp",
        )
        .unwrap();

        let out3 = bridge.sync_once().await.unwrap();
        assert!(out3.pushed);
        let decoded = decode_envelope(&key, &std::fs::read(&file_path).unwrap()).unwrap();
        assert_eq!(decoded.objects.len(), 2);
        assert!(decoded.objects.iter().any(|o| o.key == "l1-user:mob-1"));
        assert!(decoded.revision > initial_env.revision);

        let _ = std::fs::remove_dir_all(&dir);
    }

    struct MockWebDavState {
        data: Mutex<Option<(Vec<u8>, u64)>>,
        get_count: AtomicUsize,
        fail_first_put: Mutex<bool>,
    }

    async fn mock_webdav_handler(
        State(st): State<Arc<MockWebDavState>>,
        method: Method,
        headers: HeaderMap,
        body: Bytes,
    ) -> Response {
        match method.as_str() {
            "PROPFIND" => {
                let guard = st.data.lock().unwrap();
                match guard.as_ref() {
                    Some((_, ver)) => {
                        let xml = format!(
                            r#"<?xml version="1.0"?><D:multistatus xmlns:D="DAV:"><D:response><D:propstat><D:prop><D:getetag>"v{ver}"</D:getetag></D:prop></D:propstat></D:response></D:multistatus>"#
                        );
                        (StatusCode::MULTI_STATUS, xml).into_response()
                    }
                    None => StatusCode::NOT_FOUND.into_response(),
                }
            }
            "GET" => {
                st.get_count.fetch_add(1, Ordering::SeqCst);
                let guard = st.data.lock().unwrap();
                match guard.as_ref() {
                    Some((bytes, ver)) => (
                        StatusCode::OK,
                        [(header::ETAG, format!("\"v{ver}\""))],
                        bytes.clone(),
                    )
                        .into_response(),
                    None => StatusCode::NOT_FOUND.into_response(),
                }
            }
            "PUT" => {
                let mut fail = st.fail_first_put.lock().unwrap();
                let mut guard = st.data.lock().unwrap();
                if *fail {
                    *fail = false;
                    // Simulate concurrent desktop write updating ETag before this PUT lands.
                    if let Some((_, ver)) = guard.as_mut() {
                        *ver += 1;
                    }
                    return StatusCode::PRECONDITION_FAILED.into_response();
                }
                if let Some(if_match) = headers.get(header::IF_MATCH).and_then(|v| v.to_str().ok()) {
                    if let Some((_, ver)) = guard.as_ref() {
                        if !etags_equal(if_match, &format!("\"v{ver}\"")) {
                            return StatusCode::PRECONDITION_FAILED.into_response();
                        }
                    }
                }
                let next_ver = guard.as_ref().map(|(_, v)| v + 1).unwrap_or(1);
                *guard = Some((body.to_vec(), next_ver));
                (
                    StatusCode::CREATED,
                    [(header::ETAG, format!("\"v{next_ver}\""))],
                )
                    .into_response()
            }
            _ => StatusCode::METHOD_NOT_ALLOWED.into_response(),
        }
    }

    #[tokio::test]
    async fn webdav_upstream_pull_etag_skip_and_conditional_put_retry() {
        let key = vault_key("dav-pw");
        let initial_env = VaultEnvelope {
            format: 1,
            revision: 3,
            objects: vec![make_encrypted_obj(&key, "l3:published", "dav v1", "2026-12-20T00:00:00Z", 3)],
            tombstones: vec![],
        };
        let encoded = encode_envelope(&key, &initial_env).unwrap();
        let mock_state = Arc::new(MockWebDavState {
            data: Mutex::new(Some((encoded, 1))),
            get_count: AtomicUsize::new(0),
            fail_first_put: Mutex::new(true),
        });
        let app = Router::new()
            .route("/dav/baidu/HiveDock/vault.amv", any(mock_webdav_handler))
            .route("/dav/baidu/VibeAssistant/agent-manager/vault.amv", any(mock_webdav_handler))
            .with_state(mock_state.clone());

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let store = Arc::new(store::open(":memory:").unwrap());
        let cfg = UpstreamConfig {
            kind: UpstreamKind::WebDav,
            target: format!("http://{addr}/dav/baidu"),
            user: Some("u".into()),
            password: Some("p".into()),
            interval_secs: 60,
            push_enabled: true,
        };
        let bridge = UpstreamBridge::new(cfg, store.clone(), key, Arc::new(|| {})).unwrap();

        // 1. Pull succeeds and records ETag "v1".
        let o1 = bridge.sync_once().await.unwrap();
        assert_eq!(o1.pulled_objects, 1);
        assert_eq!(o1.active_path_hint.as_deref(), Some("HiveDock/vault.amv"));
        assert_eq!(mock_state.get_count.load(Ordering::SeqCst), 1);

        // 2. Unchanged ETag + unchanged rev skips GET completely.
        let o2 = bridge.sync_once().await.unwrap();
        assert!(o2.skipped);
        assert_eq!(mock_state.get_count.load(Ordering::SeqCst), 1);

        // 3. Local write triggers PUT; first PUT gets 412, retries once and succeeds!
        let plain = "dav-local-update";
        let sealed = vault_encrypt(&key, plain.as_bytes()).unwrap();
        store::put_object(
            &store,
            "l1-user:dav-1",
            0,
            sha256_hex(plain.as_bytes()),
            sealed,
            "2026-12-25T11:00:00Z",
            "cloud-mcp",
        )
        .unwrap();
        let o3 = bridge.sync_once().await.unwrap();
        assert!(o3.pushed);
        let stored_bytes = mock_state.data.lock().unwrap().as_ref().unwrap().0.clone();
        let decoded = decode_envelope(&key, &stored_bytes).unwrap();
        assert!(decoded.objects.iter().any(|o| o.key == "l1-user:dav-1"));

        server.abort();
    }
}
