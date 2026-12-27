//! MCP Streamable HTTP (`/mcp`) and REST Agent API (`/api/v1/agent/*`)
//! transport, bearer token authentication, and audited tool dispatch.

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::header::{ALLOW, AUTHORIZATION, CONTENT_TYPE, WWW_AUTHENTICATE};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use uuid::Uuid;
use vesper_core::pageview;
use vesper_harness::agentdef::RESERVED_MCP_NAME;
use vesper_runner::agents::assistant::KIND_ASSISTANT;
use vesper_runner::agents::tokens::{
    Caller, TOKEN_KIND_POLICY, TOKEN_KIND_PREPARATION, TokenError, resolve_discovery_token,
    resolve_policy_token, resolve_token,
};
use vesper_runner::runs::chat_steer::ClaimedSteer;
use vesper_runner::runs::learning::PURPOSE_LEARNING;
use vesper_runner::runs::research::PURPOSE_RESEARCH;
use vesper_runner::runs::subagents::subagent_spec_for_job;
use vesper_runner::runs::toolpolicy::{ToolCheck, ToolDecision};
use vesper_runner::runs::workflow::PURPOSE_WORKFLOW;
use vesper_runner::runs::{self, PURPOSE_CHAT, PURPOSE_SPACE_COORDINATOR, TERMINAL};
use vesper_runner::store::models::Run;
use vesper_runner::store::{chat as chat_store, runs as run_store, subagent_jobs};

use crate::error::McpError;
use crate::proxy;
use crate::tools::codemode::is_allowed_script_tool;
use crate::tools::{
    ASIDE_TOOLS, CHAT_TOOLS, COORDINATOR_TOOLS, LEARNING_TOOLS, PROFILE_FULL, RESEARCH_TOOLS,
    allowed_tools_for_run, feature_off_message, is_aside_run, is_eager_tool, is_outside_space_run,
    profile_eager_code, profile_for, profile_instructions, run_feature_off, workflow_tools_for,
};
use crate::{Deps, ToolContext};

/// MCP Streamable HTTP protocol version negotiated by `initialize`.
pub const MCP_PROTOCOL_VERSION: &str = "2025-03-26";

const SUBAGENT_JOB_HEADER: &str = "X-Vesper-Subagent-Job";
const MAX_REST_BODY_BYTES: usize = 1 << 20;

/// Mounts `/mcp` (Streamable HTTP JSON-RPC 2.0), `/mcp/connectors/vesper_secrets`,
/// `/mcp/connectors/{slug}` (custom app `app_<slug>` and upstream connectors),
/// and `/api/v1/agent/*` (REST Agent API) onto an axum [`Router`].
pub fn router(deps: Deps) -> Router {
    Router::new()
        .route("/mcp", post(mcp_post).get(mcp_get).delete(mcp_delete))
        .route(
            "/mcp/connectors/vesper_secrets",
            post(proxy::secrets_mcp_post)
                .get(mcp_get)
                .delete(mcp_delete),
        )
        .route(
            "/mcp/connectors/{slug}",
            post(proxy::connector_or_app_mcp_post)
                .get(mcp_get)
                .delete(mcp_delete),
        )
        .route("/api/v1/agent/tool-policy", post(rest_tool_policy))
        .route("/api/v1/agent/steers/claim", post(rest_steers_claim))
        .route("/api/v1/agent/tools", get(rest_list_tools))
        .route("/api/v1/agent/tools/{name}", post(rest_call_tool))
        .with_state(deps)
}

// ---------------------------------------------------------------------------
// Audited tool dispatch
// ---------------------------------------------------------------------------

/// Runs profile, aside, chat, coordinator, research, learning, and workflow
/// guards before invoking `name` in `deps.registry`. Both MCP `tools/call` and
/// REST `POST /api/v1/agent/tools/{name}` go through this single audited path.
pub async fn dispatch_tool(
    deps: &Deps,
    caller: &Caller,
    name: &str,
    args: Value,
) -> Result<Value, McpError> {
    let tool = deps
        .registry
        .get(name)
        .ok_or_else(|| McpError::not_found("no such tool"))?;

    if caller.agent.kind == KIND_ASSISTANT && caller.run_id.is_none() {
        return Err(McpError::conflict(
            "the Personal Assistant only works inside chats",
        ));
    }

    // The person a chat or coordinator run acts for: their private pages are
    // visible and the page's persona controls (not forced suggestions) decide
    // writes. Other runs see Knowledge as a run.
    let mut person = None;
    if let Some(run_id) = caller.run_id {
        let run = run_store::get_run(&deps.pool, run_id, caller.agent.workspace_id)
            .await?
            .ok_or_else(|| McpError::not_found("not found"))?;

        if caller.agent.kind == KIND_ASSISTANT
            && !runs::is_chat_purpose(&run.purpose)
            && run.purpose != PURPOSE_RESEARCH
            && run.purpose != PURPOSE_WORKFLOW
            && run.purpose != PURPOSE_LEARNING
        {
            return Err(McpError::conflict(
                "the Personal Assistant only works inside chats",
            ));
        }
        // A harness may still hold a tool it listed before the person turned
        // its feature off.
        if let Some(feature) = run_feature_off(&run, name) {
            return Err(McpError::conflict(feature_off_message(name, feature)));
        }

        match run.purpose.as_str() {
            PURPOSE_CHAT => {
                if !CHAT_TOOLS.contains(&name) {
                    return Err(McpError::conflict(format!(
                        "{name} isn't available in chats"
                    )));
                }
                let outside_space = is_outside_space_run(&run);
                if !runs::chat_tools::chat_tool_in_place(name, outside_space) {
                    return Err(McpError::conflict(if outside_space {
                        format!(
                            "{name} is for chats in a Space. Say this is Space work and offer to move the chat with propose_chat_move."
                        )
                    } else {
                        format!("{name} is only for chats outside a Space")
                    }));
                }
                if runs::chat_tools::HOST_HIDDEN_CHAT_TOOLS.contains(&name)
                    && runs::chat_tools::runs_on_host(&run.resolved_spec)
                {
                    return Err(McpError::conflict(format!(
                        "{name} only manages microVM packages, and this turn runs on the person's own machine. Install what you need with the machine's package manager (for example `brew install`); the person approves each install."
                    )));
                }
                let session = chat_store::chat_session_for_run(&deps.pool, Some(run.id))
                    .await?
                    .ok_or_else(|| McpError::not_found("not found"))?;
                if session.workspace_id != caller.agent.workspace_id {
                    return Err(McpError::not_found("not found"));
                }
                person = Some(session.created_by);
                if !ASIDE_TOOLS.contains(&name) && is_aside_run(&run) {
                    return Err(McpError::conflict(format!(
                        "{name} isn't available in an aside, which only reads"
                    )));
                }
                if TERMINAL.contains(&run.state.as_str()) {
                    return Err(McpError::conflict(format!("chat run is {}", run.state)));
                }
            }
            PURPOSE_SPACE_COORDINATOR => {
                if !COORDINATOR_TOOLS.contains(&name) {
                    return Err(McpError::conflict(format!(
                        "{name} isn't available to Space Coordinators"
                    )));
                }
                let session = chat_store::chat_session_for_run(&deps.pool, Some(run.id))
                    .await?
                    .ok_or_else(|| McpError::not_found("not found"))?;
                if session.workspace_id != caller.agent.workspace_id {
                    return Err(McpError::not_found("not found"));
                }
                person = Some(session.created_by);
                if TERMINAL.contains(&run.state.as_str()) {
                    return Err(McpError::conflict(format!(
                        "space coordinator run is {}",
                        run.state
                    )));
                }
            }
            PURPOSE_RESEARCH => {
                if !RESEARCH_TOOLS.contains(&name) {
                    return Err(McpError::conflict(format!(
                        "{name} isn't available to researchers"
                    )));
                }
                if run.state != "running" {
                    return Err(McpError::conflict(format!("research run is {}", run.state)));
                }
            }
            PURPOSE_LEARNING => {
                if !LEARNING_TOOLS.contains(&name) {
                    return Err(McpError::conflict(format!(
                        "{name} isn't available to course runs"
                    )));
                }
                if run.state != "running" {
                    return Err(McpError::conflict(format!("course run is {}", run.state)));
                }
            }
            PURPOSE_WORKFLOW => {
                let allowed = workflow_tools_for(&run);
                if !allowed.iter().any(|t| t == name) {
                    return Err(McpError::conflict(format!(
                        "{name} isn't available to workflow steps"
                    )));
                }
                if run.state != "running" {
                    return Err(McpError::conflict(format!(
                        "workflow step is {}",
                        run.state
                    )));
                }
            }
            _ => {}
        }
    }

    invoke(deps, caller, tool, args, person).await
}

/// Audited tool dispatch for callbacks issued from inside `run_script`.
/// Enforces script read-only eligibility and live chat/coordinator run state.
pub(crate) async fn dispatch_script_tool(
    deps: &Deps,
    caller: &Caller,
    run: &Run,
    name: &str,
    args: Value,
) -> Result<Value, McpError> {
    let tool = deps
        .registry
        .get(name)
        .ok_or_else(|| McpError::not_found("no such tool"))?;

    if let Some(feature) = run_feature_off(run, name) {
        return Err(McpError::conflict(feature_off_message(name, feature)));
    }
    if !is_allowed_script_tool(tool, run) {
        return Err(McpError::conflict(format!(
            "tools.{name} isn't available in run_script, which can call only the read-only tools search_tools lists; call any other tool directly"
        )));
    }

    // Re-read run and session so a cancelled/finished chat stops mid-script calls.
    let live_run = run_store::get_run(&deps.pool, run.id, caller.agent.workspace_id)
        .await?
        .ok_or_else(|| McpError::not_found("not found"))?;
    let session = chat_store::chat_session_for_run(&deps.pool, Some(live_run.id))
        .await?
        .ok_or_else(|| McpError::not_found("not found"))?;
    if session.workspace_id != caller.agent.workspace_id {
        return Err(McpError::not_found("not found"));
    }
    if TERMINAL.contains(&live_run.state.as_str()) {
        let label = if live_run.purpose == PURPOSE_SPACE_COORDINATOR {
            "space coordinator run"
        } else {
            "chat run"
        };
        return Err(McpError::conflict(format!("{label} is {}", live_run.state)));
    }

    invoke(deps, caller, tool, args, Some(session.created_by)).await
}

fn wisp_read_tool(name: &str, read_only: bool) -> bool {
    matches!(
        name,
        "get_goal"
            | "submit_goal_verdict"
            | "report_progress"
            | "declare_blocked"
            | "search_tools"
            | "run_script"
    ) || (read_only
        && ASIDE_TOOLS.contains(&name)
        && !matches!(
            name,
            "desktop_observe" | "desktop_screenshot" | "db_run_readonly_query" | "k8s_snapshot"
        ))
}

#[test]
fn restricted_wisp_cannot_execute_actions_or_delegate() {
    for name in [
        "request_push",
        "run_subagent",
        "run_subagents",
        "mail_propose_draft",
        "wake_wisp",
        "update_wisp_contract",
        "browser_act",
    ] {
        assert!(!wisp_read_tool(name, true));
    }
    assert!(wisp_read_tool("list_pr_checks", true));
    assert!(wisp_read_tool("submit_goal_verdict", false));
}

/// Calls `tool` as `person`'s chat when there is one, and otherwise as a run
/// that never sees private pages (`pageview::run`, then
/// `pageview::include_agents` inside `pageview::person` for chats).
async fn invoke(
    deps: &Deps,
    caller: &Caller,
    tool: &crate::ToolDef,
    args: Value,
    person: Option<Uuid>,
) -> Result<Value, McpError> {
    // Apply the same restriction to direct MCP, REST and nested script calls.
    if let Some(run) = caller.run_id
        && !wisp_read_tool(&tool.name, tool.read_only)
        && vesper_runner::store::goal_wakes::restricted_wisp_turn(
            &deps.pool,
            uuid::Uuid::nil(),
            Some(run),
        )
        .await?
    {
        return Err(McpError::conflict(
            "This Wisp check is read-only. Ask the owner to review a separate action.",
        ));
    }
    let normalized_args = if args.is_null() { json!({}) } else { args };
    let ctx = ToolContext {
        deps: deps.clone(),
        caller: caller.clone(),
        tool_name: tool.name.clone(),
    };
    let call = (tool.handler)(ctx, normalized_args);
    match person {
        Some(id) => pageview::person(id, pageview::include_agents(true, call)).await,
        None => pageview::run(call).await,
    }
}

// ---------------------------------------------------------------------------
// Bearer authentication
// ---------------------------------------------------------------------------

pub(crate) fn json_response(status: StatusCode, body: Value) -> Response {
    let payload = serde_json::to_string(&body)
        .unwrap_or_else(|_| r#"{"code":"internal","message":"internal error"}"#.to_owned());
    (
        status,
        [(CONTENT_TYPE, "application/json")],
        format!("{payload}\n"),
    )
        .into_response()
}

fn unauthorized_missing_bearer() -> Response {
    let payload = json!({
        "code": "unauthenticated",
        "message": "send Authorization: Bearer vsp_…"
    });
    let text = serde_json::to_string(&payload).unwrap_or_default();
    (
        StatusCode::UNAUTHORIZED,
        [
            (WWW_AUTHENTICATE, r#"Bearer realm="vesper""#),
            (CONTENT_TYPE, "application/json"),
        ],
        format!("{text}\n"),
    )
        .into_response()
}

fn extract_bearer(headers: &HeaderMap) -> Result<&str, Response> {
    let Some(raw) = headers.get(AUTHORIZATION).and_then(|v| v.to_str().ok()) else {
        return Err(unauthorized_missing_bearer());
    };
    let Some(tok) = raw.strip_prefix("Bearer ") else {
        return Err(unauthorized_missing_bearer());
    };
    let trimmed = tok.trim();
    if trimmed.is_empty() {
        return Err(unauthorized_missing_bearer());
    }
    Ok(trimmed)
}

pub(crate) async fn authenticate(
    deps: &Deps,
    headers: &HeaderMap,
    allow_policy: bool,
) -> Result<Caller, Response> {
    authenticate_request(deps, headers, allow_policy, false).await
}

async fn authenticate_request(
    deps: &Deps,
    headers: &HeaderMap,
    allow_policy: bool,
    discovery: bool,
) -> Result<Caller, Response> {
    let token = extract_bearer(headers)?;
    let mut conn = match deps.pool.acquire().await {
        Ok(c) => c,
        Err(err) => {
            tracing::error!(err = %err, "agentapi auth pool acquire");
            return Err(McpError::internal(err.to_string()).into_response());
        }
    };
    let resolved = if discovery {
        resolve_discovery_token(&mut conn, token).await
    } else if allow_policy {
        resolve_policy_token(&mut conn, token).await
    } else {
        resolve_token(&mut conn, token).await
    };
    match resolved {
        Ok(caller) => Ok(caller),
        Err(TokenError::BadToken) => Err(json_response(
            StatusCode::UNAUTHORIZED,
            json!({
                "code": "unauthenticated",
                "message": "invalid or revoked token",
            }),
        )),
        Err(TokenError::Db(err)) => {
            tracing::error!(err = %err, "agentapi resolve token");
            Err(McpError::internal(err.to_string()).into_response())
        }
    }
}

async fn resolve_caller_run(deps: &Deps, caller: &Caller) -> Result<Option<Run>, McpError> {
    let Some(run_id) = caller.run_id else {
        return Ok(None);
    };
    let run = run_store::get_run(&deps.pool, run_id, caller.agent.workspace_id)
        .await?
        .ok_or_else(|| McpError::not_found("run not found"))?;
    Ok(Some(run))
}

// ---------------------------------------------------------------------------
// MCP Streamable HTTP (`/mcp`)
// ---------------------------------------------------------------------------

async fn mcp_get(State(deps): State<Deps>, headers: HeaderMap) -> Response {
    if let Err(resp) = authenticate(&deps, &headers, false).await {
        return resp;
    }
    (
        StatusCode::METHOD_NOT_ALLOWED,
        [(ALLOW, "POST, DELETE")],
        "Method Not Allowed\n",
    )
        .into_response()
}

async fn mcp_delete(State(deps): State<Deps>, headers: HeaderMap) -> Response {
    if let Err(resp) = authenticate(&deps, &headers, false).await {
        return resp;
    }
    StatusCode::NO_CONTENT.into_response()
}

#[derive(Debug, Deserialize)]
struct JsonRpcRequest {
    jsonrpc: String,
    #[serde(default)]
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Value,
}

pub(crate) fn jsonrpc_ok(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

pub(crate) fn jsonrpc_err(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message.into(),
        },
    })
}

async fn mcp_post(State(deps): State<Deps>, headers: HeaderMap, body: Bytes) -> Response {
    let caller = match authenticate_request(&deps, &headers, false, true).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };

    let parsed: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(err) => {
            return json_response(
                StatusCode::BAD_REQUEST,
                jsonrpc_err(Value::Null, -32700, format!("parse error: {err}")),
            );
        }
    };

    match parsed {
        Value::Object(_) => match handle_mcp_item(&deps, &caller, parsed).await {
            Some(reply) => json_response(StatusCode::OK, reply),
            None => StatusCode::ACCEPTED.into_response(),
        },
        Value::Array(items) => {
            if items.is_empty() {
                return json_response(
                    StatusCode::BAD_REQUEST,
                    jsonrpc_err(Value::Null, -32600, "invalid request: empty batch"),
                );
            }
            let mut replies = Vec::with_capacity(items.len());
            for item in items {
                if let Some(reply) = handle_mcp_item(&deps, &caller, item).await {
                    replies.push(reply);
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

async fn handle_mcp_item(deps: &Deps, caller: &Caller, raw: Value) -> Option<Value> {
    let req: JsonRpcRequest = match serde_json::from_value(raw) {
        Ok(r) => r,
        Err(_) => {
            return Some(jsonrpc_err(Value::Null, -32600, "invalid request"));
        }
    };
    if req.jsonrpc != "2.0" {
        return Some(jsonrpc_err(
            req.id.unwrap_or(Value::Null),
            -32600,
            "invalid jsonrpc version",
        ));
    }

    // Notifications carry no `id` and expect no JSON-RPC response body.
    let id = req.id?;

    // Checked per item, including mixed batches. Handshakes may discover
    // tools but never dispatch them before an authorized Send.
    if caller.kind == TOKEN_KIND_PREPARATION
        && !matches!(
            req.method.as_str(),
            "initialize" | "notifications/initialized" | "ping" | "tools/list"
        )
    {
        return Some(jsonrpc_err(id, -32601, "chat has no active turn"));
    }
    let reply = match req.method.as_str() {
        "initialize" => handle_initialize(deps, caller, id).await,
        "notifications/initialized" => jsonrpc_ok(id, json!({})),
        "ping" => jsonrpc_ok(id, json!({})),
        "tools/list" => handle_tools_list(deps, caller, id).await,
        "tools/call" => handle_tools_call(deps, caller, id, req.params).await,
        other => jsonrpc_err(id, -32601, format!("method not found: {other}")),
    };
    Some(reply)
}

async fn handle_initialize(deps: &Deps, caller: &Caller, id: Value) -> Value {
    let run = match resolve_caller_run(deps, caller).await {
        Ok(r) => r,
        Err(err) => return jsonrpc_err(id, err.jsonrpc_error_code(), err.mcp_message()),
    };
    let profile = run.as_ref().map_or(PROFILE_FULL, profile_for);
    jsonrpc_ok(
        id,
        json!({
            "protocolVersion": MCP_PROTOCOL_VERSION,
            "capabilities": {
                "tools": {}
            },
            "serverInfo": {
                "name": RESERVED_MCP_NAME,
                "version": deps.version.as_ref(),
            },
            "instructions": profile_instructions(profile),
        }),
    )
}

async fn handle_tools_list(deps: &Deps, caller: &Caller, id: Value) -> Value {
    let run = match resolve_caller_run(deps, caller).await {
        Ok(r) => r,
        Err(err) => return jsonrpc_err(id, err.jsonrpc_error_code(), err.mcp_message()),
    };
    let profile = run.as_ref().map_or(PROFILE_FULL, profile_for);
    let eager_code = profile_eager_code(profile);
    let runners_visible =
        crate::tools::runners::is_visible_for_workspace(deps, caller.agent.workspace_id).await;
    let tools: Vec<Value> = allowed_tools_for_run(&deps.registry, run.as_ref())
        .into_iter()
        .filter(|t| runners_visible || t.name != crate::tools::runners::TOOL_NAME)
        .map(|t| {
            let mut obj = Map::new();
            obj.insert("name".into(), json!(t.name));
            obj.insert("description".into(), json!(t.description));
            obj.insert("inputSchema".into(), t.input_schema.clone());
            if is_eager_tool(&t.name, eager_code) {
                obj.insert("_meta".into(), json!({ "anthropic/alwaysLoad": true }));
            }
            Value::Object(obj)
        })
        .collect();
    jsonrpc_ok(id, json!({ "tools": tools }))
}

#[derive(Debug, Deserialize)]
struct CallToolParams {
    name: String,
    #[serde(default)]
    arguments: Value,
}

async fn handle_tools_call(deps: &Deps, caller: &Caller, id: Value, params: Value) -> Value {
    let call: CallToolParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(err) => return jsonrpc_err(id, -32602, format!("invalid params: {err}")),
    };

    match dispatch_tool(deps, caller, &call.name, call.arguments).await {
        Ok(out) => {
            let text = match serde_json::to_string(&out) {
                Ok(s) => s,
                Err(err) => {
                    tracing::error!(tool = %call.name, err = %err, "mcp marshal tool result");
                    return jsonrpc_ok(
                        id,
                        json!({
                            "content": [{ "type": "text", "text": "internal error" }],
                            "isError": true,
                        }),
                    );
                }
            };
            let mut content = vec![json!({ "type": "text", "text": text })];
            if let Some(notice) = claim_mcp_chat_steers(deps, caller).await {
                content.push(json!({ "type": "text", "text": notice }));
            }
            jsonrpc_ok(id, json!({ "content": content }))
        }
        Err(err) => {
            if matches!(err, McpError::Internal(_)) {
                tracing::error!(
                    tool = %call.name,
                    agent = %caller.agent.handle,
                    err = %err,
                    "agent tool"
                );
            }
            jsonrpc_ok(
                id,
                json!({
                    "content": [{ "type": "text", "text": err.mcp_message() }],
                    "isError": true,
                }),
            )
        }
    }
}

async fn claim_mcp_chat_steers(deps: &Deps, caller: &Caller) -> Option<String> {
    let run_id = caller.run_id?;
    if caller.kind == TOKEN_KIND_POLICY {
        return None;
    }
    let (_, combined) = deps
        .runs
        .claim_pending_chat_steers(run_id, "mcp")
        .await
        .ok()?;
    if combined.trim().is_empty() {
        return None;
    }
    Some(format!(
        "<vesper_mid_turn_steer>\nThe person sent mid-turn guidance while this tool was running. Adjust your current turn accordingly:\n\n{combined}\n</vesper_mid_turn_steer>"
    ))
}

// ---------------------------------------------------------------------------
// REST Agent API (`/api/v1/agent/*`)
// ---------------------------------------------------------------------------

async fn rest_tool_policy(State(deps): State<Deps>, headers: HeaderMap, body: Bytes) -> Response {
    let caller = match authenticate(&deps, &headers, true).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    if body.len() > MAX_REST_BODY_BYTES {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({ "decision": "deny", "reason": "Invalid tool policy input" }),
        );
    }
    let check: ToolCheck = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({ "decision": "deny", "reason": "Invalid tool policy input" }),
            );
        }
    };

    let raw_job = headers
        .get(SUBAGENT_JOB_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .unwrap_or("");

    let decision_res = if !raw_job.is_empty() {
        check_subagent_job_policy(&deps, &caller, raw_job, &check).await
    } else if caller.kind == TOKEN_KIND_POLICY {
        Ok(ToolDecision::deny(
            "Policy-scoped token requires an active subagent job",
        ))
    } else {
        deps.runs
            .check_tool(&caller, &check)
            .await
            .map_err(McpError::from)
    };

    match decision_res {
        Ok(decision) => match serde_json::to_value(decision) {
            Ok(v) => json_response(StatusCode::OK, v),
            Err(_) => json_response(
                StatusCode::SERVICE_UNAVAILABLE,
                json!({
                    "decision": "deny",
                    "reason": "Tool policy unavailable; retry after the service recovers",
                }),
            ),
        },
        Err(err) => {
            tracing::error!(err = %err, "agentapi tool policy");
            json_response(
                StatusCode::SERVICE_UNAVAILABLE,
                json!({
                    "decision": "deny",
                    "reason": "Tool policy unavailable; retry after the service recovers",
                }),
            )
        }
    }
}

async fn check_subagent_job_policy(
    deps: &Deps,
    caller: &Caller,
    raw_job_id: &str,
    check: &ToolCheck,
) -> Result<ToolDecision, McpError> {
    let Some(run_id) = caller.run_id else {
        return Ok(ToolDecision::deny(
            "Tool policy requires a run-scoped token",
        ));
    };
    let Ok(job_id) = Uuid::parse_str(raw_job_id.trim()) else {
        return Ok(ToolDecision::deny("Invalid subagent job id"));
    };
    let Some(job) = subagent_jobs::get_subagent_job(&deps.pool, job_id).await? else {
        return Ok(ToolDecision::deny("Subagent job is not active"));
    };
    if job.run_id != run_id || job.status != "running" {
        return Ok(ToolDecision::deny("Subagent job is not running"));
    }
    let Some(run) = run_store::get_run(&deps.pool, run_id, caller.agent.workspace_id).await? else {
        return Ok(ToolDecision::deny("Run not found"));
    };
    let Ok(parent_spec) = runs::spec(&run) else {
        return Ok(ToolDecision::deny("Invalid parent run spec"));
    };
    let Ok(sub_spec) =
        subagent_spec_for_job(&parent_spec, &job.agent_type, &job.model, &job.effort)
    else {
        return Ok(ToolDecision::deny("Invalid subagent type"));
    };
    deps.runs
        .check_tool_with_spec(caller, &sub_spec, check)
        .await
        .map_err(McpError::from)
}

async fn rest_steers_claim(State(deps): State<Deps>, headers: HeaderMap) -> Response {
    let caller = match authenticate(&deps, &headers, false).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let has_subagent_job = headers
        .get(SUBAGENT_JOB_HEADER)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|s| !s.trim().is_empty());

    // Subagents and policy-only tokens must never drain parent chat steers.
    if caller.kind == TOKEN_KIND_POLICY || has_subagent_job {
        return json_response(
            StatusCode::OK,
            json!({ "steers": Vec::<ClaimedSteer>::new(), "combined": "" }),
        );
    }
    let Some(run_id) = caller.run_id else {
        return json_response(
            StatusCode::OK,
            json!({ "steers": Vec::<ClaimedSteer>::new(), "combined": "" }),
        );
    };

    match deps.runs.claim_pending_chat_steers(run_id, "hook").await {
        Ok((steers, combined)) => json_response(
            StatusCode::OK,
            json!({ "steers": steers, "combined": combined }),
        ),
        Err(err) => {
            tracing::error!(run = %run_id, err = %err, "agentapi claim steers");
            json_response(
                StatusCode::SERVICE_UNAVAILABLE,
                json!({ "code": "unavailable", "message": "failed to claim steers" }),
            )
        }
    }
}

async fn rest_list_tools(State(deps): State<Deps>, headers: HeaderMap) -> Response {
    let caller = match authenticate(&deps, &headers, false).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let run = match resolve_caller_run(&deps, &caller).await {
        Ok(r) => r,
        Err(err) => return err.into_response(),
    };
    let list: Vec<Value> = allowed_tools_for_run(&deps.registry, run.as_ref())
        .into_iter()
        .map(|t| {
            json!({
                "name": t.name,
                "description": t.description,
                "read_only": t.read_only,
                "input_schema": t.input_schema,
            })
        })
        .collect();
    json_response(StatusCode::OK, json!({ "tools": list }))
}

async fn rest_call_tool(
    State(deps): State<Deps>,
    Path(name): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let caller = match authenticate(&deps, &headers, false).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    if body.len() > MAX_REST_BODY_BYTES {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({ "code": "invalid", "message": "body must be JSON arguments" }),
        );
    }
    let args = if body.is_empty() {
        json!({})
    } else {
        match serde_json::from_slice::<Value>(&body) {
            Ok(v) => v,
            Err(_) => {
                return json_response(
                    StatusCode::BAD_REQUEST,
                    json!({ "code": "invalid", "message": "body must be JSON arguments" }),
                );
            }
        }
    };

    match dispatch_tool(&deps, &caller, &name, args).await {
        Ok(out) => json_response(StatusCode::OK, out),
        Err(err) => err.into_response(),
    }
}
