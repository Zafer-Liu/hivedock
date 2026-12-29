use super::*;
use crate::telemetry_store::{CloudUsageLedger, UsageDayAggregate};
use crate::telemetry_store::TelemetryStore;
use crate::test_http::fake_dav;
use crate::vault_remote::PutOutcome;

const SYNC_PASSWORD: &str = "envelope-test-password";
const REMOTE_PATH: &str = fake_dav::VAULT_PATH;

/// Use the production initializer without opening the user database.
fn new_store() -> TelemetryStore {
    TelemetryStore::in_memory()
}

/// 一台配好同一云端的设备：独立的 store + 独立的 device_id。
fn paired(url: &str) -> TelemetryStore {
    let store = new_store();
    store
        .app_setting_set(SETTING_KIND, &RemoteKind::WebDav.as_str().to_string())
        .expect("保存同步目标");
    store
        .app_setting_set(SETTING_URL, &url.to_string())
        .expect("保存地址");
    store
        .app_setting_set(SETTING_ENABLED, &true)
        .expect("保存开关");
    store
        .app_setting_set(SETTING_CRED_KIND, &RemoteKind::WebDav.as_str().to_string())
        .expect("标注凭据归属");
    for (setting, plain) in [
        (SETTING_USER, "tester@example.com"),
        (SETTING_PAT, "app-password"),
        (SETTING_PASSWORD, SYNC_PASSWORD),
    ] {
        let sealed = crate::llm::encrypt_api_key(plain).expect("加密凭据");
        store
            .app_setting_set(setting, &sealed)
            .expect("保存凭据");
    }
    store
}

#[test]
fn baidu_uses_only_device_gateway_credentials() {
    let store = paired("https://previous.example/dav");
    store.app_setting_set(SETTING_KIND, &"baidu").unwrap();
    let config = vault_config(&store).unwrap();
    assert_eq!(config.remote.kind, RemoteKind::Baidu);
    assert_eq!(config.remote.kind.as_str(), "baidu");
    assert!(config.remote.url.is_empty() && config.remote.user.is_empty() && config.remote.credential.is_empty());
    assert_eq!(config.password, SYNC_PASSWORD);
}

#[test]
fn probe_reuses_password_only_for_the_same_destination() {
    let config = vault_config(&paired("https://drive.example/dav")).unwrap().remote;
    assert!(same_destination(&config, RemoteKind::WebDav, "https://drive.example/dav/", None, None));
    assert!(!same_destination(&config, RemoteKind::Baidu, &config.url, None, None));
    assert!(!same_destination(&config, RemoteKind::WebDav, "https://other.example", None, None));
    assert!(!same_destination(&config, RemoteKind::WebDav, &config.url, Some("other"), None));
}

fn open_remote(url: &str) -> Box<dyn crate::vault_remote::Remote> {
    let config = RemoteConfig {
        kind: RemoteKind::WebDav,
        url: url.to_string(),
        user: "tester@example.com".to_string(),
        credential: "app-password".to_string(),
        ..RemoteConfig::default()
    };
    crate::vault_remote::open(&config).expect("打开 WebDAV 远端")
}

fn key() -> [u8; 32] {
    vault_key(SYNC_PASSWORD)
}

fn add_l1(store: &TelemetryStore, id: &str, content: &str) {
    let now = chrono::Utc::now().to_rfc3339();
    store
        .upsert_synced_l1_memory(id, content, "fact", &now)
        .expect("写入本地自定义记忆");
}

fn domain_links() -> Vec<CloudMemoryDomainLink> {
    serde_json::from_value(serde_json::json!([{
        "domain": {
            "id": "cloud-test-domain",
            "name": "Cloud domain",
            "kind": "custom",
            "description": "Shared domain definition",
            "aliases": ["cloud"],
            "enabled": true,
            "created_at": "2026-11-02T00:00:00Z",
            "updated_at": "2026-11-02T00:00:00Z"
        },
        "weight": 0.9,
        "source": "manual"
    }])).unwrap()
}

fn l1_of(store: &TelemetryStore, id: &str) -> Option<String> {
    store
        .find_user_defined_l1(id)
        .ok()
        .flatten()
        .map(|item| item.memory)
}

/// 直接落一条本机提取的 L1（绕过会话锚点，模拟转录提取产物）。
fn add_extracted(store: &TelemetryStore, id: &str, memory: &str, durability: &str) {
    let conn = store.conn.lock().unwrap();
    conn.execute(
        "INSERT INTO local_memory_items
            (id, source_event_key, ordinal, memory, memory_type, durability, source, session_id, user_defined, event_time, created_at, updated_at)
         VALUES (?1, ?2, 0, ?3, 'fact', ?4, 'claude_code', 'session-x', 0, NULL, '2026-11-02T00:00:00Z', '2026-11-02T00:00:00Z')",
        rusqlite::params![id, format!("event-{id}"), memory, durability],
    )
    .expect("写入提取记忆");
}

fn refine_extracted(store: &TelemetryStore, ids: &[&str], kind: &str, content: &str) -> (String, Option<String>) {
    let mut run = store.refinement_prepare(None, false).unwrap();
    let action_id = uuid::Uuid::new_v4().to_string();
    let originals = ids.iter().map(|id| run.inventory.iter().find(|memory| memory.view.id == *id).unwrap().view.clone()).collect();
    run.view.actions.push(crate::memory_refinement::RefinementAction {
        id: action_id.clone(), kind: kind.into(), originals, content: content.into(),
        memory_type: "fact".into(), durability: "short_term".into(), reason: "Reviewed fixture".into(),
        evidence: vec!["Original source facts".into()], status: "pending".into(), message: None, recommended_source_id: None,
    });
    store.refinement_save(&run).unwrap();
    let applied = store.refinement_apply(&run.view.id, vec![crate::memory_refinement::RefinementSelection {
        action_id, content: None, domain_ids: None, conflict_source_id: None,
    }]).unwrap();
    assert_eq!(applied.view.actions[0].status, "applied");
    let keeper = applied.changes[0].after.first().map(|memory| memory.view.id.clone());
    (run.view.id, keeper)
}

/// (id, memory, origin_device) 全量清单：断言镜像状态的依据。
fn extracted_inventory(store: &TelemetryStore) -> Vec<(String, String, Option<String>)> {
    let conn = store.conn.lock().unwrap();
    let mut statement = conn
        .prepare("SELECT id, memory, origin_device FROM local_memory_items ORDER BY id")
        .unwrap();
    statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
}

/// 解开某设备的 l1-auto-agg 聚合，返回其中的记忆 id 列表。
fn agg_entries(envelope: &VaultEnvelope, agg_key: &str) -> Vec<String> {
    let obj = object(envelope, agg_key).unwrap_or_else(|| panic!("应有聚合对象 {agg_key}"));
    let blob = b64_decode(&obj.payload).expect("payload 应是合法 base64");
    let plain = vault_decrypt(&key(), &blob).expect("聚合应能解密");
    let rows: Vec<crate::telemetry_store::LocalMemorySnapshot> =
        serde_json::from_slice(&plain).expect("聚合应是合法 JSON");
    rows.into_iter().map(|row| row.id).collect()
}

fn agg_key_of(store: &TelemetryStore) -> String {
    format!("l1-auto-agg:{}", device_id(store).replace(':', "-"))
}

fn remote_envelope(server: &fake_dav::Server) -> VaultEnvelope {
    let bytes = server.body(REMOTE_PATH).expect("远端应有信封文件");
    decode_envelope(&key(), &bytes).expect("信封应能用同步密码解开")
}

fn object<'a>(envelope: &'a VaultEnvelope, want: &str) -> Option<&'a RemoteObject> {
    envelope.objects.iter().find(|obj| obj.key == want)
}

/// 解开某个对象的载荷，按 {content, memory_type, updated_at} 的形式返回。
fn plain_of(obj: &RemoteObject) -> String {
    let blob = b64_decode(&obj.payload).expect("payload 应是合法 base64");
    let plain = vault_decrypt(&key(), &blob).expect("载荷应能解密");
    String::from_utf8_lossy(&plain).to_string()
}

/// 一个只含 `l1-user:shared` 的信封，用来模拟另一台设备写下来的版本。
fn envelope_with(content: &str) -> VaultEnvelope {
    let payload = L1Payload {
        content: content.to_string(),
        memory_type: "fact".to_string(),
        updated_at: "2026-10-08T10:00:00Z".to_string(),
        domains: None,
        event_time: None,
        created_at: None,
        pinned: None,
        source: None,
    };
    let plain = serde_json::to_vec(&payload).expect("序列化 L1 载荷");
    VaultEnvelope {
        format: ENVELOPE_FORMAT,
        revision: 1,
        objects: vec![RemoteObject {
            key: "l1-user:shared".to_string(),
            revision: 1,
            content_hash: sha256_hex(&plain),
            payload: b64_encode(&vault_encrypt(&key(), &plain).expect("加密载荷")),
            updated_at: payload.updated_at.clone(),
            device_id: "peer-device".to_string(),
        }],
        tombstones: Vec::new(),
    }
}

/// `VaultEnvelope` 没派生 Debug，取错误信息只能自己 match。
fn decode_err(bytes: &[u8]) -> String {
    decode_err_with(&key(), bytes)
}

fn decode_err_with(used_key: &[u8; 32], bytes: &[u8]) -> String {
    match decode_envelope(used_key, bytes) {
        Ok(_) => panic!("这里应当解密失败"),
        Err(message) => message,
    }
}

#[test]
fn custom_domain_upgrade_uses_legacy_baseline_without_false_conflict() {
    let store = new_store();
    let legacy = envelope_with("original");
    let mut report = CloudSyncReport {
        pushed: 0, pulled: 0, skipped: 0, conflicts: 0, usage_imported: 0, errors: Vec::new(),
    };
    assert!(apply_remote_objects(&store, &legacy.objects, &[], &key(), &mut report));
    let old_hash = legacy.objects[0].content_hash.clone();
    let local = store.find_user_defined_l1("shared").unwrap().unwrap();
    let mut payload = local_l1_payload(&store, &local).unwrap();
    assert!(l1_matches_known_hash(&store, "l1-user:shared", &payload, Some(&old_hash)).unwrap());
    let mut locally_tagged = payload.clone();
    locally_tagged.domains = Some(domain_links());
    assert!(!l1_matches_known_hash(&store, "l1-user:shared", &locally_tagged, Some(&old_hash)).unwrap(),
        "旧基线不能证明本机的非空分类没有变化");
    payload.content = "remote edit".into();
    payload.domains = Some(domain_links());
    let plain = serde_json::to_vec(&payload).unwrap();
    let mut remote = legacy.objects[0].clone();
    remote.revision += 1;
    remote.content_hash = sha256_hex(&plain);
    remote.payload = b64_encode(&vault_encrypt(&key(), &plain).unwrap());
    assert!(apply_remote_objects(&store, &[remote], &[], &key(), &mut report));
    assert_eq!(report.conflicts, 0);
    assert_eq!(l1_of(&store, "shared").as_deref(), Some("remote edit"));
    assert_eq!(store.cloud_l1_domains("shared").unwrap(), domain_links());

    // A domain-aware baseline must detect an explicit local tag removal.
    let item = store.find_user_defined_l1("shared").unwrap().unwrap();
    let mut local = local_l1_payload(&store, &item).unwrap();
    let known = store.cloud_sync_meta_row("l1-user:shared").unwrap().unwrap().1;
    local.domains = Some(Vec::new());
    assert!(!l1_matches_known_hash(&store, "l1-user:shared", &local, known.as_deref()).unwrap());
}

#[test]
fn pinned_and_source_upgrade_fields_do_not_trigger_false_conflicts() {
    let store = new_store();
    // Pre-v2.5.0 baseline: includes domains and timestamps, omits pinned and source.
    let pre_v250 = L1Payload {
        content: "长期偏好".into(),
        memory_type: "preference_candidate".into(),
        updated_at: "2026-10-08T10:00:00Z".into(),
        domains: Some(domain_links()),
        event_time: Some("2026-10-08T09:00:00Z".into()),
        created_at: Some("2026-10-08T09:00:00Z".into()),
        pinned: None,
        source: None,
    };
    let pre_plain = serde_json::to_vec(&pre_v250).unwrap();
    let pre_hash = sha256_hex(&pre_plain);
    let pre_obj = RemoteObject {
        key: "l1-user:shared".into(),
        revision: 1,
        content_hash: pre_hash.clone(),
        payload: b64_encode(&vault_encrypt(&key(), &pre_plain).unwrap()),
        updated_at: pre_v250.updated_at.clone(),
        device_id: "peer-device".into(),
    };
    let mut report = CloudSyncReport {
        pushed: 0, pulled: 0, skipped: 0, conflicts: 0, usage_imported: 0, errors: Vec::new(),
    };
    assert!(apply_remote_objects(&store, &[pre_obj.clone()], &[], &key(), &mut report));
    // Simulate local pin before upgrading to v2.5.0.
    store.set_memory_pinned("shared", true).unwrap();
    let local = store.find_user_defined_l1("shared").unwrap().unwrap();
    let local_payload = local_l1_payload(&store, &local).unwrap();
    assert_eq!(local_payload.pinned, Some(true));
    assert!(l1_matches_known_hash(&store, "l1-user:shared", &local_payload, Some(&pre_hash)).unwrap());

    // Source field absent from baseline also matches if local payload carries a non-"user" source.
    let mut with_source = local_payload.clone();
    with_source.source = Some("mcp:cloud".into());
    assert!(l1_matches_known_hash(&store, "l1-user:shared", &with_source, Some(&pre_hash)).unwrap());

    // Real local text edit on the pinned memory must still conflict.
    let mut edited = local_payload.clone();
    edited.content = "本地修改过的内容".into();
    assert!(!l1_matches_known_hash(&store, "l1-user:shared", &edited, Some(&pre_hash)).unwrap());

    // Remote edit applies cleanly with 0 conflicts and preserves local pin state.
    let mut remote_edit = pre_v250.clone();
    remote_edit.content = "远端更新后的偏好".into();
    let remote_plain = serde_json::to_vec(&remote_edit).unwrap();
    let remote_obj = RemoteObject {
        key: "l1-user:shared".into(),
        revision: 2,
        content_hash: sha256_hex(&remote_plain),
        payload: b64_encode(&vault_encrypt(&key(), &remote_plain).unwrap()),
        updated_at: "2026-10-09T10:00:00Z".into(),
        device_id: "peer-device".into(),
    };
    assert!(apply_remote_objects(&store, &[remote_obj], &[], &key(), &mut report));
    assert_eq!(report.conflicts, 0);
    assert_eq!(l1_of(&store, "shared").as_deref(), Some("远端更新后的偏好"));
    assert_eq!(store.find_l1_memory_by_id("shared").unwrap().unwrap().2, true);

    // Remote tombstone against a pinned pre-v2.5.0 record also deletes cleanly without conflict.
    let tomb_store = new_store();
    let mut tomb_report = CloudSyncReport {
        pushed: 0, pulled: 0, skipped: 0, conflicts: 0, usage_imported: 0, errors: Vec::new(),
    };
    assert!(apply_remote_objects(&tomb_store, &[pre_obj], &[], &key(), &mut tomb_report));
    tomb_store.set_memory_pinned("shared", true).unwrap();
    let tomb = RemoteTombstone {
        key: "l1-user:shared".into(),
        revision: 2,
        deleted_at: "2026-11-02T00:00:00Z".into(),
    };
    assert!(apply_remote_objects(&tomb_store, &[], &[tomb], &key(), &mut tomb_report));
    assert_eq!(tomb_report.conflicts, 0);
    assert!(l1_of(&tomb_store, "shared").is_none());

    // Cloud MCP baseline with `"source": "mcp:cloud"` landed locally as `"user"` matches when unchanged.
    let mcp_store = new_store();
    let mcp_payload = L1Payload {
        content: "云端写入".into(),
        memory_type: "fact".into(),
        updated_at: "2026-12-29T00:00:00Z".into(),
        domains: Some(domain_links()),
        event_time: Some("2026-12-29T00:00:00Z".into()),
        created_at: Some("2026-12-29T00:00:00Z".into()),
        pinned: None,
        source: Some("mcp:cloud".into()),
    };
    let mcp_plain = serde_json::to_vec(&mcp_payload).unwrap();
    let mcp_hash = sha256_hex(&mcp_plain);
    let mcp_obj = RemoteObject {
        key: "l1-user:local-user-l3:mcp-item".into(),
        revision: 1,
        content_hash: mcp_hash.clone(),
        payload: b64_encode(&vault_encrypt(&key(), &mcp_plain).unwrap()),
        updated_at: mcp_payload.updated_at.clone(),
        device_id: "cloud-mcp".into(),
    };
    let mut mcp_report = CloudSyncReport {
        pushed: 0, pulled: 0, skipped: 0, conflicts: 0, usage_imported: 0, errors: Vec::new(),
    };
    assert!(apply_remote_objects(&mcp_store, &[mcp_obj], &[], &key(), &mut mcp_report));
    let mcp_local = mcp_store.find_user_defined_l1("local-user-l3:mcp-item").unwrap().unwrap();
    let mcp_local_payload = local_l1_payload(&mcp_store, &mcp_local).unwrap();
    assert!(mcp_local_payload.source.is_none());
    assert!(l1_matches_known_hash(&mcp_store, "l1-user:local-user-l3:mcp-item", &mcp_local_payload, Some(&mcp_hash)).unwrap());

    let mut mcp_edited = mcp_local_payload;
    mcp_edited.content = "本地修改".into();
    assert!(!l1_matches_known_hash(&mcp_store, "l1-user:local-user-l3:mcp-item", &mcp_edited, Some(&mcp_hash)).unwrap());
}

#[test]
fn custom_local_edit_conflict_snapshots_and_exports_keep_domains() {
    let store = new_store();
    let legacy = envelope_with("original");
    let mut report = CloudSyncReport {
        pushed: 0, pulled: 0, skipped: 0, conflicts: 0, usage_imported: 0, errors: Vec::new(),
    };
    assert!(apply_remote_objects(&store, &legacy.objects, &[], &key(), &mut report));
    let item = store.find_user_defined_l1("shared").unwrap().unwrap();
    store.upsert_synced_l1_memory_with_domains(
        "shared", "local edit", "fact", &item.updated_at, Some(&domain_links()),
    ).unwrap();
    let mut remote = envelope_with("remote edit").objects.remove(0);
    remote.revision += 1;
    assert!(apply_remote_objects(&store, &[remote], &[], &key(), &mut report));
    assert_eq!(report.conflicts, 1);
    let conflict = store.cloud_sync_conflict_get("l1-user:shared").unwrap().unwrap();
    let local: L1Payload = serde_json::from_str(conflict.local_content.as_deref().unwrap()).unwrap();
    assert_eq!(local.domains.unwrap(), domain_links());
    assert_eq!(l1_of(&store, "shared").as_deref(), Some("local edit"));

    let exporter = new_store();
    exporter.upsert_synced_l1_memory_with_domains(
        "shared", "export", "fact", &item.updated_at, Some(&domain_links()),
    ).unwrap();
    let (envelope, _) = build_envelope(
        &exporter, &VaultEnvelope::default(), &key(), "source", &mut report,
    ).unwrap();
    let payload: L1Payload = serde_json::from_str(&plain_of(object(&envelope, "l1-user:shared").unwrap())).unwrap();
    assert_eq!(payload.domains.unwrap(), domain_links());
}

#[test]
fn legacy_custom_baseline_accepts_tombstone_without_schema_conflict() {
    let store = new_store();
    let legacy = envelope_with("original");
    let mut report = CloudSyncReport {
        pushed: 0, pulled: 0, skipped: 0, conflicts: 0, usage_imported: 0, errors: Vec::new(),
    };
    assert!(apply_remote_objects(&store, &legacy.objects, &[], &key(), &mut report));
    let tomb = RemoteTombstone {
        key: "l1-user:shared".into(),
        revision: 2,
        deleted_at: "2026-11-02T00:00:00Z".into(),
    };
    assert!(apply_remote_objects(&store, &[], &[tomb], &key(), &mut report));
    assert!(l1_of(&store, "shared").is_none());
    assert_eq!(report.conflicts, 0);
}

#[test]
fn extracted_domain_upgrade_backfills_existing_mirror() {
    let source = new_store();
    let receiver = new_store();
    add_extracted(&source, "local-l1:tagged", "shared memory", "session");
    let mut rows = source.exportable_extracted_l1_memories().unwrap();
    rows[0].domains = None;
    let plain = serde_json::to_vec(&rows).unwrap();
    let mut remote = RemoteObject {
        key: "l1-auto-agg:source".into(),
        revision: 1,
        content_hash: sha256_hex(&plain),
        payload: b64_encode(&vault_encrypt(&key(), &plain).unwrap()),
        updated_at: "2026-11-02T00:00:00Z".into(),
        device_id: "source".into(),
    };
    let mut report = CloudSyncReport {
        pushed: 0, pulled: 0, skipped: 0, conflicts: 0, usage_imported: 0, errors: Vec::new(),
    };
    assert!(apply_remote_objects(&receiver, &[remote.clone()], &[], &key(), &mut report));
    let mirror_id = extracted_inventory(&receiver)[0].0.clone();
    assert!(receiver.cloud_l1_domains(&mirror_id).unwrap().is_empty());
    rows[0].domains = Some(domain_links());
    let plain = serde_json::to_vec(&rows).unwrap();
    assert_ne!(sha256_hex(&plain), remote.content_hash);
    remote.revision += 1;
    remote.content_hash = sha256_hex(&plain);
    remote.payload = b64_encode(&vault_encrypt(&key(), &plain).unwrap());
    assert!(apply_remote_objects(&receiver, &[remote], &[], &key(), &mut report));
    assert_eq!(extracted_inventory(&receiver).len(), 1);
    assert_eq!(receiver.cloud_l1_domains(&mirror_id).unwrap(), domain_links());
}

#[test]
fn tag_overrides_land_after_memories_even_when_listed_first() {
    let source = new_store();
    let receiver = new_store();
    let id = "local-l1:retag-order";
    add_extracted(&source, id, "shared memory", "session");
    let rows = source.exportable_extracted_l1_memories().unwrap();
    let overrides = vec![crate::telemetry_store::CloudTagOverride {
        memory_id: id.into(), domains: domain_links(),
        classified_at: "2026-11-03T00:00:00Z".into(),
    }];
    let objects = [
        ("tag-overrides:retagger", serde_json::to_vec(&overrides).unwrap()),
        ("l1-auto-agg:source", serde_json::to_vec(&rows).unwrap()),
    ].into_iter().map(|(name, plain)| RemoteObject {
        key: name.into(), revision: 1, content_hash: sha256_hex(&plain),
        payload: b64_encode(&vault_encrypt(&key(), &plain).unwrap()),
        updated_at: "2026-11-03T00:00:00Z".into(), device_id: "source".into(),
    }).collect::<Vec<_>>();
    let mut report = CloudSyncReport {
        pushed: 0, pulled: 0, skipped: 0, conflicts: 0, usage_imported: 0, errors: Vec::new(),
    };
    assert!(apply_remote_objects(&receiver, &objects, &[], &key(), &mut report));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(receiver.cloud_l1_domains(id).unwrap()[0].domain.id, "cloud-test-domain");
    assert_eq!(receiver.cloud_classification_checkpoint(id).unwrap().as_deref(), Some("2026-11-03T00:00:00Z"));
}

#[test]
fn failed_custom_domain_import_does_not_advance_watermark() {
    let store = new_store();
    let legacy = envelope_with("original");
    let mut report = CloudSyncReport {
        pushed: 0, pulled: 0, skipped: 0, conflicts: 0, usage_imported: 0, errors: Vec::new(),
    };
    assert!(apply_remote_objects(&store, &legacy.objects, &[], &key(), &mut report));
    let before = store.cloud_sync_meta_row("l1-user:shared").unwrap();
    let mut payload: L1Payload = serde_json::from_str(&plain_of(&legacy.objects[0])).unwrap();
    payload.domains = Some(domain_links());
    store.conn.lock().unwrap().execute_batch(
        "CREATE TRIGGER fail_cloud_domain_import BEFORE INSERT ON local_memory_domains
         BEGIN SELECT RAISE(ABORT, 'domain import failed'); END;",
    ).unwrap();
    let plain = serde_json::to_vec(&payload).unwrap();
    let mut remote = legacy.objects[0].clone();
    remote.revision += 1;
    remote.content_hash = sha256_hex(&plain);
    remote.payload = b64_encode(&vault_encrypt(&key(), &plain).unwrap());
    assert!(!apply_remote_objects(&store, &[remote], &[], &key(), &mut report));
    assert_eq!(store.cloud_sync_meta_row("l1-user:shared").unwrap(), before);
    assert!(store.cloud_l1_domains("shared").unwrap().is_empty());
}

// ---------- 信封的编码与容错 ----------

#[test]
fn envelope_roundtrip_preserves_every_field() {
    let plain = serde_json::to_vec(&L1Payload {
        content: "记住这一条".to_string(),
        memory_type: "fact".to_string(),
        updated_at: "2026-10-08T10:00:00Z".to_string(),
        domains: None,
        event_time: None,
        created_at: None,
        pinned: None,
        source: None,
    })
    .expect("序列化载荷");
    let source = VaultEnvelope {
        format: ENVELOPE_FORMAT,
        revision: 42,
        objects: vec![RemoteObject {
            key: "l1-user:pickup".to_string(),
            revision: 7,
            content_hash: sha256_hex(&plain),
            payload: b64_encode(&vault_encrypt(&key(), &plain).expect("加密载荷")),
            updated_at: "2026-10-08T10:00:00Z".to_string(),
            device_id: "pc-1".to_string(),
        }],
        tombstones: vec![RemoteTombstone {
            key: "l1-user:gone".to_string(),
            revision: 9,
            deleted_at: "2026-10-08T11:00:00Z".to_string(),
        }],
    };
    let bytes = encode_envelope(&key(), &source).expect("加密信封");
    assert_eq!(
        &bytes[..ENVELOPE_MAGIC.len()],
        ENVELOPE_MAGIC,
        "信封必须以魔数开头"
    );

    let back = decode_envelope(&key(), &bytes).expect("解密信封");
    assert_eq!(back.format, ENVELOPE_FORMAT, "format 应原样回合");
    assert_eq!(back.revision, 42, "revision 应原样回合");
    assert_eq!(back.objects.len(), 1);
    assert_eq!(back.objects[0].key, "l1-user:pickup");
    assert_eq!(back.objects[0].revision, 7);
    assert_eq!(back.objects[0].content_hash, sha256_hex(&plain));
    assert_eq!(back.objects[0].updated_at, "2026-10-08T10:00:00Z");
    assert_eq!(back.objects[0].device_id, "pc-1");
    assert_eq!(plain_of(&back.objects[0]).contains("记住这一条"), true);
    assert_eq!(back.tombstones.len(), 1);
    assert_eq!(back.tombstones[0].key, "l1-user:gone");
    assert_eq!(back.tombstones[0].revision, 9);
    assert_eq!(back.tombstones[0].deleted_at, "2026-10-08T11:00:00Z");
}

#[test]
fn decode_envelope_rejects_foreign_empty_and_broken_files() {
    let k = key();
    // 空文件：网盘上的 0 字节占位，或被别的程序覆盖过。
    assert!(decode_envelope(&k, &[]).is_err(), "空文件必须报错");
    assert!(decode_envelope(&k, ENVELOPE_MAGIC).is_err(), "只有魔数必须报错");
    assert!(
        decode_envelope(&k, b"another app's file, not ours at all").is_err(),
        "非本应用文件必须报错"
    );

    let bytes = encode_envelope(&k, &envelope_with("内容")).expect("加密信封");
    // 截断：上传被中继掐断只留下一半，必须报错而不是 panic。
    let cut = ENVELOPE_MAGIC.len() + 30;
    assert!(
        decode_envelope(&k, &bytes[..cut]).is_err(),
        "被截断的密文必须报错"
    );
    // 篡改：GCM 必须验出密文被动过。
    let mut tampered = bytes.clone();
    let last = tampered.len() - 1;
    tampered[last] ^= 0xff;
    assert!(
        decode_envelope(&k, &tampered).is_err(),
        "被篡改的密文必须报错"
    );
    // 魔数不对要和「口令不对」分开报：前者是别人的文件。
    let mut foreign = bytes.clone();
    foreign[0] = b'X';
    let message = decode_err(&foreign);
    assert!(message.contains("不是本应用"), "错误信息应对用户可读：{message}");
}

#[test]
fn decode_envelope_points_at_the_password_when_it_is_wrong() {
    let bytes = encode_envelope(&key(), &envelope_with("内容")).expect("加密信封");
    let message = decode_err_with(&vault_key("另一台设备上设的密码"), &bytes);
    assert!(message.contains("同步密码"), "错误信息应指向同步密码：{message}");
}

// ---------- 条件写 ----------

/// 两台设备抢写同一份信封：拿着过期 ETag 的写入必须被判为 Changed，
/// 不能把别人的版本盖掉——这是信封模式下唯一的并发保护。
#[test]
fn stale_etag_write_is_reported_as_changed_not_overwrite() {
    let server = fake_dav::Server::start();
    let remote = open_remote(&server.url);
    let from_a = encode_envelope(&key(), &envelope_with("设备 A 的记忆")).expect("加密 A");
    match remote.put(&from_a, None).expect("A 首次写入") {
        PutOutcome::Written(_) => {}
        other => panic!("首次创建应成功，实际 {other:?}"),
    }
    let (_, etag_a) = remote
        .get()
        .expect("读取 A 写下的信封")
        .expect("信封应已存在");
    let etag_a = etag_a.as_deref().expect("服务端应回 ETag");

    // 设备 B 抢先用同一个 ETag 覆盖成功。
    let from_b = encode_envelope(&key(), &envelope_with("设备 B 的记忆")).expect("加密 B");
    match remote.put(&from_b, Some(etag_a)).expect("B 抢写") {
        PutOutcome::Written(_) => {}
        other => panic!("设备 B 应写入成功，实际 {other:?}"),
    }
    // 设备 A 再拿那个已经过期的 ETag 写：412 → Changed，而不是覆盖。
    let stale =
        encode_envelope(&key(), &envelope_with("设备 A 准备覆盖的版本")).expect("加密 A2");
    match remote.put(&stale, Some(etag_a)).expect("A 用过期 ETag 写") {
        PutOutcome::Changed => {}
        other => panic!("过期 ETag 必须判为 Changed，实际 {other:?}"),
    }
    let kept = remote_envelope(&server);
    assert_eq!(
        plain_of(object(&kept, "l1-user:shared").expect("对象应还在")),
        "{\"content\":\"设备 B 的记忆\",\"memory_type\":\"fact\",\"updated_at\":\"2026-10-08T10:00:00Z\"}",
        "远端必须保留设备 B 的版本"
    );
}

// ---------- 整轮同步 ----------

#[test]
fn two_devices_exchange_custom_memories() {
    let server = fake_dav::Server::start();
    let a = paired(&server.url);
    let b = paired(&server.url);

    add_l1(&a, "alpha", "阿尔法：第一台设备写的");
    let report = run_sync(&a).expect("A 首轮同步");
    assert!(report.errors.is_empty(), "A 首轮不该有错误：{:?}", report.errors);
    assert!(report.pushed >= 1, "A 应至少推一个对象");
    assert!(
        object(&remote_envelope(&server), "l1-user:alpha").is_some(),
        "远端应有 alpha"
    );

    let report = run_sync(&b).expect("B 首轮拉取");
    assert!(report.errors.is_empty(), "B 不该有错误：{:?}", report.errors);
    assert_eq!(
        l1_of(&b, "alpha").as_deref(),
        Some("阿尔法：第一台设备写的"),
        "B 应拉到 alpha"
    );

    add_l1(&b, "beta", "贝塔：第二台设备写的");
    let report = run_sync(&b).expect("B 推送 beta");
    assert!(report.pushed >= 1, "B 应把 beta 推上去");
    let report = run_sync(&a).expect("A 拉取 beta");
    assert!(report.errors.is_empty(), "A 不该有错误：{:?}", report.errors);
    assert_eq!(
        l1_of(&a, "beta").as_deref(),
        Some("贝塔：第二台设备写的"),
        "A 应拉到 beta"
    );
    // 后续轮次不能把本机已有的记忆弄丢。
    assert_eq!(
        l1_of(&a, "alpha").as_deref(),
        Some("阿尔法：第一台设备写的"),
        "alpha 不该被后来的轮次改掉"
    );
}

#[test]
fn published_l3_document_reaches_the_other_device() {
    let server = fake_dav::Server::start();
    let a = paired(&server.url);
    let b = paired(&server.url);
    a.save_memory_layer_document("l3", "# 长期记忆\n用户偏好 concise", "published", "l1", &[], None, None)
        .expect("发布 L3 文档");

    let report = run_sync(&a).expect("A 推送 L3");
    assert!(report.errors.is_empty(), "A 不该有错误：{:?}", report.errors);
    let report = run_sync(&b).expect("B 拉取 L3");
    assert!(report.errors.is_empty(), "B 不该有错误：{:?}", report.errors);
    let doc = b
        .active_memory_layer_document("l3")
        .expect("读取 L3")
        .expect("B 应有 L3 文档");
    assert!(
        doc.content.contains("用户偏好 concise"),
        "B 应拿到 L3 正文：{}",
        doc.content
    );
}

/// 已发布过的 L2/L3 重新发布后应该在同一轮推出去（这条是当前能对的行为，
/// 改 #1 的合并顺序时不能把它改坏）。
#[test]
fn republished_l3_document_is_pushed_again() {
    let server = fake_dav::Server::start();
    let a = paired(&server.url);
    a.save_memory_layer_document("l3", "第一版长期记忆", "published", "l1", &[], None, None)
        .expect("发布第一版");
    let first = run_sync(&a).expect("首轮推送");
    assert!(first.pushed >= 1, "首轮应推上去");
    let first_hash = object(&remote_envelope(&server), "l3:published")
        .expect("应有 L3 对象")
        .content_hash
        .clone();

    a.save_memory_layer_document("l3", "第二版长期记忆", "published", "l1", &[], None, None)
        .expect("重新发布");
    let second = run_sync(&a).expect("第二轮推送");
    assert!(second.errors.is_empty(), "不该有错误：{:?}", second.errors);
    assert_eq!(second.conflicts, 0, "本机重新发布不该被判成冲突");
    assert!(second.pushed >= 1, "重新发布的内容应被推上去");
    let second_hash = object(&remote_envelope(&server), "l3:published")
        .expect("应有 L3 对象")
        .content_hash
        .clone();
    assert_ne!(first_hash, second_hash, "远端应换成第二版");
    assert_eq!(
        a.active_memory_layer_document("l3")
            .expect("读 L3")
            .map(|doc| doc.content),
        Some("第二版长期记忆".to_string()),
        "本机应保留自己重新发布的内容"
    );
}

#[test]
fn unused_custom_domain_catalog_syncs_changes_and_deletions() {
    let server = fake_dav::Server::start();
    let a = paired(&server.url);
    let b = paired(&server.url);
    let label = a.save_memory_domain(None, "图谱自定义标签", "无记忆关联也应同步", &["alias".into()], false).unwrap();
    let first = run_sync(&a).unwrap();
    assert!(first.errors.is_empty(), "{:?}", first.errors);
    let catalog_before = object(&remote_envelope(&server), DOMAIN_CATALOG_KEY).unwrap().content_hash.clone();
    let pulled = run_sync(&b).unwrap();
    assert!(pulled.errors.is_empty(), "{:?}", pulled.errors);
    let label_b = b.memory_domains().unwrap().into_iter().find(|item| item.id == label.id).unwrap();
    assert_eq!(label_b.name, label.name);
    assert_eq!(label_b.memory_count, 0);
    assert!(!label_b.enabled);
    b.save_memory_domain(Some(&label.id), "重命名标签", "更新说明", &["updated-alias".into()], true).unwrap();
    let changed = run_sync(&b).unwrap();
    assert!(changed.errors.is_empty(), "{:?}", changed.errors);
    assert_ne!(object(&remote_envelope(&server), DOMAIN_CATALOG_KEY).unwrap().content_hash, catalog_before);
    let backfilled = run_sync(&a).unwrap();
    assert!(backfilled.errors.is_empty(), "{:?}", backfilled.errors);
    let renamed = a.memory_domains().unwrap().into_iter().find(|item| item.id == label.id).unwrap();
    assert_eq!(renamed.name, "重命名标签");
    assert_eq!(renamed.description, "更新说明");
    assert_eq!(renamed.aliases, vec!["updated-alias".to_string()]);
    assert!(renamed.enabled);
    b.delete_memory_domain(&label.id).unwrap();
    let deleted = run_sync(&b).unwrap();
    assert!(deleted.errors.is_empty(), "{:?}", deleted.errors);
    let deletion_pull = run_sync(&a).unwrap();
    assert!(deletion_pull.errors.is_empty(), "{:?}", deletion_pull.errors);
    assert!(!a.memory_domains().unwrap().iter().any(|item| item.id == label.id));
    assert!(!b.memory_domains().unwrap().iter().any(|item| item.id == label.id));
    let stable = run_sync(&a).unwrap();
    assert!(stable.errors.is_empty(), "{:?}", stable.errors);
    assert_eq!(stable.pushed, 0, "目录合并后无变化不应重复写回");
}

/// 没有变化时不应重写远端文件：信封每次加密的 nonce 都是随机的，
/// 一旦按「密文有没有变」判断就会每轮白写一次，坚果云按请求数限流。
#[test]
fn idle_round_does_not_rewrite_the_remote_file() {
    let server = fake_dav::Server::start();
    let a = paired(&server.url);
    add_l1(&a, "alpha", "稳定的内容");
    run_sync(&a).expect("首轮同步");
    let after_first = server.body(REMOTE_PATH).expect("应有信封");

    let report = run_sync(&a).expect("第二轮同步");
    assert!(report.errors.is_empty(), "第二轮不该有错误：{:?}", report.errors);
    assert_eq!(report.pushed, 0, "无变化不该有推送");
    assert_eq!(
        server.body(REMOTE_PATH).as_ref(),
        Some(&after_first),
        "无变化不应重写远端文件"
    );
}

/// 写入出错时：错误要进 report.errors（而不是整轮 Result::Err 丢掉报告），
/// 远端文件要原样保留，本地改动也要留着等下轮重试。
#[test]
fn write_failure_is_reported_and_nothing_is_lost() {
    let server = fake_dav::Server::start();
    let a = paired(&server.url);
    add_l1(&a, "alpha", "已经同步过的内容");
    run_sync(&a).expect("首轮同步");
    let before = server.body(REMOTE_PATH).expect("应有信封");

    server.fail_puts();
    add_l1(&a, "beta", "写失败时也应留在本地");
    let report = run_sync(&a).expect("第二轮应返回报告而不是整体失败");
    assert_eq!(
        report.errors.len(),
        1,
        "写入失败必须落到 report.errors：{:?}",
        report.errors
    );
    assert_eq!(report.pushed, 0, "未确认写入的对象不能计为推送成功");
    assert_eq!(
        server.body(REMOTE_PATH).as_ref(),
        Some(&before),
        "写失败不该改动远端文件"
    );
    assert_eq!(
        l1_of(&a, "beta").as_deref(),
        Some("写失败时也应留在本地"),
        "本地新增不该因为写失败丢掉"
    );
}

/// 一轮同步里被别人抢先（412）应当重新读一次再合并，而不是立刻报错。
#[test]
fn changed_write_is_merged_within_the_same_round() {
    let server = fake_dav::Server::start();
    let a = paired(&server.url);
    add_l1(&a, "alpha", "先同步好的内容");
    run_sync(&a).expect("首轮同步");

    server.fail_next_put(412);
    add_l1(&a, "beta", "抢写之后也要落上去");
    let report = run_sync(&a).expect("第二轮同步");
    assert!(
        report.errors.is_empty(),
        "抢写应在一次重试内消化：{:?}",
        report.errors
    );
    assert!(
        object(&remote_envelope(&server), "l1-user:beta").is_some(),
        "重试后应写入 beta"
    );
}

/// 坚果云式服务端（裸 ETag + If-Match 原始字符串比对）上，第二轮推送
/// 不再每轮都报「远端信封在本轮同步期间被其他设备更新」：凭据原样
/// 回传后条件写成立。曾经过回传时统一加引号，对这类服务端两次尝试
/// 全部 412，本地推送永远滞留 pending。
#[test]
fn raw_etag_server_pushes_merge_instead_of_failing_every_round() {
    let server = fake_dav::Server::start_raw_etags();
    let a = paired(&server.url);
    let b = paired(&server.url);

    add_l1(&a, "alpha", "A 写下的记忆");
    let first = run_sync(&a).expect("A 首轮");
    assert!(first.errors.is_empty(), "A 首轮不该有错误：{:?}", first.errors);

    // B 在 A 已写入的远端上推送：旧实现（If-Match 加引号）在这一轮
    // 两次尝试都会 412，报「将在下一轮合并」且永远推不上去。
    add_l1(&b, "beta", "B 的增量");
    let second = run_sync(&b).expect("B 推送");
    assert!(
        second.errors.is_empty(),
        "坚果云式服务端不该每轮都报并发更新：{:?}",
        second.errors
    );
    assert!(second.pushed >= 1, "B 的记忆应推上去");
    let envelope = remote_envelope(&server);
    assert!(object(&envelope, "l1-user:alpha").is_some(), "A 的记忆还在");
    assert!(object(&envelope, "l1-user:beta").is_some(), "B 的记忆应已在远端");
}

/// 全部提取记忆按设备聚合同步，session 标签原样保留；
/// 撞 id 的本地行不被覆盖，对端镜像不二次广播。
#[test]
fn extracted_memories_sync_as_per_device_mirror() {
    let server = fake_dav::Server::start();
    let a = paired(&server.url);
    let b = paired(&server.url);

    add_extracted(&a, "local-l1:a1", "A 的短期记忆", "short_term");
    add_extracted(&a, "local-l1:a2", "A 的长期记忆", "long_term");
    add_extracted(&a, "local-l1:a3", "A 的仅本会话", "session");
    run_sync(&a).expect("A 首轮");

    // B 预置一条与 A 撞 id 的本地提取行：镜像绝不能覆盖本地行。
    add_extracted(&b, "local-l1:a1", "B 自己的同 id 记忆", "short_term");
    let report = run_sync(&b).expect("B 首轮");
    assert!(report.errors.is_empty(), "{:?}", report.errors);

    let a_device = device_id(&a).replace(':', "-");
    let by_id: std::collections::HashMap<String, (String, Option<String>)> =
        extracted_inventory(&b)
            .into_iter()
            .map(|(id, memory, origin)| (id, (memory, origin)))
            .collect();
    // a1 撞 id 不镜像，a2/a3 都应落为来自 A 的镜像。
    assert_eq!(
        by_id.get("local-l1:a1"),
        Some(&("B 自己的同 id 记忆".to_string(), None)),
        "撞 id 时本地行原样保留：{by_id:?}"
    );
    assert_eq!(
        by_id.get("local-l1:a2"),
        Some(&("A 的长期记忆".to_string(), Some(a_device.clone()))),
        "跨会话条目应落成 A 的只读镜像：{by_id:?}"
    );
    assert_eq!(
        by_id.get("local-l1:a3"),
        Some(&("A 的仅本会话".to_string(), Some(a_device.clone()))),
        "session 记忆也应同步：{by_id:?}"
    );
    let conn = b.conn.lock().unwrap();
    let durability: String = conn
        .query_row("SELECT durability FROM local_memory_items WHERE id = 'local-l1:a3'", [], |row| row.get(0))
        .unwrap();
    assert_eq!(durability, "session", "同步不得升级记忆的作用域");
    drop(conn);

    // B 推送的聚合只含自己的 a1；A 的聚合包含全部三种作用域。
    let envelope = remote_envelope(&server);
    assert_eq!(agg_entries(&envelope, &agg_key_of(&b)), vec!["local-l1:a1".to_string()]);
    assert_eq!(agg_entries(&envelope, &agg_key_of(&a)).len(), 3);
}

#[test]
fn full_l1_sync_backfills_a_legacy_cross_session_aggregate() {
    let server = fake_dav::Server::start();
    let a = paired(&server.url);
    let b = paired(&server.url);
    add_extracted(&a, "local-l1:shared", "已同步的短期记忆", "short_term");
    add_extracted(&a, "local-l1:session", "旧版漏掉的会话摘要", "session");

    // 模拟旧客户端写入的聚合：来源设备已经有 session，但远端只含短期/长期。
    let legacy_rows: Vec<_> = a
        .exportable_extracted_l1_memories()
        .unwrap()
        .into_iter()
        .filter(|row| row.durability != "session")
        .collect();
    let plain = serde_json::to_vec(&legacy_rows).unwrap();
    let legacy = VaultEnvelope {
        format: ENVELOPE_FORMAT,
        revision: 1,
        objects: vec![RemoteObject {
            key: agg_key_of(&a),
            revision: 1,
            content_hash: sha256_hex(&plain),
            payload: b64_encode(&vault_encrypt(&key(), &plain).unwrap()),
            updated_at: chrono::Utc::now().to_rfc3339(),
            device_id: device_id(&a),
        }],
        tombstones: Vec::new(),
    };
    assert!(matches!(
        open_remote(&server.url).put(&encode_envelope(&key(), &legacy).unwrap(), None).unwrap(),
        PutOutcome::Written(_)
    ));
    let old_pull = run_sync(&b).unwrap();
    assert!(old_pull.errors.is_empty(), "{:?}", old_pull.errors);
    assert_eq!(extracted_inventory(&b).len(), 1);

    let upgraded_push = run_sync(&a).unwrap();
    assert!(upgraded_push.errors.is_empty(), "{:?}", upgraded_push.errors);
    let backfill = run_sync(&b).unwrap();
    assert!(backfill.errors.is_empty(), "{:?}", backfill.errors);
    assert_eq!(extracted_inventory(&b).len(), 2, "旧水位不能阻止 session 补齐");
    assert_eq!(agg_entries(&remote_envelope(&server), &agg_key_of(&a)).len(), 2);
}

#[test]
fn full_l1_aggregate_over_four_mib_syncs_without_truncation() {
    let server = fake_dav::Server::start();
    let a = paired(&server.url);
    let b = paired(&server.url);
    let content = "x".repeat(768);
    for index in 0..6001 {
        add_extracted(&a, &format!("local-l1:bulk-{index:05}"), &content, "session");
    }
    let rows = a.exportable_extracted_l1_memories().unwrap();
    assert_eq!(rows.len(), 6001);
    assert!(serde_json::to_vec(&rows).unwrap().len() > 4 * 1024 * 1024);
    drop(rows);

    let uploaded = run_sync(&a).unwrap();
    assert!(uploaded.errors.is_empty(), "{:?}", uploaded.errors);
    assert_eq!(agg_entries(&remote_envelope(&server), &agg_key_of(&a)).len(), 6001);
    let downloaded = run_sync(&b).unwrap();
    assert!(downloaded.errors.is_empty(), "{:?}", downloaded.errors);
    assert_eq!(extracted_inventory(&b).len(), 6001);
    let count: i64 = b.conn.lock().unwrap().query_row(
        "SELECT COUNT(*) FROM local_memory_items WHERE durability = 'session' AND origin_device IS NOT NULL",
        [],
        |row| row.get(0),
    ).unwrap();
    assert_eq!(count, 6001, "全量同步后必须保留 session 标签");
    let repeated = run_sync(&b).unwrap();
    assert!(repeated.errors.is_empty(), "{:?}", repeated.errors);
    assert_eq!(extracted_inventory(&b).len(), 6001, "重复同步不得增加副本");
}

#[test]
fn pins_recalls_and_receiver_retags_round_trip() {
    let server = fake_dav::Server::start();
    let a = paired(&server.url);
    let b = paired(&server.url);
    add_extracted(&a, "local-l1:state", "带状态的记忆", "long_term");
    run_sync(&a).expect("A 首轮");
    run_sync(&b).expect("B 镜像");
    a.set_memory_pinned("local-l1:state", true).unwrap();
    a.record_memory_recall(&["local-l1:state".to_string()]).unwrap();
    run_sync(&a).expect("A 推状态");
    run_sync(&b).expect("B 收状态");
    // B 先产生一条本机召回，让本机重要性行存在，合并视图才有落点。
    b.record_memory_recall(&["local-l1:state".to_string()]).unwrap();
    let seen = b.importance_records(&["local-l1:state".to_string()]).unwrap().remove(0);
    assert!(seen.pinned, "置顶应跨设备可见");
    assert_eq!(seen.recall_count, 2, "B 本机 1 + A 的 1");
    run_sync(&b).expect("B 推召回");
    run_sync(&a).expect("A 收召回");
    let merged = a.importance_records(&["local-l1:state".to_string()]).unwrap().remove(0);
    assert_eq!(merged.recall_count, 2, "召回按设备累加：A 1 + B 1");
    assert!(merged.pinned, "A 自己的置顶不应被 B 的无决策状态覆盖");
    b.set_memory_pinned("local-l1:state", false).unwrap();
    run_sync(&b).expect("B 推取消置顶");
    run_sync(&a).expect("A 收取消置顶");
    let unpinned = a.importance_records(&["local-l1:state".to_string()]).unwrap().remove(0);
    assert!(!unpinned.pinned, "较新的取消置顶应覆盖旧置顶");

    // B 对镜像记忆重分类：回传后 A 收敛，且 B 不被 A 的旧聚合覆盖。
    b.save_memory_domain(
        None, "接收端分类", "重分类回传", &[], true,
    ).unwrap();
    let domains = b.memory_domains().unwrap();
    let target = domains.iter().find(|item| item.name == "接收端分类").unwrap().id.clone();
    b.save_memory_domain_classification(
        &b.local_l1_memory_snapshot()
            .unwrap()
            .into_iter()
            .find(|item| item.id == "local-l1:state")
            .unwrap(),
        &[crate::telemetry_store::MemoryDomainAssignment { domain_id: target.clone(), weight: 0.8 }],
    )
    .unwrap();
    run_sync(&b).expect("B 推重分类");
    run_sync(&a).expect("A 收敛重分类");
    let a_tags = a.cloud_l1_domains("local-l1:state").unwrap();
    assert_eq!(a_tags.len(), 1);
    assert_eq!(a_tags[0].domain.id, target, "来源端应收敛到接收端的新分类");
    run_sync(&a).expect("A 再同步");
    run_sync(&b).expect("B 再同步：收敛后的聚合不应覆盖 B 的重分类");
    let b_tags = b.cloud_l1_domains("local-l1:state").unwrap();
    assert_eq!(b_tags[0].domain.id, target, "B 的重分类不应被 A 覆盖");
}

#[test]
fn refinement_replaces_same_local_ids_on_every_device_and_undo_converges() {
    let server = fake_dav::Server::start();
    let a = paired(&server.url);
    let b = paired(&server.url);
    let c = paired(&server.url);
    for store in [&a, &b] {
        add_extracted(store, "local-l1:shared-a", "Original fact A", "short_term");
        add_extracted(store, "local-l1:shared-b", "Original fact B", "short_term");
    }
    assert!(run_sync(&a).unwrap().errors.is_empty());
    assert!(run_sync(&b).unwrap().errors.is_empty());
    let stale = b.exportable_extracted_l1_memories().unwrap();
    let (run, keeper) = refine_extracted(&a, &["local-l1:shared-a", "local-l1:shared-b"], "merge", "Combined facts A and B");
    let keeper = keeper.unwrap();
    assert!(keeper.starts_with("local-l1:refined:"));
    for store in [&a, &b, &c] { assert!(run_sync(store).unwrap().errors.is_empty()); }
    for store in [&a, &b, &c] {
        let rows = extracted_inventory(store);
        assert_eq!(rows.len(), 1, "old locally-owned copies must be retired");
        assert_eq!(rows[0].0, keeper);
        assert_eq!(rows[0].1, "Combined facts A and B");
        assert!(store.tombstoned_l1_ids().unwrap().contains("local-l1:shared-a"));
        assert!(store.tombstoned_l1_ids().unwrap().contains("local-l1:shared-b"));
    }
    assert_eq!(c.sync_peer_extracted_l1("offline-old-device", &stale).unwrap(), (0, 0));
    assert_eq!(extracted_inventory(&c).len(), 1);
    a.refinement_undo(&run).unwrap();
    for store in [&a, &b, &c] { assert!(run_sync(store).unwrap().errors.is_empty()); }
    let expected: Vec<_> = extracted_inventory(&a).into_iter().map(|(id, text, _)| (id, text)).collect();
    assert_eq!(expected.len(), 2);
    assert!(expected.iter().all(|(id, _)| id.starts_with("local-l1:restored:")));
    for store in [&a, &b, &c] {
        assert_eq!(extracted_inventory(store).into_iter().map(|(id, text, _)| (id, text)).collect::<Vec<_>>(), expected);
        assert!(store.tombstoned_l1_ids().unwrap().contains(&keeper));
        assert!(run_sync(store).unwrap().errors.is_empty());
        assert_eq!(extracted_inventory(store).len(), 2, "repeat sync must not duplicate restored facts");
    }
}

#[test]
fn rewriting_a_peer_mirror_replaces_the_source_version_and_can_be_archived() {
    let server = fake_dav::Server::start();
    let a = paired(&server.url);
    let b = paired(&server.url);
    add_extracted(&a, "local-l1:source", "Original source fact", "short_term");
    run_sync(&a).unwrap(); run_sync(&b).unwrap();
    let (_, keeper) = refine_extracted(&b, &["local-l1:source"], "rewrite", "Reviewed source fact");
    let keeper = keeper.unwrap();
    assert!(run_sync(&b).unwrap().errors.is_empty());
    assert!(run_sync(&a).unwrap().errors.is_empty());
    assert_eq!(extracted_inventory(&a)[0].0, keeper);
    assert_eq!(extracted_inventory(&a)[0].1, "Reviewed source fact");
    b.delete_local_l1_memory(&keeper).unwrap();
    assert!(run_sync(&b).unwrap().errors.is_empty());
    assert!(run_sync(&a).unwrap().errors.is_empty());
    assert!(extracted_inventory(&a).is_empty());
    assert!(extracted_inventory(&b).is_empty());
}

#[test]
fn deleting_a_recognized_applied_group_removes_its_result_from_all_peers() {
    let server = fake_dav::Server::start();
    let a = paired(&server.url);
    let b = paired(&server.url);
    let c = paired(&server.url);
    add_extracted(&a, "local-l1:delete-a", "Obsolete fact A", "short_term");
    add_extracted(&a, "local-l1:delete-b", "Obsolete fact B", "short_term");
    let (run, keeper) = refine_extracted(&a, &["local-l1:delete-a", "local-l1:delete-b"], "merge", "An obsolete combined fact");
    let keeper = keeper.unwrap();
    assert!(run_sync(&a).unwrap().errors.is_empty());
    assert!(run_sync(&b).unwrap().errors.is_empty());
    let stale_result = a.exportable_extracted_l1_memories().unwrap();
    let action_id = a.refinement_load(&run).unwrap().view.actions[0].id.clone();
    a.refinement_delete(&run, vec![crate::memory_refinement::RefinementDeleteSelection {
        action_id, expected_status: "applied".into(),
    }]).unwrap();
    a.refinement_undo(&run).unwrap();
    for store in [&a, &b, &c] {
        assert!(run_sync(store).unwrap().errors.is_empty());
        assert!(extracted_inventory(store).is_empty());
        assert!(store.tombstoned_l1_ids().unwrap().contains(&keeper));
        assert!(store.tombstoned_l1_ids().unwrap().contains("local-l1:delete-a"));
        assert!(store.tombstoned_l1_ids().unwrap().contains("local-l1:delete-b"));
    }
    assert_eq!(c.sync_peer_extracted_l1("offline-source", &stale_result).unwrap(), (0, 0));
    assert!(extracted_inventory(&c).is_empty());
}

#[test]
fn archived_local_copies_disappear_everywhere_and_restore_with_one_new_id() {
    let server = fake_dav::Server::start();
    let a = paired(&server.url);
    let b = paired(&server.url);
    for store in [&a, &b] { add_extracted(store, "local-l1:archive", "An archived fact", "short_term"); }
    run_sync(&a).unwrap(); run_sync(&b).unwrap();
    let (run, keeper) = refine_extracted(&a, &["local-l1:archive"], "archive", "An archived fact");
    assert!(keeper.is_none());
    assert!(run_sync(&a).unwrap().errors.is_empty());
    assert!(run_sync(&b).unwrap().errors.is_empty());
    assert!(extracted_inventory(&a).is_empty());
    assert!(extracted_inventory(&b).is_empty());
    a.refinement_undo(&run).unwrap();
    assert!(run_sync(&a).unwrap().errors.is_empty());
    assert!(run_sync(&b).unwrap().errors.is_empty());
    let restored = extracted_inventory(&a);
    assert_eq!(restored.len(), 1);
    assert!(restored[0].0.starts_with("local-l1:restored:"));
    assert_eq!(extracted_inventory(&b)[0].0, restored[0].0);
    assert_eq!(extracted_inventory(&b)[0].1, "An archived fact");
}

#[test]
fn failed_refinement_upload_retains_the_local_version_until_retry() {
    let server = fake_dav::Server::start();
    let a = paired(&server.url);
    let b = paired(&server.url);
    add_extracted(&a, "local-l1:old", "Before refinement", "short_term");
    run_sync(&a).unwrap(); run_sync(&b).unwrap();
    let (_, keeper) = refine_extracted(&a, &["local-l1:old"], "rewrite", "After refinement");
    let keeper = keeper.unwrap();
    server.fail_puts();
    let failed = run_sync(&a).unwrap();
    assert!(!failed.errors.is_empty());
    assert_eq!(failed.pushed, 0);
    assert_eq!(extracted_inventory(&a)[0].0, keeper);
    assert_eq!(extracted_inventory(&a)[0].1, "After refinement");
    assert!(a.tombstoned_l1_ids().unwrap().contains("local-l1:old"));
    server.allow_puts();
    assert!(run_sync(&a).unwrap().errors.is_empty());
    assert!(run_sync(&b).unwrap().errors.is_empty());
    assert_eq!(extracted_inventory(&b).len(), 1);
    assert_eq!(extracted_inventory(&b)[0].0, keeper);
    assert_eq!(extracted_inventory(&b)[0].1, "After refinement");
}

#[test]
fn remote_deletions_are_applied_before_stale_aggregate_rows_can_land() {
    let source = new_store();
    let receiver = new_store();
    add_extracted(&source, "local-l1:retired", "Stale cloud fact", "short_term");
    let mut report = CloudSyncReport { pushed: 0, pulled: 0, skipped: 0, conflicts: 0, usage_imported: 0, errors: Vec::new() };
    let (mut envelope, _) = build_envelope(&source, &VaultEnvelope::default(), &key(), "source-device", &mut report).unwrap();
    envelope.tombstones.push(RemoteTombstone {
        key: "l1-auto:local-l1:retired".into(), revision: envelope.revision + 1,
        deleted_at: chrono::Utc::now().to_rfc3339(),
    });
    receiver.conn.lock().unwrap().execute_batch(
        "CREATE TRIGGER reject_old_insert BEFORE INSERT ON local_memory_items WHEN NEW.id = 'local-l1:retired'
         BEGIN SELECT RAISE(ABORT, 'retired row became active'); END;",
    ).unwrap();
    assert!(apply_remote_objects(&receiver, &envelope.objects, &envelope.tombstones, &key(), &mut report));
    assert!(report.errors.is_empty());
    assert!(extracted_inventory(&receiver).is_empty());
    assert!(receiver.tombstoned_l1_ids().unwrap().contains("local-l1:retired"));
}

/// 对端删除（或重整理后聚合变短）通过整体替换传播：B 修剪掉不再
/// 出现在 A 聚合里的镜像。
#[test]
fn extracted_memory_deletion_propagates_via_aggregate() {
    let server = fake_dav::Server::start();
    let a = paired(&server.url);
    let b = paired(&server.url);
    add_extracted(&a, "local-l1:keep", "保留这条", "short_term");
    add_extracted(&a, "local-l1:drop", "会被删掉", "short_term");
    run_sync(&a).expect("A 首轮");
    run_sync(&b).expect("B 首轮");
    assert_eq!(extracted_inventory(&b).len(), 2, "两条都镜像过来");

    let conn = a.conn.lock().unwrap();
    conn.execute("DELETE FROM local_memory_items WHERE id = 'local-l1:drop'", [])
        .expect("A 本地删除");
    drop(conn);
    run_sync(&a).expect("A 推送变短的聚合");

    let report = run_sync(&b).expect("B 修剪");
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let inventory = extracted_inventory(&b);
    assert_eq!(inventory.len(), 1, "被删的镜像应修剪：{inventory:?}");
    assert_eq!(inventory[0].0, "local-l1:keep");
}

/// L1 重提取会清掉镜像行（user_defined=0）；水位一并清掉后，下一轮
/// 同步必须能把对端聚合重新镜像回来，而不是被「哈希未变」短路。
#[test]
fn l1_reset_reimports_peer_mirror_next_round() {
    let server = fake_dav::Server::start();
    let a = paired(&server.url);
    let b = paired(&server.url);
    add_extracted(&a, "local-l1:mirror-me", "值得共享的长期记忆", "long_term");
    run_sync(&a).expect("A 首轮");
    run_sync(&b).expect("B 首轮");
    assert_eq!(extracted_inventory(&b).len(), 1);

    b.reset_l1_for_reextraction().expect("B 重置");
    assert_eq!(extracted_inventory(&b).len(), 0, "重置应清掉镜像");

    let report = run_sync(&b).expect("B 重置后同步");
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(extracted_inventory(&b).len(), 1, "水位已清，镜像应重新拉回");
}

/// 用户删除提取记忆是全局决策：A 删 → 墓碑上云 → B 的镜像删除；
/// 墓碑落表后，源聚合再带同 id 也不会镜像复活。
#[test]
fn user_delete_propagates_globally_and_blocks_resurrection() {
    let server = fake_dav::Server::start();
    let a = paired(&server.url);
    let b = paired(&server.url);
    add_extracted(&a, "local-l1:x1", "会被全局删除的记忆", "short_term");
    run_sync(&a).expect("A 首轮");
    run_sync(&b).expect("B 首轮");
    assert_eq!(extracted_inventory(&b).len(), 1, "先镜像过来");

    // 用户在 A 上删除：删行 + 落墓碑，下一轮同步把墓碑推上云。
    a.delete_local_l1_memory("local-l1:x1").expect("A 删除");
    run_sync(&a).expect("A 推送墓碑");
    run_sync(&b).expect("B 应用墓碑");
    assert!(extracted_inventory(&b).is_empty(), "B 的镜像应被删除");
    assert!(b.tombstoned_l1_ids().unwrap().contains("local-l1:x1"));

    // 源聚合还带着这条 id 时（源尚未应用墓碑的窗口），镜像也不复活。
    let a_device = device_id(&a).replace(':', "-");
    let snapshot = crate::telemetry_store::LocalMemorySnapshot {
        id: "local-l1:x1".to_string(),
        source_event_key: "event-x1".to_string(),
        ordinal: 0,
        memory: "会被全局删除的记忆".to_string(),
        memory_type: "fact".to_string(),
        durability: "short_term".to_string(),
        source: "claude_code".to_string(),
        session_id: "session-x".to_string(),
        user_defined: false,
        event_time: None,
        created_at: "2026-11-02T00:00:00Z".to_string(),
        updated_at: "2026-11-02T00:00:00Z".to_string(),
    };
    let (landed, pruned) = b
        .sync_peer_extracted_l1(&a_device, &[snapshot.into()])
        .expect("镜像应用");
    assert_eq!((landed, pruned), (0, 0), "墓碑挡住复活");
    assert!(extracted_inventory(&b).is_empty());
}

/// 在**接收方**删除他机镜像同样全局生效：B 删 A 的镜像 → 墓碑上云 →
/// A 应用墓碑，把 A 自己的本地提取行也删掉——一台删除，所有设备删。
#[test]
fn deleting_mirror_on_receiver_propagates_back_to_source() {
    let server = fake_dav::Server::start();
    let a = paired(&server.url);
    let b = paired(&server.url);
    add_extracted(&a, "local-l1:mine", "A 的原始记忆", "short_term");
    run_sync(&a).expect("A 首轮");
    run_sync(&b).expect("B 镜像");
    assert_eq!(extracted_inventory(&b).len(), 1);

    // 用户在 B 上删掉这条（它只是 A 的镜像）。
    b.delete_local_l1_memory("local-l1:mine").expect("B 删镜像");
    run_sync(&b).expect("B 推送墓碑");
    run_sync(&a).expect("A 应用墓碑");
    assert!(
        extracted_inventory(&a).is_empty(),
        "A 自己的本地行也应被删除：{:?}",
        extracted_inventory(&a)
    );
    assert!(a.tombstoned_l1_ids().unwrap().contains("local-l1:mine"));
}

/// 清洗合并把保留项改写为镜像行时「晋升」为本机行：源设备下一轮聚合
/// 推来旧文本，不能把合并结果刷回去。
#[test]
fn edited_mirror_is_promoted_and_survives_source_push() {
    let server = fake_dav::Server::start();
    let a = paired(&server.url);
    let b = paired(&server.url);
    add_extracted(&a, "local-l1:merge", "原始版本", "short_term");
    run_sync(&a).expect("A 首轮");
    run_sync(&b).expect("B 镜像");

    // B 上清洗合并：保留项是镜像行，内容被改写。
    b.update_local_l1_memory("local-l1:merge", "合并后的版本")
        .expect("改写镜像");
    // A 侧内容未变，聚合哈希未变，不会重推；但构造 A 重推的场景：
    // A 改了别的记忆触发整包重发，聚合里仍带旧文本。
    add_extracted(&a, "local-l1:other", "另一条", "short_term");
    run_sync(&a).expect("A 重推聚合");
    let report = run_sync(&b).expect("B 应用");
    assert!(report.errors.is_empty(), "{:?}", report.errors);

    let inventory = extracted_inventory(&b);
    let merged = inventory
        .iter()
        .find(|(id, _, _)| id == "local-l1:merge")
        .expect("合并行还在");
    assert_eq!(merged.1, "合并后的版本", "晋升后不被源聚合回滚：{inventory:?}");
    assert_eq!(merged.2, None, "晋升为本机行（origin 置空）");
}

#[test]
fn usage_aggregate_over_250_kib_syncs_in_full() {
    let server = fake_dav::Server::start();
    let a = paired(&server.url);
    let b = paired(&server.url);
    {
        let conn = a.conn.lock().unwrap();
        let start = chrono::NaiveDate::from_ymd_opt(2015, 1, 1).unwrap();
        let mut statement = conn.prepare(
            "INSERT INTO usage_records
               (record_id, source, session_id, occurred_at, model, record_kind,
                input_tokens, output_tokens, cached_tokens, origin)
             VALUES (?1, 'claude', ?1, ?2, 'm', 'estimated', 100, 20, 0, 'hooks')",
        ).unwrap();
        for index in 0..3000_i64 {
            let day = start + chrono::Duration::days(index);
            statement.execute(rusqlite::params![
                format!("bulk-usage-{index}"),
                format!("{day}T12:00:00Z"),
            ]).unwrap();
        }
    }
    let rows = a.usage_day_aggregates().unwrap();
    assert_eq!(rows.len(), 3000);
    assert!(serde_json::to_vec(&rows).unwrap().len() > 250 * 1024);
    let pushed = run_sync(&a).unwrap();
    assert!(pushed.errors.is_empty(), "{:?}", pushed.errors);
    let envelope = remote_envelope(&server);
    let usage_key = format!("usage-agg:{}", device_id(&a).replace(':', "-"));
    let remote_rows: Vec<UsageDayAggregate> = serde_json::from_str(
        &plain_of(object(&envelope, &usage_key).unwrap()),
    ).unwrap();
    assert_eq!(remote_rows.len(), 3000);
    let pulled = run_sync(&b).unwrap();
    assert!(pulled.errors.is_empty(), "{:?}", pulled.errors);
    assert_eq!(pulled.usage_imported, 3000);
}

#[test]
fn usage_pricing_converges_through_encrypted_envelope() {
    let server = fake_dav::Server::start();
    let a = paired(&server.url);
    let b = paired(&server.url);
    a.merge_usage_pricing(r#"{"codex\u0000model-a":{"updated_at_ms":99,"rates":{"input":1,"output":2,"cache":0}}}"#).unwrap();
    b.merge_usage_pricing(r#"{"claude\u0000model-b":{"updated_at_ms":100,"rates":{"input":3,"output":4,"cache":0}}}"#).unwrap();
    for device in [&a, &b, &a] {
        let report = run_sync(device).unwrap();
        assert!(report.errors.is_empty(), "{:?}", report.errors);
    }
    let a_payload = a.usage_pricing_payload().unwrap().unwrap();
    let b_payload = b.usage_pricing_payload().unwrap().unwrap();
    assert_eq!(a_payload, b_payload);
    let envelope = remote_envelope(&server);
    let object = object(&envelope, USAGE_PRICING_KEY).unwrap();
    assert_eq!(plain_of(object).as_bytes(), a_payload.as_slice());
    let entries: serde_json::Value = serde_json::from_slice(&a_payload).unwrap();
    assert_eq!(entries.as_object().unwrap().len(), 2);
}

#[test]
fn precise_usage_upgrade_replaces_an_already_imported_daily_object() {
    let server = fake_dav::Server::start();
    let a = paired(&server.url);
    let b = paired(&server.url);
    let suffix = device_id(&a).replace(':', "-");
    let old_rows = vec![UsageDayAggregate {
        day: "2026-11-05".into(), source: "claude".into(),
        input_tokens: 100, output_tokens: 20, cached_tokens: 80, record_count: 1,
    }];
    let plain = serde_json::to_vec(&old_rows).unwrap();
    let old = RemoteObject {
        key: format!("usage-agg:{suffix}"), revision: 1, content_hash: sha256_hex(&plain),
        payload: b64_encode(&vault_encrypt(&key(), &plain).unwrap()),
        updated_at: "2026-11-05T01:00:00Z".into(), device_id: suffix.clone(),
    };
    let mut report = CloudSyncReport {
        pushed: 0, pulled: 0, skipped: 0, conflicts: 0, usage_imported: 0, errors: Vec::new(),
    };
    assert!(apply_remote_objects(&b, &[old], &[], &key(), &mut report));
    assert!(!b.has_remote_usage_ledger(&suffix).unwrap());
    a.conn.lock().unwrap().execute(
        "INSERT INTO usage_records
         (record_id, source, session_id, occurred_at, model, record_kind,
          input_tokens, output_tokens, cached_tokens, origin)
         VALUES ('stable-request', 'claude', 'session', '2026-11-05T01:00:00Z',
                 'original-model', 'response', 100, 20, 80, 'native_transcript')", [],
    ).unwrap();
    let pushed = run_sync(&a).unwrap();
    assert!(pushed.errors.is_empty(), "{:?}", pushed.errors);
    let envelope = remote_envelope(&server);
    let ledger: CloudUsageLedger = serde_json::from_str(
        &plain_of(object(&envelope, &format!("usage-ledger:{suffix}")).unwrap()),
    ).unwrap();
    assert_eq!(ledger.records[0].record.model.as_deref(), Some("original-model"));
    assert_eq!(ledger.records[0].record.occurred_at, "2026-11-05T01:00:00.000Z");
    let pulled = run_sync(&b).unwrap();
    assert!(pulled.errors.is_empty(), "{:?}", pulled.errors);
    assert_eq!(pulled.usage_imported, 1, "完整账本和兼容日汇总不能重复计数");
    assert!(b.has_remote_usage_ledger(&suffix).unwrap());
    let old_count: i64 = b.conn.lock().unwrap().query_row(
        "SELECT COUNT(*) FROM usage_remote_totals WHERE device = ?1", [&suffix], |row| row.get(0),
    ).unwrap();
    assert_eq!(old_count, 0);
    assert!(b.cloud_usage_ledger().unwrap().records.is_empty(), "不得把 A 的账本作为 B 的本机数据再发布");
}

/// 用量统计是「每台设备只写自己那一个对象」：本机变了就重写自己的，
/// 别人的必须原样保留。
#[test]
fn own_usage_object_is_refreshed_and_peers_are_kept() {
    let server = fake_dav::Server::start();
    let a = paired(&server.url);
    let b = paired(&server.url);
    run_sync(&a).expect("A 首轮");
    run_sync(&b).expect("B 首轮");
    let key_a = format!("usage-agg:{}", device_id(&a).replace(':', "-"));
    let key_b = format!("usage-agg:{}", device_id(&b).replace(':', "-"));

    let before = remote_envelope(&server);
    let before_a = object(&before, &key_a).expect("应有 A 的用量对象").payload.clone();
    let before_b = object(&before, &key_b).expect("应有 B 的用量对象").payload.clone();

    {
        let conn = a.conn.lock().expect("锁");
        conn.execute(
            "INSERT INTO usage_records
               (record_id, source, session_id, occurred_at, model, record_kind,
                input_tokens, output_tokens, cached_tokens, origin)
             VALUES ('r1', 'claude', 's1', '2026-10-08T10:00:00Z', 'm', 'estimated', 100, 20, 0, 'hooks')",
            [],
        )
        .expect("写入一条用量明细");
    }
    let report = run_sync(&a).expect("A 第二轮");
    assert!(report.errors.is_empty(), "A 不该有错误：{:?}", report.errors);

    let after = remote_envelope(&server);
    assert_ne!(
        object(&after, &key_a).expect("A 的用量对象应保留").payload,
        before_a,
        "本机用量变了就该重写自己那个对象"
    );
    assert_eq!(
        object(&after, &key_b).map(|obj| obj.payload.clone()),
        Some(before_b),
        "不该动别人的用量对象"
    );
}

// ---------- 回归用例：这三处都是「修复前会静默出错」的地方，别删 ----------

/// 本机改一条已同步过的自定义记忆：改动必须推上去，不能被判成冲突。
/// 信封模式每轮返回全量对象，apply 阶段若不先问「远端有没有变」，
/// 就会把「远端 == 水位」误认成远端变更，用户于是永远处理不完一个假冲突。
#[test]
fn local_edit_of_synced_memory_is_pushed() {
    let server = fake_dav::Server::start();
    let a = paired(&server.url);
    add_l1(&a, "alpha", "第一版");
    run_sync(&a).expect("首轮推送");

    add_l1(&a, "alpha", "第二版：本机改过的");
    let report = run_sync(&a).expect("第二轮同步");
    assert!(report.errors.is_empty(), "不该有错误：{:?}", report.errors);
    assert_eq!(report.conflicts, 0, "本机自己的修改不该被判成冲突");
    assert!(
        plain_of(object(&remote_envelope(&server), "l1-user:alpha").expect("应有 alpha"))
            .contains("第二版"),
        "远端应收到本机修改"
    );
    assert_eq!(
        l1_of(&a, "alpha").as_deref(),
        Some("第二版：本机改过的"),
        "本机修改不该被远端旧版本覆盖"
    );
}

/// 缺陷 #2：本机删掉一条已同步过的自定义记忆，下一轮应该落墓碑，
/// 别设备据此删除，且本机不能被拉回来复活。
#[test]
fn local_delete_propagates_as_tombstone() {
    let server = fake_dav::Server::start();
    let a = paired(&server.url);
    let b = paired(&server.url);
    add_l1(&a, "alpha", "待删除的记忆");
    run_sync(&a).expect("A 推送");
    run_sync(&b).expect("B 拉取");
    assert_eq!(l1_of(&b, "alpha").as_deref(), Some("待删除的记忆"));

    {
        let conn = a.conn.lock().expect("锁");
        conn.execute("DELETE FROM local_memory_items WHERE id = 'alpha'", [])
            .expect("本地删除");
    }
    let report = run_sync(&a).expect("A 删除同步");
    assert!(report.errors.is_empty(), "不该有错误：{:?}", report.errors);
    let envelope = remote_envelope(&server);
    assert!(
        object(&envelope, "l1-user:alpha").is_none(),
        "对象应从信封里移除"
    );
    assert!(
        envelope
            .tombstones
            .iter()
            .any(|tomb| tomb.key == "l1-user:alpha"),
        "应留下墓碑"
    );
    assert!(
        l1_of(&a, "alpha").is_none(),
        "删掉的记忆不该又被拉回来复活"
    );

    let report = run_sync(&b).expect("B 拉取墓碑");
    assert!(report.errors.is_empty(), "B 不该有错误：{:?}", report.errors);
    assert!(l1_of(&b, "alpha").is_none(), "B 也应删掉这条记忆");
}

/// 缺陷 #3：`build_envelope` 在 `put` 还没被确认时就把本地水位写成 clean、
/// 顺手写掉快照；写失败的下一轮拿这份水位当证据，判定「本地没改过」，
/// 于是用云端旧版本把用户刚发布的内容覆盖掉，而且报告里一个错误都没有。
#[test]
fn failed_write_does_not_roll_back_local_layer() {
    let server = fake_dav::Server::start();
    let a = paired(&server.url);
    a.save_memory_layer_document("l3", "第一版长期记忆", "published", "l1", &[], None, None)
        .expect("发布第一版");
    run_sync(&a).expect("首轮");

    server.fail_puts();
    a.save_memory_layer_document("l3", "第二版长期记忆", "published", "l1", &[], None, None)
        .expect("发布第二版");
    let failing = run_sync(&a).expect("写失败的一轮");
    assert_eq!(
        failing.errors.len(),
        1,
        "应记录一次写入失败：{:?}",
        failing.errors
    );

    server.allow_puts();
    let recovered = run_sync(&a).expect("网络恢复后的一轮");
    assert!(recovered.errors.is_empty(), "不该有错误：{:?}", recovered.errors);
    assert_eq!(
        a.active_memory_layer_document("l3")
            .expect("读 L3")
            .map(|doc| doc.content),
        Some("第二版长期记忆".to_string()),
        "网络恢复后本机不该被云端旧版本回滚"
    );
    let content = plain_of(object(&remote_envelope(&server), "l3:published").expect("应有 L3"));
    assert!(content.contains("第二版"), "网络恢复后应把第二版补推上去：{content}");
}

/// 抢写重试会把同一批对象重算一遍，报告里的计数必须只算一次。
#[test]
fn retry_does_not_double_count_the_report() {
    let server = fake_dav::Server::start();
    let a = paired(&server.url);
    add_l1(&a, "alpha", "先同步好的内容");
    run_sync(&a).expect("首轮");

    server.fail_next_put(412);
    add_l1(&a, "beta", "重试后才落上去");
    let report = run_sync(&a).expect("第二轮");
    assert!(report.errors.is_empty(), "抢写应被重试消化：{:?}", report.errors);
    assert_eq!(report.pushed, 1, "重试不该让推送计数翻倍");
    assert_eq!(
        report.conflicts, 0,
        "重试不该产生第二个冲突计数"
    );
    assert!(
        object(&remote_envelope(&server), "l1-user:beta").is_some(),
        "重试后 beta 应落上去"
    );
}

/// 对本机删除 + 远端修改的冲突选「保留本地（删除）」：删除必须真的生效，
/// 墓碑要写出去，而且下一轮不能把同一条冲突再记一遍。
#[test]
fn resolved_local_delete_propagates_as_tombstone() {
    let server = fake_dav::Server::start();
    let a = paired(&server.url);
    let b = paired(&server.url);
    add_l1(&a, "alpha", "第一版");
    run_sync(&a).expect("A 推送");
    run_sync(&b).expect("B 拉取");
    // A 改成第二版，远端领先 B 的水位。
    add_l1(&a, "alpha", "第二版");
    run_sync(&a).expect("A 改后推送");
    b.conn
        .lock()
        .expect("锁")
        .execute("DELETE FROM local_memory_items WHERE id = 'alpha'", [])
        .expect("本机删除");

    let report = run_sync(&b).expect("B 同步");
    assert_eq!(report.conflicts, 1, "删除撞上远端修改应记一条冲突");
    assert!(l1_of(&b, "alpha").is_none(), "记忆不能被拉回来复活");
    let conflict = b
        .cloud_sync_conflict_get("l1-user:alpha")
        .expect("读冲突")
        .expect("应有冲突记录");
    assert!(conflict.local_content.is_none(), "本地一侧应记为「已删除」");
    assert!(conflict.remote_content.is_some(), "远端一侧应带着新版本");

    // 用户选「保留本地」：这条命令是 tauri::command，测试里没法注入 State，
    // 这里按 cloud_vault_resolve_conflict 同一分支的原语复刻一遍。
    b.delete_synced_l1_memory("alpha").expect("删本地");
    b.cloud_sync_meta_set("l1-user:alpha", conflict.remote_revision, None, "dirty")
        .expect("置 dirty");
    b.cloud_sync_conflict_delete("l1-user:alpha")
        .expect("清掉冲突");

    let report = run_sync(&b).expect("裁决后第一轮");
    assert!(report.errors.is_empty(), "不该有错误：{:?}", report.errors);
    assert_eq!(report.conflicts, 0, "裁决过的事不该每轮再吵一遍");
    let envelope = remote_envelope(&server);
    assert!(
        object(&envelope, "l1-user:alpha").is_none(),
        "对象应从信封里移除"
    );
    assert!(
        envelope
            .tombstones
            .iter()
            .any(|tomb| tomb.key == "l1-user:alpha"),
        "应留下墓碑"
    );
    assert!(l1_of(&b, "alpha").is_none(), "本机不该再出现这条记忆");
    let report = run_sync(&b).expect("裁决后第二轮");
    assert_eq!(report.conflicts, 0, "第二轮也不该再冒出冲突");
    assert!(
        b.cloud_sync_conflicts().expect("读冲突").is_empty(),
        "冲突列表应已清空"
    );

    // 另一台设备据此删掉。
    let report = run_sync(&a).expect("A 拉取墓碑");
    assert!(report.errors.is_empty(), "A 不该有错误：{:?}", report.errors);
    assert!(l1_of(&a, "alpha").is_none(), "A 也应删掉这条记忆");
}

/// 对本机修改 + 远端修改的冲突选「保留本地」：本地版本要推上去，
/// 既不能被远端覆盖，也不能把同一条冲突再记一遍。
#[test]
fn resolved_local_edit_is_pushed() {
    let server = fake_dav::Server::start();
    let a = paired(&server.url);
    let b = paired(&server.url);
    add_l1(&a, "alpha", "第一版");
    run_sync(&a).expect("A 推送");
    run_sync(&b).expect("B 拉取");

    // 两边都改同一个记忆 → B 上记录一条冲突。
    add_l1(&a, "alpha", "远端第二版");
    run_sync(&a).expect("A 改后推送");
    add_l1(&b, "alpha", "本地第二版");
    let report = run_sync(&b).expect("B 同步");
    assert_eq!(report.conflicts, 1, "两侧都改应记一条冲突");

    // 用户在 B 上选「保留本地」。
    let conflict = b
        .cloud_sync_conflict_get("l1-user:alpha")
        .expect("读冲突")
        .expect("应有冲突记录");
    let chosen = conflict.local_content.clone().expect("本地版本应在");
    let local_hash = sha256_hex(chosen.as_bytes());
    b.upsert_synced_l1_memory("alpha", "本地第二版", "fact", &chrono::Utc::now().to_rfc3339())
        .expect("按裁决写回本地");
    b.cloud_sync_meta_set("l1-user:alpha", conflict.remote_revision, Some(&local_hash), "dirty")
        .expect("置 dirty");
    b.cloud_sync_conflict_delete("l1-user:alpha")
        .expect("清掉冲突");

    let report = run_sync(&b).expect("裁决后同步");
    assert!(report.errors.is_empty(), "不该有错误：{:?}", report.errors);
    assert_eq!(report.conflicts, 0, "裁决过的事不该再判一次冲突");
    assert!(
        report.pushed >= 1,
        "裁决为本地版就该把它推上去，实际 pushed={}",
        report.pushed
    );
    assert_eq!(
        l1_of(&b, "alpha").as_deref(),
        Some("本地第二版"),
        "本地裁决的版本不能被远端覆盖"
    );
    let remote = plain_of(
        object(&remote_envelope(&server), "l1-user:alpha").expect("应有 alpha"),
    );
    assert!(remote.contains("本地第二版"), "远端应收到裁决后的版本：{remote}");
}

/// 轻量内存版 Vault REST 假服务：用于验证 `RemoteKind::Server` 模式下
/// `server_sync.rs` 同步全量记忆对象、墓碑与云端写回 `l1-user:*` 的闭环。
mod fake_vault {
    use std::collections::BTreeMap;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{Arc, Mutex};

    #[derive(Clone)]
    pub struct Stored {
        pub key: String,
        pub revision: i64,
        pub content_hash: String,
        pub payload: String,
        pub updated_at: String,
        pub device_id: String,
    }

    #[derive(Clone)]
    pub struct Tomb {
        pub key: String,
        pub revision: i64,
        pub deleted_at: String,
    }

    pub struct State {
        pub rev: i64,
        pub objects: BTreeMap<String, Stored>,
        pub tombstones: BTreeMap<String, Tomb>,
        pub expected_pat: Option<String>,
        pub cloud_mcp_enabled: bool,
        pub domains_status: u16,
        pub mcp_route_enabled: bool,
        pub mcp_decrypt_error: bool,
        pub semantic_search_enabled: bool,
        pub oauth_enabled: bool,
        pub mcp_request_count: usize,
        pub last_mcp_methods: Vec<String>,
        pub health_override: Option<String>,
        pub objects_override: Option<String>,
        pub mcp_override: Option<String>,
        pub reject_batch_invalid_request: bool,
    }

    impl Default for State {
        fn default() -> Self {
            Self {
                rev: 0,
                objects: BTreeMap::new(),
                tombstones: BTreeMap::new(),
                expected_pat: None,
                cloud_mcp_enabled: true,
                domains_status: 200,
                mcp_route_enabled: true,
                mcp_decrypt_error: false,
                semantic_search_enabled: false,
                oauth_enabled: false,
                mcp_request_count: 0,
                last_mcp_methods: Vec::new(),
                health_override: None,
                objects_override: None,
                mcp_override: None,
                reject_batch_invalid_request: false,
            }
        }
    }

    pub struct Server {
        pub url: String,
        pub state: Arc<Mutex<State>>,
    }

    impl Server {
        pub fn start() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake vault");
            let addr = listener.local_addr().unwrap();
            let state = Arc::new(Mutex::new(State::default()));
            let cloned = Arc::clone(&state);
            std::thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    let s = Arc::clone(&cloned);
                    std::thread::spawn(move || handle(stream, s));
                }
            });
            Self {
                url: format!("http://{addr}"),
                state,
            }
        }
    }

    fn read_req(stream: &mut TcpStream) -> Option<(String, String, Vec<(String, String)>, Vec<u8>)> {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        let header_end = loop {
            let n = stream.read(&mut chunk).ok()?;
            if n == 0 {
                return None;
            }
            buf.extend_from_slice(&chunk[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };
        let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
        let mut lines = head.split("\r\n");
        let first = lines.next()?;
        let mut parts = first.split_whitespace();
        let method = parts.next()?.to_string();
        let path = parts.next()?.to_string();
        let mut headers = Vec::new();
        let mut content_len = 0usize;
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                let kl = k.trim().to_ascii_lowercase();
                let vt = v.trim().to_string();
                if kl == "content-length" {
                    content_len = vt.parse().unwrap_or(0);
                }
                headers.push((kl, vt));
            }
        }
        let mut body = buf[header_end..].to_vec();
        while body.len() < content_len {
            let n = stream.read(&mut chunk).ok()?;
            if n == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..n]);
        }
        body.truncate(content_len);
        Some((method, path, headers, body))
    }

    fn respond(stream: &mut TcpStream, status: &str, body: &str) {
        let resp = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(resp.as_bytes());
    }

    fn handle(mut stream: TcpStream, state: Arc<Mutex<State>>) {
        let Some((method, target, headers, body)) = read_req(&mut stream) else {
            return;
        };
        let (path, query) = target.split_once('?').unwrap_or((target.as_str(), ""));
        let header = |name: &str| {
            headers
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.as_str())
        };
        if method == "GET" && path == "/health" {
            let (enabled, semantic_on, oauth_on, health_override) = {
                let st = state.lock().unwrap();
                (
                    st.cloud_mcp_enabled,
                    st.semantic_search_enabled,
                    st.oauth_enabled,
                    st.health_override.clone(),
                )
            };
            if let Some(raw) = health_override {
                respond(&mut stream, "200 OK", &raw);
                return;
            }
            let payload = serde_json::json!({
                "status": "ok",
                "service": "agent-manager-vault",
                "version": "0.1.0",
                "cloud_mcp_enabled": enabled,
                "semantic_search_enabled": semantic_on,
                "oauth_enabled": oauth_on,
            });
            respond(&mut stream, "200 OK", &payload.to_string());
            return;
        }
        {
            let expected = state.lock().unwrap().expected_pat.clone();
            if let Some(expected_pat) = expected {
                let auth = header("authorization").unwrap_or("");
                if auth != format!("Bearer {expected_pat}") {
                    respond(&mut stream, "401 Unauthorized", "invalid token");
                    return;
                }
            }
        }
        if method == "POST" && path == "/mcp" {
            let (route_enabled, mcp_enabled, decrypt_error, mcp_override, reject_batch) = {
                let mut st = state.lock().unwrap();
                st.mcp_request_count += 1;
                (
                    st.mcp_route_enabled,
                    st.cloud_mcp_enabled,
                    st.mcp_decrypt_error,
                    st.mcp_override.clone(),
                    st.reject_batch_invalid_request,
                )
            };
            if !route_enabled {
                respond(&mut stream, "404 Not Found", "not found");
                return;
            }
            if let Some(raw) = mcp_override {
                respond(&mut stream, "200 OK", &raw);
                return;
            }
            let parsed: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
            let handle_one = |item: &serde_json::Value| -> (serde_json::Value, Option<&'static str>) {
                let id = item.get("id").cloned().unwrap_or(serde_json::Value::Null);
                let rpc_method = item.get("method").and_then(|v| v.as_str()).unwrap_or("");
                if !mcp_enabled {
                    return (
                        serde_json::json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": { "code": -32001, "message": "cloud decryption key unavailable" }
                        }),
                        None,
                    );
                }
                match rpc_method {
                    "ping" => {
                        if decrypt_error {
                            (
                                serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "error": { "code": -32002, "message": "decrypt failed" }
                                }),
                                None,
                            )
                        } else {
                            (
                                serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "result": {}
                                }),
                                None,
                            )
                        }
                    }
                    "initialize" => {
                        if decrypt_error {
                            (
                                serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "error": { "code": -32002, "message": "decrypt failed" }
                                }),
                                None,
                            )
                        } else {
                            (
                                serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "result": {
                                        "protocolVersion": "2025-03-26",
                                        "capabilities": { "tools": { "listChanged": false } },
                                        "serverInfo": { "name": "hivedock-memory-cloud", "version": "0.1.0" },
                                        "instructions": ""
                                    }
                                }),
                                Some("test-session-1"),
                            )
                        }
                    }
                    "tools/list" => (
                        serde_json::json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "tools": [
                                    { "name": "get_session_context" },
                                    { "name": "get_user_profile" },
                                    { "name": "list_memory_domains" },
                                    { "name": "recall_memory" },
                                    { "name": "save_user_memory" }
                                ]
                            }
                        }),
                        None,
                    ),
                    _ => (
                        serde_json::json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": { "code": -32601, "message": "method not found" }
                        }),
                        None,
                    ),
                }
            };
            if let Some(items) = parsed.as_array() {
                if reject_batch {
                    let err = serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": null,
                        "error": { "code": -32600, "message": "Invalid Request" }
                    });
                    respond(&mut stream, "200 OK", &err.to_string());
                    return;
                }
                let methods: Vec<String> = items
                    .iter()
                    .filter_map(|v| v.get("method").and_then(|m| m.as_str()).map(str::to_string))
                    .collect();
                state.lock().unwrap().last_mcp_methods = methods;
                let mut responses = Vec::with_capacity(items.len());
                let mut sid: Option<&'static str> = None;
                for item in items {
                    let (r, s) = handle_one(item);
                    if s.is_some() {
                        sid = s;
                    }
                    responses.push(r);
                }
                let body_str = serde_json::Value::Array(responses).to_string();
                let extra = sid
                    .map(|s| format!("Mcp-Session-Id: {s}\r\n"))
                    .unwrap_or_default();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body_str}",
                    body_str.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                return;
            }
            let single_method = parsed
                .get("method")
                .and_then(|m| m.as_str())
                .map(str::to_string)
                .into_iter()
                .collect();
            state.lock().unwrap().last_mcp_methods = single_method;
            let (ok, sid) = handle_one(&parsed);
            let body_str = ok.to_string();
            let extra = sid
                .map(|s| format!("Mcp-Session-Id: {s}\r\n"))
                .unwrap_or_default();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body_str}",
                body_str.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            return;
        }
        if method == "GET" && path == "/memory/domains" {
            let code = state.lock().unwrap().domains_status;
            let status = match code {
                200 => "200 OK",
                401 => "401 Unauthorized",
                403 => "403 Forbidden",
                503 => "503 Service Unavailable",
                _ => "500 Internal Server Error",
            };
            let body = if code == 200 {
                r#"{"domains":[],"revision":0}"#
            } else {
                r#"{"error":"probe error"}"#
            };
            respond(&mut stream, status, body);
            return;
        }
        if method == "GET" && path == "/objects" {
            if let Some(raw) = state.lock().unwrap().objects_override.clone() {
                respond(&mut stream, "200 OK", &raw);
                return;
            }
            let since: i64 = query
                .split('&')
                .find_map(|p| p.strip_prefix("since_rev="))
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            let st = state.lock().unwrap();
            let objects: Vec<_> = st
                .objects
                .values()
                .filter(|o| o.revision > since)
                .map(|o| {
                    serde_json::json!({
                        "key": o.key,
                        "revision": o.revision,
                        "content_hash": o.content_hash,
                        "payload": o.payload,
                        "updated_at": o.updated_at,
                        "device_id": o.device_id,
                    })
                })
                .collect();
            let tombstones: Vec<_> = st
                .tombstones
                .values()
                .filter(|t| t.revision > since)
                .map(|t| {
                    serde_json::json!({
                        "key": t.key,
                        "revision": t.revision,
                        "deleted_at": t.deleted_at,
                    })
                })
                .collect();
            let payload = serde_json::json!({
                "objects": objects,
                "tombstones": tombstones,
                "revision": st.rev,
            });
            respond(&mut stream, "200 OK", &payload.to_string());
            return;
        }
        if method == "POST" && path == "/tombstones" {
            let parsed: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
            let mut st = state.lock().unwrap();
            let mut inserted = 0;
            if let Some(keys) = parsed.get("keys").and_then(|v| v.as_array()) {
                for key in keys.iter().filter_map(|v| v.as_str()) {
                    if !st.tombstones.contains_key(key) {
                        st.rev += 1;
                        let rev = st.rev;
                        st.objects.remove(key);
                        st.tombstones.insert(
                            key.to_string(),
                            Tomb {
                                key: key.to_string(),
                                revision: rev,
                                deleted_at: chrono::Utc::now().to_rfc3339(),
                            },
                        );
                        inserted += 1;
                    }
                }
            }
            respond(
                &mut stream,
                "200 OK",
                &serde_json::json!({ "revision": st.rev, "inserted": inserted }).to_string(),
            );
            return;
        }
        if let Some(key) = path.strip_prefix("/objects/") {
            match method.as_str() {
                "GET" => {
                    let st = state.lock().unwrap();
                    if let Some(o) = st.objects.get(key) {
                        let json = serde_json::json!({
                            "key": o.key,
                            "revision": o.revision,
                            "content_hash": o.content_hash,
                            "payload": o.payload,
                            "updated_at": o.updated_at,
                            "device_id": o.device_id,
                        });
                        respond(&mut stream, "200 OK", &json.to_string());
                    } else {
                        respond(&mut stream, "404 Not Found", "not found");
                    }
                }
                "PUT" => {
                    let base: i64 = header("if-match").and_then(|v| v.parse().ok()).unwrap_or(-1);
                    let parsed: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
                    let mut st = state.lock().unwrap();
                    let current = st.objects.get(key).map(|o| o.revision).unwrap_or(0);
                    if current != base {
                        respond(
                            &mut stream,
                            "409 Conflict",
                            &serde_json::json!({ "current_revision": current }).to_string(),
                        );
                        return;
                    }
                    st.rev += 1;
                    let new_rev = st.rev;
                    st.tombstones.remove(key);
                    st.objects.insert(
                        key.to_string(),
                        Stored {
                            key: key.to_string(),
                            revision: new_rev,
                            content_hash: parsed["content_hash"].as_str().unwrap_or("").into(),
                            payload: parsed["payload"].as_str().unwrap_or("").into(),
                            updated_at: parsed["updated_at"].as_str().unwrap_or("").into(),
                            device_id: parsed["device_id"].as_str().unwrap_or("").into(),
                        },
                    );
                    respond(
                        &mut stream,
                        "200 OK",
                        &serde_json::json!({ "revision": new_rev }).to_string(),
                    );
                }
                "DELETE" => {
                    let mut st = state.lock().unwrap();
                    if st.objects.remove(key).is_some() {
                        st.rev += 1;
                        let rev = st.rev;
                        st.tombstones.insert(
                            key.to_string(),
                            Tomb {
                                key: key.to_string(),
                                revision: rev,
                                deleted_at: chrono::Utc::now().to_rfc3339(),
                            },
                        );
                        respond(&mut stream, "204 No Content", "");
                    } else {
                        respond(&mut stream, "404 Not Found", "not found");
                    }
                }
                _ => respond(&mut stream, "405 Method Not Allowed", ""),
            }
            return;
        }
        respond(&mut stream, "404 Not Found", "unknown");
    }
}

fn paired_server(url: &str) -> TelemetryStore {
    let store = TelemetryStore::in_memory();
    store.app_setting_set(SETTING_KIND, &"server").unwrap();
    store.app_setting_set(SETTING_URL, &url).unwrap();
    store.app_setting_set(SETTING_CRED_KIND, &"server").unwrap();
    store.app_setting_set(SETTING_ENABLED, &true).unwrap();
    for (setting, plain) in [(SETTING_PAT, "test-pat"), (SETTING_PASSWORD, SYNC_PASSWORD)] {
        let sealed = crate::llm::encrypt_api_key(plain).expect("加密凭据");
        store.app_setting_set(setting, &sealed).unwrap();
    }
    store
}

#[test]
fn server_sync_pushes_full_memory_objects_tombstones_and_pulls_cloud_l1() {
    let server = fake_vault::Server::start();
    let a = paired_server(&server.url);
    let b = paired_server(&server.url);

    // Seed Device A with L3, custom L1, extracted L1, custom domain, and a tombstone.
    a.save_memory_layer_document("l3", "Profile L3", "published", "l1", &[], None, None)
        .unwrap();
    add_l1(&a, "local-user-l3:manual-1", "手动长期约束");
    add_extracted(&a, "auto-1", "自动提取记忆 A", "short_term");
    add_extracted(&a, "auto-deleted", "待删除记忆", "session");
    a.delete_local_l1_memory("auto-deleted").unwrap();
    a.save_memory_domain(None, "阿尔法", "desc", &[], true).unwrap();

    let r1 = run_sync(&a).expect("A 推送");
    assert!(r1.errors.is_empty(), "{:?}", r1.errors);
    {
        let st = server.state.lock().unwrap();
        assert!(st.objects.contains_key("l3:published"));
        assert!(st.objects.contains_key("l1-user:local-user-l3:manual-1"));
        assert!(st.objects.contains_key(&agg_key_of(&a)));
        assert!(st.objects.contains_key(DOMAIN_CATALOG_KEY));
        assert!(st.tombstones.contains_key("l1-auto:auto-deleted"));
    }

    // Device B pulls everything cleanly, and an idle second round pushes nothing.
    let rb = run_sync(&b).expect("B 拉取");
    assert!(rb.errors.is_empty(), "{:?}", rb.errors);
    assert_eq!(l1_of(&b, "local-user-l3:manual-1").as_deref(), Some("手动长期约束"));
    let inv = extracted_inventory(&b);
    assert!(inv.iter().any(|(id, mem, origin)| id == "auto-1" && mem == "自动提取记忆 A" && origin.is_some()), "B 应镜像 auto-1：{inv:?}");
    assert!(!inv.iter().any(|(id, _, _)| id == "auto-deleted"), "已删除的记忆不应镜像");
    assert!(b.memory_domains().unwrap().iter().any(|d| d.name == "阿尔法"));

    let idle = run_sync(&a).expect("A 空闲轮");
    assert!(idle.errors.is_empty(), "{:?}", idle.errors);
    assert_eq!(idle.pushed, 0, "无变化时不应重复推送");

    // Simulate cloud `save_user_memory` writing a new encrypted `l1-user:*` directly into vault.
    let cloud_id = "local-user-l3:cloud-created-01";
    let cloud_payload = serde_json::json!({
        "content": "来自手机云端的记忆",
        "memory_type": "preference_candidate",
        "updated_at": "2026-12-24T12:00:00Z",
        "event_time": "2026-12-24T11:30:00Z",
        "created_at": "2026-12-24T11:30:00Z"
    })
    .to_string();
    let hash = sha256_hex(cloud_payload.as_bytes());
    let sealed = b64_encode(&vault_encrypt(&vault_key(SYNC_PASSWORD), cloud_payload.as_bytes()).unwrap());
    {
        let mut st = server.state.lock().unwrap();
        st.rev += 1;
        let rev = st.rev;
        st.objects.insert(
            format!("l1-user:{cloud_id}"),
            fake_vault::Stored {
                key: format!("l1-user:{cloud_id}"),
                revision: rev,
                content_hash: hash,
                payload: sealed,
                updated_at: "2026-12-24T12:00:00Z".into(),
                device_id: "cloud-mcp".into(),
            },
        );
    }

    let pull_cloud = run_sync(&a).expect("A 拉取云端写回");
    assert!(pull_cloud.errors.is_empty(), "{:?}", pull_cloud.errors);
    let saved = a.find_user_defined_l1(cloud_id).unwrap().expect("应落库云端记忆");
    assert_eq!(saved.memory, "来自手机云端的记忆");
    assert_eq!(saved.event_time.as_deref(), Some("2026-12-24T11:30:00Z"));
}

#[test]
fn cloud_mcp_empty_domain_timestamps_land_in_envelope_and_server_sync_and_unblock_push() {
    let broken_id = "local-user-l3:7ee62cc8f296d6894fc6bdee";
    let broken_payload = serde_json::json!({
        "content": "云端 MCP 写入的带空时间戳领域标签记忆",
        "memory_type": "constraint",
        "updated_at": "2026-12-29T04:00:00Z",
        "event_time": "2026-12-29T04:00:00Z",
        "created_at": "2026-12-29T04:00:00Z",
        "pinned": true,
        "source": "mcp:cloud",
        "domains": [{
            "domain": {
                "id": "work",
                "name": "工作",
                "kind": "builtin",
                "description": "",
                "aliases": [],
                "enabled": true,
                "created_at": "",
                "updated_at": ""
            },
            "weight": 1.0,
            "source": "manual"
        }]
    })
    .to_string();
    let hash = sha256_hex(broken_payload.as_bytes());
    let sealed = b64_encode(&vault_encrypt(&vault_key(SYNC_PASSWORD), broken_payload.as_bytes()).unwrap());

    // 1. Envelope sync (WebDAV / OpenList Baidu Netdisk): lands cleanly and unblocks local pushes.
    let dav = fake_dav::Server::start();
    let initial_envelope = VaultEnvelope {
        format: ENVELOPE_FORMAT,
        revision: 1,
        objects: vec![RemoteObject {
            key: format!("l1-user:{broken_id}"),
            revision: 1,
            content_hash: hash.clone(),
            payload: sealed.clone(),
            updated_at: "2026-12-29T04:00:00Z".into(),
            device_id: "cloud-mcp".into(),
        }],
        tombstones: Vec::new(),
    };
    let encoded = encode_envelope(&vault_key(SYNC_PASSWORD), &initial_envelope).unwrap();
    open_remote(&dav.url).put(&encoded, None).expect("写入初始信封");

    let env_store = paired(&dav.url);
    let original_work = env_store
        .memory_domains()
        .unwrap()
        .into_iter()
        .find(|d| d.id == "work")
        .unwrap();
    add_l1(&env_store, "local-user-l3:local-after-unblock", "本地待推送记忆");

    let env_report = run_sync(&env_store).expect("信封同步应成功");
    assert!(env_report.errors.is_empty(), "{:?}", env_report.errors);
    assert!(env_report.pushed > 0, "错误解除后本机修改应正常推送");
    assert_eq!(l1_of(&env_store, broken_id).as_deref(), Some("云端 MCP 写入的带空时间戳领域标签记忆"));
    assert_eq!(env_store.cloud_l1_domains(broken_id).unwrap()[0].domain.id, "work");
    let after_work = env_store
        .memory_domains()
        .unwrap()
        .into_iter()
        .find(|d| d.id == "work")
        .unwrap();
    assert_eq!(after_work.description, original_work.description);
    assert!(object(&remote_envelope(&dav), "l1-user:local-user-l3:local-after-unblock").is_some());

    let idle = run_sync(&env_store).expect("空闲轮");
    assert!(idle.errors.is_empty(), "{:?}", idle.errors);
    assert_eq!(idle.pushed, 0, "收敛后不应重复推送");

    // 2. Self-hosted server sync: same payload also lands cleanly.
    let server = fake_vault::Server::start();
    {
        let mut st = server.state.lock().unwrap();
        st.rev += 1;
        let rev = st.rev;
        st.objects.insert(
            format!("l1-user:{broken_id}"),
            fake_vault::Stored {
                key: format!("l1-user:{broken_id}"),
                revision: rev,
                content_hash: hash,
                payload: sealed,
                updated_at: "2026-12-29T04:00:00Z".into(),
                device_id: "cloud-mcp".into(),
            },
        );
    }
    let srv_store = paired_server(&server.url);
    let srv_report = run_sync(&srv_store).expect("服务端同步应成功");
    assert!(srv_report.errors.is_empty(), "{:?}", srv_report.errors);
    assert_eq!(l1_of(&srv_store, broken_id).as_deref(), Some("云端 MCP 写入的带空时间戳领域标签记忆"));
    assert_eq!(srv_store.cloud_l1_domains(broken_id).unwrap()[0].domain.id, "work");
}

#[tokio::test]
async fn cloud_vault_probe_reports_online_degraded_auth_error_and_offline() {
    // 1. unconfigured
    let empty = TelemetryStore::in_memory();
    let res = probe_cloud_vault(empty, CloudProbeOverrides::default()).await.unwrap();
    assert_eq!(res.state, "unconfigured");
    assert_eq!(res.mcp.state, "unconfigured");
    assert!(res.steps.is_empty());

    // 2. disabled
    let server = fake_vault::Server::start();
    {
        let mut st = server.state.lock().unwrap();
        st.expected_pat = Some("test-pat".into());
        st.cloud_mcp_enabled = true;
        st.domains_status = 200;
        st.mcp_route_enabled = true;
        st.mcp_decrypt_error = false;
        st.semantic_search_enabled = true;
        st.oauth_enabled = true;
    }
    let disabled = paired_server(&server.url);
    disabled.app_setting_set(SETTING_ENABLED, &false).unwrap();
    let res = probe_cloud_vault(disabled, CloudProbeOverrides::default()).await.unwrap();
    assert_eq!(res.state, "disabled");
    assert_eq!(res.mcp.state, "disabled");
    assert!(res.steps.is_empty());

    // 3. online (Vault sync online + real POST /mcp initialize & tools/list)
    let store = paired_server(&format!("{}/", server.url));
    let res = probe_cloud_vault(store.clone(), CloudProbeOverrides::default()).await.unwrap();
    assert_eq!(res.state, "online", "{res:?}");
    assert_eq!(res.server_version.as_deref(), Some("0.1.0"));
    assert_eq!(res.cloud_mcp_enabled, Some(true));
    assert_eq!(res.cloud_mcp_decrypt_ok, Some(true));
    assert!(res.latency_ms.is_some());
    assert_eq!(res.base_url.as_deref(), Some(server.url.as_str()));
    assert_eq!(res.mcp.state, "online", "{:?}", res.mcp);
    assert_eq!(res.mcp.endpoint.as_deref(), Some(format!("{}/mcp", server.url).as_str()));
    assert_eq!(res.mcp.server_name.as_deref(), Some("hivedock-memory-cloud"));
    assert_eq!(res.mcp.server_version.as_deref(), Some("0.1.0"));
    assert_eq!(res.mcp.protocol_version.as_deref(), Some("2025-03-26"));
    assert_eq!(res.mcp.tools.len(), 5);
    assert!(res.mcp.latency_ms.is_some());
    assert_eq!(res.mcp.semantic_search_enabled, Some(true));
    assert_eq!(res.mcp.oauth_enabled, Some(true));
    assert_eq!(res.steps.len(), 3);
    assert!(res.steps.iter().all(|s| s.status == CloudProbeStepStatus::Ok));

    // 4. zero-knowledge (Vault stays online; MCP reports zero_knowledge via -32001)
    server.state.lock().unwrap().cloud_mcp_enabled = false;
    let res = probe_cloud_vault(store.clone(), CloudProbeOverrides::default()).await.unwrap();
    assert_eq!(res.state, "online", "{res:?}");
    assert_eq!(res.mcp.state, "zero_knowledge", "{:?}", res.mcp);
    assert_eq!(res.cloud_mcp_enabled, Some(false));
    assert_eq!(res.cloud_mcp_decrypt_ok, None);
    assert_eq!(res.steps[2].id, "mcp");
    assert_eq!(res.steps[2].status, CloudProbeStepStatus::Warn);

    // 5. wrong sync password (-32002 on /mcp initialize): Vault online, MCP auth_error
    {
        let mut st = server.state.lock().unwrap();
        st.cloud_mcp_enabled = true;
        st.mcp_decrypt_error = true;
    }
    let res = probe_cloud_vault(store.clone(), CloudProbeOverrides::default()).await.unwrap();
    assert_eq!(res.state, "online", "{res:?}");
    assert_eq!(res.mcp.state, "auth_error", "{:?}", res.mcp);
    assert_eq!(res.cloud_mcp_decrypt_ok, Some(false));
    assert_eq!(res.steps[2].status, CloudProbeStepStatus::Error);

    // 6. missing /mcp route (404): Vault online, MCP unsupported
    {
        let mut st = server.state.lock().unwrap();
        st.mcp_decrypt_error = false;
        st.mcp_route_enabled = false;
    }
    let res = probe_cloud_vault(store.clone(), CloudProbeOverrides::default()).await.unwrap();
    assert_eq!(res.state, "online", "{res:?}");
    assert_eq!(res.mcp.state, "unsupported", "{:?}", res.mcp);
    assert_eq!(res.steps[2].status, CloudProbeStepStatus::Warn);

    // 7. auth_error (401 invalid PAT): both Vault & MCP report auth_error
    server.state.lock().unwrap().mcp_route_enabled = true;
    let bad_pat_store = paired_server(&server.url);
    bad_pat_store
        .app_setting_set(SETTING_PAT, &crate::llm::encrypt_api_key("wrong-pat").unwrap())
        .unwrap();
    let res = probe_cloud_vault(bad_pat_store, CloudProbeOverrides::default()).await.unwrap();
    assert_eq!(res.state, "auth_error", "{res:?}");
    assert_eq!(res.mcp.state, "auth_error", "{:?}", res.mcp);
    assert_eq!(res.steps[0].status, CloudProbeStepStatus::Ok);
    assert_eq!(res.steps[1].status, CloudProbeStepStatus::Error);
    assert_eq!(res.steps[2].status, CloudProbeStepStatus::Skipped);

    // 8. offline (unreachable local port): both Vault & MCP report offline
    let dead_port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let offline_store = paired_server(&format!("http://127.0.0.1:{dead_port}"));
    let res = probe_cloud_vault(offline_store, CloudProbeOverrides::default()).await.unwrap();
    assert_eq!(res.state, "offline", "{res:?}");
    assert_eq!(res.mcp.state, "offline", "{:?}", res.mcp);
    assert_eq!(res.steps[0].status, CloudProbeStepStatus::Error);
    assert_eq!(res.steps[1].status, CloudProbeStepStatus::Skipped);
    assert_eq!(res.steps[2].status, CloudProbeStepStatus::Skipped);

    // 9. sanitize_url_host strips credentials, query, fragment, and accidental /mcp suffix
    let (host, base) = sanitize_url_host(
        RemoteKind::Server,
        "https://user:secret@vault.example.com:8443/sub/mcp/?token=abc#frag",
        "",
    );
    assert_eq!(host.as_deref(), Some("vault.example.com:8443"));
    assert_eq!(base.as_deref(), Some("https://vault.example.com:8443/sub"));
}

#[tokio::test]
async fn cloud_vault_probe_batches_mcp_supports_ping_validates_payloads_and_normalizes_url() {
    let server = fake_vault::Server::start();
    server.state.lock().unwrap().expected_pat = Some("test-pat".into());

    // 1. Batch [initialize, tools/list] completes in 1 HTTP call, and trailing /mcp normalizes cleanly.
    let store = paired_server(&format!("{}/mcp/", server.url));
    let res = probe_cloud_vault(store.clone(), CloudProbeOverrides::default()).await.unwrap();
    assert_eq!(res.state, "online", "{res:?}");
    assert_eq!(res.base_url.as_deref(), Some(server.url.as_str()));
    assert_eq!(res.mcp.state, "online", "{:?}", res.mcp);
    assert_eq!(res.mcp.tools.len(), 5);
    {
        let st = server.state.lock().unwrap();
        assert_eq!(st.mcp_request_count, 1, "full handshake should batch initialize + tools/list");
        assert_eq!(st.last_mcp_methods, vec!["initialize", "tools/list"]);
    }

    // 2. Lightweight ping succeeds in 1 small RPC and detects -32001 / -32002.
    let light = CloudProbeOverrides {
        lightweight: true,
        ..Default::default()
    };
    let res = probe_cloud_vault(store.clone(), light).await.unwrap();
    assert_eq!(res.state, "online");
    assert_eq!(res.mcp.state, "online");
    assert_eq!(server.state.lock().unwrap().last_mcp_methods, vec!["ping"]);

    server.state.lock().unwrap().cloud_mcp_enabled = false;
    let res = probe_cloud_vault(
        store.clone(),
        CloudProbeOverrides { lightweight: true, ..Default::default() },
    ).await.unwrap();
    assert_eq!(res.mcp.state, "zero_knowledge");

    {
        let mut st = server.state.lock().unwrap();
        st.cloud_mcp_enabled = true;
        st.mcp_decrypt_error = true;
    }
    let res = probe_cloud_vault(
        store.clone(),
        CloudProbeOverrides { lightweight: true, ..Default::default() },
    ).await.unwrap();
    assert_eq!(res.mcp.state, "auth_error");
    assert_eq!(res.cloud_mcp_decrypt_ok, Some(false));
    server.state.lock().unwrap().mcp_decrypt_error = false;

    // 3. Reject non-Vault 200 /health JSON.
    server.state.lock().unwrap().health_override = Some(r#"{"status":"ok","service":"other"}"#.into());
    let res = probe_cloud_vault(store.clone(), CloudProbeOverrides::default()).await.unwrap();
    assert_eq!(res.state, "offline");
    assert_eq!(res.steps[0].status, CloudProbeStepStatus::Error);
    server.state.lock().unwrap().health_override = None;

    // 4. Reject invalid 200 /objects payload.
    server.state.lock().unwrap().objects_override = Some(r#"<html>login</html>"#.into());
    let res = probe_cloud_vault(store.clone(), CloudProbeOverrides::default()).await.unwrap();
    assert_eq!(res.state, "offline");
    assert_eq!(res.steps[0].status, CloudProbeStepStatus::Ok);
    assert_eq!(res.steps[1].status, CloudProbeStepStatus::Error);
    server.state.lock().unwrap().objects_override = None;

    // 5. Reject empty {} 200 /mcp payload.
    server.state.lock().unwrap().mcp_override = Some(r#"{}"#.into());
    let res = probe_cloud_vault(store.clone(), CloudProbeOverrides::default()).await.unwrap();
    assert_eq!(res.state, "online");
    assert_eq!(res.mcp.state, "offline");
    assert_eq!(res.steps[2].status, CloudProbeStepStatus::Error);
    server.state.lock().unwrap().mcp_override = None;

    // 6. Reject invalid URL scheme.
    let bad_scheme = paired_server("ftp://vault.example.com");
    let res = probe_cloud_vault(bad_scheme, CloudProbeOverrides::default()).await.unwrap();
    assert_eq!(res.state, "offline");
    assert_eq!(res.mcp.state, "offline");
    assert!(res.error.unwrap_or_default().contains("http://"));

    // 7. Batch rejection with JSON-RPC -32600 falls back to sequential initialize + tools/list.
    server.state.lock().unwrap().reject_batch_invalid_request = true;
    let res = probe_cloud_vault(store.clone(), CloudProbeOverrides::default()).await.unwrap();
    assert_eq!(res.state, "online", "{res:?}");
    assert_eq!(res.mcp.state, "online", "{:?}", res.mcp);
    assert_eq!(res.mcp.tools.len(), 5);
    server.state.lock().unwrap().reject_batch_invalid_request = false;

    // 8. run_sync normalizes legacy stored URL with trailing /mcp/.
    let sync_store = store.clone();
    let sync_report = tokio::task::spawn_blocking(move || run_sync(&sync_store))
        .await
        .expect("join spawn_blocking")
        .expect("run_sync with /mcp/ URL");
    assert!(sync_report.errors.is_empty(), "{:?}", sync_report.errors);
}

#[tokio::test]
async fn vault_health_probe_prefers_vault_health_and_falls_back_to_health() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn http_json_resp(status_line: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    async fn spawn_health_server(
        vault_health_resp: String,
        health_resp: String,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { break };
                let vh = vault_health_resp.clone();
                let h = health_resp.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let resp = if req.starts_with("GET /vault/health ") { vh } else { h };
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });
        (format!("http://{addr}"), handle)
    }

    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let vault_ok = http_json_resp(
        "200 OK",
        r#"{"status":"ok","service":"agent-manager-vault","version":"0.1.0"}"#,
    );
    let bge_ok = http_json_resp("200 OK", r#"{"status":"ok","model":"bge-m3"}"#);

    // 1. /vault/health returns vault ok even when /health is an unrelated service (e.g., BGE-M3 on Orange Pi).
    let (url1, h1) = spawn_health_server(vault_ok.clone(), bge_ok).await;
    let (body1, _) = probe_vault_server_health(&client, &url1).await.unwrap();
    assert_eq!(body1["service"], "agent-manager-vault");
    h1.abort();

    // 2. /vault/health 404 falls back cleanly to /health.
    let (url2, h2) = spawn_health_server(
        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string(),
        vault_ok.clone(),
    ).await;
    let (body2, _) = probe_vault_server_health(&client, &url2).await.unwrap();
    assert_eq!(body2["service"], "agent-manager-vault");
    h2.abort();

    // 3. /vault/health 401 (older servers gating unknown paths behind auth) falls back cleanly to /health.
    let (url3, h3) = spawn_health_server(
        "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string(),
        vault_ok,
    ).await;
    let (body3, _) = probe_vault_server_health(&client, &url3).await.unwrap();
    assert_eq!(body3["service"], "agent-manager-vault");
    h3.abort();
}

#[test]
fn external_mcp_settings_persist_independently_and_clear_pat_on_host_change() {
    // Setting a new URL saves normalized base and clears stale PAT if omitted.
    let updates = mcp_settings_updates(
        "https://old.example.com",
        Some("https://new.example.com/mcp/".into()),
        None,
    ).unwrap();
    assert_eq!(updates.len(), 2);
    assert_eq!(updates[0].0, SETTING_MCP_URL);
    assert_eq!(updates[0].1, serde_json::json!("https://new.example.com"));
    assert_eq!(updates[1].0, SETTING_MCP_PAT);
    assert_eq!(updates[1].1, serde_json::json!(""));

    // Same host with blank PAT leaves existing PAT untouched.
    let same = mcp_settings_updates(
        "https://new.example.com",
        Some("https://new.example.com/mcp".into()),
        Some("".into()),
    ).unwrap();
    assert_eq!(same.len(), 1);
    assert_eq!(same[0].0, SETTING_MCP_URL);

    // Clearing URL clears both URL and PAT.
    let cleared = mcp_settings_updates(
        "https://new.example.com",
        Some("   ".into()),
        Some("ignored-pat".into()),
    ).unwrap();
    assert_eq!(cleared.len(), 2);
    assert_eq!(cleared[0].1, serde_json::json!(""));
    assert_eq!(cleared[1].1, serde_json::json!(""));

    // Switching sync target to baidu retains external mcp_url & mcp_pat in vault_config snapshot.
    let store = paired("https://drive.example/dav");
    store.app_setting_set(SETTING_KIND, &"baidu").unwrap();
    store.app_setting_set(SETTING_MCP_URL, &"https://opi.example.com").unwrap();
    let sealed = crate::llm::encrypt_api_key("ext-pat-123").unwrap();
    store.app_setting_set(SETTING_MCP_PAT, &sealed).unwrap();
    let cfg = vault_config(&store).unwrap();
    assert_eq!(cfg.remote.kind, RemoteKind::Baidu);
    assert_eq!(cfg.mcp_url, "https://opi.example.com");
    assert_eq!(cfg.mcp_pat, "ext-pat-123");
}

#[test]
fn oauth_settings_persist_and_clear_secret_on_client_id_change() {
    // 1. Save new client ID + secret.
    let updates = oauth_settings_updates(
        "",
        Some("  client-a  ".into()),
        Some("  secret-a  ".into()),
    )
    .unwrap();
    assert_eq!(updates.len(), 2);
    assert_eq!(updates[0].0, SETTING_MCP_OAUTH_CLIENT_ID);
    assert_eq!(
        crate::llm::decrypt_api_key(updates[0].1.as_str().unwrap()),
        "client-a"
    );
    assert_eq!(updates[1].0, SETTING_MCP_OAUTH_CLIENT_SECRET);
    assert_eq!(
        crate::llm::decrypt_api_key(updates[1].1.as_str().unwrap()),
        "secret-a"
    );

    // 2. Same client ID with blank secret leaves existing secret untouched.
    let same = oauth_settings_updates("client-a", Some("client-a".into()), Some("".into())).unwrap();
    assert_eq!(same.len(), 1);
    assert_eq!(same[0].0, SETTING_MCP_OAUTH_CLIENT_ID);

    // 3. Same client ID with None secret leaves existing secret untouched.
    let same_none = oauth_settings_updates("client-a", Some("client-a".into()), None).unwrap();
    assert_eq!(same_none.len(), 1);
    assert_eq!(same_none[0].0, SETTING_MCP_OAUTH_CLIENT_ID);

    // 4. Changing client ID without a new secret clears the stale secret.
    let changed = oauth_settings_updates("client-a", Some("client-b".into()), None).unwrap();
    assert_eq!(changed.len(), 2);
    assert_eq!(changed[0].0, SETTING_MCP_OAUTH_CLIENT_ID);
    assert_eq!(changed[1].0, SETTING_MCP_OAUTH_CLIENT_SECRET);
    assert_eq!(changed[1].1, serde_json::json!(""));

    // 5. Clearing client ID clears both ID and secret.
    let cleared = oauth_settings_updates(
        "client-a",
        Some("   ".into()),
        Some("ignored-secret".into()),
    )
    .unwrap();
    assert_eq!(cleared.len(), 2);
    assert_eq!(cleared[0].1, serde_json::json!(""));
    assert_eq!(cleared[1].1, serde_json::json!(""));

    // 6. Updating secret alone when client ID is omitted keeps client ID unchanged.
    let sec_only = oauth_settings_updates("client-a", None, Some("secret-b".into())).unwrap();
    assert_eq!(sec_only.len(), 1);
    assert_eq!(sec_only[0].0, SETTING_MCP_OAUTH_CLIENT_SECRET);
    assert_eq!(
        crate::llm::decrypt_api_key(sec_only[0].1.as_str().unwrap()),
        "secret-b"
    );
}

#[test]
fn resolve_mobile_credentials_covers_server_and_bridge_modes() {
    // Mode 1: self-hosted server
    let server_store = paired("https://unused.example/dav");
    server_store.app_setting_set(SETTING_KIND, &"server").unwrap();
    server_store.app_setting_set(SETTING_CRED_KIND, &"server").unwrap();
    server_store
        .app_setting_set(SETTING_URL, &"https://vault.example.com/mcp/")
        .unwrap();
    server_store
        .app_setting_set(SETTING_PAT, &crate::llm::encrypt_api_key("srv-pat-1").unwrap())
        .unwrap();
    server_store
        .app_setting_set(
            SETTING_MCP_OAUTH_CLIENT_ID,
            &crate::llm::encrypt_api_key("gemini-client").unwrap(),
        )
        .unwrap();
    server_store
        .app_setting_set(
            SETTING_MCP_OAUTH_CLIENT_SECRET,
            &crate::llm::encrypt_api_key("gemini-secret").unwrap(),
        )
        .unwrap();
    let srv_cfg = vault_config(&server_store).unwrap();
    let srv_creds = resolve_mobile_credentials(&srv_cfg);
    assert_eq!(
        srv_creds,
        CloudMobileCredentials {
            mcp_url: Some("https://vault.example.com/mcp".into()),
            rest_context_url: Some("https://vault.example.com/memory/context?format=markdown".into()),
            oauth_client_id: Some("gemini-client".into()),
            oauth_client_secret: Some("gemini-secret".into()),
            pat: Some("srv-pat-1".into()),
        }
    );

    // Mode 2: baidu with external MCP
    let bridge_store = paired("https://unused.example/dav");
    bridge_store.app_setting_set(SETTING_KIND, &"baidu").unwrap();
    bridge_store
        .app_setting_set(SETTING_MCP_URL, &"https://opi.example.com")
        .unwrap();
    bridge_store
        .app_setting_set(SETTING_MCP_PAT, &crate::llm::encrypt_api_key("ext-pat-2").unwrap())
        .unwrap();
    bridge_store
        .app_setting_set(
            SETTING_MCP_OAUTH_CLIENT_ID,
            &crate::llm::encrypt_api_key("opi-client").unwrap(),
        )
        .unwrap();
    bridge_store
        .app_setting_set(
            SETTING_MCP_OAUTH_CLIENT_SECRET,
            &crate::llm::encrypt_api_key("opi-secret").unwrap(),
        )
        .unwrap();
    let bridge_cfg = vault_config(&bridge_store).unwrap();
    assert_eq!(
        resolve_mobile_credentials(&bridge_cfg),
        CloudMobileCredentials {
            mcp_url: Some("https://opi.example.com/mcp".into()),
            rest_context_url: Some("https://opi.example.com/memory/context?format=markdown".into()),
            oauth_client_id: Some("opi-client".into()),
            oauth_client_secret: Some("opi-secret".into()),
            pat: Some("ext-pat-2".into()),
        }
    );

    // Mode 2: baidu without external MCP returns all None
    let bare_store = paired("https://unused.example/dav");
    bare_store.app_setting_set(SETTING_KIND, &"baidu").unwrap();
    let bare_cfg = vault_config(&bare_store).unwrap();
    assert_eq!(
        resolve_mobile_credentials(&bare_cfg),
        CloudMobileCredentials {
            mcp_url: None,
            rest_context_url: None,
            oauth_client_id: None,
            oauth_client_secret: None,
            pat: None,
        }
    );
}

#[tokio::test]
async fn mobile_credentials_fetches_and_caches_server_oauth_with_fallback() {
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mode: Arc<Mutex<(u16, String)>> = Arc::new(Mutex::new((
        200,
        r#"{"oauth_enabled":true,"client_id":"srv-id-1","client_secret":"srv-sec-1"}"#.into(),
    )));
    let expected_auth = "authorization: bearer ext-pat-live";
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv_mode = Arc::clone(&mode);
    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { break };
            let m = Arc::clone(&srv_mode);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
                let (status, body) = if !req.starts_with("get /oauth/client-credentials ") {
                    (404, r#"{"error":"not found"}"#.to_string())
                } else if !req.contains(expected_auth) {
                    (401, "unauthorized".to_string())
                } else {
                    m.lock().unwrap().clone()
                };
                let status_line = match status {
                    200 => "200 OK",
                    401 => "401 Unauthorized",
                    _ => "404 Not Found",
                };
                let resp = format!(
                    "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });

    let base_url = format!("http://{addr}");
    let store = paired("https://unused.example/dav");
    store.app_setting_set(SETTING_KIND, &"baidu").unwrap();
    store.app_setting_set(SETTING_MCP_URL, &base_url).unwrap();
    store
        .app_setting_set(SETTING_MCP_PAT, &crate::llm::encrypt_api_key("ext-pat-live").unwrap())
        .unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    // 1. Empty local cache fetches live credentials from server and stores them encrypted locally.
    let creds1 = load_mobile_credentials_with_client(store.clone(), &client).await.unwrap();
    assert_eq!(creds1.oauth_client_id.as_deref(), Some("srv-id-1"));
    assert_eq!(creds1.oauth_client_secret.as_deref(), Some("srv-sec-1"));
    let cfg1 = vault_config(&store).unwrap();
    assert_eq!(cfg1.mcp_oauth_client_id, "srv-id-1");
    assert_eq!(cfg1.mcp_oauth_client_secret, "srv-sec-1");

    // 2. Rotated server values override stale local cache and refresh it.
    *mode.lock().unwrap() = (
        200,
        r#"{"oauth_enabled":true,"client_id":"srv-id-2","client_secret":"srv-sec-2"}"#.into(),
    );
    let creds2 = load_mobile_credentials_with_client(store.clone(), &client).await.unwrap();
    assert_eq!(creds2.oauth_client_id.as_deref(), Some("srv-id-2"));
    assert_eq!(creds2.oauth_client_secret.as_deref(), Some("srv-sec-2"));
    let cfg2 = vault_config(&store).unwrap();
    assert_eq!(cfg2.mcp_oauth_client_id, "srv-id-2");
    assert_eq!(cfg2.mcp_oauth_client_secret, "srv-sec-2");

    // 3. 404 from older server falls back cleanly to locally cached values.
    *mode.lock().unwrap() = (404, "not found".into());
    let creds3 = load_mobile_credentials_with_client(store, &client).await.unwrap();
    assert_eq!(creds3.oauth_client_id.as_deref(), Some("srv-id-2"));
    assert_eq!(creds3.oauth_client_secret.as_deref(), Some("srv-sec-2"));

    handle.abort();
}
