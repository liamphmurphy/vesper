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
use vesper_harness::agentdef::{HarnessKind, McpServer, Mode, Resolved, ResolvedScope, Source};
use vesper_harness::core::{Event, EventBody, Parser, TurnResult};
use vesper_harness::skills::SKILLS_EXCLUDE_FILE;
use vesper_proto::runner_node::{
    PreparedCredentialBundle, PreparedTurnSpec, RunnerTurnEvent, RunnerTurnUsage,
};

use crate::credentials::validate_safe_relative_path;
use crate::error::NodeError;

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
#[derive(Debug, Default)]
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
            // The line is already redacted, so there is nothing left to scrub.
            if let Some(stored) = stored_run_event(&ev, &[]) {
                let _ = event_tx.send(stored);
            }
            if let Some(mapped) = map_harness_event(&ev) {
                sent_text |= matches!(mapped, RunnerTurnEvent::TextDelta { .. });
                let _ = event_tx.send(mapped);
            }
        }
        if self.record_context
            && let Some(ev) = self.context.observe(parser.context_tokens())
        {
            let _ = event_tx.send(ev);
        }
        sent_text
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
    match ev.as_body()? {
        EventBody::AssistantMessage {
            text,
            delta,
            streaming: _,
        } => {
            let chunk = delta.unwrap_or(text);
            (!chunk.is_empty()).then_some(RunnerTurnEvent::TextDelta { delta: chunk })
        }
        EventBody::Thinking { text } => {
            (!text.is_empty()).then_some(RunnerTurnEvent::ThinkingDelta { delta: text })
        }
        EventBody::ToolCall(tc) => Some(RunnerTurnEvent::ToolCall {
            call_id: tc.id,
            tool: tc.tool,
            input: tc.input,
        }),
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

/// The harness spec a main turn runs with: the server's [`Resolved`] from
/// `harness_spec` (the run's frozen spec with this turn's skills and harness
/// options), else (an older server) one built from `scopes`. Either way the
/// harness is `kind` and the turn's own `model` and `effort` win; scopes the
/// server's spec lacks come from `scopes`, allowed.
#[must_use]
pub fn main_turn_resolved(spec: &PreparedTurnSpec, kind: HarnessKind) -> Resolved {
    let mut resolved = spec
        .harness_spec
        .as_ref()
        .and_then(|v| {
            serde_json::from_value::<Resolved>(v.clone())
                .inspect_err(|err| tracing::warn!(%err, "ignoring an unreadable harness_spec"))
                .ok()
        })
        .unwrap_or_default();
    resolved.harness = kind.as_str().to_string();
    if let Some(model) = spec.model.as_deref().filter(|m| !m.trim().is_empty()) {
        resolved.model = model.to_string();
    }
    if let Some(effort) = spec
        .effort
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        resolved
            .harness_options
            .insert("effort".to_string(), effort.to_string());
    }
    if resolved.scopes.is_empty() {
        resolved.scopes = spec
            .scopes
            .iter()
            .map(|s| ResolvedScope {
                scope: s.clone(),
                mode: Mode::Allowed,
                source: Source::Agent,
            })
            .collect();
    }
    // `harness_spec` already carries the run's MCP servers; an older server
    // sends them only in `mcp_servers`.
    if resolved.mcp_servers.is_empty() {
        resolved.mcp_servers = harness_mcp_servers(spec);
    }
    resolved
}

/// The turn's generated workspace files (`PreparedTurnSpec::workspace_files`)
/// with their bytes: inline text as is, CAS blobs fetched through `blobs`.
/// Paths are checked to stay inside the workspace. Each executor writes them
/// where its workspace is (they live under `.vesper-run/`, which the node
/// keeps out of git).
pub async fn turn_workspace_files(
    spec: &PreparedTurnSpec,
    blobs: Option<&NodeCasBlobClient>,
) -> Result<Vec<(std::path::PathBuf, Vec<u8>)>, NodeError> {
    let mut out = Vec::with_capacity(spec.workspace_files.len());
    for f in &spec.workspace_files {
        let rel = validate_safe_relative_path(&f.path)?;
        let body = if f.sha256.trim().is_empty() {
            f.content.clone().into_bytes()
        } else {
            let Some(blobs) = blobs else {
                return Err(NodeError::InvalidInput(
                    "turn requires workspace_files blobs but NodeCasBlobClient is not configured"
                        .into(),
                ));
            };
            blobs.get_bytes(&f.sha256).await?
        };
        out.push((rel, body));
    }
    Ok(out)
}

/// Merges two `.vesper-run/skills-exclude.txt` lists (the rule files the
/// server generated and the skill folders a harness invocation writes),
/// keeping each pattern once, so neither overwrites the other.
#[must_use]
pub fn merge_exclude_lists(existing: &[u8], add: &[u8]) -> Vec<u8> {
    let mut out = String::new();
    let mut seen = std::collections::HashSet::new();
    for line in String::from_utf8_lossy(existing)
        .lines()
        .chain(String::from_utf8_lossy(add).lines())
    {
        let line = line.trim();
        if !line.is_empty() && seen.insert(line.to_string()) {
            out.push_str(line);
            out.push('\n');
        }
    }
    out.into_bytes()
}

/// A turn's files with a harness invocation's added: its
/// [`SKILLS_EXCLUDE_FILE`] is merged into the one already there
/// ([`merge_exclude_lists`]), every other file replaces its path.
pub fn add_invocation_files(
    files: &mut std::collections::HashMap<String, Vec<u8>>,
    invocation: impl IntoIterator<Item = (String, Vec<u8>)>,
) {
    for (path, body) in invocation {
        if path == SKILLS_EXCLUDE_FILE
            && let Some(existing) = files.get(&path)
        {
            let merged = merge_exclude_lists(existing, &body);
            files.insert(path, merged);
        } else {
            files.insert(path, body);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn main_turn_resolved_uses_the_servers_spec_with_the_turns_model_and_effort() {
        // An older server: a minimal spec from scopes, model and effort.
        let old = PreparedTurnSpec {
            model: Some("m1".into()),
            effort: Some("high".into()),
            scopes: vec!["chat".into()],
            ..PreparedTurnSpec::default()
        };
        let r = main_turn_resolved(&old, HarnessKind::ClaudeCode);
        assert_eq!(r.harness, HarnessKind::ClaudeCode.as_str());
        assert_eq!(r.model, "m1");
        assert_eq!(r.option("effort"), "high");
        assert_eq!(r.scopes.len(), 1);
        assert!(matches!(r.scopes[0].mode, Mode::Allowed));
        assert!(r.skills.is_empty());

        // A current server: its skills, options and scope modes reach the
        // harness; the node still picks the harness, model and effort.
        let spec = PreparedTurnSpec {
            model: Some("m2".into()),
            effort: Some("low".into()),
            scopes: vec!["chat".into()],
            harness_spec: Some(serde_json::json!({
                "harness": "codex",
                "model": "stale",
                "skills": [{"name": "canvas", "description": "d", "body": "b"}],
                "harness_options": {"image_generation": "true", "effort": "max"},
                "scopes": [{"scope": "repo:write", "mode": "requires_approval", "source": "agent"}]
            })),
            ..PreparedTurnSpec::default()
        };
        let r = main_turn_resolved(&spec, HarnessKind::ClaudeCode);
        assert_eq!(r.harness, HarnessKind::ClaudeCode.as_str());
        assert_eq!(r.model, "m2");
        assert_eq!(r.option("effort"), "low");
        assert_eq!(r.option("image_generation"), "true");
        assert_eq!(r.skills.len(), 1);
        assert_eq!(r.scopes.len(), 1);
        assert_eq!(r.scopes[0].scope, "repo:write");
        assert!(matches!(r.scopes[0].mode, Mode::RequiresApproval));
    }

    #[test]
    fn invocation_skill_excludes_join_the_rule_excludes() {
        let mut files = std::collections::HashMap::new();
        files.insert(
            SKILLS_EXCLUDE_FILE.to_string(),
            b"/.agents/rules/vesper-01.md\n".to_vec(),
        );
        add_invocation_files(
            &mut files,
            vec![
                (
                    SKILLS_EXCLUDE_FILE.to_string(),
                    b"/.claude/skills/canvas/\n/.agents/rules/vesper-01.md\n".to_vec(),
                ),
                (".claude/skills/canvas/SKILL.md".to_string(), b"x".to_vec()),
            ],
        );
        assert_eq!(
            String::from_utf8_lossy(&files[SKILLS_EXCLUDE_FILE]),
            "/.agents/rules/vesper-01.md\n/.claude/skills/canvas/\n"
        );
        assert!(files.contains_key(".claude/skills/canvas/SKILL.md"));
    }

    #[tokio::test]
    async fn workspace_files_inline_text_and_refuse_escaping_paths() {
        use vesper_proto::runner_node::TurnFileSpec;
        let spec = PreparedTurnSpec {
            workspace_files: vec![TurnFileSpec {
                path: ".vesper-run/context/a.md".into(),
                content: "# A".into(),
                ..TurnFileSpec::default()
            }],
            ..PreparedTurnSpec::default()
        };
        let files = turn_workspace_files(&spec, None).await.unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].0, std::path::Path::new(".vesper-run/context/a.md"));
        assert_eq!(files[0].1, b"# A");

        let escaping = PreparedTurnSpec {
            workspace_files: vec![TurnFileSpec {
                path: "../outside.md".into(),
                content: "x".into(),
                ..TurnFileSpec::default()
            }],
            ..PreparedTurnSpec::default()
        };
        assert!(turn_workspace_files(&escaping, None).await.is_err());

        // A CAS file needs a blob client.
        let cas = PreparedTurnSpec {
            workspace_files: vec![TurnFileSpec {
                path: ".vesper-run/references/persona.png".into(),
                sha256: "ab".repeat(32),
                size_bytes: 3,
                ..TurnFileSpec::default()
            }],
            ..PreparedTurnSpec::default()
        };
        assert!(turn_workspace_files(&cas, None).await.is_err());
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
}
