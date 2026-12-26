//! Optional OpenAI-compatible embedding engine with SQLite-persisted
//! content-addressed vector cache, bounded per-query Top-N on-demand
//! embedding, and cooperative background pre-warming for hybrid keyword +
//! semantic RRF retrieval.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::crypto::sha256_hex;

const EMBED_BATCH_SIZE: usize = 64;
const DEFAULT_QUERY_BUDGET: usize = 64;
const MAX_CACHE_ENTRIES: usize = 100_000;
const MIN_COSINE_SIMILARITY: f64 = 0.20;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const WARMUP_BATCH_DELAY: Duration = Duration::from_millis(150);

const VECTOR_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS embedding_vectors (
  cache_key TEXT PRIMARY KEY,
  model TEXT NOT NULL,
  dim INTEGER NOT NULL,
  vector BLOB NOT NULL,
  updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_embedding_vectors_model ON embedding_vectors(model);
";

#[derive(Clone, Debug)]
pub struct EmbeddingConfig {
    pub url: String,
    pub model: String,
    pub api_key: Option<String>,
    pub batch_size: usize,
    pub query_budget: usize,
}

impl EmbeddingConfig {
    /// Reads `VAULT_EMBEDDING_URL`, `VAULT_EMBEDDING_MODEL`, optional
    /// `VAULT_EMBEDDING_API_KEY`, optional `VAULT_EMBEDDING_BATCH_SIZE`
    /// (clamped to `1..=128`, default `64`), and optional
    /// `VAULT_EMBEDDING_QUERY_BUDGET` (clamped to `0..=512`, default `64`).
    /// Returns `Some` only when both URL and model are non-empty.
    pub fn from_env() -> Option<Self> {
        let raw_url = std::env::var("VAULT_EMBEDDING_URL")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())?;
        let model = std::env::var("VAULT_EMBEDDING_MODEL")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())?;
        let api_key = std::env::var("VAULT_EMBEDDING_API_KEY")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let batch_size = std::env::var("VAULT_EMBEDDING_BATCH_SIZE")
            .ok()
            .and_then(|s| s.trim().parse::<usize>().ok())
            .map(|n| n.clamp(1, 128))
            .unwrap_or(EMBED_BATCH_SIZE);
        let query_budget = std::env::var("VAULT_EMBEDDING_QUERY_BUDGET")
            .ok()
            .and_then(|s| s.trim().parse::<usize>().ok())
            .map(|n| n.clamp(0, 512))
            .unwrap_or(DEFAULT_QUERY_BUDGET);
        let mut cfg = Self::new(raw_url, model, api_key);
        cfg.batch_size = batch_size;
        cfg.query_budget = query_budget;
        Some(cfg)
    }

    pub fn new(raw_url: String, model: String, api_key: Option<String>) -> Self {
        let trimmed = raw_url.trim().trim_end_matches('/');
        let url = if trimmed.ends_with("/embeddings") {
            trimmed.to_string()
        } else {
            format!("{trimmed}/embeddings")
        };
        Self {
            url,
            model: model.trim().to_string(),
            api_key: api_key.map(|k| k.trim().to_string()).filter(|k| !k.is_empty()),
            batch_size: EMBED_BATCH_SIZE,
            query_budget: DEFAULT_QUERY_BUDGET,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct SemanticStatus {
    pub model: String,
    pub persisted: bool,
    pub cached_vectors: usize,
    pub total_memories: usize,
    pub warming_up: bool,
    pub query_budget: usize,
    pub last_warmup_error: Option<String>,
}

#[derive(Default)]
struct WarmupState {
    total_memories: usize,
    warming_up: bool,
    last_warmup_error: Option<String>,
}

#[derive(Deserialize)]
struct EmbeddingResponse {
    data: Vec<EmbeddingItem>,
}

#[derive(Deserialize)]
struct EmbeddingItem {
    index: usize,
    embedding: Vec<f32>,
}

#[derive(Clone)]
pub struct SemanticEngine {
    config: EmbeddingConfig,
    client: reqwest::Client,
    cache: Arc<Mutex<HashMap<String, Vec<f32>>>>,
    db: Option<Arc<Mutex<Connection>>>,
    warmup_lock: Arc<tokio::sync::Mutex<()>>,
    status_state: Arc<Mutex<WarmupState>>,
}

fn is_loopback_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("http://")
        .or_else(|| lower.strip_prefix("https://"))
        .unwrap_or(&lower);
    let host_port = rest.split('/').next().unwrap_or(rest);
    if host_port.starts_with('[') {
        host_port.starts_with("[::1]")
    } else {
        let host = host_port.split(':').next().unwrap_or(host_port);
        host == "127.0.0.1" || host == "localhost"
    }
}

fn encode_f32_le(vec: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(vec.len() * 4);
    for v in vec {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

fn decode_f32_le(bytes: &[u8], expected_dim: usize) -> Option<Vec<f32>> {
    if expected_dim == 0 || bytes.len() != expected_dim * 4 {
        return None;
    }
    let mut out = Vec::with_capacity(expected_dim);
    for chunk in bytes.chunks_exact(4) {
        out.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
    }
    Some(out)
}

fn normalize_vector(mut vec: Vec<f32>) -> Result<Vec<f32>, String> {
    if vec.is_empty() {
        return Err("embedding vector is empty".into());
    }
    let norm_sq: f64 = vec.iter().map(|v| (*v as f64) * (*v as f64)).sum();
    let norm = norm_sq.sqrt();
    if !norm.is_finite() || norm <= 1e-12 {
        return Err("embedding vector has zero norm".into());
    }
    for v in &mut vec {
        *v = ((*v as f64) / norm) as f32;
    }
    Ok(vec)
}

fn cosine_dot(a: &[f32], b: &[f32]) -> Option<f64> {
    if a.len() != b.len() || a.is_empty() {
        return None;
    }
    Some(
        a.iter()
            .zip(b.iter())
            .map(|(x, y)| (*x as f64) * (*y as f64))
            .sum(),
    )
}

fn build_client(url: &str) -> Result<reqwest::Client, String> {
    let mut builder = reqwest::Client::builder().timeout(REQUEST_TIMEOUT);
    if is_loopback_url(url) {
        builder = builder.no_proxy();
    }
    builder
        .build()
        .map_err(|e| format!("failed to build embedding HTTP client: {}", e.without_url()))
}

fn unix_now() -> i64 {
    chrono::Utc::now().timestamp()
}

impl SemanticEngine {
    pub fn new(config: EmbeddingConfig) -> Result<Self, String> {
        let client = build_client(&config.url)?;
        Ok(Self {
            config,
            client,
            cache: Arc::new(Mutex::new(HashMap::new())),
            db: None,
            warmup_lock: Arc::new(tokio::sync::Mutex::new(())),
            status_state: Arc::new(Mutex::new(WarmupState::default())),
        })
    }

    pub fn with_db(config: EmbeddingConfig, db_path: &str) -> Result<Self, String> {
        let client = build_client(&config.url)?;
        let conn = Connection::open(db_path)
            .map_err(|e| format!("failed to open vector cache db {db_path}: {e}"))?;
        conn.pragma_update(None, "journal_mode", "WAL")
            .map_err(|e| format!("failed to enable WAL on vector db: {e}"))?;
        conn.pragma_update(None, "synchronous", "NORMAL")
            .map_err(|e| format!("failed to set synchronous on vector db: {e}"))?;
        conn.busy_timeout(Duration::from_millis(5000))
            .map_err(|e| format!("failed to set busy_timeout on vector db: {e}"))?;
        conn.execute_batch(VECTOR_SCHEMA)
            .map_err(|e| format!("failed to initialize vector cache schema: {e}"))?;

        let mut loaded = HashMap::new();
        {
            let mut stmt = conn
                .prepare(
                    "SELECT cache_key, dim, vector
                     FROM embedding_vectors
                     WHERE model = ?1
                     ORDER BY updated_at DESC
                     LIMIT ?2",
                )
                .map_err(|e| format!("failed to prepare vector preload query: {e}"))?;
            let rows = stmt
                .query_map(params![&config.model, MAX_CACHE_ENTRIES as i64], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, Vec<u8>>(2)?,
                    ))
                })
                .map_err(|e| format!("failed to query vector cache: {e}"))?;
            for row in rows.flatten() {
                let (key, dim, blob) = row;
                if dim > 0 {
                    if let Some(vec) = decode_f32_le(&blob, dim as usize) {
                        loaded.insert(key, vec);
                    }
                }
            }
        }

        if !loaded.is_empty() {
            crate::log_info(
                "semantic",
                &format!("preload loaded={} model={} db={db_path}", loaded.len(), config.model),
            );
        }

        Ok(Self {
            config,
            client,
            cache: Arc::new(Mutex::new(loaded)),
            db: Some(Arc::new(Mutex::new(conn))),
            warmup_lock: Arc::new(tokio::sync::Mutex::new(())),
            status_state: Arc::new(Mutex::new(WarmupState::default())),
        })
    }

    pub fn status(&self) -> SemanticStatus {
        let cached_vectors = self.cache.lock().map(|g| g.len()).unwrap_or(0);
        let ws = self.status_state.lock().ok();
        SemanticStatus {
            model: self.config.model.clone(),
            persisted: self.db.is_some(),
            cached_vectors,
            total_memories: ws.as_ref().map(|s| s.total_memories).unwrap_or(0),
            warming_up: ws.as_ref().is_some_and(|s| s.warming_up),
            query_budget: self.config.query_budget,
            last_warmup_error: ws.and_then(|s| s.last_warmup_error.clone()),
        }
    }

    fn cache_key(&self, text: &str) -> String {
        sha256_hex(format!("{}\0{text}", self.config.model).as_bytes())
    }

    fn persist_and_cache(
        &self,
        pairs: Vec<(String, Vec<f32>)>,
        keep_keys: Option<&HashSet<String>>,
    ) -> Result<(), String> {
        if pairs.is_empty() {
            return Ok(());
        }
        if let Some(ref db_arc) = self.db {
            let mut conn = db_arc
                .lock()
                .map_err(|_| "vector cache db poisoned".to_string())?;
            let tx = conn
                .transaction()
                .map_err(|e| format!("vector cache tx failed: {e}"))?;
            let now = unix_now();
            {
                let mut stmt = tx
                    .prepare_cached(
                        "INSERT OR REPLACE INTO embedding_vectors
                         (cache_key, model, dim, vector, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?5)",
                    )
                    .map_err(|e| format!("vector cache prepare failed: {e}"))?;
                for (key, vec) in &pairs {
                    let blob = encode_f32_le(vec);
                    stmt.execute(params![key, &self.config.model, vec.len() as i64, blob, now])
                        .map_err(|e| format!("vector cache write failed: {e}"))?;
                }
            }
            tx.commit()
                .map_err(|e| format!("vector cache commit failed: {e}"))?;
        }

        let mut guard = self
            .cache
            .lock()
            .map_err(|_| "embedding cache poisoned".to_string())?;
        if guard.len() + pairs.len() > MAX_CACHE_ENTRIES {
            if let Some(keep) = keep_keys {
                guard.retain(|k, _| keep.contains(k));
            }
        }
        for (k, v) in pairs {
            if guard.len() < MAX_CACHE_ENTRIES || guard.contains_key(&k) {
                guard.insert(k, v);
            }
        }
        Ok(())
    }

    async fn embed_batch(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        let mut all_vectors = Vec::with_capacity(texts.len());
        let chunk_size = self.config.batch_size.max(1);
        for chunk in texts.chunks(chunk_size) {
            let mut req = self.client.post(&self.config.url).json(&json!({
                "model": self.config.model,
                "input": chunk,
            }));
            if let Some(ref key) = self.config.api_key {
                req = req.bearer_auth(key);
            }
            let resp = req
                .send()
                .await
                .map_err(|e| format!("embedding request failed: {}", e.without_url()))?;
            let status = resp.status();
            if !status.is_success() {
                return Err(format!("embedding endpoint returned HTTP {}", status.as_u16()));
            }
            let mut parsed: EmbeddingResponse = resp
                .json()
                .await
                .map_err(|e| format!("invalid embedding JSON: {}", e.without_url()))?;
            if parsed.data.len() != chunk.len() {
                return Err(format!(
                    "embedding count mismatch: expected {}, got {}",
                    chunk.len(),
                    parsed.data.len()
                ));
            }
            parsed.data.sort_by_key(|item| item.index);
            for item in parsed.data {
                all_vectors.push(normalize_vector(item.embedding)?);
            }
        }
        Ok(all_vectors)
    }

    /// Score priority-ordered `(id, text)` candidates by cosine similarity
    /// against `query`. Only up to `query_budget` uncached candidates from the
    /// front of the list are embedded synchronously; ALL already-cached
    /// candidates (from SQLite or background warm-up) are scored immediately.
    pub async fn score_candidates(
        &self,
        query: &str,
        candidates: &[(String, String)],
    ) -> Result<Vec<(String, f64)>, String> {
        if candidates.is_empty() {
            return Ok(Vec::new());
        }

        let candidate_keys: Vec<String> = candidates
            .iter()
            .map(|(_, text)| self.cache_key(text))
            .collect();
        let needed_keys: HashSet<String> = candidate_keys.iter().cloned().collect();

        // Collect up to `query_budget` unique uncached texts in priority order.
        let mut missing_keys = Vec::new();
        let mut missing_texts = Vec::new();
        if self.config.query_budget > 0 {
            let mut queued = HashSet::new();
            let guard = self
                .cache
                .lock()
                .map_err(|_| "embedding cache poisoned".to_string())?;
            for ((_, text), key) in candidates.iter().zip(candidate_keys.iter()) {
                if missing_texts.len() >= self.config.query_budget {
                    break;
                }
                if !guard.contains_key(key) && queued.insert(key.clone()) {
                    missing_keys.push(key.clone());
                    missing_texts.push(text.clone());
                }
            }
        }

        if !missing_texts.is_empty() {
            let embedded = self.embed_batch(&missing_texts).await?;
            let pairs: Vec<(String, Vec<f32>)> =
                missing_keys.into_iter().zip(embedded.into_iter()).collect();
            self.persist_and_cache(pairs, Some(&needed_keys))?;
        }

        let query_vecs = self.embed_batch(&[query.to_string()]).await?;
        let Some(query_vec) = query_vecs.first() else {
            return Err("embedding endpoint returned empty query vector".into());
        };

        let mut scored = Vec::new();
        {
            let guard = self
                .cache
                .lock()
                .map_err(|_| "embedding cache poisoned".to_string())?;
            for ((id, _), key) in candidates.iter().zip(candidate_keys.iter()) {
                if let Some(doc_vec) = guard.get(key) {
                    if let Some(sim) = cosine_dot(query_vec, doc_vec) {
                        if sim >= MIN_COSINE_SIMILARITY {
                            scored.push((id.clone(), sim));
                        }
                    }
                }
            }
        }

        scored.sort_by(|(aid, ascore), (bid, bscore)| {
            bscore.total_cmp(ascore).then_with(|| aid.cmp(bid))
        });
        Ok(scored)
    }

    /// Cooperatively pre-warm embeddings for priority-ordered memory texts,
    /// persisting each batch immediately to SQLite and yielding between batches
    /// so foreground `/mcp` requests remain responsive.
    pub async fn warm_up_texts(&self, texts: &[String]) {
        let _guard = self.warmup_lock.lock().await;

        let mut unique: Vec<(String, String)> = Vec::new();
        let mut seen = HashSet::new();
        for text in texts {
            let key = self.cache_key(text);
            if seen.insert(key.clone()) {
                unique.push((key, text.clone()));
            }
        }
        let total_unique = unique.len();

        let missing: Vec<(String, String)> = {
            let cache_guard = match self.cache.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            let room = MAX_CACHE_ENTRIES.saturating_sub(cache_guard.len());
            unique
                .into_iter()
                .filter(|(k, _)| !cache_guard.contains_key(k))
                .take(room)
                .collect()
        };

        let cached_before = total_unique.saturating_sub(missing.len());
        if let Ok(mut ws) = self.status_state.lock() {
            ws.total_memories = total_unique;
            ws.warming_up = !missing.is_empty();
            ws.last_warmup_error = None;
        }
        if missing.is_empty() {
            return;
        }

        let chunk_size = self.config.batch_size.max(1);
        let started = std::time::Instant::now();
        crate::log_info(
            "semantic",
            &format!(
                "warmup_start total={total_unique} cached={cached_before} missing={} batch_size={chunk_size}",
                missing.len()
            ),
        );
        let mut done_in_pass = 0usize;
        let mut failed = false;
        for chunk in missing.chunks(chunk_size) {
            let chunk_texts: Vec<String> = chunk.iter().map(|(_, t)| t.clone()).collect();
            match self.embed_batch(&chunk_texts).await {
                Ok(vecs) => {
                    let count = vecs.len();
                    let pairs: Vec<(String, Vec<f32>)> = chunk
                        .iter()
                        .map(|(k, _)| k.clone())
                        .zip(vecs.into_iter())
                        .collect();
                    if let Err(err) = self.persist_and_cache(pairs, None) {
                        crate::log_warn("semantic", &format!("warmup_persist_failed err={err}"));
                        if let Ok(mut ws) = self.status_state.lock() {
                            ws.last_warmup_error = Some(err);
                        }
                        failed = true;
                        break;
                    }
                    let prev = done_in_pass;
                    done_in_pass += count;
                    if done_in_pass / 256 > prev / 256 {
                        crate::log_info(
                            "semantic",
                            &format!(
                                "warmup_progress cached={} total={total_unique} elapsed_s={}",
                                cached_before + done_in_pass,
                                started.elapsed().as_secs()
                            ),
                        );
                    }
                }
                Err(err) => {
                    crate::log_warn("semantic", &format!("warmup_batch_failed err={err}"));
                    if let Ok(mut ws) = self.status_state.lock() {
                        ws.last_warmup_error = Some(err);
                    }
                    failed = true;
                    break;
                }
            }
            tokio::time::sleep(WARMUP_BATCH_DELAY).await;
        }

        if let Ok(mut ws) = self.status_state.lock() {
            ws.warming_up = false;
        }
        if !failed {
            crate::log_info(
                "semantic",
                &format!(
                    "warmup_done cached={} total={total_unique} elapsed_s={}",
                    cached_before + done_in_pass,
                    started.elapsed().as_secs()
                ),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{routing::post, Json, Router};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    async fn start_counting_mock() -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
        let doc_items = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&doc_items);
        let app = Router::new().route(
            "/v1/embeddings",
            post(move |Json(body): Json<serde_json::Value>| {
                let counter = Arc::clone(&counter);
                async move {
                    let inputs = body["input"].as_array().cloned().unwrap_or_default();
                    let data: Vec<serde_json::Value> = inputs
                        .iter()
                        .enumerate()
                        .map(|(i, val)| {
                            let s = val.as_str().unwrap_or("");
                            if s != "query-alpha" {
                                counter.fetch_add(1, Ordering::SeqCst);
                            }
                            let v = if s.contains("match") || s == "query-alpha" {
                                [1.0_f32, 0.0_f32]
                            } else {
                                [0.0_f32, 1.0_f32]
                            };
                            json!({ "index": i, "embedding": v })
                        })
                        .collect();
                    Json(json!({ "data": data }))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (format!("http://{addr}/v1"), doc_items, handle)
    }

    #[tokio::test]
    async fn sqlite_vector_cache_persists_across_restarts_without_reembedding() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!(
                "hivedock-vec-test-{}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("vectors.sqlite3");
        let db_str = db_path.to_string_lossy().to_string();

        let (url, doc_items, handle) = start_counting_mock().await;
        let cfg = EmbeddingConfig::new(url, "mock-bge".into(), None);

        let texts = vec!["doc match 1".to_string(), "doc other 2".to_string()];
        {
            let engine1 = SemanticEngine::with_db(cfg.clone(), &db_str).unwrap();
            engine1.warm_up_texts(&texts).await;
            assert_eq!(engine1.status().cached_vectors, 2);
            assert!(engine1.status().persisted);
            assert_eq!(doc_items.load(Ordering::SeqCst), 2);
        }

        // Fresh engine simulating restart loads both vectors from SQLite with 0 doc embedding calls.
        let engine2 = SemanticEngine::with_db(cfg, &db_str).unwrap();
        assert_eq!(engine2.status().cached_vectors, 2);
        let candidates = vec![
            ("id1".to_string(), "doc match 1".to_string()),
            ("id2".to_string(), "doc other 2".to_string()),
        ];
        let scored = engine2
            .score_candidates("query-alpha", &candidates)
            .await
            .unwrap();
        assert_eq!(scored.len(), 1);
        assert_eq!(scored[0].0, "id1");
        assert_eq!(doc_items.load(Ordering::SeqCst), 2);

        handle.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn score_candidates_respects_query_budget_and_scores_cached_corpus() {
        let (url, doc_items, handle) = start_counting_mock().await;
        let mut cfg = EmbeddingConfig::new(url, "mock-bge".into(), None);
        cfg.query_budget = 2;
        let engine = SemanticEngine::new(cfg).unwrap();

        // Pre-warm a later item ("id5") so we prove cached items beyond the budget are STILL scored.
        engine.warm_up_texts(&["cached match 5".to_string()]).await;
        assert_eq!(doc_items.load(Ordering::SeqCst), 1);

        let candidates = vec![
            ("id1".to_string(), "uncached other 1".to_string()),
            ("id2".to_string(), "uncached match 2".to_string()),
            ("id3".to_string(), "uncached match 3".to_string()),
            ("id4".to_string(), "uncached match 4".to_string()),
            ("id5".to_string(), "cached match 5".to_string()),
        ];
        let scored = engine
            .score_candidates("query-alpha", &candidates)
            .await
            .unwrap();

        // Only 2 uncached items (id1, id2) were embedded on demand.
        assert_eq!(doc_items.load(Ordering::SeqCst), 3);
        let ids: Vec<&str> = scored.iter().map(|(id, _)| id.as_str()).collect();
        assert!(ids.contains(&"id2"));
        assert!(ids.contains(&"id5"));
        assert!(!ids.contains(&"id3"));
        assert!(!ids.contains(&"id4"));

        handle.abort();
    }
}
