use axum::{
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::crypto::{self, b64_decode};
use crate::mcp;
use crate::memory_view::{self, ContextScope, MemoryIndex};
use crate::oauth::{self, OAuthConfig};
use crate::semantic::SemanticEngine;
use crate::store::{self, CasError, SharedStore};
use crate::upstream::{UpstreamBridge, UpstreamStatus};

const CLOUD_WRITE_LIMIT_PER_MIN: usize = 15;
const CLOUD_WRITE_LIMIT_PER_DAY: usize = 200;

#[derive(Clone)]
pub struct AppState {
    pub store: SharedStore,
    pub sync_key: Option<[u8; 32]>,
    pub semantic: Option<Arc<SemanticEngine>>,
    pub oauth: Option<Arc<OAuthConfig>>,
    pub upstream: Option<Arc<UpstreamBridge>>,
    pub mcp_writes_enabled: bool,
    index_cache: Arc<Mutex<Option<MemoryIndex>>>,
    write_times: Arc<Mutex<VecDeque<Instant>>>,
    warmup_notify: Arc<tokio::sync::Notify>,
}

impl AppState {
    pub fn new(store: SharedStore, sync_key: Option<[u8; 32]>) -> Self {
        Self::with_options(store, sync_key, None, None)
    }

    pub fn with_options(
        store: SharedStore,
        sync_key: Option<[u8; 32]>,
        semantic: Option<Arc<SemanticEngine>>,
        oauth: Option<Arc<OAuthConfig>>,
    ) -> Self {
        let mcp_writes_enabled = !matches!(
            std::env::var("VAULT_MCP_WRITE_POLICY")
                .ok()
                .map(|s| s.trim().to_ascii_lowercase())
                .as_deref(),
            Some("disabled") | Some("off") | Some("false") | Some("0")
        );
        Self {
            store,
            sync_key,
            semantic,
            oauth,
            upstream: None,
            mcp_writes_enabled,
            index_cache: Arc::new(Mutex::new(None)),
            write_times: Arc::new(Mutex::new(VecDeque::new())),
            warmup_notify: Arc::new(tokio::sync::Notify::new()),
        }
    }

    pub fn warmup_notifier(&self) -> Arc<tokio::sync::Notify> {
        Arc::clone(&self.warmup_notify)
    }

    pub fn set_upstream(&mut self, bridge: Arc<UpstreamBridge>) {
        self.upstream = Some(bridge);
    }

    pub fn notify_upstream_push(&self) {
        if let Some(ref bridge) = self.upstream {
            bridge.notify_push();
        }
    }

    pub fn writes_enabled(&self) -> bool {
        self.mcp_writes_enabled
    }

    pub fn check_write_rate_limit(&self) -> Result<(), String> {
        let mut guard = self.write_times.lock().map_err(|_| "rate limiter locked".to_string())?;
        let now = Instant::now();
        let day = Duration::from_secs(86_400);
        let minute = Duration::from_secs(60);
        while guard.front().is_some_and(|t| now.duration_since(*t) > day) {
            guard.pop_front();
        }
        let recent_min = guard.iter().filter(|t| now.duration_since(**t) <= minute).count();
        if recent_min >= CLOUD_WRITE_LIMIT_PER_MIN {
            return Err(format!(
                "写入过于频繁（最近 1 分钟已执行 {recent_min} 次，上限 {CLOUD_WRITE_LIMIT_PER_MIN}），请稍后再试"
            ));
        }
        if guard.len() >= CLOUD_WRITE_LIMIT_PER_DAY {
            return Err(format!(
                "今日云端 MCP 写入次数已达上限（{}/{CLOUD_WRITE_LIMIT_PER_DAY}）",
                guard.len()
            ));
        }
        guard.push_back(now);
        Ok(())
    }

    /// Resolve decryption key: server-configured `VAULT_SYNC_PASSWORD` takes
    /// precedence, otherwise accept per-request `X-Vault-Key` (never cached).
    /// Returns `(derived_key, is_server_key)`.
    pub fn resolve_key(&self, headers: &HeaderMap) -> Option<([u8; 32], bool)> {
        if let Some(key) = self.sync_key {
            return Some((key, true));
        }
        let header_pw = headers
            .get("x-vault-key")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        Some((crypto::vault_key(header_pw), false))
    }

    pub fn invalidate_cache(&self) {
        if let Ok(mut guard) = self.index_cache.lock() {
            *guard = None;
        }
        self.warmup_notify.notify_one();
    }

    pub fn memory_index(&self, key: &[u8; 32], cacheable: bool) -> Result<MemoryIndex, String> {
        let rev = store::current_revision(&self.store);
        if cacheable {
            if let Ok(guard) = self.index_cache.lock() {
                if let Some(cached) = guard.as_ref() {
                    if cached.revision == rev {
                        return Ok(cached.clone());
                    }
                }
            }
        }
        let built = memory_view::build_index(&self.store, key)?;
        if cacheable {
            if let Ok(mut guard) = self.index_cache.lock() {
                *guard = Some(built.clone());
            }
        }
        Ok(built)
    }
}

#[derive(Deserialize)]
pub struct PutBody {
    pub content_hash: String,
    #[serde(with = "serde_bytes_base64")]
    pub payload: Vec<u8>,
    pub updated_at: String,
    pub device_id: String,
}

#[derive(Deserialize)]
struct TombstoneBatchBody {
    keys: Vec<String>,
    #[serde(default)]
    device_id: String,
}

mod serde_bytes_base64 {
    use serde::{Deserialize, Deserializer};

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Vec<u8>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        super::b64_decode(&s).ok_or_else(|| serde::de::Error::custom("invalid base64 payload"))
    }
}

#[derive(Deserialize)]
struct SinceQuery {
    since_rev: Option<i64>,
}

#[derive(Deserialize)]
struct ContextQuery {
    scope: Option<String>,
    format: Option<String>,
}

#[allow(dead_code)]
pub fn router(store: SharedStore) -> Router {
    router_with_state(AppState::new(store, None))
}

pub fn router_with_state(state: AppState) -> Router {
    let authed = Router::new()
        .route("/objects", get(list_objects))
        .route(
            "/objects/:key",
            get(get_object)
                .put(put_object)
                .delete(delete_object)
                .layer(DefaultBodyLimit::disable()),
        )
        .route("/tombstones", post(post_tombstones))
        .route(
            "/mcp",
            post(mcp::mcp_post)
                .get(mcp::mcp_get)
                .delete(mcp::mcp_delete),
        )
        .route("/memory/context", get(memory_context))
        .route("/memory/profile", get(memory_profile))
        .route("/memory/domains", get(memory_domains))
        .route("/memory/recall", post(memory_recall))
        .route("/memory/user", post(memory_save_user))
        .route("/memory/save", post(memory_save))
        .route("/memory/forget", post(memory_forget))
        .route("/vault/upstream/sync", post(upstream_sync))
        .route("/oauth/client-credentials", get(oauth_client_credentials))
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            auth,
        ));

    Router::new()
        .merge(authed)
        // /health 与 /vault/health 免认证：连接测试按钮与反代子路径探活均不携带 PAT。
        .route("/health", get(health))
        .route("/vault/health", get(health))
        // OAuth 2.1 public endpoints (return 404 unless VAULT_OAUTH_ENABLED=true)
        .route(
            "/.well-known/oauth-protected-resource",
            get(oauth::protected_resource_metadata),
        )
        .route(
            "/.well-known/oauth-protected-resource/mcp",
            get(oauth::protected_resource_metadata),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(oauth::authorization_server_metadata),
        )
        .route("/oauth/register", post(oauth::register_client))
        .route(
            "/oauth/authorize",
            get(oauth::authorize_get).post(oauth::authorize_post),
        )
        .route("/oauth/token", post(oauth::token_exchange))
        .route("/oauth/revoke", post(oauth::revoke_token))
        .layer(axum::middleware::from_fn(request_log))
        .layer(axum::middleware::from_fn(cors))
        .with_state(state)
}

async fn request_log(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let device = req
        .headers()
        .get("x-device-id")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 128)
        .unwrap_or("-")
        .to_string();
    let started = Instant::now();
    let response = next.run(req).await;
    let status = response.status().as_u16();
    // Skip OPTIONS preflights and successful 200 health probes to keep logs readable.
    let quiet_health = method == Method::GET
        && status == 200
        && (path == "/health" || path == "/vault/health");
    if method != Method::OPTIONS && !quiet_health {
        let ms = started.elapsed().as_millis();
        crate::log_info(
            "http",
            &format!("method={method} path={path} status={status} ms={ms} device={device}"),
        );
    }
    response
}

async fn cors(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let is_preflight = req.method() == Method::OPTIONS;
    let mut response = if is_preflight {
        StatusCode::NO_CONTENT.into_response()
    } else {
        next.run(req).await
    };
    let headers = response.headers_mut();
    headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, POST, PUT, DELETE, OPTIONS"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static(
            "Content-Type, Authorization, X-Vault-Key, If-Match, X-Device-Id, Mcp-Session-Id, MCP-Protocol-Version",
        ),
    );
    headers.insert(
        header::ACCESS_CONTROL_EXPOSE_HEADERS,
        HeaderValue::from_static("Mcp-Session-Id, WWW-Authenticate"),
    );
    response
}

fn unauthorized_response(state: &AppState, headers: &HeaderMap, message: &'static str) -> Response {
    let mut res = (StatusCode::UNAUTHORIZED, message).into_response();
    if let Some(ref cfg) = state.oauth {
        let base = oauth::resolve_public_url(cfg, headers);
        let value = format!("Bearer resource_metadata=\"{base}/.well-known/oauth-protected-resource\"");
        if let Ok(hv) = HeaderValue::from_str(&value) {
            res.headers_mut().insert(header::WWW_AUTHENTICATE, hv);
        }
    }
    res
}

async fn auth(
    State(state): State<AppState>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let token = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    let Some(token) = token else {
        return unauthorized_response(&state, req.headers(), "missing bearer token");
    };
    let is_pat = store::check_token(&state.store, token);
    if !is_pat {
        let oauth_ok = state.oauth.is_some()
            && store::check_oauth_access_token(&state.store, token).is_some();
        if !oauth_ok {
            return unauthorized_response(&state, req.headers(), "invalid token");
        }
        // OAuth tokens are strictly scoped to Remote MCP & /memory/* endpoints.
        let path = req.uri().path();
        if !(path == "/mcp" || path.starts_with("/memory/")) {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({
                    "error": "insufficient_scope",
                    "error_description": "OAuth access tokens cannot access raw sync endpoints (/objects, /tombstones)",
                })),
            )
                .into_response();
        }
    }
    if let Some(device) = req.headers().get("x-device-id").and_then(|v| v.to_str().ok()) {
        if !device.is_empty() && device.len() <= 128 {
            store::touch_device(&state.store, device);
        }
    }
    next.run(req).await
}

async fn health(State(state): State<AppState>) -> impl IntoResponse {
    let upstream = state
        .upstream
        .as_ref()
        .map(|b| b.status())
        .unwrap_or_else(UpstreamStatus::disabled);
    let semantic_status = state.semantic.as_ref().map(|s| s.status());
    Json(json!({
        "status": "ok",
        "service": "agent-manager-vault",
        "version": env!("CARGO_PKG_VERSION"),
        "cloud_mcp_enabled": state.sync_key.is_some(),
        "semantic_search_enabled": state.semantic.is_some(),
        "semantic": semantic_status,
        "oauth_enabled": state.oauth.is_some(),
        "upstream": upstream,
    }))
}

async fn upstream_sync(State(state): State<AppState>) -> Response {
    let Some(ref bridge) = state.upstream else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "upstream bridge is not configured" })),
        )
            .into_response();
    };
    match bridge.sync_once_with_trigger("manual").await {
        Ok(outcome) => Json(outcome).into_response(),
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": err })),
        )
            .into_response(),
    }
}

async fn oauth_client_credentials(State(state): State<AppState>) -> Response {
    let (oauth_enabled, client_id, client_secret) = match state.oauth.as_ref() {
        Some(cfg) => (
            true,
            cfg.static_client_id.clone(),
            cfg.static_client_secret.clone(),
        ),
        None => (false, None, None),
    };
    let mut res = Json(json!({
        "oauth_enabled": oauth_enabled,
        "client_id": client_id,
        "client_secret": client_secret,
    }))
    .into_response();
    res.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, private"),
    );
    res.headers_mut()
        .insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    res
}

async fn list_objects(
    State(state): State<AppState>,
    Query(q): Query<SinceQuery>,
) -> impl IntoResponse {
    let since = q.since_rev.unwrap_or(0);
    let (objects, tombstones, revision) = store::objects_since(&state.store, since);
    Json(json!({
        "objects": objects,
        "tombstones": tombstones,
        "revision": revision,
    }))
}

async fn get_object(
    State(state): State<AppState>,
    Path(key): Path<String>,
) -> Response {
    match store::get_object(&state.store, &key) {
        Some(obj) => Json(obj).into_response(),
        None => (StatusCode::NOT_FOUND, "object not found").into_response(),
    }
}

async fn put_object(
    State(state): State<AppState>,
    Path(key): Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let parsed: PutBody = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => return (StatusCode::BAD_REQUEST, format!("bad body: {e}")).into_response(),
    };
    if key.is_empty() || key.len() > 256 {
        return (StatusCode::BAD_REQUEST, "invalid key").into_response();
    }
    let base_revision: i64 = headers
        .get("if-match")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(-1);
    if base_revision < 0 {
        return (StatusCode::PRECONDITION_FAILED, "missing If-Match revision").into_response();
    }
    match store::put_object(
        &state.store,
        &key,
        base_revision,
        parsed.content_hash,
        parsed.payload,
        &parsed.updated_at,
        &parsed.device_id,
    ) {
        Ok(rev) => {
            state.invalidate_cache();
            Json(json!({ "revision": rev })).into_response()
        }
        Err(CasError::Conflict { current_revision }) => (
            StatusCode::CONFLICT,
            Json(json!({ "error": "revision conflict", "current_revision": current_revision })),
        )
            .into_response(),
    }
}

async fn delete_object(
    State(state): State<AppState>,
    Path(key): Path<String>,
    headers: HeaderMap,
) -> Response {
    let base_revision: i64 = match headers
        .get("if-match")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse().ok())
    {
        Some(value) if value >= 0 => value,
        _ => return (StatusCode::PRECONDITION_FAILED, "missing If-Match revision").into_response(),
    };
    let device = headers
        .get("x-device-id")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    match store::delete_object(&state.store, &key, base_revision, &device) {
        Ok(true) => {
            state.invalidate_cache();
            StatusCode::NO_CONTENT.into_response()
        }
        Ok(false) => (StatusCode::NOT_FOUND, "object not found").into_response(),
        Err(CasError::Conflict { current_revision }) => (
            StatusCode::CONFLICT,
            Json(json!({ "error": "revision conflict", "current_revision": current_revision })),
        )
            .into_response(),
    }
}

async fn post_tombstones(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<TombstoneBatchBody>,
) -> Response {
    let device = if !body.device_id.trim().is_empty() {
        body.device_id.trim().to_string()
    } else {
        headers
            .get("x-device-id")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string()
    };
    match store::put_tombstones(&state.store, &body.keys, &device) {
        Ok((revision, inserted)) => {
            if inserted > 0 {
                state.invalidate_cache();
            }
            Json(json!({ "revision": revision, "inserted": inserted })).into_response()
        }
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": err }))).into_response(),
    }
}

fn missing_key_response() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({
            "error": "cloud decryption key unavailable: configure VAULT_SYNC_PASSWORD on the server or supply X-Vault-Key header"
        })),
    )
        .into_response()
}

fn index_error_response(err: String) -> Response {
    let status = if err.contains("解密") {
        StatusCode::FORBIDDEN
    } else {
        StatusCode::INTERNAL_SERVER_ERROR
    };
    (status, Json(json!({ "error": err }))).into_response()
}

async fn memory_context(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<ContextQuery>,
) -> Response {
    let Some((key, cacheable)) = state.resolve_key(&headers) else {
        return missing_key_response();
    };
    let idx = match state.memory_index(&key, cacheable) {
        Ok(idx) => idx,
        Err(err) => return index_error_response(err),
    };
    let scope = ContextScope::parse(q.scope.as_deref());
    let rendered = idx.render_context(scope);
    if q.format.as_deref().is_some_and(|f| f.eq_ignore_ascii_case("json")) {
        return Json(json!({
            "scope": q.scope.unwrap_or_else(|| "full".into()),
            "revision": idx.revision,
            "context": rendered,
        }))
        .into_response();
    }
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/markdown; charset=utf-8")],
        rendered,
    )
        .into_response()
}

async fn memory_profile(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let Some((key, cacheable)) = state.resolve_key(&headers) else {
        return missing_key_response();
    };
    match state.memory_index(&key, cacheable) {
        Ok(idx) => Json(json!({ "profile": idx.profile(), "revision": idx.revision })).into_response(),
        Err(err) => index_error_response(err),
    }
}

async fn memory_domains(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let Some((key, cacheable)) = state.resolve_key(&headers) else {
        return missing_key_response();
    };
    match state.memory_index(&key, cacheable) {
        Ok(idx) => Json(json!({ "domains": idx.domains(), "revision": idx.revision })).into_response(),
        Err(err) => index_error_response(err),
    }
}

async fn memory_recall(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let Some((key, cacheable)) = state.resolve_key(&headers) else {
        return missing_key_response();
    };
    let arguments: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => return (StatusCode::BAD_REQUEST, Json(json!({ "error": format!("invalid JSON: {e}") }))).into_response(),
    };
    let idx = match state.memory_index(&key, cacheable) {
        Ok(idx) => idx,
        Err(err) => return index_error_response(err),
    };
    match idx.recall_hybrid(&arguments, state.semantic.as_deref()).await {
        Ok(val) => Json(val).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err }))).into_response(),
    }
}

async fn memory_save_user(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    memory_save_inner(state, headers, body, true).await
}

async fn memory_save(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    memory_save_inner(state, headers, body, false).await
}

async fn memory_save_inner(
    state: AppState,
    headers: HeaderMap,
    body: axum::body::Bytes,
    legacy_default_l3: bool,
) -> Response {
    let Some((key, cacheable)) = state.resolve_key(&headers) else {
        return missing_key_response();
    };
    if !state.writes_enabled() {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "云端 MCP 写入功能已通过 VAULT_MCP_WRITE_POLICY=disabled 关闭" })),
        )
            .into_response();
    }
    if let Err(err) = state.check_write_rate_limit() {
        return (StatusCode::TOO_MANY_REQUESTS, Json(json!({ "error": err }))).into_response();
    }
    let arguments: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => return (StatusCode::BAD_REQUEST, Json(json!({ "error": format!("invalid JSON: {e}") }))).into_response(),
    };
    let idx = match state.memory_index(&key, cacheable) {
        Ok(idx) => idx,
        Err(err) => return index_error_response(err),
    };
    match memory_view::save_memory(&state.store, &key, &idx, &arguments, legacy_default_l3) {
        Ok(val) => {
            crate::log_info(
                "memory",
                &format!(
                    "action=save status={} id={} scope={} pinned={}",
                    val["status"].as_str().unwrap_or("-"),
                    val["id"].as_str().unwrap_or("-"),
                    val["scope"].as_str().unwrap_or("-"),
                    val["pinned"].as_bool().unwrap_or(false)
                ),
            );
            state.invalidate_cache();
            state.notify_upstream_push();
            let status = if val["status"] == "created" {
                StatusCode::CREATED
            } else {
                StatusCode::OK
            };
            (status, Json(val)).into_response()
        }
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err }))).into_response(),
    }
}

async fn memory_forget(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let Some((key, cacheable)) = state.resolve_key(&headers) else {
        return missing_key_response();
    };
    if !state.writes_enabled() {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "云端 MCP 写入/遗忘功能已通过 VAULT_MCP_WRITE_POLICY=disabled 关闭" })),
        )
            .into_response();
    }
    if let Err(err) = state.check_write_rate_limit() {
        return (StatusCode::TOO_MANY_REQUESTS, Json(json!({ "error": err }))).into_response();
    }
    let arguments: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => return (StatusCode::BAD_REQUEST, Json(json!({ "error": format!("invalid JSON: {e}") }))).into_response(),
    };
    let idx = match state.memory_index(&key, cacheable) {
        Ok(idx) => idx,
        Err(err) => return index_error_response(err),
    };
    match memory_view::forget_memory(&state.store, &idx, &arguments) {
        Ok(val) => {
            crate::log_info(
                "memory",
                &format!(
                    "action=forget status={} id={}",
                    val["status"].as_str().unwrap_or("-"),
                    val["memory_id"].as_str().or_else(|| val["id"].as_str()).unwrap_or("-")
                ),
            );
            state.invalidate_cache();
            state.notify_upstream_push();
            (StatusCode::OK, Json(val)).into_response()
        }
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err }))).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::{b64_encode, sha256_hex, vault_encrypt, vault_key};
    use crate::store::Store;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn send_http(
        app: Router,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> (u16, String, String) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let raw = tokio::time::timeout(std::time::Duration::from_secs(20), async {
            let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
            let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {address}\r\n");
            for (k, v) in headers {
                req.push_str(&format!("{k}: {v}\r\n"));
            }
            req.push_str(&format!(
                "Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ));
            stream.write_all(req.as_bytes()).await.unwrap();
            let mut response = Vec::new();
            stream.read_to_end(&mut response).await.unwrap();
            response
        })
        .await
        .expect("http test timed out");
        server.abort();
        let text = String::from_utf8_lossy(&raw).to_string();
        let (head, resp_body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
        let status = head
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(0);
        (status, head.to_string(), resp_body.to_string())
    }

    fn seed_encrypted(store: &Store, key: &[u8; 32], obj_key: &str, plain: &str, updated_at: &str) {
        let current = store::get_object(store, obj_key)
            .map(|o| o.revision)
            .unwrap_or(0);
        let hash = sha256_hex(plain.as_bytes());
        let sealed = vault_encrypt(key, plain.as_bytes()).unwrap();
        store::put_object(store, obj_key, current, hash, sealed, updated_at, "desktop-a").unwrap();
    }

    #[tokio::test]
    async fn large_object_passes_router_and_payload_validation() {
        let store = Arc::new(store::open(":memory:").unwrap());
        let _ = store::bootstrap_tokens(&store, Some("size-limit-test-token"));
        let payload = "A".repeat(3 * 1024 * 1024);
        let body = json!({
            "content_hash": "large-payload-hash",
            "payload": &payload,
            "updated_at": "2026-11-04T00:00:00Z",
            "device_id": "test-device",
        })
        .to_string();
        assert!(body.len() > 2 * 1024 * 1024);
        let (status, _, _) = send_http(
            router(store.clone()),
            "PUT",
            "/objects/large",
            &[
                ("Authorization", "Bearer size-limit-test-token"),
                ("If-Match", "0"),
                ("Content-Type", "application/json"),
            ],
            &body,
        )
        .await;
        assert_eq!(status, 200);
        let stored = store::get_object(&store, "large").unwrap();
        assert_eq!(stored.payload, payload, "payload must not be truncated");
    }

    #[tokio::test]
    async fn zero_knowledge_gates_mcp_until_key_header_supplied() {
        let store = Arc::new(store::open(":memory:").unwrap());
        let _ = store::bootstrap_tokens(&store, Some("pat"));
        let key = vault_key("secret-pw");
        seed_encrypted(&store, &key, "l3:published", "## Profile\n- Prefers Chinese", "2026-12-20T00:00:00Z");

        let app = router(store);
        // CORS preflight works without Authorization.
        let (st, head, _) = send_http(app.clone(), "OPTIONS", "/mcp", &[], "").await;
        assert_eq!(st, 204);
        assert!(head.to_ascii_lowercase().contains("access-control-allow-origin: *"));

        // Without VAULT_SYNC_PASSWORD or X-Vault-Key, REST returns 503 and MCP returns -32001.
        let (st, _, _) = send_http(app.clone(), "GET", "/memory/context", &[("Authorization", "Bearer pat")], "").await;
        assert_eq!(st, 503);
        let (st, _, body) = send_http(
            app.clone(),
            "POST",
            "/mcp",
            &[("Authorization", "Bearer pat"), ("Content-Type", "application/json")],
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
        )
        .await;
        assert_eq!(st, 200);
        assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["error"]["code"], -32001);

        // Wrong X-Vault-Key returns an actionable error instead of empty context.
        let (st, _, body) = send_http(
            app.clone(),
            "GET",
            "/memory/context",
            &[("Authorization", "Bearer pat"), ("X-Vault-Key", "wrong-pw")],
            "",
        )
        .await;
        assert_eq!(st, 403);
        assert!(body.contains("解密失败"));
        let (st, _, body) = send_http(
            app.clone(),
            "POST",
            "/mcp",
            &[
                ("Authorization", "Bearer pat"),
                ("X-Vault-Key", "wrong-pw"),
                ("Content-Type", "application/json"),
            ],
            r#"{"jsonrpc":"2.0","id":2,"method":"initialize","params":{}}"#,
        )
        .await;
        assert_eq!(st, 200);
        assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["error"]["code"], -32002);

        // Passing X-Vault-Key succeeds without persisting the key.
        let (st, _, body) = send_http(
            app,
            "GET",
            "/memory/context",
            &[("Authorization", "Bearer pat"), ("X-Vault-Key", "secret-pw")],
            "",
        )
        .await;
        assert_eq!(st, 200);
        assert!(body.contains("Prefers Chinese"));
    }

    #[tokio::test]
    async fn cloud_mcp_rest_date_recall_and_writeback_end_to_end() {
        let store = Arc::new(store::open(":memory:").unwrap());
        let _ = store::bootstrap_tokens(&store, Some("pat"));
        let key = vault_key("pw-e2e");

        seed_encrypted(&store, &key, "l3:published", "## Profile\n- L3_PROFILE_TEXT", "2026-12-20T00:00:00Z");
        seed_encrypted(&store, &key, "l2:published", "## Working\n- L2_WORKING_TEXT", "2026-12-22T00:00:00Z");
        seed_encrypted(
            &store,
            &key,
            "memory-domains:registry",
            &json!({
                "domains": [
                    { "id": "custom:deploy", "name": "部署运维", "kind": "custom", "description": "部署", "aliases": [], "enabled": true, "created_at": "2026-12-01T00:00:00Z", "updated_at": "2026-12-20T00:00:00Z" }
                ],
                "tombstones": []
            })
            .to_string(),
            "2026-12-20T00:00:00Z",
        );
        seed_encrypted(
            &store,
            &key,
            "l1-auto-agg:dev-1",
            &json!([
                {
                    "id": "m-old", "source_event_key": "e1", "ordinal": 0, "memory": "部署服务旧记录",
                    "memory_type": "fact", "durability": "short_term", "source": "codex", "session_id": "s1",
                    "user_defined": false, "event_time": "2026-12-01T10:00:00Z",
                    "created_at": "2026-12-01T10:00:00Z", "updated_at": "2026-12-01T10:00:00Z",
                    "domains": [{ "domain": { "id": "custom:deploy", "name": "部署运维", "kind": "custom", "description": "", "aliases": [], "enabled": true, "created_at": "", "updated_at": "" }, "weight": 1.0, "source": "manual" }],
                    "classified_at": "2026-12-01T10:00:00Z"
                },
                {
                    "id": "m-dec20-a", "source_event_key": "e2", "ordinal": 0, "memory": "部署服务早间记录",
                    "memory_type": "decision", "durability": "long_term", "source": "claude", "session_id": "s2",
                    "user_defined": false, "event_time": "2026-12-20T08:00:00Z",
                    "created_at": "2026-12-20T08:00:00Z", "updated_at": "2026-12-20T08:00:00Z",
                    "domains": [{ "domain": { "id": "custom:deploy", "name": "部署运维", "kind": "custom", "description": "", "aliases": [], "enabled": true, "created_at": "", "updated_at": "" }, "weight": 1.0, "source": "manual" }],
                    "classified_at": "2026-12-20T08:00:00Z"
                },
                {
                    "id": "m-dec20-b", "source_event_key": "e3", "ordinal": 0, "memory": "部署服务深夜记录",
                    "memory_type": "fact", "durability": "short_term", "source": "claude", "session_id": "s3",
                    "user_defined": false, "event_time": "2026-12-21T01:00:00+08:00",
                    "created_at": "2026-12-21T01:00:00+08:00", "updated_at": "2026-12-21T01:00:00+08:00",
                    "domains": [{ "domain": { "id": "custom:deploy", "name": "部署运维", "kind": "custom", "description": "", "aliases": [], "enabled": true, "created_at": "", "updated_at": "" }, "weight": 1.0, "source": "manual" }],
                    "classified_at": "2026-12-20T17:00:00Z"
                },
                {
                    "id": "m-deleted", "source_event_key": "e4", "ordinal": 0, "memory": "已删除记录",
                    "memory_type": "fact", "durability": "session", "source": "claude", "session_id": "s4",
                    "user_defined": false, "event_time": "2026-12-20T12:00:00Z",
                    "created_at": "2026-12-20T12:00:00Z", "updated_at": "2026-12-20T12:00:00Z"
                }
            ])
            .to_string(),
            "2026-12-21T00:00:00Z",
        );

        let app = router_with_state(AppState::new(store.clone(), Some(key)));
        let auth_json = [
            ("Authorization", "Bearer pat"),
            ("Content-Type", "application/json"),
        ];

        // Batch tombstones excludes m-deleted idempotently.
        let (st, _, body) = send_http(
            app.clone(),
            "POST",
            "/tombstones",
            &auth_json,
            r#"{"keys":["l1-auto:m-deleted"],"device_id":"desktop-a"}"#,
        )
        .await;
        assert_eq!(st, 200);
        assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["inserted"], 1);
        let (st, _, body) = send_http(
            app.clone(),
            "POST",
            "/tombstones",
            &auth_json,
            r#"{"keys":["l1-auto:m-deleted"],"device_id":"desktop-a"}"#,
        )
        .await;
        assert_eq!(st, 200);
        assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["inserted"], 0);

        // MCP initialize sets session header and embeds L3 + L2 + topics.
        let (st, head, body) = send_http(
            app.clone(),
            "POST",
            "/mcp",
            &auth_json,
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}"#,
        )
        .await;
        assert_eq!(st, 200);
        assert!(head.to_ascii_lowercase().contains("mcp-session-id:"));
        let init: Value = serde_json::from_str(&body).unwrap();
        let instr = init["result"]["instructions"].as_str().unwrap();
        assert!(instr.contains("L3_PROFILE_TEXT"));
        assert!(instr.contains("L2_WORKING_TEXT"));
        assert!(instr.contains("部署运维"));

        // Notification returns 202 Accepted with empty body.
        let (st, _, body) = send_http(
            app.clone(),
            "POST",
            "/mcp",
            &auth_json,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        )
        .await;
        assert_eq!(st, 202);
        assert!(body.is_empty());

        // GET /mcp returns 405; DELETE /mcp returns 204.
        assert_eq!(send_http(app.clone(), "GET", "/mcp", &[("Authorization", "Bearer pat")], "").await.0, 405);
        assert_eq!(send_http(app.clone(), "DELETE", "/mcp", &[("Authorization", "Bearer pat")], "").await.0, 204);

        // MCP tools/call recall_memory with pure date range (excludes m-deleted and m-old, sorts newest-first).
        let (st, _, body) = send_http(
            app.clone(),
            "POST",
            "/mcp",
            &auth_json,
            &json!({
                "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": {
                    "name": "recall_memory",
                    "arguments": { "date_from": "2026-12-20", "date_to": "2026-12-20", "domain_mode": "manual", "domains": ["custom:deploy"] }
                }
            })
            .to_string(),
        )
        .await;
        assert_eq!(st, 200);
        let resp: Value = serde_json::from_str(&body).unwrap();
        let inner: Value = serde_json::from_str(resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        let ids: Vec<&str> = inner["memories"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, vec!["m-dec20-b", "m-dec20-a"]);

        // REST /memory/recall keyword + date filter.
        let (st, _, body) = send_http(
            app.clone(),
            "POST",
            "/memory/recall",
            &auth_json,
            r#"{"query":"部署服务","date_from":"2026-12-20","date_to":"2026-12-20"}"#,
        )
        .await;
        assert_eq!(st, 200);
        let recall: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(recall["memories"].as_array().unwrap().len(), 2);

        // REST /memory/recall allows empty query without dates (chronological recent_browse).
        let (st, _, body) = send_http(app.clone(), "POST", "/memory/recall", &auth_json, r#"{"query":"  "}"#).await;
        assert_eq!(st, 200);
        let recent: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(recent["retrieval"]["mode"], "recent_browse");
        assert!(!recent["memories"].as_array().unwrap().is_empty());

        // MCP save_user_memory writes back encrypted l1-user:* visible in GET /objects.
        let (st, _, body) = send_http(
            app.clone(),
            "POST",
            "/mcp",
            &auth_json,
            &json!({
                "jsonrpc": "2.0", "id": 3, "method": "tools/call",
                "params": {
                    "name": "save_user_memory",
                    "arguments": { "content": "手机端新增偏好：简洁回复", "memory_type": "preference", "scope": "l3" }
                }
            })
            .to_string(),
        )
        .await;
        assert_eq!(st, 200);
        let saved: Value = serde_json::from_str(
            serde_json::from_str::<Value>(&body).unwrap()["result"]["content"][0]["text"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        let saved_id = saved["id"].as_str().unwrap();
        assert!(saved_id.starts_with("local-user-l3:"));

        // Visible via REST /memory/context (invalidated cache) AND encrypted in /objects.
        let (st, _, ctx) = send_http(app.clone(), "GET", "/memory/context?scope=prompt&format=markdown", &[("Authorization", "Bearer pat")], "").await;
        assert_eq!(st, 200);
        assert!(ctx.contains("手机端新增偏好：简洁回复"));

        let stored = store::get_object(&store, &format!("l1-user:{saved_id}")).expect("written to vault");
        let plain = crate::crypto::vault_decrypt(&key, &b64_decode(&stored.payload).unwrap()).unwrap();
        assert!(String::from_utf8_lossy(&plain).contains("手机端新增偏好：简洁回复"));

        // Envelope decoding round-trip check.
        let env_json = json!({
            "format": 1,
            "revision": 7,
            "objects": [{
                "key": "l3:published",
                "revision": 7,
                "content_hash": sha256_hex(b"hello"),
                "payload": b64_encode(&vault_encrypt(&key, b"hello").unwrap()),
                "updated_at": "2026-12-24T00:00:00Z",
                "device_id": "d1"
            }],
            "tombstones": []
        })
        .to_string();
        let mut envelope_bytes = b"AMVAULT1".to_vec();
        envelope_bytes.extend_from_slice(&vault_encrypt(&key, env_json.as_bytes()).unwrap());
        let decoded = crypto::decode_envelope(&key, &envelope_bytes).unwrap();
        assert_eq!(decoded.objects.len(), 1);
    }

    async fn start_mock_embeddings() -> (String, Arc<std::sync::atomic::AtomicBool>, Arc<std::sync::atomic::AtomicUsize>) {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        let fail_flag = Arc::new(AtomicBool::new(false));
        let calls = Arc::new(AtomicUsize::new(0));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let fail_c = Arc::clone(&fail_flag);
        let calls_c = Arc::clone(&calls);
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let fail_c = Arc::clone(&fail_c);
                let calls_c = Arc::clone(&calls_c);
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    let header_end = loop {
                        let Ok(n) = sock.read(&mut tmp).await else { return };
                        if n == 0 { return; }
                        buf.extend_from_slice(&tmp[..n]);
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            break pos + 4;
                        }
                    };
                    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
                    let content_len = head
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.eq_ignore_ascii_case("content-length")
                                .then(|| v.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    while buf.len() < header_end + content_len {
                        let Ok(n) = sock.read(&mut tmp).await else { return };
                        if n == 0 { break; }
                        buf.extend_from_slice(&tmp[..n]);
                    }
                    calls_c.fetch_add(1, Ordering::SeqCst);
                    if fail_c.load(Ordering::SeqCst) {
                        let resp = "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 5\r\nConnection: close\r\n\r\nerror";
                        let _ = sock.write_all(resp.as_bytes()).await;
                        return;
                    }
                    let req: Value = serde_json::from_slice(&buf[header_end..]).unwrap_or_default();
                    let inputs = req["input"].as_array().cloned().unwrap_or_default();
                    let data: Vec<Value> = inputs
                        .iter()
                        .enumerate()
                        .map(|(idx, item)| {
                            let text = item.as_str().unwrap_or("").to_lowercase();
                            let vec = if text.contains("automobile") || text.contains("汽车") || text.contains("通勤") {
                                vec![0.95, 0.05, 0.0]
                            } else if text.contains("rust") {
                                vec![0.05, 0.95, 0.0]
                            } else {
                                vec![0.0, 0.0, 1.0]
                            };
                            json!({ "index": idx, "embedding": vec })
                        })
                        .collect();
                    let body = json!({ "data": data }).to_string();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });
        (format!("http://{addr}/v1"), fail_flag, calls)
    }

    #[tokio::test]
    async fn semantic_hybrid_recall_fuses_with_rrf_respects_date_filter_caches_and_falls_back() {
        use std::sync::atomic::Ordering;
        let (embed_url, fail_flag, embed_calls) = start_mock_embeddings().await;
        let engine = Arc::new(
            SemanticEngine::new(crate::semantic::EmbeddingConfig::new(
                embed_url,
                "mock-embed".into(),
                None,
            ))
            .unwrap(),
        );
        let store = Arc::new(store::open(":memory:").unwrap());
        let _ = store::bootstrap_tokens(&store, Some("pat"));
        let key = vault_key("pw");

        // Seed 3 memories: semantic-only match inside Dec, semantic match outside window, keyword match.
        let agg = json!([
            {
                "id": "m-sem-in",
                "source_event_key": "e1",
                "memory": "平时通勤方式偏向地铁和汽车拼车",
                "memory_type": "preference_candidate",
                "durability": "long_term",
                "source": "claude_code",
                "session_id": "s1",
                "user_defined": false,
                "event_time": "2026-12-10T08:00:00Z",
                "created_at": "2026-12-10T08:00:00Z",
                "updated_at": "2026-12-10T08:00:00Z"
            },
            {
                "id": "m-sem-old",
                "source_event_key": "e2",
                "memory": "去年买了一辆汽车代步",
                "memory_type": "fact",
                "durability": "long_term",
                "source": "claude_code",
                "session_id": "s2",
                "user_defined": false,
                "event_time": "2025-05-01T08:00:00Z",
                "created_at": "2025-05-01T08:00:00Z",
                "updated_at": "2025-05-01T08:00:00Z"
            },
            {
                "id": "m-kw",
                "source_event_key": "e3",
                "memory": "Rust 项目使用 Axum 构建后端",
                "memory_type": "fact",
                "durability": "long_term",
                "source": "claude_code",
                "session_id": "s3",
                "user_defined": false,
                "event_time": "2026-12-12T08:00:00Z",
                "created_at": "2026-12-12T08:00:00Z",
                "updated_at": "2026-12-12T08:00:00Z"
            }
        ])
        .to_string();
        let sealed = vault_encrypt(&key, agg.as_bytes()).unwrap();
        store::put_object(&store, "l1-auto-agg:dev1", 0, sha256_hex(agg.as_bytes()), sealed, "2026-12-12T08:00:00Z", "dev1").unwrap();

        let state = AppState::with_options(store, Some(key), Some(engine), None);
        let app = router_with_state(state);

        // /health advertises semantic_search_enabled = true and oauth_enabled = false.
        let (st, _, body) = send_http(app.clone(), "GET", "/health", &[], "").await;
        assert_eq!(st, 200);
        let h: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(h["semantic_search_enabled"], true);
        assert_eq!(h["oauth_enabled"], false);

        // Hybrid recall with date filter finds semantic-only "automobile" match and excludes 2025 record.
        let req = json!({ "query": "automobile", "date_from": "2026-12-01", "date_to": "2026-12-31", "limit": 5 }).to_string();
        let (st, _, body) = send_http(app.clone(), "POST", "/memory/recall", &[("Authorization", "Bearer pat")], &req).await;
        assert_eq!(st, 200);
        let r: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(r["retrieval"]["mode"], "cloud_hybrid");
        let mems = r["memories"].as_array().unwrap();
        assert_eq!(mems.len(), 1);
        assert_eq!(mems[0]["id"], "m-sem-in");
        assert_eq!(mems[0]["source"], "cloud_semantic");
        let calls_after_first = embed_calls.load(Ordering::SeqCst);
        assert_eq!(calls_after_first, 2, "1 batch for docs + 1 for query");

        // Second identical query hits document vector cache (only 1 call for query).
        let (st, _, _) = send_http(app.clone(), "POST", "/memory/recall", &[("Authorization", "Bearer pat")], &req).await;
        assert_eq!(st, 200);
        assert_eq!(embed_calls.load(Ordering::SeqCst), calls_after_first + 1);

        // When embedding endpoint returns 500, gracefully falls back to keyword recall.
        fail_flag.store(true, Ordering::SeqCst);
        let kw_req = json!({ "query": "Rust Axum", "limit": 5 }).to_string();
        let (st, _, body) = send_http(app, "POST", "/memory/recall", &[("Authorization", "Bearer pat")], &kw_req).await;
        assert_eq!(st, 200);
        let r: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(r["retrieval"]["mode"], "cloud_keyword");
        assert!(r["retrieval"]["semantic_fallback"].as_str().unwrap().contains("500"));
        assert_eq!(r["memories"][0]["id"], "m-kw");
    }

    #[tokio::test]
    async fn oauth21_discovery_dcr_pkce_flow_scope_isolation_rotation_and_revocation() {
        let store = Arc::new(store::open(":memory:").unwrap());
        let _ = store::bootstrap_tokens(&store, Some("admin-pat"));
        let key = vault_key("pw");
        let oauth_cfg = Arc::new(OAuthConfig {
            public_url: Some("https://vault.example.com".into()),
            passcode: Some("secret-pass".into()),
            static_client_id: None,
            static_client_secret: None,
        });
        let state = AppState::with_options(store, Some(key), None, Some(oauth_cfg));
        let app = router_with_state(state);

        // /health advertises oauth_enabled = true.
        let (st, _, body) = send_http(app.clone(), "GET", "/health", &[], "").await;
        assert_eq!(st, 200);
        assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["oauth_enabled"], true);

        // Unauthenticated /mcp returns 401 with RFC 9728 WWW-Authenticate header.
        let (st, hdrs, _) = send_http(app.clone(), "POST", "/mcp", &[], "{}").await;
        assert_eq!(st, 401);
        assert!(
            hdrs.to_ascii_lowercase().contains("www-authenticate:")
                && hdrs.contains("https://vault.example.com/.well-known/oauth-protected-resource"),
            "{hdrs}"
        );

        // RFC 9728 & RFC 8414 metadata discovery.
        let (st, _, body) = send_http(app.clone(), "GET", "/.well-known/oauth-protected-resource", &[], "").await;
        assert_eq!(st, 200);
        assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["resource"], "https://vault.example.com/mcp");
        let (st, _, body) = send_http(app.clone(), "GET", "/.well-known/oauth-authorization-server", &[], "").await;
        assert_eq!(st, 200);
        assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["code_challenge_methods_supported"][0], "S256");

        // DCR rejects unsafe redirect URI.
        let (st, _, _) = send_http(
            app.clone(),
            "POST",
            "/oauth/register",
            &[("Content-Type", "application/json")],
            &json!({ "client_name": "Evil", "redirect_uris": ["javascript:alert(1)"] }).to_string(),
        )
        .await;
        assert_eq!(st, 400);

        // DCR succeeds with HTTPS callback.
        let (st, _, body) = send_http(
            app.clone(),
            "POST",
            "/oauth/register",
            &[("Content-Type", "application/json")],
            &json!({ "client_name": "Mobile AI", "redirect_uris": ["https://app.example.com/callback"] }).to_string(),
        )
        .await;
        assert_eq!(st, 201);
        let client_id = serde_json::from_str::<Value>(&body).unwrap()["client_id"].as_str().unwrap().to_string();

        // Prepare PKCE S256 challenge.
        let verifier = "abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJK";
        let challenge = crypto::b64url_encode(&crypto::sha256_bytes(verifier.as_bytes()));

        // GET /oauth/authorize renders HTML consent form.
        let auth_q = format!(
            "/oauth/authorize?response_type=code&client_id={client_id}&redirect_uri=https%3A%2F%2Fapp.example.com%2Fcallback&code_challenge={challenge}&code_challenge_method=S256&scope=mcp&state=xyz"
        );
        let (st, _, body) = send_http(app.clone(), "GET", &auth_q, &[], "").await;
        assert_eq!(st, 200);
        assert!(body.contains("Mobile AI"));

        // Wrong passcode -> 401.
        let bad_form = format!(
            "response_type=code&client_id={client_id}&redirect_uri=https%3A%2F%2Fapp.example.com%2Fcallback&code_challenge={challenge}&code_challenge_method=S256&scope=mcp&state=xyz&action=approve&passcode=wrong"
        );
        let (st, _, _) = send_http(app.clone(), "POST", "/oauth/authorize", &[("Content-Type", "application/x-www-form-urlencoded")], &bad_form).await;
        assert_eq!(st, 401);

        // Correct passcode -> 303 redirect with code.
        let good_form = format!(
            "response_type=code&client_id={client_id}&redirect_uri=https%3A%2F%2Fapp.example.com%2Fcallback&code_challenge={challenge}&code_challenge_method=S256&scope=mcp&state=xyz&action=approve&passcode=secret-pass"
        );
        let (st, hdrs, _) = send_http(app.clone(), "POST", "/oauth/authorize", &[("Content-Type", "application/x-www-form-urlencoded")], &good_form).await;
        assert_eq!(st, 303);
        let loc = hdrs
            .lines()
            .find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.eq_ignore_ascii_case("location").then(|| v.trim().to_string())
            })
            .unwrap();
        assert!(loc.starts_with("https://app.example.com/callback?"));
        let code = loc
            .split_once('?')
            .unwrap()
            .1
            .split('&')
            .find_map(|p| p.strip_prefix("code="))
            .unwrap()
            .to_string();

        // Wrong PKCE verifier consumes code and fails (400).
        let wrong_tok_body = json!({
            "grant_type": "authorization_code",
            "code": code,
            "client_id": client_id,
            "redirect_uri": "https://app.example.com/callback",
            "code_verifier": "WRONG0123456789abcdefghijklmnopqrstuvwxyzABCDEFG"
        })
        .to_string();
        let (st, _, _) = send_http(app.clone(), "POST", "/oauth/token", &[("Content-Type", "application/json")], &wrong_tok_body).await;
        assert_eq!(st, 400);

        // Re-authorize and exchange with valid PKCE verifier.
        let (st, hdrs, _) = send_http(app.clone(), "POST", "/oauth/authorize", &[("Content-Type", "application/x-www-form-urlencoded")], &good_form).await;
        assert_eq!(st, 303);
        let loc = hdrs
            .lines()
            .find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.eq_ignore_ascii_case("location").then(|| v.trim().to_string())
            })
            .unwrap();
        let code2 = loc.split_once('?').unwrap().1.split('&').find_map(|p| p.strip_prefix("code=")).unwrap().to_string();
        let tok_form = format!(
            "grant_type=authorization_code&code={code2}&client_id={client_id}&redirect_uri=https%3A%2F%2Fapp.example.com%2Fcallback&code_verifier={verifier}"
        );
        let (st, _, body) = send_http(app.clone(), "POST", "/oauth/token", &[("Content-Type", "application/x-www-form-urlencoded")], &tok_form).await;
        assert_eq!(st, 200);
        let tok_json: Value = serde_json::from_str(&body).unwrap();
        let access = tok_json["access_token"].as_str().unwrap().to_string();
        let refresh = tok_json["refresh_token"].as_str().unwrap().to_string();

        // Replay of authorization code fails.
        let (st, _, _) = send_http(app.clone(), "POST", "/oauth/token", &[("Content-Type", "application/x-www-form-urlencoded")], &tok_form).await;
        assert_eq!(st, 400);

        // OAuth access token works on /mcp AND is blocked (403) on /objects.
        let auth_hdr = format!("Bearer {access}");
        let (st, _, _) = send_http(
            app.clone(),
            "POST",
            "/mcp",
            &[("Authorization", &auth_hdr), ("Content-Type", "application/json")],
            &json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }).to_string(),
        )
        .await;
        assert_eq!(st, 200);
        let (st, _, _) = send_http(app.clone(), "GET", "/objects?since_rev=0", &[("Authorization", &auth_hdr)], "").await;
        assert_eq!(st, 403);

        // Refresh token rotation invalidates old refresh token.
        let ref_form = format!("grant_type=refresh_token&refresh_token={refresh}&client_id={client_id}");
        let (st, _, body) = send_http(app.clone(), "POST", "/oauth/token", &[("Content-Type", "application/x-www-form-urlencoded")], &ref_form).await;
        assert_eq!(st, 200);
        let rot: Value = serde_json::from_str(&body).unwrap();
        let new_access = rot["access_token"].as_str().unwrap().to_string();
        let (st, _, _) = send_http(app.clone(), "POST", "/oauth/token", &[("Content-Type", "application/x-www-form-urlencoded")], &ref_form).await;
        assert_eq!(st, 400);

        // Revocation invalidates the new access token immediately.
        let (st, _, _) = send_http(app.clone(), "POST", "/oauth/revoke", &[("Content-Type", "application/x-www-form-urlencoded")], &format!("token={new_access}")).await;
        assert_eq!(st, 200);
        let (st, _, _) = send_http(app, "POST", "/mcp", &[("Authorization", &format!("Bearer {new_access}"))], &json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }).to_string()).await;
        assert_eq!(st, 401);
    }

    #[tokio::test]
    async fn mcp_ping_validates_decryption_key() {
        let store = Arc::new(store::open(":memory:").unwrap());
        let _ = store::bootstrap_tokens(&store, Some("admin-pat"));
        let right_key = vault_key("right-pw");
        let wrong_key = vault_key("wrong-pw");
        let payload = crypto::vault_encrypt(&right_key, br#"{"content":"secret"}"#).unwrap();
        let _ = store::put_object(
            &store,
            "l1-user:k1",
            0,
            crypto::sha256_hex(br#"{"content":"secret"}"#),
            payload,
            "2026-12-24T00:00:00Z",
            "dev-1",
        );

        let ok_app = router_with_state(AppState::with_options(store.clone(), Some(right_key), None, None));
        let (st, _, body) = send_http(
            ok_app,
            "POST",
            "/mcp",
            &[("Authorization", "Bearer admin-pat"), ("Content-Type", "application/json")],
            &json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }).to_string(),
        )
        .await;
        assert_eq!(st, 200);
        let ok_json: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(ok_json["result"], json!({}));

        let bad_app = router_with_state(AppState::with_options(store, Some(wrong_key), None, None));
        let (st, _, body) = send_http(
            bad_app,
            "POST",
            "/mcp",
            &[("Authorization", "Bearer admin-pat"), ("Content-Type", "application/json")],
            &json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }).to_string(),
        )
        .await;
        assert_eq!(st, 200);
        let bad_json: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(bad_json["error"]["code"], -32002);
    }

    #[tokio::test]
    async fn cloud_save_memory_and_forget_memory_full_lifecycle() {
        let store = Arc::new(store::open(":memory:").unwrap());
        let _ = store::bootstrap_tokens(&store, Some("pat"));
        let key = vault_key("pw");

        // Seed an auto-extracted memory in l1-auto-agg:dev-1 so we can test forgetting it.
        let agg = json!([{
            "id": "local-l1:auto-forget-1",
            "source_event_key": "ev-1",
            "memory": "旧的自动提取记忆",
            "memory_type": "fact",
            "durability": "short_term",
            "source": "claude",
            "session_id": "s1",
            "user_defined": false,
            "event_time": "2026-12-20T08:00:00Z",
            "created_at": "2026-12-20T08:00:00Z",
            "updated_at": "2026-12-20T08:00:00Z"
        }]);
        let agg_plain = serde_json::to_vec(&agg).unwrap();
        let _ = store::put_object(
            &store,
            "l1-auto-agg:dev-1",
            0,
            sha256_hex(&agg_plain),
            vault_encrypt(&key, &agg_plain).unwrap(),
            "2026-12-20T08:00:00Z",
            "dev-1",
        );

        let state = AppState::with_options(store.clone(), Some(key), None, None);
        let app = router_with_state(state.clone());
        let auth = [("Authorization", "Bearer pat"), ("Content-Type", "application/json")];

        // 1. tools/list exposes 6 tools including save_memory and forget_memory.
        let (st, _, body) = send_http(
            app.clone(),
            "POST",
            "/mcp",
            &auth,
            &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} }).to_string(),
        )
        .await;
        assert_eq!(st, 200);
        let tools_json: Value = serde_json::from_str(&body).unwrap();
        let tool_names: Vec<&str> = tools_json["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert!(tool_names.contains(&"save_memory"), "{tool_names:?}");
        assert!(tool_names.contains(&"forget_memory"), "{tool_names:?}");
        assert_eq!(tool_names.len(), 6, "{tool_names:?}");

        // 2. REST /memory/save creates l1 memory with pinned + event_time + domain.
        let (st, _, body) = send_http(
            app.clone(),
            "POST",
            "/memory/save",
            &auth,
            &json!({
                "content": "项目部署端口为 8787。",
                "memory_type": "fact",
                "scope": "l1",
                "domains": ["work"],
                "pinned": true,
                "event_time": "2026-12-22"
            })
            .to_string(),
        )
        .await;
        assert_eq!(st, 201, "{body}");
        let created: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(created["status"], "created");
        let saved_id = created["id"].as_str().unwrap().to_string();
        assert!(saved_id.starts_with("local-user-l1:"));
        assert_eq!(created["domains"], json!(["work"]));
        assert_eq!(created["pinned"], true);

        // l1 custom memory must NOT appear in rendered L3 startup context.
        let (st, _, ctx_md) = send_http(app.clone(), "GET", "/memory/context?scope=prompt&format=markdown", &auth, "").await;
        assert_eq!(st, 200);
        assert!(!ctx_md.contains("项目部署端口为 8787"), "l1 memory leaked into prompt context");

        // 3. Duplicate normalized content deduplicates.
        let (st, _, body) = send_http(
            app.clone(),
            "POST",
            "/memory/save",
            &auth,
            &json!({ "content": "项目部署端口为 8787", "scope": "l1" }).to_string(),
        )
        .await;
        assert_eq!(st, 200, "{body}");
        assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["status"], "deduplicated");

        // 4. replaces_id updates in place.
        let (st, _, body) = send_http(
            app.clone(),
            "POST",
            "/memory/save",
            &auth,
            &json!({ "content": "项目部署端口已改为 9797", "replaces_id": saved_id }).to_string(),
        )
        .await;
        assert_eq!(st, 200, "{body}");
        let updated: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(updated["status"], "updated");
        assert_eq!(updated["content"], "项目部署端口已改为 9797");

        // 5. Secret rejection blocks plaintext API keys.
        let (st, _, body) = send_http(
            app.clone(),
            "POST",
            "/memory/save",
            &auth,
            &json!({ "content": "OpenAI key is sk-1234567890abcdefghijklmnop" }).to_string(),
        )
        .await;
        assert_eq!(st, 400, "{body}");

        // 6. forget_memory on l1-user:* creates tombstone and hides it from recall.
        let (st, _, body) = send_http(
            app.clone(),
            "POST",
            "/memory/forget",
            &auth,
            &json!({ "memory_id": saved_id, "reason": "端口方案已作废" }).to_string(),
        )
        .await;
        assert_eq!(st, 200, "{body}");
        assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["status"], "forgotten");
        assert!(store::get_object(&store, &format!("l1-user:{saved_id}")).is_none());

        // 7. forget_memory on auto-extracted memory writes l1-auto:* tombstone.
        let (st, _, body) = send_http(
            app.clone(),
            "POST",
            "/memory/forget",
            &auth,
            &json!({ "memory_id": "local-l1:auto-forget-1" }).to_string(),
        )
        .await;
        assert_eq!(st, 200, "{body}");
        let (_, tombs, _) = store::all_objects_and_tombstones(&store);
        assert!(tombs.iter().any(|t| t.key == "l1-auto:local-l1:auto-forget-1"));

        // 8. Reject plaza:* forget.
        let (st, _, _) = send_http(
            app.clone(),
            "POST",
            "/memory/forget",
            &auth,
            &json!({ "memory_id": "plaza:card1:0" }).to_string(),
        )
        .await;
        assert_eq!(st, 400);

        // 9. Disabled policy blocks REST & MCP writes.
        let mut disabled_state = state;
        disabled_state.mcp_writes_enabled = false;
        let disabled_app = router_with_state(disabled_state);
        let (st, _, _) = send_http(
            disabled_app,
            "POST",
            "/memory/save",
            &auth,
            &json!({ "content": "禁止写入" }).to_string(),
        )
        .await;
        assert_eq!(st, 403);
    }

    #[tokio::test]
    async fn oauth_static_client_supports_basic_post_and_refresh_and_rejects_bad_secret() {
        let store = Arc::new(store::open(":memory:").unwrap());
        let _ = store::bootstrap_tokens(&store, Some("admin-pat"));
        let key = vault_key("pw");
        let oauth_cfg = Arc::new(OAuthConfig {
            public_url: Some("https://mcp.example.com".into()),
            passcode: None,
            static_client_id: Some("hivedock-client".into()),
            static_client_secret: Some("super-secret-xyz".into()),
        });
        let app = router_with_state(AppState::with_options(store, Some(key), None, Some(oauth_cfg)));

        // /vault/health alias works without auth.
        let (st, _, body) = send_http(app.clone(), "GET", "/vault/health", &[], "").await;
        assert_eq!(st, 200);
        assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["oauth_enabled"], true);

        // Metadata advertises basic + post auth methods.
        let (st, _, body) = send_http(app.clone(), "GET", "/.well-known/oauth-authorization-server", &[], "").await;
        assert_eq!(st, 200);
        let meta: Value = serde_json::from_str(&body).unwrap();
        let methods = meta["token_endpoint_auth_methods_supported"].as_array().unwrap();
        assert!(methods.iter().any(|m| m == "client_secret_basic"));
        assert!(methods.iter().any(|m| m == "client_secret_post"));

        // Confidential client authorize WITHOUT PKCE works (redirect_uri must be https or loopback).
        let (st, _, _) = send_http(
            app.clone(),
            "GET",
            "/oauth/authorize?response_type=code&client_id=hivedock-client&redirect_uri=https%3A%2F%2Fgemini.google.com%2Fcallback&scope=mcp&state=s1",
            &[],
            "",
        )
        .await;
        assert_eq!(st, 200);

        let form = "response_type=code&client_id=hivedock-client&redirect_uri=https%3A%2F%2Fgemini.google.com%2Fcallback&scope=mcp&state=s1&passcode=admin-pat&action=approve";
        let (st, hdrs, _) = send_http(
            app.clone(),
            "POST",
            "/oauth/authorize",
            &[("Content-Type", "application/x-www-form-urlencoded")],
            form,
        )
        .await;
        assert_eq!(st, 303);
        let loc = hdrs
            .lines()
            .find(|l| l.to_ascii_lowercase().starts_with("location:"))
            .unwrap();
        let code = loc
            .split("code=")
            .nth(1)
            .unwrap()
            .split('&')
            .next()
            .unwrap()
            .trim();

        // Wrong secret via client_secret_basic must be rejected with 401.
        let bad_basic = format!("Basic {}", b64_encode(b"hivedock-client:wrong-secret"));
        let (st, _, _) = send_http(
            app.clone(),
            "POST",
            "/oauth/token",
            &[
                ("Content-Type", "application/x-www-form-urlencoded"),
                ("Authorization", &bad_basic),
            ],
            &format!("grant_type=authorization_code&code={code}&redirect_uri=https%3A%2F%2Fgemini.google.com%2Fcallback"),
        )
        .await;
        assert_eq!(st, 401);

        // Valid secret via client_secret_basic succeeds.
        let good_basic = format!("Basic {}", b64_encode(b"hivedock-client:super-secret-xyz"));
        let (st, _, body) = send_http(
            app.clone(),
            "POST",
            "/oauth/token",
            &[
                ("Content-Type", "application/x-www-form-urlencoded"),
                ("Authorization", &good_basic),
            ],
            &format!("grant_type=authorization_code&code={code}&redirect_uri=https%3A%2F%2Fgemini.google.com%2Fcallback"),
        )
        .await;
        assert_eq!(st, 200);
        let tok: Value = serde_json::from_str(&body).unwrap();
        let refresh = tok["refresh_token"].as_str().unwrap();

        // Refresh via client_secret_post succeeds.
        let (st, _, body) = send_http(
            app.clone(),
            "POST",
            "/oauth/token",
            &[("Content-Type", "application/x-www-form-urlencoded")],
            &format!("grant_type=refresh_token&refresh_token={refresh}&client_id=hivedock-client&client_secret=super-secret-xyz"),
        )
        .await;
        assert_eq!(st, 200);
        let tok2: Value = serde_json::from_str(&body).unwrap();
        assert!(tok2["access_token"].as_str().unwrap().starts_with("voa-"));
    }

    #[tokio::test]
    async fn oauth_client_credentials_requires_pat_and_disables_caching() {
        let store = Arc::new(store::open(":memory:").unwrap());
        let _ = store::bootstrap_tokens(&store, Some("admin-pat"));
        let key = vault_key("pw");
        let oauth_cfg = Arc::new(OAuthConfig {
            public_url: Some("https://mcp.example.com".into()),
            passcode: None,
            static_client_id: Some("static-id".into()),
            static_client_secret: Some("static-secret".into()),
        });
        let app = router_with_state(AppState::with_options(
            store.clone(),
            Some(key),
            None,
            Some(oauth_cfg),
        ));

        // 1. Unauthenticated -> 401
        let (st, _, _) = send_http(app.clone(), "GET", "/oauth/client-credentials", &[], "").await;
        assert_eq!(st, 401);

        // 2. OAuth access token -> 403 insufficient_scope (PAT-only endpoint)
        let access_tok = "voa-test-scope-check";
        store::insert_oauth_token(&store, access_tok, "access", "static-id", "mcp", 3600).unwrap();
        let oauth_auth = format!("Bearer {access_tok}");
        let (st, _, _) = send_http(
            app.clone(),
            "GET",
            "/oauth/client-credentials",
            &[("Authorization", &oauth_auth)],
            "",
        )
        .await;
        assert_eq!(st, 403);

        // 3. Valid PAT -> 200 with no-store header and static credentials
        let pat_auth = "Bearer admin-pat";
        let (st, hdrs, body) = send_http(
            app,
            "GET",
            "/oauth/client-credentials",
            &[("Authorization", pat_auth)],
            "",
        )
        .await;
        assert_eq!(st, 200, "{body}");
        assert!(
            hdrs.to_ascii_lowercase().contains("cache-control: no-store"),
            "missing no-store header: {hdrs}"
        );
        let json: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(json["oauth_enabled"], true);
        assert_eq!(json["client_id"], "static-id");
        assert_eq!(json["client_secret"], "static-secret");

        // 4. OAuth disabled -> 200 with oauth_enabled=false and null credentials
        let store2 = Arc::new(store::open(":memory:").unwrap());
        let _ = store::bootstrap_tokens(&store2, Some("admin-pat"));
        let app2 = router_with_state(AppState::with_options(store2, Some(key), None, None));
        let (st, _, body) = send_http(
            app2,
            "GET",
            "/oauth/client-credentials",
            &[("Authorization", pat_auth)],
            "",
        )
        .await;
        assert_eq!(st, 200, "{body}");
        let json2: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(json2["oauth_enabled"], false);
        assert!(json2["client_id"].is_null());
        assert!(json2["client_secret"].is_null());
    }
}
