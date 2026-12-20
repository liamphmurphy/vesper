//! Node-side stage timing for one turn.
//!
//! A turn's wait before the first token is spread over several stages, and
//! only the node can see the ones that happen on it: getting the run's
//! workspace ready, preparing the launch, starting the harness, and
//! the harness's time to its first text. [`TurnTimer`] records them as the
//! executor passes each mark and turns them into one `turn_timing` run event.
//!
//! The control plane completes the picture when it stores the event (it adds
//! `queue_wait_ms`, the time from the turn being created to a node claiming
//! it), so every part of "send to first text" ends up in one place.

use std::time::{Duration, Instant};

use serde_json::{Value, json};
use vesper_node_proto::{PreparedTurnSpec, RunnerTurnEvent, TURN_TIMING_STATE};

/// Marks passed during one turn, each recorded at most once.
#[derive(Debug, Clone)]
pub struct TurnTimer {
    entry: Instant,
    workspace_ready: Option<Instant>,
    spawn_started: Option<Instant>,
    harness_started: Option<Instant>,
    first_text: Option<Instant>,
    session_mode: &'static str,
    session_setup: Option<SessionSetup>,
}

#[derive(Debug, Clone)]
pub(crate) struct SessionSetup {
    pub process_spawn: Duration,
    pub open_session: Duration,
    pub initialize: Option<Duration>,
    pub prepare_model: Duration,
}

impl TurnTimer {
    /// Starts timing a turn that reached the node just now.
    #[must_use]
    pub fn start() -> Self {
        Self::start_at(Instant::now())
    }

    #[must_use]
    pub fn start_at(entry: Instant) -> Self {
        Self {
            entry,
            workspace_ready: None,
            spawn_started: None,
            harness_started: None,
            first_text: None,
            session_mode: "one_shot",
            session_setup: None,
        }
    }

    /// Workspace setup is complete. A lazy VM can still boot at launch.
    pub fn workspace_ready(&mut self) {
        self.workspace_ready.get_or_insert_with(Instant::now);
    }

    /// The launch is prepared and the harness process is about to start.
    pub fn spawn_started(&mut self) {
        self.spawn_started.get_or_insert_with(Instant::now);
    }

    pub(crate) fn session_setup(&mut self, setup: SessionSetup) {
        self.session_setup = Some(setup);
    }

    pub(crate) fn session_mode(&mut self, mode: &'static str) {
        self.session_mode = mode;
    }

    /// The harness process is running.
    pub fn harness_started(&mut self) {
        self.harness_started.get_or_insert_with(Instant::now);
    }

    /// The harness produced its first text. Counted only once the harness is
    /// running, and only the first time.
    pub fn first_text(&mut self) {
        if self.harness_started.is_some() {
            self.first_text.get_or_insert_with(Instant::now);
        }
    }

    /// The turn's `turn_timing` payload as of `now`. Stages the turn never
    /// reached are `null`.
    ///
    /// - `workspace_ms`: node received the turn → workspace ready.
    /// - `prepare_ms`: workspace ready → harness about to start (credentials,
    ///   test environment, sidecars).
    /// - `spawn_ms`: launch including any persistent session handshake.
    /// - `setup_ms`: node received the turn → harness running (the sum of the
    ///   three above).
    /// - `first_text_ms`: harness running → first text.
    /// - `harness_ms`: harness running → turn ended.
    /// - `node_total_ms`: node received the turn → turn ended.
    #[must_use]
    pub fn payload(&self, spec: &PreparedTurnSpec, now: Instant) -> Value {
        let ms = |from: Instant, to: Option<Instant>| -> Value {
            to.map_or(Value::Null, |to| {
                json!(
                    i64::try_from(to.saturating_duration_since(from).as_millis())
                        .unwrap_or(i64::MAX)
                )
            })
        };
        let between = |from: Option<Instant>, to: Option<Instant>| -> Value {
            match (from, to) {
                (Some(from), Some(_)) => ms(from, to),
                _ => Value::Null,
            }
        };
        let mut payload = json!({
            "state": TURN_TIMING_STATE,
            "turn": spec.seq,
            "harness": spec.backend,
            "model": spec.model.clone().unwrap_or_default(),
            "effort": spec.effort.clone().unwrap_or_default(),
            "resume": spec.resume_session_id.is_some(),
            "warm_session": matches!(self.session_mode, "reused" | "prepared"),
            "session_mode": self.session_mode,
            "executor": "node",
            "workspace_ms": ms(self.entry, self.workspace_ready),
            "prepare_ms": between(self.workspace_ready, self.spawn_started),
            "spawn_ms": between(self.spawn_started, self.harness_started),
            "setup_ms": ms(self.entry, self.harness_started),
            "first_text_ms": between(self.harness_started, self.first_text),
            "harness_ms": self
                .harness_started
                .map_or(Value::Null, |started| ms(started, Some(now))),
            "node_total_ms": ms(self.entry, Some(now)),
        });
        // Subsets of spawn_ms on a successful open. A cache hit should
        // never inherit the setup time from a previous turn.
        if let Some(setup) = &self.session_setup {
            payload["process_spawn_ms"] = json!(setup.process_spawn.as_millis());
            payload["open_session_ms"] = json!(setup.open_session.as_millis());
            payload["prepare_model_ms"] = json!(setup.prepare_model.as_millis());
            if let Some(initialize) = setup.initialize {
                payload["initialize_ms"] = json!(initialize.as_millis());
            }
        }
        payload
    }

    /// The run event that stores [`TurnTimer::payload`] with the turn's
    /// other lifecycle events.
    #[must_use]
    pub fn run_event(&self, spec: &PreparedTurnSpec) -> RunnerTurnEvent {
        RunnerTurnEvent::RunEvent {
            event_type: "lifecycle".to_string(),
            payload: self.payload(spec, Instant::now()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn spec() -> PreparedTurnSpec {
        PreparedTurnSpec {
            seq: 3,
            backend: "claude-code".into(),
            model: Some("opus".into()),
            effort: None,
            resume_session_id: Some("sess".into()),
            ..PreparedTurnSpec::default()
        }
    }

    /// A timer whose marks sit at fixed offsets from its entry.
    fn timer(
        workspace: Option<u64>,
        spawn: Option<u64>,
        harness: Option<u64>,
        text: Option<u64>,
    ) -> (TurnTimer, Instant) {
        let entry = Instant::now();
        let at = |ms: u64| entry + Duration::from_millis(ms);
        let t = TurnTimer {
            entry,
            workspace_ready: workspace.map(at),
            spawn_started: spawn.map(at),
            harness_started: harness.map(at),
            first_text: text.map(at),
            session_mode: "one_shot",
            session_setup: None,
        };
        (t, entry)
    }

    #[test]
    fn payload_splits_the_stages() {
        let (t, entry) = timer(Some(400), Some(450), Some(900), Some(1_900));
        let p = t.payload(&spec(), entry + Duration::from_millis(3_000));
        assert_eq!(p["state"], "turn_timing");
        assert_eq!(p["turn"], 3);
        assert_eq!(p["harness"], "claude-code");
        assert_eq!(p["model"], "opus");
        assert_eq!(p["effort"], "");
        assert_eq!(p["resume"], true);
        assert_eq!(p["warm_session"], false);
        assert_eq!(p["workspace_ms"], 400);
        assert_eq!(p["prepare_ms"], 50);
        assert_eq!(p["spawn_ms"], 450);
        assert_eq!(p["setup_ms"], 900);
        assert_eq!(p["first_text_ms"], 1_000);
        assert_eq!(p["harness_ms"], 2_100);
        assert_eq!(p["node_total_ms"], 3_000);
    }

    #[test]
    fn stages_a_turn_never_reached_are_null() {
        // Failed while preparing: no harness, so nothing after the workspace.
        let (t, entry) = timer(Some(250), None, None, None);
        let p = t.payload(&spec(), entry + Duration::from_millis(300));
        assert_eq!(p["workspace_ms"], 250);
        for key in [
            "prepare_ms",
            "spawn_ms",
            "setup_ms",
            "first_text_ms",
            "harness_ms",
        ] {
            assert!(p[key].is_null(), "{key} should be null: {p}");
        }
        assert_eq!(p["node_total_ms"], 300);

        // A harness that never wrote text still reports its own time.
        let (t, entry) = timer(Some(10), Some(10), Some(20), None);
        let p = t.payload(&spec(), entry + Duration::from_millis(120));
        assert!(p["first_text_ms"].is_null());
        assert_eq!(p["harness_ms"], 100);
    }

    #[test]
    fn a_mark_is_recorded_once_and_text_needs_a_running_harness() {
        let mut t = TurnTimer::start();
        t.first_text(); // no harness yet: ignored
        assert!(t.first_text.is_none());
        t.harness_started();
        let first = t.harness_started;
        std::thread::sleep(Duration::from_millis(2));
        t.harness_started();
        assert_eq!(t.harness_started, first, "the first mark wins");
        t.first_text();
        let text = t.first_text;
        assert!(text.is_some());
        std::thread::sleep(Duration::from_millis(2));
        t.first_text();
        assert_eq!(t.first_text, text);
    }

    #[test]
    fn run_event_is_a_lifecycle_run_event() {
        let (t, _) = timer(Some(1), Some(2), Some(3), Some(4));
        let RunnerTurnEvent::RunEvent {
            event_type,
            payload,
        } = t.run_event(&spec())
        else {
            panic!("expected a run event");
        };
        assert_eq!(event_type, "lifecycle");
        assert_eq!(payload["state"], TURN_TIMING_STATE);
    }
}
