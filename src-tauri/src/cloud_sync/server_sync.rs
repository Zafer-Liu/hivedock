//! Self-hosted REST server sync engine (per-object CAS PUT and cursor pull).

use super::*;
use crate::telemetry_store::{CloudDomainCatalog, CloudL1Memory, CloudUsageLedger, UsageDayAggregate};

// ---------- 同步引擎 ----------

pub(super) fn parse_ts(ts: &str) -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::parse_from_rfc3339(ts)
        .map(|t| t.with_timezone(&chrono::Utc))
        .unwrap_or_else(|_| chrono::DateTime::UNIX_EPOCH)
}

pub(super) fn push_layer(
    store: &TelemetryStore,
    client: &reqwest::blocking::Client,
    url: &str,
    pat: &str,
    device: &str,
    key: &str,
    layer: &str,
    vault_key_bytes: &[u8; 32],
    report: &mut CloudSyncReport,
) {
    let Some(doc) = store.active_memory_layer_document(layer).ok().flatten() else {
        return;
    };
    let meta = store.cloud_sync_meta_row(key).ok().flatten();
    let base_revision = meta.as_ref().map(|(rev, _, _, _)| *rev).unwrap_or(0);
    let local_hash = sha256_hex(doc.content.as_bytes());
    if let Some((_, Some(hash), state, _)) = meta.as_ref() {
        if state == "conflict" {
            report.skipped += 1;
            return;
        }
        if *hash == local_hash && state == "clean" {
            report.skipped += 1;
            return;
        }
    }
    let payload = match vault_encrypt(vault_key_bytes, doc.content.as_bytes()) {
        Ok(p) => p,
        Err(e) => {
            report.errors.push(format!("{key}: {e}"));
            return;
        }
    };
    let body = PutBody {
        content_hash: &local_hash,
        payload: b64_encode(&payload),
        updated_at: doc
            .published_at
            .clone()
            .unwrap_or_else(|| chrono::Utc::now().to_rfc3339()),
        device_id: device.to_string(),
    };
    let resp = client
        .put(format!("{url}/objects/{key}"))
        .bearer_auth(pat)
        .header("x-device-id", device)
        .header("If-Match", base_revision.to_string())
        .json(&body)
        .send();
    let resp = match resp {
        Ok(r) => r,
        Err(e) => {
            report.errors.push(format!("{key}: 推送失败 {e}"));
            return;
        }
    };
    match resp.status().as_u16() {
        200..=299 => {
            if let Ok(json) = resp.json::<serde_json::Value>() {
                let rev = json["revision"].as_i64().unwrap_or(base_revision);
                let _ = store.cloud_sync_meta_set(key, rev, Some(&local_hash), "clean");
                let _ =
                    store.cloud_sync_snapshot_set(key, rev, Some(&local_hash), Some(&doc.content));
            }
            report.pushed += 1;
        }
        409 => match fetch_object(client, url, pat, key) {
            Some(remote) => {
                record_layer_conflict(store, layer, vault_key_bytes, remote, report);
            }
            None => report.errors.push(format!("{key}: 冲突但无法读取远端版本")),
        },
        status => report.errors.push(format!("{key}: 推送失败 HTTP {status}")),
    }
}

pub(super) fn fetch_object(
    client: &reqwest::blocking::Client,
    url: &str,
    pat: &str,
    key: &str,
) -> Option<RemoteObject> {
    client
        .get(format!("{url}/objects/{key}"))
        .bearer_auth(pat)
        .send()
        .ok()?
        .error_for_status()
        .ok()?
        .json::<RemoteObject>()
        .ok()
}

pub(super) fn decrypt_remote_content(
    vault_key_bytes: &[u8; 32],
    obj: &RemoteObject,
    report: &mut CloudSyncReport,
) -> Option<String> {
    let blob = b64_decode(&obj.payload).or_else(|| {
        report
            .errors
            .push(format!("{}: 远端 payload 编码损坏", obj.key));
        None
    })?;
    let plain = vault_decrypt(vault_key_bytes, &blob)
        .map_err(|e| {
            report.errors.push(format!("{}: {e}", obj.key));
        })
        .ok()?;
    if sha256_hex(&plain) != obj.content_hash {
        report
            .errors
            .push(format!("{}: 远端内容哈希校验失败，已跳过", obj.key));
        return None;
    }
    Some(String::from_utf8_lossy(&plain).to_string())
}

pub(super) fn record_layer_conflict(
    store: &TelemetryStore,
    layer: &str,
    vault_key_bytes: &[u8; 32],
    obj: RemoteObject,
    report: &mut CloudSyncReport,
) -> bool {
    let key = obj.key.clone();
    let Some(remote_content) = decrypt_remote_content(vault_key_bytes, &obj, report) else {
        return false;
    };
    let local = store.active_memory_layer_document(layer).ok().flatten();
    let conflict = CloudSyncConflict {
        object_key: key.clone(),
        object_kind: layer.to_string(),
        base_content: store.cloud_sync_snapshot_content(&key).ok().flatten(),
        local_content: local.as_ref().map(|item| item.content.clone()),
        remote_content: Some(remote_content),
        local_memory_type: None,
        remote_memory_type: None,
        remote_revision: obj.revision,
        remote_content_hash: Some(obj.content_hash.clone()),
        local_updated_at: local.and_then(|item| item.published_at),
        remote_updated_at: Some(obj.updated_at),
        created_at: chrono::Utc::now().to_rfc3339(),
    };
    if let Err(error) = store.cloud_sync_conflict_upsert(&conflict) {
        report.errors.push(format!("{key}: 保存冲突失败 {error}"));
        return false;
    }
    let _ = store.cloud_sync_meta_set(&key, obj.revision, Some(&obj.content_hash), "conflict");
    report.conflicts += 1;
    true
}

pub(super) fn record_l1_conflict(
    store: &TelemetryStore,
    local: &crate::telemetry_store::LocalMemorySnapshot,
    vault_key_bytes: &[u8; 32],
    obj: RemoteObject,
    report: &mut CloudSyncReport,
) -> bool {
    let key = obj.key.clone();
    let Some(remote_plain) = decrypt_remote_content(vault_key_bytes, &obj, report) else {
        return false;
    };
    let remote: L1Payload = match serde_json::from_str(&remote_plain) {
        Ok(payload) => payload,
        Err(error) => {
            report
                .errors
                .push(format!("{key}: 远端记忆载荷无效 {error}"));
            return false;
        }
    };
    let local_payload = match local_l1_payload(store, local) {
        Ok(payload) => payload,
        Err(error) => {
            report.errors.push(format!("{key}: 读取本地领域标签失败 {error}"));
            return false;
        }
    };
    let local_plain = serde_json::to_string(&local_payload).unwrap_or_default();
    let conflict = CloudSyncConflict {
        object_key: key.clone(),
        object_kind: "l1".into(),
        base_content: store.cloud_sync_snapshot_content(&key).ok().flatten(),
        local_content: Some(local_plain),
        remote_content: Some(remote_plain),
        local_memory_type: Some(local.memory_type.clone()),
        remote_memory_type: Some(remote.memory_type),
        remote_revision: obj.revision,
        remote_content_hash: Some(obj.content_hash.clone()),
        local_updated_at: Some(local.updated_at.clone()),
        remote_updated_at: Some(remote.updated_at),
        created_at: chrono::Utc::now().to_rfc3339(),
    };
    if let Err(error) = store.cloud_sync_conflict_upsert(&conflict) {
        report.errors.push(format!("{key}: 保存冲突失败 {error}"));
        return false;
    }
    let _ = store.cloud_sync_meta_set(&key, obj.revision, Some(&obj.content_hash), "conflict");
    report.conflicts += 1;
    true
}

pub(super) fn record_l1_delete_conflict(
    store: &TelemetryStore,
    key: &str,
    _base_revision: i64,
    vault_key_bytes: &[u8; 32],
    obj: RemoteObject,
    report: &mut CloudSyncReport,
) -> bool {
    let Some(remote_plain) = decrypt_remote_content(vault_key_bytes, &obj, report) else {
        return false;
    };
    let remote: L1Payload = match serde_json::from_str(&remote_plain) {
        Ok(payload) => payload,
        Err(error) => {
            report
                .errors
                .push(format!("{key}: 远端记忆载荷无效 {error}"));
            return false;
        }
    };
    let conflict = CloudSyncConflict {
        object_key: key.to_string(),
        object_kind: "l1".into(),
        base_content: store.cloud_sync_snapshot_content(key).ok().flatten(),
        local_content: None,
        remote_content: Some(remote_plain),
        local_memory_type: None,
        remote_memory_type: Some(remote.memory_type),
        remote_revision: obj.revision,
        remote_content_hash: Some(obj.content_hash.clone()),
        local_updated_at: None,
        remote_updated_at: Some(remote.updated_at),
        created_at: chrono::Utc::now().to_rfc3339(),
    };
    if let Err(error) = store.cloud_sync_conflict_upsert(&conflict) {
        report
            .errors
            .push(format!("{key}: 保存删除冲突失败 {error}"));
        return false;
    }
    let _ = store.cloud_sync_meta_set(key, obj.revision, Some(&obj.content_hash), "conflict");
    report.conflicts += 1;
    true
}

/// 本机删掉了这条自定义记忆，同时其他设备把它改了。
///
/// 两边都是「有意的操作」：本地的删除不能拿来抹掉别人的编辑，别人的编辑也不能
/// 悄悄把删掉的记忆拉回来。交给用户选——保留删除、还是接受远端这份修改。
pub(super) fn record_remote_edit_vs_local_delete(
    store: &TelemetryStore,
    vault_key_bytes: &[u8; 32],
    obj: RemoteObject,
    report: &mut CloudSyncReport,
) -> bool {
    let key = obj.key.clone();
    let remote_content = decrypt_remote_content(vault_key_bytes, &obj, report);
    let conflict = CloudSyncConflict {
        object_key: key.clone(),
        object_kind: "l1".into(),
        base_content: store.cloud_sync_snapshot_content(&key).ok().flatten(),
        local_content: None,
        remote_content,
        local_memory_type: None,
        remote_memory_type: None,
        remote_revision: obj.revision,
        remote_content_hash: Some(obj.content_hash.clone()),
        local_updated_at: None,
        remote_updated_at: Some(obj.updated_at),
        created_at: chrono::Utc::now().to_rfc3339(),
    };
    if let Err(error) = store.cloud_sync_conflict_upsert(&conflict) {
        report
            .errors
            .push(format!("{key}: 保存删除冲突失败 {error}"));
        return false;
    }
    let _ = store.cloud_sync_meta_set(&key, obj.revision, Some(&obj.content_hash), "conflict");
    report.conflicts += 1;
    true
}

pub(super) fn apply_remote(
    store: &TelemetryStore,
    layer: &str,
    vault_key_bytes: &[u8; 32],
    obj: RemoteObject,
    report: &mut CloudSyncReport,
) -> bool {
    let key = obj.key.as_str();
    let blob = match b64_decode(&obj.payload) {
        Some(b) => b,
        None => {
            report.errors.push(format!("{key}: 远端 payload 编码损坏"));
            return false;
        }
    };
    let plain = match vault_decrypt(vault_key_bytes, &blob) {
        Ok(p) => p,
        Err(e) => {
            report.errors.push(format!("{key}: {e}"));
            return false;
        }
    };
    if sha256_hex(&plain) != obj.content_hash {
        report
            .errors
            .push(format!("{key}: 远端内容哈希校验失败，已跳过"));
        return false;
    }
    let content = String::from_utf8_lossy(&plain).to_string();
    if let Err(e) = store.upsert_published_layer_content(layer, &content) {
        report.errors.push(format!("{key}: 落地失败 {e}"));
        return false;
    }
    let _ = store.cloud_sync_meta_set(key, obj.revision, Some(&obj.content_hash), "clean");
    let _ =
        store.cloud_sync_snapshot_set(key, obj.revision, Some(&obj.content_hash), Some(&content));
    report.pulled += 1;
    true
}

/// 自定义 L1 推送：快照 diff——比对当前用户自定义条目与已知水位，
/// 内容变化（或新增）的对象走 CAS PUT；本地已删除但云端还有的对象
/// 推 DELETE（服务端落墓碑），使删除跨设备传播。
pub(super) fn push_l1(
    store: &TelemetryStore,
    client: &reqwest::blocking::Client,
    url: &str,
    pat: &str,
    device: &str,
    vault_key_bytes: &[u8; 32],
    report: &mut CloudSyncReport,
) {
    let items = match store.cloud_user_defined_l1_memories() {
        Ok(items) => items,
        Err(e) => {
            report.errors.push(format!("l1: 读取自定义记忆失败 {e}"));
            return;
        }
    };
    let metas: Vec<(String, i64, Option<String>, String, Option<String>)> = store
        .cloud_sync_meta_rows()
        .unwrap_or_default()
        .into_iter()
        .filter(|(key, _, _, _, _)| key.starts_with("l1-user:"))
        .collect();
    for item in &items {
        let key = format!("l1-user:{}", item.id);
        let payload = L1Payload {
            content: item.memory.clone(),
            memory_type: item.memory_type.clone(),
            updated_at: item.updated_at.clone(),
            domains: item.domains.clone(),
            event_time: item.event_time.clone(),
            created_at: Some(item.created_at.clone()),
        };
        let plain = serde_json::to_string(&payload).unwrap_or_default();
        let local_hash = sha256_hex(plain.as_bytes());
        let meta = metas.iter().find(|(k, _, _, _, _)| *k == key);
        if meta.is_some_and(|(_, _, _, state, _)| state == "conflict") {
            report.skipped += 1;
            continue;
        }
        if let Some((_, _, Some(hash), state, _)) = meta {
            if *hash == local_hash && state == "clean" {
                continue;
            }
        }
        let base_revision = meta.map(|(_, rev, _, _, _)| *rev).unwrap_or(0);
        let blob = match vault_encrypt(vault_key_bytes, plain.as_bytes()) {
            Ok(b) => b,
            Err(e) => {
                report.errors.push(format!("{key}: {e}"));
                continue;
            }
        };
        let body = PutBody {
            content_hash: &local_hash,
            payload: b64_encode(&blob),
            updated_at: payload.updated_at.clone(),
            device_id: device.to_string(),
        };
        let resp = client
            .put(format!("{url}/objects/{key}"))
            .bearer_auth(pat)
            .header("x-device-id", device)
            .header("If-Match", base_revision.to_string())
            .json(&body)
            .send();
        match resp {
            Ok(r) if r.status().is_success() => {
                let rev = r
                    .json::<serde_json::Value>()
                    .ok()
                    .and_then(|v| v["revision"].as_i64())
                    .unwrap_or(base_revision);
                let _ = store.cloud_sync_meta_set(&key, rev, Some(&local_hash), "clean");
                let _ = store.cloud_sync_snapshot_set(
                    &key, rev, Some(&local_hash), Some(&plain),
                );
                report.pushed += 1;
            }
            Ok(r) if r.status().as_u16() == 409 => {
                if let Some(remote) = fetch_object(client, url, pat, &key) {
                    record_l1_conflict(store, item, vault_key_bytes, remote, report);
                } else {
                    report.errors.push(format!("{key}: 冲突但无法读取远端版本"));
                }
            }
            Ok(r) => report
                .errors
                .push(format!("{key}: 推送失败 HTTP {}", r.status())),
            Err(e) => report.errors.push(format!("{key}: 推送失败 {e}")),
        }
    }
    // 本地删除传播：水位里有、本地已无对应条目 → 推墓碑。
    let live_ids: Vec<String> = items
        .iter()
        .map(|item| format!("l1-user:{}", item.id))
        .collect();
    for (key, revision, _, state, _) in metas {
        if !live_ids.contains(&key) {
            if state == "conflict" {
                report.skipped += 1;
                continue;
            }
            match client
                .delete(format!("{url}/objects/{key}"))
                .bearer_auth(pat)
                .header("x-device-id", device)
                .header("If-Match", revision.to_string())
                .send()
            {
                Ok(r) if r.status().is_success() || r.status().as_u16() == 404 => {
                    let _ = store.cloud_sync_meta_delete(&key);
                    report.pushed += 1;
                }
                Ok(r) if r.status().as_u16() == 409 => {
                    if let Some(remote) = fetch_object(client, url, pat, &key) {
                        record_l1_delete_conflict(
                            store,
                            &key,
                            revision,
                            vault_key_bytes,
                            remote,
                            report,
                        );
                    } else {
                        report
                            .errors
                            .push(format!("{key}: 删除冲突但无法读取远端版本"));
                    }
                }
                Ok(r) => report
                    .errors
                    .push(format!("{key}: 删除推送失败 HTTP {}", r.status())),
                Err(e) => report.errors.push(format!("{key}: 删除推送失败 {e}")),
            }
        }
    }
}

/// Publish the precise ledger and a daily projection for older clients.
pub(super) fn push_usage(
    store: &TelemetryStore,
    client: &reqwest::blocking::Client,
    url: &str,
    pat: &str,
    device: &str,
    vault_key_bytes: &[u8; 32],
    report: &mut CloudSyncReport,
) {
    let payloads = store.cloud_usage_ledger().and_then(|ledger| {
        let rows = store.usage_day_aggregates()?;
        Ok([
            ("usage-ledger", serde_json::to_vec(&ledger).map_err(|e| e.to_string())?),
            ("usage-agg", serde_json::to_vec(&rows).map_err(|e| e.to_string())?),
        ])
    });
    match payloads {
        Ok(payloads) => for (prefix, plain) in payloads {
            let key = format!("{prefix}:{}", device.replace(':', "-"));
            push_usage_payload(store, client, url, pat, device, vault_key_bytes, report, &key, &plain);
        },
        Err(error) => report.errors.push(format!("用量导出失败：{error}")),
    }
}

pub(super) fn push_usage_payload(
    store: &TelemetryStore,
    client: &reqwest::blocking::Client,
    url: &str,
    pat: &str,
    device: &str,
    vault_key_bytes: &[u8; 32],
    report: &mut CloudSyncReport,
    key: &str,
    plain: &[u8],
) {
    let local_hash = sha256_hex(plain);
    if let Some((_, Some(hash), state, _)) = store.cloud_sync_meta_row(&key).ok().flatten() {
        if hash == local_hash && state == "clean" {
            return;
        }
    }
    let base_revision = store
        .cloud_sync_meta_row(&key)
        .ok()
        .flatten()
        .map(|(rev, _, _, _)| rev)
        .unwrap_or(0);
    let blob = match vault_encrypt(vault_key_bytes, &plain) {
        Ok(b) => b,
        Err(e) => {
            report.errors.push(format!("{key}: {e}"));
            return;
        }
    };
    let body = PutBody {
        content_hash: &local_hash,
        payload: b64_encode(&blob),
        updated_at: chrono::Utc::now().to_rfc3339(),
        device_id: device.to_string(),
    };
    let resp = client
        .put(format!("{url}/objects/{key}"))
        .bearer_auth(pat)
        .header("x-device-id", device)
        .header("If-Match", base_revision.to_string())
        .json(&body)
        .send();
    match resp {
        Ok(r) if r.status().is_success() => {
            let rev = r
                .json::<serde_json::Value>()
                .ok()
                .and_then(|v| v["revision"].as_i64())
                .unwrap_or(base_revision);
            let _ = store.cloud_sync_meta_set(&key, rev, Some(&local_hash), "clean");
            report.pushed += 1;
        }
        // Per-device usage objects are single-writer. Pricing is shared: on
        // a stale CAS, pull the winning revision and re-merge next sync.
        Ok(r) if r.status().as_u16() == 409 && key != USAGE_PRICING_KEY => {
            let current_rev = r
                .json::<serde_json::Value>()
                .ok()
                .and_then(|v| v["current_revision"].as_i64())
                .unwrap_or(-1);
            if current_rev < 0 {
                report
                    .errors
                    .push(format!("{key}: 冲突且无法获取远端修订号"));
                return;
            }
            let forced = client
                .put(format!("{url}/objects/{key}"))
                .bearer_auth(pat)
                .header("x-device-id", device)
                .header("If-Match", current_rev.to_string())
                .json(&body)
                .send();
            match forced {
                Ok(r) if r.status().is_success() => {
                    let rev = r
                        .json::<serde_json::Value>()
                        .ok()
                        .and_then(|v| v["revision"].as_i64())
                        .unwrap_or(current_rev);
                    let _ = store.cloud_sync_meta_set(&key, rev, Some(&local_hash), "clean");
                    report.pushed += 1;
                }
                Ok(r) => report
                    .errors
                    .push(format!("{key}: 用量推送失败 HTTP {}", r.status())),
                Err(e) => report.errors.push(format!("{key}: 用量推送失败 {e}")),
            }
        }
        Ok(r) => report
            .errors
            .push(format!("{key}: 用量推送失败 HTTP {}", r.status())),
        Err(e) => report.errors.push(format!("{key}: 用量推送失败 {e}")),
    }
}

pub(super) fn pull(
    store: &TelemetryStore,
    client: &reqwest::blocking::Client,
    url: &str,
    pat: &str,
    vault_key_bytes: &[u8; 32],
    report: &mut CloudSyncReport,
    force_full: bool,
) {
    let since = if force_full {
        0
    } else {
        store
            .app_setting_get::<i64>(SETTING_PULL_CURSOR)
            .unwrap_or(0)
    };
    let resp = match client
        .get(format!("{url}/objects"))
        .query(&[("since_rev", since.to_string())])
        .bearer_auth(pat)
        .send()
    {
        Ok(r) => r,
        Err(e) => {
            report.errors.push(format!("拉取失败 {e}"));
            return;
        }
    };
    if !resp.status().is_success() {
        report
            .errors
            .push(format!("拉取失败 HTTP {}", resp.status()));
        return;
    }
    let list = match resp.json::<RemoteList>() {
        Ok(l) => l,
        Err(e) => {
            report.errors.push(format!("拉取响应解析失败 {e}"));
            return;
        }
    };
    let RemoteList {
        objects,
        tombstones,
        revision,
    } = list;
    let device = device_id(store);
    let objects: Vec<RemoteObject> = objects
        .into_iter()
        .filter(|obj| {
            if obj.key.starts_with("usage:") {
                // 旧版逐条账本分片：不再同步，直接从服务端清除。
                let _ = client
                    .delete(format!("{url}/objects/{}", obj.key))
                    .bearer_auth(pat)
                    .header("x-device-id", &device)
                    .send();
                let _ = store.cloud_sync_meta_delete(&obj.key);
                false
            } else {
                true
            }
        })
        .collect();
    // 出错时绝不推进游标：下一轮必须还能重试这些对象。
    if apply_remote_objects(store, &objects, &tombstones, vault_key_bytes, report) {
        let _ = store.app_setting_set(SETTING_PULL_CURSOR, &revision);
    }
}

pub(super) fn automatic_deletion_ids(tombstones: &[RemoteTombstone]) -> Vec<String> {
    tombstones.iter().filter_map(|tomb| tomb.key.strip_prefix("l1-auto:").map(str::to_string)).collect()
}

/// 把一批远端对象落地到本地，与传输方式无关：自建服务端、WebDAV、S3 共用同一套
/// 解密 → 验哈希 → 与本地水位比对 → 落地或记冲突的流程。
///
/// 返回本轮是否没有新增错误。返回 false 时调用方不应推进游标 / 回写信封，
/// 否则一条解不开的密文或一个错口令会永久跳过。
pub(super) fn apply_remote_objects(
    store: &TelemetryStore,
    objects: &[RemoteObject],
    tombstones: &[RemoteTombstone],
    vault_key_bytes: &[u8; 32],
    report: &mut CloudSyncReport,
) -> bool {
    let errors_before = report.errors.len();
    // The catalog is independent of memory records. Apply it first so deletion
    // markers also block definitions embedded in older per-memory payloads.
    for obj in objects.iter().filter(|obj| obj.key == MODEL_CONFIG_KEY) {
        let meta = store.cloud_sync_meta_row(&obj.key).ok().flatten();
        if meta.as_ref().is_some_and(|(_, hash, _, _)| hash.as_deref() == Some(obj.content_hash.as_str())) {
            report.skipped += 1;
            continue;
        }
        let Some(plain) = decrypt_remote_content(vault_key_bytes, obj, report) else { return false };
        let config: crate::model_sync::CloudModelConfig = match serde_json::from_str(&plain) {
            Ok(config) => config,
            Err(error) => {
                report.errors.push(format!("模型配置解析失败：{error}"));
                return false;
            }
        };
        match crate::model_sync::apply_model_config(
            store,
            crate::model_registry::native_master_keys(),
            vault_key_bytes,
            &config,
        ) {
            Ok((applied, skipped_items)) => {
                let _ = store.cloud_sync_meta_set(&obj.key, obj.revision, Some(&obj.content_hash), "clean");
                if applied > 0 {
                    report.pulled += 1;
                } else {
                    report.skipped += 1;
                }
                report.skipped += skipped_items as u32;
            }
            Err(error) => {
                report.errors.push(format!("模型配置落地失败：{error}"));
                return false;
            }
        }
    }
    for obj in objects.iter().filter(|obj| obj.key == DOMAIN_CATALOG_KEY) {
        let meta = store.cloud_sync_meta_row(&obj.key).ok().flatten();
        if meta.as_ref().is_some_and(|(_, hash, _, _)| hash.as_deref() == Some(obj.content_hash.as_str())) {
            report.skipped += 1;
            continue;
        }
        let Some(plain) = decrypt_remote_content(vault_key_bytes, obj, report) else { return false };
        let catalog: CloudDomainCatalog = match serde_json::from_str(&plain) {
            Ok(catalog) => catalog,
            Err(error) => {
                report.errors.push(format!("领域标签目录解析失败：{error}"));
                return false;
            }
        };
        if let Err(error) = store.merge_cloud_domain_catalog(&catalog) {
            report.errors.push(format!("领域标签目录导入失败：{error}"));
            return false;
        }
        if let Err(error) = store.cloud_sync_meta_set(&obj.key, obj.revision, Some(&obj.content_hash), "clean") {
            report.errors.push(format!("领域标签目录同步水位保存失败：{error}"));
            return false;
        }
        report.pulled += 1;
    }
    // Retire old identities before importing any aggregate. Otherwise a stale
    // source object can briefly reinsert an ID this same envelope has deleted.
    let deleted_l1_ids = automatic_deletion_ids(tombstones);
    if !deleted_l1_ids.is_empty() {
        match store.apply_l1_deletion_tombstones(&deleted_l1_ids) {
            Ok(applied) => report.pulled += applied as u32,
            Err(error) => {
                report.errors.push(format!("l1-auto 删除标记落地失败：{error}"));
                return false;
            }
        }
    }
    // Retags reference L1 IDs: land memories first, regardless of server order.
    let mut ordered_objects: Vec<_> = objects.iter().filter(|obj| obj.key != DOMAIN_CATALOG_KEY).collect();
    ordered_objects.sort_by_key(|obj| (
        obj.key.starts_with("tag-overrides:"), !obj.key.starts_with("usage-ledger:"),
    ));
    for obj in ordered_objects.into_iter().cloned() {
        let meta = store.cloud_sync_meta_row(&obj.key).ok().flatten();
        // 信封模式每轮都拿到全量对象，所以必须先问一句「远端其实有没有变」：
        //   · 远端 == 上次同步的水位 → 远端没有新东西。本地若有改动，那是本地的新进度，
        //     留给推送阶段，绝不能当成「两边都改过」的冲突（否则本机改动永远推不上去，
        //     且每轮重复报同一个假冲突）。
        //   · 冲突未人工处理 → 保持冲突，等用户裁决，不能被新版本静默覆盖。
        // 逐对象模式里服务端只回增量，这一层短路同样成立、只是那时大多命中不到。
        if let Some((_, Some(hash), state, _)) = meta.as_ref() {
            if *hash == obj.content_hash || state == "conflict" {
                report.skipped += 1;
                continue;
            }
        }
        if let Some(id) = obj.key.strip_prefix("l1-user:") {
            // 本机同步过这条却已经删掉：绝不能把它落地回来，否则本机的删除永远传不出去
            // （apply 排在 build 之前，一旦落地，墓碑判定就再也看不见它）。
            // 远端在此期间被人改过则没法自动合并，记成冲突交给用户裁决。
            let local_gone = match store.find_user_defined_l1(id) {
                Ok(local) => local.is_none(),
                Err(error) => {
                    report.errors.push(format!("{}: 读取本地记忆失败 {error}", obj.key));
                    continue;
                }
            };
            if local_gone && meta.is_some() {
                // dirty 只可能来自冲突裁决：用户已经选了「保留本地（删除）」，
                // 这一票今天就生效，别每轮再记一次同样的冲突把它钉死在原地。
                let conflicted = meta.as_ref().is_some_and(|(_, _, state, _)| {
                    state == "conflict" || state == "dirty"
                });
                if !conflicted {
                    record_remote_edit_vs_local_delete(store, vault_key_bytes, obj.clone(), report);
                }
                report.skipped += 1;
                continue;
            }
            apply_remote_l1(store, id.to_string(), vault_key_bytes, obj, report);
            continue;
        }
        if obj.key == USAGE_PRICING_KEY {
            let Some(plain) = decrypt_remote_content(vault_key_bytes, &obj, report) else { continue };
            match store.merge_usage_pricing(&plain).and_then(|changed| {
                store.cloud_sync_meta_set(&obj.key, obj.revision, Some(&obj.content_hash), "clean")?;
                Ok(changed)
            }) {
                Ok(true) => report.pulled += 1,
                Ok(false) => report.skipped += 1,
                Err(error) => report.errors.push(format!("{USAGE_PRICING_KEY}: {error}")),
            }
            continue;
        }
        if let Some(rest) = obj.key.strip_prefix("usage-ledger:") {
            apply_remote_usage_ledger(store, rest.to_string(), vault_key_bytes, obj, report);
            continue;
        }
        if let Some(rest) = obj.key.strip_prefix("usage-agg:") {
            apply_remote_usage(store, rest.to_string(), vault_key_bytes, obj, report);
            continue;
        }
        if let Some(rest) = obj.key.strip_prefix("l1-auto-agg:") {
            apply_remote_extracted(store, rest.to_string(), vault_key_bytes, obj, report);
            continue;
        }
        if let Some(layer) = obj.key.strip_suffix(":provenance").map(str::to_string) {
            if SYNC_LAYERS.contains(&layer.as_str()) {
                apply_remote_provenance(store, &layer, vault_key_bytes, obj, report);
            }
            continue;
        }
        if let Some(rest) = obj.key.strip_prefix("user-state:") {
            apply_remote_user_state(store, rest.to_string(), vault_key_bytes, obj, report);
            continue;
        }
        if let Some(rest) = obj.key.strip_prefix("tag-overrides:") {
            apply_remote_tag_overrides(store, rest.to_string(), vault_key_bytes, obj, report);
            continue;
        }
        let Some(layer) = obj.key.strip_suffix(":published").map(str::to_string) else {
            continue;
        };
        if !SYNC_LAYERS.contains(&layer.as_str()) {
            continue;
        }
        let dirty = meta
            .as_ref()
            .map(|(_, _, state, _)| state == "dirty")
            .unwrap_or(false);
        if !dirty {
            apply_remote(store, &layer, vault_key_bytes, obj, report);
        } else {
            record_layer_conflict(store, &layer, vault_key_bytes, obj, report);
        }
    }
    // 墓碑：其他设备删除的自定义 L1 在本地同步删除（仅 user_defined 条目）。
    // `l1-auto:` 墓碑是用户对提取记忆的删除决策：对所有设备生效——本地行
    // （无论本机提取还是他机镜像）删除并记入本地墓碑表，防重新提取/镜像。
    for tomb in tombstones.iter().cloned() {
        if tomb.key.starts_with("l1-auto:") { continue; } // Applied atomically before aggregates.
        let Some(id) = tomb.key.strip_prefix("l1-user:") else {
            continue;
        };
        let local = match store.find_user_defined_l1(id) {
            Ok(local) => local,
            Err(error) => {
                report.errors.push(format!("{}: 读取本地记忆失败 {error}", tomb.key));
                continue;
            }
        };
        let meta = store.cloud_sync_meta_row(&tomb.key).ok().flatten();
        if meta.as_ref().is_some_and(|(_, _, state, _)| state == "conflict") {
            report.skipped += 1;
            continue;
        }
        let local_payload = match local.as_ref().map(|item| local_l1_payload(store, item)).transpose() {
            Ok(payload) => payload,
            Err(error) => {
                report.errors.push(format!("{}: 读取本地领域标签失败 {error}", tomb.key));
                continue;
            }
        };
        let locally_changed = if let Some(payload) = local_payload.as_ref() {
            if meta.as_ref().is_some_and(|(_, _, state, _)| state == "dirty") {
                true
            } else {
                match l1_matches_known_hash(
                    store,
                    &tomb.key,
                    payload,
                    meta.as_ref().and_then(|(_, hash, _, _)| hash.as_deref()),
                ) {
                    Ok(matches) => !matches,
                    Err(error) => {
                        report.errors.push(format!("{}: 读取同步基线失败 {error}", tomb.key));
                        continue;
                    }
                }
            }
        } else {
            false
        };
        if locally_changed {
            let conflict = CloudSyncConflict {
                object_key: tomb.key.clone(),
                object_kind: "l1".into(),
                base_content: store.cloud_sync_snapshot_content(&tomb.key).ok().flatten(),
                local_content: local_payload.as_ref().and_then(|payload| serde_json::to_string(payload).ok()),
                remote_content: None,
                local_memory_type: None,
                remote_memory_type: None,
                remote_revision: tomb.revision,
                remote_content_hash: None,
                local_updated_at: None,
                remote_updated_at: Some(tomb.deleted_at),
                created_at: chrono::Utc::now().to_rfc3339(),
            };
            match store.cloud_sync_conflict_upsert(&conflict) {
                Ok(()) => {
                    let _ = store.cloud_sync_meta_set(&tomb.key, tomb.revision, None, "conflict");
                    report.conflicts += 1;
                }
                Err(error) => report.errors.push(format!("{}: 保存删除冲突失败 {error}", tomb.key)),
            }
            continue;
        }
        match store.delete_synced_l1_memory(id) {
            Ok(true) => report.pulled += 1,
            Ok(false) => {}
            Err(e) => {
                report.errors.push(format!("{}: 删除落地失败 {e}", tomb.key));
                continue;
            }
        }
        let _ = store.cloud_sync_meta_delete(&tomb.key);
    }
    // 冲突是本地持久记录，可以随游标一起确认；密文损坏或口令错误则不行。
    report.errors.len() == errors_before
}

pub(super) fn apply_remote_usage_ledger(
    store: &TelemetryStore,
    device_suffix: String,
    vault_key_bytes: &[u8; 32],
    obj: RemoteObject,
    report: &mut CloudSyncReport,
) -> bool {
    if device_suffix == device_id(store).replace(':', "-") {
        let _ = store.cloud_sync_meta_set(&obj.key, obj.revision, Some(&obj.content_hash), "clean");
        report.skipped += 1;
        return true;
    }
    let Some(plain) = decrypt_remote_content(vault_key_bytes, &obj, report) else { return false };
    let ledger: CloudUsageLedger = match serde_json::from_str(&plain) {
        Ok(ledger) => ledger,
        Err(error) => {
            report.errors.push(format!("{}: 用量账本解析失败 {error}", obj.key));
            return false;
        }
    };
    match store.replace_remote_usage_ledger(&device_suffix, obj.revision, &ledger) {
        Ok(imported) => {
            let _ = store.cloud_sync_meta_set(&obj.key, obj.revision, Some(&obj.content_hash), "clean");
            report.pulled += 1;
            report.usage_imported += imported as u32;
            true
        }
        Err(error) => {
            report.errors.push(format!("{}: 用量账本落地失败 {error}", obj.key));
            false
        }
    }
}

/// 远端用量总量统计落地：解密验哈希 → 整设备覆盖 usage_remote_totals。
/// 本设备自己的对象跳过落地（推送阶段保证本地为源），只对齐水位。
pub(super) fn apply_remote_usage(
    store: &TelemetryStore,
    device_suffix: String,
    vault_key_bytes: &[u8; 32],
    obj: RemoteObject,
    report: &mut CloudSyncReport,
) -> bool {
    let device = device_id(store).replace(':', "-");
    if device_suffix == device || store.has_remote_usage_ledger(&device_suffix).unwrap_or(false) {
        let _ = store.cloud_sync_meta_set(&obj.key, obj.revision, Some(&obj.content_hash), "clean");
        report.skipped += 1;
        return true;
    }
    let blob = match b64_decode(&obj.payload) {
        Some(b) => b,
        None => {
            report
                .errors
                .push(format!("usage-agg: 远端 payload 编码损坏 ({})", obj.key));
            return false;
        }
    };
    let plain = match vault_decrypt(vault_key_bytes, &blob) {
        Ok(p) => p,
        Err(e) => {
            report.errors.push(format!("usage-agg: {e} ({})", obj.key));
            return false;
        }
    };
    if sha256_hex(&plain) != obj.content_hash {
        report
            .errors
            .push(format!("usage-agg: 远端哈希校验失败，已跳过 ({})", obj.key));
        return false;
    }
    let rows: Vec<UsageDayAggregate> = match serde_json::from_slice(&plain) {
        Ok(r) => r,
        Err(e) => {
            report
                .errors
                .push(format!("usage-agg: 载荷解析失败 {e} ({})", obj.key));
            return false;
        }
    };
    match store.replace_remote_usage_totals(&device_suffix, &rows) {
        Ok(imported) => {
            let _ =
                store.cloud_sync_meta_set(&obj.key, obj.revision, Some(&obj.content_hash), "clean");
            report.pulled += 1;
            report.usage_imported += imported as u32;
        }
        Err(e) => {
            report
                .errors
                .push(format!("usage-agg: 落地失败 {e} ({})", obj.key));
            return false;
        }
    }
    true
}

/// 远端跨会话提取记忆聚合落地。己方对象只对齐水位（推送阶段保证本地为
/// 源）；对端对象解密验哈希后按设备镜像：新行落成只读镜像
/// （`origin_device` = 来源设备），已有镜像刷新内容，聚合中消失的 id
/// 修剪——对端的删除/重整理随之传播。
pub(super) fn apply_remote_extracted(
    store: &TelemetryStore,
    device_suffix: String,
    vault_key_bytes: &[u8; 32],
    obj: RemoteObject,
    report: &mut CloudSyncReport,
) -> bool {
    let device = device_id(store).replace(':', "-");
    if device_suffix == device {
        let _ = store.cloud_sync_meta_set(&obj.key, obj.revision, Some(&obj.content_hash), "clean");
        report.skipped += 1;
        return true;
    }
    let Some(blob) = b64_decode(&obj.payload) else {
        report
            .errors
            .push(format!("l1-auto-agg: 远端 payload 编码损坏 ({})", obj.key));
        return false;
    };
    let plain = match vault_decrypt(vault_key_bytes, &blob) {
        Ok(plain) => plain,
        Err(e) => {
            report.errors.push(format!("l1-auto-agg: {e} ({})", obj.key));
            return false;
        }
    };
    if sha256_hex(&plain) != obj.content_hash {
        report
            .errors
            .push(format!("l1-auto-agg: 远端哈希校验失败，已跳过 ({})", obj.key));
        return false;
    }
    let rows: Vec<CloudL1Memory> =
        match serde_json::from_slice(&plain) {
            Ok(rows) => rows,
            Err(e) => {
                report
                    .errors
                    .push(format!("l1-auto-agg: 载荷解析失败 {e} ({})", obj.key));
                return false;
            }
        };
    match store.sync_peer_extracted_l1(&device_suffix, &rows) {
        Ok((landed, pruned)) => {
            let _ =
                store.cloud_sync_meta_set(&obj.key, obj.revision, Some(&obj.content_hash), "clean");
            if landed > 0 || pruned > 0 {
                report.pulled += 1;
            } else {
                report.skipped += 1;
            }
        }
        Err(e) => {
            report
                .errors
                .push(format!("l1-auto-agg: 落地失败 {e} ({})", obj.key));
            return false;
        }
    }
    true
}

/// 远端 L2/L3 来源证据落地：己方对象只对齐水位；对端对象按发布时间较新者胜。
pub(super) fn apply_remote_provenance(
    store: &TelemetryStore,
    layer: &str,
    vault_key_bytes: &[u8; 32],
    obj: RemoteObject,
    report: &mut CloudSyncReport,
) -> bool {
    let Some(blob) = b64_decode(&obj.payload) else {
        report.errors.push(format!("{}: 远端 payload 编码损坏", obj.key));
        return false;
    };
    let plain = match vault_decrypt(vault_key_bytes, &blob) {
        Ok(plain) => plain,
        Err(e) => {
            report.errors.push(format!("{}: {e}", obj.key));
            return false;
        }
    };
    if sha256_hex(&plain) != obj.content_hash {
        report.errors.push(format!("{}: 远端哈希校验失败，已跳过", obj.key));
        return false;
    }
    let provenance: crate::telemetry_store::CloudLayerProvenance = match serde_json::from_slice(&plain) {
        Ok(provenance) => provenance,
        Err(e) => {
            report.errors.push(format!("{}: 载荷解析失败 {e}", obj.key));
            return false;
        }
    };
    let local = store.cloud_layer_provenance(layer).ok().flatten();
    let local_newer = local
        .as_ref()
        .and_then(|item| item.published_at.as_deref())
        .zip(provenance.published_at.as_deref())
        .is_some_and(|(local_at, remote_at)| local_at > remote_at);
    if local_newer {
        report.skipped += 1;
        return true;
    }
    match store.apply_layer_provenance(layer, &provenance) {
        Ok(()) => {
            let _ = store.cloud_sync_meta_set(&obj.key, obj.revision, Some(&obj.content_hash), "clean");
            report.pulled += 1;
        }
        Err(e) => {
            report.errors.push(format!("{}: 落地失败 {e}", obj.key));
            return false;
        }
    }
    true
}

/// 远端显式用户状态落地：己方对象只对齐水位；对端对象整表替换该设备的贡献。
pub(super) fn apply_remote_user_state(
    store: &TelemetryStore,
    device_suffix: String,
    vault_key_bytes: &[u8; 32],
    obj: RemoteObject,
    report: &mut CloudSyncReport,
) -> bool {
    let device = device_id(store).replace(':', "-");
    if device_suffix == device {
        let _ = store.cloud_sync_meta_set(&obj.key, obj.revision, Some(&obj.content_hash), "clean");
        report.skipped += 1;
        return true;
    }
    let Some(blob) = b64_decode(&obj.payload) else {
        report.errors.push(format!("user-state: 远端 payload 编码损坏 ({})", obj.key));
        return false;
    };
    let plain = match vault_decrypt(vault_key_bytes, &blob) {
        Ok(plain) => plain,
        Err(e) => {
            report.errors.push(format!("user-state: {e} ({})", obj.key));
            return false;
        }
    };
    if sha256_hex(&plain) != obj.content_hash {
        report.errors.push(format!("user-state: 远端哈希校验失败，已跳过 ({})", obj.key));
        return false;
    }
    let entries: Vec<crate::telemetry_store::CloudUserStateEntry> = match serde_json::from_slice(&plain) {
        Ok(entries) => entries,
        Err(e) => {
            report.errors.push(format!("user-state: 载荷解析失败 {e} ({})", obj.key));
            return false;
        }
    };
    match store.apply_peer_user_state(&device_suffix, &entries) {
        Ok(()) => {
            let _ = store.cloud_sync_meta_set(&obj.key, obj.revision, Some(&obj.content_hash), "clean");
            report.pulled += 1;
        }
        Err(e) => {
            report.errors.push(format!("user-state: 落地失败 {e} ({})", obj.key));
            return false;
        }
    }
    true
}

/// 远端重分类落地：检查点较新者胜，镜像与本机记录都可被更新的分类收敛。
pub(super) fn apply_remote_tag_overrides(
    store: &TelemetryStore,
    device_suffix: String,
    vault_key_bytes: &[u8; 32],
    obj: RemoteObject,
    report: &mut CloudSyncReport,
) -> bool {
    let device = device_id(store).replace(':', "-");
    if device_suffix == device {
        let _ = store.cloud_sync_meta_set(&obj.key, obj.revision, Some(&obj.content_hash), "clean");
        report.skipped += 1;
        return true;
    }
    let Some(blob) = b64_decode(&obj.payload) else {
        report.errors.push(format!("tag-overrides: 远端 payload 编码损坏 ({})", obj.key));
        return false;
    };
    let plain = match vault_decrypt(vault_key_bytes, &blob) {
        Ok(plain) => plain,
        Err(e) => {
            report.errors.push(format!("tag-overrides: {e} ({})", obj.key));
            return false;
        }
    };
    if sha256_hex(&plain) != obj.content_hash {
        report.errors.push(format!("tag-overrides: 远端哈希校验失败，已跳过 ({})", obj.key));
        return false;
    }
    let overrides: Vec<crate::telemetry_store::CloudTagOverride> = match serde_json::from_slice(&plain) {
        Ok(overrides) => overrides,
        Err(e) => {
            report.errors.push(format!("tag-overrides: 载荷解析失败 {e} ({})", obj.key));
            return false;
        }
    };
    match store.apply_peer_tag_overrides(&overrides) {
        Ok(()) => {
            let _ = store.cloud_sync_meta_set(&obj.key, obj.revision, Some(&obj.content_hash), "clean");
            report.pulled += 1;
        }
        Err(e) => {
            report.errors.push(format!("tag-overrides: 落地失败 {e} ({})", obj.key));
            return false;
        }
    }
    true
}

/// 远端自定义 L1 落地：解密验哈希 → 与本地比对 → upsert 或按 updated_at 裁决。
pub(super) fn apply_remote_l1(
    store: &TelemetryStore,
    id: String,
    vault_key_bytes: &[u8; 32],
    obj: RemoteObject,
    report: &mut CloudSyncReport,
) -> bool {
    let blob = match b64_decode(&obj.payload) {
        Some(b) => b,
        None => {
            report
                .errors
                .push(format!("l1-user:{id}: 远端 payload 编码损坏"));
            return false;
        }
    };
    let plain = match vault_decrypt(vault_key_bytes, &blob) {
        Ok(p) => p,
        Err(e) => {
            report.errors.push(format!("l1-user:{id}: {e}"));
            return false;
        }
    };
    if sha256_hex(&plain) != obj.content_hash {
        report
            .errors
            .push(format!("l1-user:{id}: 远端内容哈希校验失败，已跳过"));
        return false;
    }
    let payload: L1Payload = match serde_json::from_slice(&plain) {
        Ok(p) => p,
        Err(e) => {
            report
                .errors
                .push(format!("l1-user:{id}: 载荷解析失败 {e}"));
            return false;
        }
    };
    let meta = store.cloud_sync_meta_row(&obj.key).ok().flatten();
    // conflict：等用户裁决；dirty：用户已经在冲突面板选了「保留本地」。两种情况
    // 本地都是权威，本 rv 不能拿远端内容覆盖它，也不能再记一条新冲突。
    if meta
        .as_ref()
        .is_some_and(|(_, _, state, _)| state == "conflict" || state == "dirty")
    {
        report.skipped += 1;
        return false;
    }
    // 本地已有同 hash → 只对齐水位。
    let local = match store.find_user_defined_l1(&id) {
        Ok(local) => local,
        Err(error) => {
            report.errors.push(format!("l1-user:{id}: 读取本地记忆失败 {error}"));
            return false;
        }
    };
    if let Some(item) = local {
        let local_payload = match local_l1_payload(store, &item) {
            Ok(payload) => payload,
            Err(error) => {
                report.errors.push(format!("l1-user:{id}: 读取本地领域标签失败 {error}"));
                return false;
            }
        };
        let local_plain = serde_json::to_string(&local_payload).unwrap_or_default();
        if sha256_hex(local_plain.as_bytes()) == obj.content_hash {
            let _ =
                store.cloud_sync_meta_set(&obj.key, obj.revision, Some(&obj.content_hash), "clean");
            let _ = store.cloud_sync_snapshot_set(
                &obj.key,
                obj.revision,
                Some(&obj.content_hash),
                Some(&String::from_utf8_lossy(&plain)),
            );
            report.skipped += 1;
            return true;
        }
        // 内容不同且本地不是已对齐的旧版本，说明双方都改过同一记忆。
        // 保留双方，等待用户选择，绝不能拿设备时钟静默裁决。
        let local_changed = match l1_matches_known_hash(
            store,
            &obj.key,
            &local_payload,
            meta.as_ref().and_then(|(_, hash, _, _)| hash.as_deref()),
        ) {
            Ok(matches) => !matches,
            Err(error) => {
                report.errors.push(format!("l1-user:{id}: 读取同步基线失败 {error}"));
                return false;
            }
        };
        if local_changed {
            return record_l1_conflict(store, &item, vault_key_bytes, obj, report);
        }
        if meta
            .as_ref()
            .is_some_and(|(_, _, state, _)| state == "dirty")
        {
            return false;
        }
    }
    if let Err(e) = store.upsert_synced_l1_memory_full(
        &id,
        &payload.content,
        &payload.memory_type,
        &payload.updated_at,
        payload.domains.as_deref(),
        payload.event_time.as_deref(),
        payload.created_at.as_deref(),
    ) {
        report.errors.push(format!("l1-user:{id}: 落地失败 {e}"));
        return false;
    }
    let _ = store.cloud_sync_meta_set(&obj.key, obj.revision, Some(&obj.content_hash), "clean");
    let _ = store.cloud_sync_snapshot_set(
        &obj.key,
        obj.revision,
        Some(&obj.content_hash),
        Some(&String::from_utf8_lossy(&plain)),
    );
    report.pulled += 1;
    true
}

/// WebDAV / S3 与自建服务端的公共前置校验。
pub(super) fn ready(config: &VaultConfig) -> Result<(), String> {
    if !config.enabled {
        return Err("云端记忆库未启用".into());
    }
    if config.password.is_empty() {
        return Err("未设置同步密码：请到「设置 → 云端记忆库」保存同步密码".into());
    }
    Ok(())
}

pub(super) fn run_sync(store: &TelemetryStore) -> Result<CloudSyncReport, String> {
    let config = vault_config(store)?;
    ready(&config)?;
    if config.remote.kind != RemoteKind::Server {
        return run_sync_envelope(store, &config);
    }
    let url = config.remote.url.trim().trim_end_matches('/').to_string();
    let pat = config.remote.credential.clone();
    if url.is_empty() || pat.is_empty() {
        return Err("云端记忆库未配置服务端 URL 或 PAT".into());
    }
    let key = vault_key(&config.password);
    let client = http_client();
    let device = device_id(store);
    let mut report = CloudSyncReport {
        pushed: 0,
        pulled: 0,
        skipped: 0,
        conflicts: 0,
        usage_imported: 0,
        errors: Vec::new(),
    };
    // Pull first so a freshly installed device obtains the vault before it
    // attempts any local write.  A second pull captures remote changes that
    // arrived while this round was uploading.
    pull(store, &client, &url, &pat, &key, &mut report, false);
    let may_push_pricing = report.errors.is_empty();
    for layer in SYNC_LAYERS {
        let key_name = format!("{layer}:published");
        push_layer(
            store,
            &client,
            &url,
            &pat,
            &device,
            &key_name,
            layer,
            &key,
            &mut report,
        );
    }
    push_l1(store, &client, &url, &pat, &device, &key, &mut report);
    push_usage(store, &client, &url, &pat, &device, &key, &mut report);
    if may_push_pricing {
        match store.usage_pricing_payload() {
            Ok(Some(plain)) => push_usage_payload(store, &client, &url, &pat, &device, &key, &mut report, USAGE_PRICING_KEY, &plain),
            Ok(None) => {}
            Err(error) => report.errors.push(format!("{USAGE_PRICING_KEY}: {error}")),
        }
    }
    pull(store, &client, &url, &pat, &key, &mut report, false);
    let summary = format!(
        "推送 {} · 拉取 {} · 用量 {} 条 · 跳过 {} · 冲突 {} · 错误 {}",
        report.pushed,
        report.pulled,
        report.usage_imported,
        report.skipped,
        report.conflicts,
        report.errors.len()
    );
    let _ = store.app_setting_set(SETTING_LAST_SYNC, &chrono::Utc::now().to_rfc3339());
    let _ = store.app_setting_set("cloud_vault.last_report", &summary);
    Ok(report)
}

pub(super) fn run_pull_only(store: &TelemetryStore) -> Result<CloudSyncReport, String> {
    let config = vault_config(store)?;
    ready(&config)?;
    if config.remote.kind != RemoteKind::Server {
        return run_pull_envelope(store, &config);
    }
    let url = config.remote.url.trim().trim_end_matches('/').to_string();
    let pat = config.remote.credential.clone();
    if url.is_empty() || pat.is_empty() {
        return Err("云端记忆库未配置服务端 URL 或 PAT".into());
    }
    let mut report = CloudSyncReport {
        pushed: 0,
        pulled: 0,
        skipped: 0,
        conflicts: 0,
        usage_imported: 0,
        errors: Vec::new(),
    };
    // The explicit pull button is also a recovery operation for clients that
    // previously advanced the old per-object cursor too far.  The vault is
    // deliberately small, so fetching the complete remote object set is cheap
    // and guarantees that older L2/L3 objects cannot remain invisible.
    pull(
        store,
        &http_client(),
        url.trim().trim_end_matches('/'),
        &pat,
        &vault_key(&config.password),
        &mut report,
        true,
    );
    let summary = format!(
        "完整拉取：获取 {} · 用量 {} 条 · 跳过 {} · 冲突 {} · 错误 {}",
        report.pulled,
        report.usage_imported,
        report.skipped,
        report.conflicts,
        report.errors.len()
    );
    let _ = store.app_setting_set(SETTING_LAST_SYNC, &chrono::Utc::now().to_rfc3339());
    let _ = store.app_setting_set("cloud_vault.last_report", &summary);
    Ok(report)
}
