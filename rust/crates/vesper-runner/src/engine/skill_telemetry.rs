//! Which Vesper SKILL.md playbooks a turn actually opened, for `skill_usage_telemetry`.
//!
//! Recording goes through [`SkillUsageRecorder`], the narrow seam the
//! unported `skillproposals` package (`Service.RecordUsage`) will implement;
//! without one, observed reads aren't recorded.

use std::collections::HashSet;
use std::sync::Mutex;

use futures_util::future::BoxFuture;
use serde_json::{Map, Value};
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::skills::skill_name_from_path;

use super::execution::Ctx;
use super::process::CONTROL_TIMEOUT;
use super::runner_lifecycle::{RunCtx, Runner};
use crate::runs::chat_personas::chat_speaker_id;
use crate::runs::is_chat_purpose;
use crate::store::chat as qc;

/// Records skill reads against a scope: `scope_type` is workspace, space, persona or project.
pub trait SkillUsageRecorder: Send + Sync {
    fn record_usage<'a>(
        &'a self,
        workspace_id: Uuid,
        scope_type: &'a str,
        scope_id: &'a str,
        names: &'a [String],
    ) -> BoxFuture<'a, Result<(), AppError>>;
}

/// Observes a turn's tool calls and remembers the skills they read.
#[derive(Default)]
pub struct SkillReadTracker {
    names: Mutex<HashSet<String>>,
}

impl SkillReadTracker {
    pub fn observe(&self, ev_type: &str, payload: &Map<String, Value>) {
        if (ev_type != "tool_call" && ev_type != "tool_use") || payload.is_empty() {
            return;
        }
        let mut found = Vec::new();
        for v in payload.values() {
            collect_skill_paths(v, &mut found);
        }
        if found.is_empty() {
            return;
        }
        self.names
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend(found);
    }

    /// The skills read so far, in no particular order.
    pub fn snapshot(&self) -> Vec<String> {
        self.names
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect()
    }
}

fn collect_skill_paths(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::String(x) => {
            let name = skill_name_from_path(x);
            if !name.is_empty() {
                out.push(name);
                return;
            }
            if x.contains("SKILL.md") || x.contains("skill.md") {
                for tok in x.split_whitespace() {
                    let name = skill_name_from_path(tok);
                    if !name.is_empty() {
                        out.push(name);
                    }
                }
            }
        }
        Value::Object(m) => m.values().for_each(|v| collect_skill_paths(v, out)),
        Value::Array(a) => a.iter().for_each(|v| collect_skill_paths(v, out)),
        _ => {}
    }
}

impl Runner {
    /// Persists observed skill reads against the run's active scopes (a
    /// chat's workspace, space and persona, or a ticket run's project) so
    /// Skill Curator has real invocation counts.
    pub async fn flush_skill_usage(&self, _ctx: &Ctx, c: &RunCtx) {
        let (Some(svc), Some(tracker)) = (&self.skill_usage, &c.skill_reads) else {
            return;
        };
        let names = tracker.snapshot();
        if names.is_empty() {
            return;
        }
        // Its own deadline, even when the turn's context has ended.
        let flushed = tokio::time::timeout(CONTROL_TIMEOUT, async {
            let ws = c.run.workspace_id;
            if is_chat_purpose(&c.run.purpose) {
                record_chat_skill_reads(&self.pool, svc.as_ref(), c.run.id, ws, &names).await;
                return;
            }
            if !c.agent.handle.is_empty()
                && let Err(err) = svc
                    .record_usage(ws, "project", &c.agent.handle, &names)
                    .await
            {
                tracing::warn!(run = %c.run.id, %err, "record project skill usage");
            }
        })
        .await;
        if flushed.is_err() {
            tracing::warn!(run = %c.run.id, err = "context deadline exceeded", "record skill usage");
        }
    }
}

/// Records a chat turn's skill reads against the chat's workspace, its
/// space and its speaking persona (what Skill Curator counts). Failures are
/// logged; the caller bounds how long this may take.
pub async fn record_chat_skill_reads(
    pool: &sqlx::PgPool,
    recorder: &dyn SkillUsageRecorder,
    run_id: Uuid,
    workspace_id: Uuid,
    names: &[String],
) {
    let Ok(Some(chat)) = qc::chat_session_for_run(pool, Some(run_id)).await else {
        return;
    };
    if let Err(err) = recorder
        .record_usage(workspace_id, "workspace", "", names)
        .await
    {
        tracing::warn!(run = %run_id, %err, "record workspace skill usage");
    }
    if let Some(space) = chat.space_id.filter(|s| !s.is_nil())
        && let Err(err) = recorder
            .record_usage(workspace_id, "space", &space.to_string(), names)
            .await
    {
        tracing::warn!(run = %run_id, %err, "record space skill usage");
    }
    if let Some(speaker) = chat_speaker_id(&chat).filter(|s| !s.is_nil())
        && let Err(err) = recorder
            .record_usage(workspace_id, "persona", &speaker.to_string(), names)
            .await
    {
        tracing::warn!(run = %run_id, %err, "record persona skill usage");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tracker_collects_skill_reads_from_tool_calls_only() {
        let t = SkillReadTracker::default();
        let p = json!({"input": {"file_path": ".claude/skills/deploy/SKILL.md"}});
        t.observe("tool_result", p.as_object().unwrap());
        assert!(t.snapshot().is_empty());
        t.observe("tool_call", p.as_object().unwrap());
        let p = json!({"input": {"command": "cat .agents/skills/review/SKILL.md | head"}});
        t.observe("tool_use", p.as_object().unwrap());
        let mut got = t.snapshot();
        got.sort();
        assert_eq!(got, vec!["deploy", "review"]);
    }
}
