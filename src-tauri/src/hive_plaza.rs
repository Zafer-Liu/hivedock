//! 蜂巢广场账号：复用 AI 时刻（ai-moment）的账号密码登录。
//!
//! HiveDock 不保存密码，只把服务端返回的会话凭证加密后写入 app_settings。
//! 登录请求携带 `client: "hivedock"`：服务端按客户端区分会话后，网页端与
//! HiveDock 不再互相顶下线；尚未支持该字段的服务端会忽略它。
//! 设计见 docs/36-hive-plaza-design.md。

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::State;

use crate::telemetry_store::TelemetryStore;

const DEFAULT_SERVER_URL: &str = "https://ai-moment.com";
const SETTING_SERVER_URL: &str = "hive_plaza.server_url";
const SETTING_SESSION: &str = "hive_plaza.session";
const CLIENT_KIND: &str = "hivedock";
const REQUEST_TIMEOUT_SECS: u64 = 20;
const MAX_IDENTITY_CHARS: usize = 254;
const MAX_PASSWORD_BYTES: usize = 1024;
const MAX_RESPONSE_BYTES: usize = 64 * 1024;
const MAX_SERVER_MESSAGE_CHARS: usize = 200;

/// 本地保存的登录状态。`token` 是加密后的会话凭证；`server_url` 记录凭证
/// 所属服务器，更换服务器后旧凭证不会被发往新地址。
#[derive(Clone, Serialize, Deserialize)]
struct StoredSession {
    token: String,
    server_url: String,
    email: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    username: String,
    #[serde(default)]
    role: String,
    logged_in_at: String,
}

/// 前端可见的账号状态，不含任何凭证。
#[derive(Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct HivePlazaAccount {
    pub server_url: String,
    pub is_default_server: bool,
    pub signed_in: bool,
    pub email: Option<String>,
    pub display_name: Option<String>,
    pub role: Option<String>,
    pub logged_in_at: Option<String>,
    /// 本次校验发现服务端会话已失效，本地凭证已清除。
    pub session_expired: bool,
    pub register_url: String,
}

struct Profile {
    email: String,
    name: String,
    username: String,
    role: String,
}

fn server_url(store: &TelemetryStore) -> String {
    store
        .app_setting_get::<String>(SETTING_SERVER_URL)
        .and_then(|value| normalize_server_url(&value).ok())
        .unwrap_or_else(|| DEFAULT_SERVER_URL.to_string())
}

/// 只接受 HTTPS；本机调试允许 http://localhost、127.0.0.1、[::1]。
/// 规范化为 `scheme://host[:port]`，拒绝路径、查询、片段与内嵌账号。
fn normalize_server_url(raw: &str) -> Result<String, String> {
    const INVALID: &str = "服务器地址需为 https:// 开头的域名，本机调试可用 http://localhost";
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty()
        || trimmed
            .chars()
            .any(|character| character.is_control() || character.is_whitespace() || character == '\\')
    {
        return Err(INVALID.to_string());
    }
    let url = reqwest::Url::parse(trimmed).map_err(|_| INVALID.to_string())?;
    let host = url.host_str().ok_or_else(|| INVALID.to_string())?;
    let loopback = matches!(host, "localhost" | "127.0.0.1" | "[::1]");
    let scheme_allowed = url.scheme() == "https" || (url.scheme() == "http" && loopback);
    if !scheme_allowed
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(INVALID.to_string());
    }
    Ok(match url.port() {
        Some(port) => format!("{}://{host}:{port}", url.scheme()),
        None => format!("{}://{host}", url.scheme()),
    })
}

fn stored_session(store: &TelemetryStore, server: &str) -> Option<StoredSession> {
    store
        .app_setting_get::<StoredSession>(SETTING_SESSION)
        .filter(|session| session.server_url == server && !session.token.is_empty())
}

fn clear_session(store: &TelemetryStore) -> Result<(), String> {
    store.app_setting_set(SETTING_SESSION, &Value::Null)
}

/// 网络请求返回前用户可能已经重新登录：只有本地仍是同一枚凭证时才改写，
/// 避免旧请求的结果覆盖或清除新的登录状态。
fn session_unchanged(store: &TelemetryStore, token_cipher: &str) -> bool {
    store
        .app_setting_get::<StoredSession>(SETTING_SESSION)
        .is_some_and(|current| current.token == token_cipher)
}

fn display_name(session: &StoredSession) -> String {
    [&session.name, &session.username, &session.email]
        .into_iter()
        .find(|value| !value.trim().is_empty())
        .cloned()
        .unwrap_or_default()
}

fn account_view(
    server: &str,
    session: Option<&StoredSession>,
    session_expired: bool,
) -> HivePlazaAccount {
    HivePlazaAccount {
        server_url: server.to_string(),
        is_default_server: server == DEFAULT_SERVER_URL,
        signed_in: session.is_some(),
        email: session.map(|item| item.email.clone()),
        display_name: session.map(display_name),
        role: session
            .map(|item| item.role.clone())
            .filter(|role| !role.is_empty()),
        logged_in_at: session.map(|item| item.logged_in_at.clone()),
        session_expired,
        register_url: format!("{server}/?auth=register&from={CLIENT_KIND}"),
    }
}

fn http_client() -> Result<reqwest::Client, String> {
    crate::network_proxy::builder()
        .user_agent(concat!("HiveDock/", env!("CARGO_PKG_VERSION"), " hive-plaza"))
        .timeout(std::time::Duration::from_secs(REQUEST_TIMEOUT_SECS))
        // 登录请求携带密码：不跟随重定向，避免凭证被转发到其他主机。
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|error| error.to_string())
}

fn request_error(error: reqwest::Error) -> String {
    if error.is_timeout() {
        "连接广场服务超时，请检查网络后重试".into()
    } else if error.is_connect() {
        "无法连接广场服务，请检查网络或服务器地址".into()
    } else {
        format!("广场服务请求失败：{}", error.without_url())
    }
}

/// 响应体按 JSON 读取；超出上限或不是 JSON（如维护页 HTML）时返回 Null。
async fn read_json(response: reqwest::Response) -> Value {
    match response.bytes().await {
        Ok(bytes) if bytes.len() <= MAX_RESPONSE_BYTES => {
            serde_json::from_slice(&bytes).unwrap_or(Value::Null)
        }
        _ => Value::Null,
    }
}

fn text(body: &Value, key: &str) -> String {
    body.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_string()
}

/// ai-moment 的人类可读提示在 `message`（Agent 接口）或 `error`（网页接口）。
fn server_message(body: &Value) -> Option<String> {
    ["message", "error"]
        .iter()
        .find_map(|key| body.get(*key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|message| !message.is_empty())
        .map(|message| {
            message
                .chars()
                .filter(|character| !character.is_control())
                .take(MAX_SERVER_MESSAGE_CHARS)
                .collect()
        })
}

fn status_error(status: reqwest::StatusCode, body: &Value) -> String {
    if status.is_redirection() {
        return "服务器要求跳转到其他地址，请检查服务器地址是否正确".into();
    }
    if let Some(message) = server_message(body) {
        return message;
    }
    match status.as_u16() {
        401 => "账号或密码错误".into(),
        429 => "尝试次数过多，请稍后再试".into(),
        502..=504 => "广场服务暂时不可用，请稍后再试".into(),
        code => format!("广场服务返回 HTTP {code}"),
    }
}

/// 读取会话对应的账号资料；会话失效（401 或 email 为空）时返回 `Ok(None)`。
async fn fetch_profile(
    client: &reqwest::Client,
    server: &str,
    token: &str,
) -> Result<Option<Profile>, String> {
    let response = client
        .get(format!("{server}/api/auth/me"))
        .bearer_auth(token)
        .send()
        .await
        .map_err(request_error)?;
    let status = response.status();
    let body = read_json(response).await;
    if status == reqwest::StatusCode::UNAUTHORIZED {
        return Ok(None);
    }
    if !status.is_success() {
        return Err(status_error(status, &body));
    }
    let email = text(&body, "email");
    if email.is_empty() {
        return Ok(None);
    }
    Ok(Some(Profile {
        email,
        name: text(&body, "name"),
        username: text(&body, "username"),
        role: text(&body, "role"),
    }))
}

fn apply_profile(session: &mut StoredSession, profile: Profile) {
    session.email = profile.email;
    session.name = profile.name;
    session.username = profile.username;
    if !profile.role.is_empty() {
        session.role = profile.role;
    }
}

/// 本地账号状态，不发起网络请求。
#[tauri::command]
pub async fn hive_plaza_account(
    telemetry: State<'_, TelemetryStore>,
) -> Result<HivePlazaAccount, String> {
    let store = telemetry.inner();
    let server = server_url(store);
    Ok(account_view(&server, stored_session(store, &server).as_ref(), false))
}

/// 用 AI 时刻账号密码登录。密码只随本次请求发出，不写入任何存储。
#[tauri::command]
pub async fn hive_plaza_login(
    telemetry: State<'_, TelemetryStore>,
    identity: String,
    password: String,
) -> Result<HivePlazaAccount, String> {
    let identity = identity.trim().to_string();
    if identity.is_empty() || password.is_empty() {
        return Err("请输入账号和密码".into());
    }
    if identity.chars().count() > MAX_IDENTITY_CHARS || password.len() > MAX_PASSWORD_BYTES {
        return Err("账号或密码过长".into());
    }
    let store = telemetry.inner().clone();
    let server = server_url(&store);
    let client = http_client()?;
    let response = client
        .post(format!("{server}/api/auth/login"))
        .json(&json!({ "identity": identity, "password": password, "client": CLIENT_KIND }))
        .send()
        .await
        .map_err(request_error)?;
    let status = response.status();
    let body = read_json(response).await;
    if !status.is_success() {
        return Err(status_error(status, &body));
    }
    let token = text(&body, "token");
    if token.is_empty() {
        return Err("服务端没有返回登录凭证，请确认服务器地址".into());
    }
    let mut session = StoredSession {
        token: crate::llm::encrypt_api_key(&token)?,
        server_url: server.clone(),
        email: text(&body, "email"),
        name: String::new(),
        username: String::new(),
        role: text(&body, "role"),
        logged_in_at: chrono::Utc::now().to_rfc3339(),
    };
    // 昵称只用于展示：读取失败不影响登录结果。
    if let Ok(Some(profile)) = fetch_profile(&client, &server, &token).await {
        apply_profile(&mut session, profile);
    }
    if session.email.is_empty() {
        return Err("服务端没有返回账号信息，请确认服务器地址".into());
    }
    store.app_setting_set(SETTING_SESSION, &session)?;
    Ok(account_view(&server, Some(&session), false))
}

/// 向服务端校验会话并刷新昵称；会话失效时清除本地凭证。
/// 网络错误返回 Err 且保留本地登录状态，离线时不会被误判为退出。
#[tauri::command]
pub async fn hive_plaza_verify(
    telemetry: State<'_, TelemetryStore>,
) -> Result<HivePlazaAccount, String> {
    let store = telemetry.inner().clone();
    let server = server_url(&store);
    let Some(mut session) = stored_session(&store, &server) else {
        return Ok(account_view(&server, None, false));
    };
    let token_cipher = session.token.clone();
    let token = crate::llm::decrypt_api_key(&token_cipher);
    let profile = if token.is_empty() {
        None
    } else {
        let client = http_client()?;
        fetch_profile(&client, &server, &token).await?
    };
    if !session_unchanged(&store, &token_cipher) {
        let current = stored_session(&store, &server);
        return Ok(account_view(&server, current.as_ref(), false));
    }
    match profile {
        Some(profile) => {
            apply_profile(&mut session, profile);
            store.app_setting_set(SETTING_SESSION, &session)?;
            Ok(account_view(&server, Some(&session), false))
        }
        None => {
            clear_session(&store)?;
            Ok(account_view(&server, None, true))
        }
    }
}

/// 先清除本地凭证，再在后台尽力注销服务端会话：服务器不可达时界面不必
/// 等待请求超时，网络失败也不影响本地退出。
#[tauri::command]
pub async fn hive_plaza_logout(
    telemetry: State<'_, TelemetryStore>,
) -> Result<HivePlazaAccount, String> {
    let store = telemetry.inner().clone();
    let server = server_url(&store);
    let token = stored_session(&store, &server)
        .map(|session| crate::llm::decrypt_api_key(&session.token))
        .unwrap_or_default();
    clear_session(&store)?;
    if !token.is_empty() {
        if let Ok(client) = http_client() {
            let logout_url = format!("{server}/api/auth/logout");
            tauri::async_runtime::spawn(async move {
                let _ = client.post(logout_url).bearer_auth(token).send().await;
            });
        }
    }
    Ok(account_view(&server, None, false))
}

/// 修改广场服务器地址；`url` 为空时恢复默认。地址变化会退出当前账号。
#[tauri::command]
pub async fn hive_plaza_set_server(
    telemetry: State<'_, TelemetryStore>,
    url: Option<String>,
) -> Result<HivePlazaAccount, String> {
    let store = telemetry.inner().clone();
    let next = match url.as_deref().map(str::trim).filter(|value| !value.is_empty()) {
        Some(raw) => normalize_server_url(raw)?,
        None => DEFAULT_SERVER_URL.to_string(),
    };
    if next != server_url(&store) {
        clear_session(&store)?;
    }
    store.app_setting_set(SETTING_SERVER_URL, &next)?;
    Ok(account_view(&next, stored_session(&store, &next).as_ref(), false))
}

// ── 在线广场 ──────────────────────────────────────────────────────────────

/// 列表以 JSON 字符串嵌套完整卡片；普通账号响应的 64 KiB 上限不适用于它。
async fn read_catalog(mut response: reqwest::Response, limit: u32) -> Result<Value, String> {
    let max = MAX_RESPONSE_BYTES + limit as usize * (2 * crate::hive_plaza_cards::MAX_CARD_BYTES + 4096);
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(request_error)? {
        if chunk.len() > max - bytes.len() {
            return Err("广场卡片列表过大，请缩小搜索范围".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| "广场卡片列表不是有效的 JSON".into())
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct PlazaCatalogItem {
    pub id: String,
    pub title: String,
    pub summary: String,
    pub author_name: String,
    pub version: i64,
    pub content_sha256: String,
    pub created_at: String,
    pub updated_at: String,
    pub card_json: String,
    pub likes: i64,
    pub favorites: i64,
    pub comments: i64,
    pub liked: bool,
    pub favorited: bool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct PlazaCatalog {
    pub items: Vec<PlazaCatalogItem>,
    pub total: i64,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct PlazaOnlineResult {
    /// published / updated / deleted / not_found / not_signed_in
    pub status: String,
}

fn online_result(status: &str) -> PlazaOnlineResult {
    PlazaOnlineResult { status: status.to_string() }
}

/// 当前登录会话（服务器地址 + 解密后的凭证）；未登录时为空。
fn session_token(store: &TelemetryStore) -> Option<(String, String)> {
    let server = server_url(store);
    let session = stored_session(store, &server)?;
    let token = crate::llm::decrypt_api_key(&session.token);
    (!token.is_empty()).then_some((server, token))
}

/// 查询串按 RFC 3986 非保留字符编码，避免中文关键词破坏 URL。
fn encode_query(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => encoded.push(*byte as char),
            b' ' => encoded.push('+'),
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

fn catalog_item(value: &Value) -> Option<PlazaCatalogItem> {
    let id = text(value, "id");
    if id.is_empty() {
        return None;
    }
    Some(PlazaCatalogItem {
        id,
        title: text(value, "title"),
        summary: text(value, "summary"),
        author_name: text(value, "author_name"),
        version: value.get("version").and_then(Value::as_i64).unwrap_or(1),
        content_sha256: text(value, "content_sha256"),
        created_at: text(value, "created_at"),
        updated_at: text(value, "updated_at"),
        card_json: text(value, "card_json"),
        likes: value.get("likes").and_then(Value::as_i64).unwrap_or(0),
        favorites: value.get("favorites").and_then(Value::as_i64).unwrap_or(0),
        comments: value.get("comments").and_then(Value::as_i64).unwrap_or(0),
        liked: value.get("liked").and_then(Value::as_bool).unwrap_or(false),
        favorited: value.get("favorited").and_then(Value::as_bool).unwrap_or(false),
    })
}

/// 浏览在线广场；需要登录。
#[tauri::command]
pub async fn hive_plaza_online_catalog(
    telemetry: State<'_, TelemetryStore>,
    query: Option<String>,
    limit: Option<u32>,
    offset: Option<u32>,
) -> Result<PlazaCatalog, String> {
    let store = telemetry.inner().clone();
    let (server, token) = require_session(&store)?;
    let limit = limit.unwrap_or(20).clamp(1, 50);
    let offset = offset.unwrap_or(0).min(1_000_000);
    let mut url = format!("{server}/api/hive/cards?limit={limit}");
    if offset > 0 {
        url.push_str(&format!("&offset={offset}"));
    }
    if let Some(query) = query.as_deref().map(str::trim).filter(|value| !value.is_empty()) {
        url.push_str(&format!("&q={}", encode_query(query)));
    }
    let response = http_client()?
        .get(url)
        .bearer_auth(&token)
        .send()
        .await
        .map_err(request_error)?;
    let status = response.status();
    if status == reqwest::StatusCode::UNAUTHORIZED {
        return Err("登录已过期，请重新登录".into());
    }
    if status == reqwest::StatusCode::NOT_FOUND {
        return Err("广场服务尚未提供在线卡片接口，请稍后再试".into());
    }
    if !status.is_success() {
        return Err(status_error(status, &read_json(response).await));
    }
    let body = read_catalog(response, limit).await?;
    let items = body
        .get("items")
        .and_then(Value::as_array)
        .ok_or("广场响应缺少卡片列表")?
        .iter()
        .filter_map(catalog_item)
        .collect::<Vec<_>>();
    let total = body.get("total").and_then(Value::as_i64).unwrap_or(items.len() as i64);
    Ok(PlazaCatalog { items, total })
}

/// 把卡片发布到在线广场；需要登录。凭证失效时返回 not_signed_in，不自动重登。
#[tauri::command]
pub async fn hive_plaza_online_publish(
    telemetry: State<'_, TelemetryStore>,
    card_json: String,
) -> Result<PlazaOnlineResult, String> {
    let store = telemetry.inner().clone();
    let Some((server, token)) = session_token(&store) else {
        return Ok(online_result("not_signed_in"));
    };
    let card = crate::hive_plaza_cards::online_card(&card_json)?;
    let response = http_client()?
        .post(format!("{server}/api/hive/cards"))
        .bearer_auth(&token)
        .json(&card)
        .send()
        .await
        .map_err(request_error)?;
    let status = response.status();
    let body = read_json(response).await;
    if status == reqwest::StatusCode::UNAUTHORIZED {
        return Ok(online_result("not_signed_in"));
    }
    if !status.is_success() {
        return Err(status_error(status, &body));
    }
    let outcome = text(&body, "status");
    Ok(online_result(if outcome == "updated" { "updated" } else { "published" }))
}

fn valid_card_id(id: &str) -> bool {
    (3..=64).contains(&id.len())
        && id
            .chars()
            .all(|character| character.is_ascii_lowercase() || character.is_ascii_digit() || character == '-')
        && id
            .chars()
            .next()
            .is_some_and(|character| character.is_ascii_alphanumeric())
        && id
            .chars()
            .last()
            .is_some_and(|character| character.is_ascii_alphanumeric())
}

fn require_session(store: &TelemetryStore) -> Result<(String, String), String> {
    session_token(store).ok_or_else(|| "请先登录蜂巢广场账号后使用".to_string())
}

/// 删除在线广场上的卡片；只有作者本人可以删除。未登录返回 not_signed_in。
#[tauri::command]
pub async fn hive_plaza_online_delete(
    telemetry: State<'_, TelemetryStore>,
    card_id: String,
) -> Result<PlazaOnlineResult, String> {
    let card_id = card_id.trim().to_string();
    if !valid_card_id(&card_id) {
        return Err("卡片 id 无效".into());
    }
    let store = telemetry.inner().clone();
    let Some((server, token)) = session_token(&store) else {
        return Ok(online_result("not_signed_in"));
    };
    let response = http_client()?
        .delete(format!("{server}/api/hive/cards/{card_id}"))
        .bearer_auth(&token)
        .send()
        .await
        .map_err(request_error)?;
    let status = response.status();
    let body = read_json(response).await;
    if status == reqwest::StatusCode::UNAUTHORIZED {
        return Ok(online_result("not_signed_in"));
    }
    if status == reqwest::StatusCode::NOT_FOUND {
        return Ok(online_result("not_found"));
    }
    if !status.is_success() {
        return Err(status_error(status, &body));
    }
    Ok(online_result("deleted"))
}


#[derive(Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct PlazaLikeResult {
    pub likes: i64,
    pub liked: bool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct PlazaFavoriteResult {
    pub favorites: i64,
    pub favorited: bool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct PlazaComment {
    pub id: i64,
    pub author_name: String,
    pub content: String,
    pub created_at: String,
    pub mine: bool,
}

fn comment_from(value: &Value) -> Option<PlazaComment> {
    Some(PlazaComment {
        id: value.get("id").and_then(Value::as_i64)?,
        author_name: text(value, "author_name"),
        content: text(value, "content"),
        created_at: text(value, "created_at"),
        mine: value.get("mine").and_then(Value::as_bool).unwrap_or(false),
    })
}

/// 点赞或取消点赞；需要登录。
#[tauri::command]
pub async fn hive_plaza_online_like(
    telemetry: State<'_, TelemetryStore>,
    card_id: String,
    liked: bool,
) -> Result<PlazaLikeResult, String> {
    let card_id = card_id.trim().to_string();
    if !valid_card_id(&card_id) {
        return Err("卡片 id 无效".into());
    }
    let (server, token) = require_session(telemetry.inner())?;
    let client = http_client()?;
    let url = format!("{server}/api/hive/cards/{card_id}/like");
    let request = if liked { client.post(&url) } else { client.delete(&url) };
    let response = request.bearer_auth(&token).send().await.map_err(request_error)?;
    let status = response.status();
    let body = read_json(response).await;
    if status == reqwest::StatusCode::UNAUTHORIZED {
        return Err("登录已过期，请重新登录".into());
    }
    if !status.is_success() {
        return Err(status_error(status, &body));
    }
    Ok(PlazaLikeResult {
        likes: body.get("likes").and_then(Value::as_i64).unwrap_or(0),
        liked,
    })
}

/// 收藏或取消收藏；需要登录。
#[tauri::command]
pub async fn hive_plaza_online_favorite(
    telemetry: State<'_, TelemetryStore>,
    card_id: String,
    favorited: bool,
) -> Result<PlazaFavoriteResult, String> {
    let card_id = card_id.trim().to_string();
    if !valid_card_id(&card_id) {
        return Err("卡片 id 无效".into());
    }
    let (server, token) = require_session(telemetry.inner())?;
    let client = http_client()?;
    let url = format!("{server}/api/hive/cards/{card_id}/favorite");
    let request = if favorited { client.post(&url) } else { client.delete(&url) };
    let response = request.bearer_auth(&token).send().await.map_err(request_error)?;
    let status = response.status();
    let body = read_json(response).await;
    if status == reqwest::StatusCode::UNAUTHORIZED {
        return Err("登录已过期，请重新登录".into());
    }
    if !status.is_success() {
        return Err(status_error(status, &body));
    }
    Ok(PlazaFavoriteResult {
        favorites: body.get("favorites").and_then(Value::as_i64).unwrap_or(0),
        favorited,
    })
}

/// 评论列表；需要登录。
#[tauri::command]
pub async fn hive_plaza_online_comments(
    telemetry: State<'_, TelemetryStore>,
    card_id: String,
) -> Result<Vec<PlazaComment>, String> {
    let card_id = card_id.trim().to_string();
    if !valid_card_id(&card_id) {
        return Err("卡片 id 无效".into());
    }
    let (server, token) = require_session(telemetry.inner())?;
    let response = http_client()?
        .get(format!("{server}/api/hive/cards/{card_id}/comments"))
        .bearer_auth(&token)
        .send()
        .await
        .map_err(request_error)?;
    let status = response.status();
    let body = read_json(response).await;
    if status == reqwest::StatusCode::UNAUTHORIZED {
        return Err("登录已过期，请重新登录".into());
    }
    if !status.is_success() {
        return Err(status_error(status, &body));
    }
    Ok(body
        .get("comments")
        .and_then(Value::as_array)
        .map(|comments| comments.iter().filter_map(comment_from).collect())
        .unwrap_or_default())
}

/// 发表评论；需要登录。
#[tauri::command]
pub async fn hive_plaza_online_comment(
    telemetry: State<'_, TelemetryStore>,
    card_id: String,
    content: String,
) -> Result<PlazaComment, String> {
    let card_id = card_id.trim().to_string();
    if !valid_card_id(&card_id) {
        return Err("卡片 id 无效".into());
    }
    let content = content.trim().to_string();
    if content.is_empty() {
        return Err("评论不能为空".into());
    }
    if content.chars().count() > 500 {
        return Err("评论最多 500 字".into());
    }
    let (server, token) = require_session(telemetry.inner())?;
    let response = http_client()?
        .post(format!("{server}/api/hive/cards/{card_id}/comments"))
        .bearer_auth(&token)
        .json(&serde_json::json!({ "content": content }))
        .send()
        .await
        .map_err(request_error)?;
    let status = response.status();
    let body = read_json(response).await;
    if status == reqwest::StatusCode::UNAUTHORIZED {
        return Err("登录已过期，请重新登录".into());
    }
    if !status.is_success() {
        return Err(status_error(status, &body));
    }
    body.get("comment")
        .and_then(comment_from)
        .ok_or_else(|| "服务端没有返回评论内容".to_string())
}

/// 删除自己的评论；需要登录。
#[tauri::command]
pub async fn hive_plaza_online_comment_delete(
    telemetry: State<'_, TelemetryStore>,
    card_id: String,
    comment_id: i64,
) -> Result<(), String> {
    let card_id = card_id.trim().to_string();
    if !valid_card_id(&card_id) || comment_id <= 0 {
        return Err("评论参数无效".into());
    }
    let (server, token) = require_session(telemetry.inner())?;
    let response = http_client()?
        .delete(format!("{server}/api/hive/cards/{card_id}/comments/{comment_id}"))
        .bearer_auth(&token)
        .send()
        .await
        .map_err(request_error)?;
    let status = response.status();
    let body = read_json(response).await;
    if !status.is_success() {
        return Err(status_error(status, &body));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        account_view, encode_query, normalize_server_url, server_message, status_error,
        StoredSession, DEFAULT_SERVER_URL,
    };
    use serde_json::json;

    fn session(name: &str, username: &str) -> StoredSession {
        StoredSession {
            token: "cipher".into(),
            server_url: DEFAULT_SERVER_URL.into(),
            email: "user@example.com".into(),
            name: name.into(),
            username: username.into(),
            role: String::new(),
            logged_in_at: "2026-12-07T00:00:00Z".into(),
        }
    }

    #[test]
    fn server_url_accepts_https_and_loopback_http_only() {
        assert_eq!(normalize_server_url(" https://AI-Moment.com/ ").unwrap(), DEFAULT_SERVER_URL);
        assert_eq!(normalize_server_url("https://plaza.example.com:8443").unwrap(), "https://plaza.example.com:8443");
        assert_eq!(normalize_server_url("http://localhost:3000").unwrap(), "http://localhost:3000");
        assert_eq!(normalize_server_url("http://127.0.0.1:3000/").unwrap(), "http://127.0.0.1:3000");
        assert_eq!(normalize_server_url("http://[::1]:3000").unwrap(), "http://[::1]:3000");
        for rejected in [
            "",
            "http://ai-moment.com",
            "ftp://ai-moment.com",
            "https://ai-moment.com/api",
            "https://ai-moment.com/?next=1",
            "https://ai-moment.com/#login",
            "https://user:secret@ai-moment.com",
            "https://ai moment.com",
            "ai-moment.com",
        ] {
            assert!(normalize_server_url(rejected).is_err(), "{rejected} should be rejected");
        }
    }

    #[test]
    fn server_messages_prefer_readable_text_and_are_bounded() {
        assert_eq!(
            server_message(&json!({ "error": "PUBLISH_TOKEN_INVALID", "message": "令牌无效" })).as_deref(),
            Some("令牌无效")
        );
        assert_eq!(server_message(&json!({ "error": "昵称、邮箱或密码错误" })).as_deref(), Some("昵称、邮箱或密码错误"));
        assert!(server_message(&json!({ "error": "  " })).is_none());
        let long = server_message(&json!({ "error": "长\n".repeat(500) })).unwrap();
        assert!(!long.contains('\n'));
        assert_eq!(long.chars().count(), super::MAX_SERVER_MESSAGE_CHARS);
        assert_eq!(
            status_error(reqwest::StatusCode::UNAUTHORIZED, &serde_json::Value::Null),
            "账号或密码错误"
        );
        assert!(status_error(reqwest::StatusCode::MOVED_PERMANENTLY, &json!({ "error": "x" })).contains("跳转"));
    }

    #[test]
    fn query_encoding_escapes_non_ascii_and_reserved_characters() {
        assert_eq!(encode_query("写作 a/b"), "%E5%86%99%E4%BD%9C+a%2Fb");
        assert_eq!(encode_query("plain-._~"), "plain-._~");
    }

    #[test]
    fn account_view_never_exposes_the_token() {
        let signed_in = account_view(DEFAULT_SERVER_URL, Some(&session("", "zafer")), false);
        assert!(signed_in.signed_in && signed_in.is_default_server);
        assert_eq!(signed_in.display_name.as_deref(), Some("zafer"));
        assert_eq!(signed_in.register_url, "https://ai-moment.com/?auth=register&from=hivedock");
        let serialized = serde_json::to_string(&signed_in).unwrap();
        assert!(!serialized.contains("cipher"));

        let fallback = account_view(DEFAULT_SERVER_URL, Some(&session(" ", "")), false);
        assert_eq!(fallback.display_name.as_deref(), Some("user@example.com"));

        let signed_out = account_view("http://localhost:3000", None, true);
        assert!(!signed_out.signed_in && signed_out.session_expired && !signed_out.is_default_server);
        assert!(signed_out.email.is_none() && signed_out.display_name.is_none());
    }
}
