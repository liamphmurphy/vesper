//! VM deps, repositories, PR gates, test environments, runner environment,
//! codegraph explorer, and push requests routes.

use std::collections::{BTreeMap, HashMap, HashSet};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, Query, State};
use axum::http::{Extensions, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::Row;
use uuid::Uuid;
use vesper_proto::error::ErrorCode;
use vesper_realtime::node_lease::{
    ConnectedNodeSnapshot, is_isolation_driver, normalize_backend_id,
};
use vesper_runner::chatmodels::{
    SubagentTierModels, SubagentTierRules, decode_subagent_tier_rules,
    normalize_subagent_tier_rules,
};
use vesper_runner::personas::store::list_personas;
use vesper_runner::prgates::config::{RepoConfig, normalize_gate_storage, parse_repo_config_json};
use vesper_runner::repositories::Owner as RepoOwner;
use vesper_runner::runs::chat_compact::effective_workspace_auto_rollover;
use vesper_runner::runs::subagents::clamp_concurrent_subagents;
use vesper_runner::store::chat_spaces::chat_spaces_by_ids;
use vesper_runner::testenv::{Recipe, repo_key};
use vesper_runner::vmdeps::{
    HydraChannelResolver, MAX_TOOLBOX_PACKAGES, RequestProgress, WorkspaceConfig,
    capability_boundary_notes, normalize_nix_package_list, parse_workspace_config, valid_nix_attr,
    validate_full_nixpkgs_rev, validate_nixpkgs_channel, validate_refresh_interval_days,
};

use crate::error::{ApiError, json_response};
use crate::{AppState, acting_user};

/// OpenAPI-relative `(METHOD, path)` entries mounted by this module (paths relative to `/api/v1`).
pub const OPENAPI_ROUTES: &[(&str, &str)] = &[
    // Runner & environment
    ("GET", "/runner"),
    ("PUT", "/runner/settings"),
    ("PUT", "/runner/slot-limit"),
    ("GET", "/runner/environment"),
    ("GET", "/runner/storage"),
    ("POST", "/runner/storage/prune"),
    // Test environments
    ("GET", "/runner/test-environments"),
    ("PUT", "/runner/test-environments"),
    ("DELETE", "/runner/test-environments"),
    // Repositories
    ("GET", "/repositories/sources"),
    ("PUT", "/repositories/sources"),
    ("DELETE", "/repositories/sources"),
    ("GET", "/repositories"),
    ("GET", "/repositories/presets"),
    ("GET", "/repositories/owner/{owner}"),
    ("PUT", "/chats/{id}/repository"),
    // PR gates
    ("GET", "/chats/{id}/pr-gate-proposals"),
    ("POST", "/chats/{id}/pr-gate-proposals/{proposal_id}"),
    ("GET", "/pr-gates/catalog"),
    // Push requests & code review
    ("GET", "/chats/{id}/code-review"),
    ("GET", "/chats/{id}/push-requests"),
    ("POST", "/push-requests/{id}"),
    ("POST", "/push-requests/{id}/address-pr-feedback"),
    ("POST", "/push-requests/{id}/remediate-gates"),
    ("GET", "/repository-push-policies"),
    ("PUT", "/repository-push-policies"),
    // VM dependencies
    ("GET", "/chats/{id}/vm-dependencies"),
    ("POST", "/vm-dependency-requests/{id}/decide"),
    ("GET", "/vm-deps/config"),
    ("PATCH", "/vm-deps/config"),
    ("POST", "/vm-deps/pin/refresh"),
    ("POST", "/vm-deps/pin/rollback"),
    ("POST", "/vm-deps/toolbox"),
    ("DELETE", "/vm-deps/toolbox/{pkg}"),
    ("POST", "/vm-deps/cache/prune"),
];

const MAX_JSON_BODY: usize = 1 << 20;
const MIN_CONCURRENT_SUBAGENTS: i32 = 1;
const MAX_CONCURRENT_SUBAGENTS_CAP: i32 = 16;

type Handled = Result<Response, ApiError>;

pub fn router() -> Router<AppState> {
    Router::new()
        // Runner & environment
        .route("/api/v1/runner", get(get_runner_status))
        .route("/api/v1/runner/settings", put(update_runner_settings))
        .route("/api/v1/runner/slot-limit", put(set_runner_slot_limit))
        .route("/api/v1/runner/environment", get(get_runner_environment))
        .route("/api/v1/runner/storage", get(get_runner_storage))
        .route("/api/v1/runner/storage/prune", post(prune_runner_storage))
        // Test environments
        .route(
            "/api/v1/runner/test-environments",
            get(list_test_environments)
                .put(put_test_environment)
                .delete(delete_test_environment),
        )
        // Repositories
        .route(
            "/api/v1/repositories/sources",
            get(list_repository_sources)
                .put(save_repository_source)
                .delete(delete_repository_source),
        )
        .route("/api/v1/repositories", get(search_repositories))
        .route("/api/v1/repositories/presets", get(get_repository_presets))
        .route(
            "/api/v1/repositories/owner/{owner}",
            get(list_owner_repositories),
        )
        .route("/api/v1/chats/{id}/repository", put(set_chat_repository))
        // PR gates
        .route(
            "/api/v1/chats/{id}/pr-gate-proposals",
            get(list_pr_gate_proposals),
        )
        .route(
            "/api/v1/chats/{id}/pr-gate-proposals/{proposal_id}",
            post(decide_pr_gate_proposal),
        )
        .route("/api/v1/pr-gates/catalog", get(get_pr_gates_catalog))
        // Push requests & code review
        .route("/api/v1/chats/{id}/code-review", get(get_chat_code_review))
        .route("/api/v1/chats/{id}/push-requests", get(list_push_requests))
        .route("/api/v1/push-requests/{id}", post(decide_push_request))
        .route(
            "/api/v1/push-requests/{id}/address-pr-feedback",
            post(address_push_request_pr_feedback),
        )
        .route(
            "/api/v1/push-requests/{id}/remediate-gates",
            post(remediate_push_request_gates),
        )
        .route(
            "/api/v1/repository-push-policies",
            get(list_repository_push_policies).put(set_repository_push_policy),
        )
        // VM dependencies
        .route(
            "/api/v1/chats/{id}/vm-dependencies",
            get(list_chat_vm_dependencies),
        )
        .route(
            "/api/v1/vm-dependency-requests/{id}/decide",
            post(decide_vm_dependency_request),
        )
        .route(
            "/api/v1/vm-deps/config",
            get(get_vm_deps_config).patch(update_vm_deps_config),
        )
        .route("/api/v1/vm-deps/pin/refresh", post(refresh_vm_deps_pin))
        .route("/api/v1/vm-deps/pin/rollback", post(rollback_vm_deps_pin))
        .route("/api/v1/vm-deps/toolbox", post(add_vm_deps_toolbox_package))
        .route(
            "/api/v1/vm-deps/toolbox/{pkg}",
            delete(remove_vm_deps_toolbox_package),
        )
        .route("/api/v1/vm-deps/cache/prune", post(prune_vm_deps_cache))
        // CodeGraph Explorer (non-OpenAPI mux routes)
        .route(
            "/api/v1/codegraph/repos",
            get(codegraph_list_repos).post(codegraph_add_repo),
        )
        .route(
            "/api/v1/codegraph/repos/{id}",
            delete(codegraph_delete_repo),
        )
        .route("/api/v1/codegraph/packages", get(codegraph_packages))
        .route(
            "/api/v1/codegraph/blast-radius",
            post(codegraph_blast_radius),
        )
        .route(
            "/api/v1/codegraph/dead-symbols",
            get(codegraph_dead_symbols),
        )
        .route("/api/v1/codegraph/symbols", get(codegraph_symbols))
        .route("/api/v1/codegraph/definition", get(codegraph_definition))
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

async fn read_json<T: for<'de> Deserialize<'de>>(body: Body) -> Result<T, ApiError> {
    let bytes = to_bytes(body, MAX_JSON_BODY)
        .await
        .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, ErrorCode::Invalid, "invalid body"))?;
    serde_json::from_slice(&bytes).map_err(|e| {
        ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            format!("invalid JSON: {e}"),
            "body",
        )
    })
}

fn parse_uuid(raw: &str, field: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(raw).map_err(|_| {
        ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "must be a UUID",
            field,
        )
    })
}

fn no_store_json<T: Serialize + ?Sized>(status: StatusCode, value: &T) -> Response {
    let mut resp = json_response(status, value);
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

async fn ensure_own_chat(
    state: &AppState,
    ws: Uuid,
    user_id: Uuid,
    chat_id: Uuid,
) -> Result<(), ApiError> {
    let row =
        sqlx::query("SELECT created_by FROM chat_sessions WHERE id = $1 AND workspace_id = $2")
            .bind(chat_id)
            .bind(ws)
            .fetch_optional(&state.pool)
            .await
            .map_err(|e| ApiError::internal("get chat session", e))?;
    match row {
        Some(r) => {
            let created_by: Uuid = r.try_get("created_by").unwrap_or_default();
            if created_by != user_id {
                return Err(ApiError::new(
                    StatusCode::NOT_FOUND,
                    ErrorCode::NotFound,
                    "not found",
                ));
            }
            Ok(())
        }
        None => Err(ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "not found",
        )),
    }
}

// ---------------------------------------------------------------------------
// 1. Repositories
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct RepositorySourceBody {
    kind: String,
    name: String,
}

#[derive(Deserialize)]
struct SearchRepositoriesQuery {
    q: Option<String>,
    refresh: Option<bool>,
}

#[derive(Deserialize)]
struct RefreshQuery {
    refresh: Option<bool>,
}

#[derive(Deserialize)]
struct SetChatRepositoryBody {
    repository: Option<String>,
}

async fn list_repository_sources(State(state): State<AppState>, ext: Extensions) -> Handled {
    let u = acting_user(&ext)?;
    let owner = RepoOwner {
        workspace_id: u.workspace_id,
        user_id: u.id,
    };
    let rows = state.runs.repositories().sources(owner).await?;
    let out: Vec<Value> = rows
        .into_iter()
        .map(|r| json!({ "kind": r.kind, "name": r.name }))
        .collect();
    Ok(json_response(StatusCode::OK, &out))
}

async fn save_repository_source(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let req: RepositorySourceBody = read_json(body).await?;
    let owner = RepoOwner {
        workspace_id: u.workspace_id,
        user_id: u.id,
    };
    state
        .runs
        .repositories()
        .save(owner, &req.kind, &req.name, false)
        .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn delete_repository_source(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let req: RepositorySourceBody = read_json(body).await?;
    let owner = RepoOwner {
        workspace_id: u.workspace_id,
        user_id: u.id,
    };
    state
        .runs
        .repositories()
        .save(owner, &req.kind, &req.name, true)
        .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn search_repositories(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<SearchRepositoriesQuery>,
) -> Handled {
    let u = acting_user(&ext)?;
    let owner = RepoOwner {
        workspace_id: u.workspace_id,
        user_id: u.id,
    };
    let rows = state
        .runs
        .repositories()
        .search(
            owner,
            q.q.as_deref().unwrap_or(""),
            q.refresh.unwrap_or(false),
        )
        .await?;
    let out: Vec<Value> = rows
        .into_iter()
        .map(|r| json!({ "name": r.name, "url": r.url }))
        .collect();
    Ok(json_response(StatusCode::OK, &out))
}

async fn get_repository_presets(State(state): State<AppState>, ext: Extensions) -> Handled {
    let u = acting_user(&ext)?;
    let owner = RepoOwner {
        workspace_id: u.workspace_id,
        user_id: u.id,
    };
    let presets = state.runs.repositories().presets(owner).await?;
    let owners: Vec<Value> = presets
        .owners
        .into_iter()
        .map(|o| json!({ "login": o.login, "organization": o.organization }))
        .collect();
    let mut obj = serde_json::Map::new();
    obj.insert("owners".into(), Value::Array(owners));
    if !presets.warning.is_empty() {
        obj.insert("warning".into(), Value::String(presets.warning));
    }
    Ok(json_response(StatusCode::OK, &Value::Object(obj)))
}

async fn list_owner_repositories(
    State(state): State<AppState>,
    ext: Extensions,
    Path(owner_name): Path<String>,
    Query(q): Query<RefreshQuery>,
) -> Handled {
    let u = acting_user(&ext)?;
    let owner = RepoOwner {
        workspace_id: u.workspace_id,
        user_id: u.id,
    };
    let rows = state
        .runs
        .repositories()
        .owner_repos(owner, &owner_name, q.refresh.unwrap_or(false))
        .await?;
    let out: Vec<Value> = rows
        .into_iter()
        .map(|r| json!({ "name": r.name, "url": r.url }))
        .collect();
    Ok(json_response(StatusCode::OK, &out))
}

async fn set_chat_repository(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    let req: SetChatRepositoryBody = read_json(body).await?;
    let chat = state
        .runs
        .set_chat_repository(
            u.workspace_id,
            u.id,
            chat_id,
            req.repository.as_deref().unwrap_or(""),
            None,
        )
        .await?;
    Ok(json_response(
        StatusCode::OK,
        &json!({
            "id": chat.id,
            "workspace_id": chat.workspace_id,
            "title": chat.title,
            "repo_url": chat.repo_url,
            "updated_at": chat.updated_at,
        }),
    ))
}

// ---------------------------------------------------------------------------
// 2. Runner & Environment
// ---------------------------------------------------------------------------

struct RunnerEntry {
    json: Value,
    online: bool,
    slots: i32,
    busy: i32,
}

fn primary_node_backend(backends: &[String], capabilities: &[String]) -> String {
    for raw in backends {
        let norm = normalize_backend_id(raw);
        if is_isolation_driver(&norm) {
            return norm;
        }
    }
    for raw in capabilities {
        let norm = raw.trim().to_ascii_lowercase();
        if let Some(driver) = norm
            .strip_prefix("backend:")
            .map(normalize_backend_id)
            .filter(|d| !d.is_empty())
        {
            return driver;
        }
    }
    backends
        .iter()
        .map(|raw| normalize_backend_id(raw))
        .find(|norm| !norm.is_empty())
        .unwrap_or_else(|| "node".into())
}

fn runner_node_entry(
    row: &vesper_db::models::RunnerNode,
    live: Option<&ConnectedNodeSnapshot>,
) -> RunnerEntry {
    let connected = live.is_some();
    let state = match row.state.trim() {
        "cordoned" => "cordoned",
        "draining" => "draining",
        _ => "active",
    };
    let online = connected && state == "active";
    let backends = live
        .map(|s| s.backends.as_slice())
        .filter(|b| !b.is_empty())
        .unwrap_or(&row.backends);
    let capabilities = live
        .map(|s| s.capabilities.as_slice())
        .filter(|c| !c.is_empty())
        .unwrap_or(&row.capabilities);
    let backend = primary_node_backend(backends, capabilities);
    let max_concurrent = live
        .map_or(row.slot_limit, |s| {
            i32::try_from(s.slot_limit).unwrap_or(i32::MAX)
        })
        .max(0);
    let running = if connected {
        i32::try_from(live.map_or(0, ConnectedNodeSnapshot::effective_active_slots))
            .unwrap_or(i32::MAX)
    } else {
        0
    };
    let version = live
        .map(|s| s.version.as_str())
        .filter(|v| !v.is_empty())
        .unwrap_or(&row.version);
    let heartbeat_at = match (row.last_heartbeat_at, live.map(|s| s.last_heartbeat_at)) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };

    // Omit `slot_limit`: on Node Link nodes `runner_nodes.slot_limit` is the node's
    // configured capacity, not a temporary cap below `max_concurrent`. Sending it
    // would make PowerController repeatedly call PUT /api/v1/runner/slot-limit null.
    let mut info = serde_json::Map::new();
    info.insert("id".into(), Value::String(row.id.clone()));
    info.insert("backend".into(), Value::String(backend));
    info.insert("max_concurrent".into(), json!(max_concurrent));
    info.insert("running".into(), json!(running));
    info.insert("online".into(), json!(online));
    info.insert("connected".into(), json!(connected));
    info.insert("state".into(), Value::String(state.to_owned()));
    info.insert("version".into(), Value::String(version.to_owned()));
    if let Some(ts) = heartbeat_at {
        info.insert("heartbeat_at".into(), json!(ts));
    }

    RunnerEntry {
        json: Value::Object(info),
        online,
        slots: if online { max_concurrent } else { 0 },
        busy: running,
    }
}

async fn build_runner_status(state: &AppState, ws: Uuid) -> Result<Value, ApiError> {
    let cfg = sqlx::query(
        "SELECT host_folder_workspaces, max_concurrent_subagents, subagent_tier_routing, \
                subagent_tier_models, default_auto_rollover_tokens \
         FROM workspaces WHERE id = $1",
    )
    .bind(ws)
    .fetch_one(&state.pool)
    .await
    .map_err(|e| ApiError::internal("workspace runner settings", e))?;

    let host_folder_workspaces: bool = cfg.try_get("host_folder_workspaces").unwrap_or(false);
    let max_concurrent_subagents: i32 = cfg.try_get("max_concurrent_subagents").unwrap_or(4);
    let subagent_tier_routing: bool = cfg.try_get("subagent_tier_routing").unwrap_or(false);
    let subagent_tier_models_raw: Value = cfg
        .try_get("subagent_tier_models")
        .unwrap_or_else(|_| json!({}));
    let default_auto_rollover_tokens: Option<i64> =
        cfg.try_get("default_auto_rollover_tokens").ok().flatten();

    let tier_rules_bytes = serde_json::to_vec(&subagent_tier_models_raw).unwrap_or_default();
    let decoded_rules = decode_subagent_tier_rules(&tier_rules_bytes);
    let mut tier_models_map = serde_json::Map::new();
    for (h, m) in decoded_rules.0 {
        let mut entry = serde_json::Map::new();
        if !m.fast.is_empty() {
            entry.insert("fast".into(), Value::String(m.fast));
        }
        if !m.standard.is_empty() {
            entry.insert("standard".into(), Value::String(m.standard));
        }
        if !m.deep.is_empty() {
            entry.insert("deep".into(), Value::String(m.deep));
        }
        tier_models_map.insert(h, Value::Object(entry));
    }

    let eff_default_rollover = effective_workspace_auto_rollover(default_auto_rollover_tokens, 0);

    let runner_rows = sqlx::query(
        "SELECT id, backend, max_concurrent, running, version, heartbeat_at, \
                host_workspaces_dir, slot_limit \
         FROM runners WHERE heartbeat_at > now() - interval '45 seconds' ORDER BY started_at",
    )
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("live runners", e))?;

    let mut runners = Vec::with_capacity(runner_rows.len());
    let mut seen_ids = HashSet::with_capacity(runner_rows.len());
    let mut total_slots: i32 = 0;
    let mut total_busy: i32 = 0;
    let mut online = false;
    for r in &runner_rows {
        let id: String = r.try_get("id").unwrap_or_default();
        let backend: String = r.try_get("backend").unwrap_or_default();
        let max_concurrent: i32 = r.try_get("max_concurrent").unwrap_or(0);
        let running: i32 = r.try_get("running").unwrap_or(0);
        let version: String = r.try_get("version").unwrap_or_default();
        let heartbeat_at: DateTime<Utc> = r.try_get("heartbeat_at").unwrap_or_else(|_| Utc::now());
        let host_dir: String = r.try_get("host_workspaces_dir").unwrap_or_default();
        let slot_limit: Option<i32> = r.try_get("slot_limit").ok().flatten();

        seen_ids.insert(id.clone());
        let mut info = serde_json::Map::new();
        info.insert("id".into(), Value::String(id));
        info.insert("backend".into(), Value::String(backend));
        info.insert("max_concurrent".into(), json!(max_concurrent));
        info.insert("running".into(), json!(running));
        info.insert("online".into(), json!(true));
        info.insert("version".into(), Value::String(version));
        info.insert("heartbeat_at".into(), json!(heartbeat_at));
        if !host_dir.is_empty() {
            info.insert("host_workspaces_dir".into(), Value::String(host_dir));
        }
        let mut slots = max_concurrent;
        if let Some(limit) = slot_limit {
            info.insert("slot_limit".into(), json!(limit));
            slots = slots.min(limit);
        }
        total_slots = total_slots.saturating_add(slots);
        total_busy = total_busy.saturating_add(running);
        online = true;
        runners.push(Value::Object(info));
    }

    let node_rows = vesper_db::runner_nodes::list_workspace_runner_nodes(&state.pool, ws)
        .await
        .map_err(|e| ApiError::internal("workspace runner nodes", e))?;
    let live_nodes: HashMap<String, ConnectedNodeSnapshot> = state
        .node_leases
        .connected_nodes(ws)
        .into_iter()
        .map(|snap| (snap.node_id.clone(), snap))
        .collect();
    let mut offline_nodes = Vec::new();
    for node in &node_rows {
        if !seen_ids.insert(node.id.clone()) {
            continue;
        }
        let entry = runner_node_entry(node, live_nodes.get(&node.id));
        if entry.online {
            online = true;
            total_slots = total_slots.saturating_add(entry.slots);
            total_busy = total_busy.saturating_add(entry.busy);
            runners.push(entry.json);
        } else {
            offline_nodes.push(entry.json);
        }
    }
    // Keep online nodes ahead of offline ones so clients inspecting `runners[0]`
    // (StackController, PowerController) select an online runner when one exists.
    runners.extend(offline_nodes);
    let live: i32 = sqlx::query_scalar(
        "SELECT count(*)::int FROM runs \
         WHERE state IN ('starting', 'running') \
           AND purpose NOT IN ('chat', 'space_coordinator', 'research', 'workflow', 'learning')",
    )
    .fetch_one(&state.pool)
    .await
    .map_err(|e| ApiError::internal("live work runs count", e))?;

    let queued: i32 = sqlx::query_scalar("SELECT count(*)::int FROM runs WHERE state = 'queued'")
        .fetch_one(&state.pool)
        .await
        .map_err(|e| ApiError::internal("queued runs count", e))?;

    let mut out = serde_json::Map::new();
    out.insert("online".into(), json!(online));
    out.insert("slots".into(), json!(total_slots));
    out.insert("busy".into(), json!(total_busy));
    out.insert("live".into(), json!(live));
    out.insert("queued".into(), json!(queued));
    out.insert("runners".into(), Value::Array(runners));
    out.insert(
        "host_folder_workspaces".into(),
        json!(host_folder_workspaces),
    );
    out.insert(
        "max_concurrent_subagents".into(),
        json!(clamp_concurrent_subagents(i64::from(
            max_concurrent_subagents
        ))),
    );
    out.insert("subagent_tier_routing".into(), json!(subagent_tier_routing));
    out.insert(
        "subagent_tier_models".into(),
        Value::Object(tier_models_map),
    );
    if let Some(v) = default_auto_rollover_tokens {
        out.insert("default_auto_rollover_tokens".into(), json!(v));
    }
    out.insert(
        "effective_default_auto_rollover_tokens".into(),
        json!(eff_default_rollover),
    );
    Ok(Value::Object(out))
}

async fn get_runner_status(State(state): State<AppState>, ext: Extensions) -> Handled {
    let u = acting_user(&ext)?;
    let st = build_runner_status(&state, u.workspace_id).await?;
    Ok(json_response(StatusCode::OK, &st))
}

#[derive(Deserialize)]
struct UpdateRunnerSettingsBody {
    host_folder_workspaces: Option<bool>,
    max_concurrent_subagents: Option<i32>,
    subagent_tier_routing: Option<bool>,
    subagent_tier_models: Option<HashMap<String, TierModelEntry>>,
    #[serde(default, deserialize_with = "present_threshold")]
    default_auto_rollover_tokens: Option<Option<i64>>,
}

// An omitted field leaves the workspace alone. Explicit null restores the server default.
fn present_threshold<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<Option<i64>>, D::Error> {
    Option::<i64>::deserialize(d).map(Some)
}

#[derive(Deserialize)]
struct TierModelEntry {
    fast: Option<String>,
    standard: Option<String>,
    deep: Option<String>,
}

async fn update_runner_settings(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let req: UpdateRunnerSettingsBody = read_json(body).await?;

    if let Some(n) = req.max_concurrent_subagents
        && !(MIN_CONCURRENT_SUBAGENTS..=MAX_CONCURRENT_SUBAGENTS_CAP).contains(&n)
    {
        return Err(ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            format!(
                "must be between {MIN_CONCURRENT_SUBAGENTS} and {MAX_CONCURRENT_SUBAGENTS_CAP}"
            ),
            "max_concurrent_subagents",
        ));
    }

    let tier_models_json: Option<Value> = if let Some(entries) = req.subagent_tier_models {
        let mut raw = BTreeMap::new();
        for (h, e) in entries {
            raw.insert(
                h,
                SubagentTierModels {
                    fast: e.fast.unwrap_or_default(),
                    standard: e.standard.unwrap_or_default(),
                    deep: e.deep.unwrap_or_default(),
                },
            );
        }
        let norm = normalize_subagent_tier_rules(&SubagentTierRules(raw)).map_err(|e| {
            ApiError::with_field(
                StatusCode::BAD_REQUEST,
                ErrorCode::Invalid,
                e.to_string(),
                "subagent_tier_models",
            )
        })?;
        Some(serde_json::to_value(norm).map_err(|e| ApiError::internal("marshal tier models", e))?)
    } else {
        None
    };

    if let Some(Some(v)) = req.default_auto_rollover_tokens
        && v < 0
    {
        return Err(ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "must be 0 or positive",
            "default_auto_rollover_tokens",
        ));
    }

    if req.host_folder_workspaces.is_some()
        || req.max_concurrent_subagents.is_some()
        || req.subagent_tier_routing.is_some()
        || tier_models_json.is_some()
    {
        sqlx::query(
            "UPDATE workspaces \
             SET host_folder_workspaces = coalesce($2, host_folder_workspaces), \
                 max_concurrent_subagents = coalesce($3, max_concurrent_subagents), \
                 subagent_tier_routing = coalesce($4, subagent_tier_routing), \
                 subagent_tier_models = coalesce($5, subagent_tier_models), \
                 updated_at = now() \
             WHERE id = $1",
        )
        .bind(u.workspace_id)
        .bind(req.host_folder_workspaces)
        .bind(req.max_concurrent_subagents)
        .bind(req.subagent_tier_routing)
        .bind(tier_models_json)
        .execute(&state.pool)
        .await
        .map_err(|e| ApiError::internal("set workspace runner settings", e))?;
    }

    if let Some(rollover_val) = req.default_auto_rollover_tokens {
        sqlx::query(
            "UPDATE workspaces SET default_auto_rollover_tokens = $2, updated_at = now() WHERE id = $1",
        )
        .bind(u.workspace_id)
        .bind(rollover_val)
        .execute(&state.pool)
        .await
        .map_err(|e| ApiError::internal("set workspace auto rollover", e))?;
    }

    let st = build_runner_status(&state, u.workspace_id).await?;
    Ok(json_response(StatusCode::OK, &st))
}

async fn set_runner_slot_limit(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let raw: Value = read_json(body).await?;
    let limit_field = raw.get("limit").ok_or_else(|| {
        ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "required: a number from 1 to 32, or null",
            "limit",
        )
    })?;
    let limit: Option<i32> = if limit_field.is_null() {
        None
    } else {
        let n = limit_field.as_i64().ok_or_else(|| {
            ApiError::with_field(
                StatusCode::BAD_REQUEST,
                ErrorCode::Invalid,
                "must be between 1 and 32, or null",
                "limit",
            )
        })?;
        if !(1..=32).contains(&n) {
            return Err(ApiError::with_field(
                StatusCode::BAD_REQUEST,
                ErrorCode::Invalid,
                "must be between 1 and 32, or null",
                "limit",
            ));
        }
        Some(n as i32)
    };

    // `runner_nodes.slot_limit` is NOT NULL and overwritten by every Node Link
    // heartbeat from the node's own config, and PATCH /api/v1/runner-nodes/{id}
    // does not accept `slot_limit`. Refuse non-null caps when only Node Link
    // runners exist so callers never see a silent no-op (or fake thermal easing).
    let updated = sqlx::query("UPDATE runners SET slot_limit = $1")
        .bind(limit)
        .execute(&state.pool)
        .await
        .map_err(|e| ApiError::internal("set runner slot limit", e))?;

    if limit.is_some() && updated.rows_affected() == 0 {
        let has_node_runners =
            !vesper_db::runner_nodes::list_workspace_runner_nodes(&state.pool, u.workspace_id)
                .await
                .map_err(|e| ApiError::internal("workspace runner nodes", e))?
                .is_empty();
        if has_node_runners {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                ErrorCode::Conflict,
                "temporary slot limits are not yet supported for Node Link runners; configure slot_limit on each runner process",
            ));
        }
    }

    let st = build_runner_status(&state, u.workspace_id).await?;
    Ok(json_response(StatusCode::OK, &st))
}

#[derive(Deserialize)]
struct RunnerEnvQuery {
    run_id: Option<Uuid>,
}

async fn get_runner_environment(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<RunnerEnvQuery>,
) -> Handled {
    let u = acting_user(&ext)?;
    let status = build_runner_status(&state, u.workspace_id).await?;
    let rows = sqlx::query(
        "SELECT * FROM ( \
           SELECT DISTINCT ON (coalesce(nullif(e.payload->>'runner_id', ''), r.runner_id, '')) \
             r.id AS run_id, \
             coalesce(nullif(e.payload->>'runner_id', ''), r.runner_id, '')::text AS runner_id, \
             e.at AS recorded_at, \
             e.payload \
           FROM run_events e \
           JOIN runs r ON r.id = e.run_id \
           WHERE r.workspace_id = $1 \
             AND e.type = 'lifecycle' AND e.payload->>'state' = 'environment_snapshot' \
             AND ($2::uuid IS NULL OR r.id = $2) \
           ORDER BY coalesce(nullif(e.payload->>'runner_id', ''), r.runner_id, ''), e.at DESC, e.seq DESC \
         ) sub ORDER BY recorded_at DESC LIMIT 50",
    )
    .bind(u.workspace_id)
    .bind(q.run_id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("runner environments", e))?;

    let mut snapshots = Vec::new();
    for row in rows {
        let run_id: Uuid = row.try_get("run_id").unwrap_or_default();
        let runner_id: String = row.try_get("runner_id").unwrap_or_default();
        let recorded_at: DateTime<Utc> = row.try_get("recorded_at").unwrap_or_else(|_| Utc::now());
        let payload: Value = row.try_get("payload").unwrap_or(Value::Null);
        let backend = payload
            .get("backend")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let Some(mut report) = payload.get("report").cloned() else {
            continue;
        };
        let status_str = report.get("status").and_then(Value::as_str).unwrap_or("");
        if !matches!(status_str, "ready" | "failed" | "unconfigured") {
            continue;
        }
        if let Some(obj) = report.as_object_mut() {
            for key in [
                "tools",
                "caches",
                "packages",
                "go_modules",
                "npm_projects",
                "playwright",
            ] {
                if obj.get(key).is_none_or(Value::is_null) {
                    obj.insert(key.into(), Value::Array(Vec::new()));
                }
            }
        }
        snapshots.push(json!({
            "run_id": run_id,
            "runner_id": runner_id,
            "backend": backend,
            "recorded_at": recorded_at,
            "report": report,
        }));
    }

    Ok(json_response(
        StatusCode::OK,
        &json!({ "runner": status, "snapshots": snapshots }),
    ))
}

// ---------------------------------------------------------------------------
// 3. Test Environments
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct PutTestEnvironmentBody {
    repo: String,
    recipe: Recipe,
}

#[derive(Deserialize)]
struct DeleteTestEnvironmentQuery {
    repo: String,
}

fn test_env_row_to_json(row: &sqlx::postgres::PgRow) -> Value {
    let repo: String = row.try_get("repo").unwrap_or_default();
    let recipe: Value = row.try_get("recipe").unwrap_or_else(|_| json!({}));
    let inferred_from: Option<String> = row.try_get("inferred_from").ok().flatten();
    let learned_from_run_id: Option<Uuid> = row.try_get("learned_from_run_id").ok().flatten();
    let edited_at: Option<DateTime<Utc>> = row.try_get("edited_at").ok().flatten();
    let created_at: DateTime<Utc> = row.try_get("created_at").unwrap_or_else(|_| Utc::now());
    let updated_at: DateTime<Utc> = row.try_get("updated_at").unwrap_or_else(|_| Utc::now());
    json!({
        "repo": repo,
        "recipe": recipe,
        "inferred_from": inferred_from,
        "learned_from_run_id": learned_from_run_id,
        "edited_at": edited_at,
        "created_at": created_at,
        "updated_at": updated_at,
    })
}

async fn list_test_environments(State(state): State<AppState>, ext: Extensions) -> Handled {
    let u = acting_user(&ext)?;
    let rows = sqlx::query("SELECT * FROM test_environments WHERE workspace_id = $1 ORDER BY repo")
        .bind(u.workspace_id)
        .fetch_all(&state.pool)
        .await
        .map_err(|e| ApiError::internal("list test environments", e))?;
    let envs: Vec<Value> = rows.iter().map(test_env_row_to_json).collect();
    Ok(json_response(
        StatusCode::OK,
        &json!({ "environments": envs }),
    ))
}

async fn put_test_environment(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let mut req: PutTestEnvironmentBody = read_json(body).await?;
    let repo = repo_key(&req.repo);
    if repo.is_empty() || repo.len() > 500 || !repo.contains('/') {
        return Err(ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "must be a repository URL or key like github.com/acme/app",
            "repo",
        ));
    }
    req.recipe.validate().map_err(|e| {
        ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            e.to_string(),
            "recipe",
        )
    })?;
    let recipe_val = serde_json::to_value(&req.recipe)
        .map_err(|e| ApiError::internal("serialize test recipe", e))?;

    let row = sqlx::query(
        "INSERT INTO test_environments (workspace_id, repo, recipe, edited_at) \
         VALUES ($1, $2, $3, now()) \
         ON CONFLICT (workspace_id, repo) DO UPDATE \
         SET recipe = EXCLUDED.recipe, edited_at = now(), updated_at = now() \
         RETURNING *",
    )
    .bind(u.workspace_id)
    .bind(&repo)
    .bind(&recipe_val)
    .fetch_one(&state.pool)
    .await
    .map_err(|e| ApiError::internal("put test environment", e))?;

    Ok(json_response(StatusCode::OK, &test_env_row_to_json(&row)))
}

async fn delete_test_environment(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<DeleteTestEnvironmentQuery>,
) -> Handled {
    let u = acting_user(&ext)?;
    let repo = repo_key(&q.repo);
    let res = sqlx::query("DELETE FROM test_environments WHERE workspace_id = $1 AND repo = $2")
        .bind(u.workspace_id)
        .bind(&repo)
        .execute(&state.pool)
        .await
        .map_err(|e| ApiError::internal("delete test environment", e))?;
    if res.rows_affected() == 0 {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "not found",
        ));
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

// ---------------------------------------------------------------------------
// 4. PR Gates
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct DecidePRGateProposalBody {
    decision: String,
}

fn persona_brief_json(p: &vesper_runner::personas::store::Persona) -> Value {
    let mut m = serde_json::Map::new();
    m.insert("id".into(), json!(p.id));
    m.insert("name".into(), json!(p.name));
    m.insert("color".into(), json!(p.color));
    if p.avatar_key.as_deref().is_some_and(|k| !k.is_empty()) {
        m.insert(
            "avatar_url".into(),
            json!(format!("/api/v1/personas/{}/avatar?v={}", p.id, p.revision)),
        );
    }
    if p.character_svg.as_deref().is_some_and(|s| !s.is_empty()) {
        m.insert("has_character".into(), json!(true));
    }
    Value::Object(m)
}

fn space_brief_json(sp: &vesper_runner::store::models::ChatSpace) -> Value {
    json!({
        "id": sp.id,
        "name": sp.name,
        "color": sp.color,
    })
}

fn pr_gate_proposal_to_json(
    p: &vesper_runner::store::models::PrGateProposal,
    personas_by_id: &HashMap<Uuid, vesper_runner::personas::store::Persona>,
    spaces_by_id: &HashMap<Uuid, vesper_runner::store::models::ChatSpace>,
) -> Value {
    let mut obj = serde_json::Map::new();
    obj.insert("id".into(), json!(p.id));
    obj.insert("chat_id".into(), json!(p.chat_id));
    if let Some(pid) = p.proposed_by
        && let Some(persona) = personas_by_id.get(&pid)
    {
        obj.insert("proposed_by".into(), persona_brief_json(persona));
    }
    if let Some(pid) = p.target_persona_id
        && let Some(persona) = personas_by_id.get(&pid)
    {
        obj.insert("target_persona".into(), persona_brief_json(persona));
    }
    if let Some(sid) = p.target_space_id
        && let Some(sp) = spaces_by_id.get(&sid)
    {
        obj.insert("target_space".into(), space_brief_json(sp));
    }
    obj.insert("repository".into(), json!(p.repository));
    obj.insert("summary".into(), json!(p.summary));
    obj.insert("state".into(), json!(p.state));
    obj.insert("created_at".into(), json!(p.created_at));
    if let Some(d) = p.decided_at {
        obj.insert("decided_at".into(), json!(d));
    }
    if let Some(raw) = &p.proposed_pr_gates
        && !raw.is_null()
    {
        obj.insert("proposed_pr_gates".into(), raw.clone());
    }
    if let Some(raw) = &p.proposed_space_pr_gates
        && !raw.is_null()
    {
        obj.insert("proposed_space_pr_gates".into(), raw.clone());
    }
    if let Some(raw) = &p.proposed_repo_cfg {
        let cfg = parse_repo_config_json(raw);
        if !cfg.is_empty()
            && let Ok(v) = serde_json::to_value(cfg)
        {
            obj.insert("proposed_repo_config".into(), v);
        }
    }
    if let Some(storage) = &p.proposed_gate_storage {
        obj.insert(
            "proposed_gate_storage".into(),
            json!(normalize_gate_storage(storage)),
        );
    }
    Value::Object(obj)
}

async fn pr_gate_proposal_refs(
    state: &AppState,
    ws: Uuid,
    user_id: Uuid,
    rows: &[vesper_runner::store::models::PrGateProposal],
) -> Result<
    (
        HashMap<Uuid, vesper_runner::personas::store::Persona>,
        HashMap<Uuid, vesper_runner::store::models::ChatSpace>,
    ),
    ApiError,
> {
    let need_personas = rows
        .iter()
        .any(|p| p.proposed_by.is_some() || p.target_persona_id.is_some());
    let personas_by_id = if need_personas {
        list_personas(&state.pool, ws, user_id)
            .await
            .map_err(|e| ApiError::internal("list personas for pr gate proposals", e))?
            .into_iter()
            .map(|p| (p.id, p))
            .collect()
    } else {
        HashMap::new()
    };
    let mut space_ids: Vec<Uuid> = rows.iter().filter_map(|p| p.target_space_id).collect();
    space_ids.sort();
    space_ids.dedup();
    let spaces_by_id = if !space_ids.is_empty() {
        chat_spaces_by_ids(&state.pool, &space_ids, ws, user_id)
            .await
            .map_err(|e| ApiError::internal("list spaces for pr gate proposals", e))?
            .into_iter()
            .map(|sp| (sp.id, sp))
            .collect()
    } else {
        HashMap::new()
    };
    Ok((personas_by_id, spaces_by_id))
}

async fn list_pr_gate_proposals(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    let rows = state
        .runs
        .list_pr_gate_proposals(u.workspace_id, u.id, chat_id)
        .await?;
    let (personas_by_id, spaces_by_id) =
        pr_gate_proposal_refs(&state, u.workspace_id, u.id, &rows).await?;
    let proposals: Vec<Value> = rows
        .iter()
        .map(|p| pr_gate_proposal_to_json(p, &personas_by_id, &spaces_by_id))
        .collect();
    Ok(json_response(
        StatusCode::OK,
        &json!({ "proposals": proposals }),
    ))
}

async fn decide_pr_gate_proposal(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, proposal_id)): Path<(String, String)>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    let prop_id = parse_uuid(&proposal_id, "proposal_id")?;
    let req: DecidePRGateProposalBody = read_json(body).await?;
    let approve = match req.decision.as_str() {
        "approve" => true,
        "decline" => false,
        _ => {
            return Err(ApiError::with_field(
                StatusCode::BAD_REQUEST,
                ErrorCode::Invalid,
                "must be approve or decline",
                "decision",
            ));
        }
    };
    let decision = state
        .runs
        .decide_pr_gate_proposal(u.workspace_id, u.id, chat_id, prop_id, approve)
        .await?;
    let (personas_by_id, spaces_by_id) = pr_gate_proposal_refs(
        &state,
        u.workspace_id,
        u.id,
        std::slice::from_ref(&decision.proposal),
    )
    .await?;
    Ok(json_response(
        StatusCode::OK,
        &pr_gate_proposal_to_json(&decision.proposal, &personas_by_id, &spaces_by_id),
    ))
}

fn pr_gates_catalog_json() -> Value {
    let gates: Vec<Value> = vesper_runner::prgates::GATES
        .iter()
        .map(|g| {
            json!({
                "id": g.id,
                "name": g.name,
                "tier": g.tier,
                "category": g.category,
            })
        })
        .collect();
    json!({ "gates": gates })
}

async fn get_pr_gates_catalog() -> Handled {
    Ok(json_response(StatusCode::OK, &pr_gates_catalog_json()))
}

// ---------------------------------------------------------------------------
// 5. Push Requests & Code Review
// ---------------------------------------------------------------------------

async fn get_chat_code_review(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    ensure_own_chat(&state, u.workspace_id, u.id, chat_id).await?;
    let rows = sqlx::query("SELECT * FROM chat_code_reviews WHERE chat_id = $1 ORDER BY repo_url")
        .bind(chat_id)
        .fetch_all(&state.pool)
        .await
        .map_err(|e| ApiError::internal("chat code reviews", e))?;

    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let repo_url: String = r.try_get("repo_url").unwrap_or_default();
        let branch: String = r.try_get("branch").unwrap_or_default();
        let base_sha: String = r.try_get("base_sha").unwrap_or_default();
        let head_sha: String = r.try_get("head_sha").unwrap_or_default();
        let dirty: bool = r.try_get("dirty").unwrap_or(false);
        let live: bool = r.try_get("live").unwrap_or(false);
        let updated_at: DateTime<Utc> = r.try_get("updated_at").unwrap_or_else(|_| Utc::now());
        let commits: Value = r.try_get("commits").unwrap_or_else(|_| json!([]));
        let files: Value = r.try_get("files").unwrap_or_else(|_| json!([]));
        let tree: Value = r.try_get("tree").unwrap_or_else(|_| json!([]));
        let tree_truncated: bool = r.try_get("tree_truncated").unwrap_or(false);
        out.push(json!({
            "repository": repo_url,
            "branch": branch,
            "base_sha": base_sha,
            "head_sha": head_sha,
            "dirty": dirty,
            "live": live,
            "updated_at": updated_at,
            "commits": commits,
            "files": files,
            "tree": tree,
            "tree_truncated": tree_truncated,
        }));
    }
    Ok(json_response(
        StatusCode::OK,
        &json!({ "repositories": out }),
    ))
}

fn push_request_row_to_json(r: &sqlx::postgres::PgRow) -> Value {
    let id: Uuid = r.try_get("id").unwrap_or_default();
    let repo_url: String = r.try_get("repo_url").unwrap_or_default();
    let branch: String = r.try_get("branch").unwrap_or_default();
    let base_branch: String = r.try_get("base_branch").unwrap_or_default();
    let base_sha: String = r.try_get("base_sha").unwrap_or_default();
    let head_sha: String = r.try_get("head_sha").unwrap_or_default();
    let title: String = r.try_get("title").unwrap_or_default();
    let body: String = r.try_get("body").unwrap_or_default();
    let draft: bool = r.try_get("draft").unwrap_or(false);
    let state_str: String = r.try_get("state").unwrap_or_default();
    let auto: bool = r.try_get("auto").unwrap_or(false);
    let pr_url: Option<String> = r.try_get("pr_url").ok().flatten();
    let pr_number: Option<i32> = r.try_get("pr_number").ok().flatten();
    let pr_state: Option<String> = r.try_get("pr_state").ok().flatten();
    let gate_report: Option<Value> = r.try_get("gate_report").ok().flatten();
    let error: Option<String> = r.try_get("error").ok().flatten();
    let run_id: Option<Uuid> = r.try_get("run_id").ok().flatten();
    let message_id: Option<Uuid> = r.try_get("message_id").ok().flatten();
    let created_at: DateTime<Utc> = r.try_get("created_at").unwrap_or_else(|_| Utc::now());
    let decided_at: Option<DateTime<Utc>> = r.try_get("decided_at").ok().flatten();
    let commits: Value = r.try_get("commits").unwrap_or_else(|_| json!([]));
    let files: Value = r.try_get("files").unwrap_or_else(|_| json!([]));

    let mut obj = serde_json::Map::new();
    obj.insert("id".into(), json!(id));
    obj.insert("repository".into(), json!(repo_url));
    obj.insert("branch".into(), json!(branch));
    obj.insert("base_branch".into(), json!(base_branch));
    obj.insert("base_sha".into(), json!(base_sha));
    obj.insert("head_sha".into(), json!(head_sha));
    obj.insert("title".into(), json!(title));
    obj.insert("body".into(), json!(body));
    obj.insert("draft".into(), json!(draft));
    obj.insert("state".into(), json!(state_str));
    obj.insert("auto".into(), json!(auto));
    obj.insert("commits".into(), commits);
    obj.insert("files".into(), files);
    obj.insert("created_at".into(), json!(created_at));
    if let Some(v) = pr_url {
        obj.insert("pr_url".into(), json!(v));
    }
    if let Some(v) = pr_number {
        obj.insert("pr_number".into(), json!(v));
    }
    if let Some(v) = pr_state {
        obj.insert("pr_state".into(), json!(v));
    }
    if let Some(v) = gate_report
        && !v.is_null()
    {
        obj.insert("gate_report".into(), v);
    }
    if let Some(v) = error {
        obj.insert("error".into(), json!(v));
    }
    if let Some(v) = run_id {
        obj.insert("run_id".into(), json!(v));
    }
    if let Some(v) = message_id {
        obj.insert("message_id".into(), json!(v));
    }
    if let Some(v) = decided_at {
        obj.insert("decided_at".into(), json!(v));
    }
    Value::Object(obj)
}

async fn list_push_requests(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    ensure_own_chat(&state, u.workspace_id, u.id, chat_id).await?;
    let rows = sqlx::query(
        "SELECT * FROM ( \
           SELECT * FROM push_requests WHERE chat_id = $1 \
           ORDER BY (state IN ('staging', 'pending', 'pushing')) DESC, created_at DESC LIMIT 20 \
         ) r ORDER BY created_at, id",
    )
    .bind(chat_id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("list push requests", e))?;
    let out: Vec<Value> = rows.iter().map(push_request_row_to_json).collect();
    Ok(json_response(StatusCode::OK, &json!({ "requests": out })))
}

#[derive(Deserialize)]
struct DecidePushRequestBody {
    decision: String,
    title: Option<String>,
    body: Option<String>,
    draft: Option<bool>,
    override_gates: Option<bool>,
}

fn push_report_ready(report: &Value, head: Option<&str>) -> bool {
    matches!(
        report["status"].as_str(),
        Some("passed" | "skipped" | "failed")
    ) && report["head_sha"]
        .as_str()
        .is_none_or(|sha| sha.is_empty() || Some(sha) == head)
}

async fn decide_push_request(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let req_id = parse_uuid(&id, "id")?;
    let req: DecidePushRequestBody = read_json(body).await?;
    if !matches!(req.decision.as_str(), "push" | "always" | "deny") {
        return Err(ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "must be push, always or deny",
            "decision",
        ));
    }

    let cur = sqlx::query(
        "SELECT * FROM push_requests WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
    )
    .bind(req_id)
    .bind(u.workspace_id)
    .bind(u.id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("get push request", e))?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, "not found"))?;

    let cur_state: String = cur.try_get("state").unwrap_or_default();
    if cur_state != "pending" {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "this push is no longer waiting",
        ));
    }

    let in_workspace: Option<i32> =
        sqlx::query_scalar("SELECT 1 FROM chat_sessions WHERE id = $1 AND workspace_id = $2")
            .bind(cur.try_get::<Uuid, _>("chat_id").unwrap_or_default())
            .bind(u.workspace_id)
            .fetch_optional(&state.pool)
            .await
            .map_err(|e| ApiError::internal("get push request chat", e))?;
    if in_workspace.is_none() {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "not found",
        ));
    }

    let token = crate::routes::github_prs::reveal_github_token(&state, u.workspace_id).await?;

    if req.decision == "deny" {
        let declined: vesper_db::models::PushRequest = sqlx::query_as(
            "UPDATE push_requests SET state = 'declined', decided_at = now() \
             WHERE id = $1 AND workspace_id = $2 AND user_id = $3 AND state = 'pending' RETURNING *",
        )
        .bind(req_id)
        .bind(u.workspace_id)
        .bind(u.id)
        .fetch_optional(&state.pool)
        .await
        .map_err(|e| ApiError::internal("decline push request", e))?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::CONFLICT,
                ErrorCode::Conflict,
                "this push is no longer waiting",
            )
        })?;
        // Like shipping, the follow-up runs in its own task so a dropped
        // client can't leak the staging ref or skip the coordinator sync.
        let (pool, blobs, id, chat_id) = (
            state.pool.clone(),
            std::sync::Arc::clone(&state.blobs),
            declined.id,
            declined.chat_id,
        );
        tokio::spawn(async move {
            if !token.is_empty() {
                vesper_dev::pushreq::discard_with_blobs(
                    &github_client(&token),
                    Some(&blobs),
                    &declined,
                )
                .await;
            } else {
                let staged_lfs =
                    vesper_core::lfs::parse_staged_lfs_objects(&declined.lfs_objects);
                if !staged_lfs.is_empty() {
                    vesper_dev::pushreq::cleanup_staged_lfs_objects(&blobs, &staged_lfs).await;
                }
            }
            sync_push_coordinator(&pool, chat_id).await;
        })
        .await
        .map_err(|e| ApiError::internal("decline push request", e))?;
        return push_request_response(&state, id).await;
    }

    if token.is_empty() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "no GitHub token: add git:pat in Settings → Connections & secrets",
        ));
    }

    let override_gates = req.override_gates.unwrap_or(false);
    let always = req.decision == "always";
    if let Ok(Some(rep)) = cur.try_get::<Option<Value>, _>("gate_report") {
        let status = rep.get("status").and_then(Value::as_str).unwrap_or("");
        if !push_report_ready(&rep, cur.try_get::<String, _>("head_sha").ok().as_deref()) {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                ErrorCode::Conflict,
                "Incomplete or outdated gate report. Decline and request a fresh push.",
            ));
        }
        let require_override = rep
            .get("require_override")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let failed_count = rep.get("failed_count").and_then(Value::as_i64).unwrap_or(0);
        let config_modified = rep
            .get("config_modified")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if status == "failed" && require_override && !override_gates {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                ErrorCode::Conflict,
                format!(
                    "PR quality gates failed ({failed_count} failed check(s)); confirm override_gates to push anyway"
                ),
            ));
        }
        if always && (status == "failed" || config_modified) {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                ErrorCode::Conflict,
                "cannot enable Always allow on a push with failed gates or modified .vesper/gates.yaml; use override to push once",
            ));
        }
    }

    let mut title: String = cur.try_get("title").unwrap_or_default();
    let mut pr_body: String = cur.try_get("body").unwrap_or_default();
    let mut draft: bool = cur.try_get("draft").unwrap_or(false);
    if let Some(t) = req.title {
        let trimmed = t.trim();
        if trimmed.is_empty() {
            return Err(ApiError::with_field(
                StatusCode::BAD_REQUEST,
                ErrorCode::Invalid,
                "required",
                "title",
            ));
        }
        title = trimmed.to_owned();
    }
    if let Some(b) = req.body {
        pr_body = b;
    }
    if let Some(d) = req.draft {
        draft = d;
    }

    let claimed: vesper_db::models::PushRequest = sqlx::query_as(
        "UPDATE push_requests SET state = 'pushing', title = $4, body = $5, draft = $6, auto = false, decided_at = now() \
         WHERE id = $1 AND workspace_id = $2 AND user_id = $3 AND state = 'pending' RETURNING *",
    )
    .bind(req_id)
    .bind(u.workspace_id)
    .bind(u.id)
    .bind(&title)
    .bind(&pr_body)
    .bind(draft)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("claim push request", e))?
    .ok_or_else(|| {
        ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "this push is no longer waiting",
        )
    })?;

    if always
        && let Err(e) = sqlx::query(
            "INSERT INTO repository_push_policies (workspace_id, user_id, repo_url, auto_push, updated_at) \
             VALUES ($1, $2, $3, true, now()) \
             ON CONFLICT (user_id, repo_url) DO UPDATE SET auto_push = true, updated_at = now()",
        )
        .bind(u.workspace_id)
        .bind(u.id)
        .bind(&claimed.repo_url)
        .execute(&state.pool)
        .await
    {
        tracing::warn!(error = %e, push_request = %claimed.id, "save always-allow push policy");
    }

    // Shipping, recording and the coordinator sync run in their own task so a
    // dropped HTTP client can't cancel them mid-flight.
    let pool = state.pool.clone();
    let blobs = std::sync::Arc::clone(&state.blobs);
    let gh = github_client(&token);
    let handle = tokio::spawn(async move {
        let res = vesper_dev::pushreq::ship_with_blobs(&gh, Some(&blobs), &claimed).await;
        let done = vesper_dev::pushreq::finish(&pool, &claimed, res.as_ref()).await?;
        let has_pr = done.pr_url.as_deref().is_some_and(|s| !s.is_empty());
        if res.is_ok() && done.state == "pushed" && has_pr {
            match vesper_dev::pushreq::cleanup_chat_checkpoints(&gh, &pool, &done).await {
                Ok((_, errors)) => {
                    for e in errors {
                        tracing::warn!(error = %e, push_request = %done.id, "clean up chat checkpoint");
                    }
                }
                Err(e) => {
                    tracing::warn!(error = %e, push_request = %done.id, "clean up chat checkpoints");
                }
            }
        }
        sync_push_coordinator(&pool, done.chat_id).await;
        Ok::<_, vesper_dev::pushreq::PushReqError>(done)
    });
    let done = handle
        .await
        .map_err(|e| ApiError::internal("ship push request", e))?
        .map_err(|e| ApiError::internal("finish push request", e))?;
    push_request_response(&state, done.id).await
}

/// Builds the GitHub client for `token`, honouring `GITHUB_API_URL`.
fn github_client(token: &str) -> vesper_dev::pushreq::GitHub {
    match std::env::var("GITHUB_API_URL") {
        Ok(url) if !url.trim().is_empty() => {
            vesper_dev::pushreq::GitHub::with_base_url(url.trim(), token)
        }
        _ => vesper_dev::pushreq::GitHub::new(token),
    }
}

/// Re-syncs the coordinator's child state for `chat_id`; failures only log.
async fn sync_push_coordinator(pool: &sqlx::PgPool, chat_id: Uuid) {
    let res = async {
        let mut tx = pool.begin().await.map_err(|e| e.to_string())?;
        vesper_runner::runs::coordinator::sync_coordinator_child_state(&mut tx, chat_id)
            .await
            .map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())
    }
    .await;
    if let Err(e) = res {
        tracing::warn!(error = %e, %chat_id, "sync coordinator state after push decision");
    }
}

/// Re-selects a push request by id and renders it as the 200 response.
async fn push_request_response(state: &AppState, id: Uuid) -> Handled {
    let row = sqlx::query("SELECT * FROM push_requests WHERE id = $1")
        .bind(id)
        .fetch_one(&state.pool)
        .await
        .map_err(|e| ApiError::internal("get push request", e))?;
    Ok(json_response(
        StatusCode::OK,
        &push_request_row_to_json(&row),
    ))
}

#[derive(Deserialize)]
struct AddressPRFeedbackBody {
    mode: String,
}

async fn address_push_request_pr_feedback(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let req_id = parse_uuid(&id, "id")?;
    let req: AddressPRFeedbackBody = read_json(body).await?;
    let msg = state
        .runs
        .address_push_request_pr_feedback(u.workspace_id, u.id, req_id, &req.mode)
        .await?;
    Ok(json_response(
        StatusCode::CREATED,
        &json!({
            "id": msg.id,
            "chat_id": msg.session_id,
            "role": msg.role,
            "body": msg.body_md,
            "created_at": msg.created_at,
        }),
    ))
}

async fn remediate_push_request_gates(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let req_id = parse_uuid(&id, "id")?;
    let msg = state
        .runs
        .remediate_push_request_gates(u.workspace_id, u.id, req_id)
        .await?;
    Ok(json_response(
        StatusCode::CREATED,
        &json!({
            "id": msg.id,
            "chat_id": msg.session_id,
            "role": msg.role,
            "body": msg.body_md,
            "created_at": msg.created_at,
        }),
    ))
}

fn push_policy_row_to_json(r: &sqlx::postgres::PgRow) -> Value {
    let repo_url: String = r.try_get("repo_url").unwrap_or_default();
    let auto_push: bool = r.try_get("auto_push").unwrap_or(false);
    let gate_storage: String = r.try_get("gate_storage").unwrap_or_default();
    let allow_host_mac_sandbox: bool = r.try_get("allow_host_mac_sandbox").unwrap_or(true);
    let gate_config_val: Value = r.try_get("gate_config").unwrap_or_else(|_| json!({}));
    let parsed_cfg = parse_repo_config_json(&gate_config_val);
    let mut obj = serde_json::Map::new();
    obj.insert("repository".into(), json!(repo_url));
    obj.insert("auto_push".into(), json!(auto_push));
    obj.insert(
        "allow_host_mac_sandbox".into(),
        json!(allow_host_mac_sandbox),
    );
    obj.insert(
        "gate_storage".into(),
        json!(normalize_gate_storage(&gate_storage)),
    );
    if !parsed_cfg.is_empty()
        && let Ok(v) = serde_json::to_value(parsed_cfg)
    {
        obj.insert("gate_config".into(), v);
    }
    Value::Object(obj)
}

async fn list_repository_push_policies(State(state): State<AppState>, ext: Extensions) -> Handled {
    let u = acting_user(&ext)?;
    let rows = sqlx::query(
        "SELECT * FROM repository_push_policies \
         WHERE workspace_id = $1 AND user_id = $2 \
           AND (auto_push OR NOT allow_host_mac_sandbox OR gate_config <> '{}'::jsonb OR gate_storage <> 'unset') \
         ORDER BY repo_url",
    )
    .bind(u.workspace_id)
    .bind(u.id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("list repository push policies", e))?;
    let policies: Vec<Value> = rows.iter().map(push_policy_row_to_json).collect();
    Ok(json_response(
        StatusCode::OK,
        &json!({ "policies": policies }),
    ))
}

#[derive(Deserialize)]
struct SetRepositoryPushPolicyBody {
    repository: String,
    #[serde(default)]
    auto_push: bool,
    gate_storage: Option<String>,
    gate_config: Option<RepoConfig>,
    allow_host_mac_sandbox: Option<bool>,
}

async fn set_repository_push_policy(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let req: SetRepositoryPushPolicyBody = read_json(body).await?;
    let repo = req.repository.trim();
    if repo.is_empty() {
        return Err(ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "required",
            "repository",
        ));
    }
    let gate_storage: Option<String> = match req.gate_storage {
        Some(raw) => {
            let trimmed = raw.trim();
            if !matches!(trimmed, "unset" | "repo" | "vesper") {
                return Err(ApiError::with_field(
                    StatusCode::BAD_REQUEST,
                    ErrorCode::Invalid,
                    "must be unset, repo, or vesper",
                    "gate_storage",
                ));
            }
            Some(trimmed.to_owned())
        }
        None => None,
    };
    let gate_cfg_json: Option<Value> = match req.gate_config {
        Some(mut cfg) => {
            if cfg.is_empty() {
                Some(json!({}))
            } else {
                cfg.normalize_and_validate()?;
                Some(
                    serde_json::to_value(&cfg)
                        .map_err(|e| ApiError::internal("serialize gate config", e))?,
                )
            }
        }
        None => None,
    };

    let row = sqlx::query(
        "INSERT INTO repository_push_policies (workspace_id, user_id, repo_url, auto_push, gate_config, gate_storage, allow_host_mac_sandbox, updated_at) \
         VALUES ($1, $2, $3, $4, COALESCE($5::jsonb, '{}'::jsonb), COALESCE($6::text, 'unset'), COALESCE($7::boolean, true), now()) \
         ON CONFLICT (user_id, repo_url) DO UPDATE SET \
           auto_push = EXCLUDED.auto_push, \
           gate_config = COALESCE($5::jsonb, repository_push_policies.gate_config), \
           gate_storage = COALESCE($6::text, repository_push_policies.gate_storage), \
           allow_host_mac_sandbox = COALESCE($7::boolean, repository_push_policies.allow_host_mac_sandbox), \
           updated_at = now() \
         RETURNING *",
    )
    .bind(u.workspace_id)
    .bind(u.id)
    .bind(repo)
    .bind(req.auto_push)
    .bind(gate_cfg_json)
    .bind(gate_storage)
    .bind(req.allow_host_mac_sandbox)
    .fetch_one(&state.pool)
    .await
    .map_err(|e| ApiError::internal("set repository push policy", e))?;

    Ok(json_response(
        StatusCode::OK,
        &push_policy_row_to_json(&row),
    ))
}

// ---------------------------------------------------------------------------
// 6. VM Dependencies
// ---------------------------------------------------------------------------

async fn load_workspace_vm_deps_config(
    state: &AppState,
    ws: Uuid,
) -> Result<WorkspaceConfig, ApiError> {
    let raw: Value = sqlx::query_scalar("SELECT vm_deps_config FROM workspaces WHERE id = $1")
        .bind(ws)
        .fetch_one(&state.pool)
        .await
        .map_err(|e| ApiError::internal("get workspace vm_deps_config", e))?;
    let bytes = serde_json::to_vec(&raw).unwrap_or_default();
    Ok(parse_workspace_config(&bytes))
}

async fn save_workspace_vm_deps_config(
    state: &AppState,
    ws: Uuid,
    cfg: &WorkspaceConfig,
) -> Result<(), ApiError> {
    let val =
        serde_json::to_value(cfg).map_err(|e| ApiError::internal("serialize vm_deps_config", e))?;
    sqlx::query(
        "UPDATE workspaces SET vm_deps_config = $2::jsonb, updated_at = now() WHERE id = $1",
    )
    .bind(ws)
    .bind(val)
    .execute(&state.pool)
    .await
    .map_err(|e| ApiError::internal("set workspace vm_deps_config", e))?;
    Ok(())
}

fn vm_dep_request_row_to_json(r: &sqlx::postgres::PgRow) -> Value {
    let id: Uuid = r.try_get("id").unwrap_or_default();
    let chat_id: Uuid = r.try_get("chat_id").unwrap_or_default();
    let run_id: Option<Uuid> = r.try_get("run_id").ok().flatten();
    let space_id: Option<Uuid> = r.try_get("space_id").ok().flatten();
    let kind: String = r.try_get("kind").unwrap_or_default();
    let packages: Vec<String> = r.try_get("packages").unwrap_or_default();
    let remove_packages: Vec<String> = r.try_get("remove_packages").unwrap_or_default();
    let replace_packages: bool = r.try_get("replace_packages").unwrap_or(false);
    let resource_overrides: Value = r
        .try_get("resource_overrides")
        .unwrap_or_else(|_| json!({}));
    let capability: String = r.try_get("capability").unwrap_or_default();
    let flake_ref: String = r.try_get("flake_ref").unwrap_or_default();
    let repo_key_str: String = r.try_get("repo_key").unwrap_or_default();
    let reason: String = r.try_get("reason").unwrap_or_default();
    let state_str: String = r.try_get("state").unwrap_or_default();
    let decision_scope: Option<String> = r.try_get("decision_scope").ok().flatten();
    let progress_val: Value = r.try_get("progress").unwrap_or_else(|_| json!({}));
    let progress_bytes = serde_json::to_vec(&progress_val).unwrap_or_default();
    let progress: RequestProgress = serde_json::from_slice(&progress_bytes).unwrap_or_default();
    let created_at: DateTime<Utc> = r.try_get("created_at").unwrap_or_else(|_| Utc::now());
    let decided_at: Option<DateTime<Utc>> = r.try_get("decided_at").ok().flatten();
    let completed_at: Option<DateTime<Utc>> = r.try_get("completed_at").ok().flatten();

    let mut obj = serde_json::Map::new();
    obj.insert("id".into(), json!(id));
    obj.insert("chat_id".into(), json!(chat_id));
    obj.insert("kind".into(), json!(kind));
    obj.insert("packages".into(), json!(packages));
    obj.insert("capability".into(), json!(capability));
    obj.insert("flake_ref".into(), json!(flake_ref));
    obj.insert("repo_key".into(), json!(repo_key_str));
    obj.insert("reason".into(), json!(reason));
    obj.insert("state".into(), json!(state_str));
    obj.insert("progress".into(), json!(progress));
    obj.insert("created_at".into(), json!(created_at));
    if let Some(v) = run_id {
        obj.insert("run_id".into(), json!(v));
    }
    if let Some(v) = space_id {
        obj.insert("space_id".into(), json!(v));
    }
    if let Some(v) = decision_scope {
        obj.insert("decision_scope".into(), json!(v));
    }
    if let Some(v) = decided_at {
        obj.insert("decided_at".into(), json!(v));
    }
    if let Some(v) = completed_at {
        obj.insert("completed_at".into(), json!(v));
    }
    if !remove_packages.is_empty() {
        obj.insert("remove_packages".into(), json!(remove_packages));
    }
    if replace_packages {
        obj.insert("replace_packages".into(), json!(true));
    }
    if kind == vesper_runner::vmdeps::KIND_SPACE_RESOURCES
        || resource_overrides
            .as_object()
            .is_some_and(|m| !m.is_empty())
    {
        obj.insert("resource_overrides".into(), resource_overrides);
    }
    if kind == vesper_runner::vmdeps::KIND_CAPABILITY && !capability.is_empty() {
        let (_, notes) = capability_boundary_notes(&capability);
        if !notes.is_empty() {
            obj.insert("boundary_notes".into(), json!(notes));
        }
    }
    Value::Object(obj)
}

async fn list_chat_vm_dependencies(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    ensure_own_chat(&state, u.workspace_id, u.id, chat_id).await?;

    let ws_cfg = load_workspace_vm_deps_config(&state, u.workspace_id).await?;
    let req_rows = sqlx::query(
        "SELECT * FROM vm_dependency_requests WHERE chat_id = $1 ORDER BY created_at DESC, id DESC LIMIT 30",
    )
    .bind(chat_id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("list chat vm dependency requests", e))?;
    let requests: Vec<Value> = req_rows.iter().map(vm_dep_request_row_to_json).collect();

    let grant_rows = sqlx::query(
        "SELECT kind, value, scope, granted_at FROM chat_vm_grants WHERE chat_id = $1 ORDER BY kind, value",
    )
    .bind(chat_id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("list chat vm grants", e))?;
    let grants: Vec<Value> = grant_rows
        .iter()
        .map(|g| {
            let gkind: String = g.try_get("kind").unwrap_or_default();
            let gval: String = g.try_get("value").unwrap_or_default();
            let gscope: String = g.try_get("scope").unwrap_or_default();
            let granted_at: DateTime<Utc> = g.try_get("granted_at").unwrap_or_else(|_| Utc::now());
            json!({
                "kind": gkind,
                "value": gval,
                "scope": gscope,
                "granted_at": granted_at,
            })
        })
        .collect();

    Ok(json_response(
        StatusCode::OK,
        &json!({
            "nixpkgs_channel": ws_cfg.nixpkgs_channel,
            "nixpkgs_rev": ws_cfg.nixpkgs_rev,
            "short_rev": ws_cfg.short_rev(),
            "flake_ref": ws_cfg.flake_ref(),
            "requests": requests,
            "grants": grants,
            "toolbox": ws_cfg.approved_toolbox,
        }),
    ))
}

#[derive(Deserialize)]
struct DecideVMDependencyBody {
    decision: String,
    scope: Option<String>,
}

async fn decide_vm_dependency_request(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let req_id = parse_uuid(&id, "id")?;
    let req: DecideVMDependencyBody = read_json(body).await?;
    let decision = req.decision.trim().to_lowercase();
    if decision != "approve" && decision != "deny" {
        return Err(ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "must be approve or deny",
            "decision",
        ));
    }

    let cur = sqlx::query(
        "SELECT * FROM vm_dependency_requests WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
    )
    .bind(req_id)
    .bind(u.workspace_id)
    .bind(u.id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("get vm dependency request", e))?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, "not found"))?;

    let cur_state: String = cur.try_get("state").unwrap_or_default();
    if cur_state != vesper_runner::vmdeps::STATE_PENDING {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "request is no longer pending",
        ));
    }

    let cur_kind: String = cur.try_get("kind").unwrap_or_default();
    if cur_kind == vesper_runner::vmdeps::KIND_SPACE_RESOURCES {
        let space_id: Option<Uuid> = cur.try_get("space_id").ok().flatten();
        let raw_overrides: Value = cur
            .try_get("resource_overrides")
            .unwrap_or_else(|_| json!({}));
        let mut tx = state
            .pool
            .begin()
            .await
            .map_err(|e| ApiError::internal("begin decide space resources", e))?;
        let (next_state, scope, progress) = if decision == "deny" {
            (
                vesper_runner::vmdeps::STATE_DENIED,
                "deny",
                json!({ "message": "Declined Space resource override proposal" }),
            )
        } else {
            let sid = space_id.ok_or_else(|| {
                ApiError::new(
                    StatusCode::CONFLICT,
                    ErrorCode::Conflict,
                    "space resource proposal has no target Space",
                )
            })?;
            let overrides =
                vesper_core::space_resources::SpaceResourceOverrides::parse_clamped(&raw_overrides);
            overrides.validate()?;
            let encoded = serde_json::to_value(&overrides)
                .map_err(|e| ApiError::internal("encode resource_overrides", e))?;
            let updated_space =
                vesper_runner::store::chat_spaces::set_chat_space_resource_overrides(
                    &mut *tx,
                    &encoded,
                    sid,
                    u.workspace_id,
                    u.id,
                )
                .await
                .map_err(|e| ApiError::internal("save space resource overrides", e))?;
            if updated_space.is_none() {
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    ErrorCode::Conflict,
                    "target Space no longer exists",
                ));
            }
            let summary = overrides.summary_parts();
            let msg = if summary.is_empty() {
                "Reset Space resource overrides to defaults".to_owned()
            } else {
                format!("Saved Space resource overrides: {}", summary.join(", "))
            };
            (
                vesper_runner::vmdeps::STATE_INSTALLED,
                vesper_runner::vmdeps::SCOPE_SPACE,
                json!({ "message": msg }),
            )
        };
        let updated = sqlx::query(
            "UPDATE vm_dependency_requests \
             SET state = $2, decision_scope = $3, progress = $4::jsonb, \
                 decided_at = now(), completed_at = now() \
             WHERE id = $1 AND state = 'pending' RETURNING *",
        )
        .bind(req_id)
        .bind(next_state)
        .bind(scope)
        .bind(&progress)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| ApiError::internal("decide space resource request", e))?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::CONFLICT,
                ErrorCode::Conflict,
                "request is no longer pending",
            )
        })?;
        tx.commit()
            .await
            .map_err(|e| ApiError::internal("commit decide space resources", e))?;
        return Ok(json_response(
            StatusCode::OK,
            &vm_dep_request_row_to_json(&updated),
        ));
    }

    let (next_state, scope) = if decision == "deny" {
        (vesper_runner::vmdeps::STATE_DENIED, "deny".to_owned())
    } else {
        let s = req
            .scope
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(vesper_runner::vmdeps::SCOPE_ONCE)
            .to_owned();
        (vesper_runner::vmdeps::STATE_APPROVED, s)
    };

    let updated = sqlx::query(
        "UPDATE vm_dependency_requests \
         SET state = $2, decision_scope = $3, decided_at = now() \
         WHERE id = $1 AND state = 'pending' RETURNING *",
    )
    .bind(req_id)
    .bind(next_state)
    .bind(&scope)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("decide vm dependency request", e))?
    .ok_or_else(|| {
        ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "request is no longer pending",
        )
    })?;

    Ok(json_response(
        StatusCode::OK,
        &vm_dep_request_row_to_json(&updated),
    ))
}

async fn build_vm_deps_workspace_config(state: &AppState, ws: Uuid) -> Result<Value, ApiError> {
    let cfg = load_workspace_vm_deps_config(state, ws).await?;
    let mut obj = serde_json::Map::new();
    obj.insert("nixpkgs_channel".into(), json!(cfg.nixpkgs_channel));
    obj.insert("nixpkgs_rev".into(), json!(cfg.nixpkgs_rev));
    obj.insert("short_rev".into(), json!(cfg.short_rev()));
    obj.insert("flake_ref".into(), json!(cfg.flake_ref()));
    obj.insert("auto_update".into(), json!(cfg.auto_update));
    obj.insert(
        "refresh_interval_days".into(),
        json!(cfg.refresh_interval_days),
    );
    obj.insert("approved_toolbox".into(), json!(cfg.approved_toolbox));
    if !cfg.previous_nixpkgs_rev.is_empty() {
        obj.insert(
            "previous_nixpkgs_rev".into(),
            json!(cfg.previous_nixpkgs_rev),
        );
    }
    if let Some(ts) = cfg.pinned_at {
        obj.insert("pin_updated_at".into(), json!(ts));
    }
    let live_cache_stats = load_live_runner_cache_stats(&state.pool).await;
    obj.insert("cache_stats".into(), live_cache_stats);
    let recent_jobs = load_recent_runner_cache_jobs(&state.pool, ws).await;
    obj.insert("recent_jobs".into(), json!(recent_jobs));
    Ok(Value::Object(obj))
}

async fn load_live_runner_cache_stats(pool: &sqlx::PgPool) -> Value {
    let row = sqlx::query_scalar::<_, Value>(
        "SELECT cache_stats FROM runners \
         WHERE heartbeat_at > now() - interval '45 seconds' \
           AND cache_stats IS NOT NULL AND cache_stats <> '{}'::jsonb \
         ORDER BY heartbeat_at DESC LIMIT 1",
    )
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    if let Some(mut val) = row {
        if let Some(map) = val.as_object_mut() {
            map.remove("storage");
            map.entry("total_bytes".to_string()).or_insert(json!(0));
            map.entry("nix_closures".to_string()).or_insert(json!(0));
            map.entry("buckets".to_string()).or_insert(json!([]));
        }
        return val;
    }
    json!({
        "total_bytes": 0,
        "nix_closures": 0,
        "buckets": [],
    })
}

async fn load_recent_runner_cache_jobs(pool: &sqlx::PgPool, ws: Uuid) -> Vec<RunnerCacheJobDto> {
    let rows = sqlx::query(
        "SELECT id, op, target, flake_ref, status, error, created_at, completed_at \
         FROM runner_cache_jobs WHERE workspace_id = $1 \
         ORDER BY created_at DESC LIMIT 20",
    )
    .bind(ws)
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    rows.into_iter()
        .map(|row| {
            let flake_ref: String = row.try_get("flake_ref").unwrap_or_default();
            RunnerCacheJobDto {
                id: row.try_get("id").unwrap_or_default(),
                op: row.try_get("op").unwrap_or_default(),
                target: row.try_get("target").unwrap_or_default(),
                flake_ref: (!flake_ref.is_empty()).then_some(flake_ref),
                status: row.try_get("status").unwrap_or_default(),
                error: row.try_get("error").unwrap_or_default(),
                created_at: row.try_get("created_at").unwrap_or_else(|_| Utc::now()),
                completed_at: row.try_get("completed_at").ok().flatten(),
            }
        })
        .collect()
}

async fn get_vm_deps_config(State(state): State<AppState>, ext: Extensions) -> Handled {
    let u = acting_user(&ext)?;
    let out = build_vm_deps_workspace_config(&state, u.workspace_id).await?;
    Ok(json_response(StatusCode::OK, &out))
}

#[derive(Deserialize)]
struct UpdateVMDepsConfigBody {
    nixpkgs_channel: Option<String>,
    nixpkgs_rev: Option<String>,
    auto_update: Option<bool>,
    refresh_interval_days: Option<i32>,
    approved_toolbox: Option<Vec<String>>,
}

async fn update_vm_deps_config(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let req: UpdateVMDepsConfigBody = read_json(body).await?;
    let mut cfg = load_workspace_vm_deps_config(&state, u.workspace_id).await?;

    if let Some(ch) = req.nixpkgs_channel {
        cfg.nixpkgs_channel = validate_nixpkgs_channel(&ch)?;
    }
    if let Some(rev) = req.nixpkgs_rev {
        let next_rev = validate_full_nixpkgs_rev(&rev)?;
        if next_rev != cfg.nixpkgs_rev {
            cfg.previous_nixpkgs_rev = cfg.nixpkgs_rev.clone();
            cfg.nixpkgs_rev = next_rev;
            cfg.pinned_at = Some(Utc::now());
        }
    }
    if let Some(auto) = req.auto_update {
        cfg.auto_update = auto;
    }
    if let Some(days) = req.refresh_interval_days {
        cfg.refresh_interval_days = validate_refresh_interval_days(days)?;
    }
    if let Some(pkgs) = req.approved_toolbox {
        cfg.approved_toolbox = normalize_nix_package_list(&pkgs, MAX_TOOLBOX_PACKAGES)?;
    }

    save_workspace_vm_deps_config(&state, u.workspace_id, &cfg).await?;
    let out = build_vm_deps_workspace_config(&state, u.workspace_id).await?;
    Ok(json_response(StatusCode::OK, &out))
}

#[derive(Deserialize)]
struct RefreshVMDepsPinBody {
    channel: Option<String>,
}

async fn refresh_vm_deps_pin(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let bytes = to_bytes(body, MAX_JSON_BODY)
        .await
        .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, ErrorCode::Invalid, "invalid body"))?;
    let req: RefreshVMDepsPinBody = if bytes.is_empty() {
        RefreshVMDepsPinBody { channel: None }
    } else {
        serde_json::from_slice(&bytes).map_err(|e| {
            ApiError::with_field(
                StatusCode::BAD_REQUEST,
                ErrorCode::Invalid,
                format!("invalid JSON: {e}"),
                "body",
            )
        })?
    };

    let mut cfg = load_workspace_vm_deps_config(&state, u.workspace_id).await?;
    let channel = match req.channel {
        Some(ch) if !ch.trim().is_empty() => validate_nixpkgs_channel(&ch)?,
        _ => cfg.nixpkgs_channel.clone(),
    };

    let resolver = HydraChannelResolver::new();
    let rev = resolver.resolve_channel(&channel).await.map_err(|e| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            ErrorCode::Internal,
            format!("resolve nixpkgs channel {channel}: {e}"),
        )
    })?;
    let next_rev = validate_full_nixpkgs_rev(&rev)?;
    if next_rev != cfg.nixpkgs_rev {
        cfg.previous_nixpkgs_rev = cfg.nixpkgs_rev.clone();
        cfg.nixpkgs_rev = next_rev;
        cfg.pinned_at = Some(Utc::now());
    }
    cfg.nixpkgs_channel = channel;

    save_workspace_vm_deps_config(&state, u.workspace_id, &cfg).await?;
    let out = build_vm_deps_workspace_config(&state, u.workspace_id).await?;
    Ok(json_response(StatusCode::OK, &out))
}

async fn rollback_vm_deps_pin(State(state): State<AppState>, ext: Extensions) -> Handled {
    let u = acting_user(&ext)?;
    let mut cfg = load_workspace_vm_deps_config(&state, u.workspace_id).await?;
    let prev = cfg.previous_nixpkgs_rev.trim().to_owned();
    if prev.is_empty() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "no previous nixpkgs revision to roll back to",
        ));
    }
    cfg.previous_nixpkgs_rev = cfg.nixpkgs_rev.clone();
    cfg.nixpkgs_rev = prev;
    cfg.auto_update = false;
    cfg.pinned_at = Some(Utc::now());

    save_workspace_vm_deps_config(&state, u.workspace_id, &cfg).await?;
    let out = build_vm_deps_workspace_config(&state, u.workspace_id).await?;
    Ok(json_response(StatusCode::OK, &out))
}

#[derive(Deserialize)]
struct AddToolboxPackageBody {
    package: String,
}

async fn add_vm_deps_toolbox_package(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let req: AddToolboxPackageBody = read_json(body).await?;
    let pkg = valid_nix_attr(&req.package)?;
    let mut cfg = load_workspace_vm_deps_config(&state, u.workspace_id).await?;
    if !cfg.approved_toolbox.contains(&pkg) {
        if cfg.approved_toolbox.len() >= MAX_TOOLBOX_PACKAGES {
            return Err(ApiError::with_field(
                StatusCode::BAD_REQUEST,
                ErrorCode::Invalid,
                format!("approved toolbox may have at most {MAX_TOOLBOX_PACKAGES} packages"),
                "package",
            ));
        }
        cfg.approved_toolbox.push(pkg);
        cfg.approved_toolbox.sort();
        save_workspace_vm_deps_config(&state, u.workspace_id, &cfg).await?;
    }
    let out = build_vm_deps_workspace_config(&state, u.workspace_id).await?;
    Ok(json_response(StatusCode::OK, &out))
}

async fn remove_vm_deps_toolbox_package(
    State(state): State<AppState>,
    ext: Extensions,
    Path(pkg): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let target = valid_nix_attr(&pkg)?;
    let mut cfg = load_workspace_vm_deps_config(&state, u.workspace_id).await?;
    let before = cfg.approved_toolbox.len();
    cfg.approved_toolbox.retain(|p| p != &target);
    if cfg.approved_toolbox.len() != before {
        save_workspace_vm_deps_config(&state, u.workspace_id, &cfg).await?;
    }
    let out = build_vm_deps_workspace_config(&state, u.workspace_id).await?;
    Ok(json_response(StatusCode::OK, &out))
}

#[derive(Deserialize, Default)]
struct PruneCacheBody {
    kind: Option<String>,
}

#[derive(Serialize)]
struct RunnerCacheJobDto {
    id: Uuid,
    op: String,
    target: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    flake_ref: Option<String>,
    status: String,
    error: String,
    created_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    completed_at: Option<DateTime<Utc>>,
}

async fn prune_vm_deps_cache(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let bytes = to_bytes(body, 64 << 10).await.map_err(|_| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "request body too large",
        )
    })?;
    let req: PruneCacheBody = if bytes.iter().all(u8::is_ascii_whitespace) {
        PruneCacheBody::default()
    } else {
        serde_json::from_slice(&bytes).map_err(|_| {
            ApiError::with_field(
                StatusCode::BAD_REQUEST,
                ErrorCode::Invalid,
                "invalid JSON",
                "body",
            )
        })?
    };

    let kind = match req.kind.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        None => "all".to_owned(),
        Some(raw) => match raw.to_ascii_lowercase().as_str() {
            "all" | "nix" | "oci" | "gomod" | "npm" | "crates" | "build" | "git" => {
                raw.to_ascii_lowercase()
            }
            _ => {
                return Err(ApiError::with_field(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    ErrorCode::Invalid,
                    "must be all, nix, oci, gomod, npm, crates, build, or git",
                    "kind",
                ));
            }
        },
    };

    let row = sqlx::query(
        "INSERT INTO runner_cache_jobs (workspace_id, op, target, flake_ref) \
         VALUES ($1, $2, $3, $4) \
         RETURNING id, op, target, flake_ref, status, error, created_at, completed_at",
    )
    .bind(u.workspace_id)
    .bind("prune_cache")
    .bind(&kind)
    .bind("")
    .fetch_one(&state.pool)
    .await
    .map_err(|e| ApiError::internal("create prune_cache job", e))?;

    let flake_ref: String = row.try_get("flake_ref").unwrap_or_default();
    let job = RunnerCacheJobDto {
        id: row.try_get("id").unwrap_or_default(),
        op: row.try_get("op").unwrap_or_default(),
        target: row.try_get("target").unwrap_or_default(),
        flake_ref: (!flake_ref.is_empty()).then_some(flake_ref),
        status: row.try_get("status").unwrap_or_default(),
        error: row.try_get("error").unwrap_or_default(),
        created_at: row.try_get("created_at").unwrap_or_else(|_| Utc::now()),
        completed_at: row.try_get("completed_at").ok().flatten(),
    };
    Ok(json_response(StatusCode::ACCEPTED, &job))
}

#[derive(Deserialize, Default)]
struct PruneStorageBody {
    target: Option<String>,
}

async fn get_runner_storage(State(state): State<AppState>, ext: Extensions) -> Handled {
    let _u = acting_user(&ext)?;
    let rows = sqlx::query(
        "SELECT id, backend, heartbeat_at, cache_stats \
         FROM runners \
         WHERE heartbeat_at > now() - interval '45 seconds' \
         ORDER BY heartbeat_at DESC",
    )
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("list runner storage", e))?;

    let mut runners_out = Vec::new();
    let mut primary_storage: Option<Value> = None;
    for row in rows {
        let id: String = row.try_get("id").unwrap_or_default();
        let backend: String = row.try_get("backend").unwrap_or_default();
        let heartbeat_at: DateTime<Utc> =
            row.try_get("heartbeat_at").unwrap_or_else(|_| Utc::now());
        let cache_stats: Value = row.try_get("cache_stats").unwrap_or_else(|_| json!({}));
        let storage = cache_stats.get("storage").cloned();
        if primary_storage.is_none()
            && let Some(st) = &storage
        {
            primary_storage = Some(st.clone());
        }
        runners_out.push(json!({
            "id": id,
            "backend": backend,
            "heartbeat_at": heartbeat_at,
            "storage": storage,
        }));
    }

    let summary = primary_storage.unwrap_or_else(|| {
        json!({
            "total_physical_bytes": 0,
            "total_apparent_bytes": 0,
            "runs_budget_bytes": 0,
            "runs_over_budget": false,
            "categories": [],
        })
    });

    let categories = summary
        .get("categories")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let blob_dir = std::env::var("BLOB_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(std::path::PathBuf::from);
    let groups =
        vesper_runner::engine::storage::summarize_storage_groups(&categories, blob_dir.as_deref());

    Ok(json_response(
        StatusCode::OK,
        &json!({
            "total_physical_bytes": summary.get("total_physical_bytes").cloned().unwrap_or(json!(0)),
            "total_apparent_bytes": summary.get("total_apparent_bytes").cloned().unwrap_or(json!(0)),
            "runs_budget_bytes": summary.get("runs_budget_bytes").cloned().unwrap_or(json!(0)),
            "runs_over_budget": summary.get("runs_over_budget").cloned().unwrap_or(json!(false)),
            "groups": groups,
            "categories": categories,
            "runners": runners_out,
        }),
    ))
}

async fn prune_runner_storage(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let bytes = to_bytes(body, 64 << 10).await.map_err(|_| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "request body too large",
        )
    })?;
    let req: PruneStorageBody = if bytes.iter().all(u8::is_ascii_whitespace) {
        PruneStorageBody::default()
    } else {
        serde_json::from_slice(&bytes).map_err(|_| {
            ApiError::with_field(
                StatusCode::BAD_REQUEST,
                ErrorCode::Invalid,
                "invalid JSON",
                "body",
            )
        })?
    };

    let target = match req
        .target
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        None => "idle_vm_disks".to_owned(),
        Some(raw) => match raw.to_ascii_lowercase().as_str() {
            "idle_vm_disks" | "legacy_macos" | "mac_sandbox" | "orphans" | "cache_crates"
            | "cache_build" | "cache_git" | "cache_nix" | "cache_all" | "all" => {
                raw.to_ascii_lowercase()
            }
            _ => {
                return Err(ApiError::with_field(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    ErrorCode::Invalid,
                    "must be idle_vm_disks, legacy_macos, mac_sandbox, orphans, cache_crates, cache_build, cache_git, cache_nix, cache_all, or all",
                    "target",
                ));
            }
        },
    };

    let row = sqlx::query(
        "INSERT INTO runner_cache_jobs (workspace_id, op, target, flake_ref) \
         VALUES ($1, $2, $3, $4) \
         RETURNING id, op, target, flake_ref, status, error, created_at, completed_at",
    )
    .bind(u.workspace_id)
    .bind("prune_storage")
    .bind(&target)
    .bind("")
    .fetch_one(&state.pool)
    .await
    .map_err(|e| ApiError::internal("create prune_storage job", e))?;

    let flake_ref: String = row.try_get("flake_ref").unwrap_or_default();
    let job = RunnerCacheJobDto {
        id: row.try_get("id").unwrap_or_default(),
        op: row.try_get("op").unwrap_or_default(),
        target: row.try_get("target").unwrap_or_default(),
        flake_ref: (!flake_ref.is_empty()).then_some(flake_ref),
        status: row.try_get("status").unwrap_or_default(),
        error: row.try_get("error").unwrap_or_default(),
        created_at: row.try_get("created_at").unwrap_or_else(|_| Utc::now()),
        completed_at: row.try_get("completed_at").ok().flatten(),
    };
    Ok(json_response(StatusCode::ACCEPTED, &job))
}

// ---------------------------------------------------------------------------
// 7. CodeGraph Explorer
// ---------------------------------------------------------------------------

fn parse_bool_query(raw: Option<&str>) -> bool {
    matches!(raw.map(str::trim), Some("true" | "1"))
}

fn parse_usize_query(raw: Option<&str>) -> usize {
    raw.and_then(|s| s.trim().parse::<usize>().ok())
        .unwrap_or(0)
}

async fn codegraph_list_repos(State(state): State<AppState>, ext: Extensions) -> Handled {
    let u = acting_user(&ext)?;
    let repos = state
        .codegraph_explorer()
        .list_repos(u.workspace_id, u.id)
        .await
        .map_err(ApiError::from)?;
    Ok(no_store_json(StatusCode::OK, &json!({ "repos": repos })))
}

async fn codegraph_add_repo(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let u = acting_user(&ext)?;
    let req: vesper_runner::codegraph::AddRepoInput = read_json(body).await?;
    let repo = state
        .codegraph_explorer()
        .add_repo(u.workspace_id, u.id, req)
        .await
        .map_err(ApiError::from)?;
    Ok(no_store_json(StatusCode::CREATED, &repo))
}

async fn codegraph_delete_repo(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let repo_id = parse_uuid(&id, "id")?;
    state
        .codegraph_explorer()
        .delete_repo(u.workspace_id, u.id, repo_id)
        .await
        .map_err(ApiError::from)?;
    let mut resp = StatusCode::NO_CONTENT.into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(resp)
}

#[derive(Deserialize, Default)]
struct CodeGraphPackagesQuery {
    repo: Option<String>,
    prefix: Option<String>,
}

async fn codegraph_packages(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<CodeGraphPackagesQuery>,
) -> Handled {
    let u = acting_user(&ext)?;
    let repo_key = q.repo.as_deref().map(str::trim).unwrap_or("");
    let prefix = q.prefix.as_deref().map(str::trim).unwrap_or("");
    let (repo, graph) = state
        .codegraph_explorer()
        .packages(u.workspace_id, u.id, repo_key, prefix)
        .await
        .map_err(ApiError::from)?;
    Ok(no_store_json(
        StatusCode::OK,
        &json!({ "repo": repo, "graph": graph }),
    ))
}

async fn codegraph_blast_radius(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let req: vesper_runner::codegraph::ExplorerBlastRadiusRequest = read_json(body).await?;
    let (repo, res) = state
        .codegraph_explorer()
        .blast_radius(u.workspace_id, u.id, req)
        .await
        .map_err(ApiError::from)?;
    Ok(no_store_json(
        StatusCode::OK,
        &json!({ "repo": repo, "blast_radius": res }),
    ))
}

#[derive(Deserialize, Default)]
struct CodeGraphDeadSymbolsQuery {
    repo: Option<String>,
    prefix: Option<String>,
    language: Option<String>,
    include_tests: Option<String>,
    limit: Option<String>,
}

async fn codegraph_dead_symbols(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<CodeGraphDeadSymbolsQuery>,
) -> Handled {
    let u = acting_user(&ext)?;
    let repo_key = q.repo.as_deref().unwrap_or("");
    let req = vesper_runner::codegraph::DeadSymbolsRequest {
        path_prefix: q.prefix.unwrap_or_default(),
        language: q.language.unwrap_or_default(),
        include_tests: parse_bool_query(q.include_tests.as_deref()),
        limit: parse_usize_query(q.limit.as_deref()),
    };
    let (repo, dead) = state
        .codegraph_explorer()
        .dead_symbols(u.workspace_id, u.id, repo_key, req)
        .await
        .map_err(ApiError::from)?;
    Ok(no_store_json(
        StatusCode::OK,
        &json!({ "repo": repo, "dead": dead }),
    ))
}

#[derive(Deserialize, Default)]
struct CodeGraphSymbolsQuery {
    repo: Option<String>,
    query: Option<String>,
    kind: Option<String>,
    prefix: Option<String>,
    exported_only: Option<String>,
    limit: Option<String>,
}

async fn codegraph_symbols(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<CodeGraphSymbolsQuery>,
) -> Handled {
    let u = acting_user(&ext)?;
    let repo_key = q.repo.as_deref().unwrap_or("");
    let req = vesper_runner::engine::codegraph_worker::SymbolsQuery {
        query: q.query.unwrap_or_default(),
        kind: q.kind.unwrap_or_default(),
        path_prefix: q.prefix.unwrap_or_default(),
        exported_only: parse_bool_query(q.exported_only.as_deref()),
        limit: parse_usize_query(q.limit.as_deref()),
    };
    let (repo, symbols) = state
        .codegraph_explorer()
        .symbols(u.workspace_id, u.id, repo_key, req)
        .await
        .map_err(ApiError::from)?;
    Ok(no_store_json(
        StatusCode::OK,
        &json!({ "repo": repo, "symbols": symbols }),
    ))
}

#[derive(Deserialize, Default)]
struct CodeGraphDefinitionQuery {
    repo: Option<String>,
    symbol: Option<String>,
    container: Option<String>,
    path: Option<String>,
}

async fn codegraph_definition(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<CodeGraphDefinitionQuery>,
) -> Handled {
    let u = acting_user(&ext)?;
    let repo_key = q.repo.as_deref().unwrap_or("");
    let symbol = q.symbol.as_deref().unwrap_or("");
    let container = q.container.as_deref().unwrap_or("");
    let path_hint = q.path.as_deref().unwrap_or("");
    let (repo, tree) = state
        .codegraph_explorer()
        .definition(u.workspace_id, u.id, repo_key, symbol, container, path_hint)
        .await
        .map_err(ApiError::from)?;
    Ok(no_store_json(
        StatusCode::OK,
        &json!({ "repo": repo, "tree": tree }),
    ))
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_report_must_be_finished_and_current_even_with_override() {
        let head = Some("reviewed");
        let mut report =
            serde_json::json!({"status":"running","gates_skipped":true,"head_sha":"reviewed"});
        assert!(!push_report_ready(&report, head));
        for status in ["passed", "skipped", "failed"] {
            report["status"] = Value::from(status);
            assert!(push_report_ready(&report, head));
            assert!(!push_report_ready(&report, Some("moved")));
        }
    }

    #[test]
    fn runner_threshold_distinguishes_untouched_inherited_and_disabled() {
        let threshold = |body| {
            serde_json::from_value::<UpdateRunnerSettingsBody>(body)
                .unwrap()
                .default_auto_rollover_tokens
        };
        assert_eq!(threshold(json!({"subagent_tier_routing": false})), None);
        assert_eq!(
            threshold(json!({"default_auto_rollover_tokens": null})),
            Some(None)
        );
        assert_eq!(
            threshold(json!({"default_auto_rollover_tokens": 0})),
            Some(Some(0))
        );
        assert_eq!(
            threshold(json!({"default_auto_rollover_tokens": 50000})),
            Some(Some(50000))
        );
    }

    #[test]
    fn openapi_routes_non_empty_and_unique() {
        assert_eq!(OPENAPI_ROUTES.len(), 35);
        let mut seen = std::collections::HashSet::new();
        for &(method, path) in OPENAPI_ROUTES {
            assert!(path.starts_with('/'), "path must start with /: {path}");
            assert!(
                seen.insert((method, path)),
                "duplicate route: {method} {path}"
            );
        }
    }

    #[test]
    fn router_builds_without_panicking() {
        let _ = router();
    }

    #[test]
    fn pr_gates_catalog_has_all_gates() {
        let cat = pr_gates_catalog_json();
        let gates = cat["gates"].as_array().expect("gates array");
        assert_eq!(gates.len(), vesper_runner::prgates::GATES.len());
        assert_eq!(gates[0]["id"], vesper_runner::prgates::GATE_PR_CONTRACT);
    }

    #[test]
    fn parse_uuid_rejects_invalid() {
        let err = parse_uuid("not-a-uuid", "id").unwrap_err();
        assert_eq!(err.status, StatusCode::BAD_REQUEST);
        assert_eq!(err.body.field.as_deref(), Some("id"));
    }

    fn sample_runner_node(
        id: &str,
        workspace_id: Uuid,
        backends: Vec<&str>,
        slot_limit: i32,
        last_heartbeat_at: Option<DateTime<Utc>>,
    ) -> vesper_db::models::RunnerNode {
        vesper_db::models::RunnerNode {
            labels: vec![],
            id: id.into(),
            workspace_id,
            name: id.into(),
            hostname: id.into(),
            os: "macos".into(),
            arch: "aarch64".into(),
            backends: backends.into_iter().map(str::to_owned).collect(),
            capabilities: Vec::new(),
            slot_limit,
            active_slots: 0,
            power_state: "ac".into(),
            ac_only: false,
            state: "active".into(),
            tailscale_addrs: Vec::new(),
            disk_stats: json!({}),
            sandbox_kind: "unknown".into(),
            resource_stats: serde_json::json!({}),
            version: "0.9.4".into(),
            token_hash: vec![0; 32],
            enrolled_at: Utc::now(),
            last_heartbeat_at,
            revoked_at: None,
        }
    }

    #[test]
    fn primary_node_backend_picks_isolation_driver_over_harnesses() {
        assert_eq!(
            primary_node_backend(
                &[
                    "claude-code".into(),
                    "codex".into(),
                    "antigravity".into(),
                    "local".into(),
                    "microvm".into(),
                ],
                &[]
            ),
            "microvm"
        );
        assert_eq!(
            primary_node_backend(
                &[
                    "claude-code".into(),
                    "codex".into(),
                    "antigravity".into(),
                    "local".into(),
                    "host".into(),
                ],
                &[]
            ),
            "host"
        );
        assert_eq!(
            primary_node_backend(
                &["claude-code".into(), "local".into()],
                &["desktop:port=9100".into(), "BACKEND:bwrap".into()],
            ),
            "bwrap"
        );
        assert_eq!(primary_node_backend(&[], &[]), "node");
    }

    #[test]
    fn runner_node_entry_maps_online_offline_and_omits_slot_limit() {
        let ws = Uuid::now_v7();
        let older = DateTime::parse_from_rfc3339("2026-12-19T07:41:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let newer = DateTime::parse_from_rfc3339("2026-12-19T07:42:12Z")
            .unwrap()
            .with_timezone(&Utc);

        let row = sample_runner_node(
            "mac-liam-s-macbook-pro-microvm",
            ws,
            vec!["claude-code", "codex", "antigravity", "local", "microvm"],
            4,
            Some(older),
        );
        let snap = ConnectedNodeSnapshot {
            node_id: row.id.clone(),
            workspace_id: ws,
            name: row.name.clone(),
            hostname: row.hostname.clone(),
            os: row.os.clone(),
            arch: row.arch.clone(),
            backends: row.backends.clone(),
            capabilities: Vec::new(),
            slot_limit: 4,
            active_slots: 1,
            leased_turns: 2,
            power_state: vesper_node_proto::NodePowerState::Ac,
            ac_only: false,
            admin_state: vesper_node_proto::NodeAdminState::Active,
            tailscale_addrs: Vec::new(),
            disk_stats: vesper_node_proto::NodeDiskStats::default(),
            sandbox_kind: Default::default(),
            resources: Default::default(),
            version: "0.9.5".into(),
            last_heartbeat_at: newer,
            pinned_chat_id: None,
        };

        let online = runner_node_entry(&row, Some(&snap));
        assert!(online.online);
        assert_eq!(online.slots, 4);
        assert_eq!(online.busy, 2);
        assert_eq!(online.json["online"], true);
        assert_eq!(online.json["backend"], "microvm");
        assert_eq!(online.json["max_concurrent"], 4);
        assert_eq!(online.json["running"], 2);
        assert_eq!(online.json["version"], "0.9.5");
        assert_eq!(online.json["heartbeat_at"], json!(newer));
        assert!(online.json.get("slot_limit").is_none());

        let offline_row = sample_runner_node("offline-node", ws, vec!["host"], 3, None);
        let offline = runner_node_entry(&offline_row, None);
        assert!(!offline.online);
        assert_eq!(offline.slots, 0);
        assert_eq!(offline.busy, 0);
        assert_eq!(offline.json["online"], false);
        assert_eq!(offline.json["running"], 0);
        assert_eq!(offline.json["max_concurrent"], 3);
        assert!(offline.json.get("heartbeat_at").is_none());
        assert!(offline.json.get("slot_limit").is_none());
    }

    async fn enroll_test_node(
        pool: &sqlx::PgPool,
        ws: Uuid,
        node_id: &str,
        backends: &[&str],
        slot_limit: i32,
        version: &str,
    ) {
        let minted = vesper_db::runner_nodes::mint_enrollment_token(
            pool,
            &vesper_db::runner_nodes::MintEnrollmentTokenParams {
                workspace_id: ws,
                created_by_user_id: None,
                label: node_id.into(),
                ttl: None,
            },
        )
        .await
        .unwrap();
        vesper_db::runner_nodes::redeem_enrollment_token(
            pool,
            &minted.plaintext_token,
            &vesper_db::runner_nodes::RedeemEnrollmentParams {
                node_id: node_id.into(),
                name: node_id.into(),
                hostname: node_id.into(),
                os: "linux".into(),
                arch: "x86_64".into(),
                backends: backends.iter().map(|s| (*s).to_owned()).collect(),
                capabilities: Vec::new(),
                slot_limit,
                power_state: "ac".into(),
                ac_only: false,
                tailscale_addrs: Vec::new(),
                disk_stats: json!({}),
                sandbox_kind: "unknown".into(),
                resource_stats: serde_json::json!({}),
                version: version.into(),
            },
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn runner_status_includes_node_link_nodes_and_slot_limit_rejects_node_only() {
        let db = match vesper_db::testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("{e}"),
        };
        vesper_db::seed::run(
            &db.pool,
            &vesper_db::seed::Options {
                user_name: "Liam".into(),
                ..Default::default()
            },
            vesper_core::auth::hash_password,
        )
        .await
        .unwrap();
        let ws: Uuid = sqlx::query_scalar("SELECT id FROM workspaces LIMIT 1")
            .fetch_one(&db.pool)
            .await
            .unwrap();
        let other_ws: Uuid = sqlx::query_scalar(
            "INSERT INTO workspaces (name, slug) VALUES ('Other', 'other-runner-test') RETURNING id",
        )
        .fetch_one(&db.pool)
        .await
        .unwrap();

        let dir = tempfile::tempdir().unwrap();
        let blobs = std::sync::Arc::new(vesper_core::blob::Store::with_dir(dir.path(), Vec::new()));
        let state = AppState::new(
            db.pool.clone(),
            vesper_realtime::hub::Hub::new(),
            blobs,
            "test",
        );

        // Enroll 3 nodes in this workspace (1 disconnected, 2 connected) plus 1 in another workspace.
        let all_harnesses_vm = ["claude-code", "codex", "antigravity", "local", "microvm"];
        let all_harnesses_host = ["claude-code", "codex", "antigravity", "local", "host"];
        enroll_test_node(&db.pool, ws, "offline-mac", &all_harnesses_host, 4, "0.9.4").await;
        enroll_test_node(
            &db.pool,
            ws,
            "mac-liam-s-macbook-pro-microvm",
            &all_harnesses_vm,
            4,
            "0.9.4",
        )
        .await;
        enroll_test_node(
            &db.pool,
            ws,
            "vesper-runner-0",
            &all_harnesses_host,
            2,
            "0.9.4",
        )
        .await;
        enroll_test_node(
            &db.pool,
            other_ws,
            "foreign-node",
            &all_harnesses_host,
            8,
            "0.9.4",
        )
        .await;

        // With zero connected nodes (and legacy `runners` empty), overall status stays offline.
        let disconnected = build_runner_status(&state, ws).await.unwrap();
        assert_eq!(disconnected["online"], false);
        assert_eq!(disconnected["slots"], 0);
        assert_eq!(disconnected["busy"], 0);
        assert_eq!(disconnected["runners"].as_array().unwrap().len(), 3);
        assert!(
            disconnected["runners"]
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r["online"] == false)
        );

        // Connect two nodes via NodeLeaseCoordinator (one carrying 1 active slot).
        let register = |ws_id: Uuid, node_id: &str, backends: &[&str], slots: u32, active: u32| {
            let hello = vesper_node_proto::ClientFrame::NodeHello {
                protocol_version: vesper_node_proto::RUNNER_NODE_PROTOCOL_VERSION,
                node_id: node_id.into(),
                name: node_id.into(),
                hostname: node_id.into(),
                os: "linux".into(),
                arch: "x86_64".into(),
                backends: backends.iter().map(|s| (*s).to_owned()).collect(),
                capabilities: Vec::new(),
                slot_limit: slots,
                active_slots: active,
                power_state: vesper_node_proto::NodePowerState::Ac,
                ac_only: false,
                tailscale_addrs: Vec::new(),
                disk_stats: vesper_node_proto::NodeDiskStats::default(),
                sandbox_kind: Default::default(),
                resources: Default::default(),
                version: "0.9.5".into(),
                pinned_chat_id: None,
                running_leases: Vec::new(),
                fresh_boot: false,
            };
            let reg = vesper_realtime::node_lease::NodeRegistration::from_hello(
                ws_id,
                vesper_node_proto::NodeAdminState::Active,
                false,
                &hello,
            )
            .unwrap();
            state.node_leases.register_node(reg).unwrap()
        };
        let _h1 = register(
            ws,
            "mac-liam-s-macbook-pro-microvm",
            &all_harnesses_vm,
            4,
            1,
        );
        let _h2 = register(ws, "vesper-runner-0", &all_harnesses_host, 2, 0);
        let _h_other = register(other_ws, "foreign-node", &all_harnesses_host, 8, 3);

        let status = build_runner_status(&state, ws).await.unwrap();
        assert_eq!(status["online"], true);
        assert_eq!(status["slots"], 6);
        assert_eq!(status["busy"], 1);
        let rows = status["runners"].as_array().unwrap();
        assert_eq!(rows.len(), 3);
        // Online nodes sort before offline nodes so runners[0] is online.
        assert_eq!(rows[0]["id"], "mac-liam-s-macbook-pro-microvm");
        assert_eq!(rows[0]["online"], true);
        assert_eq!(rows[0]["connected"], true);
        assert_eq!(rows[0]["state"], "active");
        assert_eq!(rows[0]["backend"], "microvm");
        assert_eq!(rows[0]["running"], 1);
        assert_eq!(rows[0]["max_concurrent"], 4);
        assert!(rows[0].get("slot_limit").is_none());
        assert_eq!(rows[1]["id"], "vesper-runner-0");
        assert_eq!(rows[1]["online"], true);
        assert_eq!(rows[1]["connected"], true);
        assert_eq!(rows[1]["state"], "active");
        assert_eq!(rows[1]["backend"], "host");
        assert_eq!(rows[1]["max_concurrent"], 2);
        assert_eq!(rows[2]["id"], "offline-mac");
        assert_eq!(rows[2]["online"], false);
        assert_eq!(rows[2]["connected"], false);
        assert_eq!(rows[2]["state"], "active");
        assert_eq!(rows[2]["running"], 0);

        // A connected draining node is excluded from available capacity and marked
        // online: false, connected: true, state: "draining".
        vesper_db::runner_nodes::set_node_admin_state(&db.pool, ws, "vesper-runner-0", "draining")
            .await
            .unwrap();
        let draining_status = build_runner_status(&state, ws).await.unwrap();
        assert_eq!(draining_status["online"], true);
        assert_eq!(draining_status["slots"], 4);
        let draining_row = draining_status["runners"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == "vesper-runner-0")
            .unwrap();
        assert_eq!(draining_row["online"], false);
        assert_eq!(draining_row["connected"], true);
        assert_eq!(draining_row["state"], "draining");
        vesper_db::runner_nodes::set_node_admin_state(&db.pool, ws, "vesper-runner-0", "active")
            .await
            .unwrap();

        // Non-null slot-limit on a Node Link-only workspace fails loudly with 409 Conflict;
        // null stays an idempotent 200 OK.
        let user = vesper_db::identity::get_local_user(&db.pool)
            .await
            .unwrap()
            .unwrap();
        let mut ext = Extensions::new();
        ext.insert(user.clone());
        let err = set_runner_slot_limit(State(state.clone()), ext, Body::from(r#"{"limit":2}"#))
            .await
            .unwrap_err();
        assert_eq!(err.status, StatusCode::CONFLICT);

        let mut ext = Extensions::new();
        ext.insert(user);
        let resp =
            set_runner_slot_limit(State(state.clone()), ext, Body::from(r#"{"limit":null}"#))
                .await
                .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        // A legacy `runners` row sharing an id dedupes cleanly against `runner_nodes`.
        sqlx::query(
            "INSERT INTO runners (id, backend, max_concurrent, running, version, host_workspaces_dir, cache_stats, heartbeat_at) \
             VALUES ('vesper-runner-0', 'microvm', 3, 1, 'legacy', '', '{}'::jsonb, now())",
        )
        .execute(&db.pool)
        .await
        .unwrap();
        let deduped = build_runner_status(&state, ws).await.unwrap();
        let deduped_rows = deduped["runners"].as_array().unwrap();
        assert_eq!(deduped_rows.len(), 3);
        assert_eq!(
            deduped_rows
                .iter()
                .filter(|r| r["id"] == "vesper-runner-0")
                .count(),
            1
        );
        assert_eq!(deduped["slots"], 7);
        assert_eq!(deduped["busy"], 2);
    }
}
