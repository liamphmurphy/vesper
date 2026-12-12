//! MCP proxy endpoints mounted alongside `/mcp`:
//! - `/mcp/connectors/{slug}`: dispatches `app_<slug>` to the Custom App MCP
//!   server handler (`custom_app_mcp.go`) and all other slugs to the upstream
//!   Connector MCP proxy (`connectors.go`).
//! - `/mcp/connectors/vesper_secrets`: serves `list_secrets` and `http_request`
//!   with host-side secret injection, SSRF protection, approval gating, response
//!   redaction, and call auditing (`secrets.go`).

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use uuid::Uuid;
use vesper_comms::connectors::{KIND_DESKTOP_STDIO, KIND_REMOTE_HTTP};
use vesper_core::httpclient::{SafeClientOptions, SafeHttpError, safe_client};
use vesper_db::models::Connector as DbConnector;
use vesper_customapps::customapps::{
    McpCallContext, McpServerApp, Service as CustomAppsService, TOOL_SCOPE_APP_ONLY, valid_slug,
};
use vesper_harness::agentdef::{CUSTOM_APP_MCP_PREFIX, SECRETS_MCP_NAME};
use vesper_runner::agents::tokens::Caller;
use vesper_runner::runs::chat_personas::chat_speaker_id;
use vesper_runner::runs::coordinator::sync_coordinator_child_state;
use vesper_runner::store::chat as chat_store;
use vesper_runner::store::chat_spaces::get_chat_space_by_id;
use vesper_runner::store::models::{ChatSession, Connector};
use vesper_runner::store::runs as run_store;
use vesper_runner::store::workflows as wf_store;

use crate::Deps;
use crate::tools::workflow_step_has_web;
use crate::transport::{
    MCP_PROTOCOL_VERSION, authenticate, json_response, jsonrpc_err, jsonrpc_ok,
};

const APPROVAL_WAIT: Duration = Duration::from_secs(30 * 60);
const APPROVAL_POLL_INTERVAL: Duration = Duration::from_secs(1);
const MAX_PENDING_SECRET_APPROVALS: i64 = 3;
const MAX_SECRET_RESPONSE_BYTES: usize = 1 << 20;
const UPSTREAM_CONNECTOR_TIMEOUT: Duration = Duration::from_secs(5 * 60);

const LIST_SECRETS_DESC: &str = "The person's API secrets you may use: each one's handle, the hosts it may be sent to, how it's sent, and whether reads (GET, HEAD) and writes (other methods) run, ask the person, or are off. You never see a value.";
const HTTP_REQUEST_DESC: &str = "Make an HTTPS request with one of the person's secrets. Name it by handle; Vesper adds the value where the person configured it and sends the request, but only to the secret's allowed hosts. Requests set to ask wait for the person's approval. Any copy of the value in the response comes back as ‹handle›. If a request is denied or blocked, don't retry it; tell the person.";

const RESERVED_SECRET_HEADERS: &[&str] = &[
    "host",
    "cookie",
    "content-length",
    "content-type",
    "transfer-encoding",
    "connection",
    "proxy-authorization",
    "te",
    "upgrade",
    "authorization",
];

// ---------------------------------------------------------------------------
// Optional pluggable connector caller extension
// ---------------------------------------------------------------------------

/// Optional hook allowing `vesper-http` / `bins/vesper` to supply a custom
/// upstream MCP connector caller (e.g. with OAuth token refresh). When absent,
/// [`proxy`] performs direct Streamable HTTP JSON-RPC 2.0 `tools/call` against
/// `connector.url` using the stored bearer token decrypted via [`SecretBox`].
pub trait ConnectorCallProvider: Send + Sync {
    fn call_connector_tool<'a>(
        &'a self,
        connector: &'a Connector,
        tool: &'a str,
        args: Value,
    ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + Send + 'a>>;
}

/// Concrete wrapper stored in [`Deps`] extensions for [`ConnectorCallProvider`].
#[derive(Clone)]
pub struct ConnectorCallExtension(pub Arc<dyn ConnectorCallProvider>);

// ---------------------------------------------------------------------------
// Shared JSON-RPC 2.0 helpers
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct ProxyRpcRequest {
    jsonrpc: String,
    #[serde(default)]
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Debug, Deserialize)]
struct ProxyCallParams {
    name: String,
    #[serde(default)]
    arguments: Value,
}

fn tool_error_result(msg: impl Into<String>) -> Value {
    json!({
        "content": [{ "type": "text", "text": msg.into() }],
        "isError": true,
    })
}

fn tool_text_result(text: impl Into<String>) -> Value {
    json!({
        "content": [{ "type": "text", "text": text.into() }],
    })
}

fn parse_rpc_body(body: &Bytes) -> Result<Value, Response> {
    serde_json::from_slice(body).map_err(|err| {
        json_response(
            StatusCode::BAD_REQUEST,
            jsonrpc_err(Value::Null, -32700, format!("parse error: {err}")),
        )
    })
}

async fn run_rpc_envelope<F, Fut>(body: &Bytes, handle_one: F) -> Response
where
    F: Fn(ProxyRpcRequest) -> Fut,
    Fut: Future<Output = Option<Value>>,
{
    let parsed = match parse_rpc_body(body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };

    match parsed {
        Value::Object(_) => match serde_json::from_value::<ProxyRpcRequest>(parsed) {
            Ok(req) => {
                if req.jsonrpc != "2.0" {
                    return json_response(
                        StatusCode::OK,
                        jsonrpc_err(
                            req.id.unwrap_or(Value::Null),
                            -32600,
                            "invalid jsonrpc version",
                        ),
                    );
                }
                match handle_one(req).await {
                    Some(reply) => json_response(StatusCode::OK, reply),
                    None => StatusCode::ACCEPTED.into_response(),
                }
            }
            Err(_) => json_response(
                StatusCode::OK,
                jsonrpc_err(Value::Null, -32600, "invalid request"),
            ),
        },
        Value::Array(items) => {
            if items.is_empty() {
                return json_response(
                    StatusCode::BAD_REQUEST,
                    jsonrpc_err(Value::Null, -32600, "invalid request: empty batch"),
                );
            }
            let mut replies = Vec::with_capacity(items.len());
            for raw in items {
                match serde_json::from_value::<ProxyRpcRequest>(raw) {
                    Ok(req) => {
                        if req.jsonrpc != "2.0" {
                            replies.push(jsonrpc_err(
                                req.id.unwrap_or(Value::Null),
                                -32600,
                                "invalid jsonrpc version",
                            ));
                        } else if let Some(reply) = handle_one(req).await {
                            replies.push(reply);
                        }
                    }
                    Err(_) => {
                        replies.push(jsonrpc_err(Value::Null, -32600, "invalid request"));
                    }
                }
            }
            if replies.is_empty() {
                StatusCode::ACCEPTED.into_response()
            } else {
                json_response(StatusCode::OK, Value::Array(replies))
            }
        }
        _ => json_response(
            StatusCode::BAD_REQUEST,
            jsonrpc_err(Value::Null, -32600, "invalid request"),
        ),
    }
}

fn initialize_payload(server_name: &str, version: &str) -> Value {
    json!({
        "protocolVersion": MCP_PROTOCOL_VERSION,
        "capabilities": { "tools": {} },
        "serverInfo": {
            "name": server_name,
            "version": version,
        },
    })
}

async fn await_approval_decision<F, Fut, E, EFut>(poll_state: F, on_expire: E) -> Option<String>
where
    F: Fn() -> Fut,
    Fut: Future<Output = Result<String, sqlx::Error>>,
    E: FnOnce() -> EFut,
    EFut: Future<Output = ()>,
{
    let deadline = tokio::time::Instant::now() + APPROVAL_WAIT;
    let mut ticker = tokio::time::interval(APPROVAL_POLL_INTERVAL);
    ticker.tick().await;
    loop {
        tokio::select! {
            () = tokio::time::sleep_until(deadline) => {
                on_expire().await;
                return Some("The person didn't approve this in time. Tell them it's still needed.".to_owned());
            }
            _ = ticker.tick() => {
                if let Ok(state) = poll_state().await {
                    match state.as_str() {
                        "allowed" => return None,
                        "denied" => return Some("The person denied this. Don't try it again.".to_owned()),
                        "expired" => return Some("This approval expired.".to_owned()),
                        _ => {}
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Route entrypoints
// ---------------------------------------------------------------------------

/// `POST /mcp/connectors/{slug}` — dispatches `app_<slug>` to the Custom App
/// MCP handler and all other slugs to the upstream connector MCP proxy.
pub(crate) async fn connector_or_app_mcp_post(
    State(deps): State<Deps>,
    Path(slug): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let caller = match authenticate(&deps, &headers, false).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    if slug.starts_with(CUSTOM_APP_MCP_PREFIX) {
        handle_custom_app_mcp(&deps, &caller, &slug, &body).await
    } else {
        handle_connector_mcp(&deps, &caller, &slug, &body).await
    }
}

/// `POST /mcp/connectors/vesper_secrets` — serves `list_secrets` and
/// `http_request` with host-side secret injection.
pub(crate) async fn secrets_mcp_post(
    State(deps): State<Deps>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let caller = match authenticate(&deps, &headers, false).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    handle_secrets_mcp(&deps, &caller, &body).await
}

// ---------------------------------------------------------------------------
// 1. Custom App MCP handler (`custom_app_mcp.go`)
// ---------------------------------------------------------------------------

struct CustomAppRunScope {
    workspace_id: Uuid,
    user_id: Uuid,
    chat: Option<ChatSession>,
}

async fn resolve_custom_app_for_mcp(
    deps: &Deps,
    caller: &Caller,
    raw_slug: &str,
) -> Option<(Arc<CustomAppsService>, McpServerApp, CustomAppRunScope)> {
    let svc = Arc::clone(&deps.services.custom_apps);
    let run_id = caller.run_id?;
    let stripped = raw_slug.trim().strip_prefix(CUSTOM_APP_MCP_PREFIX)?;
    let slug = valid_slug(stripped).ok()?;

    let scope = match chat_store::chat_session_for_run(&deps.pool, Some(run_id)).await {
        Ok(Some(chat)) => CustomAppRunScope {
            workspace_id: chat.workspace_id,
            user_id: chat.created_by,
            chat: Some(chat),
        },
        Ok(None) => {
            let wf_run = wf_store::workflow_run_for_agent_run(&deps.pool, Some(run_id))
                .await
                .ok()??;
            if wf_run.untrusted_input {
                return None;
            }
            let agent_run = run_store::get_run(&deps.pool, run_id, wf_run.workspace_id)
                .await
                .ok()??;
            if workflow_step_has_web(&agent_run) {
                return None;
            }
            CustomAppRunScope {
                workspace_id: wf_run.workspace_id,
                user_id: wf_run.user_id,
                chat: None,
            }
        }
        Err(_) => return None,
    };

    let app = svc
        .get_mcp_server(scope.workspace_id, scope.user_id, &slug)
        .await
        .ok()?;
    if app.bundle_mcp_js.trim().is_empty() {
        return None;
    }

    if app.manifest.tool_scope == TOOL_SCOPE_APP_ONLY {
        let chat = scope.chat.as_ref()?;
        let space_id = chat.space_id?;
        let sp = get_chat_space_by_id(&deps.pool, space_id).await.ok()??;
        let expected_app = format!("custom:{}", app.slug);
        if sp.user_id != scope.user_id || sp.app.as_deref() != Some(expected_app.as_str()) {
            return None;
        }
    }

    Some((svc, app, scope))
}

async fn handle_custom_app_mcp(
    deps: &Deps,
    caller: &Caller,
    raw_slug: &str,
    body: &Bytes,
) -> Response {
    let Some((svc, app, _scope)) = resolve_custom_app_for_mcp(deps, caller, raw_slug).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let server_name = format!("{CUSTOM_APP_MCP_PREFIX}{}", app.slug);
    let version = deps.version.as_ref();

    run_rpc_envelope(body, |req| {
        let svc = Arc::clone(&svc);
        let app = app.clone();
        let server_name = server_name.clone();
        async move {
            let id = req.id?;
            let reply = match req.method.as_str() {
                "initialize" => jsonrpc_ok(id, initialize_payload(&server_name, version)),
                "notifications/initialized" | "ping" => jsonrpc_ok(id, json!({})),
                "tools/list" => {
                    let tools: Vec<Value> = app
                        .tools
                        .iter()
                        .map(|t| {
                            let schema = if t.input_schema.get("type").and_then(Value::as_str)
                                == Some("object")
                            {
                                Value::Object(t.input_schema.clone())
                            } else {
                                json!({ "type": "object", "properties": {} })
                            };
                            json!({
                                "name": t.name,
                                "description": t.description,
                                "inputSchema": schema,
                            })
                        })
                        .collect();
                    jsonrpc_ok(id, json!({ "tools": tools }))
                }
                "tools/call" => {
                    let call: ProxyCallParams = match serde_json::from_value(req.params) {
                        Ok(p) => p,
                        Err(err) => {
                            return Some(jsonrpc_err(id, -32602, format!("invalid params: {err}")));
                        }
                    };
                    let args_map = match call.arguments {
                        Value::Null => Map::new(),
                        Value::Object(m) => m,
                        _ => {
                            return Some(jsonrpc_ok(
                                id,
                                tool_error_result("invalid arguments JSON"),
                            ));
                        }
                    };
                    let opts = McpCallContext {
                        interactive: false,
                        ..McpCallContext::default()
                    };
                    match svc.call_mcp_tool(&app, &call.name, args_map, opts).await {
                        Ok(Value::String(s)) => jsonrpc_ok(id, tool_text_result(s)),
                        Ok(val) => {
                            let text = serde_json::to_string(&val).unwrap_or_default();
                            jsonrpc_ok(id, tool_text_result(text))
                        }
                        Err(err) => jsonrpc_ok(id, tool_error_result(err.to_string())),
                    }
                }
                other => jsonrpc_err(id, -32601, format!("method not found: {other}")),
            };
            Some(reply)
        }
    })
    .await
}

// ---------------------------------------------------------------------------
// 2. Upstream Connector MCP proxy (`connectors.go`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
struct ConnectorToolSpec {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    input_schema: Value,
    #[serde(default)]
    policy: String,
}

fn decode_connector_tools(conn: &Connector) -> Vec<ConnectorToolSpec> {
    serde_json::from_value(conn.tools.clone()).unwrap_or_default()
}

fn runner_to_db_connector(c: &Connector) -> DbConnector {
    DbConnector {
        id: c.id,
        workspace_id: c.workspace_id,
        user_id: c.user_id,
        name: c.name.clone(),
        slug: c.slug.clone(),
        url: c.url.clone(),
        auth_kind: c.auth_kind.clone(),
        status: c.status.clone(),
        last_error: c.last_error.clone(),
        last_checked_at: c.last_checked_at,
        tools: c.tools.clone(),
        cred_nonce: c.cred_nonce.clone(),
        cred_ciphertext: c.cred_ciphertext.clone(),
        oauth: c.oauth.clone(),
        oauth_state: c.oauth_state.clone(),
        revision: c.revision,
        created_at: c.created_at,
        updated_at: c.updated_at,
        kind: c.kind.clone(),
        source_type: c.source_type.clone(),
        launch_spec: c.launch_spec.clone(),
        space_ids: c.space_ids.clone(),
        custom_app_id: c.custom_app_id,
        bundle_version: c.bundle_version,
        bundle_sha256: c.bundle_sha256.clone(),
        host_device_id: c.host_device_id.clone(),
        host_name: c.host_name.clone(),
    }
}

fn desktop_host_online(deps: &Deps, conn: &Connector) -> bool {
    deps.services
        .connectors
        .as_ref()
        .and_then(|svc| {
            svc.desktop_bridge.is_host_online(
                conn.workspace_id,
                conn.user_id,
                &conn.host_device_id,
            )
        })
        .is_some()
}

fn desktop_host_label(conn: &Connector) -> &str {
    let trimmed = conn.host_name.trim();
    if trimmed.is_empty() {
        "desktop"
    } else {
        trimmed
    }
}

async fn resolve_connector_for(
    deps: &Deps,
    caller: &Caller,
    slug: &str,
) -> Option<(Connector, ChatSession)> {
    let run_id = caller.run_id?;
    let chat = chat_store::chat_session_for_run(&deps.pool, Some(run_id))
        .await
        .ok()??;
    let speaker = chat_speaker_id(&chat)?;
    let rows: Vec<Connector> = sqlx::query_as(
        "SELECT c.* \
         FROM connectors c \
         JOIN connector_personas cp ON cp.connector_id = c.id \
         WHERE c.workspace_id = $1 AND c.user_id = $2 AND cp.persona_id = $3 \
           AND ($4::uuid[] IS NULL OR c.id = ANY($4::uuid[])) \
           AND (c.space_ids IS NULL OR cardinality(c.space_ids) = 0 \
                OR ($5::uuid IS NOT NULL AND $5::uuid = ANY(c.space_ids))) \
         ORDER BY c.slug",
    )
    .bind(chat.workspace_id)
    .bind(chat.created_by)
    .bind(speaker)
    .bind(&chat.connector_ids)
    .bind(chat.space_id)
    .fetch_all(&deps.pool)
    .await
    .ok()?;
    let conn = rows.into_iter().find(|r| r.slug == slug)?;
    Some((conn, chat))
}

async fn await_connector_approval(
    deps: &Deps,
    conn: &Connector,
    chat: &ChatSession,
    tool: &str,
    args: &Value,
) -> Option<String> {
    let persona_id = chat_speaker_id(chat);
    let approval_id: Uuid = match sqlx::query_scalar(
        "INSERT INTO connector_approvals \
         (workspace_id, user_id, connector_id, persona_id, chat_id, tool, arguments) \
         VALUES ($1, $2, $3, $4, $5, $6, $7) \
         RETURNING id",
    )
    .bind(conn.workspace_id)
    .bind(conn.user_id)
    .bind(conn.id)
    .bind(persona_id)
    .bind(chat.id)
    .bind(tool)
    .bind(args)
    .fetch_one(&deps.pool)
    .await
    {
        Ok(id) => id,
        Err(_) => return Some("Couldn't ask the person for approval.".to_owned()),
    };

    if let Ok(mut pg) = deps.pool.acquire().await {
        let _ = sync_coordinator_child_state(&mut pg, chat.id).await;
    }

    let pool = deps.pool.clone();
    let expire_pool = deps.pool.clone();
    let chat_id = chat.id;
    await_approval_decision(
        || {
            let pool = pool.clone();
            async move {
                sqlx::query_scalar::<_, String>(
                    "SELECT state FROM connector_approvals WHERE id = $1",
                )
                .bind(approval_id)
                .fetch_one(&pool)
                .await
            }
        },
        || async move {
            let _ = sqlx::query(
                "UPDATE connector_approvals SET state = 'expired', decided_at = now() \
                 WHERE id = $1 AND state = 'pending'",
            )
            .bind(approval_id)
            .execute(&expire_pool)
            .await;
            if let Ok(mut pg) = expire_pool.acquire().await {
                let _ = sync_coordinator_child_state(&mut pg, chat_id).await;
            }
        },
    )
    .await
}

async fn call_upstream_connector(
    deps: &Deps,
    conn: &Connector,
    tool_name: &str,
    args: Value,
) -> Result<Value, String> {
    if let Some(caller) = &deps.connector_caller {
        return caller.call_connector_tool(conn, tool_name, args).await;
    }

    if conn.kind != KIND_REMOTE_HTTP {
        let svc = deps
            .services
            .connectors
            .as_ref()
            .ok_or_else(|| format!("managed connector service unavailable for {}", conn.name))?;
        let db_conn = runner_to_db_connector(conn);
        let res = svc
            .call(&db_conn, tool_name, args)
            .await
            .map_err(|e| e.to_string())?;
        return serde_json::to_value(res).map_err(|e| e.to_string());
    }

    let bearer = if conn.auth_kind != "none" {
        let box_ext = deps
            .services
            .secrets_key
            .as_ref()
            .ok_or_else(|| format!("{} needs you to sign in again", conn.name))?;
        let nonce = conn
            .cred_nonce
            .as_deref()
            .ok_or_else(|| format!("{} needs you to sign in again", conn.name))?;
        let ct = conn
            .cred_ciphertext
            .as_deref()
            .ok_or_else(|| format!("{} needs you to sign in again", conn.name))?;
        let scope = format!("connector:{}", conn.id);
        let raw = box_ext
            .open(conn.workspace_id, &scope, nonce, ct)
            .map_err(|_| format!("{} needs you to sign in again", conn.name))?;
        let cred: Value = serde_json::from_slice(&raw)
            .map_err(|_| format!("{} needs you to sign in again", conn.name))?;
        let tok = cred
            .get("access_token")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("{} needs you to sign in again", conn.name))?;
        Some(tok.to_owned())
    } else {
        None
    };

    let client = reqwest::Client::builder()
        .timeout(UPSTREAM_CONNECTOR_TIMEOUT)
        .build()
        .map_err(|e| format!("couldn't reach {}: {e}", conn.name))?;

    let rpc_body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": tool_name,
            "arguments": args,
        },
    });

    let mut req = client
        .post(&conn.url)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json, text/event-stream")
        .json(&rpc_body);
    if let Some(tok) = bearer {
        req = req.header("Authorization", format!("Bearer {tok}"));
    }

    let resp = req
        .send()
        .await
        .map_err(|_| format!("couldn't reach {}", conn.name))?;
    let status = resp.status();
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return Err(format!("{} needs you to sign in again", conn.name));
    }
    if !status.is_success() {
        return Err(format!("couldn't reach {}", conn.name));
    }
    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let raw_text = resp
        .text()
        .await
        .map_err(|_| format!("couldn't reach {}", conn.name))?;

    let rpc_resp: Value = if content_type.contains("text/event-stream") {
        extract_sse_jsonrpc(&raw_text)
            .ok_or_else(|| format!("invalid SSE response from {}", conn.name))?
    } else {
        serde_json::from_str(&raw_text)
            .map_err(|_| format!("invalid JSON response from {}", conn.name))?
    };

    if let Some(err_obj) = rpc_resp.get("error") {
        let msg = err_obj
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("upstream connector error");
        return Err(msg.to_owned());
    }
    rpc_resp
        .get("result")
        .cloned()
        .ok_or_else(|| format!("empty response from {}", conn.name))
}

fn extract_sse_jsonrpc(raw: &str) -> Option<Value> {
    let mut last = None;
    for line in raw.lines() {
        if let Some(data) = line.strip_prefix("data:") {
            let trimmed = data.trim();
            if let Ok(v) = serde_json::from_str::<Value>(trimmed)
                && (v.get("result").is_some() || v.get("error").is_some())
            {
                last = Some(v);
            }
        }
    }
    last
}

async fn handle_connector_mcp(deps: &Deps, caller: &Caller, slug: &str, body: &Bytes) -> Response {
    let Some((conn, chat)) = resolve_connector_for(deps, caller, slug).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let tools = decode_connector_tools(&conn);
    let version = deps.version.as_ref();

    run_rpc_envelope(body, |req| {
        let conn = conn.clone();
        let chat = chat.clone();
        let tools = tools.clone();
        let deps = deps.clone();
        async move {
            let id = req.id?;
            let reply = match req.method.as_str() {
                "initialize" => jsonrpc_ok(id, initialize_payload(&conn.slug, version)),
                "notifications/initialized" | "ping" => jsonrpc_ok(id, json!({})),
                "tools/list" => {
                    let offline_prefix = if conn.kind == KIND_DESKTOP_STDIO
                        && !desktop_host_online(&deps, &conn)
                    {
                        Some(format!(
                            "[Desktop host '{}' offline] ",
                            desktop_host_label(&conn)
                        ))
                    } else {
                        None
                    };
                    let listed: Vec<Value> = tools
                        .iter()
                        .filter(|t| t.policy != "off")
                        .map(|t| {
                            let schema = if t.input_schema.get("type").and_then(Value::as_str)
                                == Some("object")
                            {
                                t.input_schema.clone()
                            } else {
                                json!({ "type": "object" })
                            };
                            let description = if let Some(prefix) = &offline_prefix {
                                format!("{prefix}{}", t.description)
                            } else {
                                t.description.clone()
                            };
                            json!({
                                "name": t.name,
                                "description": description,
                                "inputSchema": schema,
                            })
                        })
                        .collect();
                    jsonrpc_ok(id, json!({ "tools": listed }))
                }
                "tools/call" => {
                    let call: ProxyCallParams = match serde_json::from_value(req.params) {
                        Ok(p) => p,
                        Err(err) => {
                            return Some(jsonrpc_err(id, -32602, format!("invalid params: {err}")));
                        }
                    };
                    let Some(spec) = tools
                        .iter()
                        .find(|t| t.name == call.name && t.policy != "off")
                    else {
                        return Some(jsonrpc_ok(
                            id,
                            tool_error_result(format!("unknown tool {}", call.name)),
                        ));
                    };
                    if conn.kind == KIND_DESKTOP_STDIO && !desktop_host_online(&deps, &conn) {
                        let host = desktop_host_label(&conn);
                        return Some(jsonrpc_ok(
                            id,
                            tool_error_result(format!(
                                "Desktop host '{host}' is offline; host tools for '{}' are paused. Fall back to headless microVM checks or wait until the desktop host reconnects.",
                                conn.name
                            )),
                        ));
                    }
                    let args = if call.arguments.is_null() {
                        json!({})
                    } else {
                        call.arguments
                    };
                    if spec.policy == "ask"
                        && let Some(refusal) =
                            await_connector_approval(&deps, &conn, &chat, &spec.name, &args).await
                    {
                        return Some(jsonrpc_ok(id, tool_error_result(refusal)));
                    }
                    match call_upstream_connector(&deps, &conn, &spec.name, args).await {
                        Ok(res) => jsonrpc_ok(id, res),
                        Err(msg) => jsonrpc_ok(id, tool_error_result(msg)),
                    }
                }
                other => jsonrpc_err(id, -32601, format!("method not found: {other}")),
            };
            Some(reply)
        }
    })
    .await
}

// ---------------------------------------------------------------------------
// 3. Secrets MCP handler (`/mcp/connectors/vesper_secrets`, `secrets.go`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, sqlx::FromRow)]
struct UserSecretRow {
    id: Uuid,
    workspace_id: Uuid,
    user_id: Uuid,
    name: String,
    handle: String,
    placement: String,
    placement_key: String,
    allowed_hosts: Vec<String>,
    read_policy: String,
    write_policy: String,
    nonce: Vec<u8>,
    ciphertext: Vec<u8>,
    expires_at: Option<DateTime<Utc>>,
    kind: String,
}

#[derive(Debug, Serialize)]
struct SecretInfoOut {
    handle: String,
    name: String,
    allowed_hosts: Vec<String>,
    sent_as: String,
    reads: String,
    writes: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    expires_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Deserialize)]
struct SecretHttpRequestIn {
    #[serde(default)]
    secret: String,
    #[serde(default)]
    method: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    headers: HashMap<String, String>,
    #[serde(default)]
    json: Option<Value>,
    #[serde(default)]
    body: String,
}

fn secret_sent_as(placement: &str, key: &str) -> String {
    match placement {
        "bearer" => "Authorization: Bearer".to_owned(),
        "header" => format!("{key} header"),
        "query" => format!("{key} query parameter"),
        _ => "Basic auth".to_owned(),
    }
}

async fn resolve_secrets_for(
    deps: &Deps,
    caller: &Caller,
) -> Option<(Vec<UserSecretRow>, ChatSession)> {
    let run_id = caller.run_id?;
    let chat = chat_store::chat_session_for_run(&deps.pool, Some(run_id))
        .await
        .ok()??;
    let speaker = chat_speaker_id(&chat)?;
    let rows: Vec<UserSecretRow> = sqlx::query_as(
        "SELECT s.id, s.workspace_id, s.user_id, s.name, s.handle, s.placement, \
                s.placement_key, s.allowed_hosts, s.read_policy, s.write_policy, \
                s.nonce, s.ciphertext, s.expires_at, s.kind \
         FROM user_secrets s \
         JOIN user_secret_personas sp ON sp.secret_id = s.id \
         WHERE s.workspace_id = $1 AND s.user_id = $2 AND sp.persona_id = $3 \
           AND ($4::uuid[] IS NULL OR s.id = ANY($4::uuid[])) \
         ORDER BY s.handle",
    )
    .bind(chat.workspace_id)
    .bind(chat.created_by)
    .bind(speaker)
    .bind(&chat.secret_ids)
    .fetch_all(&deps.pool)
    .await
    .ok()?;
    Some((rows, chat))
}

fn host_allowed(host: &str, allowed_hosts: &[String]) -> bool {
    let h = host.to_ascii_lowercase();
    allowed_hosts.iter().any(|pattern| {
        let p = pattern.trim().to_ascii_lowercase();
        if let Some(suffix) = p.strip_prefix("*.") {
            h == suffix || h.ends_with(&format!(".{suffix}"))
        } else {
            h == p
        }
    })
}

struct CheckedSecretReq {
    method: String,
    is_write: bool,
    policy: String,
    url: url::Url,
    host: String,
    path: String,
}

fn check_secret_request(
    sec: &UserSecretRow,
    method_raw: &str,
    url_raw: &str,
    headers: &HashMap<String, String>,
) -> Result<CheckedSecretReq, String> {
    let method = {
        let m = method_raw.trim().to_ascii_uppercase();
        if m.is_empty() { "GET".to_owned() } else { m }
    };
    let is_write = match method.as_str() {
        "GET" | "HEAD" => false,
        "POST" | "PUT" | "PATCH" | "DELETE" => true,
        _ => return Err("method must be GET, HEAD, POST, PUT, PATCH or DELETE".to_owned()),
    };
    let policy = if is_write {
        sec.write_policy.clone()
    } else {
        sec.read_policy.clone()
    };
    if policy == "off" {
        return Err(format!(
            "{method} requests are turned off for secret {:?}",
            sec.handle
        ));
    }
    if let Some(exp) = sec.expires_at
        && exp <= Utc::now()
    {
        return Err("This secret has expired. Ask the person to replace it.".to_owned());
    }
    let parsed = url::Url::parse(url_raw.trim()).map_err(|_| "invalid URL".to_owned())?;
    if parsed.scheme() != "https" {
        return Err("only https URLs are allowed".to_owned());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("URL must not contain credentials".to_owned());
    }
    let host = parsed
        .host_str()
        .map(str::to_ascii_lowercase)
        .filter(|h| !h.is_empty())
        .ok_or_else(|| "URL must have a host".to_owned())?;
    if !host_allowed(&host, &sec.allowed_hosts) {
        return Err(format!(
            "host {host:?} isn't in the allowed hosts for secret {:?}",
            sec.handle
        ));
    }
    let secret_header = if sec.placement == "header" {
        Some(sec.placement_key.to_ascii_lowercase())
    } else {
        None
    };
    for name in headers.keys() {
        let lower = name.trim().to_ascii_lowercase();
        if RESERVED_SECRET_HEADERS.contains(&lower.as_str())
            || secret_header.as_deref() == Some(lower.as_str())
        {
            return Err(format!(
                "header {name:?} isn't allowed; Vesper adds the secret itself"
            ));
        }
    }
    let path = parsed.path().to_owned();
    Ok(CheckedSecretReq {
        method,
        is_write,
        policy,
        url: parsed,
        host,
        path,
    })
}

fn decrypt_secret_value(deps: &Deps, sec: &UserSecretRow) -> Result<String, String> {
    let box_ext = deps.services.secrets_key.as_ref().ok_or_else(|| {
        "Vesper couldn't decrypt this secret. Ask the person to replace it.".to_owned()
    })?;
    let scope = format!("user-secret:{}", sec.id);
    let plaintext = box_ext
        .open(sec.workspace_id, &scope, &sec.nonce, &sec.ciphertext)
        .map_err(|_| {
            "Vesper couldn't decrypt this secret. Ask the person to replace it.".to_owned()
        })?;
    if sec.kind == "oauth" {
        let cred: Value = serde_json::from_slice(&plaintext).map_err(|_| {
            "Vesper couldn't get a fresh token for this secret from its sign-in provider. Try again shortly.".to_owned()
        })?;
        let tok = cred
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                "Vesper couldn't get a fresh token for this secret from its sign-in provider. Try again shortly.".to_owned()
            })?;
        return Ok(tok.to_owned());
    }
    String::from_utf8(plaintext).map_err(|_| {
        "Vesper couldn't decrypt this secret. Ask the person to replace it.".to_owned()
    })
}

fn redact_secret_text(input: &str, value: &str, handle: &str) -> (String, i32) {
    if value.is_empty() {
        return (input.to_owned(), 0);
    }
    let marker = format!("‹{handle}›");
    let mut out = input.to_owned();
    let mut count = 0i32;

    let candidates = [
        value.to_owned(),
        url::form_urlencoded::byte_serialize(value.as_bytes()).collect::<String>(),
        base64::engine::general_purpose::STANDARD.encode(value.as_bytes()),
    ];
    for needle in candidates {
        if needle.len() < 4 {
            continue;
        }
        let matches = out.matches(&needle).count();
        if matches > 0 {
            count += matches as i32;
            out = out.replace(&needle, &marker);
        }
    }
    (out, count)
}

#[allow(clippy::too_many_arguments)]
async fn log_secret_call(
    deps: &Deps,
    sec: &UserSecretRow,
    chat_id: Uuid,
    persona_id: Option<Uuid>,
    method: &str,
    host: &str,
    path: &str,
    decision: &str,
    status: Option<i32>,
    error: &str,
    redactions: i32,
    duration_ms: i32,
) {
    let _ = sqlx::query(
        "INSERT INTO user_secret_calls \
         (secret_id, chat_id, persona_id, method, host, path, decision, status, error, redactions, duration_ms) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
    )
    .bind(sec.id)
    .bind(chat_id)
    .bind(persona_id)
    .bind(method)
    .bind(host)
    .bind(path)
    .bind(decision)
    .bind(status)
    .bind(error)
    .bind(redactions)
    .bind(duration_ms)
    .execute(&deps.pool)
    .await;
}

async fn request_secret_approval(
    deps: &Deps,
    chat_id: Uuid,
    persona_id: Option<Uuid>,
    sec: &UserSecretRow,
    ck: &CheckedSecretReq,
    headers: &HashMap<String, String>,
    body: &str,
) -> Result<Option<String>, String> {
    let pending: i64 = sqlx::query_scalar(
        "SELECT count(*)::bigint FROM user_secret_approvals WHERE chat_id = $1 AND state = 'pending'",
    )
    .bind(chat_id)
    .fetch_one(&deps.pool)
    .await
    .map_err(|_| "Couldn't ask the person for approval.".to_owned())?;

    if pending >= MAX_PENDING_SECRET_APPROVALS {
        log_secret_call(
            deps,
            sec,
            chat_id,
            persona_id,
            &ck.method,
            &ck.host,
            &ck.path,
            "blocked",
            None,
            "too many requests waiting",
            0,
            0,
        )
        .await;
        return Err(
            "Three requests are already waiting for the person in this chat. Wait for them before asking again."
                .to_owned(),
        );
    }

    let headers_json = serde_json::to_value(headers).unwrap_or_else(|_| json!({}));
    let approval_id: Uuid = sqlx::query_scalar(
        "INSERT INTO user_secret_approvals \
         (workspace_id, user_id, secret_id, persona_id, chat_id, method, url, headers, body) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) \
         RETURNING id",
    )
    .bind(sec.workspace_id)
    .bind(sec.user_id)
    .bind(sec.id)
    .bind(persona_id)
    .bind(chat_id)
    .bind(&ck.method)
    .bind(ck.url.as_str())
    .bind(&headers_json)
    .bind(body)
    .fetch_one(&deps.pool)
    .await
    .map_err(|_| "Couldn't ask the person for approval.".to_owned())?;

    if let Ok(mut pg) = deps.pool.acquire().await {
        let _ = sync_coordinator_child_state(&mut pg, chat_id).await;
    }

    let pool = deps.pool.clone();
    let expire_pool = deps.pool.clone();
    let refusal = await_approval_decision(
        || {
            let pool = pool.clone();
            async move {
                sqlx::query_scalar::<_, String>(
                    "SELECT state FROM user_secret_approvals WHERE id = $1",
                )
                .bind(approval_id)
                .fetch_one(&pool)
                .await
            }
        },
        || async move {
            let _ = sqlx::query(
                "UPDATE user_secret_approvals SET state = 'expired', decided_at = now() \
                 WHERE id = $1 AND state = 'pending'",
            )
            .bind(approval_id)
            .execute(&expire_pool)
            .await;
            if let Ok(mut pg) = expire_pool.acquire().await {
                let _ = sync_coordinator_child_state(&mut pg, chat_id).await;
            }
        },
    )
    .await;

    Ok(refusal)
}

async fn execute_secret_http_request(
    deps: &Deps,
    caller: &Caller,
    input: SecretHttpRequestIn,
) -> Value {
    let Some((rows, chat)) = resolve_secrets_for(deps, caller).await else {
        return tool_error_result(format!(
            "You can't use a secret named {:?} here. list_secrets shows the ones you can.",
            input.secret
        ));
    };
    let handle_trimmed = input.secret.trim();
    let Some(mut sec) = rows.into_iter().find(|s| s.handle == handle_trimmed) else {
        return tool_error_result(format!(
            "You can't use a secret named {:?} here. list_secrets shows the ones you can.",
            input.secret
        ));
    };

    if input.json.is_some() && !input.body.is_empty() {
        return tool_error_result("Send either json or body, not both.");
    }
    let (body_bytes, content_type): (Vec<u8>, Option<&str>) = if let Some(j) = input.json.as_ref() {
        match serde_json::to_vec(j) {
            Ok(b) => (b, Some("application/json")),
            Err(_) => return tool_error_result("json must be a JSON value."),
        }
    } else if !input.body.is_empty() {
        (input.body.as_bytes().to_vec(), None)
    } else {
        (Vec::new(), None)
    };
    let body_text = String::from_utf8_lossy(&body_bytes).into_owned();
    let persona_id = chat_speaker_id(&chat);

    let mut ck = match check_secret_request(&sec, &input.method, &input.url, &input.headers) {
        Ok(c) => c,
        Err(msg) => {
            log_secret_call(
                deps,
                &sec,
                chat.id,
                persona_id,
                input.method.trim(),
                "",
                "",
                "blocked",
                None,
                &msg,
                0,
                0,
            )
            .await;
            return tool_error_result(msg);
        }
    };

    let mut decision = "auto";
    if ck.policy == "ask" {
        match request_secret_approval(
            deps,
            chat.id,
            persona_id,
            &sec,
            &ck,
            &input.headers,
            &body_text,
        )
        .await
        {
            Err(msg) => return tool_error_result(msg),
            Ok(Some(refusal)) => {
                log_secret_call(
                    deps, &sec, chat.id, persona_id, &ck.method, &ck.host, &ck.path, "denied",
                    None, &refusal, 0, 0,
                )
                .await;
                return tool_error_result(refusal);
            }
            Ok(None) => {
                decision = "approved";
                // Re-fetch and re-check rules in case the secret changed while waiting.
                let refreshed = resolve_secrets_for(deps, caller)
                    .await
                    .and_then(|(rs, _)| rs.into_iter().find(|s| s.handle == handle_trimmed));
                let Some(next_sec) = refreshed else {
                    log_secret_call(
                        deps,
                        &sec,
                        chat.id,
                        persona_id,
                        &ck.method,
                        &ck.host,
                        &ck.path,
                        "blocked",
                        None,
                        "access was removed while waiting",
                        0,
                        0,
                    )
                    .await;
                    return tool_error_result(
                        "Access to this secret was removed while you waited.",
                    );
                };
                sec = next_sec;
                ck = match check_secret_request(&sec, &input.method, &input.url, &input.headers) {
                    Ok(c) => c,
                    Err(msg) => {
                        log_secret_call(
                            deps, &sec, chat.id, persona_id, &ck.method, &ck.host, &ck.path,
                            "blocked", None, &msg, 0, 0,
                        )
                        .await;
                        return tool_error_result(msg);
                    }
                };
            }
        }
    }

    let secret_value = match decrypt_secret_value(deps, &sec) {
        Ok(v) => v,
        Err(msg) => {
            log_secret_call(
                deps, &sec, chat.id, persona_id, &ck.method, &ck.host, &ck.path, "blocked", None,
                &msg, 0, 0,
            )
            .await;
            return tool_error_result(msg);
        }
    };

    let mut final_url = ck.url.clone();
    if sec.placement == "query" {
        final_url
            .query_pairs_mut()
            .append_pair(&sec.placement_key, &secret_value);
    }

    let method = match reqwest::Method::from_bytes(ck.method.as_bytes()) {
        Ok(m) => m,
        Err(_) => return tool_error_result("invalid HTTP method"),
    };
    let mut req = reqwest::Request::new(method, final_url);
    if !body_bytes.is_empty() {
        *req.body_mut() = Some(reqwest::Body::from(body_bytes));
    }
    if let Some(ct) = content_type
        && let Ok(hv) = reqwest::header::HeaderValue::from_str(ct)
    {
        req.headers_mut().insert(reqwest::header::CONTENT_TYPE, hv);
    }
    for (k, v) in &input.headers {
        if let (Ok(hn), Ok(hv)) = (
            reqwest::header::HeaderName::from_bytes(k.trim().as_bytes()),
            reqwest::header::HeaderValue::from_str(v),
        ) {
            req.headers_mut().insert(hn, hv);
        }
    }
    match sec.placement.as_str() {
        "bearer" => {
            if let Ok(hv) =
                reqwest::header::HeaderValue::from_str(&format!("Bearer {secret_value}"))
            {
                req.headers_mut().insert(reqwest::header::AUTHORIZATION, hv);
            }
        }
        "header" => {
            if let (Ok(hn), Ok(hv)) = (
                reqwest::header::HeaderName::from_bytes(sec.placement_key.trim().as_bytes()),
                reqwest::header::HeaderValue::from_str(&secret_value),
            ) {
                req.headers_mut().insert(hn, hv);
            }
        }
        "basic" => {
            let encoded = base64::engine::general_purpose::STANDARD.encode(secret_value.as_bytes());
            if let Ok(hv) = reqwest::header::HeaderValue::from_str(&format!("Basic {encoded}")) {
                req.headers_mut().insert(reqwest::header::AUTHORIZATION, hv);
            }
        }
        _ => {}
    }

    let client = match safe_client(SafeClientOptions {
        max_redirects: if ck.is_write { 0 } else { 5 },
        ..SafeClientOptions::default()
    }) {
        Ok(c) => c,
        Err(e) => return tool_error_result(format!("http client error: {e}")),
    };

    let started = Instant::now();
    let resp = match client.execute(req).await {
        Ok(r) => r,
        Err(err) => {
            let took_ms = started.elapsed().as_millis().min(i32::MAX as u128) as i32;
            let log_decision = if matches!(err, SafeHttpError::Blocked(_)) {
                "blocked"
            } else {
                decision
            };
            let msg = err.to_string();
            log_secret_call(
                deps,
                &sec,
                chat.id,
                persona_id,
                &ck.method,
                &ck.host,
                &ck.path,
                log_decision,
                None,
                &msg,
                0,
                took_ms,
            )
            .await;
            return tool_error_result(msg);
        }
    };

    let status = i32::from(resp.status().as_u16());
    let mut resp_headers = Map::new();
    let mut total_redactions = 0i32;
    for (k, v) in resp.headers() {
        if let Ok(vs) = v.to_str() {
            let (redacted, n) = redact_secret_text(vs, &secret_value, &sec.handle);
            total_redactions += n;
            resp_headers.insert(k.as_str().to_owned(), json!(redacted));
        }
    }

    let mut raw_buf = Vec::new();
    let mut truncated = false;
    let mut resp = resp;
    while let Ok(Some(chunk)) = resp.chunk().await {
        let remaining = MAX_SECRET_RESPONSE_BYTES.saturating_sub(raw_buf.len());
        if remaining == 0 {
            truncated = true;
            break;
        }
        if chunk.len() > remaining {
            raw_buf.extend_from_slice(&chunk[..remaining]);
            truncated = true;
            break;
        }
        raw_buf.extend_from_slice(&chunk);
    }

    let took_ms = started.elapsed().as_millis().min(i32::MAX as u128) as i32;
    let raw_body = String::from_utf8_lossy(&raw_buf);
    let (redacted_body, body_redactions) =
        redact_secret_text(&raw_body, &secret_value, &sec.handle);
    total_redactions += body_redactions;

    let _ = sqlx::query("UPDATE user_secrets SET last_used_at = now() WHERE id = $1")
        .bind(sec.id)
        .execute(&deps.pool)
        .await;
    log_secret_call(
        deps,
        &sec,
        chat.id,
        persona_id,
        &ck.method,
        &ck.host,
        &ck.path,
        decision,
        Some(status),
        "",
        total_redactions,
        took_ms,
    )
    .await;

    let payload = json!({
        "status": status,
        "headers": resp_headers,
        "body": redacted_body,
        "truncated": truncated,
        "redactions": total_redactions,
    });
    let text = serde_json::to_string(&payload).unwrap_or_default();
    tool_text_result(text)
}

async fn handle_secrets_mcp(deps: &Deps, caller: &Caller, body: &Bytes) -> Response {
    let Some((rows, _chat)) = resolve_secrets_for(deps, caller).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if rows.is_empty() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let version = deps.version.as_ref();

    run_rpc_envelope(body, |req| {
        let deps = deps.clone();
        let caller = caller.clone();
        async move {
            let id = req.id?;
            let reply = match req.method.as_str() {
                "initialize" => jsonrpc_ok(id, initialize_payload(SECRETS_MCP_NAME, version)),
                "notifications/initialized" | "ping" => jsonrpc_ok(id, json!({})),
                "tools/list" => {
                    let tools = json!([
                        {
                            "name": "list_secrets",
                            "description": LIST_SECRETS_DESC,
                            "inputSchema": {
                                "type": "object",
                                "properties": {},
                                "additionalProperties": false
                            },
                            "annotations": { "readOnlyHint": true }
                        },
                        {
                            "name": "http_request",
                            "description": HTTP_REQUEST_DESC,
                            "inputSchema": {
                                "type": "object",
                                "properties": {
                                    "secret": {
                                        "type": "string",
                                        "description": "The secret's handle, from list_secrets"
                                    },
                                    "method": {
                                        "type": "string",
                                        "description": "GET (default), HEAD, POST, PUT, PATCH or DELETE"
                                    },
                                    "url": {
                                        "type": "string",
                                        "description": "The full https URL, on one of the secret's allowed hosts"
                                    },
                                    "headers": {
                                        "type": "object",
                                        "description": "Extra request headers. Never Authorization or the secret's own header: Vesper adds the secret",
                                        "additionalProperties": { "type": "string" }
                                    },
                                    "json": {
                                        "description": "A JSON body, sent as application/json"
                                    },
                                    "body": {
                                        "type": "string",
                                        "description": "A raw text body, when json doesn't fit; set Content-Type in headers"
                                    }
                                },
                                "required": ["secret", "url"]
                            }
                        }
                    ]);
                    jsonrpc_ok(id, json!({ "tools": tools }))
                }
                "tools/call" => {
                    let call: ProxyCallParams = match serde_json::from_value(req.params) {
                        Ok(p) => p,
                        Err(err) => {
                            return Some(jsonrpc_err(id, -32602, format!("invalid params: {err}")));
                        }
                    };
                    match call.name.as_str() {
                        "list_secrets" => {
                            let Some((fresh_rows, _)) = resolve_secrets_for(&deps, &caller).await
                            else {
                                return Some(jsonrpc_ok(
                                    id,
                                    tool_error_result("Couldn't load your secrets."),
                                ));
                            };
                            let secrets: Vec<SecretInfoOut> = fresh_rows
                                .into_iter()
                                .map(|s| SecretInfoOut {
                                    sent_as: secret_sent_as(&s.placement, &s.placement_key),
                                    handle: s.handle,
                                    name: s.name,
                                    allowed_hosts: s.allowed_hosts,
                                    reads: s.read_policy,
                                    writes: s.write_policy,
                                    expires_at: s.expires_at,
                                })
                                .collect();
                            let text = serde_json::to_string(&json!({ "secrets": secrets }))
                                .unwrap_or_default();
                            jsonrpc_ok(id, tool_text_result(text))
                        }
                        "http_request" => {
                            let args = if call.arguments.is_null() {
                                json!({})
                            } else {
                                call.arguments
                            };
                            let input: SecretHttpRequestIn = match serde_json::from_value(args) {
                                Ok(v) => v,
                                Err(err) => {
                                    return Some(jsonrpc_ok(
                                        id,
                                        tool_error_result(format!("invalid arguments: {err}")),
                                    ));
                                }
                            };
                            let res = execute_secret_http_request(&deps, &caller, input).await;
                            jsonrpc_ok(id, res)
                        }
                        other => jsonrpc_ok(id, tool_error_result(format!("unknown tool {other}"))),
                    }
                }
                other => jsonrpc_err(id, -32601, format!("method not found: {other}")),
            };
            Some(reply)
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_allowed_supports_exact_and_wildcard_hosts() {
        let allowed = vec!["api.github.com".to_owned(), "*.example.org".to_owned()];
        assert!(host_allowed("api.github.com", &allowed));
        assert!(host_allowed("API.GITHUB.COM", &allowed));
        assert!(host_allowed("sub.example.org", &allowed));
        assert!(host_allowed("example.org", &allowed));
        assert!(!host_allowed("evil-example.org", &allowed));
        assert!(!host_allowed("other.com", &allowed));
    }

    #[test]
    fn redact_secret_text_scrubs_raw_url_and_base64_forms() {
        let secret = "ghp_superSecretToken123";
        let b64 = base64::engine::general_purpose::STANDARD.encode(secret.as_bytes());
        let raw = format!("token={secret} b64={b64}");
        let (redacted, count) = redact_secret_text(&raw, secret, "github");
        assert_eq!(count, 2);
        assert!(!redacted.contains(secret));
        assert!(!redacted.contains(&b64));
        assert_eq!(redacted, "token=‹github› b64=‹github›");
    }

    #[test]
    fn extract_sse_jsonrpc_picks_result_event() {
        let sse = "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"ok\"}]}}\n\n";
        let parsed = extract_sse_jsonrpc(sse).expect("sse jsonrpc");
        assert_eq!(parsed["result"]["content"][0]["text"], "ok");
    }
}
