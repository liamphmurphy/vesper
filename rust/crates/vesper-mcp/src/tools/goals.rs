//! Goal mode MCP tools (`propose_goal`, `get_goal`, `report_progress`,
//! `declare_blocked`, `submit_goal_verdict`) and the Wisp tools
//! (`list_persona_tasks`, `sleep_persona_task`, `wake_persona_task`, `update_persona_task`) for standing goals.
//!
//! Exposed uniformly across every harness (Claude Code, Codex, Antigravity, and
//! local Ollama/MLX models).

use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;
use vesper_runner::runs::goals::{
    CriterionVerdict, GoalCriterion, GoalPauseOption, GoalProgressReport, GoalProposalInput,
    GoalVerdictSubmission, StandingGoalInput, WakeSourceInput,
};
use vesper_runner::runs::wisp_edits::WispContractUpdateInput;
use vesper_runner::store::goal_wakes::{GOAL_LIFETIME_STANDING, wisps_enabled};

use super::{ToolContext, ToolDef, ToolRegistry, require_chat};
use crate::error::McpError;

pub fn register(reg: &mut ToolRegistry) {
    let wake_sources = json!({
        "type": "array",
        "description": "Standing: what wakes it. A schedule (frequency daily|weekly|monthly|cron with at_time 'HH:MM', timezone, weekdays 0=Sunday, month_day, cron), an interval (interval_sec >= 300), or a trigger (trigger_kind with the same filter keys a workflow trigger of that kind takes, e.g. pr_event {event_type: 'ci_failed', repo_contains: 'acme/'}).",
        "items": {
            "type": "object",
            "properties": {
                "kind": { "type": "string", "enum": ["schedule", "interval", "trigger"] },
                "label": { "type": "string" },
                "frequency": { "type": "string", "enum": ["daily", "weekly", "monthly", "cron"] },
                "weekdays": { "type": "array", "items": { "type": "integer", "minimum": 0, "maximum": 6 } },
                "month_day": { "type": "integer", "minimum": 1, "maximum": 31 },
                "at_time": { "type": "string" },
                "timezone": { "type": "string", "description": "IANA time zone, e.g. America/Los_Angeles" },
                "cron": { "type": "string" },
                "interval_sec": { "type": "integer", "minimum": 300 },
                "trigger_kind": {
                    "type": "string",
                    "enum": ["recording_finished", "calendar_upcoming", "calendar_ended", "mail_matched", "pr_event", "knowledge_updated"]
                },
                "filter": { "type": "object", "additionalProperties": { "type": "string" } }
            },
            "required": ["kind"]
        }
    });
    reg.register(ToolDef::new(
        "propose_goal",
        "Suggest a Goal mode run (mode='suggestion') or open a pre-filled Goal contract card (mode='contract') for the person to review and start. For bounded goals, use only when a task has a checkable end state AND likely needs 3+ turns (or immediately with mode='contract' when the person says 'keep going until it's done'). For an explicit request for an ongoing background errand or watch, use lifetime='standing' only after list_persona_tasks returns enabled=true. Include instructions for each check, wake_sources and a notify_policy. Never starts the run on its own.",
        json!({
            "type": "object",
            "properties": {
                "mode": {
                    "type": "string",
                    "enum": ["suggestion", "contract"],
                    "description": "'suggestion' posts a lightweight inline suggestion card; 'contract' opens the full editable Goal contract card directly."
                },
                "title": {
                    "type": "string",
                    "description": "Short imperative goal title (<=72 chars)"
                },
                "criteria": {
                    "type": "array",
                    "description": "Plain-language done criteria judged by the independent verifier",
                    "items": {
                        "type": "object",
                        "properties": {
                            "id": { "type": "string" },
                            "text": { "type": "string" },
                            "source": { "type": "string", "description": "Where the criterion came from (e.g. 'your message', 'Go test suite', 'Space PR gates')" }
                        },
                        "required": ["text"]
                    }
                },
                "verifier_persona": {
                    "type": "string",
                    "description": "Optional verifier persona name (defaults to a cross-harness persona)"
                },
                "protected_paths": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Glob patterns flagged to the verifier if edited (defaults to ['tests/**', '.vesper/gates.yaml'])"
                },
                "max_iterations": { "type": "integer", "minimum": 1, "maximum": 100 },
                "max_tokens": { "type": "integer", "minimum": 10000 },
                "max_spend_usd": { "type": "number", "minimum": 0 },
                "max_wall_clock_sec": { "type": "integer", "minimum": 60 },
                "auto_continue_sec": { "type": "integer", "minimum": 0, "maximum": 3600 },
                "rationale_bullets": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "1-3 short bullets explaining why a Goal run fits this task"
                },
                "estimate_summary": {
                    "type": "string",
                    "description": "Short agent-effort estimate (e.g. 'Estimate: 5–9 iterations · $12–22 · ~3h')"
                },
                "explicit_user_request": {
                    "type": "boolean",
                    "description": "Set true when the person explicitly asked for a Goal run or said 'keep going until done'"
                },
                "one_shot_task":{"type":"boolean","description":"For one background check with no recurring sources. Requires Background Tasks enabled, notify_policy and owner review. Defaults to $1 total."},
                "lifetime": {
                    "type": "string",
                    "enum": ["bounded", "standing"],
                    "description": "'standing' for an ongoing Persona background task, available when list_persona_tasks returns enabled=true. Defaults to 'bounded'."
                },
                "character_svg": {
                    "type":"string", "description":"Optional standing errand character. Use the vesper-persona-character skill for a safe animated 64×64 SVG. Omit for the flame."
                },
                "instructions": {
                    "type": "string",
                    "description": "Standing: self-contained instructions for each wake. Preserve the person's scope, limits and exclusions. The title alone may omit them."
                },
                "placement": placement_schema(),
                "notify_policy": {
                    "type": "string",
                    "description": "Standing: when the person wants to hear about it, in their words (e.g. 'only if CI fails twice in a row')."
                },
                "budget_period": {
                    "type": "string",
                    "enum": ["total", "day", "week", "month"],
                    "description": "Standing: max_spend_usd applies per period (default 'week')."
                },
                "worker_speed": {
                    "type": "string",
                    "enum": ["fast", "standard"],
                    "description": "Standing: 'fast' runs each wake at low effort."
                },
                "wake_sources": wake_sources.clone(),
                "side_effects": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Standing: anything it may do outside Vesper (each still approval-gated)."
                },
                "needs_setup": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Standing: what the person must connect or set up first (e.g. 'connect Mail')."
                },
                "ambiguities": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Standing: what you had to guess, so the person can correct it on the card."
                }
            },
            "required": ["mode", "title"]
        }),
        false,
        propose_goal_tool,
    ));

    reg.register(ToolDef::new(
        "get_goal",
        "Inspect the active Goal run contract, per-criterion statuses and evidence, iteration history, remaining budget, and latest verifier brief for this chat.",
        json!({
            "type": "object",
            "properties": {},
            "additionalProperties": false
        }),
        true,
        get_goal_tool,
    ));

    reg.register(ToolDef::new(
        "report_progress",
        "Record structured worker progress for the current Goal iteration (what was completed, what remains, commands run, and checkpoint note) for the independent verifier and next fresh turn.",
        json!({
            "type": "object",
            "properties": {
                "completed": { "type": "array", "items": { "type": "string" } },
                "remaining": { "type": "array", "items": { "type": "string" } },
                "commands_run": { "type": "array", "items": { "type": "string" } },
                "checkpoint_note": { "type": "string" }
            }
        }),
        false,
        report_progress_tool,
    ));

    reg.register(ToolDef::new(
        "declare_blocked",
        "Pause the active Goal run into Needs You when genuinely blocked on a user decision, protected-path permission, or external dependency, instead of burning iterations.",
        json!({
            "type": "object",
            "properties": {
                "summary": { "type": "string", "description": "Clear explanation of the blocker" },
                "what_was_tried": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Short bullets summarizing what has already been attempted"
                },
                "options": {
                    "type": "array",
                    "description": "Concrete recovery options shown as clickable buttons on the Needs You card",
                    "items": {
                        "type": "object",
                        "properties": {
                            "id": { "type": "string" },
                            "action": {
                                "type": "string",
                                "enum": ["allow_protected_path", "extend_budget", "edit_criteria", "stop_and_draft_pr", "retry_now", "custom_reply"]
                            },
                            "label": { "type": "string" },
                            "detail": { "type": "string" },
                            "recommended": { "type": "boolean" },
                            "path": { "type": "string" }
                        },
                        "required": ["action", "label"]
                    }
                }
            },
            "required": ["summary"]
        }),
        false,
        declare_blocked_tool,
    ));

    reg.register(ToolDef::new(
        "submit_goal_verdict",
        "Verifier-only: submit the authoritative verdict for the current Goal iteration after independently inspecting the diff, tests, and integrity flags. For a standing goal (a Wisp), also give `verdict` and `summary`.",
        json!({
            "type": "object",
            "properties": {
                "criteria_results": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "id": { "type": "string" },
                            "status": { "type": "string", "enum": ["met", "in_progress", "unmet"] },
                            "evidence": { "type": "string" }
                        },
                        "required": ["id", "status", "evidence"]
                    }
                },
                "integrity_assessment": { "type": "string" },
                "done": {
                    "type": "boolean",
                    "description": "Bounded goals: true ONLY when every criterion is met and there are no unapproved integrity blockers. Standing goals use `verdict` instead."
                },
                "verdict": {
                    "type": "string",
                    "enum": ["quiet", "notify", "needs_you", "blocked", "done"],
                    "description": "Standing goals only (required there): quiet = nothing worth the person's attention; notify = something matches the ping policy; needs_you = a decision only they can make; blocked = the errand cannot proceed; done = its purpose is complete and it should stop for good."
                },
                "summary": {
                    "type": "string",
                    "description": "Standing goals: one or two plain sentences the person will read about this wake."
                },
                "next_brief": {
                    "type": "string",
                    "description": "Actionable brief for the worker's next fresh iteration when done is false."
                },
                "pause_options": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "id": { "type": "string" },
                            "action": { "type": "string" },
                            "label": { "type": "string" },
                            "detail": { "type": "string" },
                            "recommended": { "type": "boolean" },
                            "path": { "type": "string" }
                        },
                        "required": ["action", "label"]
                    }
                }
            },
            "required": []
        }),
        false,
        submit_goal_verdict_tool,
    ));

    reg.register(ToolDef::new(
        "list_persona_tasks",
        "Check whether Background Tasks are enabled and list the person's existing Persona background tasks (standing and one-shot goals), even when disabled. Each entry includes status, ping policy, budget and spend this period, quiet wakes held back, and last wake.",
        json!({
            "type": "object",
            "properties": {
                "include_finished": { "type": "boolean", "description": "Also list stopped and done background tasks" }
            },
            "additionalProperties": false
        }),
        true,
        list_persona_tasks_tool,
    ));

    reg.register(ToolDef::new(
        "sleep_persona_task",
        "Put one of the person's Persona background tasks to sleep when they ask: its wakes are skipped until it is woken. Nothing is lost; it keeps its contract.",
        json!({
            "type": "object",
            "properties": {
                "goal_id": { "type": "string", "description": "The task's goal id from list_persona_tasks" }
            },
            "required": ["goal_id"],
            "additionalProperties": false
        }),
        false,
        sleep_persona_task_tool,
    ));

    reg.register(ToolDef::new(
        "update_persona_task",
        "Draft a contract edit when the person explicitly asks to change an existing background task's thresholds, check instructions, wake sources, or ping policy. Call list_persona_tasks first and use its goal ID. The owner reviews the pending proposal in their Persona Stream before it takes effect.",
        json!({
            "type": "object",
            "properties": {
                "goal_id": { "type": "string", "description": "The task goal ID from list_persona_tasks" },
                "instructions": { "type": "string", "description": "Complete replacement check instructions, including thresholds, scope and exclusions" },
                "wake_sources": wake_sources,
                "placement": placement_schema(),
                "notify_policy": {
                    "description": "Replacement ping policy in the person's words",
                    "oneOf": [
                        { "type": "string" },
                        {
                            "type": "object",
                            "properties": { "text": { "type": "string" } },
                            "required": ["text"],
                            "additionalProperties": false
                        }
                    ]
                }
            },
            "required": ["goal_id"],
            "additionalProperties": false
        }),
        false,
        update_persona_task_tool,
    ));

    reg.register(ToolDef::new(
        "wake_persona_task",
        "When the person asks and list_persona_tasks returns enabled=true, wake one of their sleeping or paused background tasks back into its wake loop. With run_now or a note, it also runs a wake straight away carrying that note.",
        json!({
            "type": "object",
            "properties": {
                "goal_id": { "type": "string", "description": "The task's goal id from list_persona_tasks" },
                "run_now": { "type": "boolean" },
                "note": { "type": "string", "description": "A steering note for the wake, in the person's words" }
            },
            "required": ["goal_id"],
            "additionalProperties": false
        }),
        false,
        wake_persona_task_tool,
    ));
}

fn parse_args<T: for<'de> Deserialize<'de>>(args: Value) -> Result<T, McpError> {
    serde_json::from_value(args).map_err(|e| McpError::invalid(format!("invalid arguments: {e}")))
}

async fn require_wisps_enabled(ctx: &ToolContext, user_id: Uuid) -> Result<(), McpError> {
    if !wisps_enabled(&ctx.deps.pool, ctx.caller.agent.workspace_id, user_id).await? {
        return Err(McpError::forbidden(
            "wisps_disabled: Enable Background Tasks in Settings → Personal → Background Tasks.",
        ));
    }
    Ok(())
}

#[derive(Deserialize)]
struct ProposeGoalArgs {
    mode: String,
    title: String,
    #[serde(default)]
    criteria: Vec<ProposeCriterionArg>,
    #[serde(default)]
    verifier_persona: Option<String>,
    #[serde(default)]
    protected_paths: Option<Vec<String>>,
    #[serde(default)]
    max_iterations: Option<i32>,
    #[serde(default)]
    max_tokens: Option<i64>,
    #[serde(default)]
    max_spend_usd: Option<f64>,
    #[serde(default)]
    max_wall_clock_sec: Option<i32>,
    #[serde(default)]
    auto_continue_sec: Option<i32>,
    #[serde(default)]
    rationale_bullets: Vec<String>,
    #[serde(default)]
    estimate_summary: String,
    #[serde(default)]
    explicit_user_request: bool,
    #[serde(default)]
    lifetime: Option<String>,
    #[serde(default, alias = "one_shot_wisp")]
    one_shot_task: bool,
    #[serde(default)]
    placement: vesper_runner::store::placement::Placement,
    #[serde(default)]
    character_svg: Option<String>,
    #[serde(default)]
    instructions: String,
    #[serde(default)]
    notify_policy: Option<String>,
    #[serde(default)]
    budget_period: Option<String>,
    #[serde(default)]
    worker_speed: Option<String>,
    #[serde(default)]
    wake_sources: Vec<WakeSourceInput>,
    #[serde(default)]
    side_effects: Vec<String>,
    #[serde(default)]
    needs_setup: Vec<String>,
    #[serde(default)]
    ambiguities: Vec<String>,
}

#[derive(Deserialize)]
struct ProposeCriterionArg {
    #[serde(default)]
    id: String,
    text: String,
    #[serde(default)]
    source: String,
}

async fn propose_goal_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: ProposeGoalArgs = parse_args(args)?;
    let scope = require_chat(&ctx.deps, &ctx.caller).await?;
    if input.one_shot_task
        || input
            .lifetime
            .as_deref()
            .is_some_and(|lifetime| lifetime.trim().eq_ignore_ascii_case(GOAL_LIFETIME_STANDING))
    {
        require_wisps_enabled(&ctx, scope.user_id).await?;
    }
    let criteria = input
        .criteria
        .into_iter()
        .enumerate()
        .map(|(i, c)| GoalCriterion {
            id: if c.id.trim().is_empty() {
                format!("c{}", i + 1)
            } else {
                c.id
            },
            text: c.text,
            source: c.source,
            status: "pending".to_owned(),
            evidence: String::new(),
        })
        .collect();
    let proposal = ctx
        .deps
        .runs
        .propose_goal(
            ctx.caller.agent.workspace_id,
            scope.chat_id,
            None,
            scope.persona_id,
            GoalProposalInput {
                mode: input.mode,
                title: input.title,
                instructions: input.instructions,
                criteria,
                verifier_persona: input.verifier_persona,
                protected_paths: input.protected_paths,
                max_iterations: input.max_iterations,
                max_tokens: input.max_tokens,
                max_spend_usd: input.max_spend_usd,
                max_wall_clock_sec: input.max_wall_clock_sec,
                auto_continue_sec: input.auto_continue_sec,
                rationale_bullets: input.rationale_bullets,
                estimate_summary: input.estimate_summary,
                explicit_user_request: input.explicit_user_request,
                standing: StandingGoalInput {
                    placement: input.placement,
                    allow_host: false,
                    character_svg: input.character_svg,
                    surface: input
                        .one_shot_task
                        .then(|| "persona_task".to_owned()),
                    lifetime: if input.one_shot_task {
                        Some("bounded".into())
                    } else {
                        input.lifetime
                    },
                    notify_policy: input.notify_policy.map(Value::String),
                    budget_period: input.budget_period,
                    worker_speed: input.worker_speed,
                    source: Some("mcp".to_owned()),
                    wake_sources: input.wake_sources,
                    ..Default::default()
                },
                side_effects: input.side_effects,
                needs_setup: input.needs_setup,
                ambiguities: input.ambiguities,
            },
        )
        .await?;
    match proposal {
        Some(p) => Ok(json!({
            "staged": true,
            "proposal": p,
            "note": if p.draft_contract["lifetime"] == GOAL_LIFETIME_STANDING
                || matches!(
                    p.draft_contract["surface"].as_str(),
                    Some("persona_task" | "wisp")
                )
            {
                "Background task draft posted for review. Nothing is running. Only the person can release it."
            } else {
                "Goal card posted for the person. Wait for them to edit or press Start goal."
            }
        })),
        None => Ok(json!({
            "staged": false,
            "suppressed": true,
            "note": "Goal suggestions are muted for this chat; proceed as a normal turn."
        })),
    }
}

async fn get_goal_tool(ctx: ToolContext, _args: Value) -> Result<Value, McpError> {
    let scope = require_chat(&ctx.deps, &ctx.caller).await?;
    let state = ctx
        .deps
        .runs
        .get_goal_state_for_chat(ctx.caller.agent.workspace_id, scope.chat_id)
        .await?;
    serde_json::to_value(state).map_err(|e| McpError::internal(e.to_string()))
}

async fn report_progress_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let report: GoalProgressReport = parse_args(args)?;
    let scope = require_chat(&ctx.deps, &ctx.caller).await?;
    let iter = ctx
        .deps
        .runs
        .report_goal_progress(ctx.caller.agent.workspace_id, scope.chat_id, report)
        .await?;
    serde_json::to_value(iter).map_err(|e| McpError::internal(e.to_string()))
}

#[derive(Deserialize)]
struct DeclareBlockedArgs {
    summary: String,
    #[serde(default)]
    what_was_tried: Vec<String>,
    #[serde(default)]
    options: Vec<PauseOptionArg>,
}

#[derive(Deserialize)]
struct PauseOptionArg {
    #[serde(default)]
    id: String,
    action: String,
    label: String,
    #[serde(default)]
    detail: String,
    #[serde(default)]
    recommended: bool,
    #[serde(default)]
    path: Option<String>,
}

async fn declare_blocked_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: DeclareBlockedArgs = parse_args(args)?;
    let scope = require_chat(&ctx.deps, &ctx.caller).await?;
    let options = input
        .options
        .into_iter()
        .enumerate()
        .map(|(i, o)| GoalPauseOption {
            id: if o.id.trim().is_empty() {
                format!("opt{}", i + 1)
            } else {
                o.id
            },
            action: o.action,
            label: o.label,
            detail: o.detail,
            recommended: o.recommended,
            path: o.path,
        })
        .collect();
    let goal = ctx
        .deps
        .runs
        .declare_goal_blocked(
            ctx.caller.agent.workspace_id,
            scope.chat_id,
            &input.summary,
            &input.what_was_tried,
            options,
        )
        .await?;
    serde_json::to_value(goal).map_err(|e| McpError::internal(e.to_string()))
}

#[derive(Deserialize)]
struct SubmitVerdictArgs {
    #[serde(default)]
    criteria_results: Vec<CriterionVerdict>,
    #[serde(default)]
    integrity_assessment: String,
    #[serde(default)]
    done: bool,
    #[serde(default)]
    next_brief: String,
    #[serde(default)]
    pause_options: Vec<PauseOptionArg>,
    #[serde(default)]
    verdict: String,
    #[serde(default)]
    summary: String,
}

async fn submit_goal_verdict_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: SubmitVerdictArgs = parse_args(args)?;
    let scope = require_chat(&ctx.deps, &ctx.caller).await?;
    let pause_options = input
        .pause_options
        .into_iter()
        .enumerate()
        .map(|(i, o)| GoalPauseOption {
            id: if o.id.trim().is_empty() {
                format!("opt{}", i + 1)
            } else {
                o.id
            },
            action: o.action,
            label: o.label,
            detail: o.detail,
            recommended: o.recommended,
            path: o.path,
        })
        .collect();
    let iter = ctx
        .deps
        .runs
        .submit_goal_verdict(
            ctx.caller.agent.workspace_id,
            scope.chat_id,
            GoalVerdictSubmission {
                criteria_results: input.criteria_results,
                integrity_assessment: input.integrity_assessment,
                done: input.done,
                next_brief: input.next_brief,
                pause_options,
                verdict: input.verdict,
                summary: input.summary,
            },
        )
        .await?;
    serde_json::to_value(iter).map_err(|e| McpError::internal(e.to_string()))
}

#[derive(Deserialize)]
struct ListWispsArgs {
    #[serde(default)]
    include_finished: bool,
}

async fn list_persona_tasks_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: ListWispsArgs = parse_args(args)?;
    let scope = require_chat(&ctx.deps, &ctx.caller).await?;
    let workspace_id = ctx.caller.agent.workspace_id;
    let enabled = wisps_enabled(&ctx.deps.pool, workspace_id, scope.user_id).await?;
    let mut tasks = ctx
        .deps
        .runs
        .list_standing_goals(workspace_id, scope.user_id, input.include_finished)
        .await?;
    // Keep artwork out of model context.
    for goal in &mut tasks {
        goal.character_svg = None;
    }
    Ok(json!({ "enabled": enabled, "tasks": tasks }))
}

#[derive(Deserialize)]
struct WispArgs {
    goal_id: Uuid,
    #[serde(default)]
    run_now: bool,
    #[serde(default)]
    note: Option<String>,
}

/// A background task the chat's person owns; anyone else's is "not found".
async fn owned_wisp(ctx: &ToolContext, args: Value) -> Result<(WispArgs, Uuid), McpError> {
    let input: WispArgs = parse_args(args)?;
    let scope = require_chat(&ctx.deps, &ctx.caller).await?;
    let ws = ctx.caller.agent.workspace_id;
    let owned = ctx
        .deps
        .runs
        .list_standing_goals(ws, scope.user_id, true)
        .await?
        .iter()
        .any(|g| g.id == input.goal_id);
    if !owned {
        return Err(McpError::not_found("no such background task"));
    }
    Ok((input, scope.user_id))
}

async fn sleep_persona_task_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let (input, _) = owned_wisp(&ctx, args).await?;
    let ws = ctx.caller.agent.workspace_id;
    let goal = ctx.deps.runs.sleep_goal(ws, input.goal_id).await?;
    serde_json::to_value(goal).map_err(|e| McpError::internal(e.to_string()))
}

async fn update_persona_task_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    if !args.is_object() {
        return Err(McpError::invalid("expected a task contract edit object"));
    }
    let input: WispContractUpdateInput = parse_args(args)?;
    let scope = require_chat(&ctx.deps, &ctx.caller).await?;
    require_wisps_enabled(&ctx, scope.user_id).await?;
    let proposal = ctx
        .deps
        .runs
        .propose_wisp_contract_update(
            ctx.caller.agent.workspace_id,
            scope.user_id,
            scope.chat_id,
            scope.persona_id,
            input,
        )
        .await?;
    Ok(json!({ "staged": true, "proposal": proposal }))
}

async fn wake_persona_task_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let (input, user_id) = owned_wisp(&ctx, args).await?;
    require_wisps_enabled(&ctx, user_id).await?;
    let ws = ctx.caller.agent.workspace_id;
    let goal = ctx
        .deps
        .runs
        .wake_goal_now(ws, input.goal_id, input.run_now, input.note.as_deref())
        .await?;
    serde_json::to_value(goal).map_err(|e| McpError::internal(e.to_string()))
}

fn placement_schema() -> Value {
    json!({"type":"object","additionalProperties":false,"required":["mode"],
    "description":"For Persona background tasks, call list_runners for IDs, OS, labels and isolation. Automatic inherits defaults. Prefer allows any eligible fallback. Require waits for a match. Placement never authorizes host access. The owner must explicitly select host during review.",
    "properties":{"mode":{"type":"string","enum":["automatic","prefer","require"]},
    "targets":{"type":"array","maxItems":16,"items":{"type":"string"},"description":"Ordered node:<id> or label:<label> alternatives, e.g. label:always-on or label:os=linux. Omit for automatic."}}})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::CHAT_TOOLS;

    #[test]
    fn goal_tools_are_registered_and_in_chat_allowlist() {
        let mut reg = ToolRegistry::new();
        register(&mut reg);
        for name in [
            "propose_goal",
            "get_goal",
            "report_progress",
            "declare_blocked",
            "submit_goal_verdict",
            "list_persona_tasks",
            "sleep_persona_task",
            "wake_persona_task",
            "update_persona_task",
        ] {
            assert!(reg.get(name).is_some(), "missing MCP tool {name}");
            assert!(
                CHAT_TOOLS.contains(&name),
                "tool {name} must be in CHAT_TOOLS"
            );
        }
        assert!(reg.get("get_goal").unwrap().read_only);
        assert!(!reg.get("propose_goal").unwrap().read_only);
        assert!(!reg.get("submit_goal_verdict").unwrap().read_only);
        assert!(reg.get("list_persona_tasks").unwrap().read_only);
        assert!(!reg.get("sleep_persona_task").unwrap().read_only);
        assert!(!reg.get("wake_persona_task").unwrap().read_only);
        assert!(!reg.get("update_persona_task").unwrap().read_only);
        assert!(!crate::tools::ASIDE_TOOLS.contains(&"update_persona_task"));
    }
}
