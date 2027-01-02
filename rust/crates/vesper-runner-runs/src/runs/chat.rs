//! Chats with the Personal Assistant: their frozen capabilities
//! ([`ChatCaps`], [`chat_spec`]), starting and posting to them, queuing
//! turns on a segment run (switching harness, model, effort and
//! capabilities between messages, and rolling a full context over), and
//! renaming, archiving, moving and deleting them.
//!
//! Chats depend on sibling modules that aren't fully implemented yet. The
//! parts they need are submodules declared here, each saying what it leaves
//! out: `chat_personas`, `chat_interrupt`, `chat_classifiers`,
//! `chat_checklists`, `chat_compact` and `spaces`.
//! Domains outside `runs` that chats reach (context refs, handoff
//! canvases and git briefs, research and workflow runs, YouTube
//! transcripts) join [`Service`] as narrow port traits (this crate can't depend
//! on their domain crates). Every port but [`TranscriptPrefetcher`] has a
//! production adapter in `vesper-http-base`; that one has none yet.

use std::collections::{BTreeMap, HashSet};

use chrono::{DateTime, Utc};
use futures_util::future::BoxFuture;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::auth::UserEmails;
use vesper_core::error::AppError;
use vesper_harness::agentdef::{
    CUSTOM_APP_MCP_PREFIX, McpServer, Mode, OPTION_ASIDE, OPTION_EVAL, OPTION_FEATURES_OFF,
    OPTION_IMAGE_GENERATION, OPTION_OUTSIDE_SPACE, OPTION_PLAN_MODE, OPTION_SUBAGENTS,
    OPTION_VESPER_WEB_SEARCH, OPTION_WEB_SEARCH, OptionalFeature, Resolved, ResolvedScope,
    SECRETS_MCP_NAME, Source, caps_of, features_off, mode_for,
};

mod preparation;

use super::chat_checklists;
use super::chat_compact::{
    HANDOFF_FETCH_CHARS, HANDOFF_ROWS, effective_chat_auto_rollover_with_workspace,
    handoff_message, stream_needs_session_rollover,
};
use super::chat_interrupt::{
    LAST_USER_SEQ, interrupt_note, replaced_turn_note, stop_chat_turn, unanswered_note,
};
use super::chat_personas::{chat_speaker_id, relay_limit_in, route_human_message};
use super::chat_tools::chat_tools_for;
use super::coordinator_spec::{coordinator_tools_for, is_coordinator_chat, space_coordinator_spec};
use super::execution::{
    DesiredExecution, apply_execution_options, desired_execution, resolve_chat_execution,
    segment_matches,
};
use super::handoff::{
    COMPACT_LEAD, FORK_LEAD, HANDOFF_FOOTER, HandoffContext, HandoffOptions, RELAY_FOOTER,
    render_handoff_with,
};
use super::spaces::{chat_space, chat_space_of};
use super::{
    PURPOSE_CHAT, PURPOSE_SPACE_COORDINATOR, Service, TERMINAL, event, recompute_agent_status, spec,
};
use crate::agents::assistant::{assistant_instructions_for, ensure_assistant};
use crate::agents::{Agent, resolve};
use crate::chatmodels::{Catalog, Selection, auto_effort, auto_model};
use crate::execution::{SEGMENT_REASON_BACKEND_CHANGED, is_host_class, run_host_approval_mode};
use crate::personas::store::{Persona, default_persona, get_persona};
use crate::repositories::{self, Owner};
use crate::store::chat::{
    self as qc, AppendChatMessageParams, CreateChatSessionParams, SetChatSelectionParams,
    SetChatSpeakerParams,
};
use crate::store::models::{ChatMessage, ChatSession, ChatSpace, Run, RunTurn};
use crate::store::runs::{self as q, CreateRunParams};
use crate::store::{chat_spaces, chat_suggestions, runner};

use super::attachments::MAX_CHAT_ATTACHMENTS;

/// A database error the caller only logs.
fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

/// A `:one` query's row: none is an internal error.
pub(super) fn one<T>(r: sqlx::Result<Option<T>>) -> Result<T, AppError> {
    r.map_err(db)?
        .ok_or_else(|| AppError::internal(sqlx::Error::RowNotFound))
}

/// A child thread paused on its token budget.
pub(super) const COORDINATOR_STATE_PAUSED_BUDGET: &str = "paused_budget";

/// What a chat's persona lets it do beyond answering, loaded fresh from the
/// chat and its persona whenever a segment is created or checked. Only these
/// structured values widen the frozen spec (ADR "Assistant personas"); a
/// persona's free text never does.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChatCaps {
    /// The persona's `can_code`: the chat may write and run code in its
    /// workspace. `repo_url` is its active repository; a repository-less
    /// coding chat can attach one during a turn.
    pub code: bool,
    pub repo_url: String,
    /// The branches the chat's persona has pushed so far, in order.
    pub work_branches: Vec<String>,
    pub images: bool,
    /// The slugs of the MCP connectors the persona may use here.
    pub connectors: Vec<String>,
    /// Whether the persona may use any of the person's API secrets here;
    /// their values stay in Vesper.
    pub secrets: bool,
    /// Custom apps with bundled MCP servers this chat may use.
    pub custom_apps: Vec<String>,
    /// A chat answering a question about its parent's running reply: it
    /// reads, and changes nothing.
    pub aside: bool,
    /// Whether a real Vesper web_search backend (Brave, Tavily, or SearXNG)
    /// is configured via env vars or workspace secrets.
    pub vesper_web_search: bool,
    /// The chat is in Chat, outside every Space: quick answers and
    /// personal-assistant errands. A coding persona answers without code
    /// there; moving the chat into a Space gives the next segment its code.
    pub outside_space: bool,
    /// The optional features the chat's workspace has turned off: their
    /// tools and guidance stay out of the chat. Empty means none are off,
    /// which is what runs that aren't a person's chat get.
    pub features_off: Vec<OptionalFeature>,
    /// The chat is in Plan mode: its turns read and plan, and change nothing
    /// in the repository, Knowledge or outside services. Narrows every other
    /// capability without changing the segment's workspace.
    pub plan: bool,
}

impl ChatCaps {
    /// Whether the chat may write and run code in its workspace.
    pub fn coding(&self) -> bool {
        self.code && !self.outside_space
    }

    /// Whether the chat works in a checked-out repository, with branches and
    /// pushes, rather than an empty scratch workspace.
    pub fn repo_coding(&self) -> bool {
        self.coding() && !self.repo_url.is_empty()
    }

    /// A coding persona answering in Chat: code waits for a Space.
    pub fn code_needs_space(&self) -> bool {
        self.code && self.outside_space
    }
}

/// What a coding chat is granted; every other scope stays denied.
const CODE_SCOPES: [&str; 3] = ["repo:read", "repo:write", "tests:run"];

fn scope_modes(r: &Resolved) -> BTreeMap<String, Mode> {
    r.scopes
        .iter()
        .map(|s| (s.scope.clone(), s.mode.clone()))
        .collect()
}

/// Whether a scope entry (possibly a wildcard) covers `scope`.
fn covers(pattern: &str, scope: &str) -> bool {
    let (pattern, denied) = (pattern.to_owned(), Mode::Denied);
    mode_for([(&pattern, &denied)], scope).1
}

fn persona_scope(scope: &str, mode: Mode) -> ResolvedScope {
    ResolvedScope {
        scope: scope.to_owned(),
        mode,
        source: Source::Persona,
    }
}

fn vesper_connector(name: String) -> McpServer {
    McpServer {
        name,
        url: "vesper".to_owned(),
        connector: true,
        ..McpServer::default()
    }
}

/// Default per-turn runtime limit for chat sessions.
pub const DEFAULT_CHAT_MAX_RUNTIME: &str = "4h";

/// Freezes a conversation's capabilities after project overrides.
pub fn chat_spec(r: &Resolved, caps: &ChatCaps) -> Resolved {
    let mut r = r.clone();
    r.budget.max_runtime = DEFAULT_CHAT_MAX_RUNTIME.to_owned();
    let (wiki_mode, wiki_set) = mode_for(&scope_modes(&r), "wiki:write");
    for s in &mut r.scopes {
        s.mode = Mode::Denied;
    }
    let coding = caps.coding();
    if coding {
        // The strictest matching entry wins, so a denied wildcard like
        // repo:* would cancel the grants below: drop every entry that covers
        // one.
        r.scopes
            .retain(|s| !CODE_SCOPES.iter().any(|c| covers(&s.scope, c)));
        for scope in CODE_SCOPES {
            r.scopes.push(persona_scope(scope, Mode::Allowed));
        }
    }
    if !wiki_set || wiki_mode != Mode::Denied {
        // write_note is a chat tool, but a chat never publishes to the
        // shared wiki: what the persona may write becomes a suggestion the
        // person accepts or rejects. A persona that doesn't mention
        // wiki:write gets suggestions too; only an explicit denial keeps it
        // out.
        r.scopes.retain(|s| !covers(&s.scope, "wiki:write"));
        r.scopes
            .push(persona_scope("wiki:write", Mode::RequiresApproval));
    }
    r.services = Vec::new();
    r.setup = Vec::new();
    r.mcp_servers = caps
        .connectors
        .iter()
        .map(|slug| vesper_connector(slug.clone()))
        .collect();
    if caps.secrets {
        r.mcp_servers
            .push(vesper_connector(SECRETS_MCP_NAME.to_owned()));
    }
    for slug in &caps.custom_apps {
        r.mcp_servers
            .push(vesper_connector(format!("{CUSTOM_APP_MCP_PREFIX}{slug}")));
    }
    // web_search turns on the harness's own web search and page fetch tools
    // for every chat, coding or not (ADR "Assistant web access").
    let mut opts = BTreeMap::new();
    if coding {
        opts.insert("sandbox".to_owned(), "workspace-write".to_owned());
    } else {
        opts.insert("sandbox".to_owned(), "read-only".to_owned());
        opts.insert("readonly".to_owned(), "true".to_owned());
    }
    opts.insert(OPTION_WEB_SEARCH.to_owned(), "true".to_owned());
    if caps.vesper_web_search {
        opts.insert(OPTION_VESPER_WEB_SEARCH.to_owned(), "true".to_owned());
    }
    // Inline-image harnesses (Codex) generate images with their own tool and
    // copy them into the workspace outbox; others use generate_image.
    let inline_images = caps_of(&r.harness).chat_inline_image_gen;
    if caps.images && inline_images {
        opts.insert(OPTION_IMAGE_GENERATION.to_owned(), "true".to_owned());
    }
    if caps.aside {
        opts.insert(OPTION_ASIDE.to_owned(), "true".to_owned());
    } else if caps.outside_space {
        // Chat answers directly: sub agents are Space tools, and the MCP
        // server lists the slimmer chat profile for this option.
        opts.insert(OPTION_OUTSIDE_SPACE.to_owned(), "true".to_owned());
        opts.insert(OPTION_SUBAGENTS.to_owned(), "false".to_owned());
    }
    if !caps.features_off.is_empty() {
        let keys: Vec<&str> = caps.features_off.iter().map(|f| f.key()).collect();
        opts.insert(OPTION_FEATURES_OFF.to_owned(), keys.join(","));
    }
    if caps.plan {
        opts.insert(OPTION_PLAN_MODE.to_owned(), "true".to_owned());
    }
    r.harness_options = opts;
    r.repository = None;
    r.fallbacks = Vec::new(); // A chat segment never switches harness or model implicitly.
    // Every chat is the Personal Assistant, whichever agent it was started with.
    r.instructions =
        assistant_instructions_for(coding, caps.images, inline_images, &caps.features_off);
    r
}

/// Loads a chat's capabilities from the persona answering it (its speaker,
/// else its host), which must belong to the chat's creator (a deleted
/// persona gives none).
pub(crate) async fn chat_caps(
    conn: &mut PgConnection,
    chat: &ChatSession,
) -> Result<ChatCaps, AppError> {
    // The workspace's choice, not the persona's: it holds for every chat.
    let features_off = super::features::workspace_features_off(conn, chat.workspace_id).await?;
    if chat.parent_chat_id.is_some() {
        // None of the persona's capabilities: no shell, images, connectors
        // or secrets, whatever the persona answering the parent may use.
        return Ok(ChatCaps {
            aside: true,
            features_off,
            ..ChatCaps::default()
        });
    }
    let no_persona = ChatCaps {
        outside_space: chat.space_id.is_none(),
        features_off: features_off.clone(),
        plan: chat.plan_mode,
        ..ChatCaps::default()
    };
    let Some(id) = chat_speaker_id(chat) else {
        return Ok(no_persona);
    };
    let Some(p) = get_persona(&mut *conn, id, chat.workspace_id, chat.created_by)
        .await
        .map_err(db)?
    else {
        return Ok(no_persona);
    };
    // Saved repositories are discovery shortcuts. Only the coding capability
    // grants a shell; GitHub credentials decide repository access.
    let code = p.can_code;
    // ConnectorsForPersona (connectors.sql): what this persona may use; a
    // chat's list, when it has one, narrows it, and Space bindings filter
    // Space-scoped plugins to their bound Spaces.
    let connectors: Vec<String> = sqlx::query_scalar(
        "SELECT c.slug FROM connectors c JOIN connector_personas cp ON cp.connector_id = c.id
         WHERE c.workspace_id = $1 AND c.user_id = $2 AND cp.persona_id = $3
           AND ($4::uuid[] IS NULL OR c.id = ANY($4::uuid[]))
           AND (c.space_ids IS NULL OR cardinality(c.space_ids) = 0
                OR ($5::uuid IS NOT NULL AND $5::uuid = ANY(c.space_ids)))
         ORDER BY c.slug",
    )
    .bind(chat.workspace_id)
    .bind(chat.created_by)
    .bind(p.id)
    .bind(chat.connector_ids.as_deref())
    .bind(chat.space_id)
    .fetch_all(&mut *conn)
    .await
    .map_err(db)?;
    // UserSecretsForPersona (user_secrets.sql), likewise narrowed.
    let secrets: Vec<Uuid> = sqlx::query_scalar(
        "SELECT s.id FROM user_secrets s JOIN user_secret_personas sp ON sp.secret_id = s.id
         WHERE s.workspace_id = $1 AND s.user_id = $2 AND sp.persona_id = $3
           AND ($4::uuid[] IS NULL OR s.id = ANY($4::uuid[]))
         ORDER BY s.handle",
    )
    .bind(chat.workspace_id)
    .bind(chat.created_by)
    .bind(p.id)
    .bind(chat.secret_ids.as_deref())
    .fetch_all(&mut *conn)
    .await
    .map_err(db)?;
    let repo_url = chat.repo_url.clone().unwrap_or_default();
    let custom_apps = custom_app_mcps_for_chat(conn, chat, code && !repo_url.is_empty()).await?;
    let vesper_web_search = has_vesper_web_search_backend(conn, chat.workspace_id).await?;
    Ok(ChatCaps {
        code,
        repo_url,
        work_branches: chat.work_branches.clone(),
        images: p.can_generate_images,
        connectors,
        secrets: !secrets.is_empty(),
        custom_apps,
        aside: false,
        vesper_web_search,
        outside_space: chat.space_id.is_none(),
        features_off,
        plan: chat.plan_mode,
    })
}

/// Env var / workspace secret names that configure a real Vesper web_search
/// backend (SearXNG, Brave Search, or Tavily).
const WEB_SEARCH_BACKEND_KEYS: &[&str] = &[
    "VESPER_WEB_SEARCH_URL",
    "BRAVE_SEARCH_API_KEY",
    "VESPER_BRAVE_API_KEY",
    "TAVILY_API_KEY",
    "VESPER_TAVILY_API_KEY",
];

async fn has_vesper_web_search_backend(
    conn: &mut PgConnection,
    workspace_id: Uuid,
) -> Result<bool, AppError> {
    if WEB_SEARCH_BACKEND_KEYS
        .iter()
        .any(|k| std::env::var(k).ok().is_some_and(|v| !v.trim().is_empty()))
    {
        return Ok(true);
    }
    let keys: Vec<&str> = WEB_SEARCH_BACKEND_KEYS.to_vec();
    sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM secrets WHERE workspace_id = $1 AND name = ANY($2))::bool",
    )
    .bind(workspace_id)
    .bind(&keys)
    .fetch_one(&mut *conn)
    .await
    .map_err(db)
}

/// The custom apps whose MCP servers a chat is given: an app scoped to chats
/// goes to every chat, an app_only one to its own dock chat. A chat working
/// in a repository gets only its dock's app: every server it's given puts
/// its tools in each prompt, and a coding session has no use for, say, a
/// D&D bestiary (LAZYAGENTS-254).
async fn custom_app_mcps_for_chat(
    conn: &mut PgConnection,
    chat: &ChatSession,
    repo_coding: bool,
) -> Result<Vec<String>, AppError> {
    // ListCustomAppsWithMCP (custom_apps.sql), the columns read here.
    let rows: Vec<(String, Value)> = sqlx::query_as(
        "SELECT a.slug, a.manifest
         FROM custom_apps a
         JOIN custom_app_versions v ON v.app_id = a.id AND v.seq = a.current_seq
         WHERE a.workspace_id = $1 AND a.user_id = $2 AND v.bundle_mcp_js <> ''
         ORDER BY lower(a.name), a.id",
    )
    .bind(chat.workspace_id)
    .bind(chat.created_by)
    .fetch_all(&mut *conn)
    .await
    .map_err(db)?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let mut app_space_slug = String::new();
    if let Some(space_id) = chat.space_id
        && let Some(sp) = chat_spaces::get_chat_space_by_id(conn, space_id)
            .await
            .map_err(db)?
        && sp.user_id == chat.created_by
        && let Some(slug) = sp.app.as_deref().and_then(|a| a.strip_prefix("custom:"))
    {
        app_space_slug = slug.to_owned();
    }
    Ok(rows
        .into_iter()
        .filter(|(slug, manifest)| {
            // tool_scope is read as a string; anything else reads as "".
            let scope = manifest
                .get("tool_scope")
                .and_then(Value::as_str)
                .unwrap_or("");
            app_space_slug == *slug || (!repo_coding && (scope.is_empty() || scope == "chats"))
        })
        .map(|(slug, _)| slug)
        .collect())
}

/// Whether two chat specs can share a segment's workspace and CLI session:
/// coding, its sandbox, an aside's read-only mode and image generation
/// (whose outbox the segment's setup makes) shape the workspace the runner
/// prepared, so changing one needs a fresh segment. Everything else in
/// [`same_capabilities`] is refreshed in place.
fn same_workspace(a: &Resolved, b: &Resolved) -> bool {
    let key = |r: &Resolved| {
        let modes: Vec<Mode> = CODE_SCOPES.iter().map(|s| r.mode(s)).collect();
        let opts: Vec<String> = ["sandbox", "readonly", OPTION_ASIDE, OPTION_IMAGE_GENERATION]
            .iter()
            .map(|k| r.option(k).to_owned())
            .collect();
        (modes, opts)
    };
    key(a) == key(b)
}

/// Prefixed to a Plan message that follows a Plan reply: the person is
/// discussing the plan they have, so the reply amends it rather than
/// starting over. Whether they asked for a new one is the model's call.
pub(crate) const PLAN_FOLLOW_UP_NOTE: &str = "[Vesper: this message follows up on your plan. Answer it and amend the plan where it changes, restating only the steps that change; write a fresh plan only if the person asks for one.]\n\n";

/// The harness options a chat's capabilities set that a segment can change
/// between turns: each invocation reads them afresh.
const REFRESHED_OPTIONS: [&str; 4] = [
    OPTION_WEB_SEARCH,
    OPTION_VESPER_WEB_SEARCH,
    OPTION_FEATURES_OFF,
    OPTION_PLAN_MODE,
];

/// The segment's spec with `want`'s capabilities and instructions, keeping
/// what the segment chose itself (model, effort, and any other harness
/// option).
fn refresh_chat_spec(have: &Resolved, want: &Resolved) -> Resolved {
    let mut out = have.clone();
    out.instructions = want.instructions.clone();
    out.scopes = want.scopes.clone();
    out.mcp_servers = want.mcp_servers.clone();
    for k in REFRESHED_OPTIONS {
        match want.harness_options.get(k) {
            Some(v) => {
                out.harness_options.insert(k.to_owned(), v.clone());
            }
            None => {
                out.harness_options.remove(k);
            }
        }
    }
    out
}

/// Tells a resumed session what changed in its capabilities, so it doesn't
/// rely on what it concluded earlier in the conversation.
fn capability_notice(before: &Resolved, after: &Resolved) -> String {
    let mut changes = capability_changes(before, after);
    // The person switched it themselves, so only the model is told.
    let plan = |r: &Resolved| r.option(OPTION_PLAN_MODE) == "true";
    match (plan(before), plan(after)) {
        (false, true) => changes.push(
            "Plan mode is on: investigate and propose a plan, and change nothing until the person executes it".to_owned(),
        ),
        (true, false) => changes.push(
            "Plan mode is off: you may carry out the plan with your usual permissions".to_owned(),
        ),
        _ => {}
    }
    if after.instructions != before.instructions {
        changes.push("your instructions were updated: read AGENTS.md again".to_owned());
    }
    if changes.is_empty() {
        return String::new();
    }
    format!(
        "[Vesper: since your last message {}. These replace anything said earlier in this conversation about what you can do.]\n\n",
        changes.join("; ")
    )
}

/// The permission changes between two chat specs, in words the model and
/// the person both read.
fn capability_changes(before: &Resolved, after: &Resolved) -> Vec<String> {
    let connectors = |r: &Resolved| -> Vec<String> {
        r.mcp_servers
            .iter()
            .filter(|m| m.connector && m.name != SECRETS_MCP_NAME)
            .map(|m| m.name.clone())
            .collect()
    };
    let secrets = |r: &Resolved| r.mcp_servers.iter().any(|m| m.name == SECRETS_MCP_NAME);
    let mut changes = Vec::new();
    let (was, now) = (connectors(before), connectors(after));
    let added = missing_from(&now, &was);
    if !added.is_empty() {
        changes.push(format!("connectors you can now use: {}", added.join(", ")));
    }
    let removed = missing_from(&was, &now);
    if !removed.is_empty() {
        changes.push(format!(
            "connectors you can no longer use: {}",
            removed.join(", ")
        ));
    }
    let s = secrets(after);
    if s != secrets(before) {
        changes.push(
            if s {
                "you may now use the person's API secrets"
            } else {
                "you may no longer use the person's API secrets"
            }
            .to_owned(),
        );
    }
    let (a, b) = (after.mode("wiki:write"), before.mode("wiki:write"));
    if a != b {
        changes.push(format!("your wiki:write permission is now {}", a.as_str()));
    }
    let (was_off, now_off) = (features_off(before), features_off(after));
    let names = |fs: &[OptionalFeature], other: &[OptionalFeature]| -> Vec<&str> {
        fs.iter()
            .filter(|f| !other.contains(f))
            .map(|f| f.name())
            .collect()
    };
    let turned_off = names(&now_off, &was_off);
    if !turned_off.is_empty() {
        changes.push(format!(
            "features now off in this workspace: {}",
            turned_off.join(", ")
        ));
    }
    let turned_on = names(&was_off, &now_off);
    if !turned_on.is_empty() {
        changes.push(format!(
            "features now on in this workspace: {}",
            turned_on.join(", ")
        ));
    }
    changes
}

/// The line the person sees in the conversation where a chat picked up new
/// tools or permissions without restarting, or "" when nothing they'd
/// notice changed (an instructions update alone isn't shown).
fn refresh_note(capabilities: &[String], added: &[String], removed: &[String]) -> String {
    let mut parts: Vec<String> = capabilities
        .iter()
        .map(|c| {
            let c = c.strip_prefix("you ").unwrap_or(c);
            c.strip_prefix("your ").unwrap_or(c).to_owned()
        })
        .collect();
    let mut list = |label: &str, names: &[String]| {
        if names.is_empty() {
            return;
        }
        let shown = &names[..names.len().min(3)];
        let mut text = format!("{label}{}", shown.join(", "));
        let more = names.len() - shown.len();
        if more > 0 {
            text.push_str(&format!(" and {more} more"));
        }
        parts.push(text);
    };
    list("new tools: ", added);
    list("tools removed: ", removed);
    if parts.is_empty() {
        return String::new();
    }
    format!(
        "↻ Refreshed in this chat: {}. Same conversation, no restart.",
        parts.join("; ")
    )
}

/// Tells a resumed session which chat tools appeared or went away since it
/// was last told. A segment that never recorded its tools (from before they
/// were recorded) is told nothing: it can't be told what changed.
fn tool_notice(had: Option<&[String]>, have: &[String]) -> String {
    let Some(had) = had else {
        return String::new();
    };
    let (added, removed) = (missing_from(have, had), missing_from(had, have));
    if added.is_empty() && removed.is_empty() {
        return String::new();
    }
    let mut b = String::from("[Vesper: your tools changed since your last message.");
    if !added.is_empty() {
        b.push_str(&format!(" New: {}.", added.join(", ")));
    }
    if !removed.is_empty() {
        b.push_str(&format!(" Gone: {}.", removed.join(", ")));
    }
    b.push_str(" Your tool list is current; use it rather than anything said earlier about what you can do.]\n\n");
    b
}

/// The values of `a` that `b` lacks, in `a`'s order.
fn missing_from(a: &[String], b: &[String]) -> Vec<String> {
    a.iter().filter(|v| !b.contains(v)).cloned().collect()
}

/// Whether two chat specs grant the same persona capabilities: the modes of
/// wiki:write and the scopes a coding chat is granted, the sandbox,
/// read-only, image generation, web search and aside options, and the
/// connectors. Instructions and the rest of the assistant's
/// definition are left out on purpose, so editing them never ends a
/// segment, and neither does the persona pushing a new branch.
fn same_capabilities(a: &Resolved, b: &Resolved) -> bool {
    let key = |r: &Resolved| {
        let modes: Vec<Mode> = std::iter::once("wiki:write")
            .chain(CODE_SCOPES)
            .map(|s| r.mode(s))
            .collect();
        let opts: Vec<String> = [
            "sandbox",
            "readonly",
            OPTION_IMAGE_GENERATION,
            OPTION_WEB_SEARCH,
            OPTION_ASIDE,
            OPTION_FEATURES_OFF,
            OPTION_PLAN_MODE,
        ]
        .iter()
        .map(|k| r.option(k).to_owned())
        .collect();
        let mut connectors: Vec<String> = r
            .mcp_servers
            .iter()
            .filter(|m| m.connector)
            .map(|m| m.name.clone())
            .collect();
        connectors.sort_unstable();
        (modes, opts, connectors)
    };
    key(a) == key(b)
}

/// Opens an idle conversation with the Personal Assistant; its first message
/// creates the segment run. An empty harness/model keeps what the assistant
/// resolves to.
#[derive(Clone, Debug, Default)]
pub struct ChatInput {
    pub title: String,
    pub harness: String,
    pub model: String,
    /// A reasoning effort the model offers; empty is automatic.
    pub effort: String,
    /// One of the creator's personas; `None` means their default persona
    /// (none when they have no default). Fixed for the chat's life.
    pub persona_id: Option<Uuid>,
    /// A GitHub URL or owner/name. Empty keeps the legacy first repository
    /// default when present; the selection can change in the chat.
    pub repo_url: String,
    /// Keeps the chat out of chat lists, search and the dock, for a chat
    /// that lives behind another screen. Fixed for the chat's life.
    pub hidden: bool,
    /// Runs the chat without the person's memory or past chats, keeps it out
    /// of search, and the runner deletes it once it has sat idle for a day.
    pub temporary: bool,
    /// Keeps a coding persona's chat out of its repositories.
    pub no_repo: bool,
    /// When set, overrides which repositories attach at chat start (empty
    /// attaches none; used by Space composer context toggles).
    pub repo_urls: Option<Vec<String>>,
    /// Optionally links the created chat to a space task.
    pub task_id: Option<Uuid>,
    /// One of the creator's addresses for the chat's commits; empty leaves
    /// it unpicked (their primary is used). Only with a repository.
    pub commit_email: String,
    /// When set, narrows the persona's connectors for this chat.
    pub connector_ids: Option<Vec<Uuid>>,
    /// Puts the chat in one of the creator's spaces, whose defaults fill in
    /// the persona and connectors not given here.
    pub space_id: Option<Uuid>,
    /// Marks the chat as a Persona's continuous, endless personal Stream.
    pub is_stream: bool,
    pub message: Option<ChatMessageInput>,
}

/// A single human prompt. A non-empty harness/model is validated against
/// the catalog and stored on the chat. Context refs are resolved inside the
/// workspace and delivered to the turn.
#[derive(Clone, Debug, Default)]
pub struct ChatMessageInput {
    pub delivery_id: Option<Uuid>,
    pub body: String,
    pub harness: String,
    pub model: String,
    /// Switches the reasoning effort from this message on; empty keeps it,
    /// [`crate::chatmodels::EFFORT_DEFAULT`] clears it.
    pub effort: String,
    pub context_refs: Vec<ChatContextRef>,
    /// The poster's own unattached uploads; they're bound to the new message
    /// and delivered to its turn.
    pub attachment_ids: Vec<Uuid>,
    /// Asks for a plan to approve instead of an answer.
    pub research: bool,
    /// A message said out loud in Live Voice, answered short and quickly
    /// because it will be heard.
    pub voice: bool,
    /// Switches the chat's Plan mode from this message on; `None` keeps it.
    /// Stored on the chat, so relays and queued follow-ups inherit it.
    pub plan: Option<bool>,
    /// Goes ahead of `body` in the turn's prompt only; the stored message is
    /// what the person wrote. Set by Vesper, never by a request.
    pub(crate) preamble: String,
    /// Goes after `body` in the turn's prompt only. Set by Vesper, never by
    /// a request.
    pub(crate) suffix: String,
    /// Starts a fresh harness segment without prior-turn handoff or
    /// first-turn auto-titling (scheduled firings on persistent threads).
    pub(crate) fresh_context: bool,
    /// Suppresses the auto-titling note when the chat already carries a
    /// fixed title (e.g. a scheduled task's name).
    pub(crate) skip_first_turn_note: bool,
    /// The person wrote this message themselves (their own post, or a
    /// follow-up they queued): only such a turn may run on host. Set by
    /// [`ChatMessageInput::from_person`], never by a request.
    pub(crate) person_initiated: bool,
}

impl ChatMessageInput {
    /// Marks the message as the person's own, so its turn may run on host
    /// when the chat is set to. Only the person's own post and their queued
    /// follow-ups call this; anything else that posts into a chat (scheduled
    /// firings, bridges, PR feedback, relays, workers) runs in a microVM.
    #[must_use]
    pub fn from_person(mut self) -> Self {
        self.person_initiated = true;
        self
    }
}

#[cfg(any(test, feature = "test-support"))]
impl ChatMessageInput {
    /// A message carrying only `body`, for tests in other crates: the
    /// Vesper-set fields are crate-private, so they can't use a struct literal.
    #[doc(hidden)]
    pub fn with_body(body: String) -> Self {
        Self {
            body,
            ..Default::default()
        }
    }
}

/// How a turn treats the conversation before it.
#[derive(Clone, Debug, Default)]
pub(crate) struct ChatTurnOptions {
    /// Manual per-Wisp grant. Never set by a Persona or by workload defaults.
    pub(crate) wisp_host: bool,
    pub(crate) fresh_context: bool,
    pub(crate) skip_first_turn_note: bool,
    /// Marks the segment as an Eval Lab turn (`OPTION_EVAL`).
    pub(crate) eval: bool,
    /// Optional extra system instructions appended to `spec.instructions`.
    pub(crate) system_prompt: String,
    /// Started by the person (their message, a follow-up they queued, or
    /// their approving a switch): only such a turn may run on host.
    pub(crate) person_initiated: bool,
    /// Runs in a microVM whatever the chat's backend (the person chose to
    /// run a turn whose host machine is offline in a microVM instead).
    pub(crate) force_microvm: bool,
    /// Optional `run_turns.trigger` override (defaults to `"comment"`).
    pub(crate) trigger_override: Option<&'static str>,
}

/// Inputs for running a single Eval Lab case as a hidden `purpose = 'chat'` turn.
#[derive(Clone, Debug, Default)]
pub struct EvalTurnInput {
    pub title: String,
    pub harness: String,
    pub model: String,
    pub effort: String,
    pub persona_id: Option<Uuid>,
    pub system_prompt: String,
    pub prompt: String,
}

/// Identifiers of a queued Eval Lab chat turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EvalTurnHandle {
    pub chat_id: Uuid,
    pub run_id: Uuid,
    pub turn_id: Uuid,
    pub harness: String,
    pub model: String,
}

/// Something a person attached to a chat message, stored as-is in
/// `chat_messages.context_refs`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ChatContextRef {
    /// artifact, section, ticket, page, canvas, recording, mail, calendar,
    /// or annotation
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<Uuid>,
    /// A ticket key; for a page, optionally the wiki path.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub anchor: String,
    /// What the person had selected in a design (kind canvas only). Kept
    /// as JSON: the typed canvas selection lives in `vesper-knowledge`, which this
    /// crate can't depend on (see [`super::chatrefs::CanvasRefs`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<Value>,
}

/// The contract's `maxItems` for `context_refs`.
pub const MAX_CHAT_CONTEXT_REFS: usize = 20;

/// A resolved reference: the text a turn is given for it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChatRefDoc {
    pub r#ref: ChatContextRef,
    pub title: String,
    pub body: String,
    /// Set for artifact-backed refs.
    pub artifact_id: Option<Uuid>,
    /// Pin the exact text sent even if the page changes before assignment.
    pub version_id: Option<Uuid>,
}

/// Fetches a chat message's YouTube transcripts ahead of its turn; returns at once. The
/// transcript fetcher exists (`vesper-comms::transcript`), but no production
/// adapter implements this port yet, so nothing is prefetched.
pub trait TranscriptPrefetcher: Send + Sync {
    fn prefetch(&self, text: &str);
}

/// Appended to a conversation's first turn prompt only; the person never
/// sees it in the stored message.
const FIRST_TURN_NOTE: &str = "\n\n(Vesper: this is the first message of a new conversation. Call set_chat_title once with a concise title of 2 to 6 words that says what the person wants, then answer as usual. Don't mention the title in your reply.)";

/// Asks for a research plan instead of an answer.
const RESEARCH_PLAN_NOTE: &str = "(Vesper: the person turned on Research for this message. Don't research it yet: propose a plan. Reply with one short sentence and then a fenced code block tagged research-plan. Its first line is a concise title; then one line per question, \"- Label | The question\", two to five of them, each independent enough for a separate researcher to answer alone. Only if the person asked for a report length or style, add \"Length: brief|standard|detailed|in_depth\" or \"Tone: report|explainer|essay|academic|news\" lines after the title; otherwise leave them out. The person approves it with a button and can change the length and tone there.)\n\n";

/// A chat-turn message row's fixed fields.
fn message_params(
    chat: &ChatSession,
    role: &str,
    body: &str,
    run_id: Option<Uuid>,
    context_refs: Value,
) -> AppendChatMessageParams {
    AppendChatMessageParams {
        session_id: chat.id,
        role: role.to_owned(),
        body_md: body.to_owned(),
        harness: None,
        model: None,
        run_id,
        run_turn_id: None,
        context_refs,
        citations: json!([]),
        usage: None,
        persona_id: None,
    }
}

impl Service {
    /// The harness/model catalog chats validate against.
    pub fn chat_catalog(&self) -> Catalog {
        Catalog {
            require_key: self.require_harness_key,
            secrets: self.secrets.clone(),
            discover: self.model_discovery.clone(),
            plan_models: self.plan_models.clone(),
        }
    }

    /// Resolves a repository the person named
    /// through [`Service::repository_catalog`], else a catalog over the
    /// service's pool and secrets.
    async fn resolve_repository(&self, owner: Owner, raw: &str) -> Result<String, AppError> {
        match &self.repository_catalog {
            Some(r) => r.resolve(owner, raw).await,
            None => {
                repositories::Service::new(self.pool.clone(), self.secrets.clone())
                    .resolve(owner, raw)
                    .await
            }
        }
    }

    pub(super) fn handoff_budget(&self) -> usize {
        self.handoff_chars.unwrap_or(0)
    }

    /// Creates a chat and optionally queues its first message atomically.
    pub async fn start_chat(
        &self,
        ws: Uuid,
        user: Uuid,
        mut input: ChatInput,
    ) -> Result<ChatSession, AppError> {
        input.title = input.title.trim().to_owned();
        if input.title.chars().count() > 200 {
            return Err(AppError::invalid("title", "must be at most 200 characters"));
        }
        if !input.repo_url.is_empty() && !input.repo_url.contains('/') {
            let owner = Owner {
                workspace_id: ws,
                user_id: user,
            };
            input.repo_url = self.resolve_repository(owner, &input.repo_url).await?;
        }
        let mut tx = self.pool.begin().await.map_err(db)?;
        let (out, _) = self
            .start_chat_with_message(&mut tx, ws, user, input)
            .await?;
        tx.commit().await.map_err(db)?;
        Ok(out)
    }

    /// Returns the user's active continuous Stream for a Persona, creating a
    /// slim personal Stream if none exists yet. Requires the persona to have
    /// `stream_enabled` set.
    pub async fn get_or_create_persona_stream(
        &self,
        ws: Uuid,
        user: Uuid,
        persona_id: Uuid,
    ) -> Result<ChatSession, AppError> {
        let persona = get_persona(&self.pool, persona_id, ws, user)
            .await
            .map_err(db)?
            .ok_or(AppError::NotFound)?;
        if !persona.stream_enabled {
            return Err(AppError::invalid(
                "stream_enabled",
                "Persona stream is not enabled for this persona",
            ));
        }
        if let Some(existing) = qc::get_persona_stream_session(&self.pool, ws, user, persona_id)
            .await
            .map_err(db)?
        {
            return Ok(existing);
        }
        let created = self
            .start_chat(
                ws,
                user,
                ChatInput {
                    title: persona.name.clone(),
                    persona_id: Some(persona.id),
                    no_repo: true,
                    is_stream: true,
                    ..ChatInput::default()
                },
            )
            .await;
        match created {
            Ok(chat) => Ok(chat),
            Err(_) => qc::get_persona_stream_session(&self.pool, ws, user, persona_id)
                .await
                .map_err(db)?
                .ok_or_else(|| AppError::internal("failed to create persona stream")),
        }
    }

    /// Lists every active Persona Stream belonging to the user.
    pub async fn list_persona_streams(
        &self,
        ws: Uuid,
        user: Uuid,
    ) -> Result<Vec<ChatSession>, AppError> {
        qc::list_persona_stream_sessions(&self.pool, ws, user)
            .await
            .map_err(db)
    }

    /// Creates a hidden `purpose = 'chat'` session and queues a single Eval Lab
    /// turn atomically with optional persona, harness/model/effort and
    /// system-prompt overrides.
    pub async fn start_eval_turn(
        &self,
        ws: Uuid,
        user: Uuid,
        input: EvalTurnInput,
    ) -> Result<EvalTurnHandle, AppError> {
        let prompt = input.prompt.trim();
        if prompt.is_empty() || prompt.chars().count() > 100_000 {
            return Err(AppError::invalid("prompt", "provide 1–100000 characters"));
        }
        let mut tx = self.pool.begin().await.map_err(db)?;
        let a = ensure_assistant(&mut tx, ws).await?;
        let base_spec = resolve(&mut tx, &a).await?;
        let persona = match input.persona_id {
            Some(pid) => {
                let held: Option<Uuid> = sqlx::query_scalar(
                    "SELECT id FROM personas WHERE id = $1 AND workspace_id = $2 AND user_id = $3 FOR KEY SHARE",
                )
                .bind(pid)
                .bind(ws)
                .bind(user)
                .fetch_optional(&mut *tx)
                .await
                .map_err(db)?;
                if held.is_none() {
                    return Err(AppError::invalid("persona_id", "unknown persona"));
                }
                Some(one(get_persona(&mut *tx, pid, ws, user).await)?)
            }
            None => default_persona(&mut *tx, ws, user).await.map_err(db)?,
        };
        let mut base = Selection {
            harness: base_spec.harness.clone(),
            model: base_spec.model.clone(),
            ..Selection::default()
        };
        if let Some(p) = &persona {
            if !p.default_harness.is_empty() && !p.default_model.is_empty() {
                base.harness = p.default_harness.clone();
                base.model = p.default_model.clone();
            }
            if !p.default_effort.is_empty() {
                base.effort = p.default_effort.clone();
            }
        }
        let req = Selection {
            harness: input.harness.trim().to_owned(),
            model: input.model.trim().to_owned(),
            effort: input.effort.trim().to_owned(),
            auto_model: false,
        };
        let sel = self
            .chat_catalog()
            .resolve(Some(&mut *tx), ws, &base, &req)
            .await?;
        let persona_id = persona.as_ref().map(|p| p.id);
        let chat_input = ChatInput {
            persona_id,
            hidden: true,
            temporary: false,
            ..ChatInput::default()
        };
        let repos = attached_repos(&mut tx, persona.as_ref(), &chat_input, None).await?;
        let mut title = input.title.trim().to_owned();
        if title.is_empty() {
            title = format!("Eval: {}", first_line(prompt, 70));
        } else if title.chars().count() > 200 {
            title = title.chars().take(200).collect();
        }
        let mut chat = one(qc::create_chat_session(
            &mut *tx,
            &CreateChatSessionParams {
                workspace_id: ws,
                title,
                created_by: user,
                agent_id: a.id,
                harness: sel.harness.clone(),
                model: sel.model.clone(),
                effort: sel.effort.clone(),
                auto_model: sel.auto_model,
                persona_id,
                hidden: true,
                space_id: None,
                temporary: false,
                is_stream: false,
            },
        )
        .await)?;
        if let Some(primary) = repos.first() {
            chat = one(qc::set_chat_repo(&mut *tx, chat.id, Some(primary)).await)?;
            let mut used_dirs: HashSet<String> = HashSet::from([".".to_owned()]);
            for (i, r) in repos.iter().enumerate() {
                let mut dir = ".".to_owned();
                if i > 0 {
                    dir = repositories::directory(r);
                    let mut n = 2;
                    while used_dirs.contains(&dir) {
                        dir = format!("{}-{n}", repositories::directory(r));
                        n += 1;
                    }
                    used_dirs.insert(dir.clone());
                }
                sqlx::query(
                    "INSERT INTO chat_repositories (chat_id, repo_url, directory) VALUES ($1, $2, $3)
                     ON CONFLICT (chat_id, repo_url) DO UPDATE SET repo_url = excluded.repo_url RETURNING *",
                )
                .bind(chat.id)
                .bind(r)
                .bind(&dir)
                .execute(&mut *tx)
                .await
                .map_err(db)?;
            }
        }
        chat = one(qc::set_chat_speaker(
            &mut *tx,
            &SetChatSpeakerParams {
                speaker_persona_id: persona_id,
                queued_persona_ids: Vec::new(),
                relay_turns: 0,
                relay_limit: 0,
                id: chat.id,
            },
        )
        .await)?;
        let opts = ChatTurnOptions {
            fresh_context: false,
            skip_first_turn_note: true,
            eval: true,
            system_prompt: input.system_prompt,
            ..ChatTurnOptions::default()
        };
        let (chat, run, turn) = self
            .start_chat_turn(
                &mut tx,
                chat,
                prompt,
                "medium",
                false,
                self.handoff_budget(),
                0,
                opts,
            )
            .await?;
        one(qc::append_chat_message(
            &mut *tx,
            &AppendChatMessageParams {
                harness: Some(run.harness.clone()),
                model: Some(run.model.clone()),
                run_turn_id: Some(turn.id),
                ..message_params(&chat, "user", prompt, Some(run.id), json!([]))
            },
        )
        .await)?;
        tx.commit().await.map_err(db)?;
        Ok(EvalTurnHandle {
            chat_id: chat.id,
            run_id: run.id,
            turn_id: turn.id,
            harness: run.harness,
            model: run.model,
        })
    }

    async fn resolve_new_chat(
        &self,
        conn: &mut PgConnection,
        ws: Uuid,
        user: Uuid,
        input: &ChatInput,
    ) -> Result<(Agent, Option<Persona>, Selection), AppError> {
        let a = ensure_assistant(conn, ws).await?;
        let spec = resolve(conn, &a).await?;
        let persona = match input.persona_id {
            Some(pid) => {
                // KeySharePersona (personas.sql): checks a new chat's persona
                // and holds it until the chat commits, so a concurrent delete
                // waits instead of failing the chat insert on the FK.
                let held: Option<Uuid> = sqlx::query_scalar(
                    "SELECT id FROM personas WHERE id = $1 AND workspace_id = $2 AND user_id = $3 FOR KEY SHARE",
                )
                .bind(pid)
                .bind(ws)
                .bind(user)
                .fetch_optional(&mut *conn)
                .await
                .map_err(db)?;
                if held.is_none() {
                    return Err(AppError::invalid("persona_id", "unknown persona"));
                }
                Some(one(get_persona(&mut *conn, pid, ws, user).await)?)
            }
            // The same default CreateChatSession would pick; resolved here to
            // read its defaults and repos.
            None => default_persona(&mut *conn, ws, user).await.map_err(db)?,
        };
        let mut base = Selection {
            harness: spec.harness.clone(),
            model: spec.model.clone(),
            ..Selection::default()
        };
        if let Some(p) = &persona {
            if !p.default_harness.is_empty() && !p.default_model.is_empty() {
                base.harness = p.default_harness.clone();
                base.model = p.default_model.clone();
            }
            if !p.default_effort.is_empty() {
                base.effort = p.default_effort.clone();
            }
        }
        let req = Selection {
            harness: input.harness.clone(),
            model: input.model.clone(),
            effort: input.effort.clone(),
            auto_model: false,
        };
        let sel = self
            .chat_catalog()
            .resolve(Some(&mut *conn), ws, &base, &req)
            .await?;
        Ok((a, persona, sel))
    }

    /// Creates a chat in the caller's transaction, returning its first
    /// message when `input` carries one.
    pub(crate) async fn start_chat_with_message(
        &self,
        conn: &mut PgConnection,
        ws: Uuid,
        user: Uuid,
        mut input: ChatInput,
    ) -> Result<(ChatSession, Option<ChatMessage>), AppError> {
        let space = chat_space(conn, ws, user, &mut input).await?;
        let (a, persona, sel) = self.resolve_new_chat(conn, ws, user, &input).await?;
        // Passed explicitly so the default can't change between the lookup
        // above and the insert.
        let persona_id = persona.as_ref().map(|p| p.id);
        let attached_repos = if input.no_repo {
            Vec::new()
        } else {
            attached_repos(conn, persona.as_ref(), &input, space).await?
        };
        let mut title = input.title.clone();
        if title.is_empty()
            && let Some(m) = &input.message
        {
            title = first_line(&m.body, 80);
        }
        let mut out = one(qc::create_chat_session(
            &mut *conn,
            &CreateChatSessionParams {
                workspace_id: ws,
                title,
                created_by: user,
                agent_id: a.id,
                harness: sel.harness.clone(),
                model: sel.model.clone(),
                effort: sel.effort.clone(),
                auto_model: sel.auto_model,
                persona_id,
                hidden: input.hidden,
                space_id: space,
                temporary: input.temporary,
                is_stream: input.is_stream && space.is_none() && !input.hidden && !input.temporary,
            },
        )
        .await)?;
        if let Some(ids) = &input.connector_ids {
            out = one(qc::set_chat_connectors(&mut *conn, out.id, Some(ids)).await)?;
        }
        if let Some(primary) = attached_repos.first() {
            // No branch yet: the persona makes one when a change is asked for.
            out = one(qc::set_chat_repo(&mut *conn, out.id, Some(primary)).await)?;
            let mut used_dirs: HashSet<String> = HashSet::from([".".to_owned()]);
            for (i, r) in attached_repos.iter().enumerate() {
                let mut dir = ".".to_owned();
                if i > 0 {
                    dir = repositories::directory(r);
                    let mut n = 2;
                    while used_dirs.contains(&dir) {
                        dir = format!("{}-{n}", repositories::directory(r));
                        n += 1;
                    }
                    used_dirs.insert(dir.clone());
                }
                // AttachChatRepository (chat_repositories.sql).
                sqlx::query(
                    "INSERT INTO chat_repositories (chat_id, repo_url, directory) VALUES ($1, $2, $3)
                     ON CONFLICT (chat_id, repo_url) DO UPDATE SET repo_url = excluded.repo_url RETURNING *",
                )
                .bind(out.id)
                .bind(r)
                .bind(&dir)
                .execute(&mut *conn)
                .await
                .map_err(db)?;
            }
        }
        if let (Some(task_id), Some(space_id)) = (input.task_id, space) {
            chat_spaces::link_chat_space_task_chat(&mut *conn, Some(out.id), task_id, space_id)
                .await
                .map_err(db)?;
        }
        if !input.commit_email.is_empty() {
            out = set_chat_commit_email_locked(conn, out, &input.commit_email).await?;
        }
        let mut first = None;
        if let Some(msg) = &input.message {
            let (chat, m) = self
                .post_chat_message_with_rollover(
                    conn,
                    &self.chat_catalog(),
                    out,
                    msg,
                    self.handoff_budget(),
                    self.rollover_context_tokens,
                )
                .await?;
            out = chat;
            first = Some(m);
        }
        Ok((out, first))
    }

    /// Posts a message, serialized on the session row, including first-run
    /// creation. A conflict maps to HTTP 409.
    pub async fn post_chat_message(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        input: ChatMessageInput,
    ) -> Result<ChatMessage, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let mut chat = lock_chat(&mut tx, ws, user, id).await?;
        if let Some(key) = input.delivery_id
            && let Some(existing) = sqlx::query_as::<_, ChatMessage>(
                "SELECT * FROM chat_messages WHERE session_id = $1 AND delivery_id = $2",
            )
            .bind(id)
            .bind(key)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db)?
        {
            return Ok(existing);
        }
        // Replying to a one-off hidden scheduled run chat promotes it into
        // normal Chats.
        if chat.hidden && one(qc::is_scheduled_run_chat(&mut *tx, Some(chat.id)).await)? {
            chat = one(qc::unhide_chat_session(&mut *tx, chat.id).await)?;
        }
        let (_, out) = self
            .post_chat_message_with_rollover(
                &mut tx,
                &self.chat_catalog(),
                chat,
                &input,
                self.handoff_budget(),
                self.rollover_context_tokens,
            )
            .await?;
        tx.commit().await.map_err(db)?;
        if let Some(t) = &self.transcripts {
            t.prefetch(&input.body);
        }
        Ok(out)
    }

    /// Resolves a message's context refs.
    async fn resolve_chat_refs(
        &self,
        conn: &mut PgConnection,
        ws: Uuid,
        chat: Uuid,
        refs: &[ChatContextRef],
    ) -> Result<Vec<ChatRefDoc>, AppError> {
        super::chatrefs::resolve_chat_refs(&self.chat_refs, conn, ws, chat, refs).await
    }

    /// The chat's canvases and image prompts for a handoff.
    pub(super) async fn load_handoff_context(
        &self,
        conn: &mut PgConnection,
        chat_id: Uuid,
    ) -> Result<HandoffContext, AppError> {
        super::handoff_artifacts::load_handoff_context(conn, chat_id).await
    }

    /// The chat's repositories' git state.
    pub(super) async fn chat_git_brief(
        &self,
        conn: &mut PgConnection,
        chat_id: Uuid,
    ) -> Result<String, AppError> {
        super::chat_compact::build_chat_git_brief(conn, chat_id).await
    }

    /// Posts `input` to a locked chat:
    /// validates it, interrupts a running reply, routes it to a persona and
    /// queues its turn. `auto_rollover_default` is the server's
    /// `ROLLOVER_CONTEXT_TOKENS`.
    pub(crate) async fn post_chat_message_with_rollover(
        &self,
        conn: &mut PgConnection,
        cat: &Catalog,
        mut chat: ChatSession,
        input: &ChatMessageInput,
        handoff_chars: usize,
        auto_rollover_default: i64,
    ) -> Result<(ChatSession, ChatMessage), AppError> {
        if chat.state != "running"
            && let Some(pending) = chat.pending_repo_url.clone()
        {
            // ClearPendingChatRepository, then ActivateChatRepository
            // (chat_repositories.sql).
            sqlx::query("UPDATE chat_sessions SET pending_repo_url = NULL WHERE id = $1")
                .bind(chat.id)
                .execute(&mut *conn)
                .await
                .map_err(db)?;
            chat = one(
                sqlx::query_as(
                    "UPDATE chat_sessions SET repo_url = r.repo_url, work_branches = r.work_branches, revision = revision + 1, updated_at = now()
                     FROM chat_repositories r WHERE chat_sessions.id = $1 AND r.chat_id = chat_sessions.id AND r.repo_url = $2
                     RETURNING chat_sessions.*",
                )
                .bind(chat.id)
                .bind(&pending)
                .fetch_optional(&mut *conn)
                .await,
            )?;
        }
        let body = input.body.trim();
        if body.is_empty() || body.chars().count() > 100_000 {
            return Err(AppError::invalid("body", "provide 1–100000 characters"));
        }
        if chat.archived {
            return Err(AppError::conflict("the chat is archived"));
        }
        if chat.parent_coordinator_chat_id.is_some()
            && chat.coordinator_state.as_deref() == Some(COORDINATOR_STATE_PAUSED_BUDGET)
        {
            return Err(AppError::conflict(
                "this child thread is paused on its token budget; continue with more tokens or stop it in Needs You first",
            ));
        }
        // A message during a running reply interrupts it; one interruption
        // at a time, while the stopped process exits.
        let interrupt = chat.state == "running" && chat.current_run_id.is_some();
        if interrupt && chat.interrupt_message_id.is_some() {
            return Err(AppError::conflict(
                "still stopping the reply for your last message; send this again in a moment",
            ));
        }
        // Validate the selection and the refs before anything is written; a
        // 422 leaves the stored selection unchanged (the whole transaction
        // rolls back).
        let cur = Selection {
            harness: chat.harness.clone(),
            model: chat.model.clone(),
            effort: chat.effort.clone(),
            auto_model: chat.auto_model,
        };
        let req = Selection {
            harness: input.harness.clone(),
            model: input.model.clone(),
            effort: input.effort.clone(),
            auto_model: false,
        };
        let sel = cat
            .resolve(Some(&mut *conn), chat.workspace_id, &cur, &req)
            .await?;
        if input.attachment_ids.len() > MAX_CHAT_ATTACHMENTS {
            return Err(AppError::invalid(
                "attachment_ids",
                format!("attach at most {MAX_CHAT_ATTACHMENTS} files"),
            ));
        }
        let mut attach_ids: Vec<Uuid> = Vec::new();
        for id in &input.attachment_ids {
            if !attach_ids.contains(id) {
                attach_ids.push(*id);
            }
        }
        let docs = self
            .resolve_chat_refs(conn, chat.workspace_id, chat.id, &input.context_refs)
            .await?;
        let refs: Vec<ChatContextRef> = docs.into_iter().map(|d| d.r#ref).collect();
        let raw_refs = serde_json::to_value(&refs).map_err(AppError::internal)?;
        if sel != cur {
            chat = one(qc::set_chat_selection(
                &mut *conn,
                &SetChatSelectionParams {
                    id: chat.id,
                    harness: sel.harness.clone(),
                    model: sel.model.clone(),
                    effort: sel.effort.clone(),
                    auto_model: sel.auto_model,
                },
            )
            .await)?;
        }
        if let Some(plan) = input.plan
            && plan != chat.plan_mode
        {
            chat = one(qc::set_chat_plan_mode(&mut *conn, chat.id, plan).await)?;
        }
        if chat.title.is_empty() {
            // An empty chat has no title yet; the first message names it
            // until the agent does.
            let total = one(qc::count_chat_history(&mut *conn, chat.id).await)?;
            if total == 0 {
                chat = one(qc::set_chat_title(&mut *conn, chat.id, &first_line(body, 80)).await)?;
            }
        }
        let mut prompt = format!("{}{body}{}", input.preamble, input.suffix);
        if interrupt {
            let (stopped_chat, stopped, dropped) = stop_chat_turn(conn, chat).await?;
            chat = stopped_chat;
            if !stopped {
                // The reply's process is still exiting: the message waits on
                // the chat, and the runner starts its turn
                // (ResumeInterruptedChat).
                let msg = one(qc::append_chat_message(
                    &mut *conn,
                    &message_params(&chat, "user", body, None, raw_refs),
                )
                .await)?;
                chat = one(qc::set_chat_interrupt(&mut *conn, Some(msg.id), chat.id).await)?;
                bind_chat_delivery(conn, &chat, &msg, &attach_ids, input.delivery_id).await?;
                return Ok((chat, msg));
            }
            // Nothing had started: this turn replaces the stopped one.
            let mut note = replaced_turn_note(dropped.as_ref());
            if note.is_empty() {
                note = interrupt_note(conn, &chat, LAST_USER_SEQ, None, None).await?;
            }
            prompt = note + &prompt;
        } else {
            if chat.interrupt_message_id.is_some() {
                // Left by a stop or failure that never resumed it.
                chat = one(qc::set_chat_interrupt(&mut *conn, None, chat.id).await)?;
            }
            // A turn that ended without a reply may never have reached the
            // harness, whose reused session then lacks the message.
            prompt = unanswered_note(conn, &chat).await? + &prompt;
        }
        if input.research {
            prompt = format!("{RESEARCH_PLAN_NOTE}{prompt}");
        }
        if chat.plan_mode
            && qc::last_reply_was_plan(&mut *conn, chat.id)
                .await
                .map_err(db)?
        {
            prompt = format!("{PLAN_FOLLOW_UP_NOTE}{prompt}");
        }
        // A mention picks who answers (and queues the rest); otherwise
        // whoever spoke last carries on. The message may also set how long
        // personas keep handing the conversation to each other.
        let (speaker, queue) = route_human_message(conn, &chat, body).await?;
        chat = one(qc::set_chat_speaker(
            &mut *conn,
            &SetChatSpeakerParams {
                speaker_persona_id: speaker,
                queued_persona_ids: queue,
                relay_turns: 0,
                relay_limit: relay_limit_in(body),
                id: chat.id,
            },
        )
        .await)?;
        let opts = ChatTurnOptions {
            fresh_context: input.fresh_context,
            skip_first_turn_note: input.skip_first_turn_note,
            person_initiated: input.person_initiated,
            ..ChatTurnOptions::default()
        };
        let (chat, run, turn) = if input.research {
            self.start_chat_turn(
                conn,
                chat,
                &prompt,
                "xhigh",
                false,
                handoff_chars,
                auto_rollover_default,
                opts,
            )
            .await?
        } else {
            self.start_classified_chat_turn(
                conn,
                chat,
                &prompt,
                body,
                interrupt,
                false,
                input.voice,
                handoff_chars,
                auto_rollover_default,
                opts,
            )
            .await?
        };
        let msg = one(qc::append_chat_message(
            &mut *conn,
            &AppendChatMessageParams {
                harness: Some(run.harness.clone()),
                model: Some(run.model.clone()),
                run_turn_id: Some(turn.id),
                ..message_params(&chat, "user", body, Some(run.id), raw_refs)
            },
        )
        .await)?;
        bind_chat_delivery(conn, &chat, &msg, &attach_ids, input.delivery_id).await?;
        Ok((chat, msg))
    }

    /// Queues a turn for the chat's current speaker: on the current segment when it is idle
    /// and its capabilities still match the speaker's, or on a fresh segment
    /// that gets the conversation so far as a handoff. `body` is the new
    /// message (the person's, or a relay's hand-over note); `relay` marks a
    /// turn one persona handed to another. `level` is the effort an
    /// automatic chat aims for this turn. The caller holds the chat lock.
    ///
    /// The turn runs on host only when `opts.person_initiated` and the chat
    /// resolves to host ([`super::execution::desired_execution`]); otherwise
    /// in a microVM. An idle segment on the other backend (or another host
    /// machine) ends first, so the new one gets the conversation as a
    /// handoff. Turns started straight on an existing run with
    /// `store::runs::start_turn` (resume, approval, image_followup,
    /// pr_gate_remediation) don't come through here: they continue work on
    /// that run and keep its isolation.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn start_chat_turn(
        &self,
        conn: &mut PgConnection,
        mut chat: ChatSession,
        body: &str,
        level: &str,
        relay: bool,
        handoff_chars: usize,
        auto_rollover_default: i64,
        opts: ChatTurnOptions,
    ) -> Result<(ChatSession, Run, RunTurn), AppError> {
        if let Some(id) = chat_speaker_id(&chat) {
            // Recency orders the persona list and picks the successor when
            // the default is deleted. TouchPersonaUsed (personas.sql).
            sqlx::query(
                "UPDATE personas SET last_used_at = now()
                 WHERE id = $1 AND (last_used_at IS NULL OR last_used_at < now() - interval '1 minute')",
            )
            .bind(id)
            .execute(&mut *conn)
            .await
            .map_err(db)?;
        }
        if opts.fresh_context && chat.current_run_id.is_some() {
            chat = end_chat_segment(
                conn,
                chat,
                "Scheduled run started a fresh context window.",
                "project_changed",
            )
            .await?;
        }
        let mut prompt = body.to_owned();
        let mut fresh = chat.current_run_id.is_none();
        if chat.auto_model {
            // Only a chat with no live segment may step down: see auto_model.
            let m = auto_model(chat.workspace_id, &chat.harness, &chat.model, level, fresh);
            if m != chat.model {
                chat = one(qc::set_chat_selection(
                    &mut *conn,
                    &SetChatSelectionParams {
                        id: chat.id,
                        harness: chat.harness.clone(),
                        model: m,
                        effort: chat.effort.clone(),
                        auto_model: true,
                    },
                )
                .await)?;
            }
        }
        let effort = if chat.effort.is_empty() {
            auto_effort(chat.workspace_id, &chat.harness, &chat.model, level)
        } else {
            chat.effort.clone()
        };
        let coord_chat = is_coordinator_chat(conn, &chat).await.map_err(db)?;
        let want_purpose = if coord_chat {
            PURPOSE_SPACE_COORDINATOR
        } else {
            PURPOSE_CHAT
        };
        // A Space Coordinator only orchestrates: it never runs on host.
        let resolved = resolve_chat_execution(conn, &chat).await?;
        let exec = if opts.wisp_host {
            if resolved.locked
                || coord_chat
                || opts.force_microvm
                || resolved.backend == crate::execution::BACKEND_CONTAINED
            {
                return Err(AppError::conflict(
                    "This chat does not permit direct host execution. Choose microVM placement.",
                ));
            }
            super::execution::DesiredExecution {
                isolation: crate::execution::BACKEND_HOST,
                host_node_id: resolved.host_node_id,
                approval_mode: crate::execution::APPROVAL_PROMPT,
            }
        } else {
            desired_execution(
                &resolved,
                opts.person_initiated,
                opts.force_microvm || coord_chat,
            )
        };
        let build_spec = |base: &Resolved, caps: &ChatCaps| {
            if coord_chat {
                space_coordinator_spec(base, caps)
            } else {
                chat_spec(base, caps)
            }
        };
        let tools_for = |spec: &Resolved| {
            if coord_chat {
                coordinator_tools_for(spec)
            } else {
                chat_tools_for(spec)
            }
        };
        let mut current = None;
        if let Some(run_id) = chat.current_run_id {
            let mut run = one(q::lock_run(&mut *conn, run_id).await)?;
            // Only an idle/waiting segment may switch; a busy one conflicts here.
            if run.state != "waiting" {
                return Err(AppError::conflict(
                    "the chat run is not ready for a message",
                ));
            }
            let caps = chat_caps(conn, &chat).await?;
            // The segment's frozen spec was built from the speaker's
            // capabilities and instructions then. If they have changed since
            // (an edit, another persona answering, coordinator toggle, or a
            // Vesper update), the next message picks them up: in place,
            // keeping the CLI session, unless the change needs a different
            // workspace or purpose, which only a fresh segment gets.
            let mut changed = run.purpose != want_purpose;
            let mut seen = Vec::new(); // permission changes refreshed in place, for the person's note
            if !changed && chat.harness == run.harness {
                let (_, mut base) = assistant_spec(conn, chat.workspace_id).await?;
                base.harness = run.harness.clone();
                base.model = run.model.clone();
                let have = spec(&run).map_err(AppError::internal)?;
                let want = build_spec(&base, &caps);
                if !same_workspace(&want, &have) {
                    changed = true;
                } else if !same_capabilities(&want, &have) || want.instructions != have.instructions
                {
                    let refreshed = refresh_chat_spec(&have, &want);
                    let raw = serde_json::to_value(&refreshed).map_err(AppError::internal)?;
                    q::set_run_spec(&mut *conn, &raw, run.id)
                        .await
                        .map_err(db)?;
                    run.resolved_spec = raw;
                    event(
                        conn,
                        run.id,
                        "lifecycle",
                        json!({"state": "chat_capabilities_refreshed"}),
                    )
                    .await
                    .map_err(db)?;
                    prompt = capability_notice(&have, &refreshed) + &prompt;
                    seen = capability_changes(&have, &refreshed);
                }
                if !changed && !caps.aside {
                    // Tools Vesper gained or dropped since the segment last heard.
                    let tools = tools_for(&spec(&run).map_err(AppError::internal)?);
                    let had = run.chat_tool_names.as_deref();
                    prompt = tool_notice(had, &tools) + &prompt;
                    let (added, removed) = match had {
                        Some(had) => (missing_from(&tools, had), missing_from(had, &tools)),
                        None => (Vec::new(), Vec::new()),
                    };
                    let note = refresh_note(&seen, &added, &removed);
                    if !note.is_empty() {
                        one(qc::append_chat_message(
                            &mut *conn,
                            &message_params(&chat, "system", &note, Some(run.id), json!([])),
                        )
                        .await)?;
                    }
                    if had.unwrap_or_default() != tools.as_slice() {
                        q::set_run_chat_tools(&mut *conn, &tools, run.id)
                            .await
                            .map_err(db)?;
                    }
                }
            }
            let backend_changed = !segment_matches(&run.resolved_spec, &exec);
            if changed {
                one(q::set_run_state(
                    &mut *conn,
                    run.id,
                    "completed",
                    None,
                    Some("Chat capabilities changed."),
                )
                .await)?;
                event(
                    conn,
                    run.id,
                    "lifecycle",
                    json!({"state": "chat_segment_ended", "reason": "capabilities_changed", "harness": chat.harness}),
                )
                .await
                .map_err(db)?;
                fresh = true;
            } else if backend_changed {
                // Host and microVM segments never share a session or a
                // workspace: the next one starts fresh with a handoff.
                one(q::set_run_state(
                    &mut *conn,
                    run.id,
                    "completed",
                    None,
                    Some("Chat execution backend changed."),
                )
                .await)?;
                event(
                    conn,
                    run.id,
                    "lifecycle",
                    json!({"state": "chat_segment_ended", "reason": SEGMENT_REASON_BACKEND_CHANGED, "harness": chat.harness, "isolation": exec.isolation}),
                )
                .await
                .map_err(db)?;
                fresh = true;
            } else if chat.harness != run.harness {
                // Every harness switch starts a fresh session, even back to an
                // earlier harness: the native session is stale. The runner
                // sweep removes the ended segment's workspace.
                let outcome = format!("Chat switched to {}.", chat.harness);
                one(q::set_run_state(&mut *conn, run.id, "completed", None, Some(&outcome)).await)?;
                event(
                    conn,
                    run.id,
                    "lifecycle",
                    json!({"state": "chat_segment_ended", "reason": "harness_switch", "harness": chat.harness}),
                )
                .await
                .map_err(db)?;
                fresh = true;
            } else if chat.model != run.model {
                // Same harness: keep the CLI session and workspace, change the model.
                q::set_run_model(&mut *conn, &chat.model, run.id)
                    .await
                    .map_err(db)?;
                run.model = chat.model.clone();
            }
            if !fresh
                && is_host_class(exec.isolation)
                && run_host_approval_mode(&run.resolved_spec) != exec.approval_mode
            {
                // Same host machine: the approval mode applies in place.
                let mut have = spec(&run).map_err(AppError::internal)?;
                apply_execution_options(&mut have, &exec);
                let raw = serde_json::to_value(&have).map_err(AppError::internal)?;
                q::set_run_spec(&mut *conn, &raw, run.id)
                    .await
                    .map_err(db)?;
                run.resolved_spec = raw;
            }
            if !fresh {
                // Same harness: the next turn's invocation picks up the new effort.
                let have = spec(&run).map_err(AppError::internal)?;
                if have.option("effort") != effort {
                    q::set_run_effort(&mut *conn, &effort, run.id)
                        .await
                        .map_err(db)?;
                }
                let mut needs_compact = chat.compact_pending;
                let compact_focus = chat.compact_focus.clone();
                if !needs_compact
                    && run.harness_session_id.is_some()
                    && let Some(stream_reason) = stream_needs_session_rollover(&chat, Utc::now())
                {
                    let now = Utc::now();
                    runner::set_run_session(&mut *conn, run.id, None)
                        .await
                        .map_err(db)?;
                    runner::set_run_context_tokens(&mut *conn, run.id, 0)
                        .await
                        .map_err(db)?;
                    run.harness_session_id = None;
                    run.context_tokens = 0;
                    chat =
                        one(qc::set_chat_stream_session_rolled_at(&mut *conn, chat.id, now).await)?;
                    event(
                        conn,
                        run.id,
                        "lifecycle",
                        json!({
                            "state": "stream_session_rolled",
                            "reason": stream_reason,
                        }),
                    )
                    .await
                    .map_err(db)?;
                    let note = if stream_reason == "day_boundary" {
                        "Fresh context window started (daily rollover) — timeline continues seamlessly."
                    } else {
                        "Fresh context window started (idle rollover) — timeline continues seamlessly."
                    };
                    one(qc::append_chat_message(
                        &mut *conn,
                        &message_params(&chat, "system", note, Some(run.id), json!([])),
                    )
                    .await)?;
                    needs_compact = true;
                }
                let mut ws_default = None;
                if !needs_compact
                    && chat.auto_rollover_tokens.is_none()
                    && run.harness_session_id.is_some()
                {
                    ws_default = one(runner::workspace_default_auto_rollover(
                        &mut *conn,
                        chat.workspace_id,
                    )
                    .await)?;
                }
                let limit = effective_chat_auto_rollover_with_workspace(
                    &chat,
                    ws_default,
                    auto_rollover_default,
                );
                if !needs_compact
                    && limit > 0
                    && run.harness_session_id.is_some()
                    && run.context_tokens >= limit
                {
                    let prev_tokens = run.context_tokens;
                    runner::set_run_session(&mut *conn, run.id, None)
                        .await
                        .map_err(db)?;
                    runner::set_run_context_tokens(&mut *conn, run.id, 0)
                        .await
                        .map_err(db)?;
                    run.harness_session_id = None;
                    run.context_tokens = 0;
                    event(
                        conn,
                        run.id,
                        "lifecycle",
                        json!({
                            "state": "chat_compacted",
                            "reason": "auto_rollover",
                            "context_tokens": prev_tokens,
                            "threshold": limit,
                        }),
                    )
                    .await
                    .map_err(db)?;
                    let note = format!(
                        "Context compacted automatically (reached {prev_tokens} tokens) — continuing on a fresh context window."
                    );
                    one(qc::append_chat_message(
                        &mut *conn,
                        &message_params(&chat, "system", &note, Some(run.id), json!([])),
                    )
                    .await)?;
                    needs_compact = true;
                }
                if !needs_compact {
                    prompt += &chat_checklists::checklist_prompt_notice(conn, chat.id).await?;
                }
                if needs_compact {
                    let total = one(qc::count_chat_history(&mut *conn, chat.id).await)?;
                    if total > 0 {
                        let footer = if relay { RELAY_FOOTER } else { HANDOFF_FOOTER };
                        prompt = if chat.is_stream {
                            self.build_stream_rollover_prompt(
                                conn,
                                &chat,
                                total,
                                handoff_chars,
                                COMPACT_LEAD,
                                &compact_focus,
                                footer,
                                &prompt,
                            )
                            .await?
                        } else {
                            self.build_compact_or_fork_prompt(
                                conn,
                                &chat,
                                total,
                                handoff_chars,
                                COMPACT_LEAD,
                                &compact_focus,
                                footer,
                                &prompt,
                            )
                            .await?
                        };
                    }
                    if chat.compact_pending || !chat.compact_focus.is_empty() {
                        chat = one(
                            qc::set_chat_compact_pending(&mut *conn, chat.id, false, "").await
                        )?;
                    }
                }
            }
            current = Some(run);
        }
        let trigger = opts.trigger_override.unwrap_or("comment");
        let run = match current.filter(|_| !fresh) {
            Some(run) => {
                // A reserved segment has never sent its first prompt.
                if chat.last_message_at.is_none()
                    && !relay
                    && chat.parent_chat_id.is_none()
                    && !opts.skip_first_turn_note
                    && one(qc::count_chat_history(&mut *conn, chat.id).await)? == 0
                {
                    prompt.push_str(FIRST_TURN_NOTE);
                }
                run
            }
            None => {
                self.start_chat_segment(
                    conn,
                    &mut chat,
                    &mut prompt,
                    &effort,
                    want_purpose,
                    relay,
                    handoff_chars,
                    opts,
                    &exec,
                    build_spec,
                    tools_for,
                )
                .await?
            }
        };
        let state = chat_turn_run_state(&run);
        one(q::set_run_state(&mut *conn, run.id, state, None, None).await)?;
        let effort_level = chat.effort.is_empty().then_some(level);
        let turn = one(q::start_turn(&mut *conn, run.id, trigger, &prompt, effort_level).await)?;
        chat = one(qc::set_chat_run_state(&mut *conn, chat.id, Some(run.id), "running").await)?;
        event(
            conn,
            run.id,
            "lifecycle",
            json!({"state": state, "purpose": run.purpose, "chat_id": chat.id}),
        )
        .await
        .map_err(db)?;
        Ok((chat, run, turn))
    }

    /// The fresh-segment half of [`Service::start_chat_turn`]: a new run
    /// with the speaker's spec, whose first prompt carries the conversation
    /// so far (a handoff, a compaction or a fork).
    #[allow(clippy::too_many_arguments)]
    async fn start_chat_segment(
        &self,
        conn: &mut PgConnection,
        chat: &mut ChatSession,
        prompt: &mut String,
        effort: &str,
        purpose: &str,
        relay: bool,
        handoff_chars: usize,
        opts: ChatTurnOptions,
        exec: &DesiredExecution,
        build_spec: impl Fn(&Resolved, &ChatCaps) -> Resolved,
        tools_for: impl Fn(&Resolved) -> Vec<String>,
    ) -> Result<Run, AppError> {
        // Chats started before the Personal Assistant existed move to it at
        // their next segment.
        let (a, mut base) = assistant_spec(conn, chat.workspace_id).await?;
        if chat.agent_id != a.id {
            qc::set_chat_agent(&mut *conn, chat.id, a.id)
                .await
                .map_err(db)?;
            chat.agent_id = a.id;
        }
        let caps = chat_caps(conn, chat).await?;
        base.harness = chat.harness.clone();
        base.model = chat.model.clone();
        let mut spec = build_spec(&base, &caps);
        if opts.eval {
            spec.harness_options
                .insert(OPTION_EVAL.to_owned(), "true".to_owned());
        }
        if !opts.system_prompt.trim().is_empty() {
            spec.instructions.push_str("\n\n## Eval Instructions\n\n");
            spec.instructions.push_str(opts.system_prompt.trim());
        }
        if !effort.is_empty() {
            spec.harness_options
                .insert("effort".to_owned(), effort.to_owned());
        }
        // Where the segment runs, frozen in its spec (nothing for microVM).
        apply_execution_options(&mut spec, exec);
        let raw = serde_json::to_value(&spec).map_err(AppError::internal)?;
        let run = one(q::create_run(
            &mut *conn,
            &CreateRunParams {
                workspace_id: chat.workspace_id,
                agent_id: a.id,
                mode: "managed".to_owned(),
                state: "queued".to_owned(),
                resolved_spec: raw,
                definition_version_id: a.current_definition_version_id,
                harness: spec.harness.clone(),
                model: spec.model.clone(),
                purpose: purpose.to_owned(),
            },
        )
        .await)?;
        runner::set_run_dispatcher(&mut *conn, run.id, Some(chat.created_by))
            .await
            .map_err(db)?;
        if !caps.aside {
            // A fresh session lists its tools itself; later messages compare
            // against these.
            q::set_run_chat_tools(&mut *conn, &tools_for(&spec), run.id)
                .await
                .map_err(db)?;
        }
        // A segment that follows earlier messages gets them as its first prompt.
        let total = one(qc::count_chat_history(&mut *conn, chat.id).await)?;
        // An aside is named for its question and never retitled; scheduled
        // chats keep their task name.
        if total == 0 && !relay && chat.parent_chat_id.is_none() && !opts.skip_first_turn_note {
            prompt.push_str(FIRST_TURN_NOTE);
        }
        if total > 0 && !opts.fresh_context {
            let footer = if relay { RELAY_FOOTER } else { HANDOFF_FOOTER };
            *prompt = if chat.compact_pending {
                self.build_compact_or_fork_prompt(
                    conn,
                    chat,
                    total,
                    handoff_chars,
                    COMPACT_LEAD,
                    &chat.compact_focus,
                    footer,
                    prompt,
                )
                .await?
            } else if chat.forked_from_chat_id.is_some() {
                self.build_compact_or_fork_prompt(
                    conn,
                    chat,
                    total,
                    handoff_chars,
                    FORK_LEAD,
                    "",
                    footer,
                    prompt,
                )
                .await?
            } else {
                let rows = qc::list_recent_chat_messages(
                    &mut *conn,
                    HANDOFF_FETCH_CHARS,
                    chat.id,
                    HANDOFF_ROWS,
                )
                .await
                .map_err(db)?;
                let hist: Vec<_> = rows
                    .iter()
                    .map(|r| {
                        handoff_message(
                            r.seq,
                            &r.role,
                            r.harness.as_deref(),
                            r.model.as_deref(),
                            &r.persona_name,
                            &r.body_md,
                            &r.checklist_state,
                        )
                    })
                    .collect();
                let hc = self.load_handoff_context(conn, chat.id).await?;
                render_handoff_with(
                    &hist,
                    usize::try_from(total).unwrap_or(0),
                    handoff_chars,
                    &hc,
                    &HandoffOptions {
                        footer: footer.to_owned(),
                        ..HandoffOptions::default()
                    },
                    prompt,
                )
            };
        }
        if chat.compact_pending || !chat.compact_focus.is_empty() {
            *chat = one(qc::set_chat_compact_pending(&mut *conn, chat.id, false, "").await)?;
        }
        Ok(run)
    }

    /// Stops only the current turn. While its process exits, new posts
    /// conflict; the runner then returns the same segment and workspace to
    /// idle.
    pub async fn cancel_chat(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
    ) -> Result<ChatSession, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let mut chat = lock_chat(&mut tx, ws, user, id).await?;
        let Some(run_id) = chat.current_run_id.filter(|_| chat.state == "running") else {
            return Err(AppError::conflict("no turn is running"));
        };
        if chat.interrupt_message_id.is_some() {
            // Stop also drops an interruption still waiting for its turn; the
            // message stays in the conversation, unanswered.
            chat = one(qc::set_chat_interrupt(&mut *tx, None, chat.id).await)?;
        }
        qc::expire_run_chat_steers(&mut *tx, run_id)
            .await
            .map_err(db)?;
        let (out, _, _) = stop_chat_turn(&mut tx, chat).await?;
        tx.commit().await.map_err(db)?;
        Ok(out)
    }

    /// Names a chat on the agent's behalf, but only while its title is still
    /// the automatic one (empty, or the first message's first line): a title
    /// the person typed is never overwritten. The flag is false when blocked.
    pub async fn set_agent_chat_title(
        &self,
        chat_id: Uuid,
        title: &str,
    ) -> Result<(bool, ChatSession), AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let chat = one(qc::lock_chat_session_by_id(&mut *tx, chat_id).await)?;
        if chat.archived {
            return Err(AppError::conflict("the chat is archived"));
        }
        if !chat.title.is_empty() {
            let first = qc::first_chat_user_message_body(&mut *tx, chat.id)
                .await
                .map_err(db)?;
            if first.is_none_or(|f| chat.title != first_line(&f, 80)) {
                tx.commit().await.map_err(db)?;
                return Ok((false, chat));
            }
        }
        let chat = one(qc::set_chat_title(&mut *tx, chat.id, title).await)?;
        tx.commit().await.map_err(db)?;
        Ok((true, chat))
    }

    /// Renames, archives or restores a chat, or moves its space. Archiving
    /// ends the chat's current run (the runner sweeps its workspace); a
    /// restored chat starts a new segment on its next message. 409 on a
    /// stale revision or while a turn runs.
    pub async fn update_chat(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        input: ChatPatchInput,
    ) -> Result<ChatSession, AppError> {
        if input.auto_rollover_set && input.auto_rollover_tokens.is_some_and(|n| n < 0) {
            return Err(AppError::invalid(
                "auto_rollover_tokens",
                "must be 0 or positive",
            ));
        }
        let mut tx = self.pool.begin().await.map_err(db)?;
        let mut chat = lock_chat(&mut tx, ws, user, id).await?;
        let mut title = chat.title.clone();
        if let Some(t) = &input.title {
            title = t.trim().to_owned();
            if title.is_empty() || title.chars().count() > 200 {
                return Err(AppError::invalid("title", "must be 1–200 characters"));
            }
        }
        let archived = input.archived.unwrap_or(chat.archived);
        if input.title.is_none()
            && input.archived.is_none()
            && input.space.is_none()
            && !input.auto_rollover_set
        {
            return Err(AppError::invalid(
                "title",
                "provide a title, archived, space_id or auto_rollover_tokens",
            ));
        }
        if chat.revision != input.revision {
            return Err(AppError::conflict("the chat changed; reload and try again"));
        }
        if chat.state == "running" {
            return Err(AppError::conflict("a turn is still running"));
        }
        let original_space = chat.space_id;
        if let Some(space) = &input.space {
            chat = move_chat_to_space(&mut tx, ws, user, chat, space).await?;
        }
        if !chat.hidden
            && !chat.temporary
            && (original_space != chat.space_id || (archived && !chat.archived))
        {
            chat_suggestions::clear_scope(&mut *tx, ws, user, original_space)
                .await
                .map_err(db)?;
        }
        if archived
            && !chat.archived
            && let Some(run_id) = chat.current_run_id
        {
            let run = one(q::lock_run(&mut *tx, run_id).await)?;
            if !TERMINAL.contains(&run.state.as_str()) {
                let outcome = "The chat was archived.";
                one(q::set_run_state(&mut *tx, run.id, "completed", None, Some(outcome)).await)?;
                q::expire_run_approvals(&mut *tx, run.id)
                    .await
                    .map_err(db)?;
                event(
                    &mut tx,
                    run.id,
                    "lifecycle",
                    json!({"state": "completed", "outcome": outcome}),
                )
                .await
                .map_err(db)?;
                recompute_agent_status(&mut tx, run.agent_id)
                    .await
                    .map_err(db)?;
            }
            one(qc::set_chat_run_state(&mut *tx, chat.id, None, &chat.state).await)?;
        }
        if input.auto_rollover_set {
            chat = one(
                qc::set_chat_auto_rollover(&mut *tx, chat.id, input.auto_rollover_tokens).await,
            )?;
        }
        let out = if input.title.is_none()
            && input.archived.is_none()
            && input.auto_rollover_set
            && input.space.is_none()
        {
            chat
        } else {
            one(qc::update_chat_title_archived(&mut *tx, chat.id, &title, archived).await)?
        };
        tx.commit().await.map_err(db)?;
        Ok(out)
    }

    /// Picks which of the creator's addresses a coding chat's commits are
    /// authored as. The runner sets git's identity on every turn, so it
    /// applies from the next one; unlike [`Service::update_chat`] it is
    /// allowed while a turn runs and needs no revision.
    pub async fn set_chat_commit_email(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        email: &str,
    ) -> Result<ChatSession, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let chat = lock_chat(&mut tx, ws, user, id).await?;
        let out = set_chat_commit_email_locked(&mut tx, chat, email).await?;
        tx.commit().await.map_err(db)?;
        Ok(out)
    }

    /// Removes a chat and its messages. A running turn is cancelled first;
    /// the chat's runs stay for cost history.
    pub async fn delete_chat(&self, ws: Uuid, user: Uuid, id: Uuid) -> Result<(), AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let chat = lock_chat(&mut tx, ws, user, id).await?;
        self.delete_locked_chat(&mut tx, &chat).await?;
        tx.commit().await.map_err(db)
    }

    /// Deletes one canvas, preserving shared conversations. Only a chat in
    /// the named app space with exactly this canvas is owned by the canvas.
    pub async fn delete_app_canvas(
        &self,
        ws: Uuid,
        user: Uuid,
        chat_id: Uuid,
        canvas_id: Uuid,
        app: &str,
    ) -> Result<(), AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let chat = lock_chat(&mut tx, ws, user, chat_id).await?;
        // GetChatCanvas (chat_canvases.sql).
        let canvas: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM chat_canvases WHERE id = $1 AND session_id = $2")
                .bind(canvas_id)
                .bind(chat.id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(db)?;
        if canvas.is_none() {
            return Err(AppError::not_found());
        }
        if let Some(space_id) = chat.space_id {
            let sp = one(chat_spaces::get_chat_space(&mut *tx, space_id, ws, user).await)?;
            if sp.app.as_deref() == Some(app) {
                // ListChatCanvases (chat_canvases.sql), the ids only.
                let canvases: Vec<Uuid> = sqlx::query_scalar(
                    "SELECT c.id FROM chat_canvases c WHERE c.session_id = $1 ORDER BY c.created_at, c.id",
                )
                .bind(chat.id)
                .fetch_all(&mut *tx)
                .await
                .map_err(db)?;
                if canvases == [canvas_id] {
                    self.delete_locked_chat(&mut tx, &chat).await?;
                    return tx.commit().await.map_err(db);
                }
            }
        }
        // Cascades remove versions, settings, proposals and assets; asset
        // deletion queues blobs for the shared sweep. DeleteChatCanvas.
        sqlx::query("DELETE FROM chat_canvases WHERE id = $1 AND session_id = $2")
            .bind(canvas_id)
            .bind(chat.id)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)
    }

    /// Deletes a temporary chat that is still idle since before `cutoff`
    /// once its lock is held, so a message posted after the sweep listed it
    /// keeps the chat. Reports whether it was deleted.
    pub async fn delete_idle_temporary_chat(
        &self,
        ws: Uuid,
        id: Uuid,
        cutoff: DateTime<Utc>,
    ) -> Result<bool, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let Some(chat) = qc::lock_chat_session(&mut *tx, id, ws).await.map_err(db)? else {
            tx.commit().await.map_err(db)?;
            return Ok(false);
        };
        let last = chat.last_message_at.unwrap_or(chat.created_at);
        if !chat.temporary || chat.state == "running" || last >= cutoff {
            tx.commit().await.map_err(db)?;
            return Ok(false);
        }
        self.delete_locked_chat(&mut tx, &chat).await?;
        tx.commit().await.map_err(db)?;
        Ok(true)
    }

    /// Removes a locked chat; see [`Service::delete_chat`].
    fn delete_locked_chat<'a>(
        &'a self,
        conn: &'a mut PgConnection,
        chat: &'a ChatSession,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            // Its asides go with it, each stopping its own reply first.
            // ListChatAsides (chat.sql).
            let asides: Vec<Uuid> = sqlx::query_scalar(
                "SELECT id FROM chat_sessions WHERE parent_chat_id = $1 ORDER BY created_at, id",
            )
            .bind(chat.id)
            .fetch_all(&mut *conn)
            .await
            .map_err(db)?;
            for aside_id in asides {
                let aside = one(qc::lock_chat_session_by_id(&mut *conn, aside_id).await)?;
                self.delete_locked_chat(conn, &aside).await?;
            }
            // Temporary and hidden chats never feed into suggestions, so
            // deleting or sweeping them shouldn't blank out the person's
            // starters. ClearChatSuggestions (chat_suggestions.sql).
            if !chat.temporary && !chat.hidden {
                chat_suggestions::clear_scope(
                    &mut *conn,
                    chat.workspace_id,
                    chat.created_by,
                    chat.space_id,
                )
                .await
                .map_err(db)?;
            }
            self.stop_research_for_chat(conn, chat.id).await?;
            self.stop_workflows_for_chat(conn, chat.id).await?;
            // KeepWorkflowImagesForSweep (workflow_images.sql): a chat's
            // deletion cascades to its runs' image rows, so objects nothing
            // else holds become detached attachments for the stale sweep.
            sqlx::query(
                "INSERT INTO chat_attachments (workspace_id, user_id, filename, content_type, size_bytes, blob_key, source)
                 SELECT DISTINCT ON (i.blob_key) r.workspace_id, r.user_id, i.filename, i.content_type, i.size_bytes, i.blob_key, 'generated'
                 FROM workflow_step_images i JOIN workflow_runs r ON r.id = i.run_id
                 WHERE r.chat_id = $1
                   AND NOT EXISTS (SELECT 1 FROM chat_attachments a WHERE a.blob_key = i.blob_key)
                   AND NOT EXISTS (SELECT 1 FROM library_items l WHERE l.blob_key = i.blob_key)
                 ORDER BY i.blob_key",
            )
            .bind(chat.id)
            .execute(&mut *conn)
            .await
            .map_err(db)?;
            if let Some(run_id) = chat.current_run_id {
                let run = one(q::lock_run(&mut *conn, run_id).await)?;
                if !TERMINAL.contains(&run.state.as_str()) {
                    runner::drop_pending_turns(&mut *conn, run.id)
                        .await
                        .map_err(db)?;
                    let outcome = "The chat was deleted.";
                    one(
                        q::set_run_state(&mut *conn, run.id, "cancelled", None, Some(outcome))
                            .await,
                    )?;
                    // Best effort.
                    let _ = q::end_open_turn(&mut *conn, run.id, Some(143)).await;
                    q::expire_run_approvals(&mut *conn, run.id)
                        .await
                        .map_err(db)?;
                    event(
                        conn,
                        run.id,
                        "lifecycle",
                        json!({"state": "cancelled", "outcome": outcome}),
                    )
                    .await
                    .map_err(db)?;
                    recompute_agent_status(conn, run.agent_id)
                        .await
                        .map_err(db)?;
                }
            }
            qc::delete_chat_session(conn, chat.id).await.map_err(db)
        })
    }
}

/// Picks every repository a new chat attaches, primary first (the body of
/// the starting message's repository switch).
async fn attached_repos(
    conn: &mut PgConnection,
    persona: Option<&Persona>,
    input: &ChatInput,
    space: Option<Uuid>,
) -> Result<Vec<String>, AppError> {
    let mut out: Vec<String> = Vec::new();
    let add = |out: &mut Vec<String>, u: String| {
        if !u.is_empty() && !out.contains(&u) {
            out.push(u);
        }
    };
    if let Some(urls) = &input.repo_urls {
        for raw in urls {
            let raw = raw.trim();
            if raw.is_empty() {
                continue;
            }
            let u = chat_repo(persona, raw)?;
            if !out.contains(&u) {
                out.push(u);
            }
        }
    } else if !input.repo_url.trim().is_empty() {
        add(&mut out, chat_repo(persona, &input.repo_url)?);
    } else if let Some(space_id) = space {
        let space_repos = chat_spaces::list_chat_space_repositories(conn, space_id)
            .await
            .map_err(db)?;
        if space_repos.is_empty() {
            add(&mut out, chat_repo(persona, "")?);
        } else if persona.is_some_and(|p| p.can_code) {
            // Implicit space repos only attach when the persona can code;
            // non-coding personas can still chat in the space without erroring.
            for sr in space_repos {
                if let Ok(u) = repositories::canonical(&sr.repo_url) {
                    add(&mut out, u);
                }
            }
        }
    } else {
        add(&mut out, chat_repo(persona, "")?);
    }
    Ok(out)
}

/// The repository a new chat works in: the requested one, which may be any
/// GitHub repository, or the persona's legacy first default. "" means the
/// chat has no repository.
fn chat_repo(persona: Option<&Persona>, requested: &str) -> Result<String, AppError> {
    if requested.trim().is_empty() {
        return Ok(persona
            .filter(|p| p.can_code)
            .and_then(|p| p.repos.first().cloned())
            .unwrap_or_default());
    }
    if !persona.is_some_and(|p| p.can_code) {
        return Err(AppError::invalid(
            "repo_url",
            "only a persona that can code can work in a repository",
        ));
    }
    repositories::canonical(requested)
        .map_err(|_| AppError::invalid("repo_url", "enter a GitHub URL or owner/repository"))
}

/// The Personal Assistant and its definition, before [`chat_spec`] freezes
/// it for one segment.
async fn assistant_spec(conn: &mut PgConnection, ws: Uuid) -> Result<(Agent, Resolved), AppError> {
    let a = ensure_assistant(conn, ws).await?;
    let spec = resolve(conn, &a).await?;
    Ok((a, spec))
}

/// Locks the creator's chat; anyone else's reads as not found.
pub(crate) async fn lock_chat(
    conn: &mut PgConnection,
    ws: Uuid,
    user: Uuid,
    id: Uuid,
) -> Result<ChatSession, AppError> {
    match qc::lock_chat_session(conn, id, ws).await.map_err(db)? {
        Some(chat) if chat.created_by == user => Ok(chat),
        _ => Err(AppError::not_found()),
    }
}

/// Claims the uploads a person's message carries.
async fn bind_chat_delivery(
    conn: &mut PgConnection,
    chat: &ChatSession,
    msg: &ChatMessage,
    attach_ids: &[Uuid],
    delivery: Option<Uuid>,
) -> Result<(), AppError> {
    if let Some(key) = delivery {
        sqlx::query("UPDATE chat_messages SET delivery_id = $1 WHERE id = $2")
            .bind(key)
            .bind(msg.id)
            .execute(&mut *conn)
            .await
            .map_err(db)?;
    }
    if attach_ids.is_empty() {
        return Ok(());
    }
    // Only the chat owner's own uploads that no message has claimed yet; any
    // other id fails the whole post (the transaction rolls back).
    let bound = qc::attach_chat_attachments(
        conn,
        Some(msg.id),
        attach_ids,
        chat.workspace_id,
        chat.created_by,
    )
    .await
    .map_err(db)?;
    if bound.len() != attach_ids.len() {
        return Err(AppError::invalid(
            "attachment_ids",
            "upload the files again: an attachment is unknown or already sent",
        ));
    }
    Ok(())
}

/// Path segments keep RFC 3986 unreserved characters and `$&+:=@`.
const PATH_SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~')
    .remove(b'$')
    .remove(b'&')
    .remove(b'+')
    .remove(b':')
    .remove(b'=')
    .remove(b'@');

/// Where an artifact (or one section of it) links to.
fn artifact_target(
    id: Uuid,
    typ: &str,
    title: &str,
    path: Option<&str>,
    number: Option<i32>,
    anchor: &str,
) -> Value {
    let mut t = serde_json::Map::new();
    let mut kind = "artifact";
    let mut href = match path {
        Some(p) if typ == "note" => {
            t.insert("path".into(), json!(p));
            let segs: Vec<String> = p
                .split('/')
                .map(|s| utf8_percent_encode(s, PATH_SEGMENT).to_string())
                .collect();
            format!("/wiki/{}", segs.join("/"))
        }
        _ => format!("/artifacts/{id}"),
    };
    if typ == "adr"
        && let Some(n) = number
    {
        t.insert("display_id".into(), json!(format!("ADR-{n:03}")));
    }
    if !anchor.is_empty() {
        kind = "section";
        t.insert("anchor".into(), json!(anchor));
        href = format!("{href}#{anchor}");
    }
    t.insert("kind".into(), json!(kind));
    t.insert("id".into(), json!(id));
    t.insert("title".into(), json!(title));
    if !typ.is_empty() {
        t.insert("artifact_type".into(), json!(typ));
    }
    t.insert("href".into(), json!(href));
    Value::Object(t)
}

/// The JSON for a chat message's citations: what the run read since the
/// turn began (the ChatCitation schema's target, plus the exact version and
/// section). Reads are deduplicated by artifact, version and section.
pub async fn chat_citations(
    conn: &mut PgConnection,
    run_id: Uuid,
    since: DateTime<Utc>,
) -> Result<Value, AppError> {
    let rows = qc::chat_turn_citations(conn, Some(run_id), since)
        .await
        .map_err(db)?;
    Ok(Value::Array(
        rows.iter()
            .map(|r| {
                let anchor = r.section.as_deref().unwrap_or("");
                json!({
                    "target": artifact_target(r.artifact_id, &r.r#type, &r.title, r.path.as_deref(), r.number, anchor),
                    "artifact_id": r.artifact_id,
                    "title": r.title,
                    "path": r.path,
                    "version_id": r.version_id,
                    "version": r.version,
                    "section": r.section,
                })
            })
            .collect(),
    ))
}

/// The first line of `body`, trimmed and cut to `max` characters with an
/// ellipsis.
pub fn first_line(body: &str, max: usize) -> String {
    let body = body.trim();
    let line = body.split_once('\n').map_or(body, |(l, _)| l).trim();
    let r: Vec<char> = line.chars().collect();
    if r.len() > max {
        let mut out: String = r[..max - 1].iter().collect();
        out.push('…');
        return out;
    }
    line.to_owned()
}

/// A revision-checked rename and/or archive change.
#[derive(Clone, Debug, Default)]
pub struct ChatPatchInput {
    pub revision: i32,
    pub title: Option<String>,
    pub archived: Option<bool>,
    /// Moves the chat into one of the person's spaces; "" takes it out.
    /// `None` leaves it.
    pub space: Option<String>,
    /// Whether to update `auto_rollover_tokens` (`None` clears back to the
    /// server default, 0 disables, more overrides).
    pub auto_rollover_set: bool,
    pub auto_rollover_tokens: Option<i64>,
}

/// Sets a locked chat's commit address, which must be one of its creator's.
async fn set_chat_commit_email_locked(
    conn: &mut PgConnection,
    chat: ChatSession,
    email: &str,
) -> Result<ChatSession, AppError> {
    if chat.repo_url.is_none() {
        return Err(AppError::invalid(
            "commit_email",
            "only a chat with a repository makes commits",
        ));
    }
    // GetUser (users.sql), the email columns.
    let (primary, extra): (String, Vec<String>) = one(sqlx::query_as(
        "SELECT email, extra_emails FROM users WHERE id = $1 AND workspace_id = $2",
    )
    .bind(chat.created_by)
    .bind(chat.workspace_id)
    .fetch_optional(&mut *conn)
    .await)?;
    let emails = UserEmails {
        email: &primary,
        extra_emails: &extra,
    };
    let Some(own) = emails.own(email) else {
        return Err(AppError::invalid(
            "commit_email",
            format!("add {} to your profile first", email.trim()),
        ));
    };
    one(qc::set_chat_commit_email(conn, chat.id, chat.workspace_id, Some(own)).await)
}

/// Puts the chat in one of the person's spaces (`raw` "" for none). A
/// space's instructions, sources and memory are in the chat's segment, so a
/// move starts a fresh one. An app's chat stays in its app's space.
async fn move_chat_to_space(
    conn: &mut PgConnection,
    ws: Uuid,
    user: Uuid,
    chat: ChatSession,
    raw: &str,
) -> Result<ChatSession, AppError> {
    if chat_space_of(conn, &chat)
        .await?
        .is_some_and(|cur: ChatSpace| cur.app.is_some())
    {
        return Err(AppError::conflict("this chat belongs to an app"));
    }
    let mut to = None;
    if !raw.is_empty() {
        let id = Uuid::parse_str(raw)
            .map_err(|_| AppError::invalid("space_id", "must be a space id, or empty for none"))?;
        let Some(sp) = chat_spaces::get_chat_space(&mut *conn, id, ws, user)
            .await
            .map_err(db)?
        else {
            return Err(AppError::invalid("space_id", "unknown space"));
        };
        if sp.app.is_some() {
            return Err(AppError::invalid(
                "space_id",
                "that space belongs to an app",
            ));
        }
        to = Some(sp.id);
    }
    if chat.space_id == to {
        return Ok(chat);
    }
    let chat = end_chat_segment(conn, chat, "The chat's space changed.", "project_changed").await?;
    one(chat_spaces::set_chat_space(conn, to, chat.id).await)
}

/// Completes the chat's current run, if any is still live, and detaches it
/// so the next message starts a fresh segment. `reason` is recorded on the
/// `chat_segment_ended` event. The caller holds the chat lock.
#[doc(hidden)]
pub async fn end_chat_segment(
    conn: &mut PgConnection,
    chat: ChatSession,
    outcome: &str,
    reason: &str,
) -> Result<ChatSession, AppError> {
    let Some(run_id) = chat.current_run_id else {
        return Ok(chat);
    };
    let run = one(q::lock_run(&mut *conn, run_id).await)?;
    if !TERMINAL.contains(&run.state.as_str()) {
        one(q::set_run_state(&mut *conn, run.id, "completed", None, Some(outcome)).await)?;
        q::expire_run_approvals(&mut *conn, run.id)
            .await
            .map_err(db)?;
        event(
            conn,
            run.id,
            "lifecycle",
            json!({"state": "chat_segment_ended", "reason": reason, "harness": chat.harness}),
        )
        .await
        .map_err(db)?;
        recompute_agent_status(conn, run.agent_id)
            .await
            .map_err(db)?;
    }
    one(qc::set_chat_run_state(conn, chat.id, None, &chat.state).await)
}

/// Run state when a chat turn is enqueued: a fresh run with neither a legacy
/// workspace volume nor an assigned Node Link runner enters `"queued"` until
/// the scheduler confirms an eligible slot; an already-placed run enters
/// `"running"` directly instead of flashing `"Waiting for an open … slot"`.
pub(crate) fn chat_turn_run_state(run: &Run) -> &'static str {
    if run.workspace_volume.is_none() && run.assigned_node_id.is_none() {
        "queued"
    } else {
        "running"
    }
}

#[cfg(test)]
#[path = "chat_tests.rs"]
mod tests;
