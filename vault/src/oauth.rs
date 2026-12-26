//! Single-user OAuth 2.1 authorization server for remote MCP clients:
//! - RFC 9728 Protected Resource Metadata (`/.well-known/oauth-protected-resource`)
//! - RFC 8414 Authorization Server Metadata (`/.well-known/oauth-authorization-server`)
//! - RFC 7591 Dynamic Client Registration (`POST /oauth/register`)
//! - Authorization Code + mandatory PKCE S256 (`GET/POST /oauth/authorize`)
//! - Token issuance + Refresh Token Rotation (`POST /oauth/token`)
//! - Token revocation (`POST /oauth/revoke`)

use axum::{
    extract::{Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
    Form, Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::crypto::{b64url_encode, sha256_bytes};
use crate::handlers::AppState;
use crate::store;

const CODE_TTL_SECS: i64 = 300;
const ACCESS_TOKEN_TTL_SECS: i64 = 86_400; // 24h
const REFRESH_TOKEN_TTL_SECS: i64 = 2_592_000; // 30d
const MAX_REDIRECT_URIS: usize = 10;

#[derive(Clone, Debug)]
pub struct OAuthConfig {
    pub public_url: Option<String>,
    pub passcode: Option<String>,
    pub static_client_id: Option<String>,
    pub static_client_secret: Option<String>,
}

impl OAuthConfig {
    pub fn from_env() -> Option<Self> {
        let enabled = std::env::var("VAULT_OAUTH_ENABLED")
            .ok()
            .map(|s| s.trim().to_ascii_lowercase())
            .is_some_and(|s| matches!(s.as_str(), "1" | "true" | "yes" | "on"));
        if !enabled {
            return None;
        }
        let public_url = std::env::var("VAULT_PUBLIC_URL")
            .ok()
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| !s.is_empty());
        let passcode = std::env::var("VAULT_OAUTH_PASSCODE")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let raw_id = std::env::var("VAULT_OAUTH_CLIENT_ID")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let raw_secret = std::env::var("VAULT_OAUTH_CLIENT_SECRET")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let (static_client_id, static_client_secret) = match (raw_id, raw_secret) {
            (Some(id), Some(sec)) => (Some(id), Some(sec)),
            _ => (None, None),
        };
        Some(Self {
            public_url,
            passcode,
            static_client_id,
            static_client_secret,
        })
    }

    pub fn is_static_client(&self, client_id: &str) -> bool {
        self.static_client_id.as_deref().is_some_and(|id| !client_id.is_empty() && id == client_id)
            && self.static_client_secret.is_some()
    }

    pub fn verify_static_secret(&self, secret: &str) -> bool {
        let Some(expected) = self.static_client_secret.as_deref() else {
            return false;
        };
        let a = expected.as_bytes();
        let b = secret.as_bytes();
        if a.len() != b.len() {
            return false;
        }
        let mut diff = 0u8;
        for (&x, &y) in a.iter().zip(b.iter()) {
            diff |= x ^ y;
        }
        diff == 0
    }
}

pub fn resolve_public_url(cfg: &OAuthConfig, headers: &HeaderMap) -> String {
    if let Some(ref fixed) = cfg.public_url {
        return fixed.clone();
    }
    let proto = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .map(str::trim)
        .filter(|p| matches!(*p, "http" | "https"))
        .unwrap_or("http");
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|h| !h.is_empty())
        .unwrap_or("127.0.0.1:8787");
    format!("{proto}://{host}")
}

fn rand_hex(bytes: usize) -> String {
    use rand::RngCore;
    let mut buf = vec![0u8; bytes];
    rand::thread_rng().fill_bytes(&mut buf);
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

fn html_escape(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#x27;")
}

fn url_encode_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn append_query_params(base: &str, params: &[(&str, &str)]) -> String {
    let (prefix, fragment) = match base.split_once('#') {
        Some((p, f)) => (p, Some(f)),
        None => (base, None),
    };
    let mut out = prefix.to_string();
    let mut sep = if prefix.contains('?') { '&' } else { '?' };
    for (k, v) in params {
        out.push(sep);
        out.push_str(&url_encode_component(k));
        out.push('=');
        out.push_str(&url_encode_component(v));
        sep = '&';
    }
    if let Some(frag) = fragment {
        out.push('#');
        out.push_str(frag);
    }
    out
}

fn is_valid_redirect_uri(uri: &str) -> bool {
    if uri.is_empty() || uri.len() > 2048 {
        return false;
    }
    if uri.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return false;
    }
    let Some((scheme, rest)) = uri.split_once("://") else {
        return false;
    };
    if scheme.is_empty() || rest.is_empty() {
        return false;
    }
    let lower_scheme = scheme.to_ascii_lowercase();
    if matches!(lower_scheme.as_str(), "javascript" | "data" | "vbscript" | "file" | "blob") {
        return false;
    }
    let mut chars = scheme.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphabetic() {
        return false;
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')) {
        return false;
    }
    if lower_scheme == "https" {
        return true;
    }
    if lower_scheme == "http" {
        let host_part = rest.split('/').next().unwrap_or(rest);
        let lower_host = host_part.to_ascii_lowercase();
        return lower_host == "localhost"
            || lower_host.starts_with("localhost:")
            || lower_host == "127.0.0.1"
            || lower_host.starts_with("127.0.0.1:")
            || lower_host == "[::1]"
            || lower_host.starts_with("[::1]:");
    }
    // Custom app URI scheme (e.g., mobile deep-link callback)
    true
}

fn is_valid_pkce_field(val: &str) -> bool {
    let len = val.len();
    (43..=128).contains(&len)
        && val
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~'))
}

fn verify_pkce_s256(verifier: &str, challenge: &str) -> bool {
    if !is_valid_pkce_field(verifier) {
        return false;
    }
    let digest = sha256_bytes(verifier.as_bytes());
    b64url_encode(&digest) == challenge
}

fn oauth_disabled() -> Response {
    (StatusCode::NOT_FOUND, Json(json!({ "error": "oauth_disabled" }))).into_response()
}

fn oauth_error(status: StatusCode, code: &str, desc: &str) -> Response {
    (
        status,
        Json(json!({
            "error": code,
            "error_description": desc,
        })),
    )
        .into_response()
}

pub async fn protected_resource_metadata(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    let Some(ref cfg) = state.oauth else {
        return oauth_disabled();
    };
    let base = resolve_public_url(cfg, &headers);
    Json(json!({
        "resource": format!("{base}/mcp"),
        "authorization_servers": [base],
        "bearer_methods_supported": ["header"],
        "scopes_supported": ["mcp"],
    }))
    .into_response()
}

pub async fn authorization_server_metadata(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    let Some(ref cfg) = state.oauth else {
        return oauth_disabled();
    };
    let base = resolve_public_url(cfg, &headers);
    Json(json!({
        "issuer": base,
        "authorization_endpoint": format!("{base}/oauth/authorize"),
        "token_endpoint": format!("{base}/oauth/token"),
        "registration_endpoint": format!("{base}/oauth/register"),
        "revocation_endpoint": format!("{base}/oauth/revoke"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none", "client_secret_basic", "client_secret_post"],
        "scopes_supported": ["mcp"],
    }))
    .into_response()
}

#[derive(Deserialize)]
pub struct RegisterRequest {
    #[serde(default)]
    client_name: Option<String>,
    #[serde(default)]
    redirect_uris: Vec<String>,
    #[serde(default)]
    #[allow(dead_code)]
    grant_types: Option<Vec<String>>,
    #[serde(default)]
    #[allow(dead_code)]
    response_types: Option<Vec<String>>,
    #[serde(default)]
    #[allow(dead_code)]
    token_endpoint_auth_method: Option<String>,
}

pub async fn register_client(
    State(state): State<AppState>,
    body: axum::body::Bytes,
) -> Response {
    if state.oauth.is_none() {
        return oauth_disabled();
    }
    let req: RegisterRequest = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => return oauth_error(StatusCode::BAD_REQUEST, "invalid_client_metadata", &format!("invalid JSON: {e}")),
    };
    if req.redirect_uris.is_empty() || req.redirect_uris.len() > MAX_REDIRECT_URIS {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_redirect_uri",
            "redirect_uris must contain 1 to 10 URIs",
        );
    }
    for uri in &req.redirect_uris {
        if !is_valid_redirect_uri(uri) {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_redirect_uri",
                "unsupported or unsafe redirect_uri",
            );
        }
    }
    let client_name = req
        .client_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(120).collect::<String>())
        .unwrap_or_else(|| "MCP Client".to_string());
    let client_id = format!("mcp-{}", rand_hex(12));
    if let Err(err) = store::register_oauth_client(&state.store, &client_id, &client_name, &req.redirect_uris) {
        return oauth_error(StatusCode::INTERNAL_SERVER_ERROR, "server_error", &err);
    }
    let issued_at = chrono::Utc::now().timestamp();
    (
        StatusCode::CREATED,
        Json(json!({
            "client_id": client_id,
            "client_id_issued_at": issued_at,
            "client_name": client_name,
            "redirect_uris": req.redirect_uris,
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
            "token_endpoint_auth_method": "none",
        })),
    )
        .into_response()
}

#[derive(Deserialize)]
pub struct AuthorizeParams {
    #[serde(default)]
    response_type: String,
    #[serde(default)]
    client_id: String,
    #[serde(default)]
    redirect_uri: String,
    #[serde(default)]
    code_challenge: String,
    #[serde(default)]
    code_challenge_method: String,
    #[serde(default)]
    scope: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    resource: String,
    #[serde(default)]
    passcode: String,
    #[serde(default)]
    action: String,
}

fn validate_authorize_params(state: &AppState, q: &AuthorizeParams) -> Result<String, Response> {
    if q.response_type != "code" {
        return Err(oauth_error(StatusCode::BAD_REQUEST, "unsupported_response_type", "response_type must be code"));
    }
    if state.oauth.as_ref().is_some_and(|cfg| cfg.is_static_client(&q.client_id)) {
        if !is_valid_redirect_uri(&q.redirect_uri) {
            return Err(oauth_error(StatusCode::BAD_REQUEST, "invalid_request", "unsupported or unsafe redirect_uri"));
        }
        if !q.code_challenge.is_empty()
            && (q.code_challenge_method != "S256" || !is_valid_pkce_field(&q.code_challenge))
        {
            return Err(oauth_error(StatusCode::BAD_REQUEST, "invalid_request", "PKCE S256 code_challenge is required when provided"));
        }
        return Ok("Configured MCP Client".to_string());
    }
    if q.code_challenge_method != "S256" || !is_valid_pkce_field(&q.code_challenge) {
        return Err(oauth_error(StatusCode::BAD_REQUEST, "invalid_request", "PKCE S256 code_challenge is required"));
    }
    let Some((client_name, redirect_uris)) = store::get_oauth_client(&state.store, &q.client_id) else {
        return Err(oauth_error(StatusCode::BAD_REQUEST, "invalid_client", "unknown client_id"));
    };
    if !redirect_uris.iter().any(|u| u == &q.redirect_uri) {
        return Err(oauth_error(StatusCode::BAD_REQUEST, "invalid_request", "redirect_uri does not match registered client"));
    }
    Ok(client_name)
}

fn render_consent_page(client_name: &str, q: &AuthorizeParams, error_msg: Option<&str>) -> String {
    let scope_display = if q.scope.trim().is_empty() { "mcp" } else { q.scope.trim() };
    let error_html = error_msg
        .map(|m| format!(r#"<div class="error" role="alert">{}</div>"#, html_escape(m)))
        .unwrap_or_default();
    format!(
        r#"<!DOCTYPE html>
<html lang="zh-CN">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width,initial-scale=1" />
<title>Authorize HiveDock Cloud MCP</title>
<style>
  :root {{ color-scheme: light dark; --bg:#f3f3f3; --card:#fff; --text:#1b1b1b; --muted:#616161; --border:#e5e5e5; --accent:#0067c0; --danger:#b42318; --danger-bg:#fef3f2; }}
  @media (prefers-color-scheme: dark) {{
    :root {{ --bg:#202020; --card:#272727; --text:#f5f5f5; --muted:#b8b8b8; --border:#383838; --accent:#60cdff; --danger:#f97066; --danger-bg:#3b1a18; }}
  }}
  * {{ box-sizing:border-box; font-family:"Segoe UI Variable Text","Segoe UI","Microsoft YaHei UI",system-ui,sans-serif; }}
  body {{ margin:0; min-height:100vh; display:grid; place-items:center; background:var(--bg); color:var(--text); padding:20px; }}
  .card {{ width:100%; max-width:420px; background:var(--card); border:1px solid var(--border); border-radius:12px; padding:24px; }}
  h1 {{ margin:0 0 6px; font-size:18px; font-weight:600; }}
  p {{ margin:0 0 16px; font-size:13px; color:var(--muted); line-height:1.5; }}
  dl {{ margin:0 0 16px; padding:12px; border-radius:8px; border:1px solid var(--border); font-size:12px; }}
  dt {{ color:var(--muted); margin-bottom:2px; }}
  dd {{ margin:0 0 8px; word-break:break-all; font-family:ui-monospace,Consolas,monospace; }}
  dd:last-child {{ margin-bottom:0; }}
  label {{ display:block; font-size:12px; font-weight:500; margin-bottom:6px; }}
  input[type=password] {{ width:100%; height:36px; padding:0 10px; border-radius:6px; border:1px solid var(--border); background:var(--bg); color:var(--text); font-size:14px; margin-bottom:14px; }}
  .error {{ margin-bottom:12px; padding:8px 10px; border-radius:6px; background:var(--danger-bg); color:var(--danger); font-size:12px; }}
  .actions {{ display:flex; gap:8px; }}
  button {{ flex:1; height:36px; border-radius:6px; font-size:13px; font-weight:500; cursor:pointer; border:1px solid var(--border); background:transparent; color:var(--text); }}
  button.primary {{ background:#0067c0; border-color:#0067c0; color:#fff; }}
</style>
</head>
<body>
  <main class="card">
    <h1>授权访问 HiveDock 云端记忆</h1>
    <p>以下远程 MCP 客户端请求访问您的云端记忆工具（仅限 <code>/mcp</code> 与 <code>/memory/*</code>，不可读取原始密文同步接口）。</p>
    <dl>
      <dt>客户端</dt><dd>{}</dd>
      <dt>回调地址</dt><dd>{}</dd>
      <dt>权限范围</dt><dd>{}</dd>
    </dl>
    {error_html}
    <form method="post" action="/oauth/authorize">
      <input type="hidden" name="response_type" value="{}" />
      <input type="hidden" name="client_id" value="{}" />
      <input type="hidden" name="redirect_uri" value="{}" />
      <input type="hidden" name="code_challenge" value="{}" />
      <input type="hidden" name="code_challenge_method" value="{}" />
      <input type="hidden" name="scope" value="{}" />
      <input type="hidden" name="state" value="{}" />
      <input type="hidden" name="resource" value="{}" />
      <label for="passcode">管理员口令或 Vault PAT</label>
      <input id="passcode" name="passcode" type="password" autocomplete="current-password" placeholder="输入 VAULT_OAUTH_PASSCODE 或 PAT" />
      <div class="actions">
        <button type="submit" name="action" value="deny">拒绝</button>
        <button type="submit" name="action" value="approve" class="primary">允许授权</button>
      </div>
    </form>
  </main>
</body>
</html>"#,
        html_escape(client_name),
        html_escape(&q.redirect_uri),
        html_escape(scope_display),
        html_escape(&q.response_type),
        html_escape(&q.client_id),
        html_escape(&q.redirect_uri),
        html_escape(&q.code_challenge),
        html_escape(&q.code_challenge_method),
        html_escape(scope_display),
        html_escape(&q.state),
        html_escape(&q.resource),
    )
}

pub async fn authorize_get(
    State(state): State<AppState>,
    Query(q): Query<AuthorizeParams>,
) -> Response {
    if state.oauth.is_none() {
        return oauth_disabled();
    }
    let client_name = match validate_authorize_params(&state, &q) {
        Ok(name) => name,
        Err(resp) => return resp,
    };
    Html(render_consent_page(&client_name, &q, None)).into_response()
}

pub async fn authorize_post(
    State(state): State<AppState>,
    Form(form): Form<AuthorizeParams>,
) -> Response {
    let Some(ref cfg) = state.oauth else {
        return oauth_disabled();
    };
    let client_name = match validate_authorize_params(&state, &form) {
        Ok(name) => name,
        Err(resp) => return resp,
    };
    if form.action == "deny" {
        let mut params = vec![("error", "access_denied")];
        if !form.state.is_empty() {
            params.push(("state", form.state.as_str()));
        }
        return Redirect::to(&append_query_params(&form.redirect_uri, &params)).into_response();
    }

    let provided = form.passcode.trim();
    let authorized = if !provided.is_empty() {
        if let Some(ref expected) = cfg.passcode {
            provided == expected.as_str()
        } else {
            store::check_token(&state.store, provided)
        }
    } else {
        false
    };
    if !authorized {
        return (
            StatusCode::UNAUTHORIZED,
            Html(render_consent_page(&client_name, &form, Some("口令或 PAT 不正确，请重试。"))),
        )
            .into_response();
    }

    let code = format!("voc-{}", rand_hex(24));
    let scope = if form.scope.trim().is_empty() { "mcp" } else { form.scope.trim() };
    let resource = (!form.resource.trim().is_empty()).then_some(form.resource.trim());
    if let Err(err) = store::insert_oauth_code(
        &state.store,
        &code,
        &form.client_id,
        &form.redirect_uri,
        &form.code_challenge,
        scope,
        resource,
        CODE_TTL_SECS,
    ) {
        return oauth_error(StatusCode::INTERNAL_SERVER_ERROR, "server_error", &err);
    }

    let mut params = vec![("code", code.as_str())];
    if !form.state.is_empty() {
        params.push(("state", form.state.as_str()));
    }
    Redirect::to(&append_query_params(&form.redirect_uri, &params)).into_response()
}

#[derive(Deserialize, Default)]
struct TokenParams {
    #[serde(default)]
    grant_type: String,
    #[serde(default)]
    code: String,
    #[serde(default)]
    redirect_uri: String,
    #[serde(default)]
    client_id: String,
    #[serde(default)]
    client_secret: String,
    #[serde(default)]
    code_verifier: String,
    #[serde(default)]
    refresh_token: String,
}

fn extract_basic_credentials(headers: &HeaderMap) -> Option<(String, String)> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?.trim();
    let encoded = raw
        .strip_prefix("Basic ")
        .or_else(|| raw.strip_prefix("basic "))?
        .trim();
    let decoded = crate::crypto::b64_decode(encoded)?;
    let text = std::str::from_utf8(&decoded).ok()?;
    let (id, secret) = text.split_once(':')?;
    Some((percent_decode(id), percent_decode(secret)))
}

fn parse_form_or_json<T: for<'de> Deserialize<'de>>(headers: &HeaderMap, body: &[u8]) -> Result<T, String> {
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ct.contains("application/json") || body.first().is_some_and(|b| *b == b'{') {
        serde_json::from_slice(body).map_err(|e| format!("invalid JSON: {e}"))
    } else {
        serde_urlencoded_parse(body)
    }
}

fn serde_urlencoded_parse<T: for<'de> Deserialize<'de>>(body: &[u8]) -> Result<T, String> {
    let raw = std::str::from_utf8(body).map_err(|_| "invalid UTF-8 body".to_string())?;
    let mut map = serde_json::Map::new();
    for pair in raw.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        map.insert(percent_decode(k), Value::String(percent_decode(v)));
    }
    serde_json::from_value(Value::Object(map)).map_err(|e| format!("invalid form body: {e}"))
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                    out.push((h << 4) | l);
                    i += 3;
                } else {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn issue_token_pair(state: &AppState, client_id: &str, scope: &str) -> Response {
    let access_token = format!("voa-{}", rand_hex(24));
    let refresh_token = format!("vor-{}", rand_hex(24));
    if let Err(err) = store::insert_oauth_token(
        &state.store,
        &access_token,
        "access",
        client_id,
        scope,
        ACCESS_TOKEN_TTL_SECS,
    ) {
        return oauth_error(StatusCode::INTERNAL_SERVER_ERROR, "server_error", &err);
    }
    if let Err(err) = store::insert_oauth_token(
        &state.store,
        &refresh_token,
        "refresh",
        client_id,
        scope,
        REFRESH_TOKEN_TTL_SECS,
    ) {
        return oauth_error(StatusCode::INTERNAL_SERVER_ERROR, "server_error", &err);
    }
    (
        StatusCode::OK,
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({
            "access_token": access_token,
            "token_type": "Bearer",
            "expires_in": ACCESS_TOKEN_TTL_SECS,
            "refresh_token": refresh_token,
            "scope": scope,
        })),
    )
        .into_response()
}

pub async fn token_exchange(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let Some(ref cfg) = state.oauth else {
        return oauth_disabled();
    };
    let req: TokenParams = match parse_form_or_json(&headers, &body) {
        Ok(v) => v,
        Err(e) => return oauth_error(StatusCode::BAD_REQUEST, "invalid_request", &e),
    };
    let basic = extract_basic_credentials(&headers);
    let effective_client_id = basic
        .as_ref()
        .map(|(id, _)| id.clone())
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| req.client_id.clone());
    let effective_client_secret = basic
        .as_ref()
        .map(|(_, sec)| sec.clone())
        .filter(|sec| !sec.is_empty())
        .unwrap_or_else(|| req.client_secret.clone());
    match req.grant_type.as_str() {
        "authorization_code" => {
            if req.code.is_empty() || effective_client_id.is_empty() {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "code and client_id are required",
                );
            }
            let is_static = cfg.is_static_client(&effective_client_id);
            if is_static && !cfg.verify_static_secret(&effective_client_secret) {
                return oauth_error(StatusCode::UNAUTHORIZED, "invalid_client", "invalid client_secret");
            }
            let Some(rec) = store::consume_oauth_code(&state.store, &req.code) else {
                return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant", "invalid or expired authorization code");
            };
            if rec.client_id != effective_client_id {
                return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant", "client_id mismatch");
            }
            if !req.redirect_uri.is_empty() && rec.redirect_uri != req.redirect_uri {
                return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant", "redirect_uri mismatch");
            }
            if is_static {
                if !rec.code_challenge.is_empty() && !verify_pkce_s256(&req.code_verifier, &rec.code_challenge) {
                    return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant", "PKCE verification failed");
                }
            } else if req.code_verifier.is_empty() || !verify_pkce_s256(&req.code_verifier, &rec.code_challenge) {
                return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant", "PKCE verification failed");
            }
            issue_token_pair(&state, &rec.client_id, &rec.scope)
        }
        "refresh_token" => {
            if req.refresh_token.is_empty() {
                return oauth_error(StatusCode::BAD_REQUEST, "invalid_request", "refresh_token is required");
            }
            let Some((client_id, scope)) = store::consume_oauth_refresh_token(&state.store, &req.refresh_token) else {
                return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant", "invalid or expired refresh token");
            };
            if !effective_client_id.is_empty() && effective_client_id != client_id {
                return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant", "client_id mismatch");
            }
            if cfg.is_static_client(&client_id) && !cfg.verify_static_secret(&effective_client_secret) {
                return oauth_error(StatusCode::UNAUTHORIZED, "invalid_client", "invalid client_secret");
            }
            issue_token_pair(&state, &client_id, &scope)
        }
        _ => oauth_error(
            StatusCode::BAD_REQUEST,
            "unsupported_grant_type",
            "supported grant_types: authorization_code, refresh_token",
        ),
    }
}

#[derive(Deserialize, Default)]
struct RevokeParams {
    #[serde(default)]
    token: String,
}

pub async fn revoke_token(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if state.oauth.is_none() {
        return oauth_disabled();
    }
    if let Ok(req) = parse_form_or_json::<RevokeParams>(&headers, &body) {
        if !req.token.is_empty() {
            store::revoke_oauth_token(&state.store, &req.token);
        }
    }
    StatusCode::OK.into_response()
}
