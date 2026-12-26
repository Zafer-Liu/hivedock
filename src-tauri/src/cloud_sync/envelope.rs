//! Single-file encrypted vault envelope sync for WebDAV, S3, and Baidu Netdisk.

use super::*;

// ---------- WebDAV / S3：整库信封 ----------

/// 信封文件 = 8 字节魔数 + AES-256-GCM 密文。服务端只持有这一团密文。
pub(super) fn encode_envelope(vault_key_bytes: &[u8; 32], envelope: &VaultEnvelope) -> Result<Vec<u8>, String> {
    let plain =
        serde_json::to_vec(envelope).map_err(|e| format!("云端信封序列化失败：{e}"))?;
    let sealed = vault_encrypt(vault_key_bytes, &plain)?;
    let mut out = ENVELOPE_MAGIC.to_vec();
    out.extend_from_slice(&sealed);
    Ok(out)
}

pub(super) fn decode_envelope(vault_key_bytes: &[u8; 32], bytes: &[u8]) -> Result<VaultEnvelope, String> {
    if bytes.len() <= ENVELOPE_MAGIC.len() || &bytes[..ENVELOPE_MAGIC.len()] != ENVELOPE_MAGIC {
        return Err("远端文件不是本应用的云端信封：它可能是别的文件，或已被其他程序覆盖".into());
    }
    let plain = vault_decrypt(vault_key_bytes, &bytes[ENVELOPE_MAGIC.len()..])?;
    let envelope: VaultEnvelope =
        serde_json::from_slice(&plain).map_err(|_| "云端信封内容无法解析".to_string())?;
    if envelope.format != ENVELOPE_FORMAT {
        return Err(format!(
            "云端信封是版本 {}，本机只认版本 {ENVELOPE_FORMAT}：请升级客户端后再同步",
            envelope.format
        ));
    }
    Ok(envelope)
}

/// 某个 key 是否该把本地内容推上去。
///
/// 三态判定（与自建服务端模式下 `pull` + `push_*` 的合起来等价）：
///   - 冲突未人工处理 → 保持远端，绝不用设备时钟静默裁决；
///   - 远端没有 → 创建；
///   - 远端与我上次同步的水位一致 → 本地更新，推；
///   - 远端比水位新、本地也改了 → 保持远端，冲突已在 apply 阶段记录。
pub(super) fn push_decision(
    store: &TelemetryStore,
    key: &str,
    remote_hash: Option<&str>,
    local_hash: &str,
) -> bool {
    let meta = store.cloud_sync_meta_row(key).ok().flatten();
    if let Some((_, _, state, _)) = meta.as_ref() {
        if state == "conflict" {
            return false;
        }
    }
    // l1-user 的 dirty 只来自冲突裁决：本机的内容是用户拍板过的，直接推。
    // 层的 dirty 是「重新发布」，有自己的水位比对，不能一并放开。
    if key.starts_with("l1-user:")
        && meta.as_ref().is_some_and(|(_, _, state, _)| state == "dirty")
    {
        return true;
    }
    let known = meta.as_ref().and_then(|(_, hash, _, _)| hash.clone());
    match remote_hash {
        None => true,
        Some(remote) if remote == local_hash => false,
        Some(remote) if known.as_deref() == Some(remote) => true,
        _ => false,
    }
}

/// 信封写成功之后才允许落地的本地副作用。
///
/// 水位、冲突快照、墓碑后的 meta 删除都必须等远端确认写入，否则一次超时或 429
/// 会让本机误以为「已同步」，下一轮被云端的旧版本静默回滚，而且报告里一个错误都没有。
pub(super) enum PendingWrite {
    Meta {
        key: String,
        revision: i64,
        hash: Option<String>,
        state: &'static str,
    },
    Snapshot {
        key: String,
        revision: i64,
        hash: Option<String>,
        content: Option<String>,
    },
    DeleteMeta {
        key: String,
    },
}

pub(super) fn apply_pending_writes(store: &TelemetryStore, pending: Vec<PendingWrite>) {
    for item in pending {
        match item {
            PendingWrite::Meta {
                key,
                revision,
                hash,
                state,
            } => {
                let _ = store.cloud_sync_meta_set(&key, revision, hash.as_deref(), state);
            }
            PendingWrite::Snapshot {
                key,
                revision,
                hash,
                content,
            } => {
                let _ = store.cloud_sync_snapshot_set(&key, revision, hash.as_deref(), content.as_deref());
            }
            PendingWrite::DeleteMeta { key } => {
                let _ = store.cloud_sync_meta_delete(&key);
            }
        }
    }
}

/// 用本地当前状态重建信封：远端已有的一律保留（除非判定该推本地版本），
/// 本地删除的 L1 落墓碑。
pub(super) fn build_envelope(
    store: &TelemetryStore,
    current: &VaultEnvelope,
    vault_key_bytes: &[u8; 32],
    device: &str,
    report: &mut CloudSyncReport,
) -> Result<(VaultEnvelope, Vec<PendingWrite>), String> {
    let mut objects: std::collections::BTreeMap<String, RemoteObject> = current
        .objects
        .iter()
        .cloned()
        .map(|obj| (obj.key.clone(), obj))
        .collect();
    let mut tombstones: std::collections::BTreeMap<String, RemoteTombstone> = current
        .tombstones
        .iter()
        .cloned()
        .map(|tomb| (tomb.key.clone(), tomb))
        .collect();
    let mut revision = objects
        .values()
        .map(|obj| obj.revision)
        .chain(tombstones.values().map(|tomb| tomb.revision))
        .max()
        .unwrap_or(0)
        .max(current.revision)
        // 换同步目标、或远端信封被重建时，版本号不该倒退：本地水位里
        // 见过的最高值也算数，否则别的设备会把新内容当成旧版本。
        .max(store.cloud_sync_max_revision().unwrap_or(0));
    let now = chrono::Utc::now().to_rfc3339();
    let snapshot: crate::telemetry_store::ExtractedL1Snapshot = store.extracted_l1_sync_snapshot()
        .map_err(|error| format!("读取 L1 一致性快照失败：{error}"))?;
    let extracted = snapshot.memories;
    let mut deleted_l1_ids: Vec<_> = snapshot.deleted_ids.into_iter().collect();
    deleted_l1_ids.sort();
    // 本地副作用（水位、冲突快照、删除 meta）一律**挂账**，等远端真的写成功才落地。
    // 否则一次网络中断就把本地标记成「已同步」，下一轮会拿云端的旧版本静默回滚刚改的内容。
    let mut pending: Vec<PendingWrite> = Vec::new();
    for layer in SYNC_LAYERS {
        let key = format!("{layer}:published");
        let Some(doc) = store.active_memory_layer_document(layer).ok().flatten() else {
            continue;
        };
        let local_hash = sha256_hex(doc.content.as_bytes());
        let remote_hash = objects.get(&key).map(|obj| obj.content_hash.clone());
        if !push_decision(store, &key, remote_hash.as_deref(), &local_hash) {
            continue;
        }
        let payload = b64_encode(&vault_encrypt(vault_key_bytes, doc.content.as_bytes())?);
        revision += 1;
        objects.insert(
            key.clone(),
            RemoteObject {
                key: key.clone(),
                revision,
                content_hash: local_hash.clone(),
                payload,
                updated_at: doc.published_at.clone().unwrap_or_else(|| now.clone()),
                device_id: device.to_string(),
            },
        );
        tombstones.remove(&key);
        pending.push(PendingWrite::Meta {
            key: key.clone(),
            revision,
            hash: Some(local_hash.clone()),
            state: "clean",
        });
        pending.push(PendingWrite::Snapshot {
            key: key.clone(),
            revision,
            hash: Some(local_hash),
            content: Some(doc.content),
        });
        report.pushed += 1;
    }

    // L2/L3 来源证据：独立对象。旧客户端不认识该 key 会跳过，正文对象保持裸明文。
    for layer in SYNC_LAYERS {
        let key = format!("{layer}:provenance");
        let Some(provenance) = store.cloud_layer_provenance(layer)? else { continue };
        let plain = serde_json::to_vec(&provenance)
            .map_err(|error| format!("{key}: 序列化失败 {error}"))?;
        let local_hash = sha256_hex(&plain);
        let remote_hash = objects.get(&key).map(|object| object.content_hash.clone());
        if remote_hash.as_deref() != Some(local_hash.as_str()) {
            revision += 1;
            objects.insert(
                key.clone(),
                RemoteObject {
                    key: key.clone(),
                    revision,
                    content_hash: local_hash.clone(),
                    payload: b64_encode(&vault_encrypt(vault_key_bytes, &plain)?),
                    updated_at: now.clone(),
                    device_id: device.to_string(),
                },
            );
            pending.push(PendingWrite::Meta {
                key, revision, hash: Some(local_hash), state: "clean",
            });
            report.pushed += 1;
        }
    }

    // 自定义 L1 记忆。
    let items = store
        .cloud_user_defined_l1_memories()
        .map_err(|e| format!("l1: 读取自定义记忆失败 {e}"))?;
    for item in &items {
        let key = format!("l1-user:{}", item.id);
        let pinned = store
            .find_l1_memory_by_id(&item.id)
            .ok()
            .flatten()
            .map(|(_, _, p)| p)
            .filter(|&p| p);
        let source = (item.source != "user" && !item.source.is_empty()).then(|| item.source.clone());
        let payload = L1Payload {
            content: item.memory.clone(),
            memory_type: item.memory_type.clone(),
            updated_at: item.updated_at.clone(),
            domains: item.domains.clone(),
            event_time: item.event_time.clone(),
            created_at: Some(item.created_at.clone()),
            pinned,
            source,
        };
        let plain = serde_json::to_string(&payload).unwrap_or_default();
        let local_hash = sha256_hex(plain.as_bytes());
        let remote_hash = objects.get(&key).map(|obj| obj.content_hash.clone());
        if !push_decision(store, &key, remote_hash.as_deref(), &local_hash) {
            continue;
        }
        let sealed = b64_encode(&vault_encrypt(vault_key_bytes, plain.as_bytes())?);
        revision += 1;
        objects.insert(
            key.clone(),
            RemoteObject {
                key: key.clone(),
                revision,
                content_hash: local_hash.clone(),
                payload: sealed,
                updated_at: payload.updated_at.clone(),
                device_id: device.to_string(),
            },
        );
        tombstones.remove(&key);
        pending.push(PendingWrite::Meta {
            key: key.clone(),
            revision,
            hash: Some(local_hash.clone()),
            state: "clean",
        });
        // L1 的冲突快照也要留一份：用户手工合并时才有「上一次一致的版本」做三方基线。
        pending.push(PendingWrite::Snapshot {
            key: key.clone(),
            revision,
            hash: Some(local_hash),
            content: Some(plain),
        });
        report.pushed += 1;
    }

    // 本地已删除、云端还在的 L1 → 墓碑，让其他设备也删掉。
    // 只对本设备同步过（有水位）的条目落墓碑：别的设备的条目不由本设备删除。
    let live: std::collections::BTreeSet<String> = items
        .iter()
        .map(|item| format!("l1-user:{}", item.id))
        .collect();
    let candidates: Vec<String> = objects.keys().cloned().collect();
    for key in candidates {
        if !key.starts_with("l1-user:") || live.contains(&key) {
            continue;
        }
        let Some((_, _, state, _)) = store.cloud_sync_meta_row(&key).ok().flatten() else {
            continue;
        };
        if state == "conflict" {
            continue;
        }
        revision += 1;
        tombstones.insert(
            key.clone(),
            RemoteTombstone {
                key: key.clone(),
                revision,
                deleted_at: now.clone(),
            },
        );
        objects.remove(&key);
        pending.push(PendingWrite::DeleteMeta { key: key.clone() });
        report.pushed += 1;
    }

    // 本机记录的 `l1-auto:` 墓碑（用户删除决策）上云：远端还没有的补进
    // 信封，让所有设备在下一轮应用。墓碑只增不减——删除的最终一致性
    // 优先于信封体积；删除是低频操作，量级可控。
    for memory_id in deleted_l1_ids {
        let tomb_key = format!("l1-auto:{memory_id}");
        if tombstones.contains_key(&tomb_key) {
            continue;
        }
        revision += 1;
        tombstones.insert(
            tomb_key.clone(),
            RemoteTombstone {
                key: tomb_key,
                revision,
                deleted_at: now.clone(),
            },
        );
        report.pushed += 1;
    }

    // Precise counters/IDs/timestamps; the old daily object below remains for old clients.
    let ledger_key = format!("usage-ledger:{}", device.replace(':', "-"));
    let ledger = store.cloud_usage_ledger()?;
    let ledger_plain = serde_json::to_vec(&ledger).map_err(|error| error.to_string())?;
    let ledger_hash = sha256_hex(&ledger_plain);
    if objects.get(&ledger_key).map(|object| object.content_hash.as_str()) != Some(ledger_hash.as_str()) {
        revision += 1;
        objects.insert(ledger_key.clone(), RemoteObject {
            key: ledger_key.clone(), revision, content_hash: ledger_hash.clone(),
            payload: b64_encode(&vault_encrypt(vault_key_bytes, &ledger_plain)?),
            updated_at: now.clone(), device_id: device.to_string(),
        });
        pending.push(PendingWrite::Meta {
            key: ledger_key, revision, hash: Some(ledger_hash), state: "clean",
        });
        report.pushed += 1;
    }

    // 用量总量：每台设备只写自己那一个对象，内容变了就整体覆盖。
    let usage_key = format!("usage-agg:{}", device.replace(':', "-"));
    let rows = store
        .usage_day_aggregates()
        .map_err(|e| format!("{usage_key}: 统计读取失败 {e}"))?;
    let plain = serde_json::to_vec(&rows).map_err(|e| format!("{usage_key}: 序列化失败 {e}"))?;
    let local_hash = sha256_hex(&plain);
    let remote_hash = objects.get(&usage_key).map(|obj| obj.content_hash.clone());
    // 单写者：与远端不同就完整重推，不按聚合大小跳过。
    if remote_hash.as_deref() != Some(local_hash.as_str()) {
        let sealed = b64_encode(&vault_encrypt(vault_key_bytes, &plain)?);
        revision += 1;
        objects.insert(
            usage_key.clone(),
            RemoteObject {
                key: usage_key.clone(),
                revision,
                content_hash: local_hash.clone(),
                payload: sealed,
                updated_at: now.clone(),
                device_id: device.to_string(),
            },
        );
        pending.push(PendingWrite::Meta {
            key: usage_key,
            revision,
            hash: Some(local_hash),
            state: "clean",
        });
        report.pushed += 1;
    }

    // 全部提取记忆（含 session）：每台设备只写自己的聚合，保留原作用域。
    // 其他设备镜像不重复上报。升级后的完整集合改变内容哈希，使旧镜像自动补齐。
    let agg_key = format!("l1-auto-agg:{}", device.replace(':', "-"));
    // Reuse the same snapshot as deletion markers, even if a user applies or
    // undoes another refinement while the rest of this envelope is prepared.
    let agg_plain =
        serde_json::to_vec(&extracted).map_err(|e| format!("{agg_key}: 序列化失败 {e}"))?;
    // 移除旧的本地 4MiB 跳过阈值，避免完整 L1 集合一直停留在旧版本。
    // 网络写入失败时仍不提交本地同步水位。
    let local_hash = sha256_hex(&agg_plain);
    let remote_hash = objects.get(&agg_key).map(|obj| obj.content_hash.clone());
    // 空聚合不凭空创建对象；远端已有本机聚合时，空版本仍要传播删除。
    if (!extracted.is_empty() || remote_hash.is_some())
        && remote_hash.as_deref() != Some(local_hash.as_str())
    {
        let sealed = b64_encode(&vault_encrypt(vault_key_bytes, &agg_plain)?);
        revision += 1;
        objects.insert(
            agg_key.clone(),
            RemoteObject {
                key: agg_key.clone(),
                revision,
                content_hash: local_hash.clone(),
                payload: sealed,
                updated_at: now.clone(),
                device_id: device.to_string(),
            },
        );
        pending.push(PendingWrite::Meta {
            key: agg_key,
            revision,
            hash: Some(local_hash),
            state: "clean",
        });
        report.pushed += 1;
    }

    // 显式用户状态（置顶/召回）：每台设备只写自己的对象，对端整表替换后合并。
    let state_key = format!("user-state:{}", device.replace(':', "-"));
    let state_entries = store.cloud_user_state()?;
    let state_plain = serde_json::to_vec(&state_entries)
        .map_err(|error| format!("{state_key}: 序列化失败 {error}"))?;
    let state_hash = sha256_hex(&state_plain);
    // 空状态不凭空创建对象；远端已有本设备对象时，空版本仍要传播取消操作。
    if (!state_entries.is_empty() || objects.contains_key(&state_key))
        && objects.get(&state_key).map(|object| object.content_hash.as_str()) != Some(state_hash.as_str())
    {
        revision += 1;
        objects.insert(state_key.clone(), RemoteObject {
            key: state_key.clone(), revision,
            content_hash: state_hash.clone(),
            payload: b64_encode(&vault_encrypt(vault_key_bytes, &state_plain)?),
            updated_at: now.clone(), device_id: device.to_string(),
        });
        pending.push(PendingWrite::Meta {
            key: state_key, revision, hash: Some(state_hash), state: "clean",
        });
        report.pushed += 1;
    }

    // 接收端对镜像记忆的显式重分类：发布出去让来源端与其他设备收敛。
    let retag_key = format!("tag-overrides:{}", device.replace(':', "-"));
    let retag_entries = store.cloud_tag_overrides()?;
    let retag_plain = serde_json::to_vec(&retag_entries)
        .map_err(|error| format!("{retag_key}: 序列化失败 {error}"))?;
    let retag_hash = sha256_hex(&retag_plain);
    if (!retag_entries.is_empty() || objects.contains_key(&retag_key))
        && objects.get(&retag_key).map(|object| object.content_hash.as_str()) != Some(retag_hash.as_str())
    {
        revision += 1;
        objects.insert(retag_key.clone(), RemoteObject {
            key: retag_key.clone(), revision,
            content_hash: retag_hash.clone(),
            payload: b64_encode(&vault_encrypt(vault_key_bytes, &retag_plain)?),
            updated_at: now.clone(), device_id: device.to_string(),
        });
        pending.push(PendingWrite::Meta {
            key: retag_key, revision, hash: Some(retag_hash), state: "clean",
        });
        report.pushed += 1;
    }

    // 退休身份（备份恢复轮换掉的旧设备 ID）：发布空版本，让对端清理旧镜像，
    // 避免两台机器继续争用同一个单写者聚合对象。
    for retired in retired_devices(store) {
        let safe = retired.replace(':', "-");
        for prefix in ["l1-auto-agg", "user-state", "tag-overrides"] {
            let key = format!("{prefix}:{safe}");
            let empty_hash = sha256_hex(b"[]");
            match objects.get(&key).map(|object| object.content_hash.clone()) {
                Some(hash) if hash == empty_hash => {}
                Some(_) => {
                    revision += 1;
                    objects.insert(
                        key.clone(),
                        RemoteObject {
                            key: key.clone(),
                            revision,
                            content_hash: empty_hash.clone(),
                            payload: b64_encode(&vault_encrypt(vault_key_bytes, b"[]")?),
                            updated_at: now.clone(),
                            device_id: device.to_string(),
                        },
                    );
                    pending.push(PendingWrite::Meta {
                        key, revision, hash: Some(empty_hash), state: "clean",
                    });
                    report.pushed += 1;
                }
                None => {}
            }
        }
    }

    // 模型配置（连接 + Key + 决策/语义）：开关开启时整体共享一个对象。
    if store.app_setting_get::<bool>(SETTING_SYNC_MODELS).unwrap_or(false) {
        let model_config = crate::model_sync::export_model_config(
            store,
            crate::model_registry::native_master_keys(),
            vault_key_bytes,
        )?;
        let plain = serde_json::to_vec(&model_config)
            .map_err(|error| format!("{MODEL_CONFIG_KEY}: 序列化失败 {error}"))?;
        let hash = sha256_hex(&plain);
        if objects.get(MODEL_CONFIG_KEY).map(|object| object.content_hash.as_str()) != Some(hash.as_str()) {
            revision += 1;
            objects.insert(MODEL_CONFIG_KEY.into(), RemoteObject {
                key: MODEL_CONFIG_KEY.into(), revision,
                content_hash: hash.clone(),
                payload: b64_encode(&vault_encrypt(vault_key_bytes, &plain)?),
                updated_at: now.clone(), device_id: device.to_string(),
            });
            pending.push(PendingWrite::Meta {
                key: MODEL_CONFIG_KEY.into(), revision, hash: Some(hash), state: "clean",
            });
            report.pushed += 1;
        }
    }

    if let Some(plain) = store.usage_pricing_payload()? {
        let hash = sha256_hex(&plain);
        if objects.get(USAGE_PRICING_KEY).map(|object| object.content_hash.as_str()) != Some(hash.as_str()) {
            revision += 1;
            objects.insert(USAGE_PRICING_KEY.into(), RemoteObject {
                key: USAGE_PRICING_KEY.into(), revision, content_hash: hash.clone(),
                payload: b64_encode(&vault_encrypt(vault_key_bytes, &plain)?),
                updated_at: now.clone(), device_id: device.into(),
            });
            pending.push(PendingWrite::Meta {
                key: USAGE_PRICING_KEY.into(), revision, hash: Some(hash), state: "clean",
            });
            report.pushed += 1;
        }
    }

    // Publish the merged registry even when no memory uses a custom label yet.
    let catalog = store.cloud_domain_catalog()?;
    let plain = serde_json::to_vec(&catalog).map_err(|error| format!("领域标签目录序列化失败：{error}"))?;
    let hash = sha256_hex(&plain);
    if objects.get(DOMAIN_CATALOG_KEY).map(|object| object.content_hash.as_str()) != Some(hash.as_str()) {
        revision += 1;
        objects.insert(DOMAIN_CATALOG_KEY.into(), RemoteObject {
            key: DOMAIN_CATALOG_KEY.into(), revision,
            content_hash: hash.clone(),
            payload: b64_encode(&vault_encrypt(vault_key_bytes, &plain)?),
            updated_at: now.clone(), device_id: device.into(),
        });
        pending.push(PendingWrite::Meta {
            key: DOMAIN_CATALOG_KEY.into(), revision, hash: Some(hash), state: "clean",
        });
        report.pushed += 1;
    }

    let objects: Vec<RemoteObject> = objects.into_values().collect();
    let tombstones: Vec<RemoteTombstone> = tombstones.into_values().collect();
    let revision = objects
        .iter()
        .map(|obj| obj.revision)
        .chain(tombstones.iter().map(|tomb| tomb.revision))
        .max()
        .unwrap_or(0)
        .max(current.revision);
    Ok((
        VaultEnvelope {
            format: ENVELOPE_FORMAT,
            revision,
            objects,
            tombstones,
        },
        pending,
    ))
}

/// WebDAV / S3 的一轮同步：读信封信封 → 落地 → 重建 → 条件写回。
///
/// 条件写（`If-Match: ETag`）保证不会覆盖别的设备在这期间写下的版本；被抢先
/// 时重新读一次再合并，最多重试一轮，再失败就留给下一个周期。
pub(super) fn run_sync_envelope(
    store: &TelemetryStore,
    config: &VaultConfig,
) -> Result<CloudSyncReport, String> {
    use crate::vault_remote::PutOutcome;

    if config.remote.kind != RemoteKind::Baidu && config.remote.url.trim().is_empty() {
        return Err("云端记忆库未配置地址".into());
    }
    let remote = crate::vault_remote::open(&config.remote)?;
    let key = vault_key(&config.password);
    let device = device_id(store);
    let mut report = CloudSyncReport {
        pushed: 0,
        pulled: 0,
        skipped: 0,
        conflicts: 0,
        usage_imported: 0,
        errors: Vec::new(),
    };
    // 重试回合会把同样的内容重算一遍，计数要拨回本轮起点，否则报告翻倍。
    // 快照必须在循环**外**取：放在循环里取到的是上一回合已经加过的账，回滚就成了空操作。
    let mark = (
        report.pushed,
        report.pulled,
        report.skipped,
        report.conflicts,
        report.usage_imported,
    );
    let mut attempt = 0;
    loop {
        if attempt > 0 {
            report.pushed = mark.0;
            report.pulled = mark.1;
            report.skipped = mark.2;
            report.conflicts = mark.3;
            report.usage_imported = mark.4;
        }
        let label = remote.kind().label();
        let (current, etag) = match remote
            .get()
            .map_err(|e| format!("{label} 读取失败：{e}"))?
        {
            Some((bytes, etag)) => {
                let envelope = decode_envelope(&key, &bytes)?;
                remote.confirm_read()?;
                (envelope, etag)
            }
            None => (VaultEnvelope::default(), None),
        };
        // Upgrade legacy applied refinements only after the remote envelope
        // was read successfully, but before its old-ID deletions are applied.
        store.prepare_refinements_for_cloud_sync(&automatic_deletion_ids(&current.tombstones))?;
        let clean =
            apply_remote_objects(store, &current.objects, &current.tombstones, &key, &mut report);
        if !clean {
            // 有对象没能落地（坏密文 / 口令不对 / 冲突未决）：这一轮不回写，
            // 否则会把没消化完的远端内容盖掉。
            break;
        }
        let (next, pending) = build_envelope(store, &current, &key, &device, &mut report)?;
        // build_envelope counts candidate changes; only a confirmed file write
        // may turn those candidates into successfully pushed objects.
        let planned_pushed = report.pushed;
        report.pushed = mark.0;
        let changed = match (serde_json::to_vec(&next), serde_json::to_vec(&current)) {
            (Ok(a), Ok(b)) => a != b,
            // 序列化失败是无处安放的异常，继续写一次让错误自然浮出来，别当成「无变化」。
            _ => true,
        };
        if !changed {
            break; // 无变化，省一次写。
        }
        let payload = encode_envelope(&key, &next)?;
        match remote.put(&payload, etag.as_deref()) {
            Ok(PutOutcome::Written(_)) => {
                // 只有真正写进远端，本地才承认这次同步发生过。
                report.pushed = planned_pushed;
                apply_pending_writes(store, pending);
                prune_retired_devices(store, &next);
                break;
            }
            Ok(PutOutcome::Changed) if attempt == 0 => {
                attempt += 1;
                continue;
            }
            Ok(PutOutcome::Changed) => {
                report
                    .errors
                    .push("远端信封在本轮同步期间被其他设备更新，将在下一轮合并".into());
                break;
            }
            Err(e) => {
                report.errors.push(format!("{label} 写入失败（信封 {} 字节）：{e}", payload.len()));
                break;
            }
        }
    }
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

/// WebDAV / S3 的「完整拉取」：只读不写，用于把本机拉回云端状态。
pub(super) fn run_pull_envelope(
    store: &TelemetryStore,
    config: &VaultConfig,
) -> Result<CloudSyncReport, String> {
    if config.remote.kind != RemoteKind::Baidu && config.remote.url.trim().is_empty() {
        return Err("云端记忆库未配置地址".into());
    }
    let remote = crate::vault_remote::open(&config.remote)?;
    let key = vault_key(&config.password);
    let mut report = CloudSyncReport {
        pushed: 0,
        pulled: 0,
        skipped: 0,
        conflicts: 0,
        usage_imported: 0,
        errors: Vec::new(),
    };
    if let Some((bytes, _)) = remote.get()? {
        let envelope = decode_envelope(&key, &bytes)?;
        remote.confirm_read()?;
        store.prepare_refinements_for_cloud_sync(&automatic_deletion_ids(&envelope.tombstones))?;
        if !apply_remote_objects(
            store,
            &envelope.objects,
            &envelope.tombstones,
            &key,
            &mut report,
        ) {
            // 与 run_sync 同一条纪律：没消化完就不宣称完成。
            report
                .errors
                .push("部分远端对象未能落地（密码或内容有误），解决后请重新拉取".into());
        }
    }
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
