mod crypto;
mod date_filter;
mod handlers;
mod mcp;
mod memory_view;
mod oauth;
mod semantic;
mod store;
mod upstream;

use std::sync::Arc;

pub fn log_info(component: &str, msg: &str) {
    let ts = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ");
    println!("[{ts}] [INFO] [{component}] {msg}");
}

pub fn log_warn(component: &str, msg: &str) {
    let ts = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ");
    eprintln!("[{ts}] [WARN] [{component}] {msg}");
}

#[tokio::main]
async fn main() {
    let db_path = std::env::var("VAULT_DB").unwrap_or_else(|_| "vault.sqlite3".to_string());
    let store = Arc::new(store::open(&db_path).expect("failed to open vault database"));

    if let Some(token) =
        store::bootstrap_tokens(&store, std::env::var("VAULT_TOKENS").ok().as_deref())
    {
        println!("=== Cloud Vault PAT (shown once, store it now) ===");
        println!("{token}");
        println!("=====================================================");
    }

    // Optional server-side sync password enables Remote MCP & /memory/* endpoints
    // without requiring clients to send X-Vault-Key on every request. The raw
    // password is never logged or persisted to SQLite.
    let sync_key = std::env::var("VAULT_SYNC_PASSWORD")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(|pw| crypto::vault_key(&pw));

    let semantic = semantic::EmbeddingConfig::from_env().and_then(|cfg| {
        let vec_db_path = std::env::var("VAULT_VECTOR_DB")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                (db_path != ":memory:").then(|| format!("{db_path}.vectors.sqlite3"))
            });
        let created = match vec_db_path.as_deref() {
            Some(path) => semantic::SemanticEngine::with_db(cfg, path),
            None => semantic::SemanticEngine::new(cfg),
        };
        match created {
            Ok(engine) => Some(Arc::new(engine)),
            Err(err) => {
                log_warn("semantic", &format!("cloud semantic search disabled: {err}"));
                None
            }
        }
    });
    let oauth = oauth::OAuthConfig::from_env().map(Arc::new);

    if let Some(env_path) = std::env::var("VAULT_ENVELOPE_PATH")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        if let Some(ref key) = sync_key {
            match std::fs::read(&env_path)
                .map_err(|e| format!("failed to read {env_path}: {e}"))
                .and_then(|bytes| crypto::decode_envelope(key, &bytes))
                .and_then(|env| store::import_envelope_entries(&store, &env))
            {
                Ok((objs, tombs)) => log_info(
                    "startup",
                    &format!("imported objects={objs} tombstones={tombs} from envelope={env_path}"),
                ),
                Err(err) => log_warn("startup", &format!("envelope import skipped: {err}")),
            }
        } else {
            log_warn("startup", "VAULT_ENVELOPE_PATH is set but VAULT_SYNC_PASSWORD is unset; skipping import");
        }
    }

    let port: u16 = std::env::var("PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(8787);
    let semantic_on = semantic.is_some();
    let oauth_on = oauth.is_some();
    let mut state = handlers::AppState::with_options(store.clone(), sync_key, semantic.clone(), oauth);
    let upstream_cfg = upstream::UpstreamConfig::from_env();
    let upstream_kind = upstream_cfg
        .as_ref()
        .map(|c| c.kind.as_str())
        .unwrap_or("none");
    if let Some(cfg) = upstream_cfg {
        if let Some(key) = sync_key {
            let cache_state = state.clone();
            let invalidate = Arc::new(move || cache_state.invalidate_cache());
            match upstream::UpstreamBridge::new(cfg, store, key, invalidate) {
                Ok(bridge) => {
                    let bridge = Arc::new(bridge);
                    bridge.spawn_loop();
                    state.set_upstream(bridge);
                }
                Err(err) => {
                    log_warn("upstream", &format!("upstream bridge disabled: {err}"));
                }
            }
        } else {
            log_warn("upstream", "VAULT_UPSTREAM_KIND is set but VAULT_SYNC_PASSWORD is unset; upstream bridge disabled");
        }
    }
    if let (Some(engine), Some(key)) = (semantic, sync_key) {
        let warmup_state = state.clone();
        let notifier = state.warmup_notifier();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            loop {
                if let Ok(idx) = warmup_state.memory_index(&key, true) {
                    let texts = idx.prioritized_memory_texts();
                    if !texts.is_empty() {
                        engine.warm_up_texts(&texts).await;
                    }
                }
                tokio::select! {
                    _ = notifier.notified() => {
                        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                    }
                    _ = tokio::time::sleep(std::time::Duration::from_secs(300)) => {}
                }
            }
        });
    }
    let app = handlers::router_with_state(state);
    let addr = format!("0.0.0.0:{port}");
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .expect("failed to bind listen address");
    log_info(
        "startup",
        &format!(
            "listening on http://{addr} version={} cloud_mcp={} semantic={} oauth={} upstream={upstream_kind}",
            env!("CARGO_PKG_VERSION"),
            sync_key.is_some(),
            semantic_on,
            oauth_on
        ),
    );
    axum::serve(listener, app).await.expect("server error");
}
