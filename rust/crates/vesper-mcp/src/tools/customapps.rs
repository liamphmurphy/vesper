//! Phase 3b Custom Apps, DB Studio, and HTTP Client MCP tools —
//! `agentapi/{custom_apps,codegraph_db_studio,http_client}.go`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use chrono::{DateTime, Utc};
use reqwest::Method;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use url::Url;
use uuid::Uuid;
use vesper_comms::connectors::{POLICY_ASK, Tool as ConnectorTool};
use vesper_core::error::AppError;
use vesper_core::httpclient::{SafeClientOptions, SafeHttpError, safe_client};
use vesper_customapps::customapps::{
    AppSummary, CreateInput, FileEdit, Manifest, Mounts, Service as CustomAppsService,
    SqlStatement, TOOL_SCOPE_APP_ONLY, UpdateInput, builtin_packages, valid_slug,
};
use vesper_customapps::dbstudio::{
    BUILTIN_VESPER_LOCAL_ID, ForeignKeyEdge, QueryRequest, Service as DbStudioService, TableSchema,
};
use vesper_runner::agents::tokens::Caller;
use vesper_runner::personas::store as persona_store;
use vesper_runner::runs::is_chat_purpose;
use vesper_runner::store::chat::chat_session_for_run;
use vesper_runner::store::chat_spaces::{get_chat_space, get_chat_space_by_id};
use vesper_runner::store::runs::get_run;

use crate::error::McpError;
use crate::tools::{ChatScope, chat_scope_for, require_chat};
use crate::{Deps, ToolContext, ToolDef, ToolRegistry};

// ---------------------------------------------------------------------------
// Registration
// ---------------------------------------------------------------------------

/// Registers all Custom Apps, DB Studio, and HTTP Client MCP tools.
pub fn register(reg: &mut ToolRegistry) {
    // ---- Custom Apps (`agentapi/custom_apps.go`) ----
    reg.register(ToolDef::new(
        "list_custom_apps",
        "List the person's user-built Custom Apps (/apps/<slug>): slug, name, description, version, dependencies, nix_packages, capabilities, tool_scope, and URL.",
        json!({
            "type": "object",
            "properties": {},
            "additionalProperties": false
        }),
        true,
        list_custom_apps,
    ));

    reg.register(ToolDef::new(
        "get_custom_app",
        "Read one Custom App's manifest, builtin_packages (pre-bundled React 19 fast-tier versions), capabilities, configured_mounts (names only), nix_profile, vm_status, source files, file sizes, version history (newest 10 versions), and SQLite table schema. Pass files to read only some files, or omit_files for sizes only.",
        json!({
            "type": "object",
            "properties": {
                "slug": {
                    "type": "string",
                    "description": "Custom app URL slug, e.g. finance"
                },
                "files": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Only return these source files, e.g. [\"app.tsx\"]; omit for all"
                },
                "omit_files": {
                    "type": "boolean",
                    "description": "Return no file contents, only file_sizes (useful before reading or editing a large app)"
                }
            },
            "required": ["slug"]
        }),
        true,
        get_custom_app,
    ));

    reg.register(ToolDef::new(
        "create_custom_app",
        "Create a persistent user-built Custom App at /apps/<slug> with its own SQLite database (up to 100 MB), real React 19 + built-in fast-tier libraries (recharts, @tanstack/react-table, lucide-react, clsx) + optional manifest.dependencies + @vesper/bridge UI (sql, sqlBatch, api, mcp, server, openUrl, playVideo, loadImage, useImageUrl), optional server.ts MCP backend (@vesper/server: defineServer, sql + sql.batch, fetch, secretFetch, api, media, nix), and optional manifest.nix_packages + polyglot source files.",
        json!({
            "type": "object",
            "properties": {
                "slug": {
                    "type": "string",
                    "description": "URL slug (lowercase letters, digits, hyphens, 1-48 chars, e.g. finance). Reserved: docs, slides, designs, new."
                },
                "name": {
                    "type": "string",
                    "description": "Display name, 1-80 characters"
                },
                "description": {
                    "type": "string",
                    "description": "Short summary shown in Apps menu and launcher"
                },
                "icon": {
                    "type": "string",
                    "description": "Vesper icon name (e.g. dashboard, chart, check, tickets, clock)"
                },
                "template": {
                    "type": "string",
                    "description": "Starter template when files are omitted: blank, tracker, or ledger"
                },
                "manifest": {
                    "type": "object",
                    "description": "App manifest (entry, mcp_entry e.g. server.ts, headless true|false, tool_scope chats|app_only, instructions, nav, dependencies, nix_packages, requested_capabilities, requested_mounts)"
                },
                "headless": {
                    "type": "boolean",
                    "description": "When true, creates a headless MCP service (no UI required) and registers it directly in Connectors & Plugins"
                },
                "files": {
                    "type": "object",
                    "additionalProperties": { "type": "string" },
                    "description": "Up to 100 source files keyed by relative path (e.g. app.tsx, server.ts, styles.css, schema.sql, workers/sync.py). UI compiles with real React 19, built-in fast-tier packages (recharts, @tanstack/react-table, lucide-react, clsx), optional manifest.dependencies, and @vesper/bridge (sql, sqlBatch, api, mcp, server, ...). Optional server.ts compiles with @vesper/server (defineServer, sql + sql.batch, secretFetch, fetch, api, media, nix) and runs as a sandboxed MCP server; non-JS files are staged read-only at .app/ inside Nix jobs."
                },
                "note": {
                    "type": "string",
                    "description": "Short version note"
                }
            },
            "required": ["slug", "name"]
        }),
        false,
        create_custom_app,
    ));

    reg.register(ToolDef::new(
        "update_custom_app",
        "Update a Custom App's source files (up to 100 files / 10 MB total), manifest (including dependencies and nix_packages), metadata, or restore an earlier version. For small changes pass edits (exact find/replace on existing files) instead of resending whole files. Recompiles TSX with real React 19 + fast-tier/npm dependencies + @vesper/bridge, optional server.ts with @vesper/server, and applies new schema.sql definitions. Only the newest 10 versions are kept.",
        json!({
            "type": "object",
            "properties": {
                "slug": {
                    "type": "string",
                    "description": "Custom app slug to update"
                },
                "name": { "type": "string" },
                "description": { "type": "string" },
                "icon": { "type": "string" },
                "manifest": {
                    "type": "object",
                    "description": "Updated manifest (entry, mcp_entry, headless, tool_scope, instructions, nav, dependencies, nix_packages, requested_capabilities, requested_mounts)"
                },
                "headless": {
                    "type": "boolean",
                    "description": "When true, marks the app as a headless MCP service and syncs it into Connectors & Plugins"
                },
                "files": {
                    "type": "object",
                    "additionalProperties": { "type": "string" },
                    "description": "Files to add or overwrite (merged with existing unless replace_files is true; up to 100 files total, including .tsx/.ts/.css/.sql and polyglot backend files like .py/.go/.rs/.sh)"
                },
                "replace_files": {
                    "type": "boolean",
                    "description": "Replace all source files with the passed files map"
                },
                "remove_files": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Relative file paths to delete"
                },
                "edits": {
                    "type": "array",
                    "description": "Find/replace edits to existing files, applied in order after files and remove_files. Prefer these over resending whole files for small changes.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "path": { "type": "string" },
                            "find": { "type": "string" },
                            "replace": { "type": "string" },
                            "replace_all": { "type": "boolean" }
                        },
                        "required": ["path", "find", "replace"]
                    }
                },
                "note": {
                    "type": "string",
                    "description": "Short version note"
                },
                "restore_seq": {
                    "type": "integer",
                    "description": "Restore files and manifest from this earlier version number as a new version"
                }
            },
            "required": ["slug"]
        }),
        false,
        update_custom_app,
    ));

    reg.register(ToolDef::new(
        "delete_custom_app",
        "Delete a Custom App and its embedded SQLite database permanently. Only when the person asks.",
        json!({
            "type": "object",
            "properties": {
                "slug": {
                    "type": "string",
                    "description": "Custom app slug to delete permanently"
                }
            },
            "required": ["slug"]
        }),
        false,
        delete_custom_app,
    ));

    reg.register(ToolDef::new(
        "custom_app_sql",
        "Run a parameterized SQLite query or an atomic multi-statement batch (statements: 1-100 queries in one transaction) against a Custom App's private database. Respects the app's tool_scope (chats vs app_only).",
        json!({
            "type": "object",
            "properties": {
                "slug": {
                    "type": "string",
                    "description": "Custom app slug"
                },
                "query": {
                    "type": "string",
                    "description": "Single parameterized SQLite query (SELECT/INSERT/UPDATE/DELETE/CREATE/ALTER). Use ? placeholders for params. Omit when using statements."
                },
                "params": {
                    "type": "array",
                    "description": "Positional ? parameters matching query"
                },
                "statements": {
                    "type": "array",
                    "description": "1-100 parameterized SQLite statements executed atomically in a single transaction (all succeed or all roll back). Omit query/params when using statements.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "query": { "type": "string" },
                            "params": { "type": "array" }
                        },
                        "required": ["query"]
                    }
                }
            },
            "required": ["slug"]
        }),
        false,
        custom_app_sql,
    ));

    reg.register(ToolDef::new(
        "sync_custom_app_nix_profile",
        "Pre-materialize a Custom App's approved manifest.nix_packages into its persistent microVM profile so subsequent Nix jobs launch fast without per-run nix resolution. Only installs packages already approved in Permissions.",
        json!({
            "type": "object",
            "properties": {
                "slug": {
                    "type": "string",
                    "description": "Custom app slug whose approved manifest.nix_packages should be pre-materialized into its persistent microVM profile"
                }
            },
            "required": ["slug"]
        }),
        false,
        sync_custom_app_nix_profile,
    ));

    // ---- DB Studio (`agentapi/codegraph_db_studio.go`) ----
    reg.register(ToolDef::new(
        "db_inspect_schema",
        "Inspect live Postgres or Custom App SQLite database connections, table schemas, columns, indexes, foreign-key ERD relationships, and compact DDL.",
        json!({
            "type": "object",
            "properties": {
                "connection_id": {
                    "type": "string",
                    "description": "DB Studio connection ID (e.g. vesper:local, custom-app:<slug>, or saved UUID); omit to list available connections"
                },
                "table_filter": {
                    "type": "string",
                    "description": "Optional case-insensitive substring filter on table names"
                }
            }
        }),
        true,
        db_inspect_schema,
    ));

    reg.register(ToolDef::new(
        "db_run_readonly_query",
        "Run a strictly read-only SQL query (and optional EXPLAIN ANALYZE / EXPLAIN QUERY PLAN tree) against Vesper's local Postgres, any Custom App SQLite DB, or a saved DB Studio connection.",
        json!({
            "type": "object",
            "properties": {
                "connection_id": {
                    "type": "string",
                    "description": "DB Studio connection ID (defaults to vesper:local; supports custom-app:<slug> and saved connections)"
                },
                "sql": {
                    "type": "string",
                    "description": "Read-only SQL SELECT/WITH/EXPLAIN query to execute"
                },
                "max_rows": {
                    "type": "integer",
                    "description": "Maximum rows to return (default 200, max 500)"
                },
                "explain": {
                    "type": "boolean",
                    "description": "When true, also returns a parsed EXPLAIN ANALYZE / EXPLAIN QUERY PLAN tree and optimization hints"
                }
            },
            "required": ["sql"]
        }),
        true,
        db_run_readonly_query,
    ));

    // ---- HTTP Client (`agentapi/http_client.go`) ----
    reg.register(ToolDef::new(
        "http_list_workspaces",
        "List HTTP Client workspaces (collections for apps/services, active environment, and default auth/headers).",
        json!({
            "type": "object",
            "properties": {},
            "additionalProperties": false
        }),
        true,
        http_list_workspaces,
    ));

    reg.register(ToolDef::new(
        "http_get_workspace",
        "Read an HTTP Client workspace's environments, folders, and saved requests.",
        json!({
            "type": "object",
            "properties": {
                "workspace_id": {
                    "type": "string",
                    "description": "HTTP workspace UUID from http_list_workspaces"
                }
            },
            "required": ["workspace_id"]
        }),
        true,
        http_get_workspace,
    ));

    reg.register(ToolDef::new(
        "http_save_request",
        "Create or update a saved HTTP request in an HTTP Client workspace.",
        json!({
            "type": "object",
            "properties": {
                "request_id": {
                    "type": "string",
                    "description": "Existing request UUID to update; omit to create a new request"
                },
                "workspace_id": {
                    "type": "string",
                    "description": "HTTP workspace UUID"
                },
                "folder_id": {
                    "type": "string",
                    "description": "Optional folder UUID"
                },
                "name": {
                    "type": "string",
                    "description": "Display name for the request"
                },
                "method": {
                    "type": "string",
                    "description": "HTTP method (GET, POST, PUT, PATCH, DELETE, HEAD, OPTIONS)"
                },
                "url": {
                    "type": "string",
                    "description": "Request URL, supporting {{variable}} placeholders"
                },
                "params": {
                    "type": "array",
                    "description": "Optional query parameters",
                    "items": {
                        "type": "object",
                        "properties": {
                            "key": { "type": "string" },
                            "value": { "type": "string" },
                            "enabled": { "type": "boolean" }
                        },
                        "required": ["key", "value"]
                    }
                },
                "headers": {
                    "type": "array",
                    "description": "Optional request headers",
                    "items": {
                        "type": "object",
                        "properties": {
                            "key": { "type": "string" },
                            "value": { "type": "string" },
                            "enabled": { "type": "boolean" }
                        },
                        "required": ["key", "value"]
                    }
                },
                "auth": {
                    "type": "object",
                    "description": "Optional auth config (defaults to inherit from folder/workspace)"
                },
                "body_mode": {
                    "type": "string",
                    "description": "none, json, raw, form_urlencoded, or multipart"
                },
                "body": {
                    "type": "string",
                    "description": "Request body text (for json or raw mode)"
                }
            },
            "required": ["workspace_id", "name", "method", "url"]
        }),
        false,
        http_save_request,
    ));

    reg.register(ToolDef::new(
        "http_run_request",
        "Execute a saved HTTP request against an external host using workspace/folder auth inheritance and active environment variables (secret values are masked).",
        json!({
            "type": "object",
            "properties": {
                "request_id": {
                    "type": "string",
                    "description": "Saved HTTP request UUID"
                },
                "environment_id": {
                    "type": "string",
                    "description": "Optional environment UUID override (defaults to workspace active environment)"
                }
            },
            "required": ["request_id"]
        }),
        false,
        http_run_request,
    ));
}

// ---------------------------------------------------------------------------
// Shared scope & service helpers
// ---------------------------------------------------------------------------

fn custom_apps_service(deps: &Deps) -> Result<Arc<CustomAppsService>, McpError> {
    Ok(Arc::clone(&deps.services.custom_apps))
}

fn dbstudio_service(deps: &Deps) -> Arc<DbStudioService> {
    Arc::clone(&deps.services.db_studio)
}

async fn person_chat_scope(
    deps: &Deps,
    caller: &Caller,
    tool: &str,
) -> Result<ChatScope, McpError> {
    let refuse = || McpError::conflict(format!("{tool} only works in a chat with a person"));
    let Some(run_id) = caller.run_id else {
        return Err(refuse());
    };
    let run = get_run(&deps.pool, run_id, caller.agent.workspace_id)
        .await?
        .ok_or_else(|| McpError::not_found("run not found"))?;
    if !is_chat_purpose(&run.purpose) {
        return Err(refuse());
    }
    chat_scope_for(deps, caller).await?.ok_or_else(refuse)
}

/// Ensures the chat's speaking persona has coding enabled before authoring,
/// modifying, or deleting custom app code.
async fn require_custom_app_write_persona(
    deps: &Deps,
    caller: &Caller,
    scope: &ChatScope,
    action: &str,
) -> Result<(), McpError> {
    let Some(persona_id) = scope.persona_id else {
        return Err(McpError::conflict(format!(
            "This chat has no persona with coding enabled to {action}; enable coding in Manage personas."
        )));
    };
    let persona = persona_store::get_persona(
        &deps.pool,
        persona_id,
        caller.agent.workspace_id,
        scope.user_id,
    )
    .await?;
    match persona {
        Some(p) if p.can_code => Ok(()),
        _ => Err(McpError::conflict(format!(
            "This persona can't {action}; tell the person coding isn't enabled in Manage personas."
        ))),
    }
}

fn configured_mounts(mounts: &Mounts) -> Vec<String> {
    let mut names: Vec<String> = mounts
        .iter()
        .filter(|(_, v)| !v.trim().is_empty())
        .map(|(k, _)| k.clone())
        .collect();
    names.sort();
    names
}

fn select_app_files(
    all: &HashMap<String, String>,
    want: &[String],
    omit: bool,
) -> Result<HashMap<String, String>, McpError> {
    if omit {
        return Ok(HashMap::new());
    }
    if want.is_empty() {
        return Ok(all.clone());
    }
    let mut out = HashMap::with_capacity(want.len());
    for name in want {
        let Some(content) = all.get(name) else {
            return Err(McpError::App(AppError::invalid(
                "files",
                format!("{name:?} is not a file in this app"),
            )));
        };
        out.insert(name.clone(), content.clone());
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Custom Apps handlers (`agentapi/custom_apps.go`)
// ---------------------------------------------------------------------------

async fn list_custom_apps(ctx: ToolContext, _args: Value) -> Result<Value, McpError> {
    let svc = custom_apps_service(&ctx.deps)?;
    let s = require_chat(&ctx.deps, &ctx.caller).await?;
    let apps = svc.list(ctx.caller.agent.workspace_id, s.user_id).await?;
    let items: Vec<Value> = apps
        .into_iter()
        .map(|a| {
            let url = format!("/apps/{}", a.slug);
            json!({
                "slug": a.slug,
                "name": a.name,
                "description": a.description,
                "icon": a.icon,
                "version": a.current_seq,
                "tool_scope": a.manifest.tool_scope,
                "has_mcp_server": a.has_mcp_server,
                "mcp_tools": a.mcp_tools,
                "dependencies": a.manifest.dependencies,
                "nix_packages": a.manifest.nix_packages,
                "capabilities": a.capabilities,
                "configured_mounts": configured_mounts(&a.mounts),
                "db_size_bytes": a.db_size_bytes,
                "url": url,
            })
        })
        .collect();
    Ok(json!({ "apps": items }))
}

#[derive(Debug, Deserialize)]
struct GetCustomAppIn {
    slug: String,
    #[serde(default)]
    files: Vec<String>,
    #[serde(default)]
    omit_files: bool,
}

async fn get_custom_app(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: GetCustomAppIn = serde_json::from_value(args)?;
    let svc = custom_apps_service(&ctx.deps)?;
    let s = require_chat(&ctx.deps, &ctx.caller).await?;
    let slug = valid_slug(&input.slug)?;
    let ws = ctx.caller.agent.workspace_id;
    let app = svc.get(ws, s.user_id, &slug).await?;

    let sizes: BTreeMap<String, usize> = app
        .current
        .files
        .iter()
        .map(|(k, v)| (k.clone(), v.len()))
        .collect();
    let files = select_app_files(&app.current.files, &input.files, input.omit_files)?;
    let nix_profile = svc.nix_profile_status(ws, s.user_id, &slug).await?;
    let vm_status = svc.app_vm_status(ws, s.user_id, &slug).await?;
    let url = format!("/apps/{}", app.summary.slug);

    Ok(json!({
        "slug": app.summary.slug,
        "name": app.summary.name,
        "description": app.summary.description,
        "icon": app.summary.icon,
        "version": app.summary.current_seq,
        "manifest": app.summary.manifest,
        "builtin_packages": builtin_packages(),
        "capabilities": app.summary.capabilities,
        "configured_mounts": configured_mounts(&app.summary.mounts),
        "nix_profile": nix_profile,
        "vm_status": vm_status,
        "has_mcp_server": app.summary.has_mcp_server,
        "mcp_tools": app.summary.mcp_tools,
        "db_size_bytes": app.summary.db_size_bytes,
        "file_sizes": sizes,
        "files": files,
        "versions": app.versions,
        "schema": app.schema,
        "url": url,
    }))
}

async fn sync_headless_app_connector(ctx: &ToolContext, user_id: Uuid, summary: &AppSummary) {
    if !summary.manifest.headless {
        return;
    }
    let Some(conn_svc) = &ctx.deps.services.connectors else {
        return;
    };
    let incoming_tools: Vec<ConnectorTool> = summary
        .mcp_tools
        .iter()
        .map(|t| ConnectorTool {
            name: t.name.clone(),
            description: t.description.clone(),
            input_schema: Some(Value::Object(t.input_schema.clone())),
            write: true,
            policy: POLICY_ASK.to_owned(),
        })
        .collect();
    if let Err(err) = conn_svc
        .sync_headless_custom_app(
            ctx.caller.agent.workspace_id,
            user_id,
            summary.id,
            &summary.name,
            &summary.slug,
            incoming_tools,
            summary.space_id,
        )
        .await
    {
        tracing::warn!(
            slug = %summary.slug,
            error = %err,
            "best-effort sync_headless_custom_app failed"
        );
    }
}

#[derive(Debug, Deserialize)]
struct CreateCustomAppIn {
    slug: String,
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    icon: String,
    #[serde(default)]
    template: String,
    #[serde(default)]
    manifest: Option<Manifest>,
    #[serde(default)]
    headless: Option<bool>,
    #[serde(default)]
    files: HashMap<String, String>,
    #[serde(default)]
    note: String,
}

async fn create_custom_app(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: CreateCustomAppIn = serde_json::from_value(args)?;
    let svc = custom_apps_service(&ctx.deps)?;
    let s = require_chat(&ctx.deps, &ctx.caller).await?;
    require_custom_app_write_persona(&ctx.deps, &ctx.caller, &s, "create custom apps").await?;
    let mut manifest = input.manifest;
    if let Some(headless) = input.headless {
        manifest.get_or_insert_with(Manifest::default).headless = headless;
    }
    let app = svc
        .create(
            ctx.caller.agent.workspace_id,
            s.user_id,
            CreateInput {
                slug: input.slug,
                name: input.name,
                description: input.description,
                icon: input.icon,
                template: input.template,
                manifest,
                files: input.files,
                note: input.note,
                author_type: "persona".to_owned(),
                agent_id: Some(ctx.caller.agent.id),
                ..Default::default()
            },
        )
        .await?;
    sync_headless_app_connector(&ctx, s.user_id, &app.summary).await;
    let url = format!("/apps/{}", app.summary.slug);
    Ok(json!({
        "slug": app.summary.slug,
        "name": app.summary.name,
        "version": app.summary.current_seq,
        "headless": app.summary.manifest.headless,
        "capabilities": app.summary.capabilities,
        "dependencies": app.summary.manifest.dependencies,
        "nix_packages": app.summary.manifest.nix_packages,
        "has_mcp_server": app.summary.has_mcp_server,
        "mcp_tools": app.summary.mcp_tools,
        "schema": app.schema,
        "url": url,
    }))
}

#[derive(Debug, Deserialize)]
struct UpdateCustomAppIn {
    slug: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    icon: Option<String>,
    #[serde(default)]
    manifest: Option<Manifest>,
    #[serde(default)]
    headless: Option<bool>,
    #[serde(default)]
    files: HashMap<String, String>,
    #[serde(default)]
    replace_files: bool,
    #[serde(default)]
    remove_files: Vec<String>,
    #[serde(default)]
    edits: Vec<FileEdit>,
    #[serde(default)]
    note: String,
    #[serde(default)]
    restore_seq: Option<i32>,
}

async fn update_custom_app(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: UpdateCustomAppIn = serde_json::from_value(args)?;
    let svc = custom_apps_service(&ctx.deps)?;
    let s = require_chat(&ctx.deps, &ctx.caller).await?;
    require_custom_app_write_persona(&ctx.deps, &ctx.caller, &s, "update custom apps").await?;
    let slug = valid_slug(&input.slug)?;
    let ws = ctx.caller.agent.workspace_id;
    let manifest = match (input.manifest, input.headless) {
        (Some(mut m), Some(h)) => {
            m.headless = h;
            Some(m)
        }
        (None, Some(h)) => {
            let existing = svc.get(ws, s.user_id, &slug).await?;
            let mut m = existing.summary.manifest;
            m.headless = h;
            Some(m)
        }
        (m, None) => m,
    };
    let app = svc
        .update(
            ws,
            s.user_id,
            &slug,
            UpdateInput {
                name: input.name,
                description: input.description,
                icon: input.icon,
                manifest,
                files: input.files,
                replace_files: input.replace_files,
                remove_files: input.remove_files,
                edits: input.edits,
                note: input.note,
                restore_seq: input.restore_seq,
                author_type: "persona".to_owned(),
                agent_id: Some(ctx.caller.agent.id),
                ..Default::default()
            },
        )
        .await?;
    sync_headless_app_connector(&ctx, s.user_id, &app.summary).await;
    let url = format!("/apps/{}", app.summary.slug);
    Ok(json!({
        "slug": app.summary.slug,
        "name": app.summary.name,
        "version": app.summary.current_seq,
        "headless": app.summary.manifest.headless,
        "capabilities": app.summary.capabilities,
        "dependencies": app.summary.manifest.dependencies,
        "nix_packages": app.summary.manifest.nix_packages,
        "has_mcp_server": app.summary.has_mcp_server,
        "mcp_tools": app.summary.mcp_tools,
        "schema": app.schema,
        "url": url,
    }))
}

#[derive(Debug, Deserialize)]
struct SyncCustomAppNixProfileIn {
    slug: String,
}

async fn sync_custom_app_nix_profile(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: SyncCustomAppNixProfileIn = serde_json::from_value(args)?;
    let svc = custom_apps_service(&ctx.deps)?;
    let s = require_chat(&ctx.deps, &ctx.caller).await?;
    require_custom_app_write_persona(&ctx.deps, &ctx.caller, &s, "sync custom app Nix profiles")
        .await?;
    let slug = valid_slug(&input.slug)?;
    let status = svc
        .sync_nix_profile(ctx.caller.agent.workspace_id, s.user_id, &slug)
        .await?;
    Ok(json!({
        "slug": slug,
        "materialized": status.materialized,
        "packages": status.packages,
        "pending_approval": status.pending_approval,
        "profile_hash": status.profile_hash,
        "message": status.message,
    }))
}

#[derive(Debug, Deserialize)]
struct DeleteCustomAppIn {
    slug: String,
}

async fn delete_custom_app(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: DeleteCustomAppIn = serde_json::from_value(args)?;
    let svc = custom_apps_service(&ctx.deps)?;
    let s = require_chat(&ctx.deps, &ctx.caller).await?;
    require_custom_app_write_persona(&ctx.deps, &ctx.caller, &s, "delete custom apps").await?;
    let slug = valid_slug(&input.slug)?;
    svc.delete(ctx.caller.agent.workspace_id, s.user_id, &slug)
        .await?;
    Ok(json!({ "deleted": slug }))
}

#[derive(Debug, Deserialize)]
struct CustomAppSqlIn {
    slug: String,
    #[serde(default)]
    query: String,
    #[serde(default)]
    params: Vec<Value>,
    #[serde(default)]
    statements: Vec<SqlStatement>,
}

fn validate_custom_app_sql_input(input: &CustomAppSqlIn) -> Result<bool, McpError> {
    let has_query = !input.query.trim().is_empty();
    let has_stmts = !input.statements.is_empty();
    if has_query && has_stmts {
        return Err(McpError::App(AppError::invalid(
            "statements",
            "pass either query or statements, not both",
        )));
    }
    if has_stmts {
        if !input.params.is_empty() {
            return Err(McpError::App(AppError::invalid(
                "params",
                "params apply only to query; pass per-statement params inside statements",
            )));
        }
        return Ok(true);
    }
    if !has_query {
        return Err(McpError::App(AppError::invalid(
            "query",
            "SQL query or statements is required",
        )));
    }
    Ok(false)
}

async fn custom_app_sql(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: CustomAppSqlIn = serde_json::from_value(args)?;
    let svc = custom_apps_service(&ctx.deps)?;
    let s = require_chat(&ctx.deps, &ctx.caller).await?;
    let slug = valid_slug(&input.slug)?;
    let ws = ctx.caller.agent.workspace_id;
    let app = svc.get(ws, s.user_id, &slug).await?;

    if app.summary.manifest.tool_scope == TOOL_SCOPE_APP_ONLY {
        let not_here = || {
            McpError::conflict(format!(
                "custom_app_sql for {:?} is scoped to that app's own dock chat (/apps/{})",
                app.summary.slug, app.summary.slug
            ))
        };
        let Some(run_id) = ctx.caller.run_id else {
            return Err(not_here());
        };
        let Some(chat) = chat_session_for_run(&ctx.deps.pool, Some(run_id)).await? else {
            return Err(not_here());
        };
        let Some(space_id) = chat.space_id else {
            return Err(not_here());
        };
        let Some(sp) = get_chat_space_by_id(&ctx.deps.pool, space_id).await? else {
            return Err(not_here());
        };
        let expected_app = format!("custom:{}", app.summary.slug);
        if sp.user_id != s.user_id || sp.app.as_deref() != Some(expected_app.as_str()) {
            return Err(not_here());
        }
    }

    let is_batch = validate_custom_app_sql_input(&input)?;
    if is_batch {
        let res = svc
            .batch_sql(ws, s.user_id, &app.summary.slug, input.statements)
            .await?;
        Ok(serde_json::to_value(res)?)
    } else {
        let res = svc
            .query_sql(
                ws,
                s.user_id,
                &app.summary.slug,
                &input.query,
                &input.params,
            )
            .await?;
        Ok(serde_json::to_value(res)?)
    }
}

// ---------------------------------------------------------------------------
// DB Studio handlers (`agentapi/codegraph_db_studio.go`)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct DbInspectSchemaIn {
    #[serde(default)]
    connection_id: String,
    #[serde(default)]
    table_filter: String,
}

async fn db_inspect_schema(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: DbInspectSchemaIn = serde_json::from_value(args)?;
    let scope = person_chat_scope(&ctx.deps, &ctx.caller, "db_inspect_schema").await?;
    let svc = dbstudio_service(&ctx.deps);
    let ws = ctx.caller.agent.workspace_id;
    let conn_id = input.connection_id.trim();
    if conn_id.is_empty() {
        let conns = svc.list_connections(ws, scope.user_id).await?;
        return Ok(json!({
            "connections": conns,
            "url": "/db-studio",
            "note": "Pass connection_id (e.g. vesper:local or custom-app:<slug>) to inspect tables, foreign keys, and DDL.",
        }));
    }
    let mut schema = svc.inspect_schema(ws, scope.user_id, conn_id).await?;
    let filter = input.table_filter.trim().to_lowercase();
    if !filter.is_empty() {
        let mut filtered: Vec<TableSchema> = Vec::with_capacity(schema.tables.len());
        let mut keep: HashSet<String> = HashSet::new();
        for tbl in schema.tables {
            if tbl.name.to_lowercase().contains(&filter)
                || tbl.schema.to_lowercase().contains(&filter)
            {
                keep.insert(format!("{}.{}", tbl.schema, tbl.name));
                filtered.push(tbl);
            }
        }
        let fks: Vec<ForeignKeyEdge> = schema
            .foreign_keys
            .into_iter()
            .filter(|fk| {
                keep.contains(&format!("{}.{}", fk.from_schema, fk.from_table))
                    || keep.contains(&format!("{}.{}", fk.to_schema, fk.to_table))
            })
            .collect();
        schema.tables = filtered;
        schema.foreign_keys = fks;
    }
    Ok(json!({
        "schema": schema,
        "url": "/db-studio",
    }))
}

#[derive(Debug, Deserialize)]
struct DbRunReadonlyQueryIn {
    #[serde(default)]
    connection_id: String,
    sql: String,
    #[serde(default)]
    max_rows: i32,
    #[serde(default)]
    explain: bool,
}

async fn db_run_readonly_query(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: DbRunReadonlyQueryIn = serde_json::from_value(args)?;
    let scope = person_chat_scope(&ctx.deps, &ctx.caller, "db_run_readonly_query").await?;
    let svc = dbstudio_service(&ctx.deps);
    let ws = ctx.caller.agent.workspace_id;
    let conn_id: String = if input.connection_id.trim().is_empty() {
        BUILTIN_VESPER_LOCAL_ID.to_owned()
    } else {
        input.connection_id.trim().to_owned()
    };
    let max_rows = if input.max_rows <= 0 {
        200usize
    } else {
        (input.max_rows as usize).min(500)
    };
    let sql_text = input.sql;
    let handle = tokio::runtime::Handle::current();
    let svc_run = Arc::clone(&svc);
    let conn_id_run = conn_id.clone();
    let sql_run = sql_text.clone();
    let user_id = scope.user_id;
    let handle_run = handle.clone();
    // `dbstudio::Service::{run_query,explain_query}` hit rustc's HRTB `Executor`
    // `Send` check on `sqlx::raw_sql(...).execute(&mut *tx)`. Running them via
    // `spawn_blocking` + `Handle::block_on` keeps the MCP handler `Send` without
    // modifying `vesper-customapps`.
    let res = tokio::task::spawn_blocking(move || {
        handle_run.block_on(async move {
            svc_run
                .run_query(
                    ws,
                    user_id,
                    &conn_id_run,
                    QueryRequest {
                        sql: sql_run,
                        read_only: true,
                        force_read_only: true, // Agents are strictly read-only.
                        max_rows,
                        timeout_ms: 0,
                    },
                )
                .await
        })
    })
    .await
    .map_err(|e| McpError::internal(format!("db_run_readonly_query task failed: {e}")))??;

    let mut out = Map::new();
    out.insert("connection_id".to_owned(), json!(&conn_id));
    out.insert("result".to_owned(), serde_json::to_value(res)?);
    out.insert("url".to_owned(), json!("/db-studio"));
    if input.explain {
        let svc_explain = Arc::clone(&svc);
        let conn_id_explain = conn_id;
        if let Ok(Ok(plan)) = tokio::task::spawn_blocking(move || {
            handle.block_on(async move {
                svc_explain
                    .explain_query(ws, user_id, &conn_id_explain, &sql_text, true)
                    .await
            })
        })
        .await
        {
            out.insert("explain".to_owned(), serde_json::to_value(plan)?);
        }
    }
    Ok(Value::Object(out))
}

// ---------------------------------------------------------------------------
// HTTP Client models, redaction, and execution (`agentapi/http_client.go` +
// `server/internal/httpclient/`)
// ---------------------------------------------------------------------------

const AUTH_INHERIT: &str = "inherit";
const AUTH_NONE: &str = "none";
const AUTH_BEARER: &str = "bearer";
const AUTH_BASIC: &str = "basic";
const AUTH_APIKEY: &str = "apikey";
const AUTH_OAUTH2: &str = "oauth2";

const API_KEY_IN_HEADER: &str = "header";
const API_KEY_IN_QUERY: &str = "query";

const BODY_NONE: &str = "none";
const BODY_JSON: &str = "json";
const BODY_RAW: &str = "raw";
const BODY_FORM_URLENCODED: &str = "form_urlencoded";
const BODY_MULTIPART: &str = "multipart";

const REDACTED_VALUE: &str = "[redacted]";

const DEFAULT_HTTP_TIMEOUT_MS: i32 = 30_000;
const MIN_HTTP_TIMEOUT_MS: i32 = 100;
const MAX_HTTP_TIMEOUT_MS: i32 = 120_000;
const MAX_HTTP_RESPONSE_BYTES: usize = 2 << 20; // 2 MiB
const MAX_HTTP_REDIRECTS: usize = 10;

const VALID_HTTP_METHODS: &[&str] = &["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];
const VALID_BODY_MODES: &[&str] = &[
    BODY_NONE,
    BODY_JSON,
    BODY_RAW,
    BODY_FORM_URLENCODED,
    BODY_MULTIPART,
];

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct HttpKeyValue {
    #[serde(default)]
    key: String,
    #[serde(default)]
    value: String,
    #[serde(default = "default_true")]
    enabled: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct HttpEnvVar {
    #[serde(default)]
    key: String,
    #[serde(default)]
    value: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    secret_handle: String,
    #[serde(default = "default_true")]
    enabled: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct HttpOAuth2Config {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    grant_type: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    token_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    client_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    client_secret: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    scope: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    audience: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct HttpAuthConfig {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    token: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    username: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    password: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    api_key_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    api_key_value: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    api_key_in: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    oauth2: Option<HttpOAuth2Config>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct HttpWorkspace {
    id: Uuid,
    name: String,
    description: String,
    active_environment_id: Option<Uuid>,
    default_auth: HttpAuthConfig,
    default_headers: Vec<HttpKeyValue>,
    default_vars: Vec<HttpEnvVar>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct HttpEnvironment {
    id: Uuid,
    http_workspace_id: Uuid,
    name: String,
    color: String,
    variables: Vec<HttpEnvVar>,
    sort_order: i32,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct HttpFolder {
    id: Uuid,
    http_workspace_id: Uuid,
    parent_folder_id: Option<Uuid>,
    name: String,
    default_auth: HttpAuthConfig,
    default_headers: Vec<HttpKeyValue>,
    sort_order: i32,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct HttpRequest {
    id: Uuid,
    http_workspace_id: Uuid,
    folder_id: Option<Uuid>,
    name: String,
    method: String,
    url: String,
    params: Vec<HttpKeyValue>,
    headers: Vec<HttpKeyValue>,
    auth: HttpAuthConfig,
    body_mode: String,
    body: String,
    body_form: Vec<HttpKeyValue>,
    timeout_ms: i32,
    follow_redirects: bool,
    sort_order: i32,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct HttpExecution {
    id: Uuid,
    http_workspace_id: Uuid,
    request_id: Option<Uuid>,
    environment_id: Option<Uuid>,
    environment_name: String,
    method: String,
    resolved_url: String,
    request_headers: HashMap<String, String>,
    request_body: String,
    status_code: i32,
    status_text: String,
    duration_ms: i32,
    size_bytes: i32,
    response_headers: HashMap<String, Vec<String>>,
    response_body: String,
    response_truncated: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    error: String,
    created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct HttpWorkspaceBundle {
    workspace: HttpWorkspace,
    environments: Vec<HttpEnvironment>,
    folders: Vec<HttpFolder>,
    requests: Vec<HttpRequest>,
}

#[derive(sqlx::FromRow)]
struct HttpWorkspaceRow {
    id: Uuid,
    name: String,
    description: String,
    active_environment_id: Option<Uuid>,
    default_auth: Value,
    default_headers: Value,
    default_vars: Value,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(sqlx::FromRow)]
struct HttpEnvironmentRow {
    id: Uuid,
    http_workspace_id: Uuid,
    name: String,
    color: String,
    variables: Value,
    sort_order: i32,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(sqlx::FromRow)]
struct HttpFolderRow {
    id: Uuid,
    http_workspace_id: Uuid,
    parent_folder_id: Option<Uuid>,
    name: String,
    default_auth: Value,
    default_headers: Value,
    sort_order: i32,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(sqlx::FromRow)]
struct HttpRequestRow {
    id: Uuid,
    http_workspace_id: Uuid,
    folder_id: Option<Uuid>,
    name: String,
    method: String,
    url: String,
    params: Value,
    headers: Value,
    auth: Value,
    body_mode: String,
    body: String,
    body_form: Value,
    timeout_ms: i32,
    follow_redirects: bool,
    sort_order: i32,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(sqlx::FromRow)]
struct HttpExecutionRow {
    id: Uuid,
    http_workspace_id: Uuid,
    request_id: Option<Uuid>,
    environment_id: Option<Uuid>,
    environment_name: String,
    method: String,
    resolved_url: String,
    request_headers: Value,
    request_body: String,
    status_code: i32,
    status_text: String,
    duration_ms: i32,
    size_bytes: i32,
    response_headers: Value,
    response_body: String,
    response_truncated: bool,
    error: String,
    created_at: DateTime<Utc>,
}

fn decode_json_or<T: for<'de> Deserialize<'de>>(raw: Value, fallback: T) -> T {
    serde_json::from_value(raw).unwrap_or(fallback)
}

fn workspace_from_row(r: HttpWorkspaceRow) -> HttpWorkspace {
    let mut auth: HttpAuthConfig = decode_json_or(
        r.default_auth,
        HttpAuthConfig {
            kind: AUTH_NONE.to_owned(),
            ..Default::default()
        },
    );
    if auth.kind.is_empty() {
        auth.kind = AUTH_NONE.to_owned();
    }
    HttpWorkspace {
        id: r.id,
        name: r.name,
        description: r.description,
        active_environment_id: r.active_environment_id,
        default_auth: auth,
        default_headers: decode_json_or(r.default_headers, Vec::new()),
        default_vars: decode_json_or(r.default_vars, Vec::new()),
        created_at: r.created_at,
        updated_at: r.updated_at,
    }
}

fn env_from_row(r: HttpEnvironmentRow) -> HttpEnvironment {
    HttpEnvironment {
        id: r.id,
        http_workspace_id: r.http_workspace_id,
        name: r.name,
        color: r.color,
        variables: decode_json_or(r.variables, Vec::new()),
        sort_order: r.sort_order,
        created_at: r.created_at,
        updated_at: r.updated_at,
    }
}

fn folder_from_row(r: HttpFolderRow) -> HttpFolder {
    let mut auth: HttpAuthConfig = decode_json_or(
        r.default_auth,
        HttpAuthConfig {
            kind: AUTH_INHERIT.to_owned(),
            ..Default::default()
        },
    );
    if auth.kind.is_empty() {
        auth.kind = AUTH_INHERIT.to_owned();
    }
    HttpFolder {
        id: r.id,
        http_workspace_id: r.http_workspace_id,
        parent_folder_id: r.parent_folder_id,
        name: r.name,
        default_auth: auth,
        default_headers: decode_json_or(r.default_headers, Vec::new()),
        sort_order: r.sort_order,
        created_at: r.created_at,
        updated_at: r.updated_at,
    }
}

fn request_from_row(r: HttpRequestRow) -> HttpRequest {
    let mut auth: HttpAuthConfig = decode_json_or(
        r.auth,
        HttpAuthConfig {
            kind: AUTH_INHERIT.to_owned(),
            ..Default::default()
        },
    );
    if auth.kind.is_empty() {
        auth.kind = AUTH_INHERIT.to_owned();
    }
    HttpRequest {
        id: r.id,
        http_workspace_id: r.http_workspace_id,
        folder_id: r.folder_id,
        name: r.name,
        method: r.method,
        url: r.url,
        params: decode_json_or(r.params, Vec::new()),
        headers: decode_json_or(r.headers, Vec::new()),
        auth,
        body_mode: r.body_mode,
        body: r.body,
        body_form: decode_json_or(r.body_form, Vec::new()),
        timeout_ms: r.timeout_ms,
        follow_redirects: r.follow_redirects,
        sort_order: r.sort_order,
        created_at: r.created_at,
        updated_at: r.updated_at,
    }
}

fn execution_from_row(r: HttpExecutionRow) -> HttpExecution {
    HttpExecution {
        id: r.id,
        http_workspace_id: r.http_workspace_id,
        request_id: r.request_id,
        environment_id: r.environment_id,
        environment_name: r.environment_name,
        method: r.method,
        resolved_url: r.resolved_url,
        request_headers: decode_json_or(r.request_headers, HashMap::new()),
        request_body: r.request_body,
        status_code: r.status_code,
        status_text: r.status_text,
        duration_ms: r.duration_ms,
        size_bytes: r.size_bytes,
        response_headers: decode_json_or(r.response_headers, HashMap::new()),
        response_body: r.response_body,
        response_truncated: r.response_truncated,
        error: r.error,
        created_at: r.created_at,
    }
}

fn is_var_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-')
}

/// Returns true if `raw` is a pure `{{ variable }}` placeholder (matching Go's
/// `^\{\{\s*[a-zA-Z0-9_.:-]+\s*\}\}$`).
fn is_pure_var_placeholder(raw: &str) -> bool {
    let trimmed = raw.trim();
    let Some(inner) = trimmed
        .strip_prefix("{{")
        .and_then(|s| s.strip_suffix("}}"))
    else {
        return false;
    };
    let name = inner.trim();
    !name.is_empty() && name.bytes().all(is_var_char)
}

fn redact_secret_value(raw: &str) -> String {
    if raw.trim().is_empty() || is_pure_var_placeholder(raw) {
        return raw.to_owned();
    }
    REDACTED_VALUE.to_owned()
}

fn is_sensitive_header(key: &str) -> bool {
    let lk = key.trim().to_lowercase().replace('_', "-");
    if lk.is_empty() {
        return false;
    }
    if matches!(
        lk.as_str(),
        "authorization"
            | "proxy-authorization"
            | "cookie"
            | "set-cookie"
            | "x-api-key"
            | "api-key"
            | "x-auth-token"
            | "x-access-token"
            | "x-csrf-token"
            | "x-xsrf-token"
    ) {
        return true;
    }
    const KEYWORDS: &[&str] = &[
        "secret",
        "token",
        "password",
        "passwd",
        "apikey",
        "api-key",
        "auth",
        "credential",
        "private-key",
        "access-key",
        "cookie",
    ];
    KEYWORDS.iter().any(|kw| lk.contains(kw))
}

fn is_sensitive_name(key: &str) -> bool {
    let lk = key.trim().to_lowercase().replace('-', "_");
    if lk.is_empty() {
        return false;
    }
    if matches!(lk.as_str(), "key" | "pwd" | "pass") {
        return true;
    }
    const KEYWORDS: &[&str] = &[
        "secret",
        "token",
        "password",
        "passwd",
        "apikey",
        "api_key",
        "auth",
        "credential",
        "private_key",
        "access_key",
        "client_key",
        "signing_key",
        "encryption_key",
        "master_key",
        "bearer",
        "cookie",
        "jwt",
        "session_id",
        "session_key",
        "session_secret",
        "session_token",
    ];
    KEYWORDS.iter().any(|kw| lk.contains(kw))
}

fn redact_auth(mut a: HttpAuthConfig) -> HttpAuthConfig {
    a.token = redact_secret_value(&a.token);
    a.password = redact_secret_value(&a.password);
    a.api_key_value = redact_secret_value(&a.api_key_value);
    if let Some(mut oauth) = a.oauth2 {
        oauth.client_secret = redact_secret_value(&oauth.client_secret);
        a.oauth2 = Some(oauth);
    }
    a
}

fn redact_headers(input: Vec<HttpKeyValue>) -> Vec<HttpKeyValue> {
    input
        .into_iter()
        .map(|mut kv| {
            if is_sensitive_header(&kv.key) {
                kv.value = redact_secret_value(&kv.value);
            }
            kv
        })
        .collect()
}

fn redact_params(input: Vec<HttpKeyValue>) -> Vec<HttpKeyValue> {
    input
        .into_iter()
        .map(|mut kv| {
            if is_sensitive_name(&kv.key) {
                kv.value = redact_secret_value(&kv.value);
            }
            kv
        })
        .collect()
}

fn redact_env_vars(input: Vec<HttpEnvVar>) -> Vec<HttpEnvVar> {
    input
        .into_iter()
        .map(|mut v| {
            if !v.secret_handle.is_empty() {
                if !v.value.trim().is_empty() {
                    v.value = REDACTED_VALUE.to_owned();
                }
            } else if is_sensitive_name(&v.key) {
                v.value = redact_secret_value(&v.value);
            }
            v
        })
        .collect()
}

fn redact_url(raw: &str) -> String {
    let Ok(mut u) = Url::parse(raw) else {
        return raw.to_owned();
    };
    let mut changed = false;
    if u.password().is_some() && u.set_password(Some(REDACTED_VALUE)).is_ok() {
        changed = true;
    }
    if u.query().is_some() {
        let pairs: Vec<(String, String)> = u
            .query_pairs()
            .map(|(k, v)| {
                let k_str = k.into_owned();
                let v_str = v.into_owned();
                if is_sensitive_name(&k_str) {
                    let red = redact_secret_value(&v_str);
                    if red != v_str {
                        changed = true;
                    }
                    (k_str, red)
                } else {
                    (k_str, v_str)
                }
            })
            .collect();
        if changed {
            u.query_pairs_mut().clear().extend_pairs(pairs);
        }
    }
    if !changed {
        raw.to_owned()
    } else {
        u.to_string()
    }
}

fn redact_workspace(mut w: HttpWorkspace) -> HttpWorkspace {
    w.default_auth = redact_auth(w.default_auth);
    w.default_headers = redact_headers(w.default_headers);
    w.default_vars = redact_env_vars(w.default_vars);
    w
}

fn redact_environment(mut e: HttpEnvironment) -> HttpEnvironment {
    e.variables = redact_env_vars(e.variables);
    e
}

fn redact_folder(mut f: HttpFolder) -> HttpFolder {
    f.default_auth = redact_auth(f.default_auth);
    f.default_headers = redact_headers(f.default_headers);
    f
}

fn redact_request(mut r: HttpRequest) -> HttpRequest {
    r.url = redact_url(&r.url);
    r.params = redact_params(r.params);
    r.headers = redact_headers(r.headers);
    r.auth = redact_auth(r.auth);
    r
}

fn redact_workspace_bundle(b: HttpWorkspaceBundle) -> HttpWorkspaceBundle {
    HttpWorkspaceBundle {
        workspace: redact_workspace(b.workspace),
        environments: b.environments.into_iter().map(redact_environment).collect(),
        folders: b.folders.into_iter().map(redact_folder).collect(),
        requests: b.requests.into_iter().map(redact_request).collect(),
    }
}

/// Scans `raw` for `{{ <name> }}` placeholders, calling `f` for each match.
fn scan_placeholders<F>(raw: &str, mut f: F) -> Result<String, McpError>
where
    F: FnMut(&str, &str) -> Result<String, McpError>,
{
    if !raw.contains("{{") {
        return Ok(raw.to_owned());
    }
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if i + 1 < bytes.len()
            && bytes[i] == b'{'
            && bytes[i + 1] == b'{'
            && let Some(rel_end) = raw[i + 2..].find("}}")
        {
            let inner = &raw[i + 2..i + 2 + rel_end];
            let name = inner.trim();
            if !name.is_empty() && name.bytes().all(is_var_char) {
                let full_match = &raw[i..i + 2 + rel_end + 2];
                let replacement = f(full_match, name)?;
                out.push_str(&replacement);
                i += 2 + rel_end + 2;
                continue;
            }
        }
        if let Some(ch) = raw[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    Ok(out)
}

fn string_has_secret_ref(raw: &str) -> bool {
    let mut found = false;
    let _ = scan_placeholders(raw, |full, name| {
        if name.starts_with("secret:") {
            found = true;
        }
        Ok(full.to_owned())
    });
    found
}

fn contains_secret_ref(
    url: &str,
    body: &str,
    params: &[HttpKeyValue],
    headers: &[HttpKeyValue],
    body_form: &[HttpKeyValue],
    auth: &HttpAuthConfig,
) -> bool {
    if string_has_secret_ref(url) || string_has_secret_ref(body) {
        return true;
    }
    if params
        .iter()
        .chain(headers.iter())
        .chain(body_form.iter())
        .any(|kv| string_has_secret_ref(&kv.key) || string_has_secret_ref(&kv.value))
    {
        return true;
    }
    if string_has_secret_ref(&auth.token)
        || string_has_secret_ref(&auth.username)
        || string_has_secret_ref(&auth.password)
        || string_has_secret_ref(&auth.api_key_name)
        || string_has_secret_ref(&auth.api_key_value)
    {
        return true;
    }
    if let Some(o) = &auth.oauth2
        && (string_has_secret_ref(&o.token_url)
            || string_has_secret_ref(&o.client_id)
            || string_has_secret_ref(&o.client_secret)
            || string_has_secret_ref(&o.scope)
            || string_has_secret_ref(&o.audience))
    {
        return true;
    }
    false
}

fn valid_http_name(field: &str, raw: &str, max_len: usize) -> Result<String, McpError> {
    let v = raw.trim();
    if v.is_empty() || v.len() > max_len {
        return Err(McpError::App(AppError::invalid(
            field,
            format!("must be 1-{max_len} characters"),
        )));
    }
    Ok(v.to_owned())
}

fn normalize_http_method(raw: &str) -> Result<String, McpError> {
    let m = raw.trim().to_uppercase();
    let m = if m.is_empty() { "GET".to_owned() } else { m };
    if !VALID_HTTP_METHODS.contains(&m.as_str()) {
        return Err(McpError::App(AppError::invalid(
            "method",
            "must be GET, POST, PUT, PATCH, DELETE, HEAD, or OPTIONS",
        )));
    }
    Ok(m)
}

fn normalize_body_mode(raw: &str) -> Result<String, McpError> {
    let m = raw.trim().to_lowercase();
    let m = if m.is_empty() {
        BODY_NONE.to_owned()
    } else {
        m
    };
    if !VALID_BODY_MODES.contains(&m.as_str()) {
        return Err(McpError::App(AppError::invalid(
            "body_mode",
            "must be none, json, raw, form_urlencoded, or multipart",
        )));
    }
    Ok(m)
}

fn valid_http_auth(mut a: HttpAuthConfig, allow_inherit: bool) -> Result<HttpAuthConfig, McpError> {
    let mut t = a.kind.trim().to_lowercase();
    if t.is_empty() {
        t = if allow_inherit {
            AUTH_INHERIT.to_owned()
        } else {
            AUTH_NONE.to_owned()
        };
    }
    match t.as_str() {
        AUTH_INHERIT => {
            if !allow_inherit {
                return Err(McpError::App(AppError::invalid(
                    "auth.type",
                    "workspace default auth cannot be inherit",
                )));
            }
        }
        AUTH_NONE | AUTH_BEARER | AUTH_BASIC => {}
        AUTH_APIKEY => {
            let mut in_loc = a.api_key_in.trim().to_lowercase();
            if in_loc.is_empty() {
                in_loc = API_KEY_IN_HEADER.to_owned();
            }
            if in_loc != API_KEY_IN_HEADER && in_loc != API_KEY_IN_QUERY {
                return Err(McpError::App(AppError::invalid(
                    "auth.api_key_in",
                    "must be header or query",
                )));
            }
            a.api_key_in = in_loc;
        }
        AUTH_OAUTH2 => {
            let oauth = a.oauth2.get_or_insert_with(|| HttpOAuth2Config {
                grant_type: "client_credentials".to_owned(),
                ..Default::default()
            });
            if oauth.grant_type.is_empty() {
                oauth.grant_type = "client_credentials".to_owned();
            }
            if oauth.grant_type != "client_credentials" {
                return Err(McpError::App(AppError::invalid(
                    "auth.oauth2.grant_type",
                    "only client_credentials is supported",
                )));
            }
        }
        _ => {
            return Err(McpError::App(AppError::invalid(
                "auth.type",
                "must be inherit, none, bearer, basic, apikey, or oauth2",
            )));
        }
    }
    a.kind = t;
    Ok(a)
}

fn clamp_http_timeout(ms: i32) -> i32 {
    if ms <= 0 {
        DEFAULT_HTTP_TIMEOUT_MS
    } else {
        ms.clamp(MIN_HTTP_TIMEOUT_MS, MAX_HTTP_TIMEOUT_MS)
    }
}

fn merge_headers(base: &[HttpKeyValue], overlays: &[HttpKeyValue]) -> Vec<HttpKeyValue> {
    let mut by_lower: HashMap<String, HttpKeyValue> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    let mut add = |kv: &HttpKeyValue| {
        let k = kv.key.trim();
        if k.is_empty() {
            return;
        }
        let lk = k.to_lowercase();
        if !by_lower.contains_key(&lk) {
            order.push(lk.clone());
        }
        by_lower.insert(
            lk,
            HttpKeyValue {
                key: k.to_owned(),
                value: kv.value.clone(),
                enabled: kv.enabled,
            },
        );
    };
    for kv in base {
        add(kv);
    }
    for kv in overlays {
        add(kv);
    }
    order
        .into_iter()
        .filter_map(|lk| by_lower.remove(&lk))
        .collect()
}

fn resolve_inheritance(
    ws: &HttpWorkspace,
    folders: &[HttpFolder],
    req: &HttpRequest,
) -> (HttpAuthConfig, Vec<HttpKeyValue>) {
    let by_id: HashMap<Uuid, &HttpFolder> = folders.iter().map(|f| (f.id, f)).collect();
    let mut chain: Vec<&HttpFolder> = Vec::new();
    let mut cur = req.folder_id;
    let mut seen: HashSet<Uuid> = HashSet::new();
    while let Some(id) = cur {
        if !seen.insert(id) {
            break;
        }
        let Some(f) = by_id.get(&id) else {
            break;
        };
        chain.push(f);
        cur = f.parent_folder_id;
    }
    chain.reverse();

    let mut auth = ws.default_auth.clone();
    if auth.kind.is_empty() || auth.kind == AUTH_INHERIT {
        auth = HttpAuthConfig {
            kind: AUTH_NONE.to_owned(),
            ..Default::default()
        };
    }
    for f in &chain {
        if !f.default_auth.kind.is_empty() && f.default_auth.kind != AUTH_INHERIT {
            auth = f.default_auth.clone();
        }
    }
    if !req.auth.kind.is_empty() && req.auth.kind != AUTH_INHERIT {
        auth = req.auth.clone();
    }

    let mut merged = merge_headers(&ws.default_headers, &[]);
    for f in &chain {
        merged = merge_headers(&merged, &f.default_headers);
    }
    merged = merge_headers(&merged, &req.headers);
    (auth, merged)
}

#[derive(Default)]
struct ResolvedVars {
    values: HashMap<String, String>,
    secret_vars: HashMap<String, String>,
    secret_values: Vec<String>,
    deny_secrets: bool,
}

fn resolve_variables(
    ws_vars: &[HttpEnvVar],
    env: Option<&HttpEnvironment>,
    deny_secrets: bool,
) -> ResolvedVars {
    let mut rv = ResolvedVars {
        deny_secrets,
        ..Default::default()
    };
    let mut apply = |list: &[HttpEnvVar]| {
        for v in list {
            if !v.enabled || v.key.trim().is_empty() {
                continue;
            }
            let key = v.key.trim().to_owned();
            if !v.secret_handle.is_empty() {
                rv.secret_vars.insert(key.clone(), v.secret_handle.clone());
                rv.values.remove(&key);
            } else {
                rv.values.insert(key.clone(), v.value.clone());
                rv.secret_vars.remove(&key);
            }
        }
    };
    apply(ws_vars);
    if let Some(e) = env {
        apply(&e.variables);
    }
    rv
}

fn interpolate_string(raw: &str, vars: &ResolvedVars) -> Result<String, McpError> {
    scan_placeholders(raw, |full, name| {
        if name.starts_with("secret:") {
            if vars.deny_secrets {
                return Err(McpError::conflict(
                    "agent HTTP requests cannot resolve user secrets; use vesper_secrets http_request instead",
                ));
            }
            return Ok(full.to_owned());
        }
        if vars.secret_vars.contains_key(name) {
            if vars.deny_secrets {
                return Err(McpError::conflict(format!(
                    "agent HTTP requests cannot resolve secret-backed variable {name:?}; use vesper_secrets http_request instead"
                )));
            }
            return Ok(full.to_owned());
        }
        if let Some(v) = vars.values.get(name) {
            return Ok(v.clone());
        }
        Ok(full.to_owned())
    })
}

fn mask_secrets(raw: &str, secrets: &[String]) -> String {
    let mut out = raw.to_owned();
    for s in secrets {
        if !s.is_empty() {
            out = out.replace(s, REDACTED_VALUE);
        }
    }
    out
}

fn mask_header_map(headers: &[(String, String)], secrets: &[String]) -> HashMap<String, String> {
    let mut out = HashMap::with_capacity(headers.len());
    for (k, v) in headers {
        let masked = if is_sensitive_header(k) {
            REDACTED_VALUE.to_owned()
        } else {
            mask_secrets(v, secrets)
        };
        out.insert(k.clone(), masked);
    }
    out
}

fn parse_external_url(raw: &str) -> Result<Url, McpError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(McpError::App(AppError::invalid("url", "url is required")));
    }
    let u = Url::parse(trimmed)
        .map_err(|e| McpError::App(AppError::invalid("url", format!("invalid URL: {e}"))))?;
    if !matches!(u.scheme(), "http" | "https") {
        return Err(McpError::App(AppError::invalid(
            "url",
            "only http and https URLs are supported",
        )));
    }
    if u.host_str().unwrap_or("").is_empty() {
        return Err(McpError::App(AppError::invalid(
            "url",
            "URL host is required",
        )));
    }
    Ok(u)
}

async fn check_local_only_egress(
    deps: &Deps,
    caller: &Caller,
    scope: &ChatScope,
    tool_name: &str,
) -> Result<(), McpError> {
    let ws = caller.agent.workspace_id;
    if let Some(lm) = &deps.local_models {
        let (local_only, reason) = lm
            .effective_local_only(ws, scope.space_id, scope.persona_id, Some(scope.chat_id))
            .await?;
        if local_only {
            return Err(McpError::conflict(format!(
                "{tool_name} is disabled because this chat is locked to local-only mode ({reason})"
            )));
        }
        return Ok(());
    }

    let mut space_id = scope.space_id;
    let mut persona_id = scope.persona_id;
    if let Some(run_id) = caller.run_id
        && let Some(chat) = chat_session_for_run(&deps.pool, Some(run_id)).await?
    {
        if chat.local_only {
            return Err(McpError::conflict(format!(
                "{tool_name} is disabled because this chat is locked to local-only mode (session)"
            )));
        }
        if space_id.is_none() {
            space_id = chat.space_id;
        }
        if persona_id.is_none() {
            persona_id = chat.persona_id;
        }
    }
    if let Some(sid) = space_id
        && !sid.is_nil()
        && let Some(sp) = get_chat_space(&deps.pool, sid, ws, scope.user_id).await?
    {
        if sp.local_only {
            return Err(McpError::conflict(format!(
                "{tool_name} is disabled because this chat is locked to local-only mode (space)"
            )));
        }
        if persona_id.is_none() {
            persona_id = sp.persona_id;
        }
    }
    if let Some(pid) = persona_id
        && !pid.is_nil()
        && let Some(p) = persona_store::get_persona(&deps.pool, pid, ws, scope.user_id).await?
        && p.local_only
    {
        return Err(McpError::conflict(format!(
            "{tool_name} is disabled because this chat is locked to local-only mode (persona)"
        )));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// HTTP Client handlers (`agentapi/http_client.go`)
// ---------------------------------------------------------------------------

async fn http_list_workspaces(ctx: ToolContext, _args: Value) -> Result<Value, McpError> {
    let _ = require_chat(&ctx.deps, &ctx.caller).await?;
    let rows: Vec<HttpWorkspaceRow> = sqlx::query_as(
        "SELECT id, name, description, active_environment_id, default_auth, default_headers, default_vars, created_at, updated_at
         FROM http_workspaces
         WHERE workspace_id = $1
         ORDER BY updated_at DESC, created_at DESC",
    )
    .bind(ctx.caller.agent.workspace_id)
    .fetch_all(&ctx.deps.pool)
    .await?;

    let workspaces: Vec<HttpWorkspace> = rows
        .into_iter()
        .map(workspace_from_row)
        .map(redact_workspace)
        .collect();
    Ok(json!({ "workspaces": workspaces }))
}

#[derive(Debug, Deserialize)]
struct HttpGetWorkspaceIn {
    workspace_id: String,
}

async fn http_get_workspace(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: HttpGetWorkspaceIn = serde_json::from_value(args)?;
    let _ = require_chat(&ctx.deps, &ctx.caller).await?;
    let id = Uuid::parse_str(input.workspace_id.trim())
        .map_err(|_| McpError::App(AppError::invalid("workspace_id", "must be a UUID")))?;

    let ws_row: HttpWorkspaceRow = sqlx::query_as(
        "SELECT id, name, description, active_environment_id, default_auth, default_headers, default_vars, created_at, updated_at
         FROM http_workspaces
         WHERE id = $1 AND workspace_id = $2",
    )
    .bind(id)
    .bind(ctx.caller.agent.workspace_id)
    .fetch_optional(&ctx.deps.pool)
    .await?
    .ok_or_else(|| McpError::not_found("HTTP workspace not found"))?;

    let env_rows: Vec<HttpEnvironmentRow> = sqlx::query_as(
        "SELECT id, http_workspace_id, name, color, variables, sort_order, created_at, updated_at
         FROM http_environments
         WHERE http_workspace_id = $1
         ORDER BY sort_order, created_at",
    )
    .bind(id)
    .fetch_all(&ctx.deps.pool)
    .await?;

    let folder_rows: Vec<HttpFolderRow> = sqlx::query_as(
        "SELECT id, http_workspace_id, parent_folder_id, name, default_auth, default_headers, sort_order, created_at, updated_at
         FROM http_folders
         WHERE http_workspace_id = $1
         ORDER BY sort_order, created_at",
    )
    .bind(id)
    .fetch_all(&ctx.deps.pool)
    .await?;

    let req_rows: Vec<HttpRequestRow> = sqlx::query_as(
        "SELECT id, http_workspace_id, folder_id, name, method, url, params, headers, auth, body_mode, body, body_form, timeout_ms, follow_redirects, sort_order, created_at, updated_at
         FROM http_requests
         WHERE http_workspace_id = $1
         ORDER BY sort_order, created_at",
    )
    .bind(id)
    .fetch_all(&ctx.deps.pool)
    .await?;

    let bundle = HttpWorkspaceBundle {
        workspace: workspace_from_row(ws_row),
        environments: env_rows.into_iter().map(env_from_row).collect(),
        folders: folder_rows.into_iter().map(folder_from_row).collect(),
        requests: req_rows.into_iter().map(request_from_row).collect(),
    };
    Ok(serde_json::to_value(redact_workspace_bundle(bundle))?)
}

#[derive(Debug, Deserialize)]
struct HttpSaveRequestIn {
    #[serde(default)]
    request_id: String,
    workspace_id: String,
    #[serde(default)]
    folder_id: String,
    name: String,
    method: String,
    url: String,
    #[serde(default)]
    params: Vec<HttpKeyValue>,
    #[serde(default)]
    headers: Vec<HttpKeyValue>,
    #[serde(default)]
    auth: Option<HttpAuthConfig>,
    #[serde(default)]
    body_mode: String,
    #[serde(default)]
    body: String,
}

async fn http_save_request(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: HttpSaveRequestIn = serde_json::from_value(args)?;
    let _ = require_chat(&ctx.deps, &ctx.caller).await?;
    let ws = ctx.caller.agent.workspace_id;

    let http_ws_id = Uuid::parse_str(input.workspace_id.trim())
        .map_err(|_| McpError::App(AppError::invalid("workspace_id", "must be a UUID")))?;
    let folder_id = if input.folder_id.trim().is_empty() {
        None
    } else {
        Some(
            Uuid::parse_str(input.folder_id.trim())
                .map_err(|_| McpError::App(AppError::invalid("folder_id", "must be a UUID")))?,
        )
    };
    let auth = input.auth.unwrap_or_else(|| HttpAuthConfig {
        kind: AUTH_INHERIT.to_owned(),
        ..Default::default()
    });
    if contains_secret_ref(
        &input.url,
        &input.body,
        &input.params,
        &input.headers,
        &[],
        &auth,
    ) {
        return Err(McpError::App(AppError::invalid(
            "request",
            "agent-saved HTTP requests cannot reference {{secret:...}} placeholders; use vesper_secrets http_request instead",
        )));
    }

    let name = valid_http_name("name", &input.name, 160)?;
    let method = normalize_http_method(&input.method)?;
    let body_mode = normalize_body_mode(&input.body_mode)?;
    let auth = valid_http_auth(auth, true)?;
    let url = input.url.trim().to_owned();
    let params_json = serde_json::to_value(&input.params)?;
    let headers_json = serde_json::to_value(&input.headers)?;
    let auth_json = serde_json::to_value(&auth)?;
    let empty_form_json = json!([]);

    let row: HttpRequestRow = if !input.request_id.trim().is_empty() {
        let req_id = Uuid::parse_str(input.request_id.trim())
            .map_err(|_| McpError::App(AppError::invalid("request_id", "must be a UUID")))?;
        let existing: HttpRequestRow = sqlx::query_as(
            "SELECT r.id, r.http_workspace_id, r.folder_id, r.name, r.method, r.url, r.params, r.headers, r.auth, r.body_mode, r.body, r.body_form, r.timeout_ms, r.follow_redirects, r.sort_order, r.created_at, r.updated_at
             FROM http_requests r
             JOIN http_workspaces w ON w.id = r.http_workspace_id
             WHERE r.id = $1 AND w.workspace_id = $2",
        )
        .bind(req_id)
        .bind(ws)
        .fetch_optional(&ctx.deps.pool)
        .await?
        .ok_or_else(|| McpError::not_found("HTTP request not found"))?;

        if let Some(fid) = folder_id {
            let folder_ws: Option<Uuid> = sqlx::query_scalar(
                "SELECT f.http_workspace_id
                 FROM http_folders f
                 JOIN http_workspaces w ON w.id = f.http_workspace_id
                 WHERE f.id = $1 AND w.workspace_id = $2",
            )
            .bind(fid)
            .bind(ws)
            .fetch_optional(&ctx.deps.pool)
            .await?;
            if folder_ws != Some(existing.http_workspace_id) {
                return Err(McpError::App(AppError::invalid(
                    "folder_id",
                    "unknown folder in this workspace",
                )));
            }
        }

        sqlx::query_as(
            "UPDATE http_requests r
             SET folder_id = $3,
                 name = $4,
                 method = $5,
                 url = $6,
                 params = $7,
                 headers = $8,
                 auth = $9,
                 body_mode = $10,
                 body = $11,
                 body_form = $12,
                 timeout_ms = $13,
                 follow_redirects = $14,
                 sort_order = $15,
                 updated_at = now()
             FROM http_workspaces w
             WHERE r.id = $1 AND r.http_workspace_id = w.id AND w.workspace_id = $2
             RETURNING r.id, r.http_workspace_id, r.folder_id, r.name, r.method, r.url, r.params, r.headers, r.auth, r.body_mode, r.body, r.body_form, r.timeout_ms, r.follow_redirects, r.sort_order, r.created_at, r.updated_at",
        )
        .bind(req_id)
        .bind(ws)
        .bind(folder_id)
        .bind(&name)
        .bind(&method)
        .bind(&url)
        .bind(&params_json)
        .bind(&headers_json)
        .bind(&auth_json)
        .bind(&body_mode)
        .bind(&input.body)
        .bind(&empty_form_json)
        .bind(clamp_http_timeout(existing.timeout_ms))
        .bind(existing.follow_redirects)
        .bind(existing.sort_order)
        .fetch_optional(&ctx.deps.pool)
        .await?
        .ok_or_else(|| McpError::not_found("HTTP request not found"))?
    } else {
        let ws_exists: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM http_workspaces WHERE id = $1 AND workspace_id = $2",
        )
        .bind(http_ws_id)
        .bind(ws)
        .fetch_optional(&ctx.deps.pool)
        .await?;
        if ws_exists.is_none() {
            return Err(McpError::not_found("HTTP workspace not found"));
        }
        if let Some(fid) = folder_id {
            let folder_ws: Option<Uuid> = sqlx::query_scalar(
                "SELECT f.http_workspace_id
                 FROM http_folders f
                 JOIN http_workspaces w ON w.id = f.http_workspace_id
                 WHERE f.id = $1 AND w.workspace_id = $2",
            )
            .bind(fid)
            .bind(ws)
            .fetch_optional(&ctx.deps.pool)
            .await?;
            if folder_ws != Some(http_ws_id) {
                return Err(McpError::App(AppError::invalid(
                    "folder_id",
                    "unknown folder in this workspace",
                )));
            }
        }

        sqlx::query_as(
            "INSERT INTO http_requests (
                http_workspace_id, folder_id, name, method, url, params, headers, auth,
                body_mode, body, body_form, timeout_ms, follow_redirects, sort_order
             )
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)
             RETURNING id, http_workspace_id, folder_id, name, method, url, params, headers, auth, body_mode, body, body_form, timeout_ms, follow_redirects, sort_order, created_at, updated_at",
        )
        .bind(http_ws_id)
        .bind(folder_id)
        .bind(&name)
        .bind(&method)
        .bind(&url)
        .bind(&params_json)
        .bind(&headers_json)
        .bind(&auth_json)
        .bind(&body_mode)
        .bind(&input.body)
        .bind(&empty_form_json)
        .bind(DEFAULT_HTTP_TIMEOUT_MS)
        .bind(true)
        .bind(0i32)
        .fetch_one(&ctx.deps.pool)
        .await?
    };

    Ok(serde_json::to_value(redact_request(request_from_row(row)))?)
}

#[derive(Debug, Deserialize)]
struct HttpRunRequestIn {
    request_id: String,
    #[serde(default)]
    environment_id: String,
}

async fn http_run_request(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: HttpRunRequestIn = serde_json::from_value(args)?;
    let s = require_chat(&ctx.deps, &ctx.caller).await?;
    check_local_only_egress(&ctx.deps, &ctx.caller, &s, "http_run_request").await?;

    let req_id = Uuid::parse_str(input.request_id.trim())
        .map_err(|_| McpError::App(AppError::invalid("request_id", "must be a UUID")))?;
    let env_override_id =
        if input.environment_id.trim().is_empty() {
            None
        } else {
            Some(Uuid::parse_str(input.environment_id.trim()).map_err(|_| {
                McpError::App(AppError::invalid("environment_id", "must be a UUID"))
            })?)
        };
    let ws = ctx.caller.agent.workspace_id;

    let req_row: HttpRequestRow = sqlx::query_as(
        "SELECT r.id, r.http_workspace_id, r.folder_id, r.name, r.method, r.url, r.params, r.headers, r.auth, r.body_mode, r.body, r.body_form, r.timeout_ms, r.follow_redirects, r.sort_order, r.created_at, r.updated_at
         FROM http_requests r
         JOIN http_workspaces w ON w.id = r.http_workspace_id
         WHERE r.id = $1 AND w.workspace_id = $2",
    )
    .bind(req_id)
    .bind(ws)
    .fetch_optional(&ctx.deps.pool)
    .await?
    .ok_or_else(|| McpError::not_found("HTTP request not found"))?;
    let req = request_from_row(req_row);

    let ws_row: HttpWorkspaceRow = sqlx::query_as(
        "SELECT id, name, description, active_environment_id, default_auth, default_headers, default_vars, created_at, updated_at
         FROM http_workspaces
         WHERE id = $1 AND workspace_id = $2",
    )
    .bind(req.http_workspace_id)
    .bind(ws)
    .fetch_optional(&ctx.deps.pool)
    .await?
    .ok_or_else(|| McpError::not_found("HTTP workspace not found"))?;
    let hws = workspace_from_row(ws_row);

    let env_id = env_override_id.or(hws.active_environment_id);
    let active_env = if let Some(eid) = env_id {
        let env_row: HttpEnvironmentRow = sqlx::query_as(
            "SELECT e.id, e.http_workspace_id, e.name, e.color, e.variables, e.sort_order, e.created_at, e.updated_at
             FROM http_environments e
             JOIN http_workspaces w ON w.id = e.http_workspace_id
             WHERE e.id = $1 AND w.workspace_id = $2",
        )
        .bind(eid)
        .bind(ws)
        .fetch_optional(&ctx.deps.pool)
        .await?
        .ok_or_else(|| McpError::App(AppError::invalid("environment_id", "unknown environment")))?;
        if env_row.http_workspace_id != req.http_workspace_id {
            return Err(McpError::App(AppError::invalid(
                "environment_id",
                "environment belongs to another workspace",
            )));
        }
        Some(env_from_row(env_row))
    } else {
        None
    };

    let folder_rows: Vec<HttpFolderRow> = sqlx::query_as(
        "SELECT id, http_workspace_id, parent_folder_id, name, default_auth, default_headers, sort_order, created_at, updated_at
         FROM http_folders
         WHERE http_workspace_id = $1
         ORDER BY sort_order, created_at",
    )
    .bind(req.http_workspace_id)
    .fetch_all(&ctx.deps.pool)
    .await?;
    let folders: Vec<HttpFolder> = folder_rows.into_iter().map(folder_from_row).collect();

    let (eff_auth, eff_headers) = resolve_inheritance(&hws, &folders, &req);

    // DenySecrets = true for all agent MCP calls.
    if (req.auth.kind.is_empty() || req.auth.kind == AUTH_INHERIT)
        && !eff_auth.kind.is_empty()
        && eff_auth.kind != AUTH_NONE
        && eff_auth.kind != AUTH_INHERIT
    {
        return Err(McpError::conflict(
            "agent HTTP requests cannot inherit workspace or folder credentials; use vesper_secrets http_request instead",
        ));
    }
    let own_headers: HashSet<String> = req
        .headers
        .iter()
        .filter(|h| h.enabled && !h.key.trim().is_empty())
        .map(|h| h.key.trim().to_lowercase())
        .collect();
    for h in &eff_headers {
        if !h.enabled || h.key.trim().is_empty() {
            continue;
        }
        let lk = h.key.trim().to_lowercase();
        if !own_headers.contains(&lk) && is_sensitive_header(&h.key) {
            return Err(McpError::conflict(format!(
                "agent HTTP requests cannot inherit sensitive workspace or folder header {:?}; use vesper_secrets http_request instead",
                h.key
            )));
        }
    }

    let mut vars = resolve_variables(&hws.default_vars, active_env.as_ref(), true);

    let raw_url = interpolate_string(&req.url, &vars)?;
    let mut url = parse_external_url(&raw_url)?;

    // Merge enabled query params.
    let mut extra_query: Vec<(String, String)> = Vec::new();
    for p in &req.params {
        if !p.enabled || p.key.trim().is_empty() {
            continue;
        }
        let k = interpolate_string(&p.key, &vars)?;
        let v = interpolate_string(&p.value, &vars)?;
        extra_query.push((k, v));
    }

    // Resolve headers.
    let mut resolved_headers: Vec<(String, String)> = Vec::new();
    for h in &eff_headers {
        if !h.enabled || h.key.trim().is_empty() {
            continue;
        }
        let k = interpolate_string(&h.key, &vars)?;
        let v = interpolate_string(&h.value, &vars)?;
        if k.contains(['\r', '\n']) || v.contains(['\r', '\n']) {
            return Err(McpError::App(AppError::invalid(
                "headers",
                format!("header {k:?} contains invalid line break"),
            )));
        }
        resolved_headers.push((k, v));
    }

    // Apply request-level authentication.
    let has_header = |hdrs: &[(String, String)], name: &str| {
        hdrs.iter().any(|(k, _)| k.eq_ignore_ascii_case(name))
    };
    match eff_auth.kind.as_str() {
        "" | AUTH_NONE | AUTH_INHERIT => {}
        AUTH_BEARER => {
            let tok = interpolate_string(&eff_auth.token, &vars)?;
            if !tok.is_empty() {
                vars.secret_values.push(tok.clone());
                if !has_header(&resolved_headers, "Authorization") {
                    resolved_headers.push(("Authorization".to_owned(), format!("Bearer {tok}")));
                }
            }
        }
        AUTH_BASIC => {
            let user = interpolate_string(&eff_auth.username, &vars)?;
            let pass = interpolate_string(&eff_auth.password, &vars)?;
            if !pass.is_empty() {
                vars.secret_values.push(pass.clone());
            }
            let creds = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"));
            vars.secret_values.push(creds.clone());
            if !has_header(&resolved_headers, "Authorization") {
                resolved_headers.push(("Authorization".to_owned(), format!("Basic {creds}")));
            }
        }
        AUTH_APIKEY => {
            let name = interpolate_string(&eff_auth.api_key_name, &vars)?;
            let val = interpolate_string(&eff_auth.api_key_value, &vars)?;
            if !val.is_empty() {
                vars.secret_values.push(val.clone());
            }
            if !name.trim().is_empty() {
                if eff_auth.api_key_in == API_KEY_IN_QUERY {
                    extra_query.push((name, val));
                } else if !has_header(&resolved_headers, &name) {
                    resolved_headers.push((name, val));
                }
            }
        }
        AUTH_OAUTH2 => {
            return Err(McpError::conflict(
                "agent HTTP requests do not support OAuth2 client_credentials; use vesper_secrets http_request instead",
            ));
        }
        _ => {}
    }

    if !extra_query.is_empty() {
        url.query_pairs_mut().extend_pairs(extra_query);
    }

    // Build request body.
    let mut body_bytes: Vec<u8> = Vec::new();
    let mut recorded_body = String::new();
    match req.body_mode.as_str() {
        BODY_NONE | "" => {}
        BODY_JSON => {
            let b = interpolate_string(&req.body, &vars)?;
            recorded_body = b.clone();
            body_bytes = b.into_bytes();
            if !has_header(&resolved_headers, "Content-Type") {
                resolved_headers.push(("Content-Type".to_owned(), "application/json".to_owned()));
            }
        }
        BODY_RAW => {
            let b = interpolate_string(&req.body, &vars)?;
            recorded_body = b.clone();
            body_bytes = b.into_bytes();
            if !has_header(&resolved_headers, "Content-Type") {
                resolved_headers.push((
                    "Content-Type".to_owned(),
                    "text/plain; charset=utf-8".to_owned(),
                ));
            }
        }
        BODY_FORM_URLENCODED => {
            let mut ser = url::form_urlencoded::Serializer::new(String::new());
            for kv in &req.body_form {
                if !kv.enabled || kv.key.trim().is_empty() {
                    continue;
                }
                let k = interpolate_string(&kv.key, &vars)?;
                let v = interpolate_string(&kv.value, &vars)?;
                ser.append_pair(&k, &v);
            }
            let encoded = ser.finish();
            recorded_body = encoded.clone();
            body_bytes = encoded.into_bytes();
            if !has_header(&resolved_headers, "Content-Type") {
                resolved_headers.push((
                    "Content-Type".to_owned(),
                    "application/x-www-form-urlencoded".to_owned(),
                ));
            }
        }
        BODY_MULTIPART => {
            let boundary = format!("vesper-{}", Uuid::new_v4().simple());
            let mut buf = String::new();
            for kv in &req.body_form {
                if !kv.enabled || kv.key.trim().is_empty() {
                    continue;
                }
                let k = interpolate_string(&kv.key, &vars)?;
                let v = interpolate_string(&kv.value, &vars)?;
                let safe_name = k.replace('"', "\\\"");
                buf.push_str(&format!(
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"{safe_name}\"\r\n\r\n{v}\r\n"
                ));
            }
            buf.push_str(&format!("--{boundary}--\r\n"));
            recorded_body = buf.clone();
            body_bytes = buf.into_bytes();
            resolved_headers.retain(|(k, _)| !k.eq_ignore_ascii_case("Content-Type"));
            resolved_headers.push((
                "Content-Type".to_owned(),
                format!("multipart/form-data; boundary={boundary}"),
            ));
        }
        _ => {}
    }

    let timeout = Duration::from_millis(clamp_http_timeout(req.timeout_ms) as u64);
    let client = safe_client(SafeClientOptions {
        allow_local: false,
        timeout: Some(timeout),
        max_redirects: if req.follow_redirects {
            MAX_HTTP_REDIRECTS
        } else {
            0
        },
        https_only_redirects: false,
        ..Default::default()
    })
    .map_err(|e| McpError::internal(format!("building HTTP client: {e}")))?;

    let method = Method::from_bytes(req.method.as_bytes()).map_err(|e| {
        McpError::App(AppError::invalid(
            "method",
            format!("invalid HTTP method: {e}"),
        ))
    })?;
    let mut header_map = HeaderMap::new();
    for (k, v) in &resolved_headers {
        let name = HeaderName::from_bytes(k.as_bytes()).map_err(|e| {
            McpError::App(AppError::invalid(
                "headers",
                format!("invalid header {k:?}: {e}"),
            ))
        })?;
        let val = HeaderValue::from_str(v).map_err(|e| {
            McpError::App(AppError::invalid(
                "headers",
                format!("invalid header value for {k:?}: {e}"),
            ))
        })?;
        header_map.insert(name, val);
    }

    let mut http_req = reqwest::Request::new(method, url.clone());
    *http_req.headers_mut() = header_map;
    if !body_bytes.is_empty() {
        *http_req.body_mut() = Some(reqwest::Body::from(body_bytes));
    }

    let start = Instant::now();
    let run_res = client.execute(http_req).await;
    let duration_ms = i32::try_from(start.elapsed().as_millis()).unwrap_or(i32::MAX);

    let mut status_code: i32 = 0;
    let mut status_text = String::new();
    let mut size_bytes: i32 = 0;
    let mut resp_hdrs: HashMap<String, Vec<String>> = HashMap::new();
    let mut resp_body = String::new();
    let mut truncated = false;
    let mut err_text = String::new();

    match run_res {
        Err(SafeHttpError::Blocked(b)) => {
            return Err(McpError::App(AppError::invalid("url", b.reason)));
        }
        Err(e) => {
            err_text = mask_secrets(&e.to_string(), &vars.secret_values);
        }
        Ok(mut resp) => {
            let status = resp.status();
            status_code = i32::from(status.as_u16());
            status_text = format!(
                "{} {}",
                status.as_u16(),
                status.canonical_reason().unwrap_or("")
            )
            .trim()
            .to_owned();
            for (k, v) in resp.headers() {
                let val_str = mask_secrets(v.to_str().unwrap_or(""), &vars.secret_values);
                resp_hdrs
                    .entry(k.as_str().to_owned())
                    .or_default()
                    .push(val_str);
            }
            let mut raw = Vec::new();
            loop {
                match resp.chunk().await {
                    Ok(Some(chunk)) => {
                        if raw.len() + chunk.len() > MAX_HTTP_RESPONSE_BYTES {
                            let take = MAX_HTTP_RESPONSE_BYTES.saturating_sub(raw.len());
                            raw.extend_from_slice(&chunk[..take]);
                            truncated = true;
                            break;
                        }
                        raw.extend_from_slice(&chunk);
                    }
                    Ok(None) => break,
                    Err(e) => {
                        err_text = mask_secrets(&e.to_string(), &vars.secret_values);
                        break;
                    }
                }
            }
            size_bytes = i32::try_from(raw.len()).unwrap_or(i32::MAX);
            resp_body = mask_secrets(&String::from_utf8_lossy(&raw), &vars.secret_values);
        }
    }

    let env_name = active_env
        .as_ref()
        .map(|e| e.name.clone())
        .unwrap_or_default();
    let stored_env_id = active_env.as_ref().map(|e| e.id);
    let masked_url = mask_secrets(url.as_str(), &vars.secret_values);
    let masked_req_hdrs = mask_header_map(&resolved_headers, &vars.secret_values);
    let masked_req_body = mask_secrets(&recorded_body, &vars.secret_values);

    let saved: HttpExecutionRow = sqlx::query_as(
        "INSERT INTO http_executions (
            http_workspace_id, request_id, environment_id, environment_name,
            method, resolved_url, request_headers, request_body,
            status_code, status_text, duration_ms, size_bytes,
            response_headers, response_body, response_truncated, error
         )
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)
         RETURNING id, http_workspace_id, request_id, environment_id, environment_name,
                   method, resolved_url, request_headers, request_body,
                   status_code, status_text, duration_ms, size_bytes,
                   response_headers, response_body, response_truncated, error, created_at",
    )
    .bind(req.http_workspace_id)
    .bind(Some(req.id))
    .bind(stored_env_id)
    .bind(&env_name)
    .bind(&req.method)
    .bind(&masked_url)
    .bind(serde_json::to_value(&masked_req_hdrs)?)
    .bind(&masked_req_body)
    .bind(status_code)
    .bind(&status_text)
    .bind(duration_ms)
    .bind(size_bytes)
    .bind(serde_json::to_value(&resp_hdrs)?)
    .bind(&resp_body)
    .bind(truncated)
    .bind(&err_text)
    .fetch_one(&ctx.deps.pool)
    .await?;

    Ok(serde_json::to_value(execution_from_row(saved))?)
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    const EXPECTED_TOOLS: &[(&str, bool)] = &[
        ("list_custom_apps", true),
        ("get_custom_app", true),
        ("create_custom_app", false),
        ("update_custom_app", false),
        ("delete_custom_app", false),
        ("custom_app_sql", false),
        ("sync_custom_app_nix_profile", false),
        ("db_inspect_schema", true),
        ("db_run_readonly_query", true),
        ("http_list_workspaces", true),
        ("http_get_workspace", true),
        ("http_save_request", false),
        ("http_run_request", false),
    ];

    #[test]
    fn register_installs_all_expected_tools_without_duplicates() {
        let mut reg = ToolRegistry::new();
        register(&mut reg);

        assert_eq!(reg.len(), EXPECTED_TOOLS.len());
        let mut seen = HashSet::new();
        for tool in reg.all() {
            assert!(
                seen.insert(tool.name.clone()),
                "duplicate tool registered: {}",
                tool.name
            );
        }

        for &(name, read_only) in EXPECTED_TOOLS {
            let def = reg
                .get(name)
                .unwrap_or_else(|| panic!("missing tool {name}"));
            assert_eq!(
                def.read_only, read_only,
                "read_only mismatch for tool {name}"
            );
            assert!(
                !def.description.trim().is_empty(),
                "empty description for tool {name}"
            );
        }
    }

    #[test]
    fn default_registry_contains_customapps_tools_without_duplicates() {
        let reg = ToolRegistry::default_phase3a();
        let mut seen = HashSet::new();
        for tool in reg.all() {
            assert!(
                seen.insert(tool.name.as_str()),
                "duplicate tool in default_phase3a: {}",
                tool.name
            );
        }
        for &(name, _) in EXPECTED_TOOLS {
            assert!(
                reg.get(name).is_some(),
                "tool {name} missing from ToolRegistry::default_phase3a"
            );
        }
    }

    #[test]
    fn all_tool_schemas_are_valid_json_schema_objects() {
        let mut reg = ToolRegistry::new();
        register(&mut reg);

        for tool in reg.all() {
            let obj = tool
                .input_schema
                .as_object()
                .unwrap_or_else(|| panic!("schema for {} is not an object", tool.name));
            assert_eq!(
                obj.get("type").and_then(Value::as_str),
                Some("object"),
                "schema type for {} must be 'object'",
                tool.name
            );
            let props = obj
                .get("properties")
                .and_then(Value::as_object)
                .unwrap_or_else(|| panic!("schema properties for {} must be an object", tool.name));
            if let Some(req) = obj.get("required") {
                let arr = req.as_array().unwrap_or_else(|| {
                    panic!("schema required for {} must be an array", tool.name)
                });
                for item in arr {
                    let key = item.as_str().unwrap_or_else(|| {
                        panic!("required entry for {} must be a string", tool.name)
                    });
                    assert!(
                        props.contains_key(key),
                        "required field {key:?} missing from properties of {}",
                        tool.name
                    );
                }
            }
        }
    }

    #[test]
    fn select_app_files_and_configured_mounts() {
        let mut files = HashMap::new();
        files.insert("app.tsx".to_owned(), "export default 1".to_owned());
        files.insert("styles.css".to_owned(), "body{}".to_owned());

        assert!(select_app_files(&files, &[], true).unwrap().is_empty());
        assert_eq!(select_app_files(&files, &[], false).unwrap().len(), 2);
        let one = select_app_files(&files, &["app.tsx".to_owned()], false).unwrap();
        assert_eq!(one.len(), 1);
        assert_eq!(
            one.get("app.tsx").map(String::as_str),
            Some("export default 1")
        );
        assert!(select_app_files(&files, &["missing.ts".to_owned()], false).is_err());

        let mut mounts = Mounts::new();
        mounts.insert("photos".to_owned(), "/Users/me/Photos".to_owned());
        mounts.insert("empty".to_owned(), "   ".to_owned());
        mounts.insert("docs".to_owned(), "/Users/me/Docs".to_owned());
        assert_eq!(configured_mounts(&mounts), vec!["docs", "photos"]);
    }

    #[test]
    fn validate_custom_app_sql_input_cases() {
        let empty = CustomAppSqlIn {
            slug: "a".into(),
            query: "   ".into(),
            params: vec![],
            statements: vec![],
        };
        assert!(validate_custom_app_sql_input(&empty).is_err());

        let single = CustomAppSqlIn {
            slug: "a".into(),
            query: "SELECT 1".into(),
            params: vec![],
            statements: vec![],
        };
        assert!(!validate_custom_app_sql_input(&single).unwrap());

        let batch = CustomAppSqlIn {
            slug: "a".into(),
            query: String::new(),
            params: vec![],
            statements: vec![SqlStatement {
                query: "SELECT 1".into(),
                params: vec![],
            }],
        };
        assert!(validate_custom_app_sql_input(&batch).unwrap());

        let both = CustomAppSqlIn {
            slug: "a".into(),
            query: "SELECT 1".into(),
            params: vec![],
            statements: vec![SqlStatement {
                query: "SELECT 2".into(),
                params: vec![],
            }],
        };
        assert!(validate_custom_app_sql_input(&both).is_err());

        let batch_with_params = CustomAppSqlIn {
            slug: "a".into(),
            query: String::new(),
            params: vec![json!(1)],
            statements: vec![SqlStatement {
                query: "SELECT ?".into(),
                params: vec![],
            }],
        };
        assert!(validate_custom_app_sql_input(&batch_with_params).is_err());
    }

    #[test]
    fn http_redaction_and_secret_ref_detection() {
        assert!(is_pure_var_placeholder("{{ api_token }}"));
        assert!(!is_pure_var_placeholder("Bearer {{ api_token }}"));
        assert_eq!(redact_secret_value("{{ tok }}"), "{{ tok }}");
        assert_eq!(redact_secret_value("sk-live-123"), REDACTED_VALUE);

        assert_eq!(
            redact_url("https://user:s3cr3t@api.example.com/v1?api_key=abc&page=2"),
            "https://user:%5Bredacted%5D@api.example.com/v1?api_key=%5Bredacted%5D&page=2"
        );

        let auth = HttpAuthConfig {
            kind: AUTH_BEARER.into(),
            token: "{{secret:github}}".into(),
            ..Default::default()
        };
        assert!(contains_secret_ref(
            "https://example.com",
            "",
            &[],
            &[],
            &[],
            &auth
        ));
        assert!(!contains_secret_ref(
            "https://{{host}}/items",
            "",
            &[],
            &[],
            &[],
            &HttpAuthConfig::default()
        ));
    }

    #[test]
    fn http_inheritance_and_interpolation() {
        let now = Utc::now();
        let ws_id = Uuid::new_v4();
        let folder_id = Uuid::new_v4();
        let ws = HttpWorkspace {
            id: ws_id,
            name: "API".into(),
            description: String::new(),
            active_environment_id: None,
            default_auth: HttpAuthConfig {
                kind: AUTH_BEARER.into(),
                token: "ws-tok".into(),
                ..Default::default()
            },
            default_headers: vec![HttpKeyValue {
                key: "X-Base".into(),
                value: "1".into(),
                enabled: true,
            }],
            default_vars: vec![HttpEnvVar {
                key: "host".into(),
                value: "api.example.com".into(),
                secret_handle: String::new(),
                enabled: true,
            }],
            created_at: now,
            updated_at: now,
        };
        let folder = HttpFolder {
            id: folder_id,
            http_workspace_id: ws_id,
            parent_folder_id: None,
            name: "Users".into(),
            default_auth: HttpAuthConfig {
                kind: AUTH_INHERIT.into(),
                ..Default::default()
            },
            default_headers: vec![HttpKeyValue {
                key: "x-base".into(),
                value: "2".into(),
                enabled: true,
            }],
            sort_order: 0,
            created_at: now,
            updated_at: now,
        };
        let req = HttpRequest {
            id: Uuid::new_v4(),
            http_workspace_id: ws_id,
            folder_id: Some(folder_id),
            name: "List".into(),
            method: "GET".into(),
            url: "https://{{host}}/users".into(),
            params: vec![],
            headers: vec![],
            auth: HttpAuthConfig {
                kind: AUTH_INHERIT.into(),
                ..Default::default()
            },
            body_mode: BODY_NONE.into(),
            body: String::new(),
            body_form: vec![],
            timeout_ms: DEFAULT_HTTP_TIMEOUT_MS,
            follow_redirects: true,
            sort_order: 0,
            created_at: now,
            updated_at: now,
        };

        let (auth, hdrs) = resolve_inheritance(&ws, &[folder], &req);
        assert_eq!(auth.kind, AUTH_BEARER);
        assert_eq!(hdrs.len(), 1);
        assert_eq!(hdrs[0].value, "2");

        let vars = resolve_variables(&ws.default_vars, None, true);
        assert_eq!(
            interpolate_string("https://{{ host }}/users", &vars).unwrap(),
            "https://api.example.com/users"
        );
        assert!(interpolate_string("{{ secret:tok }}", &vars).is_err());
    }
}
