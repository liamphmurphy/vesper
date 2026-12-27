//! Chat, history, schedules, and local models tools,
//! plus `set_chat_title`.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use uuid::Uuid;
use vesper_comms::connectors::KIND_DESKTOP_STDIO;
use vesper_core::error::AppError;
use vesper_db::models::Connector as DbConnector;
use vesper_runner::agents::tokens::Caller;
use vesper_runner::localmodel::Service as LocalModelService;
use vesper_runner::personas::store as persona_store;
use vesper_runner::runs::chat_personas::{
    PersonaCharacterProposalInput, PersonaProposalInput, chat_speaker_id,
};
use vesper_runner::runs::image_engine::image_engine_label;
use vesper_runner::runs::is_chat_purpose;
use vesper_runner::runs::learning::CourseInput;
use vesper_runner::runs::scheduled::ScheduledTaskInput;
use vesper_runner::runs::spaces::SpaceInput;
use vesper_runner::runs::workflow::PURPOSE_WORKFLOW;
use vesper_runner::schedule::Schedule;
use vesper_runner::store::chat::{
    ChatHistorySessionParams, SearchChatHistoryParams, chat_history_session, chat_session_for_run,
    list_chat_messages, search_chat_history,
};
use vesper_runner::store::chat_spaces::{get_chat_space, list_chat_spaces};
use vesper_runner::store::models::{ChatMessage, ChatSession, ChatSpace, ScheduledTask};
use vesper_runner::store::runs::{
    TURN_TIMINGS_DEFAULT_LIMIT, TURN_TIMINGS_MAX_LIMIT, TurnTimingFilter, get_run,
    list_turn_timings as store_list_turn_timings, summarize_turn_timings,
};
use vesper_runner::store::scheduled_tasks::{
    delete_scheduled_task as store_delete_scheduled_task, get_scheduled_task,
    list_scheduled_tasks as store_list_scheduled_tasks, recent_scheduled_runs,
};
use vesper_runner::store::workflows::workflow_run_for_agent_run;

use crate::error::McpError;
use crate::{Deps, ToolContext, ToolDef, ToolRegistry};

const TEMPORARY_CHAT_REFUSAL: &str =
    "this is a temporary chat: it doesn't use the person's memory or past chats";

/// Bounds a connector's last error as a persona sees it.
const MAX_CONNECTOR_ERROR: usize = 200;

/// Bounds how many scheduled tasks a person may have before a chat can't add more.
const MAX_CHAT_SCHEDULED_TASKS: usize = 50;

const CHAT_HISTORY_DEFAULT_LIMIT: i32 = 8;
const CHAT_HISTORY_MAX_LIMIT: i32 = 20;
const READ_CHAT_DEFAULT_LIMIT: i32 = 20;
const READ_CHAT_MAX_LIMIT: i32 = 40;
const READ_CHAT_MAX_CHARS: usize = 4000;

/// Registers all Phase 0/1 chat, space, persona, history, schedule, local-model,
/// and Step-Into-Run tools.
pub fn register(reg: &mut ToolRegistry) {
    mesh::register(reg);
    reg.register(ToolDef::new(
        "set_chat_title",
        "Name this conversation after the person's first message: a concise title of 2 to 6 words. Does nothing if the person already named it.",
        json!({
            "type": "object",
            "properties": {
                "title": {
                    "type": "string",
                    "description": "Concise title for this conversation, 2–6 words"
                }
            },
            "required": ["title"]
        }),
        false,
        set_chat_title,
    ));

    reg.register(ToolDef::new(
        "generate_image",
        "Try to make an image. Only when the person asks for one and your instructions allow it. The image engine (Codex or Antigravity) attempts it right after your reply and it may fail (e.g. a moderation refusal), so say you're trying, never that it's done. You then get a follow-up turn with the image (or why it failed) to react to. At most 2 per reply; not available in that follow-up.",
        json!({
            "type": "object",
            "properties": {
                "prompt": {
                    "type": "string",
                    "description": "A detailed description of the image to create (1–4000 characters)"
                },
                "references": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Likenesses to keep: persona when the image shows you, person when it shows the person. Each uses the reference image set in the person's Library; omit when the image shows neither."
                }
            },
            "required": ["prompt"]
        }),
        false,
        generate_image,
    ));

    reg.register(ToolDef::new(
        "propose_persona",
        "Propose a new persona for the person (another voice of their assistant). Only when the person asks for one and your instructions allow it. Nothing is created until the person approves it in the chat; it starts with no coding or image permissions. If you can make images, give it a profile picture with avatar_prompt (or an animated 64x64 SVG character with character_svg after reading the vesper-persona-character skill). Tell the person you proposed it.",
        json!({
            "type": "object",
            "properties": {
                "name": {
                    "type": "string",
                    "description": "The new persona's name, 1–60 characters, unique among the person's personas; others mention it as @Name"
                },
                "tone": {
                    "type": "string",
                    "description": "One of neutral, friendly, concise, formal, playful (default neutral)"
                },
                "color": {
                    "type": "string",
                    "description": "Its colour in the chat as #rrggbb (default #64748b)"
                },
                "instructions": {
                    "type": "string",
                    "description": "Its style and focus, at most 2000 characters, written to it in the second person"
                },
                "reason": {
                    "type": "string",
                    "description": "One sentence for the person on why it helps, at most 500 characters"
                },
                "avatar_prompt": {
                    "type": "string",
                    "description": "A detailed prompt for its profile picture, a portrait of it, at most 4000 characters. Needs your image permission. Once the person approves, the image becomes its avatar and its reference likeness"
                },
                "character_svg": {
                    "type": "string",
                    "description": "Optional animated 64x64 SVG character instead of avatar_prompt (mutually exclusive with avatar_prompt). Read the vesper-persona-character skill first"
                },
                "suggest_followups": {
                    "type": "boolean",
                    "description": "Whether the new persona should offer clickable follow-up prompts after replies (default true; pass false for casual or role-play personas)"
                }
            },
            "required": ["name"]
        }),
        false,
        propose_persona,
    ));

    reg.register(ToolDef::new(
        "propose_persona_character",
        "Propose an animated 64x64 SVG character for yourself or another persona in this chat. Read the vesper-persona-character skill first so your SVG uses the 64x64 viewBox, bold readable silhouette, and action-aware data-motion-* / data-show animations. Nothing changes until the person approves the preview card in chat; calling it again for the same persona replaces your earlier pending draft so you can iterate smoothly.",
        json!({
            "type": "object",
            "properties": {
                "persona": {
                    "type": "string",
                    "description": "Name of the persona to update (defaults to you if you are a persona, or the chat's host)"
                },
                "svg": {
                    "type": "string",
                    "description": "Complete 64x64 SVG document (<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 64 64\">...</svg>) using whitelisted elements and data-motion-* / data-show attributes, at most 32 KB"
                },
                "summary": {
                    "type": "string",
                    "description": "Short summary of the character design or what changed in this revision, at most 500 characters"
                }
            },
            "required": ["svg"]
        }),
        false,
        propose_persona_character,
    ));

    reg.register(ToolDef::new(
        "list_connectors",
        "The person's MCP connectors and managed plugins (remote_http, server_stdio, desktop_stdio): name, kind, source_type, live runtime_state, desktop host online/offline presence, Space bindings, last error, and whether you can use each in this chat (with unusable_reason when not: missing_persona_binding, not_in_chat_allowlist or outside_space_scope; a connector made usable mounts on the next turn), plus connected desktop_hosts and pending proposals. Check it before propose_connector or propose_mcp_service.",
        json!({
            "type": "object",
            "properties": {}
        }),
        true,
        list_connectors,
    ));

    reg.register(ToolDef::new(
        "list_secret_names",
        "The names of the person's API secrets (never their values): handle, allowed hosts, expiry and whether you can use each in this chat, plus secrets already proposed here. Check it before propose_secret.",
        json!({
            "type": "object",
            "properties": {}
        }),
        true,
        list_secret_names,
    ));

    reg.register(ToolDef::new(
        "list_spaces",
        "List the person's Spaces: id, name, description, color, space_memory, href, and which one this chat is in.",
        json!({
            "type": "object",
            "properties": {}
        }),
        true,
        list_spaces,
    ));

    reg.register(ToolDef::new(
        "propose_chat_move",
        "Offer to move this chat into a Space, for work that belongs there: code and repositories, pull requests, delegation, longer projects. Pass an existing `space_id` from list_spaces, or `new_space_name` when none fits. It creates and moves nothing: include the returned chat_block verbatim in your reply, and the person moves the chat (with its conversation) by clicking it.",
        json!({
            "type": "object",
            "properties": {
                "space_id": {
                    "type": "string",
                    "description": "An existing Space's id from list_spaces"
                },
                "new_space_name": {
                    "type": "string",
                    "description": "A name for a new Space, 1–80 characters, when no existing one fits"
                },
                "reason": {
                    "type": "string",
                    "description": "One short sentence on why, shown on the card (at most 300 characters)"
                }
            }
        }),
        true,
        propose_chat_move,
    ));

    reg.register(ToolDef::new(
        "create_space",
        "Create a space for the person: a home for their chats on one topic, with instructions every chat there gets. New chats in it start with you. Use it when the person asks for one; tell them you made it and link it.",
        json!({
            "type": "object",
            "properties": {
                "name": {
                    "type": "string",
                    "description": "The space's name, 1–80 characters, e.g. Health"
                },
                "description": {
                    "type": "string",
                    "description": "One line on what it's for, at most 300 characters"
                },
                "color": {
                    "type": "string",
                    "description": "Its tile colour: green (default), amber, red, blue, violet, pink, teal or orange"
                },
                "instructions": {
                    "type": "string",
                    "description": "Guidance every chat in the space gets, at most 4000 characters, written to the assistant in the second person"
                },
                "space_memory": {
                    "type": "boolean",
                    "description": "Keep what the assistant learns about the person in this space to the space (default true)"
                }
            },
            "required": ["name"]
        }),
        false,
        create_space,
    ));

    reg.register(ToolDef::new(
        "create_scheduled_task",
        "Schedule a task that runs on its own (daily, weekly, monthly or cron): either a prompt (you get its instructions as a message and the result goes to Inbox; pass space by name from list_spaces, or omit to inherit the chat's space) or a Custom App MCP tool (pass custom_app_slug, custom_app_tool, and optional custom_app_args to run directly without an LLM turn, alerting Inbox only on failure). Confirm the time and time zone, then tell them it's scheduled.",
        json!({
            "type": "object",
            "properties": {
                "name": {
                    "type": "string",
                    "description": "A short name, 1–120 characters"
                },
                "instructions": {
                    "type": "string",
                    "description": "For prompt tasks: what to do each time, written as the message you'll get. Nobody watches it run and the result goes to the person's Inbox, so make it self-contained"
                },
                "space": {
                    "type": "string",
                    "description": "Optional space name (from list_spaces); defaults to the chat's space when omitted. Pass an empty string for none"
                },
                "custom_app_slug": {
                    "type": "string",
                    "description": "For custom_app tasks: Custom App URL slug with an MCP server (runs without an LLM turn)"
                },
                "custom_app_tool": {
                    "type": "string",
                    "description": "For custom_app tasks: MCP tool name exported by that app"
                },
                "custom_app_args": {
                    "type": "object",
                    "description": "Optional JSON object arguments passed to custom_app_tool"
                },
                "frequency": {
                    "type": "string",
                    "description": "daily, weekly, monthly or cron"
                },
                "at_time": {
                    "type": "string",
                    "description": "Local time as HH:MM, 24-hour (default 09:00); not for cron"
                },
                "timezone": {
                    "type": "string",
                    "description": "IANA time zone, e.g. America/Los_Angeles. Ask the person if you don't know it"
                },
                "weekdays": {
                    "type": "array",
                    "items": { "type": "integer" },
                    "description": "For weekly: days to run, 0 is Sunday"
                },
                "month_day": {
                    "type": "integer",
                    "description": "For monthly: day of the month, 1–31 (shorter months use their last day)"
                },
                "cron": {
                    "type": "string",
                    "description": "For cron: a five-field cron expression"
                },
                "max_minutes": {
                    "type": "integer",
                    "description": "Optional per-run time limit in minutes (1–240); omit for unlimited"
                },
                "max_cost_micros": {
                    "type": "integer",
                    "description": "Optional per-run cost limit in micro-USD; omit for unlimited"
                }
            },
            "required": ["name", "frequency", "timezone"]
        }),
        false,
        create_scheduled_task,
    ));

    reg.register(ToolDef::new(
        "create_learning_module",
        "Start a Guided Learning module on a topic for the person. Vesper drafts an outline for them to approve, then writes lessons with checks; you're its tutor. Use it when the person wants to learn something in depth. Ask only for what you can't tell from what they said, in one short question; when the topic and their level are clear, call it straight away.",
        json!({
            "type": "object",
            "properties": {
                "topic": {
                    "type": "string",
                    "description": "What to learn, at most 200 characters"
                },
                "goal": {
                    "type": "string",
                    "description": "What the person wants to be able to do afterwards, at most 1000 characters"
                },
                "level": {
                    "type": "string",
                    "description": "Where they start: new, some or experienced"
                },
                "minutes_budget": {
                    "type": "integer",
                    "description": "How long they want to spend studying in total, 15–1200 minutes (default 60). Over 480 it's built in parts, each outlined as they near it"
                }
            },
            "required": ["topic", "level"]
        }),
        false,
        create_learning_module,
    ));

    reg.register(ToolDef::new(
        "search_chats",
        "Search the person's earlier conversations with you for what was said but never saved to memory: best match first, one snippet per chat. Only your own chats with them unless any_persona; never temporary chats. Open one with read_chat before relying on it.",
        json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Words to look for, web-search style: quoted phrases, OR, and -word to exclude"
                },
                "any_persona": {
                    "type": "boolean",
                    "description": "Also search chats with the person's other personas; only when the person asks for that"
                },
                "limit": {
                    "type": "integer",
                    "description": "Up to 20 chats, default 8"
                }
            },
            "required": ["query"]
        }),
        true,
        search_chats,
    ));

    reg.register(ToolDef::new(
        "read_chat",
        "Read part of an earlier conversation found with search_chats, around the message that matched.",
        json!({
            "type": "object",
            "properties": {
                "chat_id": {
                    "type": "string",
                    "description": "Chat id from search_chats"
                },
                "around_seq": {
                    "type": "integer",
                    "description": "Read the messages around this one (a seq from search_chats); omit to read from the start"
                },
                "limit": {
                    "type": "integer",
                    "description": "Up to 40 messages, default 20"
                },
                "any_persona": {
                    "type": "boolean",
                    "description": "Set when the chat came from a search with any_persona"
                }
            },
            "required": ["chat_id"]
        }),
        true,
        read_chat,
    ));

    reg.register(ToolDef::new(
        "list_turn_timings",
        "Inspect recent turn timing telemetry (queue wait, dispatch, workspace/VM setup, prepare, spawn, first-text latency, session_mode, warm_session, resume, harness, model, effort, node_id) and stage percentiles across your non-temporary chats and runs, newest first. Works on every runner backend and harness. Other chats' titles and message contents are never exposed. Callable inside run_script.",
        json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "chat_id": {
                    "type": "string",
                    "description": "Optional chat UUID to filter to"
                },
                "run_id": {
                    "type": "string",
                    "description": "Optional run UUID to filter to"
                },
                "persona": {
                    "type": "string",
                    "description": "Optional persona name (case-insensitive, e.g. \"Iris\") or persona UUID"
                },
                "harness": {
                    "type": "string",
                    "description": "Optional harness filter (e.g. claude-code, codex, antigravity, local)"
                },
                "model": {
                    "type": "string",
                    "description": "Optional model filter"
                },
                "effort": {
                    "type": "string",
                    "description": "Optional effort filter"
                },
                "session_mode": {
                    "type": "string",
                    "description": "Optional session_mode filter (one_shot, stream_only, opened, prepared, reused, fallback, setup_timeout)"
                },
                "node_id": {
                    "type": "string",
                    "description": "Optional runner node_id filter"
                },
                "first_turn_only": {
                    "type": "boolean",
                    "description": "When true, only include turn 1 events"
                },
                "since": {
                    "type": "string",
                    "description": "Optional RFC 3339 lower bound on event timestamp"
                },
                "until": {
                    "type": "string",
                    "description": "Optional RFC 3339 upper bound on event timestamp"
                },
                "limit": {
                    "type": "integer",
                    "description": "Maximum rows to return (1-200, default 50)"
                }
            }
        }),
        true,
        list_turn_timings,
    ));

    reg.register(ToolDef::new(
        "list_scheduled_tasks",
        "List the person's scheduled tasks: when each runs, whether it's paused, its revision and how its last run went.",
        json!({
            "type": "object",
            "properties": {}
        }),
        true,
        list_scheduled_tasks,
    ));

    reg.register(ToolDef::new(
        "update_scheduled_task",
        "Change one of the person's scheduled tasks when they ask: rename it, rewrite its instructions, change or clear its space, move its time or repeat, or pause and resume it (enabled). Pass the revision from list_scheduled_tasks; what you leave out stays as it is.",
        json!({
            "type": "object",
            "properties": {
                "task_id": {
                    "type": "string",
                    "description": "Task id from list_scheduled_tasks"
                },
                "revision": {
                    "type": "integer",
                    "description": "The revision from your latest list_scheduled_tasks. A stale one is refused: list again and redo your change"
                },
                "name": {
                    "type": "string",
                    "description": "A new name, 1–120 characters"
                },
                "instructions": {
                    "type": "string",
                    "description": "New instructions, for a prompt task: what to do each time, written as the message you'll get"
                },
                "space": {
                    "type": "string",
                    "description": "Space name (from list_spaces), or empty string to clear"
                },
                "enabled": {
                    "type": "boolean",
                    "description": "false pauses the task, true resumes it"
                },
                "frequency": {
                    "type": "string",
                    "description": "daily, weekly, monthly or cron"
                },
                "at_time": {
                    "type": "string",
                    "description": "Local time as HH:MM, 24-hour; not for cron"
                },
                "timezone": {
                    "type": "string",
                    "description": "IANA time zone, e.g. America/Los_Angeles"
                },
                "weekdays": {
                    "type": "array",
                    "items": { "type": "integer" },
                    "description": "For weekly: days to run, 0 is Sunday"
                },
                "month_day": {
                    "type": "integer",
                    "description": "For monthly: day of the month, 1–31"
                },
                "cron": {
                    "type": "string",
                    "description": "For cron: a five-field cron expression"
                }
            },
            "required": ["task_id", "revision"]
        }),
        false,
        update_scheduled_task,
    ));

    reg.register(ToolDef::new(
        "delete_scheduled_task",
        "Delete one of the person's scheduled tasks for good. Only when they ask; to stop it for a while, pause it with update_scheduled_task instead.",
        json!({
            "type": "object",
            "properties": {
                "task_id": {
                    "type": "string",
                    "description": "Task id from list_scheduled_tasks"
                }
            },
            "required": ["task_id"]
        }),
        false,
        delete_scheduled_task,
    ));

    reg.register(ToolDef::new(
        "list_local_models",
        "List configured local/offline LLM providers (Ollama, MLX, OpenAI-compatible, Apple Foundation Models), discovered models, and whether the current chat/Space/Persona is locked to Local Only.",
        json!({
            "type": "object",
            "properties": {}
        }),
        true,
        list_local_models,
    ));
}

// ---------------------------------------------------------------------------
// Scope helpers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct ChatScope {
    chat_id: Uuid,
    user_id: Uuid,
    persona_id: Option<Uuid>,
    space_id: Option<Uuid>,
    temporary: bool,
}

async fn chat_scope_for(deps: &Deps, caller: &Caller) -> Result<Option<ChatScope>, McpError> {
    let Some(run_id) = caller.run_id else {
        return Ok(None);
    };
    let run = get_run(&deps.pool, run_id, caller.agent.workspace_id)
        .await?
        .ok_or_else(|| McpError::not_found("run not found"))?;
    if run.purpose == PURPOSE_WORKFLOW {
        let wf = workflow_run_for_agent_run(&deps.pool, Some(run.id))
            .await?
            .ok_or_else(|| McpError::conflict("this step is no longer part of a workflow"))?;
        return Ok(Some(ChatScope {
            chat_id: wf.chat_id,
            user_id: wf.user_id,
            persona_id: None,
            space_id: None,
            temporary: false,
        }));
    }
    if !is_chat_purpose(&run.purpose) {
        return Ok(None);
    }
    let chat = chat_session_for_run(&deps.pool, Some(run_id))
        .await?
        .ok_or_else(|| McpError::conflict("this chat run is no longer attached to a chat"))?;
    Ok(Some(ChatScope {
        chat_id: chat.id,
        user_id: chat.created_by,
        persona_id: chat_speaker_id(&chat),
        space_id: chat.space_id,
        temporary: chat.temporary,
    }))
}

async fn require_chat(deps: &Deps, caller: &Caller) -> Result<ChatScope, McpError> {
    chat_scope_for(deps, caller)
        .await?
        .ok_or_else(|| McpError::conflict("this tool is only available in chat"))
}

/// A person's chat, not a workflow step (which has no persona and no one watching).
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

async fn chat_history_scope(deps: &Deps, caller: &Caller) -> Result<ChatScope, McpError> {
    let s = chat_scope_for(deps, caller).await?.ok_or_else(|| {
        McpError::conflict("chat history tools only work in a chat with a person")
    })?;
    if s.temporary {
        return Err(McpError::conflict(TEMPORARY_CHAT_REFUSAL));
    }
    Ok(s)
}

async fn chat_speaker(
    deps: &Deps,
    caller: &Caller,
) -> Result<(ChatSession, Option<Uuid>), McpError> {
    let chat = chat_session_for_run(&deps.pool, caller.run_id)
        .await?
        .ok_or_else(|| McpError::not_found("chat not found"))?;
    let speaker = chat_speaker_id(&chat);
    Ok((chat, speaker))
}

fn parse_args<T: for<'de> Deserialize<'de>>(args: Value) -> Result<T, McpError> {
    let v = if args.is_null() { json!({}) } else { args };
    Ok(serde_json::from_value(v)?)
}

fn parse_uuid(field: &'static str, raw: &str) -> Result<Uuid, McpError> {
    Uuid::parse_str(raw.trim()).map_err(|_| AppError::invalid(field, "must be a valid UUID").into())
}

fn host_of(raw: &str) -> String {
    url::Url::parse(raw)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .map(|h| h.trim_start_matches('[').trim_end_matches(']').to_owned())
        .unwrap_or_default()
}

fn format_utc_z(dt: DateTime<Utc>) -> String {
    dt.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

fn is_false(v: &bool) -> bool {
    !*v
}

fn is_zero_i32(v: &i32) -> bool {
    *v == 0
}

// ---------------------------------------------------------------------------
// set_chat_title
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct SetChatTitleIn {
    #[serde(default)]
    title: String,
}

async fn set_chat_title(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: SetChatTitleIn = parse_args(args)?;
    let s = chat_scope_for(&ctx.deps, &ctx.caller)
        .await?
        .ok_or_else(|| McpError::conflict("set_chat_title only works in a chat with a person"))?;
    let collapsed = input.title.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed
        .trim_matches([
            '"', '\'', '`', '\u{201c}', '\u{201d}', '\u{2018}', '\u{2019}',
        ])
        .trim_end_matches('.')
        .trim();
    let n = trimmed.chars().count();
    if !(1..=80).contains(&n) {
        return Err(AppError::invalid("title", "provide 1–80 characters").into());
    }
    let (applied, chat) = ctx
        .deps
        .runs
        .set_agent_chat_title(s.chat_id, trimmed)
        .await?;
    if !applied {
        return Ok(json!({
            "applied": false,
            "title": chat.title,
            "reason": "The person already named this conversation; leave it."
        }));
    }
    Ok(json!({
        "title": chat.title,
        "applied": true
    }))
}

// ---------------------------------------------------------------------------
// generate_image, propose_persona, propose_persona_character
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct GenerateImageIn {
    #[serde(default)]
    prompt: String,
    #[serde(default)]
    references: Vec<String>,
}

async fn generate_image(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: GenerateImageIn = parse_args(args)?;
    let _s = chat_scope_for(&ctx.deps, &ctx.caller)
        .await?
        .ok_or_else(|| McpError::conflict("generate_image only works in a chat with a person"))?;
    let run_id = ctx
        .caller
        .run_id
        .ok_or_else(|| McpError::conflict("generate_image only works in a chat with a person"))?;
    let job = ctx
        .deps
        .runs
        .queue_chat_image(
            ctx.caller.agent.workspace_id,
            run_id,
            &input.prompt,
            &input.references,
        )
        .await?;
    let tell = format!(
        "Queued. {} tries to make the image right after your reply; it may still fail (for example if moderation refuses it). Tell the person you're trying to make it; don't describe it as finished or promise it will appear. You'll get a follow-up turn with the image to look at, or the reason it failed, to react to.",
        image_engine_label(&job.harness)
    );
    Ok(json!({
        "queued": true,
        "tell_the_person": tell
    }))
}

#[derive(Deserialize)]
struct ProposePersonaIn {
    #[serde(default)]
    name: String,
    #[serde(default)]
    tone: String,
    #[serde(default)]
    color: String,
    #[serde(default)]
    instructions: String,
    #[serde(default)]
    reason: String,
    #[serde(default)]
    avatar_prompt: String,
    #[serde(default)]
    character_svg: String,
    suggest_followups: Option<bool>,
}

async fn propose_persona(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: ProposePersonaIn = parse_args(args)?;
    let _s = chat_scope_for(&ctx.deps, &ctx.caller)
        .await?
        .ok_or_else(|| McpError::conflict("propose_persona only works in a chat with a person"))?;
    let run_id = ctx
        .caller
        .run_id
        .ok_or_else(|| McpError::conflict("propose_persona only works in a chat with a person"))?;
    let p = ctx
        .deps
        .runs
        .propose_persona(
            ctx.caller.agent.workspace_id,
            run_id,
            PersonaProposalInput {
                name: input.name,
                tone: input.tone,
                color: input.color,
                instructions: input.instructions,
                reason: input.reason,
                avatar_prompt: input.avatar_prompt,
                character_svg: input.character_svg,
                suggest_followups: input.suggest_followups,
            },
        )
        .await?;
    let mut tell = format!(
        "Proposed. The person sees Approve and Decline in the chat; {} is only created if they approve. Don't describe it as created yet.",
        p.name
    );
    if p.avatar_job_id.is_some() {
        tell.push_str(
            " Its picture is made right after your reply and shows on the proposal; it may still fail. Don't describe the picture: you'll see it in a follow-up turn.",
        );
    } else if p.character_svg.is_some() {
        tell.push_str(" Its animated character preview shows on the proposal card in chat.");
    }
    Ok(json!({
        "proposal_id": p.id,
        "name": p.name,
        "state": p.state,
        "tell_the_person": tell
    }))
}

#[derive(Deserialize)]
struct ProposePersonaCharacterIn {
    #[serde(default)]
    persona: String,
    #[serde(default)]
    svg: String,
    #[serde(default)]
    summary: String,
}

async fn propose_persona_character(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: ProposePersonaCharacterIn = parse_args(args)?;
    let _s = chat_scope_for(&ctx.deps, &ctx.caller)
        .await?
        .ok_or_else(|| {
            McpError::conflict("propose_persona_character only works in a chat with a person")
        })?;
    let run_id = ctx.caller.run_id.ok_or_else(|| {
        McpError::conflict("propose_persona_character only works in a chat with a person")
    })?;
    let (prop, target) = ctx
        .deps
        .runs
        .propose_persona_character(
            ctx.caller.agent.workspace_id,
            run_id,
            PersonaCharacterProposalInput {
                persona_name: input.persona,
                svg: input.svg,
                summary: input.summary,
            },
        )
        .await?;
    Ok(json!({
        "proposal_id": prop.id,
        "target_persona": target.name,
        "state": prop.state,
        "tell_the_person": format!(
            "Proposed an animated character preview for {}. The person can test its Idle/Working/Action states and sizes on the card and click Use for {} or ask for changes. Nothing is applied until they approve.",
            target.name, target.name
        )
    }))
}

// ---------------------------------------------------------------------------
// list_connectors, list_secret_names
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct ChatConnectorOut {
    name: String,
    slug: String,
    kind: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    source_type: String,
    host: String,
    auth: String,
    status: String,
    runtime_state: String,
    host_online: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    host_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    space_ids: Option<Vec<Uuid>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    custom_app_id: Option<Uuid>,
    #[serde(skip_serializing_if = "is_zero_i32")]
    bundle_version: i32,
    #[serde(skip_serializing_if = "String::is_empty")]
    last_error: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    checked_at: Option<DateTime<Utc>>,
    usable_here: bool,
    /// Why `usable_here` is false: the first of the chat's requirements the
    /// connector misses ([`connector_unusable_reason`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    unusable_reason: Option<&'static str>,
}

/// Why a connector isn't usable in a chat, checked in the order a person
/// would fix them: the chat's persona must be granted it, the chat's own
/// connector list (when it has one) must include it, and a connector scoped
/// to Spaces must include the chat's Space. `None` when it is usable.
fn connector_unusable_reason(
    bound_to_speaker: bool,
    connector_id: Uuid,
    chat_connector_ids: Option<&[Uuid]>,
    connector_space_ids: Option<&[Uuid]>,
    chat_space_id: Option<Uuid>,
) -> Option<&'static str> {
    if !bound_to_speaker {
        return Some("missing_persona_binding");
    }
    if chat_connector_ids.is_some_and(|ids| !ids.contains(&connector_id)) {
        return Some("not_in_chat_allowlist");
    }
    match connector_space_ids {
        Some(ids) if !ids.is_empty() && !chat_space_id.is_some_and(|s| ids.contains(&s)) => {
            Some("outside_space_scope")
        }
        _ => None,
    }
}

#[derive(Serialize)]
struct DesktopHostOut {
    device_id: String,
    host_name: String,
    platform: String,
    online: bool,
}

#[derive(Serialize)]
struct PendingConnectorProposalOut {
    name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    host: String,
    kind: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    source_type: String,
    proposal_kind: String,
}

#[derive(Serialize)]
struct PendingProposalOut {
    name: String,
    host: String,
}

#[derive(sqlx::FromRow)]
struct ConnectorProposalRow {
    name: String,
    url: String,
    kind: String,
    source_type: String,
    proposal_kind: String,
}

async fn list_connectors(ctx: ToolContext, _args: Value) -> Result<Value, McpError> {
    let s = person_chat_scope(&ctx.deps, &ctx.caller, "list_connectors").await?;
    let ws = ctx.caller.agent.workspace_id;
    let rows: Vec<DbConnector> = sqlx::query_as(
        "SELECT * FROM connectors \
         WHERE workspace_id = $1 AND user_id = $2 \
         ORDER BY lower(name), id",
    )
    .bind(ws)
    .bind(s.user_id)
    .fetch_all(&ctx.deps.pool)
    .await?;

    let (chat, speaker) = chat_speaker(&ctx.deps, &ctx.caller).await?;
    let mut bound = HashSet::new();
    if let Some(speaker_id) = speaker {
        let mine: Vec<Uuid> = sqlx::query_scalar(
            "SELECT c.id FROM connectors c \
             JOIN connector_personas cp ON cp.connector_id = c.id \
             WHERE c.workspace_id = $1 AND c.user_id = $2 AND cp.persona_id = $3",
        )
        .bind(ws)
        .bind(s.user_id)
        .bind(speaker_id)
        .fetch_all(&ctx.deps.pool)
        .await?;
        bound.extend(mine);
    }

    let conn_svc = ctx.deps.services.connectors.as_deref();

    let out: Vec<ChatConnectorOut> = rows
        .into_iter()
        .map(|r| {
            let (runtime_state, host_online, host_name) = if let Some(svc) = conn_svc {
                svc.runtime_status(&r)
            } else if r.kind == KIND_DESKTOP_STDIO {
                ("offline".to_owned(), false, r.host_name.clone())
            } else {
                (r.status.clone(), true, r.host_name.clone())
            };
            let last_error = if r.last_error.chars().count() > MAX_CONNECTOR_ERROR {
                let mut clipped: String = r.last_error.chars().take(MAX_CONNECTOR_ERROR).collect();
                clipped.push('…');
                clipped
            } else {
                r.last_error
            };
            let unusable_reason = connector_unusable_reason(
                bound.contains(&r.id),
                r.id,
                chat.connector_ids.as_deref(),
                r.space_ids.as_deref(),
                chat.space_id,
            );
            ChatConnectorOut {
                name: r.name,
                slug: r.slug,
                kind: r.kind,
                source_type: r.source_type,
                host: host_of(&r.url),
                auth: r.auth_kind,
                status: r.status,
                runtime_state,
                host_online,
                host_name,
                space_ids: r.space_ids,
                custom_app_id: r.custom_app_id,
                bundle_version: r.bundle_version,
                last_error,
                checked_at: r.last_checked_at,
                usable_here: unusable_reason.is_none(),
                unusable_reason,
            }
        })
        .collect();

    let desktop_hosts: Vec<DesktopHostOut> = conn_svc
        .map(|svc| {
            svc.desktop_bridge
                .list_hosts(ws, s.user_id)
                .into_iter()
                .map(|h| DesktopHostOut {
                    device_id: h.device_id,
                    host_name: h.host_name,
                    platform: h.platform,
                    online: h.online,
                })
                .collect()
        })
        .unwrap_or_default();

    let proposals: Vec<ConnectorProposalRow> = sqlx::query_as(
        "SELECT name, url, kind, source_type, proposal_kind FROM connector_proposals \
         WHERE chat_id = $1 AND state = 'pending' \
         ORDER BY created_at, id",
    )
    .bind(chat.id)
    .fetch_all(&ctx.deps.pool)
    .await?;

    let pending: Vec<PendingConnectorProposalOut> = proposals
        .into_iter()
        .map(|p| PendingConnectorProposalOut {
            name: p.name,
            host: host_of(&p.url),
            kind: p.kind,
            source_type: p.source_type,
            proposal_kind: p.proposal_kind,
        })
        .collect();

    let available_templates: Vec<Value> = vesper_comms::connectors::presets()
        .into_iter()
        .map(|p| {
            json!({
                "id": p.id,
                "name": p.name,
                "auth_kind": p.auth_kind,
                "auth_mode": p.auth_mode,
                "category": p.category,
                "supports_readonly": !p.alt_readonly_url.is_empty(),
            })
        })
        .collect();

    Ok(json!({
        "connectors": out,
        "desktop_hosts": desktop_hosts,
        "pending_proposals": pending,
        "available_templates": available_templates,
        "href": "/settings?section=connectors"
    }))
}

#[derive(Serialize)]
struct ChatSecretNameOut {
    name: String,
    handle: String,
    allowed_hosts: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    expires_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "is_false")]
    expired: bool,
    usable_here: bool,
}

#[derive(sqlx::FromRow)]
struct UserSecretRow {
    id: Uuid,
    name: String,
    handle: String,
    allowed_hosts: Vec<String>,
    expires_at: Option<DateTime<Utc>>,
}

#[derive(sqlx::FromRow)]
struct UserSecretProposalRow {
    name: String,
    host: String,
}

async fn list_secret_names(ctx: ToolContext, _args: Value) -> Result<Value, McpError> {
    let s = person_chat_scope(&ctx.deps, &ctx.caller, "list_secret_names").await?;
    let ws = ctx.caller.agent.workspace_id;
    let rows: Vec<UserSecretRow> = sqlx::query_as(
        "SELECT id, name, handle, allowed_hosts, expires_at \
         FROM user_secrets \
         WHERE workspace_id = $1 AND user_id = $2 \
         ORDER BY lower(name), id",
    )
    .bind(ws)
    .bind(s.user_id)
    .fetch_all(&ctx.deps.pool)
    .await?;

    let (chat, speaker) = chat_speaker(&ctx.deps, &ctx.caller).await?;
    let mut usable = HashSet::new();
    if let Some(speaker_id) = speaker {
        let mine: Vec<Uuid> = sqlx::query_scalar(
            "SELECT s.id FROM user_secrets s \
             JOIN user_secret_personas sp ON sp.secret_id = s.id \
             WHERE s.workspace_id = $1 AND s.user_id = $2 AND sp.persona_id = $3 \
               AND ($4::uuid[] IS NULL OR s.id = ANY($4::uuid[])) \
             ORDER BY s.handle",
        )
        .bind(ws)
        .bind(s.user_id)
        .bind(speaker_id)
        .bind(&chat.secret_ids)
        .fetch_all(&ctx.deps.pool)
        .await?;
        usable.extend(mine);
    }

    let now = Utc::now();
    let out: Vec<ChatSecretNameOut> = rows
        .into_iter()
        .map(|r| {
            let expired = r.expires_at.is_some_and(|exp| exp <= now);
            ChatSecretNameOut {
                name: r.name,
                handle: r.handle,
                allowed_hosts: r.allowed_hosts,
                expires_at: r.expires_at,
                expired,
                usable_here: usable.contains(&r.id),
            }
        })
        .collect();

    let proposals: Vec<UserSecretProposalRow> = sqlx::query_as(
        "SELECT name, host FROM user_secret_proposals \
         WHERE chat_id = $1 AND state = 'pending' \
         ORDER BY created_at, id",
    )
    .bind(chat.id)
    .fetch_all(&ctx.deps.pool)
    .await?;

    let pending: Vec<PendingProposalOut> = proposals
        .into_iter()
        .map(|p| PendingProposalOut {
            name: p.name,
            host: p.host,
        })
        .collect();

    Ok(json!({
        "secrets": out,
        "pending_proposals": pending,
        "href": "/settings?section=secrets&tab=api"
    }))
}

// ---------------------------------------------------------------------------
// list_spaces, create_space, create_scheduled_task, create_learning_module
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct ChatSpaceRowOut {
    id: Uuid,
    name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    description: String,
    color: String,
    space_memory: bool,
    #[serde(skip_serializing_if = "is_false")]
    current: bool,
    href: String,
}

async fn list_spaces(ctx: ToolContext, _args: Value) -> Result<Value, McpError> {
    let s = require_chat(&ctx.deps, &ctx.caller).await?;
    let rows = list_chat_spaces(&ctx.deps.pool, ctx.caller.agent.workspace_id, s.user_id).await?;
    let out: Vec<ChatSpaceRowOut> = rows
        .into_iter()
        .map(|sp| ChatSpaceRowOut {
            href: format!("/spaces/{}", sp.id),
            current: s.space_id == Some(sp.id),
            id: sp.id,
            name: sp.name,
            description: sp.description,
            color: sp.color,
            space_memory: sp.space_memory,
        })
        .collect();
    Ok(json!({ "spaces": out }))
}

#[derive(Deserialize)]
struct ProposeChatMoveIn {
    #[serde(default)]
    space_id: String,
    #[serde(default)]
    new_space_name: String,
    #[serde(default)]
    reason: String,
}

/// The longest reason a move card shows.
const MOVE_REASON_MAX: usize = 300;

async fn propose_chat_move(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: ProposeChatMoveIn = parse_args(args)?;
    let s = require_chat(&ctx.deps, &ctx.caller).await?;
    if s.space_id.is_some() {
        return Err(McpError::conflict("this chat is already in a Space"));
    }
    let spaces = list_chat_spaces(&ctx.deps.pool, ctx.caller.agent.workspace_id, s.user_id).await?;
    let target = match (input.space_id.trim(), input.new_space_name.trim()) {
        (id, "") if !id.is_empty() => {
            let id = Uuid::parse_str(id)
                .map_err(|_| McpError::invalid("space_id must be a Space id from list_spaces"))?;
            let space = spaces
                .iter()
                .find(|sp| sp.id == id)
                .ok_or_else(|| McpError::not_found("no Space with that id; call list_spaces"))?;
            MoveTarget::Existing {
                id: space.id,
                name: space.name.clone(),
            }
        }
        ("", name) if !name.is_empty() => {
            let name = card_line(name);
            if name.chars().count() > 80 {
                return Err(McpError::invalid("new_space_name is at most 80 characters"));
            }
            if let Some(same) = spaces.iter().find(|sp| sp.name.eq_ignore_ascii_case(&name)) {
                return Err(McpError::conflict(format!(
                    "a Space named {} already exists; propose it with space_id {}",
                    same.name, same.id
                )));
            }
            if spaces.len() >= vesper_runner::runs::spaces::MAX_SPACES {
                return Err(McpError::conflict(
                    "the person has as many Spaces as Vesper keeps; suggest an existing one",
                ));
            }
            MoveTarget::New { name }
        }
        _ => {
            return Err(McpError::invalid(
                "pass exactly one of space_id or new_space_name",
            ));
        }
    };
    let reason: String = card_line(&input.reason)
        .chars()
        .take(MOVE_REASON_MAX)
        .collect();
    Ok(json!({
        "chat_block": space_move_block(&target, &reason),
        "space": target.name(),
        "tell_the_person": "Include chat_block verbatim in your reply. Nothing moves until the person clicks it, and the conversation comes along.",
    }))
}

/// Where a move card would take the chat.
enum MoveTarget {
    Existing { id: Uuid, name: String },
    New { name: String },
}

impl MoveTarget {
    fn name(&self) -> &str {
        match self {
            Self::Existing { name, .. } | Self::New { name } => name,
        }
    }
}

/// One line of card text: no line breaks, control characters or backticks,
/// so it can't end the fence or forge another block.
fn card_line(text: &str) -> String {
    let cleaned: String = text
        .chars()
        .map(|c| if c.is_control() || c == '`' { ' ' } else { c })
        .collect();
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The `space-move` fence the chat renders as a move card
/// (`parse_rb_space_move` in vesper-client-rich-blocks).
fn space_move_block(target: &MoveTarget, reason: &str) -> String {
    let first = match target {
        MoveTarget::Existing { id, .. } => id.to_string(),
        MoveTarget::New { name } => format!("new: {name}"),
    };
    if reason.is_empty() {
        format!("```space-move\n{first}\n```")
    } else {
        format!("```space-move\n{first}\n{reason}\n```")
    }
}

#[derive(Deserialize)]
struct CreateSpaceIn {
    #[serde(default)]
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    color: String,
    #[serde(default)]
    instructions: String,
    space_memory: Option<bool>,
}

async fn create_space(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: CreateSpaceIn = parse_args(args)?;
    let s = person_chat_scope(&ctx.deps, &ctx.caller, "create_space").await?;
    let si = SpaceInput {
        name: Some(input.name),
        description: Some(input.description),
        color: (!input.color.is_empty()).then_some(input.color),
        instructions: Some(input.instructions),
        persona_id: s.persona_id,
        space_memory: input.space_memory,
        ..SpaceInput::default()
    };
    // `SpaceInput.then` is `Send` but not `Sync`, so `RunsService::create_space`'s
    // future is `!Send` across `.await` in `vesper-runner`. Run it via
    // `spawn_blocking` + `Handle::block_on` so this handler future stays `Send`.
    let runs = std::sync::Arc::clone(&ctx.deps.runs);
    let ws = ctx.caller.agent.workspace_id;
    let user_id = s.user_id;
    let handle = tokio::runtime::Handle::current();
    let sp =
        tokio::task::spawn_blocking(move || handle.block_on(runs.create_space(ws, user_id, si)))
            .await
            .map_err(|e| McpError::internal(format!("create_space task join: {e}")))??;
    let href = format!("/spaces/{}", sp.id);
    let tell = format!(
        "Created. It's in their Spaces list; new chats there start with you and its instructions. Link it as [{}]({}).",
        sp.name, href
    );
    Ok(json!({
        "space_id": sp.id,
        "name": sp.name,
        "href": href,
        "tell_the_person": tell
    }))
}

#[derive(Deserialize)]
struct CreateScheduledTaskIn {
    #[serde(default)]
    name: String,
    #[serde(default)]
    instructions: String,
    space: Option<String>,
    #[serde(default)]
    custom_app_slug: String,
    #[serde(default)]
    custom_app_tool: String,
    custom_app_args: Option<Map<String, Value>>,
    #[serde(default)]
    frequency: String,
    #[serde(default)]
    at_time: String,
    #[serde(default)]
    timezone: String,
    #[serde(default)]
    weekdays: Vec<i32>,
    #[serde(default)]
    month_day: i32,
    #[serde(default)]
    cron: String,
    max_minutes: Option<i32>,
    max_cost_micros: Option<i64>,
}

async fn create_scheduled_task(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: CreateScheduledTaskIn = parse_args(args)?;
    let s = person_chat_scope(&ctx.deps, &ctx.caller, "create_scheduled_task").await?;
    let ws = ctx.caller.agent.workspace_id;
    let have = store_list_scheduled_tasks(&ctx.deps.pool, ws, s.user_id).await?;
    if have.len() >= MAX_CHAT_SCHEDULED_TASKS {
        return Err(McpError::conflict(format!(
            "the person already has {} scheduled tasks; ask them to remove some in Scheduled first",
            have.len()
        )));
    }
    let sc = Schedule {
        frequency: input.frequency,
        at_time: if input.at_time.is_empty() {
            "09:00".to_owned()
        } else {
            input.at_time
        },
        timezone: input.timezone,
        cron: input.cron,
        weekdays: input.weekdays,
        month_day: if input.month_day == 0 {
            1
        } else {
            input.month_day
        },
    };

    let (task_in, space_name, mut tell) = if !input.custom_app_slug.trim().is_empty()
        || !input.custom_app_tool.trim().is_empty()
    {
        if input
            .space
            .as_deref()
            .is_some_and(|sp| !sp.trim().is_empty())
        {
            return Err(
                AppError::invalid("space", "custom_app tasks do not run in a space").into(),
            );
        }
        (
            ScheduledTaskInput {
                name: input.name,
                kind: "custom_app".to_owned(),
                custom_app_slug: input.custom_app_slug,
                custom_app_tool: input.custom_app_tool,
                custom_app_args: input.custom_app_args,
                schedule: sc,
                enabled: true,
                max_minutes: input.max_minutes,
                ..ScheduledTaskInput::default()
            },
            String::new(),
            "Scheduled. It runs the Custom App tool directly without an LLM turn and only posts to their Inbox if a run fails; they can pause, change or delete it in [Scheduled](/scheduled).".to_owned(),
        )
    } else {
        let (space_id, space_name) = if let Some(ref raw_space) = input.space {
            resolve_scheduled_space(&ctx.deps, ws, s.user_id, raw_space).await?
        } else {
            default_scheduled_space(&ctx.deps, ws, &s).await?
        };
        (
            ScheduledTaskInput {
                name: input.name,
                kind: "prompt".to_owned(),
                instructions: input.instructions,
                persona_id: s.persona_id,
                space_id,
                schedule: sc,
                enabled: true,
                max_minutes: input.max_minutes,
                max_cost_micros: input.max_cost_micros,
                ..ScheduledTaskInput::default()
            },
            space_name,
            "Scheduled. It runs on its own with no time or cost cap unless configured, in a dedicated recurring chat in their Scheduled sidebar; they can follow up, pause, change or delete it right there or in [Scheduled](/scheduled).".to_owned(),
        )
    };

    let t = ctx
        .deps
        .runs
        .create_scheduled_task(ws, s.user_id, task_in)
        .await?;
    let mut href = "/scheduled".to_owned();
    if let Some(chat_id) = t.chat_id {
        href = format!("/chat/{chat_id}");
        tell = format!(
            "Scheduled. Its recurring chat is ready at [{}]({}) in their Scheduled sidebar; they can follow up, run now, or adjust its schedule there or in [Scheduled](/scheduled).",
            t.name, href
        );
    }
    let mut out = Map::new();
    out.insert("task_id".to_owned(), json!(t.id));
    out.insert("name".to_owned(), json!(t.name));
    out.insert("href".to_owned(), json!(href));
    out.insert("tell_the_person".to_owned(), json!(tell));
    if let Some(chat_id) = t.chat_id {
        out.insert("chat_id".to_owned(), json!(chat_id));
    }
    if let Some(space_id) = t.space_id {
        out.insert("space_id".to_owned(), json!(space_id));
    }
    if !space_name.is_empty() {
        out.insert("space".to_owned(), json!(space_name));
    }
    if let Some(next_run_at) = t.next_run_at {
        out.insert("next_run_at".to_owned(), json!(next_run_at));
    }
    Ok(Value::Object(out))
}

#[derive(Deserialize)]
struct CreateLearningModuleIn {
    #[serde(default)]
    topic: String,
    #[serde(default)]
    goal: String,
    #[serde(default)]
    level: String,
    #[serde(default)]
    minutes_budget: i64,
}

async fn create_learning_module(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let mut input: CreateLearningModuleIn = parse_args(args)?;
    let s = person_chat_scope(&ctx.deps, &ctx.caller, "create_learning_module").await?;
    if input.minutes_budget == 0 {
        input.minutes_budget = 60;
    }
    let course = ctx
        .deps
        .runs
        .start_course(
            ctx.caller.agent.workspace_id,
            s.user_id,
            CourseInput {
                topic: input.topic,
                goal: input.goal,
                level: input.level,
                minutes_budget: input.minutes_budget,
                persona_id: s.persona_id,
                origin_chat_id: Some(s.chat_id),
                origin_run_id: ctx.caller.run_id,
                ..CourseInput::default()
            },
        )
        .await?;
    let href = format!("/learn/{}", course.id);
    let tell = format!(
        "Started. Vesper shows the module as a card in this chat, with its progress and a button to open it in [Learn]({href}); you needn't repeat the link. It's drafting an outline now, which they review and approve before the lessons are written. Don't describe the module as ready yet."
    );
    Ok(json!({
        "module_id": course.id,
        "topic": course.topic,
        "state": course.state,
        "href": href,
        "tell_the_person": tell
    }))
}

// ---------------------------------------------------------------------------
// search_chats, read_chat
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct SearchChatsIn {
    #[serde(default)]
    query: String,
    #[serde(default)]
    any_persona: bool,
    #[serde(default)]
    limit: i32,
}

#[derive(Serialize)]
struct ChatHistoryHitOut {
    chat_id: Uuid,
    title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    persona: String,
    #[serde(skip_serializing_if = "is_false")]
    archived: bool,
    seq: i64,
    role: String,
    at: String,
    snippet: String,
}

async fn search_chats(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: SearchChatsIn = parse_args(args)?;
    let s = chat_history_scope(&ctx.deps, &ctx.caller).await?;
    let query = input.query.trim();
    if query.is_empty() {
        return Err(AppError::invalid("query", "say what to look for").into());
    }
    let limit = if input.limit <= 0 || input.limit > CHAT_HISTORY_MAX_LIMIT {
        CHAT_HISTORY_DEFAULT_LIMIT
    } else {
        input.limit
    };
    let rows = search_chat_history(
        &ctx.deps.pool,
        &SearchChatHistoryParams {
            row_limit: limit,
            query: query.to_owned(),
            workspace_id: ctx.caller.agent.workspace_id,
            user_id: s.user_id,
            current_chat_id: s.chat_id,
            any_persona: input.any_persona,
            persona_id: s.persona_id,
        },
    )
    .await?;
    let out: Vec<ChatHistoryHitOut> = rows
        .into_iter()
        .map(|r| ChatHistoryHitOut {
            chat_id: r.session_id,
            title: r.chat_title,
            persona: r.persona_name,
            archived: r.archived,
            seq: r.seq,
            role: r.role,
            at: format_utc_z(r.created_at),
            snippet: r.snippet.replace(['\u{e000}', '\u{e001}'], "**"),
        })
        .collect();
    let hint = if out.is_empty() {
        if !input.any_persona {
            "No past chats with you match. Say so rather than guessing; try other words, or any_persona if the person wants their other personas' chats searched."
        } else {
            "No past chats match. Say so rather than guessing; try other words or, if the person wants, any_persona."
        }
    } else {
        "Open one with read_chat(chat_id, around_seq) before relying on it: a snippet is only part of what was said."
    };
    Ok(json!({
        "chats": out,
        "hint": hint
    }))
}

#[derive(Deserialize)]
struct ReadChatIn {
    #[serde(default)]
    chat_id: String,
    #[serde(default)]
    around_seq: i64,
    #[serde(default)]
    limit: i32,
    #[serde(default)]
    any_persona: bool,
}

#[derive(Serialize)]
struct ChatHistoryMessageOut {
    seq: i64,
    role: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    persona: String,
    at: String,
    body: String,
    #[serde(skip_serializing_if = "is_false")]
    clipped: bool,
}

async fn read_chat(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: ReadChatIn = parse_args(args)?;
    let s = chat_history_scope(&ctx.deps, &ctx.caller).await?;
    let id = parse_uuid("chat_id", &input.chat_id)?;
    let ws = ctx.caller.agent.workspace_id;
    let chat = chat_history_session(
        &ctx.deps.pool,
        &ChatHistorySessionParams {
            id,
            workspace_id: ws,
            user_id: s.user_id,
            any_persona: input.any_persona,
            persona_id: s.persona_id,
        },
    )
    .await?
    .ok_or(AppError::NotFound)?;

    let limit = if input.limit <= 0 || input.limit > READ_CHAT_MAX_LIMIT {
        READ_CHAT_DEFAULT_LIMIT
    } else {
        input.limit
    };
    let after = if input.around_seq > 0 {
        (input.around_seq - i64::from(limit) / 4 - 1).max(0)
    } else {
        0
    };
    let rows = list_chat_messages(&ctx.deps.pool, chat.id, after, limit).await?;
    let names = persona_names(&ctx.deps, ws, s.user_id, chat.persona_id, &rows).await?;

    let mut msgs = Vec::with_capacity(rows.len());
    for m in &rows {
        if m.role != "user" && m.role != "assistant" {
            continue;
        }
        let (body, clipped) = if m.body_md.chars().count() > READ_CHAT_MAX_CHARS {
            (m.body_md.chars().take(READ_CHAT_MAX_CHARS).collect(), true)
        } else {
            (m.body_md.clone(), false)
        };
        let persona = if m.role == "assistant" {
            m.persona_id
                .or(chat.persona_id)
                .and_then(|pid| names.get(&pid).cloned())
                .unwrap_or_default()
        } else {
            String::new()
        };
        msgs.push(ChatHistoryMessageOut {
            seq: m.seq,
            role: m.role.clone(),
            persona,
            at: format_utc_z(m.created_at),
            body,
            clipped,
        });
    }

    let mut out = Map::new();
    out.insert("chat_id".to_owned(), json!(chat.id));
    out.insert("title".to_owned(), json!(chat.title));
    out.insert("archived".to_owned(), json!(chat.archived));
    out.insert(
        "created_at".to_owned(),
        json!(format_utc_z(chat.created_at)),
    );
    out.insert("messages".to_owned(), json!(msgs));
    if rows.len() == limit as usize {
        out.insert(
            "hint".to_owned(),
            json!(
                "There may be more: call read_chat again with around_seq set to the last seq here to read on (it repeats a few messages for context)."
            ),
        );
    }
    Ok(Value::Object(out))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListTurnTimingsIn {
    #[serde(default)]
    chat_id: Option<String>,
    #[serde(default)]
    run_id: Option<String>,
    #[serde(default)]
    persona: Option<String>,
    #[serde(default)]
    harness: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    #[serde(default)]
    session_mode: Option<String>,
    #[serde(default)]
    node_id: Option<String>,
    #[serde(default)]
    first_turn_only: bool,
    #[serde(default)]
    since: Option<String>,
    #[serde(default)]
    until: Option<String>,
    #[serde(default)]
    limit: Option<i64>,
}

fn opt_trimmed_str(raw: Option<String>) -> Option<String> {
    raw.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

fn parse_opt_rfc3339(
    field: &'static str,
    raw: Option<String>,
) -> Result<Option<DateTime<Utc>>, McpError> {
    match opt_trimmed_str(raw) {
        Some(s) => DateTime::parse_from_rfc3339(&s)
            .map(|dt| Some(dt.with_timezone(&Utc)))
            .map_err(|_| AppError::invalid(field, "must be an RFC 3339 timestamp").into()),
        None => Ok(None),
    }
}

async fn list_turn_timings(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let s = chat_scope_for(&ctx.deps, &ctx.caller)
        .await?
        .ok_or_else(|| {
            McpError::conflict("list_turn_timings only works in a chat with a person")
        })?;
    let input: ListTurnTimingsIn = parse_args(args)?;
    let chat_id = match opt_trimmed_str(input.chat_id) {
        Some(raw) => Some(parse_uuid("chat_id", &raw)?),
        None => None,
    };
    let run_id = match opt_trimmed_str(input.run_id) {
        Some(raw) => Some(parse_uuid("run_id", &raw)?),
        None => None,
    };
    let since = parse_opt_rfc3339("since", input.since)?;
    let until = parse_opt_rfc3339("until", input.until)?;
    if let (Some(from), Some(to)) = (since, until)
        && to < from
    {
        return Err(AppError::invalid("until", "must not be before since").into());
    }
    let limit = match input.limit {
        None => TURN_TIMINGS_DEFAULT_LIMIT,
        Some(v) if (1..=TURN_TIMINGS_MAX_LIMIT).contains(&v) => v,
        Some(_) => {
            return Err(AppError::invalid(
                "limit",
                format!("must be between 1 and {TURN_TIMINGS_MAX_LIMIT}"),
            )
            .into());
        }
    };

    let filter = TurnTimingFilter {
        workspace_id: ctx.caller.agent.workspace_id,
        viewer_user_id: s.user_id,
        chat_id,
        run_id,
        persona: opt_trimmed_str(input.persona),
        harness: opt_trimmed_str(input.harness),
        model: opt_trimmed_str(input.model),
        effort: opt_trimmed_str(input.effort),
        session_mode: opt_trimmed_str(input.session_mode),
        node_id: opt_trimmed_str(input.node_id),
        first_turn_only: input.first_turn_only,
        since,
        until,
        limit,
    };

    let mut turns = store_list_turn_timings(&ctx.deps.pool, &filter).await?;
    // Never leak another persona's/chat's title through telemetry.
    for entry in &mut turns {
        let same_chat = entry.chat_id == Some(s.chat_id);
        let same_persona = s.persona_id.is_some() && entry.persona_id == s.persona_id;
        if !same_chat && !same_persona {
            entry.chat_title = None;
        }
    }
    let summary = summarize_turn_timings(&turns);
    Ok(json!({
        "summary": summary,
        "turns": turns,
    }))
}

async fn persona_names(
    deps: &Deps,
    ws: Uuid,
    user: Uuid,
    host: Option<Uuid>,
    rows: &[ChatMessage],
) -> Result<HashMap<Uuid, String>, McpError> {
    let mut out = HashMap::new();
    let mut ids = Vec::with_capacity(rows.len() + 1);
    if let Some(h) = host {
        ids.push(h);
    }
    for m in rows {
        if let Some(pid) = m.persona_id {
            ids.push(pid);
        }
    }
    for id in ids {
        if out.contains_key(&id) {
            continue;
        }
        match persona_store::get_persona(&deps.pool, id, ws, user).await? {
            Some(p) => {
                out.insert(id, p.name);
            }
            None => {
                out.insert(id, String::new());
            }
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// list_scheduled_tasks, update_scheduled_task, delete_scheduled_task
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct LastRunOut {
    state: String,
    started_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "String::is_empty")]
    error: String,
}

#[derive(Serialize)]
struct ChatScheduledTaskOut {
    task_id: Uuid,
    name: String,
    kind: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    instructions: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    custom_app_slug: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    custom_app_tool: String,
    frequency: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    at_time: String,
    timezone: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    weekdays: Vec<i32>,
    #[serde(skip_serializing_if = "is_zero_i32")]
    month_day: i32,
    #[serde(skip_serializing_if = "String::is_empty")]
    cron: String,
    enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_run_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    space_id: Option<Uuid>,
    #[serde(skip_serializing_if = "String::is_empty")]
    space: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    chat_id: Option<Uuid>,
    #[serde(skip_serializing_if = "String::is_empty")]
    href: String,
    revision: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_run: Option<LastRunOut>,
}

fn to_chat_scheduled_task(
    t: &ScheduledTask,
    space: String,
    custom_app_slug: String,
    last_run: Option<LastRunOut>,
) -> ChatScheduledTaskOut {
    let href = t
        .chat_id
        .map_or_else(|| "/scheduled".to_owned(), |id| format!("/chat/{id}"));
    let custom_app_tool = if t.kind == "custom_app" {
        t.custom_app_tool.clone()
    } else {
        String::new()
    };
    let (at_time, weekdays, month_day, cron) = match t.frequency.as_str() {
        "cron" => (String::new(), Vec::new(), 0, t.cron.clone()),
        "weekly" => (t.at_time.clone(), t.weekdays.clone(), 0, String::new()),
        "monthly" => (t.at_time.clone(), Vec::new(), t.month_day, String::new()),
        _ => (t.at_time.clone(), Vec::new(), 0, String::new()),
    };
    ChatScheduledTaskOut {
        task_id: t.id,
        name: t.name.clone(),
        kind: t.kind.clone(),
        instructions: t.instructions.clone(),
        custom_app_slug,
        custom_app_tool,
        frequency: t.frequency.clone(),
        at_time,
        timezone: t.timezone.clone(),
        weekdays,
        month_day,
        cron,
        enabled: t.enabled,
        next_run_at: t.next_run_at,
        space_id: t.space_id,
        space,
        chat_id: t.chat_id,
        href,
        revision: t.revision,
        last_run,
    }
}

async fn resolve_scheduled_space(
    deps: &Deps,
    ws: Uuid,
    user: Uuid,
    raw: &str,
) -> Result<(Option<Uuid>, String), McpError> {
    let r = raw.trim();
    if r.is_empty() {
        return Ok((None, String::new()));
    }
    let spaces = list_chat_spaces(&deps.pool, ws, user).await?;
    let ref_id = Uuid::parse_str(r).ok();
    let mut matched: Vec<&ChatSpace> = Vec::new();
    for sp in &spaces {
        if ref_id == Some(sp.id) {
            matched = vec![sp];
            break;
        }
        if sp.name.eq_ignore_ascii_case(r) || sp.name.to_lowercase() == r.to_lowercase() {
            matched.push(sp);
        }
    }
    if matched.len() > 1 {
        return Err(AppError::invalid(
            "space",
            format!("ambiguous space {r:?}; pass its space id instead"),
        )
        .into());
    }
    if let Some(sp) = matched.first() {
        return Ok((Some(sp.id), sp.name.clone()));
    }
    Err(AppError::invalid("space", format!("no space {r:?}")).into())
}

async fn default_scheduled_space(
    deps: &Deps,
    ws: Uuid,
    s: &ChatScope,
) -> Result<(Option<Uuid>, String), McpError> {
    if let Some(sid) = s.space_id
        && let Some(sp) = get_chat_space(&deps.pool, sid, ws, s.user_id).await?
        && sp.app.is_none()
    {
        return Ok((Some(sp.id), sp.name));
    }
    Ok((None, String::new()))
}

async fn list_scheduled_tasks(ctx: ToolContext, _args: Value) -> Result<Value, McpError> {
    let s = person_chat_scope(&ctx.deps, &ctx.caller, "list_scheduled_tasks").await?;
    let ws = ctx.caller.agent.workspace_id;
    let rows = store_list_scheduled_tasks(&ctx.deps.pool, ws, s.user_id).await?;
    let recent = recent_scheduled_runs(&ctx.deps.pool, ws, s.user_id).await?;
    let spaces = list_chat_spaces(&ctx.deps.pool, ws, s.user_id).await?;
    let space_by_id: HashMap<Uuid, String> =
        spaces.into_iter().map(|sp| (sp.id, sp.name)).collect();

    let app_rows: Vec<(Uuid, String)> =
        sqlx::query_as("SELECT id, slug FROM custom_apps WHERE workspace_id = $1 AND user_id = $2")
            .bind(ws)
            .bind(s.user_id)
            .fetch_all(&ctx.deps.pool)
            .await?;
    let app_slugs: HashMap<Uuid, String> = app_rows.into_iter().collect();

    let out: Vec<ChatScheduledTaskOut> = rows
        .iter()
        .map(|t| {
            let space = t
                .space_id
                .and_then(|id| space_by_id.get(&id).cloned())
                .unwrap_or_default();
            let app_slug = t
                .custom_app_id
                .and_then(|id| app_slugs.get(&id).cloned())
                .unwrap_or_default();
            let last_run = recent
                .iter()
                .find(|r| r.task_id == t.id)
                .map(|r| LastRunOut {
                    state: r.state.clone(),
                    started_at: r.started_at,
                    error: r.error.clone(),
                });
            to_chat_scheduled_task(t, space, app_slug, last_run)
        })
        .collect();

    Ok(json!({
        "tasks": out,
        "href": "/scheduled"
    }))
}

#[derive(Deserialize)]
struct UpdateScheduledTaskIn {
    #[serde(default)]
    task_id: String,
    #[serde(default)]
    revision: i32,
    name: Option<String>,
    instructions: Option<String>,
    space: Option<String>,
    enabled: Option<bool>,
    frequency: Option<String>,
    at_time: Option<String>,
    timezone: Option<String>,
    weekdays: Option<Vec<i32>>,
    month_day: Option<i32>,
    cron: Option<String>,
}

async fn update_scheduled_task(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: UpdateScheduledTaskIn = parse_args(args)?;
    let s = person_chat_scope(&ctx.deps, &ctx.caller, "update_scheduled_task").await?;
    let task_id = parse_uuid("task_id", &input.task_id)?;
    let ws = ctx.caller.agent.workspace_id;
    let t = get_scheduled_task(&ctx.deps.pool, task_id, ws, s.user_id)
        .await?
        .ok_or_else(|| AppError::invalid("task_id", format!("no scheduled task {task_id}")))?;

    if input.instructions.is_some() && t.kind != "prompt" {
        if t.kind == "custom_app" {
            return Err(AppError::invalid(
                "instructions",
                "this task runs a Custom App tool; change the app instead",
            )
            .into());
        }
        return Err(AppError::invalid(
            "instructions",
            "this task runs a workflow; change the workflow instead",
        )
        .into());
    }

    let mut space_name = String::new();
    let mut space_id = t.space_id;
    if let Some(sid) = space_id
        && let Ok(Some(sp)) = get_chat_space(&ctx.deps.pool, sid, ws, s.user_id).await
    {
        space_name = sp.name;
    }
    if let Some(ref raw_space) = input.space {
        if t.kind == "custom_app" && !raw_space.trim().is_empty() {
            return Err(
                AppError::invalid("space", "custom_app tasks do not run in a space").into(),
            );
        }
        let (resolved_id, resolved_name) =
            resolve_scheduled_space(&ctx.deps, ws, s.user_id, raw_space).await?;
        space_id = resolved_id;
        space_name = resolved_name;
    }

    let mut app_slug = String::new();
    let mut app_args: Option<Map<String, Value>> = None;
    if t.kind == "custom_app" {
        if let Some(app_id) = t.custom_app_id {
            let slug: Option<String> = sqlx::query_scalar(
                "SELECT a.slug FROM custom_apps a \
                 JOIN custom_app_versions v ON v.app_id = a.id AND v.seq = a.current_seq \
                 WHERE a.workspace_id = $1 AND a.user_id = $2 AND a.id = $3",
            )
            .bind(ws)
            .bind(s.user_id)
            .bind(app_id)
            .fetch_optional(&ctx.deps.pool)
            .await?;
            if let Some(sl) = slug {
                app_slug = sl;
            }
        }
        if let Some(obj) = t.custom_app_args.as_object() {
            app_args = Some(obj.clone());
        }
    }

    let mut next = ScheduledTaskInput {
        revision: input.revision,
        name: t.name.clone(),
        kind: t.kind.clone(),
        instructions: t.instructions.clone(),
        workflow_id: t.workflow_id,
        persona_id: t.persona_id,
        space_id,
        chat_id: None,
        connector_ids: t.connector_ids.clone(),
        custom_app_slug: app_slug.clone(),
        custom_app_tool: t.custom_app_tool.clone(),
        custom_app_args: app_args,
        enabled: t.enabled,
        fresh_chat_per_run: t.fresh_chat_per_run,
        fresh_context_per_run: Some(t.fresh_context_per_run),
        max_minutes: t.max_minutes,
        max_cost_micros: t.max_cost_micros,
        schedule: Schedule {
            frequency: t.frequency.clone(),
            weekdays: t.weekdays.clone(),
            month_day: t.month_day,
            at_time: t.at_time.clone(),
            timezone: t.timezone.clone(),
            cron: t.cron.clone(),
        },
    };
    if let Some(v) = input.name {
        next.name = v;
    }
    if let Some(v) = input.instructions {
        next.instructions = v;
    }
    if let Some(v) = input.frequency {
        next.schedule.frequency = v;
    }
    if let Some(v) = input.at_time {
        next.schedule.at_time = v;
    }
    if let Some(v) = input.timezone {
        next.schedule.timezone = v;
    }
    if let Some(v) = input.cron {
        next.schedule.cron = v;
    }
    if let Some(v) = input.enabled {
        next.enabled = v;
    }
    if let Some(v) = input.weekdays {
        next.schedule.weekdays = v;
    }
    if let Some(v) = input.month_day {
        next.schedule.month_day = v;
    }

    let updated = ctx
        .deps
        .runs
        .update_scheduled_task(ws, s.user_id, t.id, next)
        .await?;
    let href = updated
        .chat_id
        .map_or_else(|| "/scheduled".to_owned(), |id| format!("/chat/{id}"));
    Ok(json!({
        "task": to_chat_scheduled_task(&updated, space_name, app_slug, None),
        "href": href,
        "tell_the_person": "Changed. Say what's different and when it next runs; they can review it in [Scheduled](/scheduled)."
    }))
}

#[derive(Deserialize)]
struct DeleteScheduledTaskIn {
    #[serde(default)]
    task_id: String,
}

async fn delete_scheduled_task(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: DeleteScheduledTaskIn = parse_args(args)?;
    let s = person_chat_scope(&ctx.deps, &ctx.caller, "delete_scheduled_task").await?;
    let task_id = parse_uuid("task_id", &input.task_id)?;
    let n = store_delete_scheduled_task(
        &ctx.deps.pool,
        task_id,
        ctx.caller.agent.workspace_id,
        s.user_id,
    )
    .await?;
    if n == 0 {
        return Err(AppError::invalid("task_id", format!("no scheduled task {task_id}")).into());
    }
    Ok(json!({
        "task_id": task_id,
        "state": "deleted",
        "tell_the_person": "Deleted: it won't run again."
    }))
}

// ---------------------------------------------------------------------------
// list_local_models
// ---------------------------------------------------------------------------

#[path = "chat/mesh.rs"]
mod mesh;

fn require_local_models(deps: &Deps) -> Result<&LocalModelService, McpError> {
    deps.local_models
        .as_deref()
        .ok_or_else(|| McpError::conflict("Local models service is not configured"))
}

async fn list_local_models(ctx: ToolContext, _args: Value) -> Result<Value, McpError> {
    let s = person_chat_scope(&ctx.deps, &ctx.caller, "list_local_models").await?;
    let svc = require_local_models(&ctx.deps)?;
    let ws = ctx.caller.agent.workspace_id;
    let providers = svc.list_providers(ws).await?;
    let models = svc.local_models_for_catalog(ws).await?;
    let (local_only, reason) = svc
        .effective_local_only(ws, s.space_id, s.persona_id, Some(s.chat_id))
        .await?;
    Ok(json!({
        "providers": providers,
        "models": models,
        "mesh_capabilities": mesh::capabilities(&ctx),
        "chat_local_only": local_only,
        "local_only_source": reason
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connector_unusable_reason_names_the_first_missing_requirement() {
        let (id, other, space, other_space) = (
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
        );
        let reason = |bound, allow: Option<&[Uuid]>, scope: Option<&[Uuid]>, chat_space| {
            connector_unusable_reason(bound, id, allow, scope, chat_space)
        };
        assert_eq!(reason(true, None, None, None), None);
        assert_eq!(reason(true, Some(&[id]), Some(&[space]), Some(space)), None);
        assert_eq!(reason(true, None, Some(&[]), None), None);
        assert_eq!(
            reason(false, Some(&[other]), Some(&[other_space]), Some(space)),
            Some("missing_persona_binding")
        );
        assert_eq!(
            reason(true, Some(&[other]), None, None),
            Some("not_in_chat_allowlist")
        );
        assert_eq!(
            reason(true, Some(&[]), None, None),
            Some("not_in_chat_allowlist")
        );
        assert_eq!(
            reason(true, None, Some(&[other_space]), Some(space)),
            Some("outside_space_scope")
        );
        assert_eq!(
            reason(true, None, Some(&[space]), None),
            Some("outside_space_scope")
        );
    }
}
