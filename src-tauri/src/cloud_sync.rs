//! 云端记忆库（Cloud Memory Vault）客户端同步引擎。
//! 设计见 docs/16-cloud-memory-vault-design.md：本地 SQLite 权威、
//! 端到端 AES-256-GCM 加密、CAS 修订号仲裁、`updated_at` 较新者胜出。
//!
//! 两种传输形态：
//!   - `server`：自建 REST 服务端，逐对象 CAS PUT（`If-Match` 修订号）。
//!   - `webdav` / `s3` / `baidu`：整库打成一个加密信封文件（见 `vault_remote`），
//!     条件写回，冲突仍在本地按对象裁决。

use serde::{Deserialize, Serialize};
use tauri::{Emitter, State};

use crate::telemetry_store::{CloudMemoryDomainLink, CloudSyncConflict, TelemetryStore};
use crate::vault_remote::{RemoteConfig, RemoteKind};

const SETTING_URL: &str = "cloud_vault.url";
const SETTING_PAT: &str = "cloud_vault.pat";
const SETTING_MCP_URL: &str = "cloud_vault.mcp_url";
const SETTING_MCP_PAT: &str = "cloud_vault.mcp_pat";
const SETTING_MCP_OAUTH_CLIENT_ID: &str = "cloud_vault.mcp_oauth_client_id";
const SETTING_MCP_OAUTH_CLIENT_SECRET: &str = "cloud_vault.mcp_oauth_client_secret";
/// 同步目标：`server` / `webdav` / `s3` / `baidu`。缺省按 `server` 处理。
const SETTING_KIND: &str = "cloud_vault.kind";
/// WebDAV 用户名 / S3 Access Key ID。
const SETTING_USER: &str = "cloud_vault.user";
const SETTING_ENDPOINT: &str = "cloud_vault.endpoint";
const SETTING_REGION: &str = "cloud_vault.region";
const SETTING_PATH_STYLE: &str = "cloud_vault.path_style";
/// 已保存的凭据属于哪种目标。凭据只在目标一致时沿用：否则换到 WebDAV 时会拿
/// 自建服务端的 PAT 去当坚果云密码，既连不上，又把旧凭据发给了另一个服务器。
const SETTING_CRED_KIND: &str = "cloud_vault.cred_kind";
const SETTING_ENABLED: &str = "cloud_vault.enabled";
/// 模型配置（连接、Key、决策/语义模型）是否随云端记忆库同步。默认关闭。
const SETTING_SYNC_MODELS: &str = "cloud_vault.sync_models";
const MODEL_CONFIG_KEY: &str = "model-config:shared";
const USAGE_PRICING_KEY: &str = "usage-pricing:shared";
const SETTING_DEVICE_ID: &str = "cloud_vault.device_id";
const SETTING_LAST_SYNC: &str = "cloud_vault.last_sync";
const SETTING_PASSWORD: &str = "cloud_vault.password";
const SETTING_AUTO_INTERVAL_MIN: &str = "cloud_vault.auto_interval_min";
const SETTING_LAST_AUTO_SYNC: &str = "cloud_vault.last_auto_sync";
/// A single server-wide cursor.  It must not be derived from per-object CAS
/// revisions: a local write can have a later revision than an unseen remote
/// object, which would otherwise make that remote object invisible forever.
const SETTING_PULL_CURSOR: &str = "cloud_vault.pull_cursor";
/// 备份恢复后轮换掉的设备身份：为新身份让路，并发布空聚合清理对端旧镜像。
const SETTING_RETIRED_DEVICES: &str = "cloud_vault.retired_devices";

const SYNC_LAYERS: [&str; 2] = ["l3", "l2"];
const DOMAIN_CATALOG_KEY: &str = "memory-domains:registry";

mod crypto;
mod envelope;
mod server_sync;
#[cfg(test)]
mod tests;

pub(crate) use crypto::{b64_decode, b64_encode, vault_decrypt, vault_encrypt};
use crypto::{sha256_hex, vault_key};
use envelope::*;
use server_sync::*;

// ---------- 类型 ----------

#[derive(Serialize)]
pub struct CloudSyncReport {
    pub pushed: u32,
    pub pulled: u32,
    pub skipped: u32,
    pub conflicts: u32,
    pub usage_imported: u32,
    pub errors: Vec<String>,
}

#[derive(Serialize)]
pub struct CloudVaultSettingsView {
    /// `server` / `webdav` / `s3` / `baidu`。
    pub kind: String,
    pub url: String,
    pub user: String,
    /// 自建服务端 PAT / WebDAV 密码 / S3 Secret 是否已保存（永不回传明文）。
    pub pat_set: bool,
    pub password_set: bool,
    pub endpoint: String,
    pub region: String,
    pub path_style: bool,
    pub enabled: bool,
    pub auto_interval_min: i64,
    pub sync_models: bool,
    pub mcp_url: String,
    pub mcp_pat_set: bool,
    pub mcp_oauth_client_id: String,
    pub mcp_oauth_client_secret_set: bool,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct CloudMobileCredentials {
    pub mcp_url: Option<String>,
    pub rest_context_url: Option<String>,
    pub oauth_client_id: Option<String>,
    pub oauth_client_secret: Option<String>,
    pub pat: Option<String>,
}

#[derive(Serialize)]
pub struct CloudVaultStatus {
    pub configured: bool,
    pub enabled: bool,
    pub kind: String,
    pub host: Option<String>,
    pub base_url: Option<String>,
    pub mcp_base_url: Option<String>,
    pub dirty: u32,
    pub conflicts: u32,
    pub last_sync_at: Option<String>,
    pub last_report: Option<String>,
    pub auto_interval_min: i64,
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CloudProbeStepStatus {
    Ok,
    Warn,
    Error,
    Skipped,
}

#[derive(Serialize, Clone, Debug)]
pub struct CloudProbeStep {
    pub id: String,
    pub status: CloudProbeStepStatus,
    pub detail: Option<String>,
}

#[derive(Serialize, Clone, Debug)]
pub struct CloudMcpProbe {
    /// "unconfigured" | "disabled" | "unsupported" | "zero_knowledge" | "online" | "auth_error" | "offline"
    pub state: String,
    pub endpoint: Option<String>,
    pub server_name: Option<String>,
    pub server_version: Option<String>,
    pub protocol_version: Option<String>,
    pub latency_ms: Option<u64>,
    pub tools: Vec<String>,
    pub error: Option<String>,
    pub semantic_search_enabled: Option<bool>,
    pub oauth_enabled: Option<bool>,
}

#[derive(Serialize, Clone, Debug)]
pub struct CloudVaultProbeResult {
    pub state: String,
    pub kind: String,
    pub host: Option<String>,
    pub base_url: Option<String>,
    pub latency_ms: Option<u64>,
    pub server_version: Option<String>,
    pub cloud_mcp_enabled: Option<bool>,
    pub cloud_mcp_decrypt_ok: Option<bool>,
    pub checked_at: String,
    pub error: Option<String>,
    pub steps: Vec<CloudProbeStep>,
    pub mcp: CloudMcpProbe,
}

#[derive(Default)]
pub(crate) struct CloudProbeOverrides {
    pub kind: Option<String>,
    pub url: Option<String>,
    pub user: Option<String>,
    pub pat: Option<String>,
    pub endpoint: Option<String>,
    pub region: Option<String>,
    pub path_style: Option<bool>,
    pub mcp_url: Option<String>,
    pub mcp_pat: Option<String>,
    pub include_disabled: bool,
    pub lightweight: bool,
}

#[derive(Serialize)]
pub struct CloudVaultExport {
    pub path: String,
    pub bytes: u64,
    pub objects: u32,
    pub tombstones: u32,
    pub usage_objects: u32,
}

#[derive(Serialize, Deserialize, Clone)]
struct RemoteObject {
    key: String,
    revision: i64,
    content_hash: String,
    payload: String,
    updated_at: String,
    #[allow(dead_code)]
    device_id: String,
}

#[derive(Serialize, Deserialize, Clone)]
struct RemoteTombstone {
    key: String,
    #[serde(default)]
    revision: i64,
    deleted_at: String,
}

/// WebDAV / S3 上的整库信封：所有对象 + 墓碑 + 信封级修订号。
/// 信封本身在上传前整体加密，服务端只持有密文。
#[derive(Serialize, Deserialize, Default, Clone)]
struct VaultEnvelope {
    format: u32,
    revision: i64,
    #[serde(default)]
    objects: Vec<RemoteObject>,
    #[serde(default)]
    tombstones: Vec<RemoteTombstone>,
}

const ENVELOPE_FORMAT: u32 = 1;
/// 信封文件头：用于把「不是本应用的文件 / 口令错误」和「文件损坏」区分开。
const ENVELOPE_MAGIC: &[u8; 8] = b"AMVAULT1";

#[derive(Deserialize)]
struct RemoteList {
    objects: Vec<RemoteObject>,
    #[serde(default)]
    tombstones: Vec<RemoteTombstone>,
    #[allow(dead_code)]
    revision: i64,
}

/// 自定义 L1 的云端载荷；旧载荷缺少可选字段时按旧语义处理。
#[derive(Serialize, Deserialize, Clone)]
struct L1Payload {
    content: String,
    memory_type: String,
    updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    domains: Option<Vec<CloudMemoryDomainLink>>,
    /// 原始事件时间与创建时间：编辑只改 updated_at，二者不再被编辑时间顶替。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    event_time: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    created_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pinned: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<String>,
}

fn local_l1_payload(
    store: &TelemetryStore,
    item: &crate::telemetry_store::LocalMemorySnapshot,
) -> Result<L1Payload, String> {
    let pinned = store
        .find_l1_memory_by_id(&item.id)
        .ok()
        .flatten()
        .map(|(_, _, p)| p)
        .filter(|&p| p);
    let source = (item.source != "user" && !item.source.is_empty()).then(|| item.source.clone());
    Ok(L1Payload {
        content: item.memory.clone(),
        memory_type: item.memory_type.clone(),
        updated_at: item.updated_at.clone(),
        domains: Some(store.cloud_l1_domains(&item.id)?),
        event_time: item.event_time.clone(),
        created_at: Some(item.created_at.clone()),
        pinned,
        source,
    })
}

/// Compare against the stored schema: adding domains on upgrade is not a local
/// edit. Once the baseline contains domains, tag changes participate normally.
fn l1_matches_known_hash(
    store: &TelemetryStore,
    key: &str,
    payload: &L1Payload,
    known_hash: Option<&str>,
) -> Result<bool, String> {
    let Some(known_hash) = known_hash else {
        return Ok(false);
    };
    let plain = serde_json::to_vec(payload).map_err(|error| error.to_string())?;
    if sha256_hex(&plain) == known_hash {
        return Ok(true);
    }
    let Some(baseline) = store.cloud_sync_snapshot_content(key)? else {
        return Ok(false);
    };
    let baseline: serde_json::Value =
        serde_json::from_str(&baseline).map_err(|error| error.to_string())?;
    if !baseline.is_object() {
        return Ok(false);
    }
    let baseline_has_domains = baseline.get("domains").is_some();
    let baseline_has_times = baseline.get("created_at").is_some();
    let baseline_has_pinned = baseline.get("pinned").is_some();
    let baseline_has_source = baseline.get("source").is_some();
    // Upgrade-only additions (tags, original timestamps, pinned, source) must not
    // read as local edits. Nonempty local tags were never tracked by a tag-less
    // baseline, so they stay protected through conflict review.
    if !baseline_has_domains && payload.domains.as_ref().is_some_and(|domains| !domains.is_empty()) {
        return Ok(false);
    }
    let mut legacy = payload.clone();
    let mut adjusted = false;
    if !baseline_has_domains && legacy.domains.is_some() {
        legacy.domains = None;
        adjusted = true;
    }
    if !baseline_has_times && (legacy.event_time.is_some() || legacy.created_at.is_some()) {
        legacy.event_time = None;
        legacy.created_at = None;
        adjusted = true;
    }
    if !baseline_has_pinned && legacy.pinned.is_some() {
        legacy.pinned = None;
        adjusted = true;
    }
    if !baseline_has_source && legacy.source.is_some() {
        legacy.source = None;
        adjusted = true;
    }
    if baseline_has_source && legacy.source.is_none() {
        if let Some(base_source) = baseline.get("source").and_then(|v| v.as_str()) {
            legacy.source = Some(base_source.to_string());
            adjusted = true;
        }
    }
    if !adjusted {
        return Ok(false);
    }
    let plain = serde_json::to_vec(&legacy).map_err(|error| error.to_string())?;
    Ok(sha256_hex(&plain) == known_hash)
}

#[derive(Serialize)]
struct PutBody<'a> {
    content_hash: &'a str,
    payload: String,
    updated_at: String,
    device_id: String,
}

// ---------- 配置 ----------

/// 一次同步所需的全部配置：远端目标与凭据、同步密码、开关。
struct VaultConfig {
    remote: RemoteConfig,
    enabled: bool,
    password: String,
    sync_models: bool,
    mcp_url: String,
    mcp_pat: String,
    mcp_oauth_client_id: String,
    mcp_oauth_client_secret: String,
}

fn vault_config(store: &TelemetryStore) -> Result<VaultConfig, String> {
    // Take one snapshot. A scheduled run must not pair an old destination with
    // credentials from settings saved by the UI between two separate reads.
    let values = {
        let conn = store.conn.lock().map_err(|_| "云端同步设置已锁定")?;
        let mut stmt = conn.prepare_cached("SELECT setting_key, value_json FROM app_settings
            WHERE setting_key IN (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)").map_err(|e| e.to_string())?;
        let rows = stmt.query_map(rusqlite::params![SETTING_KIND, SETTING_CRED_KIND, SETTING_URL,
            SETTING_USER, SETTING_PAT, SETTING_ENDPOINT, SETTING_REGION, SETTING_PATH_STYLE,
            SETTING_ENABLED, SETTING_PASSWORD, SETTING_SYNC_MODELS, SETTING_MCP_URL, SETTING_MCP_PAT,
            SETTING_MCP_OAUTH_CLIENT_ID, SETTING_MCP_OAUTH_CLIENT_SECRET], |row| {
                let raw: String = row.get(1)?;
                Ok((row.get::<_, String>(0)?, serde_json::from_str::<serde_json::Value>(&raw).unwrap_or_default()))
            }).map_err(|e| e.to_string())?;
        rows.collect::<Result<std::collections::HashMap<_, _>, _>>().map_err(|e| e.to_string())?
    };
    let text = |key: &str| values.get(key).and_then(|v| v.as_str()).unwrap_or_default();
    let flag = |key: &str| values.get(key).and_then(|v| v.as_bool()).unwrap_or(false);
    let kind = RemoteKind::parse(text(SETTING_KIND));
    // Missing cred_kind in older installations means a self-hosted server.
    let saved_for = RemoteKind::parse(text(SETTING_CRED_KIND));
    let remote = if kind == RemoteKind::Baidu {
        RemoteConfig { kind, ..Default::default() }
    } else {
        RemoteConfig {
            kind,
            url: text(SETTING_URL).into(),
            user: crate::llm::decrypt_api_key(text(SETTING_USER)),
            credential: if saved_for == kind { crate::llm::decrypt_api_key(text(SETTING_PAT)) } else { String::new() },
            endpoint: text(SETTING_ENDPOINT).into(),
            region: text(SETTING_REGION).into(),
            path_style: flag(SETTING_PATH_STYLE),
        }
    };
    Ok(VaultConfig {
        remote,
        enabled: flag(SETTING_ENABLED),
        password: crate::llm::decrypt_api_key(text(SETTING_PASSWORD)),
        sync_models: flag(SETTING_SYNC_MODELS),
        mcp_url: text(SETTING_MCP_URL).into(),
        mcp_pat: crate::llm::decrypt_api_key(text(SETTING_MCP_PAT)),
        mcp_oauth_client_id: crate::llm::decrypt_api_key(text(SETTING_MCP_OAUTH_CLIENT_ID)),
        mcp_oauth_client_secret: crate::llm::decrypt_api_key(text(SETTING_MCP_OAUTH_CLIENT_SECRET)),
    })
}

fn device_id(store: &TelemetryStore) -> String {
    if let Some(id) = store.app_setting_get::<String>(SETTING_DEVICE_ID) {
        if !id.is_empty() {
            return id;
        }
    }
    let machine = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "device".to_string());
    let mut raw = [0u8; 4];
    use aes_gcm::aead::{rand_core::RngCore, OsRng};
    OsRng.fill_bytes(&mut raw);
    let suffix: String = raw.iter().map(|b| format!("{:02x}", b)).collect();
    let id = format!("{machine}-{suffix}");
    let _ = store.app_setting_set(SETTING_DEVICE_ID, &id);
    id
}

/// 退休身份的三个单写者对象都已是空版本（或不存在）时，从名单中移除。
fn prune_retired_devices(store: &TelemetryStore, written: &VaultEnvelope) {
    let retired = retired_devices(store);
    if retired.is_empty() {
        return;
    }
    let empty_hash = sha256_hex(b"[]");
    let remaining: Vec<String> = retired
        .into_iter()
        .filter(|suffix| {
            let safe = suffix.replace(':', "-");
            !["l1-auto-agg", "user-state", "tag-overrides"].iter().all(|prefix| {
                match written.objects.iter().find(|object| object.key == format!("{prefix}:{safe}")) {
                    None => true,
                    Some(object) => object.content_hash == empty_hash,
                }
            })
        })
        .collect();
    let _ = store.app_setting_set(SETTING_RETIRED_DEVICES, &remaining);
}

fn retired_devices(store: &TelemetryStore) -> Vec<String> {
    store
        .app_setting_get::<Vec<String>>(SETTING_RETIRED_DEVICES)
        .unwrap_or_default()
}

/// 跨设备恢复（ZIP 导入）会连设备身份一起复制。若原机仍在同步，两台机器会
/// 争用同一个单写者聚合对象。恢复后轮换身份：旧身份进入退休名单，由本轮
/// 同步发布空聚合，让对端清理旧镜像；本机记忆以新身份重新发布。
pub fn retire_cloud_device_identity(store: &TelemetryStore) -> Result<(), String> {
    let current = device_id(store);
    let mut retired = retired_devices(store);
    if !retired.contains(&current) {
        retired.push(current);
    }
    store.app_setting_set(SETTING_RETIRED_DEVICES, &retired)?;
    store.app_setting_set(SETTING_DEVICE_ID, &String::new())?;
    // 新身份从零开始对齐水位，否则旧水位会让首轮推送被「哈希未变」短路。
    for pattern in ["l1-auto-agg:%", "user-state:%", "tag-overrides:%"] {
        store.clear_cloud_sync_meta_like(pattern)?;
    }
    Ok(())
}

fn http_client() -> reqwest::blocking::Client {
    crate::network_proxy::blocking_builder()
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .expect("failed to build http client")
}

// ---------- Tauri 命令 ----------

#[tauri::command]
pub async fn cloud_vault_get_settings(
    telemetry: State<'_, TelemetryStore>,
) -> Result<CloudVaultSettingsView, String> {
    let store = telemetry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let config = vault_config(&store)?;
        Ok(CloudVaultSettingsView {
            kind: config.remote.kind.as_str().to_string(),
            url: config.remote.url,
            user: config.remote.user,
            pat_set: !config.remote.credential.is_empty(),
            password_set: !config.password.is_empty(),
            endpoint: config.remote.endpoint,
            region: config.remote.region,
            path_style: config.remote.path_style,
            enabled: config.enabled,
            auto_interval_min: store
                .app_setting_get_readonly::<i64>(SETTING_AUTO_INTERVAL_MIN)
                .unwrap_or(0),
            sync_models: config.sync_models,
            mcp_url: config.mcp_url,
            mcp_pat_set: !config.mcp_pat.is_empty(),
            mcp_oauth_client_id: config.mcp_oauth_client_id,
            mcp_oauth_client_secret_set: !config.mcp_oauth_client_secret.is_empty(),
        })
    }).await.map_err(|error| error.to_string())?
}

fn non_empty_trimmed(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn resolve_mobile_credentials(config: &VaultConfig) -> CloudMobileCredentials {
    let base_url = if config.remote.kind == RemoteKind::Server {
        normalized_mcp_base(&config.remote.url)
    } else {
        normalized_mcp_base(&config.mcp_url)
    };
    let Some(base) = base_url else {
        return CloudMobileCredentials {
            mcp_url: None,
            rest_context_url: None,
            oauth_client_id: None,
            oauth_client_secret: None,
            pat: None,
        };
    };
    let pat = if config.remote.kind == RemoteKind::Server {
        non_empty_trimmed(&config.remote.credential)
    } else {
        non_empty_trimmed(&config.mcp_pat)
    };
    CloudMobileCredentials {
        mcp_url: Some(format!("{base}/mcp")),
        rest_context_url: Some(format!("{base}/memory/context?format=markdown")),
        oauth_client_id: non_empty_trimmed(&config.mcp_oauth_client_id),
        oauth_client_secret: non_empty_trimmed(&config.mcp_oauth_client_secret),
        pat,
    }
}

async fn fetch_server_oauth_credentials(
    client: &reqwest::Client,
    base_url: &str,
    pat: &str,
) -> Option<(Option<String>, Option<String>)> {
    let url = format!("{}/oauth/client-credentials", base_url.trim_end_matches('/'));
    let resp = client
        .get(&url)
        .header(reqwest::header::AUTHORIZATION, format!("Bearer {pat}"))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body: serde_json::Value = resp.json().await.ok()?;
    let client_id = body.get("client_id").and_then(|v| v.as_str()).and_then(non_empty_trimmed);
    let client_secret = body.get("client_secret").and_then(|v| v.as_str()).and_then(non_empty_trimmed);
    Some((client_id, client_secret))
}

async fn load_mobile_credentials_with_client(
    store: TelemetryStore,
    client: &reqwest::Client,
) -> Result<CloudMobileCredentials, String> {
    let read_store = store.clone();
    let (base_url, pat, stored_id, stored_secret, mut creds) =
        tauri::async_runtime::spawn_blocking(move || {
            let config = vault_config(&read_store)?;
            let base_url = if config.remote.kind == RemoteKind::Server {
                normalized_mcp_base(&config.remote.url)
            } else {
                normalized_mcp_base(&config.mcp_url)
            };
            let pat = base_url.as_ref().and_then(|_| {
                if config.remote.kind == RemoteKind::Server {
                    non_empty_trimmed(&config.remote.credential)
                } else {
                    non_empty_trimmed(&config.mcp_pat)
                }
            });
            let creds = resolve_mobile_credentials(&config);
            Ok::<_, String>((
                base_url,
                pat,
                config.mcp_oauth_client_id,
                config.mcp_oauth_client_secret,
                creds,
            ))
        })
        .await
        .map_err(|error| error.to_string())??;

    if let (Some(base), Some(token)) = (base_url, pat) {
        if let Some((srv_id, srv_secret)) = fetch_server_oauth_credentials(client, &base, &token).await {
            let mut updates: Vec<(&'static str, String)> = Vec::new();
            if let Some(id) = srv_id {
                if id != stored_id.trim() {
                    updates.push((SETTING_MCP_OAUTH_CLIENT_ID, id.clone()));
                }
                creds.oauth_client_id = Some(id);
            }
            if let Some(sec) = srv_secret {
                if sec != stored_secret.trim() {
                    updates.push((SETTING_MCP_OAUTH_CLIENT_SECRET, sec.clone()));
                }
                creds.oauth_client_secret = Some(sec);
            }
            if !updates.is_empty() {
                let write_store = store.clone();
                let _ = tauri::async_runtime::spawn_blocking(move || {
                    for (key, plain) in updates {
                        if let Ok(sealed) = crate::llm::encrypt_api_key(&plain) {
                            let _ = write_store.app_setting_set(key, &sealed);
                        }
                    }
                })
                .await;
            }
        }
    }
    Ok(creds)
}

#[tauri::command]
pub async fn cloud_vault_get_mobile_credentials(
    telemetry: State<'_, TelemetryStore>,
) -> Result<CloudMobileCredentials, String> {
    let client = crate::network_proxy::builder()
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .map_err(|e| e.to_string())?;
    load_mobile_credentials_with_client(telemetry.inner().clone(), &client).await
}

fn oauth_settings_updates(
    stored_client_id: &str,
    client_id: Option<String>,
    client_secret: Option<String>,
) -> Result<Vec<(&'static str, serde_json::Value)>, String> {
    let mut fields = Vec::new();
    match client_id {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                fields.push((SETTING_MCP_OAUTH_CLIENT_ID, serde_json::json!("")));
                fields.push((SETTING_MCP_OAUTH_CLIENT_SECRET, serde_json::json!("")));
                return Ok(fields);
            }
            fields.push((
                SETTING_MCP_OAUTH_CLIENT_ID,
                serde_json::json!(crate::llm::encrypt_api_key(trimmed)?),
            ));
            let same_client = trimmed == stored_client_id.trim();
            if let Some(sec) = client_secret {
                let sec_trimmed = sec.trim();
                if !sec_trimmed.is_empty() {
                    fields.push((
                        SETTING_MCP_OAUTH_CLIENT_SECRET,
                        serde_json::json!(crate::llm::encrypt_api_key(sec_trimmed)?),
                    ));
                } else if !same_client {
                    fields.push((SETTING_MCP_OAUTH_CLIENT_SECRET, serde_json::json!("")));
                }
            } else if !same_client {
                fields.push((SETTING_MCP_OAUTH_CLIENT_SECRET, serde_json::json!("")));
            }
        }
        None => {
            if let Some(sec) = client_secret {
                let sec_trimmed = sec.trim();
                if !sec_trimmed.is_empty() {
                    fields.push((
                        SETTING_MCP_OAUTH_CLIENT_SECRET,
                        serde_json::json!(crate::llm::encrypt_api_key(sec_trimmed)?),
                    ));
                }
            }
        }
    }
    Ok(fields)
}

fn normalized_mcp_base(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    normalize_server_url(trimmed).ok().map(|(_, base)| base)
}

fn mcp_settings_updates(
    stored_url: &str,
    mcp_url: Option<String>,
    mcp_pat: Option<String>,
) -> Result<Vec<(&'static str, serde_json::Value)>, String> {
    let mut fields = Vec::new();
    let effective_url = match mcp_url {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                fields.push((SETTING_MCP_URL, serde_json::json!("")));
                fields.push((SETTING_MCP_PAT, serde_json::json!("")));
                return Ok(fields);
            }
            let normalized = normalize_server_url(trimmed)?.1;
            fields.push((SETTING_MCP_URL, serde_json::json!(normalized)));
            Some(normalized)
        }
        None => normalized_mcp_base(stored_url),
    };
    let same_mcp_host = match (&effective_url, normalized_mcp_base(stored_url)) {
        (Some(a), Some(b)) => a == &b,
        _ => false,
    };
    if let Some(pat) = mcp_pat {
        let trimmed = pat.trim();
        if !trimmed.is_empty() {
            fields.push((
                SETTING_MCP_PAT,
                serde_json::json!(crate::llm::encrypt_api_key(trimmed)?),
            ));
        } else if !same_mcp_host {
            fields.push((SETTING_MCP_PAT, serde_json::json!("")));
        }
    } else if !same_mcp_host && effective_url.is_some() {
        fields.push((SETTING_MCP_PAT, serde_json::json!("")));
    }
    Ok(fields)
}

#[tauri::command]
pub fn cloud_vault_save_settings(
    telemetry: State<'_, TelemetryStore>,
    kind: Option<String>,
    url: String,
    user: Option<String>,
    pat: Option<String>,
    password: Option<String>,
    endpoint: Option<String>,
    region: Option<String>,
    path_style: Option<bool>,
    auto_interval_min: i64,
    enabled: bool,
    sync_models: Option<bool>,
    mcp_url: Option<String>,
    mcp_pat: Option<String>,
    mcp_oauth_client_id: Option<String>,
    mcp_oauth_client_secret: Option<String>,
) -> Result<(), String> {
    let kind = resolve_kind(kind, &url, RemoteKind::Server);
    let stored_cfg = vault_config(&telemetry)?;
    let stored = stored_cfg.remote;
    let mut fields = vec![
        (SETTING_KIND, serde_json::json!(kind.as_str())),
        (SETTING_ENABLED, serde_json::json!(enabled)),
        (SETTING_AUTO_INTERVAL_MIN, serde_json::json!(auto_interval_min.clamp(0, 1440))),
    ];
    if kind == RemoteKind::Baidu {
        if enabled && !crate::baidu_gateway::setup()?.ready {
            return Err("请先在本机完成百度网盘部署".into());
        }
    } else {
        let allow_reuse = same_destination(&stored, kind, &url, user.as_deref(), endpoint.as_deref());
        if !allow_reuse && kind == stored.kind && !stored.credential.is_empty() && pat.is_none() {
            return Err("地址或账号已更换，请重新填写该目标的访问凭据后保存".into());
        }
        let fallback = || (!allow_reuse).then(String::new);
        let stored_url = if kind == RemoteKind::Server && !url.trim().is_empty() {
            normalize_server_url(&url)?.1
        } else {
            url.trim().trim_end_matches('/').to_string()
        };
        fields.push((SETTING_URL, serde_json::json!(stored_url)));
        if let Some(value) = user.or_else(fallback) {
            fields.push((SETTING_USER, serde_json::json!(crate::llm::encrypt_api_key(&value)?)));
        }
        if let Some(value) = pat.or_else(fallback) {
            fields.push((SETTING_PAT, serde_json::json!(crate::llm::encrypt_api_key(&value)?)));
            fields.push((SETTING_CRED_KIND, serde_json::json!(kind.as_str())));
        }
        if let Some(value) = endpoint.or_else(fallback) {
            fields.push((SETTING_ENDPOINT, serde_json::json!(value.trim())));
        }
        if let Some(value) = region.or_else(fallback) {
            fields.push((SETTING_REGION, serde_json::json!(value.trim())));
        }
        if let Some(value) = path_style.or_else(|| (!allow_reuse).then_some(false)) {
            fields.push((SETTING_PATH_STYLE, serde_json::json!(value)));
        }
    }
    if let Some(value) = password {
        fields.push((SETTING_PASSWORD, serde_json::json!(crate::llm::encrypt_api_key(&value)?)));
    }
    if let Some(value) = sync_models {
        fields.push((SETTING_SYNC_MODELS, serde_json::json!(value)));
    }
    fields.extend(mcp_settings_updates(&stored_cfg.mcp_url, mcp_url, mcp_pat)?);
    fields.extend(oauth_settings_updates(
        &stored_cfg.mcp_oauth_client_id,
        mcp_oauth_client_id,
        mcp_oauth_client_secret,
    )?);
    // Publish the selected target and its credentials together to the scheduler.
    let mut conn = telemetry.conn.lock().map_err(|_| "云端同步设置已锁定")?;
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let now = chrono::Utc::now().to_rfc3339();
    for (key, value) in fields {
        tx.execute("INSERT INTO app_settings(setting_key, value_json, updated_at) VALUES (?1, ?2, ?3)
            ON CONFLICT(setting_key) DO UPDATE SET value_json=excluded.value_json, updated_at=excluded.updated_at",
            rusqlite::params![key, value.to_string(), now]).map_err(|e| e.to_string())?;
    }
    tx.commit().map_err(|e| e.to_string())
}

/// 表单没给 kind 时按地址前缀推断：`s3://` 是 S3，其余沿用已保存的类型。
fn resolve_kind(kind: Option<String>, url: &str, fallback: RemoteKind) -> RemoteKind {
    match kind.map(|value| value.trim().to_ascii_lowercase()) {
        Some(value) if !value.is_empty() => RemoteKind::parse(&value),
        _ => {
            if url.trim().to_ascii_lowercase().starts_with("s3://") {
                RemoteKind::S3
            } else {
                fallback
            }
        }
    }
}

// A blank password may only be reused for the same service, address and account.
fn same_destination(stored: &RemoteConfig, kind: RemoteKind, url: &str, user: Option<&str>, endpoint: Option<&str>) -> bool {
    let url_matches = if kind == RemoteKind::Server {
        match (normalize_server_url(url), normalize_server_url(&stored.url)) {
            (Ok((_, a)), Ok((_, b))) => a == b,
            _ => url.trim().trim_end_matches('/') == stored.url.trim().trim_end_matches('/'),
        }
    } else {
        url.trim().trim_end_matches('/') == stored.url.trim().trim_end_matches('/')
    };
    kind == stored.kind && kind != RemoteKind::Baidu
        && url_matches
        && user.is_none_or(|v| v.trim() == stored.user.trim())
        && (kind != RemoteKind::S3 || endpoint.is_none_or(|v|
            v.trim().trim_end_matches('/') == stored.endpoint.trim().trim_end_matches('/')))
}

/// 表单里留空的字段沿用已保存的值，避免每次保存都要重填密码。
fn merge_field(given: Option<String>, stored: String) -> String {
    match given {
        Some(value) => {
            let value = value.trim().to_string();
            if value.is_empty() {
                stored
            } else {
                value
            }
        }
        None => stored,
    }
}

fn format_host_port(url: &reqwest::Url) -> Option<String> {
    let host = url.host_str()?;
    Some(match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    })
}

fn normalize_server_url(raw: &str) -> Result<(String, String), String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|_| "服务端地址格式无效：请以 http:// 或 https:// 开头".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("服务端地址格式无效：请以 http:// 或 https:// 开头".to_string());
    }
    let host_port = format_host_port(&parsed)
        .ok_or_else(|| "服务端地址缺少主机名".to_string())?;
    let mut clean_path = parsed.path().trim_end_matches('/');
    loop {
        let lower = clean_path.to_ascii_lowercase();
        if lower.ends_with("/mcp") {
            clean_path = clean_path[..clean_path.len() - 4].trim_end_matches('/');
        } else if lower.ends_with("/health") {
            clean_path = clean_path[..clean_path.len() - 7].trim_end_matches('/');
        } else {
            break;
        }
    }
    let base = if clean_path.is_empty() {
        format!("{}://{host_port}", parsed.scheme())
    } else {
        format!("{}://{host_port}{clean_path}", parsed.scheme())
    };
    Ok((host_port, base))
}

/// Extract a credential-free host label and (for `server` mode only) a
/// sanitized base URL suitable for display and mobile endpoint copy boxes.
fn sanitize_url_host(
    kind: RemoteKind,
    raw_url: &str,
    endpoint: &str,
) -> (Option<String>, Option<String>) {
    let trimmed = raw_url.trim().trim_end_matches('/');
    match kind {
        RemoteKind::Baidu => (Some("Baidu Netdisk (OpenList)".to_string()), None),
        RemoteKind::S3 => {
            if trimmed.is_empty() {
                return (None, None);
            }
            let bucket = reqwest::Url::parse(trimmed)
                .ok()
                .filter(|u| u.scheme().eq_ignore_ascii_case("s3"))
                .and_then(|u| u.host_str().map(str::to_string))
                .or_else(|| {
                    trimmed
                        .strip_prefix("s3://")
                        .and_then(|rest| rest.split('/').next())
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                });
            let ep_host = reqwest::Url::parse(endpoint.trim())
                .ok()
                .and_then(|u| format_host_port(&u));
            let label = match (bucket, ep_host) {
                (Some(b), Some(h)) => Some(format!("{b} @ {h}")),
                (Some(b), None) => Some(b),
                (None, Some(h)) => Some(h),
                (None, None) => None,
            };
            (label, None)
        }
        RemoteKind::WebDav => {
            let host = reqwest::Url::parse(trimmed)
                .ok()
                .and_then(|u| format_host_port(&u));
            (host, None)
        }
        RemoteKind::Server => match normalize_server_url(trimmed) {
            Ok((host_port, base)) => (Some(host_port), Some(base)),
            Err(_) => (None, None),
        },
    }
}

fn is_remote_auth_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("401")
        || lower.contains("403")
        || lower.contains("unauthorized")
        || lower.contains("forbidden")
        || lower.contains("invalidaccesskeyid")
        || lower.contains("signaturedoesnotmatch")
        || err.contains("凭据")
        || err.contains("认证")
        || err.contains("密码")
}

fn mcp_shell(state: &str, endpoint: Option<String>, error: Option<String>) -> CloudMcpProbe {
    CloudMcpProbe {
        state: state.to_string(),
        endpoint,
        server_name: None,
        server_version: None,
        protocol_version: None,
        latency_ms: None,
        tools: Vec::new(),
        error,
        semantic_search_enabled: None,
        oauth_enabled: None,
    }
}

fn mcp_endpoint_of(kind: RemoteKind, base_url: Option<&str>) -> Option<String> {
    if kind == RemoteKind::Server {
        base_url.map(|b| format!("{b}/mcp"))
    } else {
        None
    }
}

/// Probe HiveDock Vault health endpoint: try `/vault/health` first (so shared
/// reverse-proxies like Orange Pi Caddy can keep `/health` for BGE-M3), then
/// fall back to `/health` on 404/405 or non-vault payloads.
async fn probe_vault_server_health(
    client: &reqwest::Client,
    url: &str,
) -> Result<(serde_json::Value, u64), String> {
    let mut last_err: Option<String> = None;
    for path in ["/vault/health", "/health"] {
        let attempt_start = std::time::Instant::now();
        let resp = match client.get(format!("{url}{path}")).send().await {
            Ok(resp) => resp,
            Err(e) => return Err(format!("连接失败: {}", e.without_url())),
        };
        let latency_ms = attempt_start.elapsed().as_millis() as u64;
        let code = resp.status().as_u16();
        if !resp.status().is_success() {
            if path == "/vault/health" {
                last_err = Some(format!("HTTP {code}"));
                continue;
            }
            return Err(format!("HTTP {code}"));
        }
        let body: serde_json::Value = match resp.json().await {
            Ok(v) => v,
            Err(e) => {
                if path == "/vault/health" {
                    last_err = Some(format!("响应格式异常: {}", e.without_url()));
                    continue;
                }
                return Err(format!("响应格式异常: {}", e.without_url()));
            }
        };
        if body.get("service").and_then(|v| v.as_str()) == Some("agent-manager-vault")
            && body.get("status").and_then(|v| v.as_str()) == Some("ok")
        {
            return Ok((body, latency_ms));
        }
        last_err = Some("目标地址不是 HiveDock Vault 服务（/health 签名不匹配）".to_string());
    }
    Err(last_err.unwrap_or_else(|| "目标地址不是 HiveDock Vault 服务（/health 签名不匹配）".to_string()))
}

fn probe_shell(
    state: &str,
    kind: RemoteKind,
    host: Option<String>,
    base_url: Option<String>,
    error: Option<String>,
    steps: Vec<CloudProbeStep>,
    mcp: CloudMcpProbe,
) -> CloudVaultProbeResult {
    CloudVaultProbeResult {
        state: state.to_string(),
        kind: kind.as_str().to_string(),
        host,
        base_url,
        latency_ms: None,
        server_version: None,
        cloud_mcp_enabled: None,
        cloud_mcp_decrypt_ok: None,
        checked_at: chrono::Utc::now().to_rfc3339(),
        error,
        steps,
        mcp,
    }
}

fn mcp_init_payload() -> serde_json::Value {
    serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "clientInfo": {
                "name": "hivedock-desktop-probe",
                "version": env!("CARGO_PKG_VERSION"),
            }
        }
    })
}

fn mcp_list_payload() -> serde_json::Value {
    serde_json::json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/list",
        "params": {}
    })
}

fn mcp_http_error_tuple(
    status_code: u16,
    endpoint: Option<String>,
    elapsed: u64,
) -> (CloudMcpProbe, Option<bool>, Option<bool>, CloudProbeStep) {
    let msg = format!("HTTP {status_code}");
    let (state, decrypt_ok, step_status) = match status_code {
        401 => ("auth_error", None, CloudProbeStepStatus::Error),
        403 => ("auth_error", Some(false), CloudProbeStepStatus::Error),
        404 | 405 => ("unsupported", None, CloudProbeStepStatus::Warn),
        _ => ("offline", None, CloudProbeStepStatus::Error),
    };
    let mut mcp = mcp_shell(state, endpoint, Some(msg.clone()));
    mcp.latency_ms = Some(elapsed);
    (
        mcp,
        None,
        decrypt_ok,
        probe_step("mcp", step_status, Some(msg)),
    )
}

fn mcp_rpc_error_tuple(
    err_obj: &serde_json::Value,
    default_msg: &str,
    endpoint: Option<String>,
    elapsed: u64,
) -> (CloudMcpProbe, Option<bool>, Option<bool>, CloudProbeStep) {
    let code = err_obj.get("code").and_then(|v| v.as_i64());
    match code {
        Some(-32001) => {
            let mut mcp = mcp_shell("zero_knowledge", endpoint, None);
            mcp.latency_ms = Some(elapsed);
            (
                mcp,
                Some(false),
                None,
                probe_step("mcp", CloudProbeStepStatus::Warn, None),
            )
        }
        Some(-32002) => {
            let msg = "JSON-RPC -32002".to_string();
            let mut mcp = mcp_shell("auth_error", endpoint, Some(msg.clone()));
            mcp.latency_ms = Some(elapsed);
            (
                mcp,
                Some(true),
                Some(false),
                probe_step("mcp", CloudProbeStepStatus::Error, Some(msg)),
            )
        }
        _ => {
            let msg = err_obj
                .get("message")
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .unwrap_or_else(|| default_msg.to_string());
            let mut mcp = mcp_shell("offline", endpoint, Some(msg.clone()));
            mcp.latency_ms = Some(elapsed);
            (
                mcp,
                None,
                None,
                probe_step("mcp", CloudProbeStepStatus::Error, Some(msg)),
            )
        }
    }
}

fn parse_init_result(
    init_body: &serde_json::Value,
) -> Result<(Option<String>, Option<String>, Option<String>), String> {
    let Some(result) = init_body.get("result").filter(|v| v.is_object()) else {
        return Err("MCP initialize 响应格式无效".to_string());
    };
    let protocol_version = result
        .get("protocolVersion")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .ok_or_else(|| "MCP initialize 响应格式无效".to_string())?;
    let server_name = result["serverInfo"]["name"].as_str().map(str::to_string);
    let server_version = result["serverInfo"]["version"].as_str().map(str::to_string);
    Ok((Some(protocol_version), server_name, server_version))
}

fn parse_tools_list_result(body: &serde_json::Value) -> Result<Vec<String>, String> {
    if let Some(err_obj) = body.get("error") {
        return Err(err_obj
            .get("message")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .unwrap_or_else(|| "tools/list error".to_string()));
    }
    let Some(arr) = body
        .get("result")
        .and_then(|r| r.get("tools"))
        .and_then(|v| v.as_array())
    else {
        return Err("MCP tools/list 响应格式无效".to_string());
    };
    let mut tools = Vec::with_capacity(arr.len());
    for item in arr {
        if let Some(name) = item["name"].as_str() {
            tools.push(name.to_string());
        }
    }
    Ok(tools)
}

fn finish_mcp_with_init_and_list(
    init_body: &serde_json::Value,
    list_res: Result<Vec<String>, String>,
    endpoint: Option<String>,
    elapsed: u64,
) -> (CloudMcpProbe, Option<bool>, Option<bool>, CloudProbeStep) {
    if let Some(err_obj) = init_body.get("error") {
        return mcp_rpc_error_tuple(err_obj, "MCP initialize error", endpoint, elapsed);
    }
    let (protocol_version, server_name, server_version) = match parse_init_result(init_body) {
        Ok(meta) => meta,
        Err(msg) => {
            let mut mcp = mcp_shell("offline", endpoint, Some(msg.clone()));
            mcp.latency_ms = Some(elapsed);
            return (
                mcp,
                None,
                None,
                probe_step("mcp", CloudProbeStepStatus::Error, Some(msg)),
            );
        }
    };
    match list_res {
        Ok(tools) => {
            let mcp = CloudMcpProbe {
                state: "online".to_string(),
                endpoint,
                server_name,
                server_version,
                protocol_version,
                latency_ms: Some(elapsed),
                tools,
                error: None,
                semantic_search_enabled: None,
                oauth_enabled: None,
            };
            (
                mcp,
                Some(true),
                Some(true),
                probe_step("mcp", CloudProbeStepStatus::Ok, None),
            )
        }
        Err(msg) => {
            let mut mcp = mcp_shell("offline", endpoint, Some(msg.clone()));
            mcp.server_name = server_name;
            mcp.server_version = server_version;
            mcp.protocol_version = protocol_version;
            mcp.latency_ms = Some(elapsed);
            (
                mcp,
                Some(true),
                Some(true),
                probe_step("mcp", CloudProbeStepStatus::Error, Some(msg)),
            )
        }
    }
}

async fn send_mcp_tools_list(
    client: &reqwest::Client,
    mcp_url: &str,
    pat: &str,
    session_id: Option<&str>,
) -> Result<Vec<String>, String> {
    let mut list_req = client
        .post(mcp_url)
        .bearer_auth(pat)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .json(&mcp_list_payload());
    if let Some(sid) = session_id {
        list_req = list_req.header("Mcp-Session-Id", sid);
    }
    match list_req.send().await {
        Ok(resp) if resp.status().is_success() => match resp.json::<serde_json::Value>().await {
            Ok(body) => parse_tools_list_result(&body),
            Err(e) => Err(format!("tools/list 响应异常: {}", e.without_url())),
        },
        Ok(resp) => Err(format!("tools/list HTTP {}", resp.status().as_u16())),
        Err(e) => Err(format!("tools/list 失败: {}", e.without_url())),
    }
}

async fn probe_mcp_sequential(
    client: &reqwest::Client,
    mcp_url: &str,
    pat: &str,
    endpoint: Option<String>,
    mcp_start: std::time::Instant,
) -> (CloudMcpProbe, Option<bool>, Option<bool>, CloudProbeStep) {
    let init_resp = match client
        .post(mcp_url)
        .bearer_auth(pat)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .json(&mcp_init_payload())
        .send()
        .await
    {
        Ok(resp) => resp,
        Err(e) => {
            let msg = format!("MCP 连接失败: {}", e.without_url());
            let mut mcp = mcp_shell("offline", endpoint, Some(msg.clone()));
            mcp.latency_ms = Some(mcp_start.elapsed().as_millis() as u64);
            return (
                mcp,
                None,
                None,
                probe_step("mcp", CloudProbeStepStatus::Error, Some(msg)),
            );
        }
    };
    let init_code = init_resp.status().as_u16();
    if !init_resp.status().is_success() {
        return mcp_http_error_tuple(init_code, endpoint, mcp_start.elapsed().as_millis() as u64);
    }
    let session_id = init_resp
        .headers()
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .filter(|s| !s.is_empty());
    let init_body: serde_json::Value = match init_resp.json().await {
        Ok(v) => v,
        Err(e) => {
            let msg = format!("MCP 响应异常: {}", e.without_url());
            let mut mcp = mcp_shell("offline", endpoint, Some(msg.clone()));
            mcp.latency_ms = Some(mcp_start.elapsed().as_millis() as u64);
            return (
                mcp,
                None,
                None,
                probe_step("mcp", CloudProbeStepStatus::Error, Some(msg)),
            );
        }
    };
    if init_body.get("error").is_some() || parse_init_result(&init_body).is_err() {
        return finish_mcp_with_init_and_list(
            &init_body,
            Ok(Vec::new()),
            endpoint,
            mcp_start.elapsed().as_millis() as u64,
        );
    }
    let list_res = send_mcp_tools_list(client, mcp_url, pat, session_id.as_deref()).await;
    finish_mcp_with_init_and_list(
        &init_body,
        list_res,
        endpoint,
        mcp_start.elapsed().as_millis() as u64,
    )
}

async fn probe_mcp_endpoint(
    client: &reqwest::Client,
    url: &str,
    pat: &str,
    endpoint: Option<String>,
    lightweight: bool,
) -> (CloudMcpProbe, Option<bool>, Option<bool>, CloudProbeStep) {
    let mcp_url = format!("{url}/mcp");
    let mcp_start = std::time::Instant::now();

    if lightweight {
        let ping_payload = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "ping"
        });
        match client
            .post(&mcp_url)
            .bearer_auth(pat)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .json(&ping_payload)
            .send()
            .await
        {
            Ok(resp) => {
                let code = resp.status().as_u16();
                if code == 400 {
                    // Legacy server rejecting ping -> fall through to full handshake.
                } else if !resp.status().is_success() {
                    return mcp_http_error_tuple(
                        code,
                        endpoint,
                        mcp_start.elapsed().as_millis() as u64,
                    );
                } else {
                    let ping_body: serde_json::Value = match resp.json().await {
                        Ok(v) => v,
                        Err(e) => {
                            let msg = format!("MCP 响应异常: {}", e.without_url());
                            let mut mcp = mcp_shell("offline", endpoint, Some(msg.clone()));
                            mcp.latency_ms = Some(mcp_start.elapsed().as_millis() as u64);
                            return (
                                mcp,
                                None,
                                None,
                                probe_step("mcp", CloudProbeStepStatus::Error, Some(msg)),
                            );
                        }
                    };
                    if let Some(err_obj) = ping_body.get("error") {
                        if err_obj.get("code").and_then(|v| v.as_i64()) != Some(-32601) {
                            return mcp_rpc_error_tuple(
                                err_obj,
                                "MCP ping error",
                                endpoint,
                                mcp_start.elapsed().as_millis() as u64,
                            );
                        }
                        // Method not found (-32601) -> fall through to full handshake.
                    } else if ping_body.get("result").is_some_and(serde_json::Value::is_object) {
                        let elapsed = mcp_start.elapsed().as_millis() as u64;
                        let mut mcp = mcp_shell("online", endpoint, None);
                        mcp.latency_ms = Some(elapsed);
                        return (
                            mcp,
                            Some(true),
                            Some(true),
                            probe_step("mcp", CloudProbeStepStatus::Ok, None),
                        );
                    } else {
                        let msg = "MCP ping 响应格式无效".to_string();
                        let mut mcp = mcp_shell("offline", endpoint, Some(msg.clone()));
                        mcp.latency_ms = Some(mcp_start.elapsed().as_millis() as u64);
                        return (
                            mcp,
                            None,
                            None,
                            probe_step("mcp", CloudProbeStepStatus::Error, Some(msg)),
                        );
                    }
                }
            }
            Err(e) => {
                let msg = format!("MCP 连接失败: {}", e.without_url());
                let mut mcp = mcp_shell("offline", endpoint, Some(msg.clone()));
                mcp.latency_ms = Some(mcp_start.elapsed().as_millis() as u64);
                return (
                    mcp,
                    None,
                    None,
                    probe_step("mcp", CloudProbeStepStatus::Error, Some(msg)),
                );
            }
        }
    }

    // Full handshake: try single HTTP round-trip JSON-RPC batch [initialize, tools/list] first.
    let batch_payload = serde_json::Value::Array(vec![mcp_init_payload(), mcp_list_payload()]);
    let batch_resp = match client
        .post(&mcp_url)
        .bearer_auth(pat)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .json(&batch_payload)
        .send()
        .await
    {
        Ok(resp) => resp,
        Err(e) => {
            let msg = format!("MCP 连接失败: {}", e.without_url());
            let mut mcp = mcp_shell("offline", endpoint, Some(msg.clone()));
            mcp.latency_ms = Some(mcp_start.elapsed().as_millis() as u64);
            return (
                mcp,
                None,
                None,
                probe_step("mcp", CloudProbeStepStatus::Error, Some(msg)),
            );
        }
    };

    let batch_code = batch_resp.status().as_u16();
    if matches!(batch_code, 400 | 422) {
        return probe_mcp_sequential(client, &mcp_url, pat, endpoint, mcp_start).await;
    }
    if !batch_resp.status().is_success() {
        return mcp_http_error_tuple(batch_code, endpoint, mcp_start.elapsed().as_millis() as u64);
    }

    let session_id = batch_resp
        .headers()
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .filter(|s| !s.is_empty());

    let parsed: serde_json::Value = match batch_resp.json().await {
        Ok(v) => v,
        Err(e) => {
            let msg = format!("MCP 响应异常: {}", e.without_url());
            let mut mcp = mcp_shell("offline", endpoint, Some(msg.clone()));
            mcp.latency_ms = Some(mcp_start.elapsed().as_millis() as u64);
            return (
                mcp,
                None,
                None,
                probe_step("mcp", CloudProbeStepStatus::Error, Some(msg)),
            );
        }
    };

    if let Some(items) = parsed.as_array() {
        let init_body = items.iter().find(|v| v.get("id").and_then(|id| id.as_i64()) == Some(1));
        let list_body = items.iter().find(|v| v.get("id").and_then(|id| id.as_i64()) == Some(2));
        let elapsed = mcp_start.elapsed().as_millis() as u64;
        let Some(init_body) = init_body else {
            let msg = "MCP initialize 响应格式无效".to_string();
            let mut mcp = mcp_shell("offline", endpoint, Some(msg.clone()));
            mcp.latency_ms = Some(elapsed);
            return (
                mcp,
                None,
                None,
                probe_step("mcp", CloudProbeStepStatus::Error, Some(msg)),
            );
        };
        let list_res = match list_body {
            Some(lb) => parse_tools_list_result(lb),
            None => Err("MCP tools/list 响应格式无效".to_string()),
        };
        return finish_mcp_with_init_and_list(init_body, list_res, endpoint, elapsed);
    }

    // Non-batch server returned a single JSON object.
    // Streamable HTTP 2025-06-18 servers that reject JSON-RPC arrays often return -32600 (Invalid Request).
    if parsed
        .get("error")
        .and_then(|e| e.get("code"))
        .and_then(|c| c.as_i64())
        == Some(-32600)
    {
        return probe_mcp_sequential(client, &mcp_url, pat, endpoint, mcp_start).await;
    }
    if parsed.get("error").is_some() || parse_init_result(&parsed).is_err() {
        return finish_mcp_with_init_and_list(
            &parsed,
            Ok(Vec::new()),
            endpoint,
            mcp_start.elapsed().as_millis() as u64,
        );
    }
    let list_res = send_mcp_tools_list(client, &mcp_url, pat, session_id.as_deref()).await;
    finish_mcp_with_init_and_list(
        &parsed,
        list_res,
        endpoint,
        mcp_start.elapsed().as_millis() as u64,
    )
}

fn probe_step(id: &str, status: CloudProbeStepStatus, detail: Option<String>) -> CloudProbeStep {
    CloudProbeStep {
        id: id.to_string(),
        status,
        detail,
    }
}

pub(crate) async fn probe_cloud_vault(
    store: TelemetryStore,
    overrides: CloudProbeOverrides,
) -> Result<CloudVaultProbeResult, String> {
    let has_override = overrides.kind.is_some()
        || overrides.url.is_some()
        || overrides.user.is_some()
        || overrides.pat.is_some()
        || overrides.endpoint.is_some()
        || overrides.region.is_some()
        || overrides.path_style.is_some()
        || overrides.mcp_url.is_some()
        || overrides.mcp_pat.is_some();

    let cfg_store = store.clone();
    let (stored_cfg, baidu_ready) = tauri::async_runtime::spawn_blocking(move || {
        let cfg = vault_config(&cfg_store)?;
        let baidu_ready = if !has_override && cfg.remote.kind == RemoteKind::Baidu {
            crate::baidu_gateway::setup()?.ready
        } else {
            false
        };
        Ok::<_, String>((cfg, baidu_ready))
    })
    .await
    .map_err(|e| e.to_string())??;

    let stored_mcp_url = stored_cfg.mcp_url.clone();
    let stored_mcp_pat = stored_cfg.mcp_pat.clone();
    let ext_mcp_url_raw = match overrides.mcp_url {
        Some(ref u) => u.trim().to_string(),
        None => stored_mcp_url.trim().to_string(),
    };
    let ext_mcp_pat = if !ext_mcp_url_raw.is_empty() {
        let same_host = matches!(
            (normalized_mcp_base(&ext_mcp_url_raw), normalized_mcp_base(&stored_mcp_url)),
            (Some(a), Some(b)) if a == b
        );
        match overrides.mcp_pat {
            Some(ref p) if !p.trim().is_empty() => p.trim().to_string(),
            _ if same_host => stored_mcp_pat.clone(),
            _ => String::new(),
        }
    } else {
        String::new()
    };

    let config = if !has_override {
        let target_ready = if stored_cfg.remote.kind == RemoteKind::Baidu {
            baidu_ready
        } else {
            !stored_cfg.remote.url.trim().is_empty()
                && !stored_cfg.remote.credential.is_empty()
        };
        let configured = target_ready && !stored_cfg.password.is_empty();
        let (host, base_url) = sanitize_url_host(
            stored_cfg.remote.kind,
            &stored_cfg.remote.url,
            &stored_cfg.remote.endpoint,
        );
        let mcp_endpoint = mcp_endpoint_of(stored_cfg.remote.kind, base_url.as_deref())
            .or_else(|| normalized_mcp_base(&ext_mcp_url_raw).map(|b| format!("{b}/mcp")));
        if !configured {
            let mcp_state = if stored_cfg.remote.kind == RemoteKind::Server || !ext_mcp_url_raw.is_empty() {
                "unconfigured"
            } else {
                "unsupported"
            };
            return Ok(probe_shell(
                "unconfigured",
                stored_cfg.remote.kind,
                host,
                base_url,
                None,
                Vec::new(),
                mcp_shell(mcp_state, mcp_endpoint, None),
            ));
        }
        if !stored_cfg.enabled && !overrides.include_disabled {
            let mcp_state = if stored_cfg.remote.kind == RemoteKind::Server || !ext_mcp_url_raw.is_empty() {
                "disabled"
            } else {
                "unsupported"
            };
            return Ok(probe_shell(
                "disabled",
                stored_cfg.remote.kind,
                host,
                base_url,
                None,
                Vec::new(),
                mcp_shell(mcp_state, mcp_endpoint, None),
            ));
        }
        stored_cfg.remote
    } else {
        let stored_remote = stored_cfg.remote;
        let url_input = overrides.url.unwrap_or_default();
        let kind = resolve_kind(overrides.kind, &url_input, stored_remote.kind);
        if kind == RemoteKind::Baidu {
            RemoteConfig {
                kind,
                ..Default::default()
            }
        } else {
            let resolved_url = if url_input.trim().is_empty() && stored_remote.kind == kind {
                stored_remote.url.clone()
            } else {
                url_input
            };
            let reusable = if same_destination(
                &stored_remote,
                kind,
                &resolved_url,
                overrides.user.as_deref(),
                overrides.endpoint.as_deref(),
            ) {
                stored_remote
            } else {
                RemoteConfig::default()
            };
            RemoteConfig {
                kind,
                url: resolved_url,
                user: merge_field(overrides.user, reusable.user),
                credential: merge_field(overrides.pat, reusable.credential),
                endpoint: merge_field(overrides.endpoint, reusable.endpoint),
                region: merge_field(overrides.region, reusable.region),
                path_style: overrides.path_style.unwrap_or(reusable.path_style),
            }
        }
    };

    let (host, base_url) = sanitize_url_host(config.kind, &config.url, &config.endpoint);
    let mcp_endpoint = mcp_endpoint_of(config.kind, base_url.as_deref());
    if config.kind != RemoteKind::Baidu {
        let missing_mcp_state = if config.kind == RemoteKind::Server {
            "unconfigured"
        } else {
            "unsupported"
        };
        if config.url.trim().is_empty() {
            return Ok(probe_shell(
                "unconfigured",
                config.kind,
                host,
                base_url,
                Some("请先填写服务端地址".to_string()),
                Vec::new(),
                mcp_shell(missing_mcp_state, mcp_endpoint, None),
            ));
        }
        if config.credential.is_empty() {
            return Ok(probe_shell(
                "unconfigured",
                config.kind,
                host,
                base_url,
                Some("请填写访问凭据后再测试连接".to_string()),
                Vec::new(),
                mcp_shell(missing_mcp_state, mcp_endpoint, None),
            ));
        }
    }

    if config.kind != RemoteKind::Server {
        let kind = config.kind;
        let start = std::time::Instant::now();
        let probe_res = tauri::async_runtime::spawn_blocking(move || {
            crate::vault_remote::open(&config)?.probe()
        })
        .await
        .map_err(|e| e.to_string())?;
        let latency_ms = start.elapsed().as_millis() as u64;
        return match probe_res {
            Ok(msg) => {
                let mut steps = vec![
                    probe_step("connectivity", CloudProbeStepStatus::Ok, Some(msg)),
                    probe_step("auth", CloudProbeStepStatus::Ok, None),
                ];
                let mut mcp_out = mcp_shell("unsupported", None, None);
                let mut cloud_mcp_enabled = None;
                let mut cloud_mcp_decrypt_ok = None;

                if !ext_mcp_url_raw.is_empty() {
                    match normalize_server_url(&ext_mcp_url_raw) {
                        Err(err_msg) => {
                            steps.push(probe_step("mcp", CloudProbeStepStatus::Error, Some(err_msg.clone())));
                            mcp_out = mcp_shell("offline", None, Some(err_msg));
                        }
                        Ok((_, ext_base)) => {
                            let ext_endpoint = Some(format!("{ext_base}/mcp"));
                            if ext_mcp_pat.is_empty() {
                                let warn_msg = "请填写外部云端 MCP 访问令牌（PAT）".to_string();
                                steps.push(probe_step("mcp", CloudProbeStepStatus::Warn, Some(warn_msg.clone())));
                                mcp_out = mcp_shell("unconfigured", ext_endpoint, Some(warn_msg));
                            } else {
                                let client = crate::network_proxy::builder()
                                    .timeout(std::time::Duration::from_secs(8))
                                    .build()
                                    .map_err(|e| e.to_string())?;
                                match probe_vault_server_health(&client, &ext_base).await {
                                    Err(err_msg) => {
                                        steps.push(probe_step("mcp", CloudProbeStepStatus::Error, Some(err_msg.clone())));
                                        mcp_out = mcp_shell("offline", ext_endpoint, Some(err_msg));
                                    }
                                    Ok((health_body, _)) => {
                                        let h_mcp = health_body.get("cloud_mcp_enabled").and_then(|v| v.as_bool());
                                        let h_sem = health_body.get("semantic_search_enabled").and_then(|v| v.as_bool());
                                        let h_oauth = health_body.get("oauth_enabled").and_then(|v| v.as_bool());
                                        let (mut mp, mp_en, mp_dec, mp_step) = probe_mcp_endpoint(
                                            &client,
                                            &ext_base,
                                            &ext_mcp_pat,
                                            ext_endpoint,
                                            overrides.lightweight,
                                        )
                                        .await;
                                        mp.semantic_search_enabled = h_sem;
                                        mp.oauth_enabled = h_oauth;
                                        cloud_mcp_enabled = mp_en.or(h_mcp);
                                        cloud_mcp_decrypt_ok = mp_dec;
                                        steps.push(mp_step);
                                        mcp_out = mp;
                                    }
                                }
                            }
                        }
                    }
                }

                let mut result = probe_shell(
                    "online",
                    kind,
                    host,
                    base_url,
                    None,
                    steps,
                    mcp_out,
                );
                result.latency_ms = Some(latency_ms);
                result.cloud_mcp_enabled = cloud_mcp_enabled;
                result.cloud_mcp_decrypt_ok = cloud_mcp_decrypt_ok;
                Ok(result)
            }
            Err(err) => {
                let (state, steps) = if is_remote_auth_error(&err) {
                    (
                        "auth_error",
                        vec![
                            probe_step("connectivity", CloudProbeStepStatus::Ok, None),
                            probe_step("auth", CloudProbeStepStatus::Error, Some(err.clone())),
                        ],
                    )
                } else {
                    (
                        "offline",
                        vec![
                            probe_step(
                                "connectivity",
                                CloudProbeStepStatus::Error,
                                Some(err.clone()),
                            ),
                            probe_step("auth", CloudProbeStepStatus::Skipped, None),
                        ],
                    )
                };
                let mut result = probe_shell(
                    state,
                    kind,
                    host,
                    base_url,
                    Some(err),
                    steps,
                    mcp_shell("unsupported", None, None),
                );
                result.latency_ms = Some(latency_ms);
                Ok(result)
            }
        };
    }

    let (host, url) = match normalize_server_url(&config.url) {
        Ok((h, base)) => (Some(h), base),
        Err(err_msg) => {
            return Ok(probe_shell(
                "offline",
                RemoteKind::Server,
                None,
                None,
                Some(err_msg.clone()),
                vec![
                    probe_step("connectivity", CloudProbeStepStatus::Error, Some(err_msg.clone())),
                    probe_step("auth", CloudProbeStepStatus::Skipped, None),
                    probe_step("mcp", CloudProbeStepStatus::Skipped, None),
                ],
                mcp_shell("offline", None, Some(err_msg)),
            ));
        }
    };
    let base_url = Some(url.clone());
    let mcp_endpoint = Some(format!("{url}/mcp"));
    let pat = config.credential;
    let client = crate::network_proxy::builder()
        .timeout(std::time::Duration::from_secs(8))
        .build()
        .map_err(|e| e.to_string())?;

    // Step 1: GET /vault/health (with /health fallback)
    let (body, latency_ms) = match probe_vault_server_health(&client, &url).await {
        Ok(ok) => ok,
        Err(err_msg) => {
            return Ok(probe_shell(
                "offline",
                RemoteKind::Server,
                host,
                base_url,
                Some(err_msg.clone()),
                vec![
                    probe_step("connectivity", CloudProbeStepStatus::Error, Some(err_msg.clone())),
                    probe_step("auth", CloudProbeStepStatus::Skipped, None),
                    probe_step("mcp", CloudProbeStepStatus::Skipped, None),
                ],
                mcp_shell("offline", mcp_endpoint, Some(err_msg)),
            ));
        }
    };
    let server_version = body["version"].as_str().map(str::to_string);
    let health_mcp_enabled = body.get("cloud_mcp_enabled").and_then(|v| v.as_bool());
    let health_semantic_enabled = body
        .get("semantic_search_enabled")
        .and_then(|v| v.as_bool());
    let health_oauth_enabled = body.get("oauth_enabled").and_then(|v| v.as_bool());
    let conn_detail = Some(match server_version.as_deref() {
        Some(v) => format!("v{v} · {latency_ms} ms"),
        None => format!("{latency_ms} ms"),
    });

    // Step 2: GET /objects?since_rev=MAX (PAT check without downloading payloads)
    let auth_resp = match client
        .get(format!("{url}/objects"))
        .query(&[("since_rev", i64::MAX.to_string())])
        .bearer_auth(&pat)
        .send()
        .await
    {
        Ok(resp) => resp,
        Err(e) => {
            let err_msg = format!("PAT 验证失败: {}", e.without_url());
            let mut result = probe_shell(
                "offline",
                RemoteKind::Server,
                host,
                base_url,
                Some(err_msg.clone()),
                vec![
                    probe_step("connectivity", CloudProbeStepStatus::Ok, conn_detail),
                    probe_step("auth", CloudProbeStepStatus::Error, Some(err_msg.clone())),
                    probe_step("mcp", CloudProbeStepStatus::Skipped, None),
                ],
                mcp_shell("offline", mcp_endpoint, Some(err_msg)),
            );
            result.latency_ms = Some(latency_ms);
            result.server_version = server_version;
            result.cloud_mcp_enabled = health_mcp_enabled;
            return Ok(result);
        }
    };
    let auth_code = auth_resp.status().as_u16();
    if !auth_resp.status().is_success() {
        let is_auth = matches!(auth_code, 401 | 403);
        let state = if is_auth { "auth_error" } else { "offline" };
        let err_msg = format!("HTTP {auth_code}");
        let mut result = probe_shell(
            state,
            RemoteKind::Server,
            host,
            base_url,
            Some(err_msg.clone()),
            vec![
                probe_step("connectivity", CloudProbeStepStatus::Ok, conn_detail),
                probe_step("auth", CloudProbeStepStatus::Error, Some(err_msg.clone())),
                probe_step("mcp", CloudProbeStepStatus::Skipped, None),
            ],
            mcp_shell(state, mcp_endpoint, Some(err_msg)),
        );
        result.latency_ms = Some(latency_ms);
        result.server_version = server_version;
        result.cloud_mcp_enabled = health_mcp_enabled;
        return Ok(result);
    }

    let obj_body: serde_json::Value = match auth_resp.json().await {
        Ok(v) => v,
        Err(_) => {
            let err_msg = "同步接口响应格式异常（可能被反向代理或认证页拦截）".to_string();
            let mut result = probe_shell(
                "offline",
                RemoteKind::Server,
                host,
                base_url,
                Some(err_msg.clone()),
                vec![
                    probe_step("connectivity", CloudProbeStepStatus::Ok, conn_detail),
                    probe_step("auth", CloudProbeStepStatus::Error, Some(err_msg.clone())),
                    probe_step("mcp", CloudProbeStepStatus::Skipped, None),
                ],
                mcp_shell("offline", mcp_endpoint, Some(err_msg)),
            );
            result.latency_ms = Some(latency_ms);
            result.server_version = server_version;
            result.cloud_mcp_enabled = health_mcp_enabled;
            return Ok(result);
        }
    };
    let valid_objects = obj_body.get("objects").is_some_and(serde_json::Value::is_array)
        && obj_body.get("revision").and_then(serde_json::Value::as_i64).is_some();
    if !valid_objects {
        let err_msg = "同步接口响应格式异常（可能被反向代理或认证页拦截）".to_string();
        let mut result = probe_shell(
            "offline",
            RemoteKind::Server,
            host,
            base_url,
            Some(err_msg.clone()),
            vec![
                probe_step("connectivity", CloudProbeStepStatus::Ok, conn_detail),
                probe_step("auth", CloudProbeStepStatus::Error, Some(err_msg.clone())),
                probe_step("mcp", CloudProbeStepStatus::Skipped, None),
            ],
            mcp_shell("offline", mcp_endpoint, Some(err_msg)),
        );
        result.latency_ms = Some(latency_ms);
        result.server_version = server_version;
        result.cloud_mcp_enabled = health_mcp_enabled;
        return Ok(result);
    }

    // Step 3: Real Streamable HTTP JSON-RPC 2.0 handshake against POST /mcp
    // (Vault sync itself is already confirmed online after Steps 1 & 2.)
    let (mut mcp_probe, mcp_enabled, cloud_mcp_decrypt_ok, mcp_step) =
        probe_mcp_endpoint(&client, &url, &pat, mcp_endpoint, overrides.lightweight).await;
    mcp_probe.semantic_search_enabled = health_semantic_enabled;
    mcp_probe.oauth_enabled = health_oauth_enabled;

    let mut result = probe_shell(
        "online",
        RemoteKind::Server,
        host,
        base_url,
        None,
        vec![
            probe_step("connectivity", CloudProbeStepStatus::Ok, conn_detail),
            probe_step("auth", CloudProbeStepStatus::Ok, None),
            mcp_step,
        ],
        mcp_probe,
    );
    result.latency_ms = Some(latency_ms);
    result.server_version = server_version;
    result.cloud_mcp_enabled = mcp_enabled.or(health_mcp_enabled);
    result.cloud_mcp_decrypt_ok = cloud_mcp_decrypt_ok;
    Ok(result)
}

#[tauri::command]
pub async fn cloud_vault_probe(
    telemetry: State<'_, TelemetryStore>,
    kind: Option<String>,
    url: Option<String>,
    user: Option<String>,
    pat: Option<String>,
    endpoint: Option<String>,
    region: Option<String>,
    path_style: Option<bool>,
    mcp_url: Option<String>,
    mcp_pat: Option<String>,
    include_disabled: Option<bool>,
    lightweight: Option<bool>,
) -> Result<CloudVaultProbeResult, String> {
    let store = telemetry.inner().clone();
    probe_cloud_vault(
        store,
        CloudProbeOverrides {
            kind,
            url,
            user,
            pat,
            endpoint,
            region,
            path_style,
            mcp_url,
            mcp_pat,
            include_disabled: include_disabled.unwrap_or(false),
            lightweight: lightweight.unwrap_or(false),
        },
    )
    .await
}

#[tauri::command]
pub async fn cloud_vault_test_connection(
    telemetry: State<'_, TelemetryStore>,
    kind: Option<String>,
    url: String,
    user: Option<String>,
    pat: Option<String>,
    endpoint: Option<String>,
    region: Option<String>,
    path_style: Option<bool>,
) -> Result<String, String> {
    let store = telemetry.inner().clone();
    let res = probe_cloud_vault(
        store,
        CloudProbeOverrides {
            kind,
            url: Some(url),
            user,
            pat,
            endpoint,
            region,
            path_style,
            mcp_url: None,
            mcp_pat: None,
            include_disabled: true,
            lightweight: false,
        },
    )
    .await?;
    if res.state == "online" {
        if res.kind == "server" {
            Ok(res.server_version.unwrap_or_else(|| "unknown".to_string()))
        } else {
            Ok(res
                .steps
                .into_iter()
                .find(|s| s.id == "connectivity")
                .and_then(|s| s.detail)
                .unwrap_or_default())
        }
    } else {
        Err(res.error.unwrap_or(res.state))
    }
}

async fn nudge_external_mcp_upstream_sync(store: &TelemetryStore) {
    let cfg = match vault_config(store) {
        Ok(c) => c,
        Err(_) => return,
    };
    if cfg.remote.kind == RemoteKind::Server {
        return;
    }
    let Some(base_url) = normalized_mcp_base(&cfg.mcp_url) else {
        return;
    };
    if cfg.mcp_pat.trim().is_empty() {
        return;
    }
    let Ok(client) = crate::network_proxy::builder()
        .timeout(std::time::Duration::from_secs(5))
        .build()
    else {
        return;
    };
    let _ = client
        .post(format!("{base_url}/vault/upstream/sync"))
        .bearer_auth(cfg.mcp_pat.trim())
        .send()
        .await;
}

#[tauri::command]
pub async fn cloud_vault_sync(app: tauri::AppHandle) -> Result<CloudSyncReport, String> {
    let store = crate::telemetry_store::shared_store().ok_or("telemetry store 未初始化")?;
    let nudge_store = store.clone();
    let result = tauri::async_runtime::spawn_blocking(move || run_sync(&store))
        .await
        .map_err(|e| e.to_string())?;
    if matches!(&result, Ok(report) if report.pushed > 0) {
        nudge_external_mcp_upstream_sync(&nudge_store).await;
    }
    // A later push may fail after usage was imported; invalidate either way.
    let _ = app.emit("telemetry-updated", ());
    result
}

#[tauri::command]
pub async fn cloud_vault_pull(app: tauri::AppHandle) -> Result<CloudSyncReport, String> {
    let store = crate::telemetry_store::shared_store().ok_or("telemetry store 未初始化")?;
    let result = tauri::async_runtime::spawn_blocking(move || run_pull_only(&store))
        .await
        .map_err(|e| e.to_string())?;
    let _ = app.emit("telemetry-updated", ());
    result
}

#[tauri::command]
pub async fn cloud_vault_list_conflicts(
    telemetry: State<'_, TelemetryStore>,
) -> Result<Vec<CloudSyncConflict>, String> {
    let store = telemetry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || store.cloud_sync_conflicts())
        .await.map_err(|error| error.to_string())?
}

/// Resolving is deliberately local and deterministic: it applies the selected
/// version to this device, anchors the CAS watermark at the remote revision,
/// and leaves the next regular sync to publish the selected local/merged copy.
#[tauri::command]
pub fn cloud_vault_resolve_conflict(
    telemetry: State<'_, TelemetryStore>,
    object_key: String,
    resolution: String,
    merged_content: Option<String>,
) -> Result<(), String> {
    let conflict = telemetry
        .cloud_sync_conflict_get(&object_key)?
        .ok_or("未找到待处理的云端冲突")?;
    if !matches!(resolution.as_str(), "local" | "remote" | "merged") {
        return Err("无效的冲突处理方式".into());
    }
    if conflict.object_kind == "l2" || conflict.object_kind == "l3" {
        let selected = match resolution.as_str() {
            "local" => conflict.local_content.clone(),
            "remote" => conflict.remote_content.clone(),
            _ => merged_content,
        }
        .filter(|content| !content.trim().is_empty())
        .ok_or("所选版本内容为空，无法保存")?;
        telemetry.upsert_published_layer_content(&conflict.object_kind, &selected)?;
        let hash = sha256_hex(selected.as_bytes());
        if resolution == "remote" {
            telemetry.cloud_sync_meta_set(
                &object_key,
                conflict.remote_revision,
                conflict.remote_content_hash.as_deref(),
                "clean",
            )?;
            telemetry.cloud_sync_snapshot_set(
                &object_key,
                conflict.remote_revision,
                conflict.remote_content_hash.as_deref(),
                Some(&selected),
            )?;
        } else {
            telemetry.cloud_sync_meta_set(
                &object_key,
                conflict.remote_revision,
                Some(&hash),
                "dirty",
            )?;
        }
    } else if conflict.object_kind == "l1" {
        let id = object_key
            .strip_prefix("l1-user:")
            .ok_or("无效的自定义记忆冲突 key")?;
        let selected_payload = match resolution.as_str() {
            "local" => conflict.local_content.clone(),
            "remote" => conflict.remote_content.clone(),
            _ => {
                let local: L1Payload = serde_json::from_str(
                    conflict
                        .local_content
                        .as_deref()
                        .ok_or("删除版本不能手动合并")?,
                )
                .map_err(|_| "本地记忆载荷损坏")?;
                Some(
                    serde_json::to_string(&L1Payload {
                        content: merged_content
                            .filter(|value| !value.trim().is_empty())
                            .ok_or("合并内容不能为空")?,
                        memory_type: local.memory_type,
                        updated_at: chrono::Utc::now().to_rfc3339(),
                        domains: local.domains,
                        event_time: local.event_time,
                        created_at: local.created_at,
                        pinned: local.pinned,
                        source: local.source,
                    })
                    .map_err(|error| error.to_string())?,
                )
            }
        };
        match selected_payload {
            Some(raw) => {
                let payload: L1Payload =
                    serde_json::from_str(&raw).map_err(|_| "所选记忆载荷损坏")?;
                telemetry.upsert_synced_l1_memory_full(
                    id,
                    &payload.content,
                    &payload.memory_type,
                    &payload.updated_at,
                    payload.domains.as_deref(),
                    payload.event_time.as_deref(),
                    payload.created_at.as_deref(),
                )?;
                let hash = sha256_hex(raw.as_bytes());
                if resolution == "remote" {
                    telemetry.cloud_sync_meta_set(
                        &object_key,
                        conflict.remote_revision,
                        conflict.remote_content_hash.as_deref(),
                        "clean",
                    )?;
                    telemetry.cloud_sync_snapshot_set(
                        &object_key,
                        conflict.remote_revision,
                        conflict.remote_content_hash.as_deref(),
                        Some(&raw),
                    )?;
                } else {
                    // A remote tombstone has no object revision to match on a
                    // re-create; start at zero so the normal PUT creates it.
                    let revision = if conflict.remote_content.is_some() {
                        conflict.remote_revision
                    } else {
                        0
                    };
                    telemetry.cloud_sync_meta_set(&object_key, revision, Some(&hash), "dirty")?;
                }
            }
            None => {
                telemetry.delete_synced_l1_memory(id)?;
                if conflict.remote_content.is_some() {
                    // User chose their local delete over an edited remote item.
                    telemetry.cloud_sync_meta_set(
                        &object_key,
                        conflict.remote_revision,
                        None,
                        "dirty",
                    )?;
                } else {
                    telemetry.cloud_sync_meta_delete(&object_key)?;
                }
            }
        }
    } else {
        return Err("不支持的云端冲突类型".into());
    }
    telemetry.cloud_sync_conflict_delete(&object_key)
}

#[tauri::command]
pub async fn cloud_vault_status(
    telemetry: State<'_, TelemetryStore>,
) -> Result<CloudVaultStatus, String> {
    let store = telemetry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let config = vault_config(&store)?;
        let enabled = config.enabled;
        let target_ready = if config.remote.kind == RemoteKind::Baidu {
            crate::baidu_gateway::setup()?.ready
        } else {
            !config.remote.url.trim().is_empty() && !config.remote.credential.is_empty()
        };
        let configured = target_ready && !config.password.is_empty();
        let dirty = store
            .cloud_sync_meta_rows()?
            .iter()
            .filter(|(_, _, _, state, _)| state == "dirty")
            .count() as u32;
        let conflicts = store.cloud_sync_conflicts()?.len() as u32;
        let (host, base_url) = sanitize_url_host(
            config.remote.kind,
            &config.remote.url,
            &config.remote.endpoint,
        );
        let mcp_base_url = if config.remote.kind == RemoteKind::Server {
            base_url.clone()
        } else {
            normalized_mcp_base(&config.mcp_url)
        };
        Ok(CloudVaultStatus {
            configured,
            enabled,
            kind: config.remote.kind.as_str().to_string(),
            host,
            base_url,
            mcp_base_url,
            dirty,
            conflicts,
            last_sync_at: store.app_setting_get_readonly(SETTING_LAST_SYNC),
            last_report: store.app_setting_get_readonly("cloud_vault.last_report"),
            auto_interval_min: store
                .app_setting_get_readonly::<i64>(SETTING_AUTO_INTERVAL_MIN)
                .unwrap_or(0),
        })
    }).await.map_err(|error| error.to_string())?
}

/// 定时同步调度：每分钟检查一次设置（改设置无需重启），
/// 到期则触发一轮完整推拉。失败静默，下个周期重试。
pub fn start_cloud_sync_scheduler(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            let Some(store) = crate::telemetry_store::shared_store() else {
                continue;
            };
            let interval_min = store
                .app_setting_get::<i64>(SETTING_AUTO_INTERVAL_MIN)
                .unwrap_or(0);
            if interval_min <= 0 {
                continue;
            }
            if store.app_setting_get::<bool>(SETTING_ENABLED) != Some(true) {
                continue;
            }
            let now = chrono::Utc::now();
            let due = match store.app_setting_get::<String>(SETTING_LAST_AUTO_SYNC) {
                Some(last) => parse_ts(&last) + chrono::Duration::minutes(interval_min) <= now,
                None => true,
            };
            if !due {
                continue;
            }
            let _ = store.app_setting_set(SETTING_LAST_AUTO_SYNC, &now.to_rfc3339());
            let task_store = store.clone();
            let result = tauri::async_runtime::spawn_blocking(move || run_sync(&task_store)).await;
            // A push can fail after some local imports committed. Revalidate on
            // that path, but don't discard a paged view for a clean no-op sync.
            if !matches!(result, Ok(Ok(ref report)) if report.pulled == 0 && report.errors.is_empty()) {
                let _ = app.emit("memory-vault-updated", ());
            }
            let _ = app.emit("telemetry-updated", ());
        }
    });
}

/// 把自建服务端（Railway）的全部远端对象导出为一个加密信封文件（vault.amv），
/// 与 WebDAV/S3 使用的格式完全一致。可直接覆盖到坚果云的 agent-manager/ 目录。
///
/// 不修改本地数据库、不推进游标、不写回远端——纯只读导出。
pub fn run_vault_export(output_path: &str) -> Result<String, String> {
    let store = TelemetryStore::new().map_err(|e| format!("打开本地数据库失败：{e}"))?;
    let config = vault_config(&store)?;
    if config.password.is_empty() {
        return Err("未设置同步密码：无法加密导出文件".into());
    }
    if config.remote.kind != RemoteKind::Server {
        return Err("当前同步目标不是自建服务端（Railway）。请先切回 server 模式再导出".into());
    }
    let raw_url = config.remote.url.trim();
    let pat = config.remote.credential.clone();
    if raw_url.is_empty() || pat.is_empty() {
        return Err("Railway 服务端地址或 PAT 未配置".into());
    }
    let url = normalize_server_url(raw_url)?.1;

    // 全量拉取远端对象（since_rev=0），不做本地落地，只收集 RemoteObject。
    // 导出工具没有共享存储，从本地数据库读取应用的网络代理设置。
    let client = crate::network_proxy::apply_blocking(
        reqwest::blocking::Client::builder(),
        &crate::network_proxy::load(&store),
    )
    .timeout(std::time::Duration::from_secs(30))
    .build()
    .map_err(|e| e.to_string())?;
    let resp = client
        .get(format!("{url}/objects"))
        .query(&[("since_rev", "0")])
        .bearer_auth(&pat)
        .send()
        .map_err(|e| format!("连接 Railway 失败：{e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Railway 拉取失败：HTTP {}", resp.status()));
    }
    let list: RemoteList = resp
        .json()
        .map_err(|e| format!("Railway 响应解析失败：{e}"))?;

    // 过滤旧版 usage: 分片（与 pull() 的清理逻辑一致）
    let objects: Vec<RemoteObject> = list
        .objects
        .into_iter()
        .filter(|obj| !obj.key.starts_with("usage:"))
        .collect();
    let object_count = objects.len();
    let tombstone_count = list.tombstones.len();
    let revision = objects
        .iter()
        .map(|obj| obj.revision)
        .chain(list.tombstones.iter().map(|tomb| tomb.revision))
        .max()
        .unwrap_or(0);

    // 构建信封并加密
    let envelope = VaultEnvelope {
        format: ENVELOPE_FORMAT,
        revision,
        objects,
        tombstones: list.tombstones,
    };
    let key = vault_key(&config.password);
    let sealed = encode_envelope(&key, &envelope)?;

    // 写入文件
    let path = std::path::Path::new(output_path);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("创建输出目录失败：{e}"))?;
    }
    std::fs::write(path, &sealed).map_err(|e| format!("写入导出文件失败：{e}"))?;

    // 回读验证
    let written = std::fs::read(path).map_err(|e| format!("回读失败：{e}"))?;
    let _ = decode_envelope(&key, &written)?; // 确认能解密

    Ok(format!(
        "导出成功：{object_count} 个对象 · {tombstone_count} 个墓碑 · {} 字节 → {}",
        sealed.len(),
        path.display()
    ))
}
