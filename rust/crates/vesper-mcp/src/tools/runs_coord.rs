//! Subagent and Space Coordinator tools — `agentapi/{subagent,coordinator}.go`.

use std::time::Duration;

use chrono::SecondsFormat;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::agentdef::{
    EXPLORER_AGENT, HELPER_AGENT, Resolved, explorer_on, subagents_on, valid_subagent_tier,
};
use vesper_harness::gocompat::go_quote;
use vesper_runner::agents::tokens::Caller;
use vesper_runner::chatmodels::{
    SubagentModelResult, SubagentTierRules, decode_subagent_tier_rules,
};
use vesper_runner::runs::coordinator::SpawnSpaceThreadInput;
use vesper_runner::runs::subagents::{subagent_spec, subagent_spec_for_job};
use vesper_runner::runs::toolpolicy::{ToolCheck, ToolDecision};
use vesper_runner::runs::{PURPOSE_SPACE_COORDINATOR, spec as decode_run_spec};
use vesper_runner::store::chat as qchat;
use vesper_runner::store::models::{Run, SubagentJob};
use vesper_runner::store::runner as qrunner;
use vesper_runner::store::runs as qruns;
use vesper_runner::store::subagent_jobs::{
    self as qsub, CreateSubagentJobParams, create_subagent_job, get_subagent_job,
};

use crate::error::McpError;
use crate::{Deps, ToolContext, ToolDef, ToolRegistry};

const SUBAGENT_POLL_INTERVAL: Duration = Duration::from_millis(100);
const MAX_SUBAGENT_BATCH: usize = 20;
const MAX_SUBAGENT_REASON: usize = 500;

/// Registers the Subagent and Space Coordinator MCP tools into `reg`.
pub fn register(reg: &mut ToolRegistry) {
    reg.register(ToolDef::new(
        "run_subagent",
        "Run a single in-turn explorer (read-only code search, fast tier default) or helper (self-contained task using your workspace permissions, without Vesper MCP tools; standard tier default) and wait for its short report. Set tier (`fast`, `standard`, or `deep`, capped at your own tier) when the task calls for faster or deeper reasoning. Pass `isolated: true` on a helper to run it in an ephemeral git worktree and 3-way synthesize its diff back cleanly. Each runs in a fresh isolated session with no access to your conversation, so make the prompt complete. For 2 or more independent subagents in parallel, use run_subagents instead.",
        run_subagent_schema(),
        false,
        run_subagent_tool,
    ));

    reg.register(ToolDef::new(
        "run_subagents",
        "Run multiple independent in-turn explorer or helper subagents in parallel in a single call (picking `tier`: `fast`, `standard`, or `deep` per task, capped at your own tier) and wait for all of their short reports. Always use this instead of separate run_subagent calls when launching 2 or more subagents (required for true parallelism on Antigravity, where separate MCP tool calls run sequentially). When a batch includes 2 or more helper subagents, each helper automatically runs in an ephemeral git worktree (unless `isolated: false` is set) and its edits are 3-way synthesized back into your checkout with diff stats and conflict patches if hunks collide. Tasks run concurrently up to the workspace's configured limit (extra tasks wait in the queue) and results return in input order without discarding completed jobs if one fails.",
        json!({
            "type": "object",
            "properties": {
                "tasks": {
                    "type": "array",
                    "description": "List of independent subagents to run in parallel (at least 1). Each runs in a fresh isolated session up to the workspace's concurrency limit; extra tasks wait in the queue.",
                    "items": run_subagent_schema()
                }
            },
            "required": ["tasks"],
            "additionalProperties": false
        }),
        false,
        run_subagents_tool,
    ));

    reg.register(ToolDef::new(
        "list_space_threads",
        "List child threads managed by this Space Coordinator with live status (working, waiting_on_you, ready_for_review, paused_budget, resolved), persona, tier, token spend vs. cap, branch/PR links, pending approval count, and taint status. Callable inside run_script.",
        json!({
            "type": "object",
            "properties": {
                "states": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Optional coordinator_state filter: working, waiting_on_you, ready_for_review, paused_budget, resolved"
                },
                "limit": {
                    "type": "integer",
                    "description": "Maximum child threads to return (default 50, max 100)"
                }
            },
            "additionalProperties": false
        }),
        true,
        list_space_threads_tool,
    ));

    reg.register(ToolDef::new(
        "read_thread_digest",
        "Read a compact structured digest for a thread in this Space (last outcome, changed files, branch/PR status, pending approvals, optional diff stats and clipped tail messages, and untrusted taint provenance) without loading its full transcript. Callable inside run_script.",
        json!({
            "type": "object",
            "properties": {
                "chat_id": {
                    "type": "string",
                    "format": "uuid",
                    "description": "UUID of the thread inside this Space to inspect"
                },
                "include_diff_stats": {
                    "type": "boolean",
                    "description": "Include current repository branch/commit/dirty stats for this thread"
                },
                "tail_messages": {
                    "type": "integer",
                    "description": "Optional number of most recent clipped messages to include (0–10, default 0)"
                }
            },
            "required": ["chat_id"],
            "additionalProperties": false
        }),
        true,
        read_thread_digest_tool,
    ));

    reg.register(ToolDef::new(
        "spawn_space_thread",
        "Spawn a new isolated child chat thread inside this Space with a self-contained task brief, optional persona override (defaulting to the Space's persona), optional repo, execution tier (auto/fast/standard/deep), and optional token budget cap. Enforces coordinator_max_parallel.",
        json!({
            "type": "object",
            "properties": {
                "title": {
                    "type": "string",
                    "description": "Short, descriptive title for the new child thread (1–200 characters)"
                },
                "brief": {
                    "type": "string",
                    "description": "Self-contained task brief with explicit files, goals, and done criteria (1–12000 characters)"
                },
                "persona_id": {
                    "type": "string",
                    "format": "uuid",
                    "description": "Optional persona UUID for the child thread (defaults to the Space's persona)"
                },
                "persona": {
                    "type": "string",
                    "description": "Optional persona name for the child thread (defaults to the Space's persona)"
                },
                "repo": {
                    "type": "string",
                    "description": "Optional repository URL or saved short name; defaults to the Space's repos when the persona can code"
                },
                "no_repo": {
                    "type": "boolean",
                    "description": "Skip attaching Space repositories for a non-coding or research child thread"
                },
                "tier": {
                    "type": "string",
                    "description": "Execution tier: auto, fast, standard, or deep (defaults to the Space's coordinator_default_tier)"
                },
                "token_budget_cap": {
                    "type": "integer",
                    "description": "Optional per-thread soft token budget cap overriding the Space default"
                }
            },
            "required": ["title", "brief"],
            "additionalProperties": false
        }),
        false,
        spawn_space_thread_tool,
    ));

    reg.register(ToolDef::new(
        "steer_space_thread",
        "Send follow-up guidance to an active or idle child thread managed by this Space Coordinator. Cannot approve gated actions or override budget pauses.",
        json!({
            "type": "object",
            "properties": {
                "chat_id": {
                    "type": "string",
                    "format": "uuid",
                    "description": "UUID of the child thread to guide"
                },
                "message": {
                    "type": "string",
                    "description": "Follow-up guidance for the child thread; cannot approve gated actions or override budget pauses"
                }
            },
            "required": ["chat_id", "message"],
            "additionalProperties": false
        }),
        false,
        steer_space_thread_tool,
    ));

    reg.register(ToolDef::new(
        "update_space_thread_state",
        "Mark a reviewed child thread 'resolved' or 'ready_for_review' with an optional resolution note. Refuses while approvals or budget pauses are unresolved.",
        json!({
            "type": "object",
            "properties": {
                "chat_id": {
                    "type": "string",
                    "format": "uuid",
                    "description": "UUID of the child thread to update"
                },
                "state": {
                    "type": "string",
                    "description": "Target state: 'resolved' or 'ready_for_review'"
                },
                "resolution_note": {
                    "type": "string",
                    "description": "Optional short note summarizing the outcome"
                }
            },
            "required": ["chat_id", "state"],
            "additionalProperties": false
        }),
        false,
        update_space_thread_state_tool,
    ));

    reg.register(ToolDef::new(
        "propose_space_memory",
        "Stage a durable Space-level convention, decision, or preference as a Space memory proposal for the person to approve or reject in Needs You / the Space Hub.",
        json!({
            "type": "object",
            "properties": {
                "title": {
                    "type": "string",
                    "description": "Short title for the durable Space convention or decision (1–160 characters)"
                },
                "fact": {
                    "type": "string",
                    "description": "The durable Space convention, architecture note, or preference to remember (1–4000 characters)"
                },
                "why": {
                    "type": "string",
                    "description": "Brief explanation of why this belongs in Space memory (up to 1000 characters)"
                }
            },
            "required": ["title", "fact"],
            "additionalProperties": false
        }),
        false,
        propose_space_memory_tool,
    ));
}

fn run_subagent_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "type": {
                "type": "string",
                "description": "Subagent type: explorer (read-only code search, defaults to fast tier) or helper (self-contained task using the parent run's workspace permissions, defaults to standard tier)."
            },
            "tier": {
                "type": "string",
                "description": "Optional model tier within the parent's harness, capped at the parent's own tier: fast (search, reading, summaries, mechanical edits, running tests), standard (well-scoped implementation, bug fixes, tests, routine review), or deep (tricky debugging, subtle concurrency/security/architecture review, ambiguous multi-file design). Omit for the default (fast for explorer, standard for helper)."
            },
            "role": {
                "type": "string",
                "description": "Short role label (2-5 words), e.g. Codebase Researcher."
            },
            "reason": {
                "type": "string",
                "description": "One short sentence explaining why you are spawning this subagent and why this tier fits (shown in the decision tree)."
            },
            "prompt": {
                "type": "string",
                "description": "Clear, self-contained instructions. Subagents cannot ask follow-up questions."
            },
            "isolated": {
                "type": "boolean",
                "description": "For helper subagents: run in an ephemeral git worktree and 3-way synthesize changes back into the parent checkout. Defaults to true automatically when running 2+ helpers in a run_subagents batch, and false for a single helper or explorer."
            }
        },
        "required": ["type", "prompt"],
        "additionalProperties": false
    })
}

fn parse_args<T: DeserializeOwned + Default>(args: Value) -> Result<T, McpError> {
    if args.is_null() {
        return Ok(T::default());
    }
    serde_json::from_value(args).map_err(McpError::from)
}

fn clip_runes(s: &str, max_runes: usize) -> String {
    if max_runes == 0 || s.chars().count() <= max_runes {
        return s.to_owned();
    }
    s.chars().take(max_runes).collect()
}

// ---------------------------------------------------------------------------
// Subagent tools (`server/internal/agentapi/subagent.go`)
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
struct RunSubagentIn {
    #[serde(rename = "type", default)]
    agent_type: String,
    #[serde(default)]
    tier: String,
    #[serde(default)]
    role: String,
    #[serde(default)]
    reason: String,
    #[serde(default)]
    prompt: String,
    #[serde(default)]
    isolated: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
struct RunSubagentsIn {
    #[serde(default)]
    tasks: Vec<RunSubagentIn>,
}

struct ValidatedSubagentTask {
    agent_type: String,
    tier: String,
    role: String,
    reason: String,
    prompt: String,
    isolated: Option<bool>,
}

async fn load_subagent_run(
    ctx: &ToolContext,
    tool_name: &str,
) -> Result<(Run, Resolved), McpError> {
    let Some(run_id) = ctx.caller.run_id else {
        return Err(McpError::conflict(format!(
            "{tool_name} requires a running turn"
        )));
    };
    let run = qruns::get_run(&ctx.deps.pool, run_id, ctx.caller.agent.workspace_id)
        .await?
        .ok_or_else(|| McpError::not_found("run not found"))?;
    if run.state != "running" {
        return Err(McpError::conflict("run is not running"));
    }
    let spec = decode_run_spec(&run)
        .map_err(|_| McpError::App(AppError::invalid("spec", "invalid run spec")))?;
    if !subagents_on(&spec) {
        return Err(McpError::conflict("subagents are disabled for this run"));
    }
    Ok((run, spec))
}

fn validate_subagent_task(
    spec: &Resolved,
    input: &RunSubagentIn,
    field_prefix: &str,
) -> Result<ValidatedSubagentTask, McpError> {
    let agent_type = input.agent_type.trim().to_owned();
    let tier = input.tier.trim().to_lowercase();
    let role = input.role.trim().to_owned();
    let reason = clip_runes(input.reason.trim(), MAX_SUBAGENT_REASON);
    let prompt = input.prompt.trim().to_owned();

    if prompt.is_empty() {
        return Err(McpError::App(AppError::invalid(
            format!("{field_prefix}prompt"),
            "prompt is required",
        )));
    }
    match agent_type.as_str() {
        EXPLORER_AGENT => {
            if !explorer_on(spec) {
                return Err(McpError::App(AppError::invalid(
                    format!("{field_prefix}type"),
                    "explorer subagent is disabled for this run",
                )));
            }
        }
        HELPER_AGENT => {}
        other => {
            return Err(McpError::App(AppError::invalid(
                format!("{field_prefix}type"),
                format!(
                    "unknown subagent type {}; want explorer or helper",
                    go_quote(other)
                ),
            )));
        }
    }
    if !tier.is_empty() && !valid_subagent_tier(&tier) {
        return Err(McpError::App(AppError::invalid(
            format!("{field_prefix}tier"),
            format!(
                "unknown subagent tier {}; want fast, standard, or deep",
                go_quote(&tier)
            ),
        )));
    }
    Ok(ValidatedSubagentTask {
        agent_type,
        tier,
        role,
        reason,
        prompt,
        isolated: input.isolated,
    })
}

async fn resolve_subagent_model(
    ctx: &ToolContext,
    ws: Uuid,
    spec: &Resolved,
    agent_type: &str,
    tier: &str,
) -> (SubagentModelResult, String) {
    let mut rules = SubagentTierRules::default();
    if let Ok(Some(cfg)) = qrunner::workspace_runner_settings(&ctx.deps.pool, ws).await {
        if !cfg.subagent_tier_routing
            && let Ok(sub) = subagent_spec(spec, agent_type)
        {
            return (
                SubagentModelResult {
                    tier: String::new(),
                    model: sub.model.clone(),
                    effort: sub.option("effort").to_owned(),
                },
                String::new(),
            );
        }
        if let Ok(raw) = serde_json::to_vec(&cfg.subagent_tier_models) {
            rules = decode_subagent_tier_rules(&raw);
        }
    }
    let cat = ctx.deps.runs.chat_catalog();
    let mut conn = ctx.deps.pool.acquire().await.ok();
    let sel = cat
        .resolve_subagent(conn.as_deref_mut(), ws, spec, agent_type, tier, &rules)
        .await;
    (sel, tier.to_owned())
}

async fn emit_subagent_queued_event(pool: &PgPool, j: &SubagentJob, batch_size: usize) {
    let mut pl = Map::new();
    pl.insert("state".into(), json!("subagent_queued"));
    pl.insert("subagent".into(), json!(true));
    pl.insert("subagent_id".into(), json!(j.id.to_string()));
    pl.insert("subagent_type".into(), json!(j.agent_type));
    pl.insert(
        "created_at".into(),
        json!(j.created_at.to_rfc3339_opts(SecondsFormat::AutoSi, true)),
    );
    if !j.role.is_empty() {
        pl.insert("subagent_role".into(), json!(j.role));
    }
    if !j.reason.is_empty() {
        pl.insert("reason".into(), json!(j.reason));
    }
    if !j.requested_tier.is_empty() {
        pl.insert("requested_tier".into(), json!(j.requested_tier));
    }
    if !j.tier.is_empty() {
        pl.insert("subagent_tier".into(), json!(j.tier));
    }
    if !j.model.is_empty() {
        pl.insert("subagent_model".into(), json!(j.model));
    }
    if !j.effort.is_empty() {
        pl.insert("subagent_effort".into(), json!(j.effort));
    }
    if let Some(batch_id) = j.batch_id {
        pl.insert("batch_id".into(), json!(batch_id.to_string()));
    }
    if batch_size > 1 {
        pl.insert("batch_size".into(), json!(batch_size));
    }
    if j.isolated {
        pl.insert("isolated".into(), json!(true));
    }
    let _ = qruns::add_run_event(pool, j.run_id, "lifecycle", &Value::Object(pl)).await;
}

fn subagent_result_map(j: &SubagentJob) -> Map<String, Value> {
    let mut out = Map::new();
    out.insert("job_id".into(), json!(j.id.to_string()));
    out.insert("type".into(), json!(j.agent_type));
    out.insert("role".into(), json!(j.role));
    out.insert("tool_calls".into(), json!(j.tool_calls));
    out.insert("input_tokens".into(), json!(j.input_tokens));
    out.insert("output_tokens".into(), json!(j.output_tokens));
    if !j.reason.is_empty() {
        out.insert("reason".into(), json!(j.reason));
    }
    if !j.requested_tier.is_empty() {
        out.insert("requested_tier".into(), json!(j.requested_tier));
    }
    if !j.tier.is_empty() {
        out.insert("tier".into(), json!(j.tier));
    }
    if !j.model.is_empty() {
        out.insert("model".into(), json!(j.model));
    }
    if !j.effort.is_empty() {
        out.insert("effort".into(), json!(j.effort));
    }
    if j.isolated {
        out.insert("isolated".into(), json!(true));
    }
    if !j.merge_status.is_empty() {
        out.insert("merge_status".into(), json!(j.merge_status));
        out.insert("files_changed".into(), json!(j.files_changed));
        out.insert("lines_added".into(), json!(j.lines_added));
        out.insert("lines_removed".into(), json!(j.lines_removed));
    }
    if let Ok(conflicts) = serde_json::from_value::<Vec<String>>(j.conflict_files.clone())
        && !conflicts.is_empty()
    {
        out.insert("conflict_files".into(), json!(conflicts));
    }
    if j.merge_status == "conflict" && !j.diff_patch.is_empty() {
        out.insert("diff_patch".into(), json!(j.diff_patch));
    }
    out
}

async fn run_subagent_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: RunSubagentIn = parse_args(args)?;
    let (run, spec) = load_subagent_run(&ctx, "run_subagent").await?;
    let task = validate_subagent_task(&spec, &input, "")?;
    let (sel, req_tier) = resolve_subagent_model(
        &ctx,
        ctx.caller.agent.workspace_id,
        &spec,
        &task.agent_type,
        &task.tier,
    )
    .await;

    let isolated = task.agent_type == HELPER_AGENT && task.isolated == Some(true);
    let job = create_subagent_job(
        &ctx.deps.pool,
        &CreateSubagentJobParams {
            run_id: run.id,
            agent_type: task.agent_type,
            role: task.role,
            prompt: task.prompt,
            tier: sel.tier,
            model: sel.model,
            effort: sel.effort,
            requested_tier: req_tier,
            reason: task.reason,
            batch_id: None,
            isolated,
        },
    )
    .await?
    .ok_or_else(|| McpError::internal("failed to create subagent job"))?;

    emit_subagent_queued_event(&ctx.deps.pool, &job, 1).await;

    let poll_interval = ctx.deps.runs.poll.unwrap_or(SUBAGENT_POLL_INTERVAL);
    loop {
        let j = get_subagent_job(&ctx.deps.pool, job.id)
            .await?
            .ok_or_else(|| McpError::not_found("subagent job not found"))?;
        match j.status.as_str() {
            "completed" => {
                let mut out = subagent_result_map(&j);
                out.insert("result".into(), json!(j.result_text));
                return Ok(Value::Object(out));
            }
            "failed" | "canceled" => {
                let msg = if j.error.is_empty() {
                    format!("subagent {}", j.status)
                } else {
                    j.error
                };
                return Err(McpError::conflict(format!(
                    "subagent {}: {}",
                    j.status, msg
                )));
            }
            _ => {}
        }
        tokio::time::sleep(poll_interval).await;
    }
}

async fn run_subagents_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: RunSubagentsIn = parse_args(args)?;
    let (run, spec) = load_subagent_run(&ctx, "run_subagents").await?;
    if input.tasks.is_empty() {
        return Err(McpError::App(AppError::invalid(
            "tasks",
            "at least one task is required",
        )));
    }
    if input.tasks.len() > MAX_SUBAGENT_BATCH {
        return Err(McpError::App(AppError::invalid(
            "tasks",
            format!("at most {MAX_SUBAGENT_BATCH} tasks per batch"),
        )));
    }

    // Validate every task before resolving models or inserting any jobs so a
    // malformed batch creates zero rows.
    let mut valid = Vec::with_capacity(input.tasks.len());
    let mut helper_count = 0usize;
    for (i, task) in input.tasks.iter().enumerate() {
        let vt = validate_subagent_task(&spec, task, &format!("tasks[{i}]."))?;
        if vt.agent_type == HELPER_AGENT {
            helper_count += 1;
        }
        valid.push(vt);
    }

    let batch_id = Uuid::new_v4();
    let mut validated = Vec::with_capacity(valid.len());
    for task in valid {
        let (sel, req_tier) = resolve_subagent_model(
            &ctx,
            ctx.caller.agent.workspace_id,
            &spec,
            &task.agent_type,
            &task.tier,
        )
        .await;
        let isolated = if task.agent_type == HELPER_AGENT {
            task.isolated.unwrap_or(helper_count >= 2)
        } else {
            false
        };
        validated.push(CreateSubagentJobParams {
            run_id: run.id,
            agent_type: task.agent_type,
            role: task.role,
            prompt: task.prompt,
            tier: sel.tier,
            model: sel.model,
            effort: sel.effort,
            requested_tier: req_tier,
            reason: task.reason,
            batch_id: Some(batch_id),
            isolated,
        });
    }

    // Enqueue all jobs up front so the worker claims and runs them concurrently.
    let batch_size = validated.len();
    let mut jobs = Vec::with_capacity(batch_size);
    for params in &validated {
        let job = create_subagent_job(&ctx.deps.pool, params)
            .await?
            .ok_or_else(|| McpError::internal("failed to create subagent job"))?;
        emit_subagent_queued_event(&ctx.deps.pool, &job, batch_size).await;
        jobs.push(job);
    }

    let mut results: Vec<Option<Value>> = vec![None; jobs.len()];
    let mut remaining = jobs.len();
    let poll_interval = ctx.deps.runs.poll.unwrap_or(SUBAGENT_POLL_INTERVAL);

    loop {
        for (i, job) in jobs.iter().enumerate() {
            if results[i].is_some() {
                continue;
            }
            let j = get_subagent_job(&ctx.deps.pool, job.id)
                .await?
                .ok_or_else(|| McpError::not_found("subagent job not found"))?;
            match j.status.as_str() {
                "completed" => {
                    let mut out = subagent_result_map(&j);
                    out.insert("index".into(), json!(i));
                    out.insert("status".into(), json!(j.status));
                    out.insert("result".into(), json!(j.result_text));
                    results[i] = Some(Value::Object(out));
                    remaining -= 1;
                }
                "failed" | "canceled" => {
                    let msg = if j.error.is_empty() {
                        format!("subagent {}", j.status)
                    } else {
                        j.error.clone()
                    };
                    let mut out = subagent_result_map(&j);
                    out.insert("index".into(), json!(i));
                    out.insert("status".into(), json!(j.status));
                    out.insert("error".into(), json!(msg));
                    results[i] = Some(Value::Object(out));
                    remaining -= 1;
                }
                _ => {}
            }
        }
        if remaining == 0 {
            let ordered: Vec<Value> = results.into_iter().flatten().collect();
            return Ok(json!({ "results": ordered }));
        }
        tokio::time::sleep(poll_interval).await;
    }
}

/// Evaluates a PreToolUse hook check for an active in-turn subagent job
/// (`checkSubagentJobPolicy` in `server/internal/agentapi/subagent.go`).
pub async fn check_subagent_job_policy(
    deps: &Deps,
    caller: &Caller,
    raw_job_id: &str,
    check: &ToolCheck,
) -> Result<ToolDecision, McpError> {
    let deny = ToolDecision::deny;
    let Some(run_id) = caller.run_id else {
        return Ok(deny("Tool policy requires a run-scoped token"));
    };
    let Ok(job_id) = Uuid::parse_str(raw_job_id.trim()) else {
        return Ok(deny("Invalid subagent job id"));
    };
    let Some(job) = qsub::get_subagent_job(&deps.pool, job_id).await? else {
        return Ok(deny("Subagent job is not active"));
    };
    if job.run_id != run_id || job.status != "running" {
        return Ok(deny("Subagent job is not running"));
    }
    let Some(run) = qruns::get_run(&deps.pool, run_id, caller.agent.workspace_id).await? else {
        return Ok(deny("Run not found"));
    };
    let Ok(parent_spec) = decode_run_spec(&run) else {
        return Ok(deny("Invalid parent run spec"));
    };
    let Ok(sub_spec) =
        subagent_spec_for_job(&parent_spec, &job.agent_type, &job.model, &job.effort)
    else {
        return Ok(deny("Invalid subagent type"));
    };
    Ok(deps
        .runs
        .check_tool_with_spec(caller, &sub_spec, check)
        .await?)
}

// ---------------------------------------------------------------------------
// Space Coordinator tools (`server/internal/agentapi/coordinator.go`)
// ---------------------------------------------------------------------------

struct CoordinatorScope {
    chat_id: Uuid,
    user_id: Uuid,
    space_id: Uuid,
}

async fn coordinator_scope(ctx: &ToolContext, tool: &str) -> Result<CoordinatorScope, McpError> {
    let refuse = || {
        McpError::conflict(format!(
            "{tool} is only available inside a Space Coordinator run"
        ))
    };
    let Some(run_id) = ctx.caller.run_id else {
        return Err(refuse());
    };
    let run = qruns::get_run(&ctx.deps.pool, run_id, ctx.caller.agent.workspace_id)
        .await?
        .ok_or_else(|| McpError::not_found("run not found"))?;
    if run.purpose != PURPOSE_SPACE_COORDINATOR {
        return Err(refuse());
    }
    let chat = qchat::chat_session_for_run(&ctx.deps.pool, Some(run_id))
        .await?
        .ok_or_else(|| McpError::conflict("this chat run is no longer attached to a chat"))?;
    let Some(space_id) = chat.space_id else {
        return Err(McpError::conflict(format!(
            "{tool} requires a Space Coordinator chat attached to a space"
        )));
    };
    Ok(CoordinatorScope {
        chat_id: chat.id,
        user_id: chat.created_by,
        space_id,
    })
}

fn require_chat_id(chat_id: Option<Uuid>) -> Result<Uuid, McpError> {
    chat_id
        .filter(|id| !id.is_nil())
        .ok_or_else(|| McpError::App(AppError::invalid("chat_id", "is required")))
}

#[derive(Debug, Default, Deserialize)]
struct ListSpaceThreadsIn {
    #[serde(default)]
    states: Vec<String>,
    #[serde(default)]
    limit: i32,
}

async fn list_space_threads_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: ListSpaceThreadsIn = parse_args(args)?;
    let scope = coordinator_scope(&ctx, "list_space_threads").await?;
    let res = ctx
        .deps
        .runs
        .list_space_threads(
            ctx.caller.agent.workspace_id,
            scope.user_id,
            scope.space_id,
            &input.states,
            input.limit,
        )
        .await?;
    Ok(serde_json::to_value(res)?)
}

#[derive(Debug, Default, Deserialize)]
struct ReadThreadDigestIn {
    #[serde(default)]
    chat_id: Option<Uuid>,
    #[serde(default)]
    include_diff_stats: bool,
    #[serde(default)]
    tail_messages: i32,
}

async fn read_thread_digest_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: ReadThreadDigestIn = parse_args(args)?;
    let scope = coordinator_scope(&ctx, "read_thread_digest").await?;
    let chat_id = require_chat_id(input.chat_id)?;
    let res = ctx
        .deps
        .runs
        .read_thread_digest(
            ctx.caller.agent.workspace_id,
            scope.user_id,
            scope.space_id,
            chat_id,
            input.include_diff_stats,
            input.tail_messages,
        )
        .await?;
    Ok(serde_json::to_value(res)?)
}

#[derive(Debug, Default, Deserialize)]
struct SpawnSpaceThreadIn {
    #[serde(default)]
    title: String,
    #[serde(default)]
    brief: String,
    #[serde(default)]
    persona_id: Option<Uuid>,
    #[serde(default)]
    persona: String,
    #[serde(default)]
    repo: String,
    #[serde(default)]
    no_repo: bool,
    #[serde(default)]
    tier: String,
    #[serde(default)]
    token_budget_cap: Option<i64>,
}

async fn spawn_space_thread_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: SpawnSpaceThreadIn = parse_args(args)?;
    let scope = coordinator_scope(&ctx, "spawn_space_thread").await?;
    let res = ctx
        .deps
        .runs
        .spawn_space_thread(
            ctx.caller.agent.workspace_id,
            scope.user_id,
            scope.chat_id,
            SpawnSpaceThreadInput {
                title: input.title,
                brief: input.brief,
                persona_id: input.persona_id,
                persona: input.persona,
                repo: input.repo,
                no_repo: input.no_repo,
                tier: input.tier,
                token_budget_cap: input.token_budget_cap,
            },
        )
        .await?;
    Ok(serde_json::to_value(res)?)
}

#[derive(Debug, Default, Deserialize)]
struct SteerSpaceThreadIn {
    #[serde(default)]
    chat_id: Option<Uuid>,
    #[serde(default)]
    message: String,
}

async fn steer_space_thread_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: SteerSpaceThreadIn = parse_args(args)?;
    let scope = coordinator_scope(&ctx, "steer_space_thread").await?;
    let chat_id = require_chat_id(input.chat_id)?;
    let res = ctx
        .deps
        .runs
        .steer_space_thread(
            ctx.caller.agent.workspace_id,
            scope.user_id,
            scope.chat_id,
            chat_id,
            &input.message,
        )
        .await?;
    Ok(serde_json::to_value(res)?)
}

#[derive(Debug, Default, Deserialize)]
struct UpdateSpaceThreadStateIn {
    #[serde(default)]
    chat_id: Option<Uuid>,
    #[serde(default)]
    state: String,
    #[serde(default)]
    resolution_note: String,
}

async fn update_space_thread_state_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: UpdateSpaceThreadStateIn = parse_args(args)?;
    let scope = coordinator_scope(&ctx, "update_space_thread_state").await?;
    let chat_id = require_chat_id(input.chat_id)?;
    let updated = ctx
        .deps
        .runs
        .update_space_thread_state(
            ctx.caller.agent.workspace_id,
            scope.user_id,
            scope.chat_id,
            chat_id,
            &input.state,
            &input.resolution_note,
        )
        .await?;
    Ok(json!({
        "chat_id": updated.id,
        "coordinator_state": updated.coordinator_state,
        "resolution_note": updated.coordinator_resolution_note,
    }))
}

#[derive(Debug, Default, Deserialize)]
struct ProposeSpaceMemoryIn {
    #[serde(default)]
    title: String,
    #[serde(default)]
    fact: String,
    #[serde(default)]
    why: String,
}

async fn propose_space_memory_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: ProposeSpaceMemoryIn = parse_args(args)?;
    let scope = coordinator_scope(&ctx, "propose_space_memory").await?;
    let prop = ctx
        .deps
        .runs
        .propose_space_memory(
            ctx.caller.agent.workspace_id,
            scope.user_id,
            scope.chat_id,
            ctx.caller.run_id,
            &input.title,
            &input.fact,
            &input.why,
        )
        .await?;
    Ok(json!({
        "proposal_id": prop.id,
        "space_id": prop.space_id,
        "title": prop.title,
        "state": prop.state,
        "tell_the_person": format!(
            "Staged Space memory proposal '{}' for your review in Needs You / the Space Hub. It will be added to Space memory once you approve it.",
            prop.title
        ),
    }))
}
