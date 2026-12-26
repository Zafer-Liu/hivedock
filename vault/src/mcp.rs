//! Streamable HTTP Remote MCP endpoint (`POST /mcp`, `GET /mcp`, `DELETE /mcp`).

use crate::handlers::AppState;
use crate::memory_view::{self, ContextScope};
use axum::{
    extract::State,
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};

const DEFAULT_PROTOCOL_VERSION: &str = "2025-03-26";
const SERVER_NAME: &str = "hivedock-memory-cloud";

fn tool(name: &str, description: &str, input_schema: Value) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": input_schema,
    })
}

fn tool_definitions() -> Vec<Value> {
    vec![
        tool(
            "get_session_context",
            "Get the rendered HiveDock startup context (topics, published L3 Profile, user-defined durable memories, and rolling L2 working memory). Recommended at the start of a new mobile conversation.",
            json!({
                "type": "object",
                "properties": {
                    "scope": {
                        "type": "string",
                        "enum": ["full", "session_start", "prompt"],
                        "default": "full",
                        "description": "full/session_start include L3 + L2; prompt includes L3 and durable user-defined constraints only."
                    }
                },
                "additionalProperties": false
            }),
        ),
        tool(
            "get_user_profile",
            "Get the stable user preferences and constraints distilled by HiveDock (L3 Profile).",
            json!({ "type": "object", "properties": {}, "additionalProperties": false }),
        ),
        tool(
            "list_memory_domains",
            "List the real memory domains available for scoped recall, including their stable ids and live L1 memory counts.",
            json!({ "type": "object", "properties": {}, "additionalProperties": false }),
        ),
        tool(
            "recall_memory",
            "Search synced L1 memories using two orthogonal filters: `domains` narrows by topic (Where; user/MCP-written memories are softly kept in auto mode so they are never silently dropped), and `memory_types` narrows by knowledge kind (What: fact, decision, constraint, preference, open_item, summary). User-written and pinned memories always rank above auto-extracted summaries. Optional date_from/date_to (YYYY-MM-DD or RFC3339, inclusive UTC) filter by date; omit query to browse chronologically (newest-first).",
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Optional keywords or question. Omit or leave empty to browse matching memories chronologically (newest-first), optionally filtered by date_from/date_to, domains, or memory_types." },
                    "date_from": { "type": "string", "description": "Optional inclusive start date/time (YYYY-MM-DD or RFC3339)." },
                    "date_to": { "type": "string", "description": "Optional inclusive end date/time (YYYY-MM-DD or RFC3339)." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50, "default": 6 },
                    "domains": { "type": "array", "items": { "type": "string" }, "minItems": 1, "maxItems": 2, "uniqueItems": true, "description": "Optional explicit topic/domain ids (Where)." },
                    "domain_mode": { "type": "string", "enum": ["auto", "manual", "off"], "default": "auto" },
                    "memory_types": {
                        "type": "array",
                        "items": { "type": "string", "enum": ["fact", "decision", "constraint", "preference", "open_item", "summary"] },
                        "minItems": 1,
                        "maxItems": 6,
                        "uniqueItems": true,
                        "description": "Optional knowledge-type filter (What, orthogonal to domains)."
                    }
                },
                "additionalProperties": false
            }),
        ),
        tool(
            "save_memory",
            "Persist a concise, self-contained memory into Cloud Memory Vault. Call this ONLY when the user explicitly asks you to remember something or states a durable preference, rule, decision, or fact. Never store plaintext secrets or raw chat transcripts. Types `constraint` and `preference` default to scope=l3 (always-injected) and pinned=true; other types default to scope=l1 (high-priority on-demand recall) and pinned=false. Pass replaces_id to update an existing memory. Changes sync back to desktop HiveDock automatically.",
            json!({
                "type": "object",
                "properties": {
                    "content": { "type": "string", "minLength": 1, "maxLength": 2000, "description": "Concise, self-contained memory text to remember." },
                    "memory_type": {
                        "type": "string",
                        "enum": ["fact", "decision", "constraint", "preference", "open_item"],
                        "default": "fact"
                    },
                    "scope": {
                        "type": "string",
                        "enum": ["l1", "l2", "l3"],
                        "description": "Defaults to l3 (always-injected) for constraint/preference, l1 (on-demand durable facts) for other types, or l2 for near-term working memory."
                    },
                    "domains": {
                        "type": "array",
                        "items": { "type": "string" },
                        "minItems": 1,
                        "maxItems": 2,
                        "uniqueItems": true
                    },
                    "pinned": { "type": "boolean", "description": "Defaults to true for constraint/preference, false otherwise." },
                    "event_time": { "type": "string", "description": "Optional event date/time (YYYY-MM-DD or RFC3339)." },
                    "replaces_id": { "type": "string", "description": "Optional existing user/MCP memory id to update in place." }
                },
                "required": ["content"],
                "additionalProperties": false
            }),
        ),
        tool(
            "forget_memory",
            "Delete/forget a specific memory from Cloud Memory Vault and propagate the deletion to desktop HiveDock. Call ONLY when the user explicitly asks to forget a memory whose exact memory_id was retrieved via recall_memory.",
            json!({
                "type": "object",
                "properties": {
                    "memory_id": { "type": "string", "minLength": 1, "maxLength": 512 },
                    "reason": { "type": "string", "maxLength": 500 }
                },
                "required": ["memory_id"],
                "additionalProperties": false
            }),
        ),
    ]
}

fn error_response(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn tool_result(value: Value, is_error: bool) -> Value {
    json!({
        "content": [{ "type": "text", "text": value.to_string() }],
        "isError": is_error,
    })
}

async fn handle_single(
    state: &AppState,
    request: Value,
    req_headers: &HeaderMap,
) -> (Option<Value>, Option<String>) {
    let id = request.get("id").cloned();
    let method = request.get("method").and_then(Value::as_str).unwrap_or("");
    if method.starts_with("notifications/") || id.is_none() {
        return (None, None);
    }
    let id = id.unwrap_or(Value::Null);
    let started = std::time::Instant::now();
    let Some((key, from_server)) = state.resolve_key(req_headers) else {
        crate::log_warn("mcp", &format!("method={method} ok=false err=missing_key ms={}", started.elapsed().as_millis()));
        return (
            Some(error_response(
                id,
                -32001,
                "cloud decryption key unavailable: set VAULT_SYNC_PASSWORD on server or pass X-Vault-Key header",
            )),
            None,
        );
    };

    let mut session_id_out: Option<String> = None;
    let body = match method {
        "initialize" => {
            let version = request
                .get("params")
                .and_then(|p| p.get("protocolVersion"))
                .and_then(Value::as_str)
                .unwrap_or(DEFAULT_PROTOCOL_VERSION);
            let instructions = match state.memory_index(&key, from_server) {
                Ok(idx) => idx.render_context(ContextScope::Full),
                Err(err) => return (Some(error_response(id, -32002, &err)), None),
            };
            let mut raw = [0u8; 16];
            {
                use rand::RngCore;
                rand::thread_rng().fill_bytes(&mut raw);
            }
            session_id_out = Some(raw.iter().map(|b| format!("{b:02x}")).collect());
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": version,
                    "capabilities": { "tools": { "listChanged": false } },
                    "serverInfo": { "name": SERVER_NAME, "version": env!("CARGO_PKG_VERSION") },
                    "instructions": instructions,
                }
            })
        }
        "ping" => match state.memory_index(&key, from_server) {
            Ok(_) => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
            Err(err) => error_response(id, -32002, &err),
        },
        "tools/list" => json!({ "jsonrpc": "2.0", "id": id, "result": { "tools": tool_definitions() } }),
        "tools/call" => {
            let params = request.get("params").unwrap_or(&Value::Null);
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            let outcome: Result<Value, String> = match name {
                "get_session_context" => state.memory_index(&key, from_server).map(|idx| {
                    let scope = ContextScope::parse(args.get("scope").and_then(Value::as_str));
                    json!({
                        "scope": args.get("scope").and_then(Value::as_str).unwrap_or("full"),
                        "revision": idx.revision,
                        "context": idx.render_context(scope),
                    })
                }),
                "get_user_profile" => state.memory_index(&key, from_server).map(|idx| {
                    json!({ "profile": idx.profile(), "revision": idx.revision })
                }),
                "list_memory_domains" => state.memory_index(&key, from_server).map(|idx| {
                    json!({ "domains": idx.domains(), "revision": idx.revision })
                }),
                "recall_memory" => match state.memory_index(&key, from_server) {
                    Ok(idx) => idx.recall_hybrid(&args, state.semantic.as_deref()).await,
                    Err(err) => Err(err),
                },
                "save_memory" | "save_user_memory" => {
                    if !state.writes_enabled() {
                        Err("云端 MCP 写入功能已通过 VAULT_MCP_WRITE_POLICY=disabled 关闭".into())
                    } else if let Err(err) = state.check_write_rate_limit() {
                        Err(err)
                    } else {
                        let legacy = name == "save_user_memory";
                        match state.memory_index(&key, from_server) {
                            Ok(idx) => {
                                let result = memory_view::save_memory(&state.store, &key, &idx, &args, legacy);
                                if result.is_ok() {
                                    state.invalidate_cache();
                                    state.notify_upstream_push();
                                }
                                result
                            }
                            Err(err) => Err(err),
                        }
                    }
                }
                "forget_memory" => {
                    if !state.writes_enabled() {
                        Err("云端 MCP 写入/遗忘功能已通过 VAULT_MCP_WRITE_POLICY=disabled 关闭".into())
                    } else if let Err(err) = state.check_write_rate_limit() {
                        Err(err)
                    } else {
                        match state.memory_index(&key, from_server) {
                            Ok(idx) => {
                                let result = memory_view::forget_memory(&state.store, &idx, &args);
                                if result.is_ok() {
                                    state.invalidate_cache();
                                    state.notify_upstream_push();
                                }
                                result
                            }
                            Err(err) => Err(err),
                        }
                    }
                }
                other => Err(format!("未知 MCP 工具：{other}")),
            };
            let result = match outcome {
                Ok(value) => {
                    let ms = started.elapsed().as_millis();
                    let extra = match name {
                        "recall_memory" => {
                            let mode = value["retrieval"]["mode"].as_str().unwrap_or("-");
                            let count = value["memories"].as_array().map(|a| a.len()).unwrap_or(0);
                            let fb = value["retrieval"]["semantic_fallback"].as_str().unwrap_or("-");
                            format!(" mode={mode} count={count} fallback={fb}")
                        }
                        "save_memory" | "save_user_memory" => {
                            format!(
                                " status={} id={} scope={} pinned={}",
                                value["status"].as_str().unwrap_or("-"),
                                value["id"].as_str().unwrap_or("-"),
                                value["scope"].as_str().unwrap_or("-"),
                                value["pinned"].as_bool().unwrap_or(false)
                            )
                        }
                        "forget_memory" => {
                            format!(
                                " status={} id={}",
                                value["status"].as_str().unwrap_or("-"),
                                value["memory_id"].as_str().or_else(|| value["id"].as_str()).unwrap_or("-")
                            )
                        }
                        "list_memory_domains" => {
                            format!(" count={}", value["domains"].as_array().map(|a| a.len()).unwrap_or(0))
                        }
                        _ => String::new(),
                    };
                    crate::log_info("mcp", &format!("method=tools/call tool={name} ok=true ms={ms}{extra}"));
                    tool_result(value, false)
                }
                Err(err) => {
                    let ms = started.elapsed().as_millis();
                    crate::log_warn("mcp", &format!("method=tools/call tool={name} ok=false ms={ms} err={err}"));
                    tool_result(json!({ "error": err }), true)
                }
            };
            json!({ "jsonrpc": "2.0", "id": id, "result": result })
        }
        _ => error_response(id, -32601, "method not found"),
    };
    if method != "tools/call" {
        let ok = body.get("error").is_none();
        let ms = started.elapsed().as_millis();
        crate::log_info("mcp", &format!("method={method} ok={ok} ms={ms}"));
    }
    (Some(body), session_id_out)
}

pub async fn mcp_post(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let parsed: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(error_response(Value::Null, -32700, &format!("parse error: {e}"))),
            )
                .into_response();
        }
    };

    if let Value::Array(items) = parsed {
        let mut responses = Vec::new();
        let mut session_id = None;
        for item in items {
            let (resp, sid) = handle_single(&state, item, &headers).await;
            if sid.is_some() {
                session_id = sid;
            }
            if let Some(r) = resp {
                responses.push(r);
            }
        }
        if responses.is_empty() {
            return StatusCode::ACCEPTED.into_response();
        }
        let mut res = Json(Value::Array(responses)).into_response();
        if let Some(sid) = session_id {
            if let Ok(hv) = HeaderValue::from_str(&sid) {
                res.headers_mut().insert("mcp-session-id", hv);
            }
        }
        return res;
    }

    let (resp, session_id) = handle_single(&state, parsed, &headers).await;
    let Some(payload) = resp else {
        return StatusCode::ACCEPTED.into_response();
    };
    let mut res = Json(payload).into_response();
    if let Some(sid) = session_id {
        if let Ok(hv) = HeaderValue::from_str(&sid) {
            res.headers_mut().insert("mcp-session-id", hv);
        }
    }
    res
}

pub async fn mcp_get() -> Response {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        [(header::ALLOW, "POST, DELETE, OPTIONS")],
        "SSE stream not supported; use POST /mcp with Streamable HTTP",
    )
        .into_response()
}

pub async fn mcp_delete() -> Response {
    StatusCode::NO_CONTENT.into_response()
}
