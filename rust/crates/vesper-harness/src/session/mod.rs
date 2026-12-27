//! Bidirectional harness sessions and the process
//! plumbing under them.
//!
//! Who owns what:
//!
//! 1. The runner asks the adapter for `SessionHarness::session_invocation`
//!    and starts it through a [`Spawner`]: [`LocalSpawner`] on this machine,
//!    or the guest agent's spawner inside the microVM. Both hand back the
//!    same [`SpawnedProcess`].
//! 2. The runner keeps the process's `stderr` (it drains it into the raw log
//!    concurrently, or the child blocks on a full pipe) and its
//!    [`ProcessHandle`] (interrupt, kill, wait).
//! 3. The runner gives `stdin` and `stdout` to the adapter as [`SessionIo`]
//!    and awaits `run_session` (one turn) or `open_session` (a warm session
//!    kept across turns). The adapter speaks its protocol over them, reports
//!    through [`SessionCallbacks`], authorizes every tool call with
//!    `check_tool` (see [`check_policy`]), and returns the turn's result.
//! 4. Cancellation is explicit: adapters watch the `CancellationToken` they
//!    are given, stop reading, and return `HarnessError::Cancelled`. The
//!    runner then interrupts or kills the process through its handle.

mod local;

pub use local::LocalSpawner;

use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde::Serialize;
use serde_json::{Map, Value};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::core::{
    Event, EventSink, Harness, HarnessError, Invocation, Turn, TurnResult, Workspace,
};

/// The longest stdout line a session reader accepts (32 MiB).
pub const SESSION_MAX_SCAN_BYTES: usize = 32 << 20;

/// A process's stdin as a session writes it.
pub type BoxedWriter = Box<dyn AsyncWrite + Send + Unpin>;
/// A process's stdout or stderr as a session reads it.
pub type BoxedReader = Box<dyn AsyncRead + Send + Unpin>;

/// A tool policy decision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PolicyDecision {
    Allow,
    /// Deny with the reason the agent is shown; "" lets `check_policy` say
    /// "Vesper denied the tool".
    Deny(String),
}

/// Authorizes a single tool call in-process.
/// Implementations must fail closed: any error is a `Deny`. The future
/// should observe its own timeout; the session cancels by dropping it.
pub type PolicyFn =
    Arc<dyn Fn(String, Map<String, Value>) -> BoxFuture<'static, PolicyDecision> + Send + Sync>;

/// What a deny says when Vesper's policy can't be reached.
pub const POLICY_UNAVAILABLE: &str =
    "Vesper tool policy is unavailable. Do not run this tool; end the turn and ask for help.";

/// Applies a turn's policy to one tool call, failing closed: a turn without
/// tools denies everything without asking, a missing policy denies, and an
/// empty deny reason gets a default.
pub async fn check_policy(
    policy: Option<&PolicyFn>,
    no_tools: bool,
    tool: &str,
    input: Option<Map<String, Value>>,
) -> PolicyDecision {
    if no_tools {
        return PolicyDecision::Deny("This turn has no tools".into());
    }
    let Some(policy) = policy else {
        return PolicyDecision::Deny(POLICY_UNAVAILABLE.into());
    };
    match policy(tool.to_string(), input.unwrap_or_default()).await {
        PolicyDecision::Deny(reason) if reason.is_empty() => {
            PolicyDecision::Deny("Vesper denied the tool".into())
        }
        decision => decision,
    }
}

/// Lets the runner request a protocol-native interrupt or mid-turn steer
/// before falling back to OS signals or turn replacement.
pub trait SessionControl: Send + Sync {
    fn interrupt(&self) -> BoxFuture<'_, Result<(), HarnessError>>;
    /// `HarnessError::SteerUnsupported` when this session or turn state can't
    /// take one; `SteerDeferred` when steers arrive through Vesper's
    /// hook/MCP claim instead.
    fn steer<'a>(&'a self, message: &'a str) -> BoxFuture<'a, Result<(), HarnessError>>;
    /// Whether the harness claims pending steers through Vesper's hook/MCP
    /// endpoints instead of receiving push messages over stdio.
    fn external_steer_delivery(&self) -> bool {
        false
    }
}

/// A callback taking text (a delta, a session ID).
pub type StrCallback = Arc<dyn Fn(&str) + Send + Sync>;
/// A callback taking one raw stdout line.
pub type RawCallback = Arc<dyn Fn(&[u8]) + Send + Sync>;
/// A callback handed the session's protocol control once it exists.
pub type ControlCallback = Arc<dyn Fn(Arc<dyn SessionControl>) + Send + Sync>;

/// Delivers normalized events, session IDs, raw stdout lines, protocol
/// control handles, and in-process tool authorization during a session.
/// Every callback is optional.
#[derive(Clone, Default)]
pub struct SessionCallbacks {
    pub on_event: Option<EventSink>,
    pub on_text_delta: Option<StrCallback>,
    pub on_session: Option<StrCallback>,
    pub on_context_tokens: Option<Arc<dyn Fn(i64) + Send + Sync>>,
    pub on_raw: Option<RawCallback>,
    pub on_control: Option<ControlCallback>,
    pub check_tool: Option<PolicyFn>,
}

impl SessionCallbacks {
    pub fn event(&self, e: Event) {
        if let Some(f) = &self.on_event {
            f(e);
        }
    }

    pub fn text_delta(&self, delta: &str) {
        if let Some(f) = &self.on_text_delta {
            f(delta);
        }
    }

    pub fn session(&self, id: &str) {
        if let Some(f) = &self.on_session {
            f(id);
        }
    }

    pub fn context_tokens(&self, n: i64) {
        if let Some(f) = &self.on_context_tokens {
            f(n);
        }
    }

    pub fn raw(&self, line: &[u8]) {
        if let Some(f) = &self.on_raw {
            f(line);
        }
    }

    pub fn control(&self, c: Arc<dyn SessionControl>) {
        if let Some(f) = &self.on_control {
            f(c);
        }
    }
}

/// The two streams a session speaks over.
pub struct SessionIo {
    pub stdin: BoxedWriter,
    pub stdout: BoxedReader,
}

/// Drives a turn over bidirectional stdio pipes.
pub trait SessionHarness: Harness {
    fn session_invocation(&self, ws: &Workspace, turn: &Turn) -> Result<Invocation, HarnessError>;
    fn run_session<'a>(
        &'a self,
        cancel: CancellationToken,
        io: SessionIo,
        ws: &'a Workspace,
        turn: &'a Turn,
        cb: SessionCallbacks,
    ) -> BoxFuture<'a, Result<TurnResult, HarnessError>>;
}

/// An already-initialized bidirectional harness process kept alive across
/// consecutive chat turns to skip CLI boot, MCP connection, and session
/// resume on follow-up messages.
pub trait PersistentSession: Send {
    /// Time spent waiting for protocol initialization within open_session,
    /// when the adapter has a distinct initialization exchange.
    fn initialize_duration(&self) -> Option<std::time::Duration> {
        None
    }

    /// Applies the spec's model and effort before a turn, with no prompt or
    /// inference: once when the session opens, and on every reuse when the
    /// adapter declares `live_selection`. An error means the session can't
    /// take this selection; it's dropped and a fresh process starts. The
    /// default suits adapters that select at launch or with each turn.
    fn prepare_model<'a>(
        &'a mut self,
        _cancel: CancellationToken,
        _spec: &'a crate::agentdef::Resolved,
    ) -> BoxFuture<'a, Result<(), HarnessError>> {
        Box::pin(async { Ok(()) })
    }

    /// Whether this persistent session can start a fresh, empty conversation
    /// context for the next turn without restarting its child process.
    /// - Codex: `thread/start` opens a new thread on the same `app-server`.
    /// - Antigravity: `session/new` opens a new session on the same `acp` process.
    /// - Local: sends `stateless: true` to skip history on the next turn.
    /// - Claude Code: returns `false` (clean context uses a 0-turn standby process).
    fn supports_clean_reset(&self) -> bool {
        false
    }

    /// Resets the session to a fresh, empty conversation context before the
    /// next turn. Only called when [`Self::supports_clean_reset`] returns `true`.
    fn reset_context<'a>(
        &'a mut self,
        _cancel: CancellationToken,
        _turn: &'a Turn,
    ) -> BoxFuture<'a, Result<(), HarnessError>> {
        Box::pin(async {
            Err(HarnessError::Protocol(
                "session does not support clean context reset".into(),
            ))
        })
    }

    /// Sends one turn over the open session and returns once it finishes.
    /// `&mut self` rules out concurrent turns on one session.
    fn run_turn<'a>(
        &'a mut self,
        cancel: CancellationToken,
        turn: &'a Turn,
        cb: SessionCallbacks,
    ) -> BoxFuture<'a, Result<TurnResult, HarnessError>>;
    /// Whether the underlying stdio stream is still usable.
    fn alive(&self) -> bool;
    /// Closes stdin so the harness process exits cleanly.
    fn close(&mut self) -> BoxFuture<'_, Result<(), HarnessError>>;
}

/// Implemented by harnesses that can keep a bidirectional stdio process warm
/// across consecutive turns.
pub trait PersistentSessionHarness: SessionHarness {
    fn open_session<'a>(
        &'a self,
        cancel: CancellationToken,
        io: SessionIo,
        ws: &'a Workspace,
        turn: &'a Turn,
        cb: SessionCallbacks,
    ) -> BoxFuture<'a, Result<Box<dyn PersistentSession>, HarnessError>>;
}

/// Starts a harness process. The same session code runs against a local
/// process ([`LocalSpawner`]) or one the guest agent starts inside the
/// microVM; implementations must:
///
/// - run `inv.argv` (argv[0] is the program) in `dir`, the absolute working
///   directory as the process sees it (the checkout, or a delegated run's
///   worktree);
/// - write `inv.files` relative to `dir` first, creating parent directories,
///   and refuse paths that escape it;
/// - pass `inv.env` on top of the environment the spawner provides;
/// - make the child its own process group, so interrupt and kill reach the
///   whole tree the CLI starts.
pub trait Spawner: Send + Sync {
    fn spawn<'a>(
        &'a self,
        inv: &'a Invocation,
        dir: &'a str,
    ) -> BoxFuture<'a, Result<SpawnedProcess, HarnessError>>;
}

/// A started harness process: its three streams and its control handle.
pub struct SpawnedProcess {
    pub stdin: BoxedWriter,
    pub stdout: BoxedReader,
    pub stderr: BoxedReader,
    pub handle: Box<dyn ProcessHandle>,
}

/// Controls a started process. Every method takes `&self` so the runner can
/// interrupt or kill while another task awaits `wait`.
pub trait ProcessHandle: Send + Sync {
    /// SIGINT to the process group: let the harness end its turn.
    fn interrupt(&self) -> Result<(), HarnessError>;
    /// SIGKILL to the process group.
    fn kill(&self) -> Result<(), HarnessError>;
    /// The exit code once the process exits (-1 when a signal ended it).
    fn wait(&self) -> BoxFuture<'_, Result<i32, HarnessError>>;
}

/// Serializes NDJSON writes and close across tasks so concurrent control
/// calls (interrupt, steer) and normal RPC replies never interleave bytes.
pub struct LineWriter<W> {
    w: Mutex<Option<W>>,
}

impl<W: AsyncWrite + Send + Unpin> LineWriter<W> {
    pub fn new(w: W) -> LineWriter<W> {
        LineWriter {
            w: Mutex::new(Some(w)),
        }
    }

    /// Writes v as one JSON line (the whole line in one write, then flushes).
    pub async fn write_json<T: Serialize + ?Sized>(&self, v: &T) -> Result<(), HarnessError> {
        let mut b = serde_json::to_vec(v)?;
        b.push(b'\n');
        let mut guard = self.w.lock().await;
        let w = guard.as_mut().ok_or(HarnessError::ClosedPipe)?;
        w.write_all(&b).await?;
        w.flush().await?;
        Ok(())
    }

    /// Closes the stream once; later closes are no-ops and later writes fail
    /// with `ClosedPipe`.
    pub async fn close(&self) -> Result<(), HarnessError> {
        let mut guard = self.w.lock().await;
        match guard.take() {
            Some(mut w) => Ok(w.shutdown().await?),
            None => Ok(()),
        }
    }

    pub async fn is_closed(&self) -> bool {
        self.w.lock().await.is_none()
    }
}

/// Reads newline-delimited JSON frames with bounded line memory
/// (`SESSION_MAX_SCAN_BYTES`), dropping a trailing `\r` and preserving a
/// final unterminated line at EOF. Shared across all stdio session drivers.
pub struct LineReader<R = BoxedReader> {
    r: BufReader<R>,
}

impl<R: AsyncRead + Unpin> LineReader<R> {
    pub fn new(r: R) -> LineReader<R> {
        LineReader {
            r: BufReader::new(r),
        }
    }

    pub fn with_capacity(capacity: usize, r: R) -> LineReader<R> {
        LineReader {
            r: BufReader::with_capacity(capacity, r),
        }
    }

    /// Reads the next line without cancellation; `Ok(None)` at clean EOF.
    pub async fn next_line(&mut self) -> Result<Option<Vec<u8>>, HarnessError> {
        let mut line = Vec::new();
        loop {
            let avail = self.r.fill_buf().await?;
            if avail.is_empty() {
                return Ok((!line.is_empty()).then(|| strip_cr(line)));
            }
            let (take, done) = match avail.iter().position(|&b| b == b'\n') {
                Some(i) => (i, true),
                None => (avail.len(), false),
            };
            line.extend_from_slice(&avail[..take]);
            self.r.consume(if done { take + 1 } else { take });
            if line.len() > SESSION_MAX_SCAN_BYTES {
                return Err(HarnessError::Protocol(
                    "session stdout line exceeds the scan limit".into(),
                ));
            }
            if done {
                return Ok(Some(strip_cr(line)));
            }
        }
    }

    /// Reads the next line, returning `HarnessError::Cancelled` once `cancel` fires.
    pub async fn next(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<Option<Vec<u8>>, HarnessError> {
        tokio::select! {
            biased;
            () = cancel.cancelled() => Err(HarnessError::Cancelled),
            line = self.next_line() => line,
        }
    }
}

fn strip_cr(mut line: Vec<u8>) -> Vec<u8> {
    if line.last() == Some(&b'\r') {
        line.pop();
    }
    line
}

#[cfg(test)]
mod tests;
