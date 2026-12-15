//! Goal mode MCP tools (`propose_goal`, `get_goal`, `report_progress`,
//! `declare_blocked`, `submit_goal_verdict`).
//!
//! Exposed uniformly across every harness (Claude Code, Codex, Antigravity, and
//! local Ollama/MLX models).

use serde::Deserialize;
use serde_json::{Value, json};
use vesper_runner::runs::goals::{
    CriterionVerdict, GoalCriterion, GoalPauseOption, GoalProgressReport, GoalProposalInput,
    GoalVerdictSubmission,
};

use super::{ToolContext, ToolDef, ToolRegistry, require_chat};
use crate::error::McpError;

pub fn register(reg: &mut ToolRegistry) {
    reg.register(ToolDef::new(
        "propose_goal",
        "Suggest a Goal mode run (mode='suggestion') or open a pre-filled Goal contract card (mode='contract') for the person to review and start. Use only when a task has a checkable end state AND likely needs 3+ turns (or immediately with mode='contract' when the person says 'keep going until it's done'). Never starts the run on its own.",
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
}

fn parse_args<T: for<'de> Deserialize<'de>>(args: Value) -> Result<T, McpError> {
    serde_json::from_value(args).map_err(|e| McpError::invalid(format!("invalid arguments: {e}")))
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
            },
        )
        .await?;
    match proposal {
        Some(p) => Ok(json!({
            "staged": true,
            "proposal": p,
            "note": "Goal card posted for the person. Wait for them to edit or press Start goal."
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
    }
}
