//! Shared worker shutdown and usage accounting helpers.
use std::time::Duration;
use chrono::Utc;
use futures_util::future::BoxFuture;
use vesper_harness::agentdef::{HARNESS_CLAUDE_CODE,HARNESS_CODEX};
use vesper_harness::core::Usage;
use super::runner_lifecycle::{Runner,RunCtx};
use super::prepare::ContextFile;
use crate::runs::is_chat_purpose;
use crate::store::{artifacts as qa, models::RunTurn};

#[cfg(test)]
#[path = "turn_test_driver.rs"]
mod test_driver;

/// Stops a turn's background worker. Some stops
/// wait for their worker, so stopping is async.
pub struct StopFn(Option<Box<dyn FnOnce() -> BoxFuture<'static, ()> + Send>>);

impl StopFn {
    pub fn new(f: impl FnOnce() -> BoxFuture<'static, ()> + Send + 'static) -> StopFn {
        StopFn(Some(Box::new(f)))
    }

    /// A worker that never started.
    pub fn noop() -> StopFn {
        StopFn(None)
    }

    pub async fn stop(self) {
        if let Some(f) = self.0 {
            f().await;
        }
    }
}

/// Finds the session's running usage totals in the latest of `turns` before `seq` that recorded
/// them.
pub fn session_baseline(
    turns: &[RunTurn],
    seq: i32,
    harness_name: &str,
    session: &str,
) -> Option<Usage> {
    for t in turns.iter().rev() {
        if t.seq >= seq || t.usage.is_null() {
            continue;
        }
        let Ok(mut usage) = serde_json::from_value::<Usage>(t.usage.clone()) else {
            continue;
        };
        let modern = t.usage.get("cache_reported_input_tokens").is_some();
        if !modern && usage.session_input_tokens > 0 {
            usage.session_cache_known = true; // legacy Codex stored explicit cached counters
        }
        if usage.session_id == session {
            return Some(usage);
        }
        // Older Codex turns stored cumulative usage without a session marker.
        if harness_name == HARNESS_CODEX
            && usage.session_id.is_empty()
            && usage.cost_source != "harness"
            && usage.input_tokens > 0
        {
            return Some(Usage {
                session_id: session.to_string(),
                session_input_tokens: usage.input_tokens,
                session_output_tokens: usage.output_tokens,
                session_cached_tokens: usage.cached_tokens,
                session_cache_known: true,
                ..Usage::default()
            });
        }
        // Older Claude turns stored the session's total_cost_usd as the
        // turn's cost.
        if harness_name == HARNESS_CLAUDE_CODE
            && usage.session_id.is_empty()
            && usage.cost_source == "harness"
            && usage.cost_usd > 0.0
        {
            return Some(Usage {
                session_id: session.to_string(),
                session_cost_usd: usage.cost_usd,
                ..Usage::default()
            });
        }
    }
    None
}

/// Converts dollars to micro-dollars, truncating.
pub(crate) fn usd_micros(usd: f64) -> i64 {
    (usd * 1e6) as i64
}

pub(crate) fn millis(d: Duration) -> i64 {
    i64::try_from(d.as_millis()).unwrap_or(i64::MAX)
}

impl Runner {
    /// Records each delivered context file that came from a page as one read by the run's agent. A
    /// chat's delivered context sits just before the turn, so it isn't cited as something the
    /// assistant looked up (see `runs.ChatCitations`). A page that can't be read or
    /// recorded is skipped.
    pub(super) async fn record_context_reads(
        &self,
        c: &RunCtx,
        turn: &RunTurn,
        files: &[ContextFile],
    ) {
        let at = if is_chat_purpose(&c.run.purpose) {
            turn.started_at - chrono::Duration::milliseconds(1)
        } else {
            Utc::now()
        };
        let viewer = crate::pageview::from().user_id;
        for f in files.iter().filter(|f| !f.artifact_id.is_nil()) {
            let artifact =
                qa::get_artifact(&self.pool, f.artifact_id, c.run.workspace_id, viewer).await;
            let Ok(Some(artifact)) = artifact else {
                continue;
            };
            let Some(version) = artifact.current_version_id else {
                continue;
            };
            if let Err(err) = qa::insert_artifact_read(
                &self.pool,
                version,
                None,
                c.agent.id,
                Some(c.run.id),
                Some(at),
            )
            .await
            {
                tracing::debug!(run = %c.run.id, artifact = %artifact.id, %err, "record context read");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{json,Value};

    use super::*;

    fn turn(seq: i32, usage: Value) -> RunTurn {
        RunTurn {
            id: uuid::Uuid::nil(),
            run_id: uuid::Uuid::nil(),
            seq,
            trigger: String::new(),
            input_message: String::new(),
            started_at: Utc::now(),
            ended_at: None,
            exit_code: None,
            status: String::new(),
            process_started_at: None,
            log_key: None,
            usage,
            effort: None,
            effort_level: None,
            effort_reasons: Vec::new(),
            execution_token: None,
            execution_expires_at: None,
            spoken: false,
        }
    }

    #[test]
    fn session_baseline_takes_the_latest_matching_turn() {
        let turns = vec![
            turn(
                1,
                json!({"session_id": "s", "session_input_tokens": 10, "cache_reported_input_tokens": 0}),
            ),
            turn(
                2,
                json!({"session_id": "s", "session_input_tokens": 20, "cache_reported_input_tokens": 0}),
            ),
            turn(3, json!({"session_id": "s", "session_input_tokens": 30})),
        ];
        let got = session_baseline(&turns, 3, HARNESS_CODEX, "s").unwrap();
        assert_eq!(got.session_input_tokens, 20);
        assert!(!got.session_cache_known);
        // A legacy row without cache_reported_input_tokens knew its cache.
        let got = session_baseline(&turns, 4, HARNESS_CODEX, "s").unwrap();
        assert!(got.session_cache_known);
        assert!(session_baseline(&turns, 1, HARNESS_CODEX, "s").is_none());
    }

    #[test]
    fn session_baseline_reads_legacy_rows() {
        let codex = vec![turn(
            1,
            json!({"input_tokens": 5, "output_tokens": 2, "cached_tokens": 1}),
        )];
        let got = session_baseline(&codex, 2, HARNESS_CODEX, "new").unwrap();
        assert_eq!(
            (
                got.session_id.as_str(),
                got.session_input_tokens,
                got.session_output_tokens
            ),
            ("new", 5, 2)
        );
        assert!(got.session_cache_known);
        assert!(session_baseline(&codex, 2, HARNESS_CLAUDE_CODE, "new").is_none());
        let claude = vec![turn(1, json!({"cost_usd": 0.5, "cost_source": "harness"}))];
        let got = session_baseline(&claude, 2, HARNESS_CLAUDE_CODE, "new").unwrap();
        assert_eq!(got.session_cost_usd, 0.5);
        assert!(session_baseline(&[turn(1, Value::Null)], 2, HARNESS_CODEX, "").is_none());
    }
}
