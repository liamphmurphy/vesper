//! The run lifecycle shared by the Agent API (MCP and REST) and the people
//! supervising it: chats, scheduled tasks, approvals, waiting and resuming.
//! Port of `server/internal/runs` (`service.go` here; one module per Go file).
//!
//! [`Service`] carries the dependencies the Go `runs.Service` holds. Domains
//! that aren't ported yet join as narrow traits when the code that calls
//! them is ported, rather than as placeholders now.

pub mod approvals;
pub mod attachments;
pub mod audio;
pub mod automations;
pub mod brief;
pub mod chat;
pub mod chat_asides;
pub mod chat_audio;
pub mod chat_checklists;
pub mod chat_classifiers;
pub mod chat_compact;
pub mod chat_dev_session;
pub mod chat_edit;
pub mod chat_followups;
pub mod chat_fork;
pub mod chat_images;
pub mod chat_interrupt;
pub mod chat_personas;
pub mod chat_steer;
pub mod chat_suggested_prompts;
pub mod chat_svg;
pub mod chat_tools;
pub mod chat_videos;
pub mod chatrefs;
pub mod coordinator;
pub mod coordinator_spec;
pub mod files;
pub mod handoff;
pub mod handoff_artifacts;
pub mod image_engine;
pub mod inbox;
pub mod learning;
pub mod learning_advance;
pub mod learning_content;
pub mod learning_parts;
pub mod learning_prompts;
pub mod library;
pub mod mockups;
pub mod mp4;
pub mod playgrounds;
pub mod pr_feedback;
pub mod pr_gates;
pub mod repositories;
pub mod research;
pub mod schedule;
pub mod scheduled;
pub mod shellpolicy;
pub mod spaces;
pub mod subagents;
pub mod toolpolicy;
pub mod visuals;
pub mod webfetch;
pub mod workflow;
pub mod workflow_actions;
pub mod workflow_graph;
pub mod workflow_images;
pub mod zip_attachment;

#[cfg(test)]
mod tests;

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;
use vesper_harness::agentdef::Resolved;

use crate::chatmodels::{DiscoverFn, PlanModelsFn, SecretReader};
use crate::store::models::Run;
use crate::store::runs as q;

/// Lifecycle verbs recorded on runs.
pub const VERB_RUN_STARTED: &str = "run_started"; // {run_id, mode}
pub const VERB_APPROVAL_REQUESTED: &str = "approval_requested"; // {approval_id, scope, summary}
pub const VERB_APPROVAL_APPROVED: &str = "approval_approved"; // {approval_id, scope, note}
pub const VERB_APPROVAL_DENIED: &str = "approval_denied"; // {approval_id, scope, note}
pub const VERB_WAITING_FOR_HUMAN: &str = "waiting_for_human"; // {run_id, reason}
pub const VERB_RUN_PAUSED: &str = "run_paused";
pub const VERB_RUN_RESUMED: &str = "run_resumed";
pub const VERB_RUN_CANCELLED: &str = "run_cancelled";
pub const VERB_RUN_COMPLETED: &str = "run_completed"; // {run_id, outcome}
pub const VERB_RUN_FAILED: &str = "run_failed"; // {run_id, reason}

/// Run states a run never leaves.
pub const TERMINAL: [&str; 3] = ["completed", "failed", "cancelled"];

/// An ordinary Personal Assistant conversation (Go `PurposeChat`,
/// `coordinator_spec.go`).
pub const PURPOSE_CHAT: &str = "chat";
/// A Space's orchestration-only Coordinator chat.
pub const PURPOSE_SPACE_COORDINATOR: &str = "space_coordinator";

/// Whether a run purpose belongs to an interactive chat session (ordinary
/// chat or Space Coordinator) for shared turn lifecycle, messaging, SSE,
/// cost attribution and Live Activity plumbing.
pub fn is_chat_purpose(purpose: &str) -> bool {
    purpose == PURPOSE_CHAT || purpose == PURPOSE_SPACE_COORDINATOR
}

/// The caller an Agent API request acts as.
pub type Caller = crate::agents::tokens::Caller;

/// The run lifecycle service (Go `runs.Service`).
#[derive(Clone)]
pub struct Service {
    pub pool: PgPool,
    /// Decrypts workspace secrets for the model catalog (Go `Secrets`).
    pub secrets: Option<Arc<dyn SecretReader>>,
    /// Mirrors the runner's setting: chats can't select a harness whose
    /// API-key secret is missing.
    pub require_harness_key: bool,
    /// Overrides live provider discovery for embedded backends and tests.
    pub model_discovery: Option<DiscoverFn>,
    /// Lists plan-login models through a runner.
    pub plan_models: Option<PlanModelsFn>,
    /// How often waits re-check state; `None` is [`DEFAULT_POLL`] (tests
    /// shorten it).
    pub poll: Option<Duration>,
    /// Bounds the prior transcript handed to a chat segment started by a
    /// harness switch; `None` is `handoff::DEFAULT_HANDOFF_CHARS`.
    pub handoff_chars: Option<usize>,
    /// Mirrors the runner's `ROLLOVER_CONTEXT_TOKENS`: a run at least this
    /// large continues in a fresh session. 0 is off.
    pub rollover_context_tokens: i64,
    /// Resolves a chat message's context refs (Go `ResolveChatRefs`,
    /// `chatrefs.go`), with the canvas stand-in it reads.
    pub chat_refs: chatrefs::ChatRefs,
    /// Loads a handoff's canvases, image prompts and git brief (Go
    /// `loadHandoffContext` and `buildChatGitBrief`). A stand-in until those
    /// domains are ported: without one a handoff carries only messages.
    pub handoff_artifacts: Option<Arc<dyn chat::HandoffArtifacts>>,
    /// Stops a deleted chat's research and workflow runs (Go
    /// `stopResearchForChat`, `stopWorkflowsForChat`). A stand-in until those
    /// domains are ported: without one they are left running.
    pub chat_work: Option<Arc<dyn chat::ChatWorkStopper>>,
    /// Prefetches YouTube transcripts a message links (Go `Transcripts`). A
    /// stand-in until that domain is ported: without one nothing is fetched.
    pub transcripts: Option<Arc<dyn chat::TranscriptPrefetcher>>,
    /// The repository catalog (Go `Repositories`); `None` builds one over
    /// `pool` and `secrets`.
    pub repository_catalog: Option<Arc<crate::repositories::Service>>,
    // @port:workflows
    /// The services workflow steps write to (Go `WorkflowEngine`'s wiki,
    /// custom apps, blobs, calendar, mail, sheets, webhook and image-engine
    /// fields). Stand-ins until those domains are ported: without one the
    /// step that needs it fails as "isn't available to this process".
    pub workflow_seams: Option<workflow::WorkflowSeams>,

    // @port:automations
    /// Starts and publishes workflows (Go `WorkflowEngine` and the workflow
    /// service). A stand-in until `workflow.go` is ported: without one live
    /// triggers, template installs and scheduled workflows can't start.
    pub workflow_launcher: Option<Arc<dyn automations::WorkflowLauncher>>,
    /// Reads and calls Custom App MCP servers (Go `customapps.Service`). A
    /// stand-in until that domain is ported: without one scheduled Custom App
    /// tasks can't be created or run.
    pub custom_app_mcp: Option<Arc<dyn scheduled::CustomAppMcp>>,

    // @port:learning
    /// Checks a lesson's diagrams and charts (Go `CheckLessonDiagram` and
    /// `CheckLessonChart`, `visuals.go`). A stand-in until that file is
    /// ported: without one a lesson with a diagram or chart is refused.
    pub learning_visuals: Option<Arc<dyn learning_content::LessonVisualChecker>>,
    /// Creates a finished research report's artifact (Go `Artifacts.Create`).
    /// A stand-in until that domain is ported: without one a report can't be
    /// saved.
    pub report_artifacts: Option<Arc<dyn research::ReportArtifacts>>,
    // @port:media
    /// Reports whether the Gemini API can make images for a workspace (Go
    /// `GeminiImageStatus`). Without one it reads as not configured.
    pub gemini_image_status: Option<image_engine::GeminiImageStatusFn>,
    /// The artifact store a chat's mockups are saved to and reviewed in (Go
    /// `Artifacts`, `mockups.go`). A stand-in until that domain is ported:
    /// without one a mockup can't be created or reviewed.
    pub mockup_artifacts: Option<Arc<dyn mockups::MockupArtifacts>>,

    // @port:chatmisc
    /// Validates playground specs and reads a repository's test
    /// environment recipe (Go `playground.Spec.Validate`, `testenv.Recipe`).
    /// A stand-in until those domains are ported: without one playgrounds
    /// can't be started.
    pub playground_rules: Option<Arc<dyn playgrounds::PlaygroundRules>>,
    /// The PR quality gates engine (Go `prgates`). A stand-in until that
    /// domain is ported: without one repository gate settings can't be
    /// proposed and failed gates can't be remediated.
    pub pr_gates_engine: Option<Arc<dyn pr_gates::PrGatesEngine>>,
}

impl std::fmt::Debug for Service {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Service")
            .field("require_harness_key", &self.require_harness_key)
            .field("poll", &self.poll)
            .field("handoff_chars", &self.handoff_chars)
            .field("rollover_context_tokens", &self.rollover_context_tokens)
            .finish_non_exhaustive()
    }
}

impl Service {
    /// A service over `pool` with Go's zero-value settings.
    pub fn new(pool: PgPool) -> Self {
        Service {
            pool,
            secrets: None,
            require_harness_key: false,
            model_discovery: None,
            plan_models: None,
            poll: None,
            handoff_chars: None,
            rollover_context_tokens: 0,
            chat_refs: chatrefs::ChatRefs::default(),
            handoff_artifacts: None,
            chat_work: None,
            transcripts: None,
            repository_catalog: None,
            // @port:workflows
            workflow_seams: None,

            // @port:automations
            workflow_launcher: None,
            custom_app_mcp: None,

            // @port:learning
            learning_visuals: None,
            report_artifacts: None,
            // @port:media
            gemini_image_status: None,
            mockup_artifacts: None,

            // @port:chatmisc
            playground_rules: None,
            pr_gates_engine: None,
        }
    }
}

/// Records a run event (Go `event`). Go ignores the payload's marshal error;
/// a `serde_json::Value` can't fail to encode.
pub async fn event(
    conn: &mut PgConnection,
    run_id: Uuid,
    typ: &str,
    payload: Value,
) -> sqlx::Result<()> {
    q::add_run_event(conn, run_id, typ, &payload).await
}

/// Derives an agent's running/waiting/blocked/idle status from its live runs.
pub async fn recompute_agent_status(conn: &mut PgConnection, agent_id: Uuid) -> sqlx::Result<()> {
    let live = q::active_runs_for_agent(&mut *conn, agent_id).await?;
    let rank = |s: &str| match s {
        "waiting" => 1,
        "blocked" => 2,
        "running" => 3,
        _ => 0,
    };
    let mut status = "idle";
    for r in &live {
        if is_chat_purpose(&r.purpose) && r.state == "waiting" {
            continue; // idle chats do not make the agent busy
        }
        let st = match r.state.as_str() {
            "queued" => continue, // dispatched, not started: the agent isn't busy yet
            "waiting" | "waiting_for_quota" | "paused" => "waiting",
            "blocked" => "blocked",
            _ => "running",
        };
        if rank(st) > rank(status) {
            status = st;
        }
    }
    q::set_agent_status(conn, agent_id, status).await
}

/// Decodes a run's frozen resolved definition.
pub fn spec(run: &Run) -> serde_json::Result<Resolved> {
    serde_json::from_value(run.resolved_spec.clone())
}

/// Shortens `s` to `n` characters, ending in an ellipsis when cut.
pub fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        return s.to_string();
    }
    let mut out: String = s.chars().take(n.saturating_sub(1)).collect();
    out.push('…');
    out
}
