//! Port of `server/internal/runs/pr_feedback.go`: turning a pull request's
//! failing CI checks and unresolved review threads into a focused follow-up
//! prompt for the chat that opened it.

use chrono::{DateTime, Utc};
use serde::Deserialize;
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::gocompat::null_default;

use super::Service;
use super::chat::{ChatMessageInput, chat_caps, lock_chat, one};
use crate::personas::repos::MAX_WORK_BRANCHES;
use crate::repositories::directory;
use crate::store::attention::read_inbox_item;
use crate::store::chat::{add_chat_work_branches, get_chat_session};
use crate::store::code_review::{add_chat_work_branch, get_push_request};
use crate::store::models::{ChatMessage, ChatSession, PrFeedback, PushRequest};
use crate::store::pr_feedback::get_pr_feedback;
use crate::store::repositories::{
    activate_chat_repository, attach_chat_repository, clear_pending_chat_repository,
};

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

/// Mirrors `prsync.FailedCheck` for decoding stored JSONB feedback.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct PrCheckFailure {
    #[serde(default, deserialize_with = "null_default")]
    pub name: String,
    #[serde(default, deserialize_with = "null_default")]
    pub conclusion: String,
    #[serde(default, deserialize_with = "null_default")]
    pub details_url: String,
    #[serde(default, deserialize_with = "null_default")]
    pub title: String,
    #[serde(default, deserialize_with = "null_default")]
    pub summary: String,
}

/// Mirrors `prsync.ReviewComment`.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct PrReviewComment {
    #[serde(default, deserialize_with = "null_default")]
    pub author: String,
    #[serde(default, deserialize_with = "null_default")]
    pub body: String,
    #[serde(default, deserialize_with = "null_default")]
    pub url: String,
    #[serde(default, deserialize_with = "null_default")]
    pub created_at: DateTime<Utc>,
}

/// Mirrors `prsync.ReviewThread`.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct PrReviewThread {
    #[serde(default, deserialize_with = "null_default")]
    pub id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub path: String,
    #[serde(default, deserialize_with = "null_default")]
    pub line: i64,
    #[serde(default, deserialize_with = "null_default")]
    pub url: String,
    #[serde(default, deserialize_with = "null_default")]
    pub diff_hunk: String,
    #[serde(default, deserialize_with = "null_default")]
    pub outdated: bool,
    #[serde(default, deserialize_with = "null_default")]
    pub updated_at: DateTime<Utc>,
    #[serde(default, deserialize_with = "null_default")]
    pub comments: Vec<PrReviewComment>,
}

/// The decoded CI check failures and unresolved review threads for a PR.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PrFeedbackData {
    pub ci_state: String,
    pub failed_checks_count: i64,
    pub failed_checks: Vec<PrCheckFailure>,
    pub unresolved_threads: i64,
    pub review_threads: Vec<PrReviewThread>,
}

/// Parses the JSONB payloads of a `pr_feedback` row. A payload that doesn't
/// decode leaves its list empty (Go ignores the error and keeps whatever it
/// decoded before it).
pub fn decode_pr_feedback(row: &PrFeedback) -> PrFeedbackData {
    PrFeedbackData {
        ci_state: row.ci_state.clone(),
        failed_checks_count: i64::from(row.failed_checks_count),
        failed_checks: serde_json::from_value(row.failed_checks.clone()).unwrap_or_default(),
        unresolved_threads: i64::from(row.unresolved_threads),
        review_threads: serde_json::from_value(row.review_threads.clone()).unwrap_or_default(),
    }
}

/// Builds a focused follow-up prompt instructing a coding persona or ticket
/// agent to fix failing CI checks and/or address unresolved inline review
/// comments on the existing branch.
pub fn format_pr_feedback_prompt(
    mode: &str,
    pr_url: &str,
    branch: &str,
    fb: &PrFeedbackData,
    is_chat: bool,
) -> Result<String, AppError> {
    validate_pr_feedback_mode(mode)?;
    let include_ci = (mode == "ci" || mode == "all") && !fb.failed_checks.is_empty();
    let include_review = (mode == "review" || mode == "all") && !fb.review_threads.is_empty();
    if mode == "ci" && !include_ci {
        return Err(AppError::conflict(
            "no failing CI checks are recorded for this pull request",
        ));
    }
    if mode == "review" && !include_review {
        return Err(AppError::conflict(
            "no unresolved review comments are recorded for this pull request",
        ));
    }
    if mode == "all" && !include_ci && !include_review {
        return Err(AppError::conflict(
            "no failing CI checks or unresolved review comments are recorded for this pull request",
        ));
    }

    let mut b = String::new();
    if include_ci && include_review {
        b.push_str(
            "Fix the failing CI checks and address the unresolved review comments on pull request ",
        );
    } else if include_ci {
        b.push_str("Fix the failing CI checks on pull request ");
    } else {
        b.push_str("Address the unresolved review comments on pull request ");
    }
    b.push_str(pr_url);
    if !branch.is_empty() {
        b.push_str(" (existing branch `");
        b.push_str(branch);
        b.push_str("`)");
    }
    b.push_str(".\n\n");
    if !branch.is_empty() {
        b.push_str("Check out and build on the existing branch `");
        b.push_str(branch);
        b.push_str(
            "` (`git fetch origin` first if needed so you include the latest remote commits).\n\n",
        );
    }

    if include_ci {
        b.push_str(&format!(
            "## Failing CI Checks ({})\n\n",
            fb.failed_checks.len()
        ));
        for (i, c) in fb.failed_checks.iter().enumerate() {
            b.push_str(&format!("{}. **{}** ({})", i + 1, c.name, c.conclusion));
            if !c.title.is_empty() {
                b.push_str(&format!(" — {}", c.title));
            }
            b.push('\n');
            if !c.details_url.is_empty() {
                b.push_str(&format!("   Details: {}\n", c.details_url));
            }
            if !c.summary.is_empty() {
                b.push_str(&format!("   {}\n", c.summary.replace('\n', "\n   ")));
            }
        }
        b.push('\n');
    }

    if include_review {
        b.push_str(&format!(
            "## Unresolved Review Threads ({})\n\n",
            fb.review_threads.len()
        ));
        for (i, th) in fb.review_threads.iter().enumerate() {
            let mut loc = th.path.clone();
            if th.line > 0 {
                loc = format!("{}:{}", th.path, th.line);
            }
            if loc.is_empty() {
                loc = "Pull request comment".to_owned();
            }
            b.push_str(&format!("### {}. `{loc}`", i + 1));
            if th.outdated {
                b.push_str(" (outdated)");
            }
            b.push('\n');
            if !th.url.is_empty() {
                b.push_str(&format!("Link: {}\n", th.url));
            }
            if !th.diff_hunk.is_empty() {
                b.push_str(&format!("```diff\n{}\n```\n", th.diff_hunk));
            }
            for c in &th.comments {
                b.push_str(&format!("- **@{}**: {}\n", c.author, c.body));
            }
            b.push('\n');
        }
    }

    b.push_str("Run the relevant tests after your changes, commit on `");
    if !branch.is_empty() {
        b.push_str(branch);
    } else {
        b.push_str("the PR branch");
    }
    if is_chat {
        b.push_str(
            "`, and call `request_push` targeting that branch so the pull request updates.\n",
        );
    } else {
        b.push_str("`, and push your updates to the pull request branch before finishing.\n");
    }
    Ok(b)
}

fn validate_pr_feedback_mode(mode: &str) -> Result<(), AppError> {
    match mode {
        "ci" | "review" | "all" => Ok(()),
        _ => Err(AppError::invalid("mode", "must be ci, review, or all")),
    }
}

/// Points a chat at a push request's repository and branch so the next turn
/// builds on it: attaches and activates the repository, records the branch as
/// a work branch and reloads the chat. The caller holds the chat lock and has
/// checked it may code. Shared by the PR feedback and gate remediation flows
/// (Go repeats these steps in `AddressPushRequestPRFeedback` and
/// `RemediatePushRequestGates`).
pub(super) async fn attach_push_request_branch(
    conn: &mut PgConnection,
    mut chat: ChatSession,
    pr: &PushRequest,
    ws: Uuid,
) -> Result<ChatSession, AppError> {
    one(attach_chat_repository(&mut *conn, chat.id, &pr.repo_url, &directory(&pr.repo_url)).await)?;
    if chat.repo_url.as_deref() != Some(pr.repo_url.as_str()) || chat.pending_repo_url.is_some() {
        clear_pending_chat_repository(&mut *conn, chat.id)
            .await
            .map_err(db)?;
        chat = one(activate_chat_repository(&mut *conn, chat.id, &pr.repo_url).await)?;
    }
    add_chat_work_branch(&mut *conn, chat.id, &pr.repo_url, &pr.branch)
        .await
        .map_err(db)?;
    add_chat_work_branches(
        &mut *conn,
        std::slice::from_ref(&pr.branch),
        i32::try_from(MAX_WORK_BRANCHES).unwrap_or(i32::MAX),
        chat.id,
    )
    .await
    .map_err(db)?;
    one(get_chat_session(&mut *conn, chat.id, ws).await)
}

impl Service {
    /// Posts a focused prompt to the originating chat so the persona fixes
    /// CI failures or addresses review comments on the PR's branch.
    pub async fn address_push_request_pr_feedback(
        &self,
        ws: Uuid,
        user_id: Uuid,
        push_req_id: Uuid,
        mode: &str,
    ) -> Result<ChatMessage, AppError> {
        validate_pr_feedback_mode(mode)?;
        let mut tx = self.pool.begin().await.map_err(db)?;
        let pr = get_push_request(&mut *tx, push_req_id, ws, user_id)
            .await
            .map_err(db)?
            .ok_or_else(AppError::not_found)?;
        let pr_url = match pr.pr_url.as_deref() {
            Some(u) if pr.state == "pushed" && !u.is_empty() => u.to_owned(),
            _ => {
                return Err(AppError::conflict(
                    "this push request has no open pull request",
                ));
            }
        };
        if let Some(st) = pr.pr_state.as_deref()
            && st != "open"
            && st != "draft"
        {
            return Err(AppError::conflict(format!("pull request is already {st}")));
        }
        let fb_row = get_pr_feedback(&mut *tx, ws, &pr_url)
            .await
            .map_err(db)?
            .ok_or_else(|| AppError::conflict("no PR feedback has been synced yet"))?;
        let prompt = format_pr_feedback_prompt(
            mode,
            &pr_url,
            &pr.branch,
            &decode_pr_feedback(&fb_row),
            true,
        )?;

        let chat = lock_chat(&mut tx, ws, user_id, pr.chat_id).await?;
        if chat.archived {
            return Err(AppError::conflict("restore the chat before sending"));
        }
        if chat.state == "running" || chat.interrupt_message_id.is_some() {
            return Err(AppError::conflict(
                "wait for the current reply to finish before starting a PR fix",
            ));
        }
        if !chat_caps(&mut tx, &chat).await?.code {
            return Err(AppError::conflict("this persona cannot write code"));
        }
        let chat = attach_push_request_branch(&mut tx, chat, &pr, ws).await?;

        let (_, msg) = self
            .post_chat_message_with_rollover(
                &mut tx,
                &self.chat_catalog(),
                chat,
                &ChatMessageInput {
                    body: prompt,
                    ..ChatMessageInput::default()
                },
                self.handoff_budget(),
                0,
            )
            .await?;
        if mode == "ci" || mode == "all" {
            read_inbox_item(&mut *tx, user_id, &format!("pr_ci_failed:push:{}", pr.id))
                .await
                .map_err(db)?;
        }
        if mode == "review" || mode == "all" {
            read_inbox_item(
                &mut *tx,
                user_id,
                &format!("pr_review_comments:push:{}", pr.id),
            )
            .await
            .map_err(db)?;
        }
        tx.commit().await.map_err(db)?;
        Ok(msg)
    }
}

#[cfg(test)]
#[path = "pr_feedback_tests.rs"]
mod tests;
