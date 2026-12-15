//! Subagent jobs inside `vesper app`'s run VM, run the way the legacy
//! runner's `run_subagent_job` ran them: each under its own job identity
//! (job id and a policy-only token, never the parent's MCP token), with the
//! isolated spec the server resolved for it, in its own process, and helpers
//! in an ephemeral git worktree merged back into the workspace when done.

use std::collections::HashMap;

use tokio::sync::mpsc::UnboundedSender;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_harness::agentdef::Resolved;
use vesper_node::SubagentJobPayload;
use vesper_proto::runner_node::{
    PreparedTurnSpec, RunnerTurnEvent, TurnJobKind, TurnJobRequest, TurnJobResult,
};
use vesper_runner::engine::execution::Ctx;
use vesper_runner::engine::subagent_worktree::{SubagentSynthResult, SubagentWorktree};
use vesper_runner::runs::subagents::subagent_runs_isolated;

use super::MicroVmNodeTurnExecutor;

/// Only the main turn stages the generated instruction section. Running its
/// wrapper in a helper would truncate the checkout's AGENTS.md before failing
/// to read the missing section. Shared helpers must leave the parent's file alone.
pub(super) fn launch_argv(is_subagent: bool, invocation: Vec<String>) -> Vec<String> {
    if is_subagent {
        return invocation;
    }
    let mut argv = vesper_runner::engine::prepare::turn_wrapper();
    argv.extend(invocation);
    argv
}

/// What sets a subagent job's turn apart from a main turn.
pub(super) struct MicroVmSubagent {
    pub job_id: String,
    /// The job's isolated harness spec (no MCP, no nested subagents,
    /// read-only for explorers).
    pub resolved: Option<Resolved>,
    /// Sent by the tool hook with the job id.
    pub policy_token: Option<String>,
    /// Where it runs, relative to the workspace root ("" = the root).
    pub exec_dir: String,
}

/// The VM process name of a job's harness. Unique per job: processes that
/// share a name share a cgroup, and the first to finish kills the rest.
pub(super) fn process_name(job_id: &str) -> String {
    format!("vesper-subagent-{job_id}")
}

/// The job's result object: its reply and usage, plus how its worktree
/// merged when it ran isolated.
fn result_json(
    final_text: &str,
    usage: &vesper_proto::runner_node::RunnerTurnUsage,
    tool_calls: i64,
    synth: Option<&SubagentSynthResult>,
) -> serde_json::Value {
    let mut v = serde_json::json!({
        "result_text": final_text,
        "input_tokens": usage.input_tokens,
        "output_tokens": usage.output_tokens,
        "cached_tokens": usage.cache_read_tokens,
        "cost_usd": usage.cost_usd,
        "tool_calls": tool_calls,
    });
    if let Some(s) = synth
        && let Some(map) = v.as_object_mut()
    {
        map.insert("merge_status".into(), serde_json::json!(s.merge_status));
        map.insert("files_changed".into(), serde_json::json!(s.files_changed));
        map.insert("lines_added".into(), serde_json::json!(s.lines_added));
        map.insert("lines_removed".into(), serde_json::json!(s.lines_removed));
        map.insert("conflict_files".into(), serde_json::json!(s.conflict_files));
        if !s.diff_patch.is_empty() {
            map.insert("diff_patch".into(), serde_json::json!(s.diff_patch));
        }
    }
    v
}

impl MicroVmNodeTurnExecutor {
    pub(super) async fn execute_subagent_job(
        &self,
        req: TurnJobRequest,
        cancel: CancellationToken,
        event_tx: UnboundedSender<RunnerTurnEvent>,
    ) -> TurnJobResult {
        let done = |ok: bool, result: serde_json::Value, error: Option<String>| TurnJobResult {
            job_id: req.job_id.clone(),
            run_id: req.run_id.clone(),
            kind: TurnJobKind::Subagent,
            ok,
            result,
            error,
        };
        let mut payload: SubagentJobPayload = match serde_json::from_value(req.payload.clone()) {
            Ok(p) => p,
            Err(err) => {
                return done(
                    false,
                    serde_json::Value::Null,
                    Some(format!("invalid subagent job payload: {err}")),
                );
            }
        };
        let Ok(job_uuid) = Uuid::parse_str(req.job_id.trim()) else {
            return done(
                false,
                serde_json::Value::Null,
                Some("subagent job id is not a UUID".into()),
            );
        };

        // Helpers write in their own worktree, so parallel helpers never
        // edit the same checkout; explorers read the workspace itself.
        let wt_env: HashMap<String, String> = HashMap::new();
        let mut worktree: Option<SubagentWorktree> = None;
        if subagent_runs_isolated(&payload.agent_type, payload.isolated) {
            let Some(runner) = &self.runner else {
                return done(
                    false,
                    serde_json::Value::Null,
                    Some("isolated helpers need the run's runner".into()),
                );
            };
            match runner
                .prepare_subagent_worktree(
                    &Ctx::new(cancel.clone()),
                    &req.run_id,
                    "",
                    job_uuid,
                    &wt_env,
                )
                .await
            {
                Ok(wt) => worktree = wt,
                Err(err) => return done(false, serde_json::Value::Null, Some(err.to_string())),
            }
        }

        let (_steer_tx, steer_rx) = tokio::sync::mpsc::unbounded_channel();
        let (raw_event_tx, mut raw_event_rx) =
            tokio::sync::mpsc::unbounded_channel::<RunnerTurnEvent>();
        let forwarder = tokio::spawn(async move {
            let mut tool_calls: i64 = 0;
            while let Some(ev) = raw_event_rx.recv().await {
                match ev {
                    RunnerTurnEvent::ToolCall { .. } => {
                        tool_calls += 1;
                        let _ = event_tx.send(ev);
                    }
                    RunnerTurnEvent::ToolResult { .. } => {
                        let _ = event_tx.send(ev);
                    }
                    _ => {}
                }
            }
            tool_calls
        });

        let sub = MicroVmSubagent {
            job_id: req.job_id.clone(),
            resolved: payload.resolved_spec.take(),
            policy_token: payload.hook_token().map(str::to_string),
            exec_dir: worktree
                .as_ref()
                .map(|w| w.rel_dir.clone())
                .unwrap_or_default(),
        };
        let backend = if payload.backend.trim().is_empty() {
            "claude-code".to_string()
        } else {
            payload.backend
        };
        let sub_ctx = vesper_node::TurnExecutionContext {
            lease_id: format!("subagent-{}", req.job_id),
            spec: PreparedTurnSpec {
                turn_id: req.job_id.clone(),
                run_id: req.run_id.clone(),
                seq: 0,
                backend,
                model: payload.model,
                effort: payload.effort,
                prompt: payload.prompt,
                system_append: payload.system_append,
                mcp_url: Some(self.guest_mcp_url.clone()),
                mcp_token: None,
                scopes: payload.scopes,
                env: payload.env,
                credentials: payload.credentials,
                timeout_secs: payload.timeout_secs,
                ..PreparedTurnSpec::default()
            },
            cancel,
            steer_rx,
            event_tx: raw_event_tx,
        };
        let exec_res = self.run_turn(sub_ctx, Some(sub)).await;
        let tool_calls = forwarder.await.unwrap_or(0);

        let settlement = match exec_res {
            Ok(s) => s,
            Err(err) => {
                if let (Some(runner), Some(wt)) = (&self.runner, &worktree) {
                    runner
                        .cleanup_subagent_worktree(&req.run_id, "", job_uuid, wt, &wt_env)
                        .await;
                }
                return done(false, serde_json::Value::Null, Some(err.to_string()));
            }
        };

        // A finished helper's net diff goes back into the workspace; a
        // failed one's is dropped. The worktree is removed either way.
        let mut synth = None;
        let mut error = settlement.error.clone();
        if let (Some(runner), Some(wt)) = (&self.runner, &worktree) {
            if error.is_none() {
                // Not the job's token: a merge in progress finishes even if
                // the parent turn ends meanwhile (it has its own timeout).
                match runner
                    .synthesize_subagent_worktree(
                        &Ctx::new(CancellationToken::new()),
                        &req.run_id,
                        "",
                        &wt.sub_path,
                        &wt.base_sha,
                        job_uuid,
                        &wt_env,
                    )
                    .await
                {
                    Ok(s) => synth = Some(s),
                    Err(err) => error = Some(err.to_string()),
                }
            }
            runner
                .cleanup_subagent_worktree(&req.run_id, "", job_uuid, wt, &wt_env)
                .await;
        }

        let result = result_json(
            &settlement.final_text,
            &settlement.usage,
            tool_calls,
            synth.as_ref(),
        );
        done(error.is_none(), result, error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vesper_proto::runner_node::RunnerTurnUsage;

    #[test]
    fn golden_spine_microvm_helper_runs_without_parent_rule_files() {
        let dir = tempfile::tempdir().unwrap();
        let rules = dir.path().join("AGENTS.md");
        std::fs::write(&rules, "repo instructions").unwrap();
        let invocation = vec!["cat".to_owned(), "AGENTS.md".to_owned()];
        let argv = launch_argv(true, invocation.clone());
        let out = std::process::Command::new(&argv[0])
            .args(&argv[1..])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(out.status.success(), "{:?}", out.stderr);
        assert_eq!(out.stdout, b"repo instructions");
        assert_eq!(std::fs::read(&rules).unwrap(), out.stdout);
        assert!(
            launch_argv(false, invocation)
                .starts_with(&vesper_runner::engine::prepare::turn_wrapper())
        );
    }

    #[test]
    fn every_job_gets_its_own_process() {
        let a = process_name("6f1c0a9e-0000-4000-8000-000000000001");
        let b = process_name("6f1c0a9e-0000-4000-8000-000000000002");
        assert_ne!(a, b);
        assert!(a.starts_with("vesper-subagent-"));
        assert!(!a.starts_with("turn-"));
    }

    #[test]
    fn result_carries_usage_and_merge_stats() {
        let usage = RunnerTurnUsage {
            input_tokens: 10,
            output_tokens: 5,
            cache_read_tokens: 2,
            cache_write_tokens: 0,
            cost_usd: 0.25,
            context_tokens: 0,
        };
        let plain = result_json("done", &usage, 3, None);
        assert_eq!(plain["result_text"], "done");
        assert_eq!(plain["input_tokens"], 10);
        assert_eq!(plain["cached_tokens"], 2);
        assert_eq!(plain["tool_calls"], 3);
        assert!(plain.get("merge_status").is_none());

        let synth = SubagentSynthResult {
            merge_status: "conflict".into(),
            files_changed: 2,
            lines_added: 7,
            lines_removed: 1,
            conflict_files: vec!["a.rs".into()],
            diff_patch: "diff --git a/a.rs b/a.rs".into(),
        };
        let merged = result_json("done", &usage, 3, Some(&synth));
        assert_eq!(merged["merge_status"], "conflict");
        assert_eq!(merged["files_changed"], 2);
        assert_eq!(merged["lines_added"], 7);
        assert_eq!(merged["lines_removed"], 1);
        assert_eq!(merged["conflict_files"][0], "a.rs");
        assert_eq!(merged["diff_patch"], "diff --git a/a.rs b/a.rs");
    }
}
