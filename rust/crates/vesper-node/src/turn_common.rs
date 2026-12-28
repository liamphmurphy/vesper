//! Orchestration shared by every [`crate::TurnExecutor`]: the host-process
//! [`crate::ProcessTurnExecutor`] and the microVM executor in `bins/vesper`.
//!
//! Both read a harness's stdout, stream mapped events to the control plane,
//! keep a transcript and settle the turn. Each step that doesn't depend on
//! where the harness runs lives here, so the two can't drift apart. They
//! already had: the microVM executor redacted secrets only in stored events,
//! while streamed events, the final text, errors and the uploaded transcript
//! went out as the agent printed them.

use std::collections::BTreeMap;

use tokio::sync::mpsc;
use vesper_harness::agentdef::McpServer;
use vesper_harness::core::{Event, EventBody, Parser, TurnResult};
use vesper_node_proto::{
    PreparedCredentialBundle, PreparedTurnSpec, RunnerTurnEvent, RunnerTurnUsage,
};

use crate::blobs::NodeCasBlobClient;
use crate::executor::{ContextTracker, stored_run_event};
use crate::git::{DEFAULT_GIT_AUTHOR_EMAIL, DEFAULT_GIT_AUTHOR_NAME};
use crate::redact::Redactor;
use crate::sandbox::TranscriptBuffer;

/// Blob bucket for turn transcripts.
pub const TRANSCRIPT_BUCKET: &str = "run-logs";

/// Largest transcript kept per turn; later lines are dropped with a marker.
pub const MAX_TRANSCRIPT_BYTES: usize = 64 * 1024 * 1024;

/// The commit identity a turn's git operations use.
#[must_use]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitAuthor {
    pub name: String,
    pub email: String,
}

impl GitAuthor {
    /// The bundle's author, falling back to Vesper's defaults for missing or
    /// blank values.
    pub fn from_bundle(bundle: &PreparedCredentialBundle) -> Self {
        fn pick(v: Option<&str>, default: &str) -> String {
            v.map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(default)
                .to_string()
        }
        Self {
            name: pick(bundle.git_author_name.as_deref(), DEFAULT_GIT_AUTHOR_NAME),
            email: pick(bundle.git_author_email.as_deref(), DEFAULT_GIT_AUTHOR_EMAIL),
        }
    }

    /// Sets `GIT_{AUTHOR,COMMITTER}_{NAME,EMAIL}` unless the env already has them.
    pub fn apply_env<M: EnvMap>(&self, env: &mut M) {
        env.set_default("GIT_AUTHOR_NAME", &self.name);
        env.set_default("GIT_COMMITTER_NAME", &self.name);
        env.set_default("GIT_AUTHOR_EMAIL", &self.email);
        env.set_default("GIT_COMMITTER_EMAIL", &self.email);
    }
}

/// A string map an executor builds a harness env in.
pub trait EnvMap {
    fn set_default(&mut self, key: &str, value: &str);
}

impl EnvMap for BTreeMap<String, String> {
    fn set_default(&mut self, key: &str, value: &str) {
        self.entry(key.to_string())
            .or_insert_with(|| value.to_string());
    }
}

impl EnvMap for std::collections::HashMap<String, String> {
    fn set_default(&mut self, key: &str, value: &str) {
        self.entry(key.to_string())
            .or_insert_with(|| value.to_string());
    }
}

/// Builds the [`Redactor`] for a turn: every value the agent could echo.
#[must_use]
#[derive(Clone, Debug, Default)]
pub struct TurnRedactorBuilder {
    inner: Redactor,
}

impl TurnRedactorBuilder {
    /// Env values that can be secrets (identity and endpoint values are skipped).
    pub fn env<'a>(mut self, env: impl IntoIterator<Item = (&'a String, &'a String)>) -> Self {
        for (k, v) in env {
            self.inner.add_env(k, v);
        }
        self
    }

    /// Adds one env value in place (for env a harness invocation adds late).
    pub fn add_env(&mut self, key: &str, value: &str) {
        self.inner.add_env(key, value);
    }

    /// Adds one token in place (a secret found after the builder was made).
    pub fn add_token(&mut self, token: &str) {
        self.inner.add_token(token);
    }

    /// A token (the MCP token, a subagent's policy token).
    pub fn token(mut self, token: Option<&str>) -> Self {
        if let Some(t) = token {
            self.inner.add_token(t);
        }
        self
    }

    /// A credential file's content, and its long JSON string leaves.
    pub fn file_content(mut self, content: &str) -> Self {
        self.inner.add_file_content(content);
        self
    }

    /// The bundle's env, credential files and SSH key.
    pub fn credentials(self, bundle: &PreparedCredentialBundle) -> Self {
        let mut b = self.env(&bundle.env);
        for content in bundle.files.values() {
            b = b.file_content(content);
        }
        if let Some(key) = &bundle.ssh_private_key {
            b = b.file_content(key);
        }
        b
    }

    pub fn build(self) -> TurnRedactor {
        TurnRedactor(self.inner.finish())
    }
}

/// Secret redaction for everything read back from a turn's harness.
#[derive(Debug, Default)]
pub struct TurnRedactor(Redactor);

impl TurnRedactor {
    pub fn builder() -> TurnRedactorBuilder {
        TurnRedactorBuilder::default()
    }

    /// `text` with every secret replaced by `[redacted]`.
    #[must_use]
    pub fn redact(&self, text: &str) -> String {
        self.0.redact(text)
    }
}

/// Reads a harness's stdout: redacts each line once, keeps the bounded
/// transcript, and streams parsed events and context-size updates.
pub struct HarnessOutputPump {
    redactor: TurnRedactor,
    transcript: TranscriptBuffer,
    context: ContextTracker,
    record_context: bool,
    /// Redacted text already delivered for this assistant message.
    streamed: String,
    pending: String,
    message_delivered: bool,
}

impl HarnessOutputPump {
    /// `record_context` is false for subagent jobs: only a main turn's
    /// context is the chat's.
    pub fn new(redactor: TurnRedactor, record_context: bool) -> Self {
        Self {
            redactor,
            transcript: TranscriptBuffer::new(MAX_TRANSCRIPT_BYTES),
            context: ContextTracker::default(),
            record_context,
            streamed: String::new(),
            pending: String::new(),
            message_delivered: false,
        }
    }

    /// Redacts a raw stdout line and adds it to the transcript; returns the
    /// redacted line. Everything downstream must use the returned value.
    #[must_use]
    pub fn ingest(&mut self, raw: &str) -> String {
        let line = self.redactor.redact(raw);
        self.transcript.push_line(&line);
        line
    }

    /// Notes a line too long to read in the transcript.
    pub fn dropped_line(&mut self, bytes: usize) {
        self.transcript.push_line(&format!(
            "{{\"vesper_node\":\"dropped {bytes}-byte output line\"}}"
        ));
    }

    /// Feeds an [`Self::ingest`]ed line to the harness parser and streams the
    /// resulting events. Returns true when a text delta was sent.
    pub fn parse(
        &mut self,
        parser: &mut (dyn Parser + Send),
        line: &str,
        event_tx: &mpsc::UnboundedSender<RunnerTurnEvent>,
    ) -> bool {
        let mut sent_text = false;
        for ev in parser.line(line.as_bytes()) {
            sent_text |= self.deliver(&ev, event_tx);
        }
        if self.record_context
            && let Some(ev) = self.context.observe(parser.context_tokens())
        {
            let _ = event_tx.send(ev);
        }
        sent_text
    }

    fn deliver(&mut self, ev: &Event, tx: &mpsc::UnboundedSender<RunnerTurnEvent>) -> bool {
        if let Some(stored) = stored_run_event(ev, &[]) {
            let _ = tx.send(stored);
        }
        if let Some(mapped) = map_with_stream(ev, &mut self.streamed) {
            let text = matches!(mapped, RunnerTurnEvent::TextDelta { .. });
            let _ = tx.send(mapped);
            return text;
        }
        false
    }

    pub(crate) fn session_context(&mut self, n: i64, tx: &mpsc::UnboundedSender<RunnerTurnEvent>) {
        if let Some(ev) = self.context.observe(n) {
            let _ = tx.send(ev);
        }
    }

    pub(crate) fn session_delta(
        &mut self,
        delta: &str,
        tx: &mpsc::UnboundedSender<RunnerTurnEvent>,
    ) -> bool {
        let delta = self.redactor.0.stream(&mut self.pending, delta);
        if delta.is_empty() {
            return false;
        }
        self.streamed.push_str(&delta);
        let _ = tx.send(RunnerTurnEvent::TextDelta { delta });
        true
    }

    /// Session callbacks already decoded the wire format. Record complete,
    /// normalized JSONL events only. Raw frames can split secrets across
    /// lines, and some adapters report each delta through both callbacks.
    pub(crate) fn session_event(
        &mut self,
        mut ev: Event,
        tx: &mpsc::UnboundedSender<RunnerTurnEvent>,
    ) -> bool {
        match ev.as_body() {
            Some(EventBody::AssistantMessage {
                streaming: true, ..
            }) => return false,
            Some(EventBody::AssistantMessage { .. }) => self.pending.clear(),
            Some(EventBody::ToolCall(_)) => {
                if !self.pending.is_empty() {
                    let delta = self.redact(&self.pending);
                    self.pending.clear();
                    let _ = tx.send(RunnerTurnEvent::TextDelta { delta });
                }
                self.message_delivered = false;
            }
            _ => {}
        }
        let payload = self.redact(&serde_json::Value::Object(ev.payload).to_string());
        ev.payload = serde_json::from_str(&payload).unwrap_or_default();
        if let Some(EventBody::AssistantMessage { .. }) = ev.as_body() {
            self.message_delivered = true;
        }
        self.transcript
            .push_line(&serde_json::json!({"type": ev.kind, "payload": ev.payload}).to_string());
        self.deliver(&ev, tx)
    }

    pub(crate) fn session_result(
        &mut self,
        res: &mut TurnResult,
        tx: &mpsc::UnboundedSender<RunnerTurnEvent>,
    ) -> bool {
        res.error = self.redact(&res.error);
        res.opening = self.redact(&res.opening);
        res.session_id = self.redact(&res.session_id);
        let raw = std::mem::take(&mut res.final_text);
        res.final_text = self.redact(&raw);
        if !raw.is_empty() && !self.message_delivered {
            return self.session_event(
                EventBody::AssistantMessage {
                    text: raw,
                    delta: None,
                    streaming: false,
                }
                .into_event(),
                tx,
            );
        }
        false
    }

    /// `ingest` then `parse`.
    pub fn harness_line(
        &mut self,
        parser: &mut (dyn Parser + Send),
        raw: &str,
        event_tx: &mpsc::UnboundedSender<RunnerTurnEvent>,
    ) -> bool {
        let line = self.ingest(raw);
        self.parse(parser, &line, event_tx)
    }

    #[must_use]
    pub fn redact(&self, text: &str) -> String {
        self.redactor.redact(text)
    }

    pub fn record_context(&self) -> bool {
        self.record_context
    }

    /// The last context size streamed, 0 when none was.
    pub fn context_tokens(&self) -> i64 {
        self.context.last()
    }

    /// The transcript bytes, with a truncation marker when lines were dropped.
    #[must_use]
    pub fn into_transcript(self) -> Vec<u8> {
        self.transcript.into_bytes()
    }
}

/// Whether `spec` is a chat turn in Plan mode.
#[must_use]
pub fn plan_mode(spec: &PreparedTurnSpec) -> bool {
    spec.harness_options
        .get(vesper_harness::agentdef::OPTION_PLAN_MODE)
        .is_some_and(|v| v == "true")
}

/// Translate the wire policy identically in process and microVM executors.
#[must_use]
pub fn harness_options(spec: &PreparedTurnSpec) -> vesper_harness::agentdef::HarnessOptions {
    // The server's options come first, so the turn's effort and the policy
    // mode below always win over them.
    let mut options = spec.harness_options.clone();
    if let Some(effort) = spec
        .effort
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        options.insert("effort".to_owned(), effort.to_owned());
    }
    if spec.policy_mode == vesper_node_proto::RunnerPolicyMode::NoTools {
        options.insert(
            vesper_harness::agentdef::OPTION_NO_TOOLS.to_owned(),
            "true".to_owned(),
        );
    }
    // Only the executor that guards the launch may hand the shell back.
    options.remove(vesper_harness::agentdef::OPTION_PLAN_SHELL);
    // Plan mode leaves the segment's workspace as it is (so the chat keeps
    // its session and checkout) and narrows each invocation instead: every
    // harness reads `readonly` and `sandbox` afresh per turn.
    if plan_mode(spec)
        || matches!(
            spec.policy_mode,
            vesper_node_proto::RunnerPolicyMode::NoTools
                | vesper_node_proto::RunnerPolicyMode::WispReadOnly
        )
    {
        options.insert("readonly".to_owned(), "true".to_owned());
        options.insert("sandbox".to_owned(), "read-only".to_owned());
    }
    options
}

/// The extra MCP servers (connectors, `vesper_secrets`, Custom App servers)
/// a main turn's harness is configured with, from its prepared spec.
pub fn harness_mcp_servers(spec: &PreparedTurnSpec) -> Vec<McpServer> {
    spec.mcp_servers
        .iter()
        .map(|m| McpServer {
            name: m.name.clone(),
            url: m.url.clone(),
            description: m.description.clone(),
            connector: m.connector,
        })
        .collect()
}

/// The lifecycle event streamed when a steer message reaches the harness.
pub fn steered_event(msg: &str) -> RunnerTurnEvent {
    RunnerTurnEvent::Lifecycle {
        state: "steered".to_string(),
        detail: Some(msg.to_string()),
    }
}

/// A settled turn's usage from the harness's parsed result.
pub fn harness_usage(res: &TurnResult, record_context: bool) -> RunnerTurnUsage {
    RunnerTurnUsage {
        input_tokens: res.usage.input_tokens,
        output_tokens: res.usage.output_tokens,
        cache_read_tokens: res.usage.cached_tokens,
        cache_write_tokens: 0,
        cost_usd: res.usage.cost_usd,
        context_tokens: if record_context {
            res.usage.context_tokens
        } else {
            0
        },
    }
}

/// The session to resume next turn: the harness's, else the one this turn resumed.
pub fn settled_session_id(res: &TurnResult, resumed: Option<&String>) -> Option<String> {
    if res.session_id.trim().is_empty() {
        resumed.cloned()
    } else {
        Some(res.session_id.clone())
    }
}

/// Where, inside the parent's workspace, an aside's turns get scratch
/// folders of their own (one per aside run). `.vesper-run/` is git-excluded
/// in every checkout a node prepares, so nothing here counts as work.
pub const ASIDE_SCRATCH_ROOT: &str = ".vesper-run/asides";

/// The workspace run an aside's turn reads (`spec.parent_workspace_run_id`),
/// when it names another run by a single safe path segment.
pub fn aside_parent_run(spec: &PreparedTurnSpec) -> Option<&str> {
    let parent = spec.parent_workspace_run_id.as_deref()?.trim();
    let single_segment = |id: &str| {
        !id.is_empty()
            && id != "."
            && id != ".."
            && id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    };
    (single_segment(parent) && single_segment(spec.run_id.trim()) && parent != spec.run_id.trim())
        .then_some(parent)
}

/// An aside's scratch folder, relative to its parent's workspace root:
/// `.vesper-run/asides/<run_id>`. `run_id` must be a single safe segment
/// (see [`aside_parent_run`]).
pub fn aside_scratch_rel(run_id: &str) -> String {
    format!("{ASIDE_SCRATCH_ROOT}/{}", run_id.trim())
}

/// What an aside's harness is told when its parent's workspace is attached
/// (`parent_dir`, as the harness sees it). Every adapter honours
/// `system_append`, so both executors append this there.
pub fn aside_workspace_note(parent_dir: &str) -> String {
    format!(
        "The main conversation's workspace is attached read-only at `{parent_dir}`: read its \
         files with your file tools to answer. You can't change anything in it. Your working \
         directory is a scratch folder inside it."
    )
}

/// `system_append` with [`aside_workspace_note`] added on a line of its own.
pub fn with_aside_workspace_note(system_append: &str, parent_dir: &str) -> String {
    let note = aside_workspace_note(parent_dir);
    if system_append.trim().is_empty() {
        note
    } else {
        format!("{}\n\n{note}", system_append.trim_end())
    }
}

/// The blob key of a turn's transcript.
pub fn transcript_key(run_id: &str, turn_id: &str, seq: i32) -> String {
    if seq > 0 {
        format!("runs/{run_id}/turn-{seq:03}.jsonl")
    } else {
        format!("runs/{run_id}/turns/{turn_id}.jsonl")
    }
}

/// Uploads a turn's transcript (best effort: a failure is logged, not returned).
pub async fn upload_transcript(
    blobs: &NodeCasBlobClient,
    run_id: &str,
    turn_id: &str,
    seq: i32,
    bytes: Vec<u8>,
) {
    if bytes.is_empty() {
        return;
    }
    let key = transcript_key(run_id, turn_id, seq);
    if let Err(err) = blobs
        .upload_verified(TRANSCRIPT_BUCKET, &key, bytes, "application/x-ndjson")
        .await
    {
        tracing::warn!(%run_id, %turn_id, %err, "best-effort turn transcript upload failed");
    }
}

/// The control-plane event for a parsed harness event, when it has one.
pub fn map_harness_event(ev: &Event) -> Option<RunnerTurnEvent> {
    map_with_stream(ev, &mut String::new())
}

fn map_with_stream(ev: &Event, streamed: &mut String) -> Option<RunnerTurnEvent> {
    match ev.as_body()? {
        EventBody::AssistantMessage {
            text,
            delta,
            streaming,
        } => {
            let chunk = if streaming {
                let chunk = delta.unwrap_or(text);
                streamed.push_str(&chunk);
                chunk
            } else if streamed.is_empty() {
                delta.unwrap_or(text)
            } else {
                // The stored event still carries the full message. Append only
                // a missing suffix live. A revised answer replaces the preview
                // when the client reconciles the settled message.
                let suffix = text
                    .strip_prefix(streamed.as_str())
                    .unwrap_or_default()
                    .to_owned();
                streamed.clear();
                suffix
            };
            (!chunk.is_empty()).then_some(RunnerTurnEvent::TextDelta { delta: chunk })
        }
        EventBody::Thinking { text } => {
            (!text.is_empty()).then_some(RunnerTurnEvent::ThinkingDelta { delta: text })
        }
        EventBody::ToolCall(tc) => {
            streamed.clear();
            Some(RunnerTurnEvent::ToolCall {
                call_id: tc.id,
                tool: tc.tool,
                input: tc.input,
            })
        }
        EventBody::ToolResult(tr) => Some(RunnerTurnEvent::ToolResult {
            call_id: tr.id,
            tool: tr.tool,
            output: serde_json::Value::String(tr.output),
            is_error: tr.is_error,
        }),
        EventBody::Usage(u) => Some(RunnerTurnEvent::Usage {
            usage: RunnerTurnUsage {
                input_tokens: u.input_tokens,
                output_tokens: u.output_tokens,
                cache_read_tokens: u.cached_tokens.unwrap_or(0),
                cache_write_tokens: 0,
                cost_usd: u.cost_usd.unwrap_or(0.0),
                context_tokens: 0,
            },
        }),
        EventBody::Error { message } => Some(RunnerTurnEvent::Error { message }),
        EventBody::HarnessStarted {
            harness,
            model,
            session_id,
        } => Some(RunnerTurnEvent::Lifecycle {
            state: "harness_started".to_string(),
            detail: Some(format!(
                "harness={harness} model={model} session_id={session_id}"
            )),
        }),
        EventBody::HarnessNotice { code, message } => Some(RunnerTurnEvent::Lifecycle {
            state: format!("notice:{code}"),
            detail: Some(message),
        }),
        EventBody::Activity { phase, detail } => Some(RunnerTurnEvent::Lifecycle {
            state: format!("activity:{}", phase.as_str()),
            detail,
        }),
        EventBody::ReplyBlock { kind } => Some(RunnerTurnEvent::Lifecycle {
            state: format!("reply_block:{kind}"),
            detail: None,
        }),
        EventBody::Plan { steps, .. } => {
            let vals = steps
                .into_iter()
                .filter_map(|s| serde_json::to_value(s).ok())
                .collect();
            Some(RunnerTurnEvent::PlanUpdate { steps: vals })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wisp_policy_survives_the_wire_for_all_registered_harnesses() {
        use vesper_harness::agentdef::{HARNESSES, OPTION_NO_TOOLS};
        for backend in HARNESSES {
            let mut spec = PreparedTurnSpec {
                backend: backend.to_string(),
                effort: Some("low".into()),
                ..Default::default()
            };
            assert!(!harness_options(&spec).contains_key(OPTION_NO_TOOLS));
            spec.policy_mode = vesper_node_proto::RunnerPolicyMode::WispReadOnly;
            let wire = serde_json::to_vec(&spec).unwrap();
            let options = harness_options(&serde_json::from_slice(&wire).unwrap());
            assert_eq!(options["sandbox"], "read-only");
            assert!(!options.contains_key(OPTION_NO_TOOLS));
            spec.policy_mode = vesper_node_proto::RunnerPolicyMode::NoTools;
            let wire = serde_json::to_vec(&spec).unwrap();
            let options = harness_options(&serde_json::from_slice(&wire).unwrap());
            assert_eq!(options[OPTION_NO_TOOLS], "true", "{backend}");
            assert_eq!(options["effort"], "low");
            assert_eq!(options["sandbox"], "read-only");
        }
    }

    // A chat's web search grant crossed the wire and was then dropped here,
    // so every node turn launched Claude Code with WebSearch and WebFetch
    // disallowed and Codex with search disabled.
    #[test]
    fn server_harness_options_reach_every_registered_harness() {
        use vesper_harness::agentdef::{
            HARNESSES, OPTION_IMAGE_GENERATION, OPTION_WEB_SEARCH, Resolved, caps_of,
        };
        use vesper_harness::core::{Turn, Workspace};
        let ws = Workspace {
            dir: "/workspace".into(),
            mcp_url: "http://api:8000/mcp".into(),
            token: "tok".into(),
            token_env: "VESPER_TOKEN".into(),
            ..Workspace::default()
        };
        for backend in HARNESSES {
            let launch = |server: &[(&str, &str)]| {
                let spec = PreparedTurnSpec {
                    backend: backend.to_string(),
                    effort: Some("low".into()),
                    harness_options: server
                        .iter()
                        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                        .collect(),
                    ..Default::default()
                };
                let wire = serde_json::to_vec(&spec).unwrap();
                let options = harness_options(&serde_json::from_slice(&wire).unwrap());
                let turn = Turn {
                    spec: Resolved {
                        harness: backend.to_string(),
                        harness_options: options.clone(),
                        ..Resolved::default()
                    },
                    prompt: "hi".into(),
                    ..Turn::default()
                };
                let invocation = vesper_harness::registry::for_name(backend)
                    .unwrap()
                    .invocation(&ws, &turn)
                    .unwrap();
                (options, invocation)
            };
            let (options, granted) = launch(&[
                (OPTION_WEB_SEARCH, "true"),
                (OPTION_IMAGE_GENERATION, "true"),
                ("effort", "high"),
            ]);
            assert_eq!(options[OPTION_WEB_SEARCH], "true", "{backend}");
            assert_eq!(options[OPTION_IMAGE_GENERATION], "true", "{backend}");
            assert_eq!(
                options["effort"], "low",
                "{backend}: the turn's effort wins"
            );
            if caps_of(backend).native_web_search {
                let (_, plain) = launch(&[(OPTION_IMAGE_GENERATION, "true")]);
                assert_ne!(
                    (granted.argv, granted.files),
                    (plain.argv, plain.files),
                    "{backend}: the web search grant must change the launch"
                );
            }
        }
        let wisp = PreparedTurnSpec {
            harness_options: BTreeMap::from([("readonly".to_owned(), "false".to_owned())]),
            policy_mode: vesper_node_proto::RunnerPolicyMode::WispReadOnly,
            ..Default::default()
        };
        assert_eq!(harness_options(&wisp)["readonly"], "true");
    }

    // Plan mode never touches the segment's own `readonly` or `sandbox` (that
    // would end the chat's session), so each launch must narrow itself.
    #[test]
    fn plan_mode_narrows_every_registered_harness_launch() {
        use vesper_harness::agentdef::{
            HARNESSES, Mode, OPTION_PLAN_MODE, Resolved, ResolvedScope, Source,
        };
        use vesper_harness::core::{Turn, Workspace};
        let ws = Workspace {
            dir: "/workspace".into(),
            mcp_url: "http://api:8000/mcp".into(),
            token: "tok".into(),
            token_env: "VESPER_TOKEN".into(),
            ..Workspace::default()
        };
        for backend in HARNESSES {
            let launch = |plan: bool| {
                let mut server =
                    BTreeMap::from([("sandbox".to_owned(), "workspace-write".to_owned())]);
                if plan {
                    server.insert(OPTION_PLAN_MODE.to_owned(), "true".to_owned());
                }
                let spec = PreparedTurnSpec {
                    backend: backend.to_string(),
                    scopes: vec!["repo:read".into(), "repo:write".into(), "tests:run".into()],
                    harness_options: server,
                    ..Default::default()
                };
                let wire = serde_json::to_vec(&spec).unwrap();
                let options = harness_options(&serde_json::from_slice(&wire).unwrap());
                // A coding chat: the segment itself may write and run code.
                let scopes = ["repo:read", "repo:write", "tests:run"]
                    .map(|scope| ResolvedScope {
                        scope: scope.into(),
                        mode: Mode::Allowed,
                        source: Source::Persona,
                    })
                    .to_vec();
                let turn = Turn {
                    spec: Resolved {
                        harness: backend.to_string(),
                        harness_options: options.clone(),
                        scopes,
                        ..Resolved::default()
                    },
                    prompt: "hi".into(),
                    ..Turn::default()
                };
                let invocation = vesper_harness::registry::for_name(backend)
                    .unwrap()
                    .invocation(&ws, &turn)
                    .unwrap();
                (options, invocation)
            };
            let (build, build_launch) = launch(false);
            let (plan, plan_launch) = launch(true);
            assert_eq!(build["sandbox"], "workspace-write", "{backend}");
            assert!(!build.contains_key("readonly"), "{backend}");
            assert_eq!(plan["readonly"], "true", "{backend}");
            assert_eq!(plan["sandbox"], "read-only", "{backend}");
            assert_ne!(
                (build_launch.argv, build_launch.files, build_launch.env),
                (plan_launch.argv, plan_launch.files, plan_launch.env),
                "{backend}: Plan mode must change the launch"
            );
        }
    }

    // Only the executor that holds a Plan turn's writes may hand its shell
    // back; a control plane (or a forged spec) can't ask for it.
    #[test]
    fn plan_shell_from_the_wire_is_dropped() {
        use vesper_harness::agentdef::{OPTION_PLAN_MODE, OPTION_PLAN_SHELL};
        let spec = PreparedTurnSpec {
            harness_options: BTreeMap::from([
                (OPTION_PLAN_MODE.to_owned(), "true".to_owned()),
                (OPTION_PLAN_SHELL.to_owned(), "true".to_owned()),
            ]),
            ..Default::default()
        };
        let options = harness_options(&spec);
        assert!(!options.contains_key(OPTION_PLAN_SHELL), "{options:?}");
        assert_eq!(options["readonly"], "true");
    }

    // Each registered harness, launched for a Plan turn the node guards
    // (`plan_shell`) and one it doesn't: the guarded one keeps a shell where
    // the harness has a shell to keep.
    #[test]
    fn guarded_plan_launch_keeps_the_shell_on_every_harness() {
        use vesper_harness::agentdef::{
            HARNESSES, Mode, OPTION_PLAN_SHELL, Resolved, ResolvedScope, Source,
        };
        use vesper_harness::core::{Turn, Workspace};
        let ws = Workspace {
            dir: "/workspace".into(),
            mcp_url: "http://api:8000/mcp".into(),
            token: "tok".into(),
            token_env: "VESPER_TOKEN".into(),
            container_sandbox: true,
            ..Workspace::default()
        };
        for backend in HARNESSES {
            let launch = |guarded: bool| {
                let mut options = BTreeMap::from([
                    ("readonly".to_owned(), "true".to_owned()),
                    ("sandbox".to_owned(), "read-only".to_owned()),
                ]);
                if guarded {
                    options.insert(OPTION_PLAN_SHELL.to_owned(), "true".to_owned());
                }
                let scopes = ["repo:read", "repo:write", "tests:run"]
                    .map(|scope| ResolvedScope {
                        scope: scope.into(),
                        mode: Mode::Allowed,
                        source: Source::Persona,
                    })
                    .to_vec();
                let turn = Turn {
                    spec: Resolved {
                        harness: backend.to_string(),
                        harness_options: options,
                        scopes,
                        ..Resolved::default()
                    },
                    prompt: "hi".into(),
                    ..Turn::default()
                };
                vesper_harness::registry::for_name(backend)
                    .unwrap()
                    .invocation(&ws, &turn)
                    .unwrap()
            };
            let (held, plain) = (launch(true), launch(false));
            let launch_of = |inv: &vesper_harness::core::Invocation| {
                (inv.argv.clone(), inv.files.clone(), inv.env.clone())
            };
            let caps = vesper_harness::registry::for_name(backend)
                .unwrap()
                .capabilities();
            if caps.gates_shell_at_launch {
                assert_ne!(
                    launch_of(&held),
                    launch_of(&plain),
                    "{backend}: a guarded Plan turn must keep its shell"
                );
            } else {
                assert_eq!(
                    launch_of(&held),
                    launch_of(&plain),
                    "{backend}: its shell isn't a launch option"
                );
            }
        }
    }

    #[test]
    fn git_author_falls_back_for_blank_values() {
        let bundle = PreparedCredentialBundle {
            git_author_name: Some("  ".into()),
            git_author_email: Some(" ada@example.com ".into()),
            ..PreparedCredentialBundle::default()
        };
        let a = GitAuthor::from_bundle(&bundle);
        assert_eq!(a.name, DEFAULT_GIT_AUTHOR_NAME);
        assert_eq!(a.email, "ada@example.com");
        let mut env = BTreeMap::from([("GIT_AUTHOR_NAME".to_string(), "Kept".to_string())]);
        a.apply_env(&mut env);
        assert_eq!(env["GIT_AUTHOR_NAME"], "Kept");
        assert_eq!(env["GIT_COMMITTER_EMAIL"], "ada@example.com");
    }

    #[test]
    fn credential_redactor_covers_env_files_and_ssh_key() {
        let bundle = PreparedCredentialBundle {
            env: BTreeMap::from([("GH_TOKEN".into(), "ghp_envsecret123".into())]),
            files: BTreeMap::from([(
                ".config/harness/auth.json".into(),
                r#"{"access_token":"filesecret-0123456789abcdef"}"#.into(),
            )]),
            ssh_private_key: Some("-----BEGIN KEY-----\nsshsecret\n-----END KEY-----".into()),
            ..PreparedCredentialBundle::default()
        };
        let r = TurnRedactor::builder()
            .credentials(&bundle)
            .token(Some("mcp-token-xyz"))
            .build();
        let out = r.redact(
            "ghp_envsecret123 filesecret-0123456789abcdef mcp-token-xyz -----BEGIN KEY-----\\nsshsecret\\n-----END KEY-----",
        );
        assert!(!out.contains("envsecret"), "{out}");
        assert!(!out.contains("filesecret"), "{out}");
        assert!(!out.contains("mcp-token"), "{out}");
        assert!(!out.contains("sshsecret"), "{out}");
    }

    #[test]
    fn live_prefix_ends_at_a_correction_or_tool_call() {
        use vesper_harness::core::ToolCallEvent;
        let mut prefix = String::new();
        let message = |body: &str, streaming| {
            EventBody::AssistantMessage {
                text: body.into(),
                delta: None,
                streaming,
            }
            .into_event()
        };
        assert!(map_with_stream(&message("draft", true), &mut prefix).is_some());
        assert!(map_with_stream(&message("revised", false), &mut prefix).is_none());
        assert!(prefix.is_empty());
        let _ = map_with_stream(&message("checking", true), &mut prefix);
        let tool = EventBody::ToolCall(ToolCallEvent::default()).into_event();
        let _ = map_with_stream(&tool, &mut prefix);
        assert!(matches!(
            map_with_stream(&message("answer", false), &mut prefix),
            Some(RunnerTurnEvent::TextDelta { delta }) if delta == "answer"
        ));
    }

    #[test]
    fn session_redacts_every_split_before_delivery_and_keeps_one_completion() {
        use vesper_harness::core::ToolCallEvent;
        let secret = "sk-secret-777";
        for split in 1..secret.len() {
            let (tx, mut rx) = mpsc::unbounded_channel();
            let mut pump = HarnessOutputPump::new(
                TurnRedactor::builder()
                    .token(Some(secret))
                    .token(Some("sk-secret"))
                    .build(),
                true,
            );
            let preview = format!("🌍 {}", &secret[..split]);
            pump.session_delta(&preview, &tx);
            assert!(
                matches!(rx.try_recv(), Ok(RunnerTurnEvent::TextDelta{delta}) if delta == "🌍 ")
            );
            pump.session_delta(&secret[split..], &tx);
            pump.session_event(
                EventBody::AssistantMessage {
                    text: format!("🌍 {secret}!"),
                    delta: None,
                    streaming: false,
                }
                .into_event(),
                &tx,
            );
            pump.session_event(
                EventBody::ToolCall(ToolCallEvent {
                    input: serde_json::json!({"value":secret}),
                    ..Default::default()
                })
                .into_event(),
                &tx,
            );
            let mut result = TurnResult {
                final_text: format!("answer {secret}"),
                ..Default::default()
            };
            pump.session_result(&mut result, &tx);
            assert_eq!(result.final_text, "answer [redacted]");
            let mut text = String::new();
            while let Ok(event) = rx.try_recv() {
                assert!(!format!("{event:?}").contains("sk-secret"));
                if let RunnerTurnEvent::TextDelta { delta } = event {
                    text.push_str(&delta);
                }
            }
            assert_eq!(text, "[redacted]!answer [redacted]");
            let log = String::from_utf8(pump.into_transcript()).unwrap();
            assert!(!log.contains("sk-secret"));
            assert_eq!(log.lines().count(), 3);
        }
    }

    #[test]
    fn pump_redacts_transcript_and_streamed_text() {
        struct Echo;
        impl Parser for Echo {
            fn line(&mut self, line: &[u8]) -> Vec<Event> {
                vec![
                    EventBody::AssistantMessage {
                        text: String::from_utf8_lossy(line).into_owned(),
                        delta: None,
                        streaming: false,
                    }
                    .into_event(),
                ]
            }
            fn result(&self) -> TurnResult {
                TurnResult::default()
            }
        }
        let redactor = TurnRedactor::builder().token(Some("sk-secret-777")).build();
        let mut pump = HarnessOutputPump::new(redactor, true);
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut parser = Echo;
        assert!(pump.harness_line(&mut parser, "key is sk-secret-777", &tx));
        drop(tx);
        let mut texts = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            let s = serde_json::to_string(&ev).unwrap_or_default();
            assert!(!s.contains("sk-secret-777"), "leaked in {s}");
            if let RunnerTurnEvent::TextDelta { delta } = ev {
                texts.push(delta);
            }
        }
        assert_eq!(texts, vec!["key is [redacted]".to_string()]);
        let transcript = String::from_utf8(pump.into_transcript()).unwrap_or_default();
        assert_eq!(transcript, "key is [redacted]\n");
    }

    #[test]
    fn transcript_key_prefers_seq() {
        assert_eq!(transcript_key("r", "t", 7), "runs/r/turn-007.jsonl");
        assert_eq!(transcript_key("r", "t", 0), "runs/r/turns/t.jsonl");
    }

    #[test]
    fn aside_parent_run_needs_another_run_named_by_one_safe_segment() {
        let spec = |run: &str, parent: Option<&str>| PreparedTurnSpec {
            run_id: run.into(),
            parent_workspace_run_id: parent.map(Into::into),
            ..Default::default()
        };
        assert_eq!(aside_parent_run(&spec("a-1", Some("p-1"))), Some("p-1"));
        for bad in [
            None,
            Some(""),
            Some("a-1"),
            Some(".."),
            Some("p/1"),
            Some("../p"),
        ] {
            assert_eq!(aside_parent_run(&spec("a-1", bad)), None, "{bad:?}");
        }
        assert_eq!(aside_parent_run(&spec("../a", Some("p-1"))), None);
        assert_eq!(aside_scratch_rel("a-1"), ".vesper-run/asides/a-1");
        let note = with_aside_workspace_note("Be brief.", "/workspace");
        assert!(note.starts_with("Be brief.\n\n"), "{note}");
        assert!(
            note.contains("attached read-only at `/workspace`"),
            "{note}"
        );
        assert_eq!(
            with_aside_workspace_note("", "/w"),
            aside_workspace_note("/w")
        );
    }
}
