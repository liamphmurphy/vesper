//! Turn-spine settlement hook for Goal mode (`goal_worker` and `goal_verifier`).
//!
//! Runs inside `settle_chat_turn` after a Goal turn finishes:
//! - After `goal_worker`: records usage, files changed, checkpoint SHA, and
//!   deterministic integrity flags; checks budget/rate-limit/blocker; and queues
//!   the independent `goal_verifier` turn on the same checkout.
//! - After `goal_verifier`: consumes the verdict submitted via
//!   `submit_goal_verdict` (retrying once if omitted), updates criteria and
//!   stall counters, and transitions to `done`, `paused_needs_you`,
//!   `paused_user` (manual approval), or `countdown_next` (30s default).

use chrono::Utc;
use serde::Deserialize;
use serde_json::json;
use sqlx::PgConnection;
use vesper_core::error::AppError;
use vesper_harness::core::TurnResult;
use vesper_runner_base::store::code_review as qcr;
use vesper_runner_base::store::goals::{
    self as qg, GOAL_STATUS_COUNTDOWN_NEXT, GOAL_STATUS_DONE, GOAL_STATUS_PAUSED_NEEDS_YOU,
    GOAL_STATUS_PAUSED_USER, GOAL_STATUS_RUNNING_WORKER, GOAL_STATUS_VERIFYING,
    GOAL_VERDICT_PENDING, IterationWorkerDoneParams, VerdictAppliedParams, WorkerTurnSettledParams,
};
use vesper_runner_base::store::models::{ChatSession, Run, RunTurn};
use vesper_runner_base::store::runs as qs;
use vesper_runner_runs::runs::goals::{
    GoalCriterion, GoalIntegrityFlag, GoalVerdictSubmission, TRIGGER_GOAL_VERIFIER,
    TRIGGER_GOAL_WORKER, build_verifier_prompt, check_budget_exceeded, countdown_deadline,
    default_pause_options, merge_verdict_into_criteria, normalize_brief_hash, scan_integrity_flags,
};

use super::execution::one;

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

/// Outcome returned to `settle_chat_turn` so it knows whether a follow-up turn
/// was queued on the spine and whether standalone PR-gate remediation should be
/// suppressed while a Goal run owns the loop.
#[derive(Debug, Default, Clone, Copy)]
pub struct GoalSettlementOutcome {
    /// True when Goal mode queued the next turn (`goal_verifier` or retry).
    pub queued_followup: bool,
    /// True when an active Goal run owns this chat (suppresses parallel PR-gate remediation).
    pub suppress_pr_remediation: bool,
}

#[derive(Deserialize)]
struct CodeChangeEntry {
    path: Option<String>,
    file: Option<String>,
}

fn extract_changed_paths(raw_changes: &[u8]) -> Vec<String> {
    if raw_changes.len() <= 2 {
        return Vec::new();
    }
    let Ok(entries) = serde_json::from_slice::<Vec<CodeChangeEntry>>(raw_changes) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries {
        let p = entry
            .path
            .filter(|s| !s.is_empty())
            .or(entry.file)
            .unwrap_or_default();
        if !p.is_empty() && !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

fn total_tokens(res: &TurnResult) -> i64 {
    res.usage.input_tokens + res.usage.output_tokens + res.usage.cached_tokens
}

fn elapsed_since_start(started_at: Option<chrono::DateTime<Utc>>) -> i32 {
    started_at
        .map(|s| {
            let secs = (Utc::now() - s).num_seconds().max(0);
            i32::try_from(secs).unwrap_or(i32::MAX)
        })
        .unwrap_or(0)
}

/// Advances an active Goal run after a chat turn finishes on the spine.
#[allow(clippy::too_many_arguments)]
pub async fn advance_goal_after_turn(
    conn: &mut PgConnection,
    chat: &ChatSession,
    run: &Run,
    turn: &RunTurn,
    res: &TurnResult,
    raw_code_changes: &[u8],
    turn_failed: bool,
    reply: &str,
) -> Result<GoalSettlementOutcome, AppError> {
    let Some(goal) = qg::get_active_goal_run_for_chat(&mut *conn, chat.id)
        .await
        .map_err(db)?
    else {
        return Ok(GoalSettlementOutcome::default());
    };

    if turn.trigger == TRIGGER_GOAL_WORKER {
        return handle_worker_turn_settled(
            conn,
            chat,
            run,
            turn,
            res,
            raw_code_changes,
            turn_failed,
            reply,
            goal,
        )
        .await;
    }

    if turn.trigger == TRIGGER_GOAL_VERIFIER {
        return handle_verifier_turn_settled(conn, run, res, turn_failed, reply, goal).await;
    }

    // Any other turn inside a chat with an active Goal run still suppresses
    // standalone PR-gate remediation so two loops never collide.
    Ok(GoalSettlementOutcome {
        queued_followup: false,
        suppress_pr_remediation: true,
    })
}

#[allow(clippy::too_many_arguments)]
async fn handle_worker_turn_settled(
    conn: &mut PgConnection,
    chat: &ChatSession,
    run: &Run,
    turn: &RunTurn,
    res: &TurnResult,
    raw_code_changes: &[u8],
    turn_failed: bool,
    reply: &str,
    goal: vesper_runner_base::store::models::GoalRun,
) -> Result<GoalSettlementOutcome, AppError> {
    let add_tokens = total_tokens(res);
    let add_spend = res.usage.cost_usd.max(0.0);
    let elapsed_sec = elapsed_since_start(goal.started_at);
    let turn_dur_sec =
        i32::try_from((Utc::now() - turn.started_at).num_seconds().max(0)).unwrap_or(i32::MAX);

    let changed_paths = extract_changed_paths(raw_code_changes);
    let flags = scan_integrity_flags(
        &changed_paths,
        "",
        &goal.protected_paths,
        &goal.approved_protected_exceptions,
    );
    let flags_json = serde_json::to_value(&flags).map_err(AppError::internal)?;

    let checkpoint_sha = qcr::chat_code_reviews(&mut *conn, chat.id)
        .await
        .map_err(db)?
        .into_iter()
        .find_map(|r| r.head_sha)
        .unwrap_or_default();

    let iter = qg::get_latest_goal_iteration(&mut *conn, goal.id)
        .await
        .map_err(db)?;
    let updated_iter = if let Some(it) = iter {
        Some(
            qg::update_goal_iteration_worker_done(
                &mut *conn,
                &IterationWorkerDoneParams {
                    id: it.id,
                    checkpoint_sha: &checkpoint_sha,
                    checkpoint_id: None,
                    files_changed_count: i32::try_from(changed_paths.len()).unwrap_or(0),
                    integrity_flags_json: &flags_json,
                    worker_tokens: add_tokens,
                    worker_cost_usd: add_spend,
                    duration_sec: turn_dur_sec,
                },
            )
            .await
            .map_err(db)?,
        )
    } else {
        None
    };

    // If the worker called `declare_blocked` or the user paused mid-turn,
    // record usage without overriding the paused state.
    if matches!(
        goal.status.as_str(),
        GOAL_STATUS_PAUSED_NEEDS_YOU | GOAL_STATUS_PAUSED_USER
    ) {
        qg::record_worker_turn_settled(
            &mut *conn,
            &WorkerTurnSettledParams {
                id: goal.id,
                next_status: &goal.status,
                add_worker_tokens: add_tokens,
                add_worker_spend_usd: add_spend,
                elapsed_wall_sec: elapsed_sec,
                pause_reason: &goal.pause_reason,
                pause_summary: &goal.pause_summary,
                pause_options_json: &goal.pause_options_json,
            },
        )
        .await
        .map_err(db)?;
        return Ok(GoalSettlementOutcome {
            queued_followup: false,
            suppress_pr_remediation: true,
        });
    }

    if res.usage_limited {
        let opts = default_pause_options("rate_limited", &flags);
        let opts_json = serde_json::to_value(&opts).map_err(AppError::internal)?;
        qg::record_worker_turn_settled(
            &mut *conn,
            &WorkerTurnSettledParams {
                id: goal.id,
                next_status: GOAL_STATUS_PAUSED_NEEDS_YOU,
                add_worker_tokens: add_tokens,
                add_worker_spend_usd: add_spend,
                elapsed_wall_sec: elapsed_sec,
                pause_reason: "rate_limited",
                pause_summary: "Worker hit a provider rate limit. Resume once quota clears.",
                pause_options_json: &opts_json,
            },
        )
        .await
        .map_err(db)?;
        return Ok(GoalSettlementOutcome {
            queued_followup: false,
            suppress_pr_remediation: true,
        });
    }

    if turn_failed {
        let opts = default_pause_options("worker_error", &flags);
        let opts_json = serde_json::to_value(&opts).map_err(AppError::internal)?;
        let summary = if res.error.trim().is_empty() {
            "Worker turn failed before completing the iteration.".to_owned()
        } else {
            format!("Worker turn failed: {}", res.error.trim())
        };
        qg::record_worker_turn_settled(
            &mut *conn,
            &WorkerTurnSettledParams {
                id: goal.id,
                next_status: GOAL_STATUS_PAUSED_NEEDS_YOU,
                add_worker_tokens: add_tokens,
                add_worker_spend_usd: add_spend,
                elapsed_wall_sec: elapsed_sec,
                pause_reason: "worker_error",
                pause_summary: &summary,
                pause_options_json: &opts_json,
            },
        )
        .await
        .map_err(db)?;
        return Ok(GoalSettlementOutcome {
            queued_followup: false,
            suppress_pr_remediation: true,
        });
    }

    if let Some((reason, summary)) =
        check_budget_exceeded(&goal, add_tokens, add_spend, elapsed_sec)
        && reason != "budget_iterations"
    {
        // Token/spend/wall-clock caps stop immediately; iteration cap still allows
        // the final verifier pass to grade iteration N before deciding Done vs Paused.
        let opts = default_pause_options(reason, &flags);
        let opts_json = serde_json::to_value(&opts).map_err(AppError::internal)?;
        qg::record_worker_turn_settled(
            &mut *conn,
            &WorkerTurnSettledParams {
                id: goal.id,
                next_status: GOAL_STATUS_PAUSED_NEEDS_YOU,
                add_worker_tokens: add_tokens,
                add_worker_spend_usd: add_spend,
                elapsed_wall_sec: elapsed_sec,
                pause_reason: reason,
                pause_summary: &summary,
                pause_options_json: &opts_json,
            },
        )
        .await
        .map_err(db)?;
        return Ok(GoalSettlementOutcome {
            queued_followup: false,
            suppress_pr_remediation: true,
        });
    }

    let goal = qg::record_worker_turn_settled(
        &mut *conn,
        &WorkerTurnSettledParams {
            id: goal.id,
            next_status: GOAL_STATUS_VERIFYING,
            add_worker_tokens: add_tokens,
            add_worker_spend_usd: add_spend,
            elapsed_wall_sec: elapsed_sec,
            pause_reason: "",
            pause_summary: "",
            pause_options_json: &json!([]),
        },
    )
    .await
    .map_err(db)?;

    let Some(iter) = updated_iter else {
        return Ok(GoalSettlementOutcome {
            queued_followup: false,
            suppress_pr_remediation: true,
        });
    };

    let verifier_prompt = build_verifier_prompt(&goal, &iter, reply);
    let next_turn = one(qs::start_turn(
        &mut *conn,
        run.id,
        TRIGGER_GOAL_VERIFIER,
        &verifier_prompt,
        None,
    )
    .await)?;
    qg::set_goal_iteration_verifier_turn(&mut *conn, iter.id, next_turn.id)
        .await
        .map_err(db)?;

    Ok(GoalSettlementOutcome {
        queued_followup: true,
        suppress_pr_remediation: true,
    })
}

async fn handle_verifier_turn_settled(
    conn: &mut PgConnection,
    run: &Run,
    res: &TurnResult,
    turn_failed: bool,
    reply: &str,
    goal: vesper_runner_base::store::models::GoalRun,
) -> Result<GoalSettlementOutcome, AppError> {
    let add_tokens = total_tokens(res);
    let add_spend = res.usage.cost_usd.max(0.0);
    let elapsed_sec = elapsed_since_start(goal.started_at);

    if goal.status != GOAL_STATUS_VERIFYING && goal.status != GOAL_STATUS_RUNNING_WORKER {
        return Ok(GoalSettlementOutcome {
            queued_followup: false,
            suppress_pr_remediation: true,
        });
    }

    let Some(iter) = qg::get_latest_goal_iteration(&mut *conn, goal.id)
        .await
        .map_err(db)?
    else {
        return Ok(GoalSettlementOutcome {
            queued_followup: false,
            suppress_pr_remediation: true,
        });
    };
    let flags: Vec<GoalIntegrityFlag> =
        serde_json::from_value(iter.integrity_flags_json.clone()).unwrap_or_default();

    if res.usage_limited || turn_failed {
        let reason = if res.usage_limited {
            "rate_limited"
        } else {
            "verifier_error"
        };
        let summary = if res.usage_limited {
            "Verifier hit a provider rate limit before submitting its verdict.".to_owned()
        } else if res.error.trim().is_empty() {
            "Verifier turn failed before submitting its verdict.".to_owned()
        } else {
            format!("Verifier turn failed: {}", res.error.trim())
        };
        let opts = default_pause_options(reason, &flags);
        let opts_json = serde_json::to_value(&opts).map_err(AppError::internal)?;
        qg::record_verdict_applied(
            &mut *conn,
            &VerdictAppliedParams {
                id: goal.id,
                next_status: GOAL_STATUS_PAUSED_NEEDS_YOU,
                criteria_json: &goal.criteria_json,
                consecutive_no_progress: goal.consecutive_no_progress,
                last_brief_hash: &goal.last_brief_hash,
                add_verifier_tokens: add_tokens,
                add_verifier_spend_usd: add_spend,
                elapsed_wall_sec: elapsed_sec,
                pause_reason: reason,
                pause_summary: &summary,
                pause_options_json: &opts_json,
                countdown_until: None,
                add_quiet_wakes: 0,
            },
        )
        .await
        .map_err(db)?;
        return Ok(GoalSettlementOutcome {
            queued_followup: false,
            suppress_pr_remediation: true,
        });
    }

    // If the verifier finished without calling `submit_goal_verdict`, retry once
    // with an explicit schema reminder, then pause into Needs You.
    if iter.verdict_status == GOAL_VERDICT_PENDING {
        if goal.verifier_retry_count == 0 {
            qg::increment_verifier_retry(&mut *conn, goal.id, add_tokens, add_spend)
                .await
                .map_err(db)?;
            let reminder = format!(
                "You ended your verifier turn without calling `submit_goal_verdict`.\n\
                 Call `submit_goal_verdict` now with `criteria_results`, `integrity_assessment`, \
                 `done` (bool), and `next_brief` for iteration {} of Goal **{}**.",
                iter.iteration_num, goal.title
            );
            let retry_turn =
                one(
                    qs::start_turn(&mut *conn, run.id, TRIGGER_GOAL_VERIFIER, &reminder, None)
                        .await,
                )?;
            qg::set_goal_iteration_verifier_turn(&mut *conn, iter.id, retry_turn.id)
                .await
                .map_err(db)?;
            return Ok(GoalSettlementOutcome {
                queued_followup: true,
                suppress_pr_remediation: true,
            });
        }
        let clipped: String = reply.trim().chars().take(400).collect();
        let summary = format!(
            "Verifier finished twice without calling `submit_goal_verdict`. Last verifier output:\n{clipped}"
        );
        let opts = default_pause_options("verifier_no_verdict", &flags);
        let opts_json = serde_json::to_value(&opts).map_err(AppError::internal)?;
        qg::record_verdict_applied(
            &mut *conn,
            &VerdictAppliedParams {
                id: goal.id,
                next_status: GOAL_STATUS_PAUSED_NEEDS_YOU,
                criteria_json: &goal.criteria_json,
                consecutive_no_progress: goal.consecutive_no_progress,
                last_brief_hash: &goal.last_brief_hash,
                add_verifier_tokens: add_tokens,
                add_verifier_spend_usd: add_spend,
                elapsed_wall_sec: elapsed_sec,
                pause_reason: "verifier_no_verdict",
                pause_summary: &summary,
                pause_options_json: &opts_json,
                countdown_until: None,
                add_quiet_wakes: 0,
            },
        )
        .await
        .map_err(db)?;
        return Ok(GoalSettlementOutcome {
            queued_followup: false,
            suppress_pr_remediation: true,
        });
    }

    let existing_criteria: Vec<GoalCriterion> =
        serde_json::from_value(goal.criteria_json.clone()).unwrap_or_default();
    let submission: GoalVerdictSubmission =
        serde_json::from_value(iter.verdict_json.clone()).unwrap_or_default();
    let (updated_criteria, met_count, total_count, newly_met) =
        merge_verdict_into_criteria(&existing_criteria, &submission);
    let criteria_json = serde_json::to_value(&updated_criteria).map_err(AppError::internal)?;

    let has_unapproved_blocker = flags.iter().any(|f| !f.approved);
    let all_met =
        submission.done && total_count > 0 && met_count == total_count && !has_unapproved_blocker;

    if all_met {
        qg::record_verdict_applied(
            &mut *conn,
            &VerdictAppliedParams {
                id: goal.id,
                next_status: GOAL_STATUS_DONE,
                criteria_json: &criteria_json,
                consecutive_no_progress: 0,
                last_brief_hash: "",
                add_verifier_tokens: add_tokens,
                add_verifier_spend_usd: add_spend,
                elapsed_wall_sec: elapsed_sec,
                pause_reason: "",
                pause_summary: "",
                pause_options_json: &json!([]),
                countdown_until: None,
                add_quiet_wakes: 0,
            },
        )
        .await
        .map_err(db)?;
        return Ok(GoalSettlementOutcome {
            queued_followup: false,
            suppress_pr_remediation: true,
        });
    }

    let next_no_progress = if newly_met > 0 {
        0
    } else {
        goal.consecutive_no_progress + 1
    };
    let brief_hash = if iter.brief_hash.is_empty() {
        normalize_brief_hash(&submission.next_brief)
    } else {
        iter.brief_hash.clone()
    };
    let duplicate_brief = !brief_hash.is_empty() && brief_hash == goal.last_brief_hash;

    // Decide next state: budget cap -> stall -> manual approval -> 30s countdown.
    if let Some((reason, summary)) =
        check_budget_exceeded(&goal, add_tokens, add_spend, elapsed_sec)
    {
        let opts = if submission.pause_options.is_empty() {
            default_pause_options(reason, &flags)
        } else {
            submission.pause_options.clone()
        };
        let opts_json = serde_json::to_value(&opts).map_err(AppError::internal)?;
        qg::record_verdict_applied(
            &mut *conn,
            &VerdictAppliedParams {
                id: goal.id,
                next_status: GOAL_STATUS_PAUSED_NEEDS_YOU,
                criteria_json: &criteria_json,
                consecutive_no_progress: next_no_progress,
                last_brief_hash: &brief_hash,
                add_verifier_tokens: add_tokens,
                add_verifier_spend_usd: add_spend,
                elapsed_wall_sec: elapsed_sec,
                pause_reason: reason,
                pause_summary: &summary,
                pause_options_json: &opts_json,
                countdown_until: None,
                add_quiet_wakes: 0,
            },
        )
        .await
        .map_err(db)?;
        return Ok(GoalSettlementOutcome {
            queued_followup: false,
            suppress_pr_remediation: true,
        });
    }

    if next_no_progress >= goal.stall_threshold || duplicate_brief {
        let (reason, summary) = if duplicate_brief {
            (
                "stalled_duplicate_brief",
                "Goal run paused: the verifier issued the same next brief twice in a row."
                    .to_owned(),
            )
        } else {
            (
                "stalled_no_progress",
                format!(
                    "Goal run paused: no new criteria met for {next_no_progress} consecutive iterations ({met_count}/{total_count} met)."
                ),
            )
        };
        let opts = if submission.pause_options.is_empty() {
            default_pause_options(reason, &flags)
        } else {
            submission.pause_options.clone()
        };
        let opts_json = serde_json::to_value(&opts).map_err(AppError::internal)?;
        qg::record_verdict_applied(
            &mut *conn,
            &VerdictAppliedParams {
                id: goal.id,
                next_status: GOAL_STATUS_PAUSED_NEEDS_YOU,
                criteria_json: &criteria_json,
                consecutive_no_progress: next_no_progress,
                last_brief_hash: &brief_hash,
                add_verifier_tokens: add_tokens,
                add_verifier_spend_usd: add_spend,
                elapsed_wall_sec: elapsed_sec,
                pause_reason: reason,
                pause_summary: &summary,
                pause_options_json: &opts_json,
                countdown_until: None,
                add_quiet_wakes: 0,
            },
        )
        .await
        .map_err(db)?;
        return Ok(GoalSettlementOutcome {
            queued_followup: false,
            suppress_pr_remediation: true,
        });
    }

    if goal.auto_continue_sec == 0 {
        qg::record_verdict_applied(
            &mut *conn,
            &VerdictAppliedParams {
                id: goal.id,
                next_status: GOAL_STATUS_PAUSED_USER,
                criteria_json: &criteria_json,
                consecutive_no_progress: next_no_progress,
                last_brief_hash: &brief_hash,
                add_verifier_tokens: add_tokens,
                add_verifier_spend_usd: add_spend,
                elapsed_wall_sec: elapsed_sec,
                pause_reason: "manual_approval",
                pause_summary: "Waiting for your approval to start the next iteration.",
                pause_options_json: &json!([]),
                countdown_until: None,
                add_quiet_wakes: 0,
            },
        )
        .await
        .map_err(db)?;
        return Ok(GoalSettlementOutcome {
            queued_followup: false,
            suppress_pr_remediation: true,
        });
    }

    let deadline = countdown_deadline(goal.auto_continue_sec);
    qg::record_verdict_applied(
        &mut *conn,
        &VerdictAppliedParams {
            id: goal.id,
            next_status: GOAL_STATUS_COUNTDOWN_NEXT,
            criteria_json: &criteria_json,
            consecutive_no_progress: next_no_progress,
            last_brief_hash: &brief_hash,
            add_verifier_tokens: add_tokens,
            add_verifier_spend_usd: add_spend,
            elapsed_wall_sec: elapsed_sec,
            pause_reason: "",
            pause_summary: "",
            pause_options_json: &json!([]),
            countdown_until: deadline,
            add_quiet_wakes: 0,
        },
    )
    .await
    .map_err(db)?;

    Ok(GoalSettlementOutcome {
        queued_followup: false,
        suppress_pr_remediation: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use vesper_db::testdb;
    use vesper_harness::core::Usage;
    use vesper_runner_base::store::goals::{
        CreateGoalRunParams, GOAL_STATUS_RUNNING_WORKER, create_goal_iteration, create_goal_run,
        get_goal_run, start_goal_iteration_on_run,
    };
    use vesper_runner_runs::runs::goals::{CriterionVerdict, GoalVerdictSubmission};

    async fn seed_run_and_chat(
        pool: &sqlx::PgPool,
    ) -> (
        ChatSession,
        Run,
        RunTurn,
        vesper_runner_base::store::models::GoalRun,
    ) {
        let ws_id: uuid::Uuid = sqlx::query_scalar(
            "INSERT INTO workspaces (name, slug) VALUES ('Goal Engine', 'goal-eng-' || substr(md5(random()::text), 1, 8)) RETURNING id",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        let user_id: uuid::Uuid = sqlx::query_scalar(
            "INSERT INTO users (workspace_id, name, email, initials, role_title, password_hash)
             VALUES ($1, 'Liam', 'liam@test.local', 'LM', 'Eng', 'x') RETURNING id",
        )
        .bind(ws_id)
        .fetch_one(pool)
        .await
        .unwrap();
        let agent_id: uuid::Uuid = sqlx::query_scalar(
            "INSERT INTO agents (workspace_id, name, handle, color_index, role, specialty, model)
             VALUES ($1, 'Judy', 'judy-' || substr(md5(random()::text), 1, 8), 0, 'coder', 'eng', 'opus') RETURNING id",
        )
        .bind(ws_id)
        .fetch_one(pool)
        .await
        .unwrap();
        let chat: ChatSession = sqlx::query_as(
            "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model)
             VALUES ($1, 'Goal Engine Chat', $2, $3, 'claude-code', 'opus')
             RETURNING id, workspace_id, title, created_by, agent_id, harness, model, current_run_id, state, archived, revision, created_at, updated_at, last_message_at, persona_id, repo_url, effort, speaker_persona_id, queued_persona_ids, relay_turns, relay_limit, interrupt_message_id, last_read_seq, hidden, connector_ids, space_id, work_branches, commit_email, secret_ids, temporary, pending_repo_url, parent_chat_id, auto_model, anchor_message_id, second_opinion, last_assistant_seq, compact_pending, compact_focus, auto_rollover_tokens, forked_from_chat_id, forked_from_message_id, local_only, parent_coordinator_chat_id, coordinator_state, coordinator_brief, coordinator_tier, coordinator_resolution_note, coordinator_digest, token_budget_cap, budget_paused_reason, backend_override, host_node_id, host_approval_mode, host_tool_allows",
        )
        .bind(ws_id)
        .bind(user_id)
        .bind(agent_id)
        .fetch_one(pool)
        .await
        .unwrap();
        let run: Run = sqlx::query_as(
            "INSERT INTO runs (workspace_id, agent_id, mode, state, resolved_spec, harness, model, purpose)
             VALUES ($1, $2, 'managed', 'running', '{}'::jsonb, 'claude-code', 'opus', 'chat')
             RETURNING id, workspace_id, agent_id, mode, state, wait_reason, resolved_spec, definition_version_id, harness, model, harness_session_id, outcome, tool_calls, input_tokens, output_tokens, cost_usd_micros, cost_source, started_at, ended_at, created_at, updated_at, dispatched_by_user_id, runner_id, workspace_volume, idle_turns, purpose, setup_ms, harness_ms, hold_until, hold_started_at, hold_attempts, hold_reset_known, checkpoint_branch, checkpoint_at, checkpoint_error, workspace_host_path, execution_token, execution_expires_at, context_tokens, report, rollover_requested, chat_tool_names, assigned_node_id",
        )
        .bind(ws_id)
        .bind(agent_id)
        .fetch_one(pool)
        .await
        .unwrap();
        let turn = qs::start_turn(pool, run.id, TRIGGER_GOAL_WORKER, "iter 1", None)
            .await
            .unwrap()
            .unwrap();
        let protected = vec!["tests/**".to_owned(), ".vesper/gates.yaml".to_owned()];
        let goal = create_goal_run(
            pool,
            &CreateGoalRunParams {
                workspace_id: ws_id,
                chat_id: chat.id,
                status: GOAL_STATUS_RUNNING_WORKER,
                title: "Port sync",
                original_prompt: "Port sync to Rust",
                worker_persona_id: None,
                verifier_persona_id: None,
                verifier_harness: "codex",
                verifier_model: "astra-6.3",
                verifier_effort: "high",
                criteria_json: &json!([
                    {"id": "c1", "text": "Go path deleted", "source": "your message", "status": "pending", "evidence": ""},
                    {"id": "c2", "text": "PR gates pass", "source": "Space PR gates", "status": "pending", "evidence": ""}
                ]),
                protected_paths: &protected,
                max_iterations: 12,
                max_tokens: 4_000_000,
                max_spend_usd: 25.0,
                max_wall_clock_sec: 21_600,
                stall_threshold: 2,
                auto_continue_sec: 30,
                start_commit_sha: "",
                shape: Default::default(),
            },
        )
        .await
        .unwrap();
        let goal = start_goal_iteration_on_run(pool, goal.id, 1).await.unwrap();
        create_goal_iteration(pool, goal.id, 1, Some(turn.id), "", 2)
            .await
            .unwrap();
        (chat, run, turn, goal)
    }

    fn ok_result(tokens: i64, cost: f64) -> TurnResult {
        TurnResult {
            usage: Usage {
                input_tokens: tokens,
                output_tokens: 0,
                cached_tokens: 0,
                cost_usd: cost,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn worker_to_verifier_to_countdown_and_done_transitions() {
        let db = match testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("{e}"),
        };
        let (chat, run, worker_turn, goal) = seed_run_and_chat(&db.pool).await;
        let mut conn = db.pool.acquire().await.unwrap();

        // 1. Worker settles -> queues verifier turn and transitions goal to `verifying`.
        let out = advance_goal_after_turn(
            &mut conn,
            &chat,
            &run,
            &worker_turn,
            &ok_result(100_000, 1.25),
            br#"[{"path":"rust/src/sync.rs"}]"#,
            false,
            "Ported sync core.",
        )
        .await
        .unwrap();
        assert!(out.queued_followup);
        assert!(out.suppress_pr_remediation);
        let g = get_goal_run(&mut *conn, goal.id, goal.workspace_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(g.status, GOAL_STATUS_VERIFYING);
        assert_eq!(g.tokens_used_worker, 100_000);

        let iter1 = qg::get_latest_goal_iteration(&mut *conn, goal.id)
            .await
            .unwrap()
            .unwrap();
        let verifier_turn_id = iter1.verifier_turn_id.expect("verifier turn queued");
        let verifier_turn: RunTurn = sqlx::query_as(
            "SELECT id, run_id, seq, trigger, input_message, started_at, ended_at, exit_code, status, process_started_at, log_key, usage, effort, effort_level, effort_reasons, execution_token, execution_expires_at, spoken, leased_node_id, node_lease_id FROM run_turns WHERE id = $1",
        )
        .bind(verifier_turn_id)
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        assert_eq!(verifier_turn.trigger, TRIGGER_GOAL_VERIFIER);

        // 2. If verifier omits verdict on first attempt -> retries once.
        let retry_out = advance_goal_after_turn(
            &mut conn,
            &chat,
            &run,
            &verifier_turn,
            &ok_result(20_000, 0.2),
            b"[]",
            false,
            "Forgot to call tool",
        )
        .await
        .unwrap();
        assert!(retry_out.queued_followup);

        // 3. Verifier submits partial verdict (1 of 2 met) -> enters 30s `countdown_next`.
        let svc = vesper_runner_runs::runs::Service::new(db.pool.clone());
        svc.submit_goal_verdict(
            goal.workspace_id,
            chat.id,
            GoalVerdictSubmission {
                criteria_results: vec![
                    CriterionVerdict {
                        id: "c1".into(),
                        status: "met".into(),
                        evidence: "deleted".into(),
                    },
                    CriterionVerdict {
                        id: "c2".into(),
                        status: "unmet".into(),
                        evidence: "clippy failing".into(),
                    },
                ],
                integrity_assessment: "clean".into(),
                done: false,
                next_brief: "Fix clippy warning".into(),
                pause_options: vec![],
            },
        )
        .await
        .unwrap();

        let partial_out = advance_goal_after_turn(
            &mut conn,
            &chat,
            &run,
            &verifier_turn,
            &ok_result(30_000, 0.3),
            b"[]",
            false,
            "1 of 2 met",
        )
        .await
        .unwrap();
        assert!(!partial_out.queued_followup);
        let g = get_goal_run(&mut *conn, goal.id, goal.workspace_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(g.status, GOAL_STATUS_COUNTDOWN_NEXT);
        assert!(g.countdown_until.is_some());

        // 4. Simulate iteration 2 completing with all criteria met -> `done`.
        let _ = start_goal_iteration_on_run(&mut *conn, goal.id, 2)
            .await
            .unwrap();
        let _ = create_goal_iteration(
            &mut *conn,
            goal.id,
            2,
            Some(worker_turn.id),
            "Fix clippy",
            2,
        )
        .await
        .unwrap();
        let _ = advance_goal_after_turn(
            &mut conn,
            &chat,
            &run,
            &worker_turn,
            &ok_result(50_000, 0.5),
            b"[]",
            false,
            "Fixed clippy",
        )
        .await
        .unwrap();
        svc.submit_goal_verdict(
            goal.workspace_id,
            chat.id,
            GoalVerdictSubmission {
                criteria_results: vec![
                    CriterionVerdict {
                        id: "c1".into(),
                        status: "met".into(),
                        evidence: "deleted".into(),
                    },
                    CriterionVerdict {
                        id: "c2".into(),
                        status: "met".into(),
                        evidence: "all gates green".into(),
                    },
                ],
                integrity_assessment: "clean".into(),
                done: true,
                next_brief: String::new(),
                pause_options: vec![],
            },
        )
        .await
        .unwrap();
        let done_out = advance_goal_after_turn(
            &mut conn,
            &chat,
            &run,
            &verifier_turn,
            &ok_result(25_000, 0.25),
            b"[]",
            false,
            "All green",
        )
        .await
        .unwrap();
        assert!(!done_out.queued_followup);
        let g = get_goal_run(&mut *conn, goal.id, goal.workspace_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(g.status, GOAL_STATUS_DONE);
        assert!(g.completed_at.is_some());
    }
}
