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
use vesper_runner_base::store::chat as qc;
use vesper_runner_base::store::code_review as qcr;
use vesper_runner_base::store::goal_wakes::{
    GOAL_STATUS_WAITING_WAKE, STANDING_VERDICT_BLOCKED, STANDING_VERDICT_DONE,
    STANDING_VERDICT_NEEDS_YOU, STANDING_VERDICT_NOTIFY, STANDING_VERDICT_QUIET,
};
use vesper_runner_base::store::goals::{
    self as qg, GOAL_STATUS_COUNTDOWN_NEXT, GOAL_STATUS_DONE, GOAL_STATUS_PAUSED_NEEDS_YOU,
    GOAL_STATUS_PAUSED_USER, GOAL_STATUS_RUNNING_WORKER, GOAL_STATUS_VERIFYING,
    GOAL_VERDICT_PENDING, IterationWorkerDoneParams, VerdictAppliedParams, WorkerTurnSettledParams,
};
use vesper_runner_base::store::models::{ChatSession, Run, RunTurn};
use vesper_runner_base::store::models::{GoalIteration, GoalRun};
use vesper_runner_base::store::runs as qs;
use vesper_runner_runs::runs::goal_wakes::{is_standing, standing_pause_options};
use vesper_runner_runs::runs::goals::{
    GoalCriterion, GoalIntegrityFlag, GoalVerdictSubmission, TRIGGER_GOAL_VERIFIER,
    TRIGGER_GOAL_WORKER, build_verifier_prompt, check_budget_exceeded, countdown_deadline,
    default_pause_options, merge_verdict_into_criteria, normalize_brief_hash,
    normalize_standing_verdict, scan_integrity_flags,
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

    // A parked standing goal isn't running anything, so it doesn't own the
    // chat's other turns (or their PR-gate remediation).
    if goal.status == GOAL_STATUS_WAITING_WAKE {
        return Ok(GoalSettlementOutcome::default());
    }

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

    // A standing wake always reaches its verifier, which closes the wake and
    // applies the period budget; an overspend is bounded by one wake.
    if !is_standing(&goal)
        && let Some((reason, summary)) =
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

    if is_standing(&goal) {
        return settle_standing_verdict(
            conn,
            &goal,
            &iter,
            add_tokens,
            add_spend,
            elapsed_sec,
            &flags,
        )
        .await;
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

/// Closes one wake of a standing goal. `done` finishes it, `needs_you` and
/// `blocked` ask the person, and `quiet` or `notify` park it in
/// `waiting_wake` (held for the period when its budget is spent). The
/// notify itself is the iteration's verdict and summary, which the Wisp
/// fly-out reads.
async fn settle_standing_verdict(
    conn: &mut PgConnection,
    goal: &GoalRun,
    iter: &GoalIteration,
    add_tokens: i64,
    add_spend: f64,
    elapsed_sec: i32,
    flags: &[GoalIntegrityFlag],
) -> Result<GoalSettlementOutcome, AppError> {
    let submission: GoalVerdictSubmission =
        serde_json::from_value(iter.verdict_json.clone()).unwrap_or_default();
    let existing: Vec<GoalCriterion> =
        serde_json::from_value(goal.criteria_json.clone()).unwrap_or_default();
    let (criteria, _, _, _) = merge_verdict_into_criteria(&existing, &submission);
    let criteria_json = serde_json::to_value(&criteria).map_err(AppError::internal)?;
    // submit_goal_verdict refuses a standing verdict without one, so a
    // missing verdict is a bug; telling the person beats hiding it.
    let verdict = normalize_standing_verdict(&iter.verdict)
        .or_else(|| normalize_standing_verdict(&submission.verdict))
        .unwrap_or(STANDING_VERDICT_NOTIFY);
    let summary = if submission.summary.trim().is_empty() {
        "The verifier didn't say what it found.".to_owned()
    } else {
        submission.summary.trim().to_owned()
    };
    let unapproved_blocker = flags.iter().any(|f| !f.approved);

    let empty = json!([]);
    let (status, reason, pause_summary, options) = match verdict {
        STANDING_VERDICT_DONE if !unapproved_blocker => (
            GOAL_STATUS_DONE,
            String::new(),
            String::new(),
            empty.clone(),
        ),
        STANDING_VERDICT_NEEDS_YOU | STANDING_VERDICT_BLOCKED => {
            let opts = if submission.pause_options.is_empty() {
                standing_pause_options()
            } else {
                submission.pause_options.clone()
            };
            (
                GOAL_STATUS_PAUSED_NEEDS_YOU,
                format!("standing_{verdict}"),
                summary.clone(),
                serde_json::to_value(&opts).map_err(AppError::internal)?,
            )
        }
        _ if unapproved_blocker => {
            let opts = default_pause_options("protected_path", flags);
            (
                GOAL_STATUS_PAUSED_NEEDS_YOU,
                "protected_path".to_owned(),
                "This wake touched a protected path; approve it or edit the errand.".to_owned(),
                serde_json::to_value(&opts).map_err(AppError::internal)?,
            )
        }
        _ if goal.lifetime == "bounded" => (
            GOAL_STATUS_DONE,
            String::new(),
            String::new(),
            empty.clone(),
        ),
        _ => match check_budget_exceeded(goal, add_tokens, add_spend, elapsed_sec) {
            Some((reason, msg)) => (
                GOAL_STATUS_WAITING_WAKE,
                reason.to_owned(),
                msg,
                empty.clone(),
            ),
            None => (
                GOAL_STATUS_WAITING_WAKE,
                String::new(),
                String::new(),
                empty.clone(),
            ),
        },
    };
    qg::record_verdict_applied(
        &mut *conn,
        &VerdictAppliedParams {
            id: goal.id,
            next_status: status,
            criteria_json: &criteria_json,
            consecutive_no_progress: 0,
            last_brief_hash: "",
            add_verifier_tokens: add_tokens,
            add_verifier_spend_usd: add_spend,
            elapsed_wall_sec: elapsed_sec,
            pause_reason: &reason,
            pause_summary: &pause_summary,
            pause_options_json: &options,
            countdown_until: None,
            add_quiet_wakes: i32::from(verdict == STANDING_VERDICT_QUIET),
        },
    )
    .await
    .map_err(db)?;

    // Project non-quiet settlements into the owning Persona's continuous Stream.
    // Quiet wakes and non-blocking baseline wakes remain out of the Stream so
    // background checks never turn the conversation into noise.
    let is_baseline_nonblocking = goal.lifetime == "standing"
        && iter.wake_source == "release"
        && !matches!(
            verdict,
            STANDING_VERDICT_NEEDS_YOU | STANDING_VERDICT_BLOCKED
        )
        && !unapproved_blocker;
    if let Some(stream_chat_id) = goal.parent_stream_chat_id
        && verdict != STANDING_VERDICT_QUIET
        && !is_baseline_nonblocking
    {
        let label = match verdict {
            STANDING_VERDICT_NEEDS_YOU => "Needs your decision",
            STANDING_VERDICT_BLOCKED => "Blocked",
            STANDING_VERDICT_DONE => "Task completed",
            _ if unapproved_blocker => "Protected path requires approval",
            _ => "Background update",
        };
        let body = format!("**{} — {}**\n\n{}", label, goal.title, summary);
        let refs = json!([{
            "kind": "persona_task",
            "goal_run_id": goal.id,
            "task_chat_id": goal.chat_id,
            "verdict": verdict,
            "status": status,
            "title": goal.title,
        }]);
        let _ = qc::append_chat_message(
            &mut *conn,
            &qc::AppendChatMessageParams {
                session_id: stream_chat_id,
                role: "assistant".to_owned(),
                body_md: body,
                harness: None,
                model: None,
                run_id: None,
                run_turn_id: None,
                context_refs: refs,
                citations: json!([]),
                usage: None,
                persona_id: goal.worker_persona_id,
            },
        )
        .await;
    }

    Ok(GoalSettlementOutcome {
        queued_followup: false,
        suppress_pr_remediation: status != GOAL_STATUS_WAITING_WAKE,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use vesper_db::testdb;
    use vesper_harness::core::Usage;
    use vesper_runner_base::store::goals::{
        CreateGoalRunParams, GOAL_STATUS_RUNNING_WORKER, GoalRunShape, create_goal_iteration,
        create_goal_run, get_goal_run, start_goal_iteration_on_run,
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
        seed_goal(pool, GoalRunShape::default()).await
    }

    async fn seed_goal(
        pool: &sqlx::PgPool,
        shape: GoalRunShape<'static>,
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
             RETURNING id, workspace_id, title, created_by, agent_id, harness, model, current_run_id, state, archived, revision, created_at, updated_at, last_message_at, persona_id, repo_url, effort, speaker_persona_id, queued_persona_ids, relay_turns, relay_limit, interrupt_message_id, last_read_seq, hidden, connector_ids, space_id, work_branches, commit_email, secret_ids, temporary, pending_repo_url, parent_chat_id, auto_model, anchor_message_id, second_opinion, last_assistant_seq, compact_pending, compact_focus, auto_rollover_tokens, forked_from_chat_id, forked_from_message_id, parent_coordinator_chat_id, coordinator_state, coordinator_brief, coordinator_tier, coordinator_resolution_note, coordinator_digest, token_budget_cap, budget_paused_reason, backend_override, host_node_id, host_approval_mode, host_tool_allows, preparation_expires_at, plan_mode, is_stream, stream_session_rolled_at",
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
                // A standing goal's cap is per period, so keep it small.
                max_spend_usd: if shape.lifetime == "standing" { 1.0 } else { 25.0 },
                max_wall_clock_sec: 21_600,
                stall_threshold: 2,
                auto_continue_sec: 30,
                start_commit_sha: "",
                shape,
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
                ..Default::default()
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
                ..Default::default()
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

    /// Settles one standing wake: worker, verifier, and the verdict.
    async fn settle_wake(
        conn: &mut PgConnection,
        svc: &vesper_runner_runs::runs::Service,
        chat: &ChatSession,
        run: &Run,
        worker_turn: &RunTurn,
        verdict: &str,
        spend: f64,
    ) -> (GoalSettlementOutcome, GoalRun) {
        let out = advance_goal_after_turn(
            conn,
            chat,
            run,
            worker_turn,
            &ok_result(1_000, spend),
            b"[]",
            false,
            "checked",
        )
        .await
        .unwrap();
        assert!(
            out.queued_followup,
            "a standing wake always reaches its verifier"
        );
        let goal_id = worker_turn_goal(conn, chat).await;
        let iter = qg::get_latest_goal_iteration(&mut *conn, goal_id)
            .await
            .unwrap()
            .unwrap();
        let verifier_turn: RunTurn = sqlx::query_as(
            "SELECT id, run_id, seq, trigger, input_message, started_at, ended_at, exit_code, status, process_started_at, log_key, usage, effort, effort_level, effort_reasons, execution_token, execution_expires_at, spoken FROM run_turns WHERE id = $1",
        )
        .bind(iter.verifier_turn_id.unwrap())
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        assert!(
            verifier_turn
                .input_message
                .starts_with("## Goal Mode — Standing Verifier (Wake")
        );
        svc.submit_goal_verdict(
            chat.workspace_id,
            chat.id,
            GoalVerdictSubmission {
                verdict: verdict.into(),
                summary: format!("verdict {verdict}"),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let out = advance_goal_after_turn(
            conn,
            chat,
            run,
            &verifier_turn,
            &ok_result(500, spend),
            b"[]",
            false,
            "judged",
        )
        .await
        .unwrap();
        let goal = qg::get_active_goal_run_for_chat(&mut *conn, chat.id)
            .await
            .unwrap();
        let goal = match goal {
            Some(g) => g,
            None => qg::get_latest_goal_run_for_chat(&mut *conn, chat.id)
                .await
                .unwrap()
                .unwrap(),
        };
        (out, goal)
    }

    async fn worker_turn_goal(conn: &mut PgConnection, chat: &ChatSession) -> uuid::Uuid {
        qg::get_latest_goal_run_for_chat(&mut *conn, chat.id)
            .await
            .unwrap()
            .unwrap()
            .id
    }

    #[tokio::test]
    async fn wisp_release_records_a_quiet_baseline_or_completes_once() {
        for lifetime in ["bounded", "standing"] {
            let db = match testdb::new().await {
                Ok(db) => db,
                Err(e) if e.is_skip() => return,
                Err(e) => panic!("{e}"),
            };
            let svc = vesper_runner_runs::runs::Service::new(db.pool.clone());
            let (chat, run, worker, goal) = seed_goal(
                &db.pool,
                GoalRunShape {
                    lifetime,
                    surface: "wisp",
                    ..Default::default()
                },
            )
            .await;
            let mut conn = db.pool.acquire().await.unwrap();
            sqlx::query("UPDATE goal_iterations SET wake_source='release' WHERE goal_run_id=$1")
                .bind(goal.id)
                .execute(&mut *conn)
                .await
                .unwrap();
            let (_, g) = settle_wake(&mut conn, &svc, &chat, &run, &worker, "notify", 0.1).await;
            let iter = qg::get_latest_goal_iteration(&mut *conn, goal.id)
                .await
                .unwrap()
                .unwrap();
            if lifetime == "standing" {
                assert_eq!(g.status, "waiting_wake");
                assert_eq!(iter.verdict, "quiet");
            } else {
                assert_eq!(g.status, "done");
                assert_eq!(iter.verdict, "notify");
            }
            drop(conn);
            db.close().await;
        }
    }

    #[tokio::test]
    async fn standing_verdicts_park_ask_or_finish() {
        let db = match testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("{e}"),
        };
        let svc = vesper_runner_runs::runs::Service::new(db.pool.clone());
        let standing = GoalRunShape {
            lifetime: "standing",
            surface: "wisp",
            budget_period: "week",
            ..GoalRunShape::default()
        };
        let (chat, run, worker_turn, goal) = seed_goal(&db.pool, standing).await;
        let mut conn = db.pool.acquire().await.unwrap();

        // A bounded verdict (no `verdict`) is refused for a standing goal.
        let next = advance_goal_after_turn(
            &mut conn,
            &chat,
            &run,
            &worker_turn,
            &ok_result(1_000, 0.1),
            b"[]",
            false,
            "x",
        )
        .await
        .unwrap();
        assert!(next.queued_followup);
        assert!(
            svc.submit_goal_verdict(
                chat.workspace_id,
                chat.id,
                GoalVerdictSubmission {
                    done: true,
                    ..Default::default()
                },
            )
            .await
            .is_err()
        );
        let verifier_id = qg::get_latest_goal_iteration(&mut *conn, goal.id)
            .await
            .unwrap()
            .unwrap()
            .verifier_turn_id
            .unwrap();
        let verifier_turn: RunTurn = sqlx::query_as(
            "SELECT id, run_id, seq, trigger, input_message, started_at, ended_at, exit_code, status, process_started_at, log_key, usage, effort, effort_level, effort_reasons, execution_token, execution_expires_at, spoken FROM run_turns WHERE id = $1",
        )
        .bind(verifier_id)
        .fetch_one(&mut *conn)
        .await
        .unwrap();

        // quiet: parked for the next wake, counted as held back, and the
        // chat's other turns are no longer the goal's.
        svc.submit_goal_verdict(
            chat.workspace_id,
            chat.id,
            GoalVerdictSubmission {
                verdict: "quiet".into(),
                summary: "Nothing new".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let out = advance_goal_after_turn(
            &mut conn,
            &chat,
            &run,
            &verifier_turn,
            &ok_result(500, 0.05),
            b"[]",
            false,
            "ok",
        )
        .await
        .unwrap();
        assert!(!out.suppress_pr_remediation);
        let g = get_goal_run(&mut *conn, goal.id, goal.workspace_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(g.status, GOAL_STATUS_WAITING_WAKE);
        assert_eq!(g.quiet_wakes, 1);
        assert!((g.period_spend_usd - 0.15).abs() < 1e-9);
        let it = qg::get_latest_goal_iteration(&mut *conn, goal.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(it.verdict, "quiet");
        let other = qs::start_turn(&mut *conn, run.id, "comment", "hi", None)
            .await
            .unwrap()
            .unwrap();
        let out = advance_goal_after_turn(
            &mut conn,
            &chat,
            &run,
            &other,
            &ok_result(1, 0.0),
            b"[]",
            false,
            "hi",
        )
        .await
        .unwrap();
        assert!(!out.suppress_pr_remediation && !out.queued_followup);

        // needs_you: asks the person with the standing choices.
        let start = |n| start_goal_iteration_on_run(&db.pool, goal.id, n);
        start(2).await.unwrap();
        create_goal_iteration(&db.pool, goal.id, 2, Some(worker_turn.id), "", 0)
            .await
            .unwrap();
        let (_, g) =
            settle_wake(&mut conn, &svc, &chat, &run, &worker_turn, "needs-you", 0.1).await;
        assert_eq!(g.status, GOAL_STATUS_PAUSED_NEEDS_YOU);
        assert_eq!(g.pause_reason, "standing_needs_you");
        assert_eq!(g.pause_summary, "verdict needs-you");
        assert_eq!(g.pause_options_json[0]["action"], "dismiss");

        // notify over the week's budget: parked, but held until it resets.
        start(3).await.unwrap();
        create_goal_iteration(&db.pool, goal.id, 3, Some(worker_turn.id), "", 0)
            .await
            .unwrap();
        let (_, g) = settle_wake(&mut conn, &svc, &chat, &run, &worker_turn, "notify", 2.0).await;
        assert_eq!(g.status, GOAL_STATUS_WAITING_WAKE);
        assert_eq!(g.pause_reason, "budget_period");
        assert_eq!(g.quiet_wakes, 1);

        // done: the errand is over.
        start(4).await.unwrap();
        create_goal_iteration(&db.pool, goal.id, 4, Some(worker_turn.id), "", 0)
            .await
            .unwrap();
        let (_, g) = settle_wake(&mut conn, &svc, &chat, &run, &worker_turn, "done", 0.0).await;
        assert_eq!(g.status, GOAL_STATUS_DONE);
    }
}
