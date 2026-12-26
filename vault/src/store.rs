use std::sync::{Arc, Mutex};

use rusqlite::Connection;

use crate::crypto::{
    b64_decode, b64_encode, sha256_hex, EnvelopeObject, EnvelopeTombstone, VaultEnvelope,
};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS objects (
  key TEXT PRIMARY KEY,
  revision INTEGER NOT NULL,
  content_hash TEXT NOT NULL,
  payload BLOB NOT NULL,
  updated_at TEXT NOT NULL,
  device_id TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS tombstones (
  key TEXT PRIMARY KEY,
  revision INTEGER NOT NULL DEFAULT 0,
  deleted_at TEXT NOT NULL,
  device_id TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS devices (
  device_id TEXT PRIMARY KEY,
  name TEXT,
  last_seen_at TEXT
);
CREATE TABLE IF NOT EXISTS tokens (
  token_hash TEXT PRIMARY KEY,
  label TEXT,
  created_at TEXT
);
CREATE TABLE IF NOT EXISTS oauth_clients (
  client_id TEXT PRIMARY KEY,
  client_name TEXT NOT NULL,
  redirect_uris_json TEXT NOT NULL,
  created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS oauth_codes (
  code_hash TEXT PRIMARY KEY,
  client_id TEXT NOT NULL,
  redirect_uri TEXT NOT NULL,
  code_challenge TEXT NOT NULL,
  scope TEXT NOT NULL,
  resource TEXT,
  expires_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS oauth_tokens (
  token_hash TEXT PRIMARY KEY,
  token_kind TEXT NOT NULL,
  client_id TEXT NOT NULL,
  scope TEXT NOT NULL,
  expires_at TEXT NOT NULL,
  created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS meta (rev INTEGER NOT NULL);
INSERT INTO meta (rev) SELECT 0 WHERE NOT EXISTS (SELECT 1 FROM meta);
";

pub struct Store {
    conn: Mutex<Connection>,
}

pub type SharedStore = Arc<Store>;

#[derive(Debug, Clone, serde::Serialize)]
pub struct CloudObject {
    pub key: String,
    pub revision: i64,
    pub content_hash: String,
    /// base64 编码的密文（serde 的 Vec<u8> 会序列化成 JSON 数字数组，体积大且不便客户端解析）
    pub payload: String,
    pub updated_at: String,
    pub device_id: String,
}

#[derive(Debug, Clone)]
pub struct RawCloudObject {
    pub key: String,
    #[allow(dead_code)]
    pub revision: i64,
    pub content_hash: String,
    pub payload: Vec<u8>,
    #[allow(dead_code)]
    pub updated_at: String,
    #[allow(dead_code)]
    pub device_id: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct Tombstone {
    pub key: String,
    pub revision: i64,
    pub deleted_at: String,
    pub device_id: String,
}

#[derive(Debug)]
pub enum CasError {
    Conflict { current_revision: i64 },
}

fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339()
}

pub fn open(path: &str) -> Result<Store, String> {
    let conn = Connection::open(path).map_err(|e| e.to_string())?;
    conn.pragma_update(None, "journal_mode", "WAL")
        .map_err(|e| e.to_string())?;
    conn.execute_batch(SCHEMA).map_err(|e| e.to_string())?;
    // Existing vaults predate tombstone revisions.  A revision makes delete
    // participate in the same CAS protocol as edits, rather than allowing a
    // stale device to erase a newer remote change.
    let _ = conn.execute("ALTER TABLE tombstones ADD COLUMN revision INTEGER NOT NULL DEFAULT 0", []);
    Ok(Store {
        conn: Mutex::new(conn),
    })
}

/// 首次启动时初始化 PAT；已存在 tokens 则跳过。
pub fn bootstrap_tokens(store: &Store, env_tokens: Option<&str>) -> Option<String> {
    let conn = store.conn.lock().unwrap();
    let existing: i64 = conn
        .query_row("SELECT COUNT(*) FROM tokens", [], |r| r.get(0))
        .unwrap_or(0);
    if existing > 0 {
        return None;
    }
    let created = now_rfc3339();
    if let Some(list) = env_tokens {
        for tok in list.split(',').map(str::trim).filter(|t| !t.is_empty()) {
            let _ = conn.execute(
                "INSERT OR IGNORE INTO tokens (token_hash, label, created_at) VALUES (?1, 'env', ?2)",
                rusqlite::params![sha256_hex(tok.as_bytes()), created],
            );
        }
        return None;
    }
    use rand::RngCore;
    let mut raw = [0u8; 24];
    rand::thread_rng().fill_bytes(&mut raw);
    let token = format!(
        "vault-{}",
        raw.iter().map(|b| format!("{:02x}", b)).collect::<String>()
    );
    conn.execute(
        "INSERT INTO tokens (token_hash, label, created_at) VALUES (?1, 'bootstrap', ?2)",
        rusqlite::params![sha256_hex(token.as_bytes()), created],
    )
    .ok()?;
    Some(token)
}

pub fn check_token(store: &Store, token: &str) -> bool {
    let hash = sha256_hex(token.as_bytes());
    let conn = store.conn.lock().unwrap();
    conn.query_row("SELECT 1 FROM tokens WHERE token_hash = ?1", [&hash], |_| Ok(()))
        .is_ok()
}

pub fn touch_device(store: &Store, device_id: &str) {
    let conn = store.conn.lock().unwrap();
    let _ = conn.execute(
        "INSERT INTO devices (device_id, last_seen_at) VALUES (?1, ?2)
         ON CONFLICT(device_id) DO UPDATE SET last_seen_at = ?2",
        rusqlite::params![device_id, now_rfc3339()],
    );
}

#[allow(dead_code)]
pub fn current_revision(store: &Store) -> i64 {
    let conn = store.conn.lock().unwrap();
    conn.query_row("SELECT rev FROM meta", [], |r| r.get(0)).unwrap_or(0)
}

pub fn get_object(store: &Store, key: &str) -> Option<CloudObject> {
    let conn = store.conn.lock().unwrap();
    conn.query_row(
        "SELECT key, revision, content_hash, payload, updated_at, device_id FROM objects WHERE key = ?1",
        [key],
        |r| {
            Ok(CloudObject {
                key: r.get(0)?,
                revision: r.get(1)?,
                content_hash: r.get(2)?,
                payload: b64_encode(&r.get::<_, Vec<u8>>(3)?),
                updated_at: r.get(4)?,
                device_id: r.get(5)?,
            })
        },
    )
    .ok()
}

/// CAS 写入：If-Match 与当前修订不符返回 Conflict（携带当前修订供强制重试）。
pub fn put_object(
    store: &Store,
    key: &str,
    base_revision: i64,
    content_hash: String,
    payload: Vec<u8>,
    updated_at: &str,
    device_id: &str,
) -> Result<i64, CasError> {
    let mut conn = store.conn.lock().unwrap();
    let tx = conn
        .transaction()
        .map_err(|_| CasError::Conflict { current_revision: 0 })?;
    let current: Option<i64> = tx
        .query_row(
            "SELECT revision FROM objects WHERE key = ?1",
            [key],
            |r| r.get(0),
        )
        .ok();
    match current {
        Some(rev) if rev != base_revision => {
            return Err(CasError::Conflict {
                current_revision: rev,
            })
        }
        None if base_revision != 0 => {
            return Err(CasError::Conflict { current_revision: 0 })
        }
        _ => {}
    }
    tx.execute("UPDATE meta SET rev = rev + 1", [])
        .map_err(|_| CasError::Conflict { current_revision: 0 })?;
    let new_rev: i64 = tx
        .query_row("SELECT rev FROM meta", [], |r| r.get(0))
        .map_err(|_| CasError::Conflict { current_revision: 0 })?;
    tx.execute(
        "INSERT INTO objects (key, revision, content_hash, payload, updated_at, device_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(key) DO UPDATE SET revision = ?2, content_hash = ?3,
           payload = ?4, updated_at = ?5, device_id = ?6",
        rusqlite::params![key, new_rev, content_hash, payload, updated_at, device_id],
    )
    .map_err(|_| CasError::Conflict { current_revision: 0 })?;
    tx.execute("DELETE FROM tombstones WHERE key = ?1", [key])
        .map_err(|_| CasError::Conflict { current_revision: 0 })?;
    tx.commit().map_err(|_| CasError::Conflict { current_revision: 0 })?;
    Ok(new_rev)
}

pub fn delete_object(store: &Store, key: &str, base_revision: i64, device_id: &str) -> Result<bool, CasError> {
    let mut conn = store.conn.lock().unwrap();
    let tx = conn.transaction().map_err(|_| CasError::Conflict { current_revision: 0 })?;
    let current: Option<i64> = tx.query_row("SELECT revision FROM objects WHERE key = ?1", [key], |r| r.get(0)).ok();
    let Some(current_revision) = current else { return Ok(false); };
    if current_revision != base_revision {
        return Err(CasError::Conflict { current_revision });
    }
    tx.execute("DELETE FROM objects WHERE key = ?1", [key]).map_err(|_| CasError::Conflict { current_revision })?;
    tx.execute("UPDATE meta SET rev = rev + 1", []).map_err(|_| CasError::Conflict { current_revision })?;
    let revision: i64 = tx.query_row("SELECT rev FROM meta", [], |r| r.get(0)).map_err(|_| CasError::Conflict { current_revision })?;
    tx.execute(
        "INSERT INTO tombstones (key, revision, deleted_at, device_id) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(key) DO UPDATE SET revision = ?2, deleted_at = ?3, device_id = ?4",
        rusqlite::params![key, revision, now_rfc3339(), device_id],
    ).map_err(|_| CasError::Conflict { current_revision })?;
    tx.commit().map_err(|_| CasError::Conflict { current_revision })?;
    Ok(true)
}

pub fn objects_since(
    store: &Store,
    since_rev: i64,
) -> (Vec<CloudObject>, Vec<Tombstone>, i64) {
    let conn = store.conn.lock().unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT key, revision, content_hash, payload, updated_at, device_id
             FROM objects WHERE revision > ?1 ORDER BY revision",
        )
        .unwrap();
    let objects = stmt
        .query_map([since_rev], |r| {
            Ok(CloudObject {
                key: r.get(0)?,
                revision: r.get(1)?,
                content_hash: r.get(2)?,
                payload: b64_encode(&r.get::<_, Vec<u8>>(3)?),
                updated_at: r.get(4)?,
                device_id: r.get(5)?,
            })
        })
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default();
    let mut stmt = conn
        .prepare("SELECT key, revision, deleted_at, device_id FROM tombstones WHERE revision > ?1 ORDER BY revision")
        .unwrap();
    let tombstones = stmt
        .query_map([since_rev], |r| {
            Ok(Tombstone {
                key: r.get(0)?,
                revision: r.get(1)?,
                deleted_at: r.get(2)?,
                device_id: r.get(3)?,
            })
        })
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default();
    let rev: i64 = conn
        .query_row("SELECT rev FROM meta", [], |r| r.get(0))
        .unwrap_or(0);
    (objects, tombstones, rev)
}

/// Read all encrypted objects (raw bytes, no base64 round-trip) and tombstones
/// in a single locked snapshot for internal cloud memory projection.
pub fn all_objects_and_tombstones(store: &Store) -> (Vec<RawCloudObject>, Vec<Tombstone>, i64) {
    let conn = store.conn.lock().unwrap();
    let mut stmt = conn
        .prepare("SELECT key, revision, content_hash, payload, updated_at, device_id FROM objects ORDER BY key")
        .unwrap();
    let objects = stmt
        .query_map([], |r| {
            Ok(RawCloudObject {
                key: r.get(0)?,
                revision: r.get(1)?,
                content_hash: r.get(2)?,
                payload: r.get(3)?,
                updated_at: r.get(4)?,
                device_id: r.get(5)?,
            })
        })
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default();
    let mut stmt = conn
        .prepare("SELECT key, revision, deleted_at, device_id FROM tombstones ORDER BY revision")
        .unwrap();
    let tombstones = stmt
        .query_map([], |r| {
            Ok(Tombstone {
                key: r.get(0)?,
                revision: r.get(1)?,
                deleted_at: r.get(2)?,
                device_id: r.get(3)?,
            })
        })
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default();
    let rev: i64 = conn
        .query_row("SELECT rev FROM meta", [], |r| r.get(0))
        .unwrap_or(0);
    (objects, tombstones, rev)
}

/// Idempotently insert a batch of deletion tombstones (used by `POST /tombstones`).
pub fn put_tombstones(store: &Store, keys: &[String], device_id: &str) -> Result<(i64, usize), String> {
    let mut conn = store.conn.lock().unwrap();
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let mut inserted = 0usize;
    let now = now_rfc3339();
    for key in keys {
        let key = key.trim();
        if key.is_empty() || key.len() > 256 {
            continue;
        }
        let exists: bool = tx
            .query_row("SELECT EXISTS(SELECT 1 FROM tombstones WHERE key = ?1)", [key], |r| r.get(0))
            .unwrap_or(false);
        if exists {
            continue;
        }
        tx.execute("DELETE FROM objects WHERE key = ?1", [key])
            .map_err(|e| e.to_string())?;
        tx.execute("UPDATE meta SET rev = rev + 1", [])
            .map_err(|e| e.to_string())?;
        let rev: i64 = tx
            .query_row("SELECT rev FROM meta", [], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        tx.execute(
            "INSERT INTO tombstones (key, revision, deleted_at, device_id) VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![key, rev, now, device_id],
        )
        .map_err(|e| e.to_string())?;
        inserted += 1;
    }
    let rev: i64 = tx
        .query_row("SELECT rev FROM meta", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok((rev, inserted))
}

/// Seed the vault SQLite store from a decrypted `AMVAULT1` envelope metadata
/// list (objects remain stored as encrypted blobs). Skips keys already present
/// with the same `content_hash`.
pub fn import_envelope_entries(store: &Store, envelope: &VaultEnvelope) -> Result<(usize, usize), String> {
    let mut conn = store.conn.lock().unwrap();
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let mut imported_objects = 0usize;
    let mut imported_tombstones = 0usize;
    for obj in &envelope.objects {
        if obj.key.is_empty() || obj.key.len() > 256 {
            continue;
        }
        let existing_hash: Option<String> = tx
            .query_row("SELECT content_hash FROM objects WHERE key = ?1", [&obj.key], |r| r.get(0))
            .ok();
        if existing_hash.as_deref() == Some(obj.content_hash.as_str()) {
            continue;
        }
        let Some(bytes) = b64_decode(&obj.payload) else {
            continue;
        };
        tx.execute("UPDATE meta SET rev = rev + 1", [])
            .map_err(|e| e.to_string())?;
        let new_rev: i64 = tx
            .query_row("SELECT rev FROM meta", [], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        tx.execute(
            "INSERT INTO objects (key, revision, content_hash, payload, updated_at, device_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(key) DO UPDATE SET revision = ?2, content_hash = ?3,
               payload = ?4, updated_at = ?5, device_id = ?6",
            rusqlite::params![obj.key, new_rev, obj.content_hash, bytes, obj.updated_at, obj.device_id],
        )
        .map_err(|e| e.to_string())?;
        imported_objects += 1;
    }
    for tomb in &envelope.tombstones {
        if tomb.key.is_empty() || tomb.key.len() > 256 {
            continue;
        }
        let exists: bool = tx
            .query_row("SELECT EXISTS(SELECT 1 FROM tombstones WHERE key = ?1)", [&tomb.key], |r| r.get(0))
            .unwrap_or(false);
        if exists {
            continue;
        }
        tx.execute("DELETE FROM objects WHERE key = ?1", [&tomb.key])
            .map_err(|e| e.to_string())?;
        tx.execute("UPDATE meta SET rev = rev + 1", [])
            .map_err(|e| e.to_string())?;
        let new_rev: i64 = tx
            .query_row("SELECT rev FROM meta", [], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        tx.execute(
            "INSERT INTO tombstones (key, revision, deleted_at, device_id) VALUES (?1, ?2, ?3, 'envelope')",
            rusqlite::params![tomb.key, new_rev, tomb.deleted_at],
        )
        .map_err(|e| e.to_string())?;
        imported_tombstones += 1;
    }
    let _ = envelope.revision;
    tx.commit().map_err(|e| e.to_string())?;
    Ok((imported_objects, imported_tombstones))
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MergeStats {
    pub pulled_objects: usize,
    pub pulled_tombstones: usize,
}

fn compare_timestamps(a: &str, b: &str) -> std::cmp::Ordering {
    match (
        chrono::DateTime::parse_from_rfc3339(a),
        chrono::DateTime::parse_from_rfc3339(b),
    ) {
        (Ok(ta), Ok(tb)) => ta.cmp(&tb),
        _ => a.cmp(b),
    }
}

/// Merge an upstream `AMVAULT1` envelope into the local SQLite store using
/// last-write-wins timestamp comparison across objects and tombstones.
/// Runs inside a single transaction and bumps `meta.rev` on every change.
pub fn merge_envelope(store: &Store, envelope: &VaultEnvelope) -> Result<MergeStats, String> {
    let mut conn = store.conn.lock().unwrap();
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let mut stats = MergeStats::default();

    for obj in &envelope.objects {
        if obj.key.is_empty() || obj.key.len() > 256 {
            continue;
        }
        let Some(bytes) = b64_decode(&obj.payload) else {
            continue;
        };
        let existing_tomb: Option<String> = tx
            .query_row(
                "SELECT deleted_at FROM tombstones WHERE key = ?1",
                [&obj.key],
                |r| r.get(0),
            )
            .ok();
        if let Some(ref deleted_at) = existing_tomb {
            if compare_timestamps(deleted_at, &obj.updated_at).is_ge() {
                continue;
            }
        }
        let existing_obj: Option<(String, String)> = tx
            .query_row(
                "SELECT content_hash, updated_at FROM objects WHERE key = ?1",
                [&obj.key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok();
        if let Some((ref existing_hash, ref existing_updated_at)) = existing_obj {
            if existing_hash == &obj.content_hash {
                continue;
            }
            if compare_timestamps(existing_updated_at, &obj.updated_at).is_gt() {
                continue;
            }
        }
        tx.execute("UPDATE meta SET rev = rev + 1", [])
            .map_err(|e| e.to_string())?;
        let new_rev: i64 = tx
            .query_row("SELECT rev FROM meta", [], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        tx.execute(
            "INSERT INTO objects (key, revision, content_hash, payload, updated_at, device_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(key) DO UPDATE SET revision = ?2, content_hash = ?3,
               payload = ?4, updated_at = ?5, device_id = ?6",
            rusqlite::params![
                obj.key,
                new_rev,
                obj.content_hash,
                bytes,
                obj.updated_at,
                obj.device_id
            ],
        )
        .map_err(|e| e.to_string())?;
        tx.execute("DELETE FROM tombstones WHERE key = ?1", [&obj.key])
            .map_err(|e| e.to_string())?;
        stats.pulled_objects += 1;
    }

    for tomb in &envelope.tombstones {
        if tomb.key.is_empty() || tomb.key.len() > 256 {
            continue;
        }
        let existing_obj: Option<String> = tx
            .query_row(
                "SELECT updated_at FROM objects WHERE key = ?1",
                [&tomb.key],
                |r| r.get(0),
            )
            .ok();
        if let Some(ref updated_at) = existing_obj {
            if compare_timestamps(updated_at, &tomb.deleted_at).is_gt() {
                continue;
            }
        }
        let existing_tomb: Option<String> = tx
            .query_row(
                "SELECT deleted_at FROM tombstones WHERE key = ?1",
                [&tomb.key],
                |r| r.get(0),
            )
            .ok();
        if let Some(ref deleted_at) = existing_tomb {
            if compare_timestamps(deleted_at, &tomb.deleted_at).is_ge() && existing_obj.is_none() {
                continue;
            }
        }
        tx.execute("DELETE FROM objects WHERE key = ?1", [&tomb.key])
            .map_err(|e| e.to_string())?;
        tx.execute("UPDATE meta SET rev = rev + 1", [])
            .map_err(|e| e.to_string())?;
        let new_rev: i64 = tx
            .query_row("SELECT rev FROM meta", [], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        tx.execute(
            "INSERT INTO tombstones (key, revision, deleted_at, device_id)
             VALUES (?1, ?2, ?3, 'upstream')
             ON CONFLICT(key) DO UPDATE SET revision = ?2, deleted_at = ?3, device_id = 'upstream'",
            rusqlite::params![tomb.key, new_rev, tomb.deleted_at],
        )
        .map_err(|e| e.to_string())?;
        stats.pulled_tombstones += 1;
    }

    tx.commit().map_err(|e| e.to_string())?;
    Ok(stats)
}

/// Export the current local store merged cleanly with an optional upstream base
/// envelope. Returns `(envelope, changed)` where `changed` is true iff the
/// exported state differs from `base` (or `base` is `None` and local is non-empty).
pub fn export_merged_envelope(
    store: &Store,
    base: Option<&VaultEnvelope>,
) -> Result<(VaultEnvelope, bool), String> {
    use std::collections::BTreeMap;

    let (local_objects, local_tombstones, local_rev) = all_objects_and_tombstones(store);
    let mut base_objs: BTreeMap<String, &EnvelopeObject> = BTreeMap::new();
    let mut base_tombs: BTreeMap<String, &EnvelopeTombstone> = BTreeMap::new();
    let mut max_rev = local_rev;
    if let Some(b) = base {
        max_rev = max_rev.max(b.revision);
        for o in &b.objects {
            max_rev = max_rev.max(o.revision);
            base_objs.insert(o.key.clone(), o);
        }
        for t in &b.tombstones {
            max_rev = max_rev.max(t.revision);
            base_tombs.insert(t.key.clone(), t);
        }
    }

    let mut out_objs: BTreeMap<String, EnvelopeObject> = BTreeMap::new();
    let mut out_tombs: BTreeMap<String, EnvelopeTombstone> = BTreeMap::new();
    let mut changed = false;

    for obj in local_objects {
        let same_as_base = base_objs
            .get(&obj.key)
            .is_some_and(|bo| bo.content_hash == obj.content_hash && bo.updated_at == obj.updated_at);
        let rev = if same_as_base {
            base_objs[&obj.key].revision
        } else {
            changed = true;
            max_rev += 1;
            max_rev
        };
        out_objs.insert(
            obj.key.clone(),
            EnvelopeObject {
                key: obj.key,
                revision: rev,
                content_hash: obj.content_hash,
                payload: b64_encode(&obj.payload),
                updated_at: obj.updated_at,
                device_id: obj.device_id,
            },
        );
    }

    for tomb in local_tombstones {
        let same_as_base = base_tombs
            .get(&tomb.key)
            .is_some_and(|bt| bt.deleted_at == tomb.deleted_at);
        let rev = if same_as_base {
            base_tombs[&tomb.key].revision
        } else {
            changed = true;
            max_rev += 1;
            max_rev
        };
        out_tombs.insert(
            tomb.key.clone(),
            EnvelopeTombstone {
                key: tomb.key,
                revision: rev,
                deleted_at: tomb.deleted_at,
            },
        );
    }

    // Preserve any un-imported keys from base (e.g., keys whose base64 was invalid).
    if let Some(b) = base {
        for o in &b.objects {
            if !out_objs.contains_key(&o.key) && !out_tombs.contains_key(&o.key) {
                out_objs.insert(o.key.clone(), o.clone());
            }
        }
        for t in &b.tombstones {
            if !out_tombs.contains_key(&t.key) && !out_objs.contains_key(&t.key) {
                out_tombs.insert(t.key.clone(), t.clone());
            }
        }
        if base_objs.keys().any(|k| !out_objs.contains_key(k))
            || base_tombs.keys().any(|k| !out_tombs.contains_key(k))
        {
            changed = true;
        }
    } else if !out_objs.is_empty() || !out_tombs.is_empty() {
        changed = true;
    }

    let envelope = VaultEnvelope {
        format: 1,
        revision: if changed { max_rev } else { base.map(|b| b.revision).unwrap_or(max_rev) },
        objects: out_objs.into_values().collect(),
        tombstones: out_tombs.into_values().collect(),
    };
    Ok((envelope, changed))
}

#[derive(Debug, Clone)]
pub struct OAuthCodeRecord {
    pub client_id: String,
    pub redirect_uri: String,
    pub code_challenge: String,
    pub scope: String,
    #[allow(dead_code)]
    pub resource: Option<String>,
}

pub fn register_oauth_client(
    store: &Store,
    client_id: &str,
    client_name: &str,
    redirect_uris: &[String],
) -> Result<(), String> {
    let uris_json = serde_json::to_string(redirect_uris).map_err(|e| e.to_string())?;
    let conn = store.conn.lock().unwrap();
    conn.execute(
        "INSERT INTO oauth_clients (client_id, client_name, redirect_uris_json, created_at)
         VALUES (?1, ?2, ?3, ?4)",
        rusqlite::params![client_id, client_name, uris_json, now_rfc3339()],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn get_oauth_client(store: &Store, client_id: &str) -> Option<(String, Vec<String>)> {
    let conn = store.conn.lock().unwrap();
    let (name, uris_json): (String, String) = conn
        .query_row(
            "SELECT client_name, redirect_uris_json FROM oauth_clients WHERE client_id = ?1",
            [client_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok()?;
    let uris: Vec<String> = serde_json::from_str(&uris_json).ok()?;
    Some((name, uris))
}

#[allow(clippy::too_many_arguments)]
pub fn insert_oauth_code(
    store: &Store,
    code: &str,
    client_id: &str,
    redirect_uri: &str,
    code_challenge: &str,
    scope: &str,
    resource: Option<&str>,
    ttl_secs: i64,
) -> Result<(), String> {
    let hash = sha256_hex(code.as_bytes());
    let expires_at = (chrono::Utc::now() + chrono::Duration::seconds(ttl_secs)).to_rfc3339();
    let conn = store.conn.lock().unwrap();
    conn.execute(
        "INSERT INTO oauth_codes (code_hash, client_id, redirect_uri, code_challenge, scope, resource, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        rusqlite::params![hash, client_id, redirect_uri, code_challenge, scope, resource, expires_at],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn consume_oauth_code(store: &Store, code: &str) -> Option<OAuthCodeRecord> {
    let hash = sha256_hex(code.as_bytes());
    let now = chrono::Utc::now();
    let mut conn = store.conn.lock().unwrap();
    let tx = conn.transaction().ok()?;
    let row: Option<(String, String, String, String, Option<String>, String)> = tx
        .query_row(
            "SELECT client_id, redirect_uri, code_challenge, scope, resource, expires_at
             FROM oauth_codes WHERE code_hash = ?1",
            [&hash],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
        )
        .ok();
    let _ = tx.execute("DELETE FROM oauth_codes WHERE code_hash = ?1", [&hash]);
    let _ = tx.commit();
    let (client_id, redirect_uri, code_challenge, scope, resource, expires_at) = row?;
    let expiry = chrono::DateTime::parse_from_rfc3339(&expires_at).ok()?.with_timezone(&chrono::Utc);
    if expiry <= now {
        return None;
    }
    Some(OAuthCodeRecord {
        client_id,
        redirect_uri,
        code_challenge,
        scope,
        resource,
    })
}

pub fn insert_oauth_token(
    store: &Store,
    token: &str,
    token_kind: &str,
    client_id: &str,
    scope: &str,
    ttl_secs: i64,
) -> Result<(), String> {
    let hash = sha256_hex(token.as_bytes());
    let now = chrono::Utc::now();
    let expires_at = (now + chrono::Duration::seconds(ttl_secs)).to_rfc3339();
    let conn = store.conn.lock().unwrap();
    conn.execute(
        "INSERT INTO oauth_tokens (token_hash, token_kind, client_id, scope, expires_at, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        rusqlite::params![hash, token_kind, client_id, scope, expires_at, now.to_rfc3339()],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn check_oauth_access_token(store: &Store, token: &str) -> Option<String> {
    let hash = sha256_hex(token.as_bytes());
    let now = chrono::Utc::now();
    let conn = store.conn.lock().unwrap();
    let (scope, expires_at): (String, String) = conn
        .query_row(
            "SELECT scope, expires_at FROM oauth_tokens WHERE token_hash = ?1 AND token_kind = 'access'",
            [&hash],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok()?;
    let expiry = chrono::DateTime::parse_from_rfc3339(&expires_at).ok()?.with_timezone(&chrono::Utc);
    if expiry <= now {
        return None;
    }
    Some(scope)
}

pub fn consume_oauth_refresh_token(store: &Store, token: &str) -> Option<(String, String)> {
    let hash = sha256_hex(token.as_bytes());
    let now = chrono::Utc::now();
    let mut conn = store.conn.lock().unwrap();
    let tx = conn.transaction().ok()?;
    let row: Option<(String, String, String)> = tx
        .query_row(
            "SELECT client_id, scope, expires_at FROM oauth_tokens WHERE token_hash = ?1 AND token_kind = 'refresh'",
            [&hash],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .ok();
    let _ = tx.execute(
        "DELETE FROM oauth_tokens WHERE token_hash = ?1 AND token_kind = 'refresh'",
        [&hash],
    );
    let _ = tx.commit();
    let (client_id, scope, expires_at) = row?;
    let expiry = chrono::DateTime::parse_from_rfc3339(&expires_at).ok()?.with_timezone(&chrono::Utc);
    if expiry <= now {
        return None;
    }
    Some((client_id, scope))
}

pub fn revoke_oauth_token(store: &Store, token: &str) {
    let hash = sha256_hex(token.as_bytes());
    let conn = store.conn.lock().unwrap();
    let _ = conn.execute("DELETE FROM oauth_tokens WHERE token_hash = ?1", [&hash]);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_store() -> Store {
        open(":memory:").unwrap()
    }

    #[test]
    fn cas_second_write_conflicts() {
        let store = tmp_store();
        let r1 = put_object(&store, "l3:published", 0, "h1".into(), b"c1".to_vec(), "2026-01-01T00:00:00Z", "a").unwrap();
        assert_eq!(r1, 1);
        let err = put_object(&store, "l3:published", 0, "h2".into(), b"c2".to_vec(), "2026-01-02T00:00:00Z", "b").unwrap_err();
        match err {
            CasError::Conflict { current_revision } => assert_eq!(current_revision, 1),
        }
        let r2 = put_object(&store, "l3:published", 1, "h2".into(), b"c2".to_vec(), "2026-01-02T00:00:00Z", "b").unwrap();
        assert_eq!(r2, 2);
    }

    #[test]
    fn objects_since_returns_increment() {
        let store = tmp_store();
        put_object(&store, "l3:published", 0, "h".into(), b"c".to_vec(), "t", "a").unwrap();
        put_object(&store, "l2:published", 0, "h".into(), b"c".to_vec(), "t", "a").unwrap();
        let (objs, _, rev) = objects_since(&store, 1);
        assert_eq!(objs.len(), 1);
        assert_eq!(objs[0].key, "l2:published");
        assert_eq!(rev, 2);
    }

    #[test]
    fn delete_writes_tombstone() {
        let store = tmp_store();
        put_object(&store, "l3:published", 0, "h".into(), b"c".to_vec(), "t", "a").unwrap();
        assert!(delete_object(&store, "l3:published", 1, "a").unwrap());
        let (_, tombs, _) = objects_since(&store, 0);
        assert_eq!(tombs.len(), 1);
        assert_eq!(tombs[0].key, "l3:published");
    }
}
