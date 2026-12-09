//! Local PR review workbench persistence, ported from
//! `server/internal/githubpr/review_store.go` and `guide_store.go`.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_db::models::{PrPrereviewRun, PrReview, PrReviewComment};

use super::guide::FileView;
use super::review_requests::GitHubPrError;

/// Manages local draft reviews, persona-proposed reviews, inline comments,
/// file viewed marks, and AI pre-review runs in Postgres.
#[derive(Debug, Clone)]
pub struct WorkbenchStore {
    pub pool: PgPool,
}

/// One row in `pr_reviews`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PRReviewRecord {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub persona_id: Option<Uuid>,
    pub repo_owner: String,
    pub repo_name: String,
    pub pr_number: i32,
    pub pr_url: String,
    pub title: String,
    pub head_sha: String,
    pub base_sha: String,
    pub draft_event: String,
    pub draft_body: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submitted_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl From<PrReview> for PRReviewRecord {
    fn from(r: PrReview) -> Self {
        Self {
            id: r.id,
            workspace_id: r.workspace_id,
            user_id: r.user_id,
            session_id: r.session_id,
            persona_id: r.persona_id,
            repo_owner: r.repo_owner,
            repo_name: r.repo_name,
            pr_number: r.pr_number,
            pr_url: r.pr_url,
            title: r.title,
            head_sha: r.head_sha,
            base_sha: r.base_sha,
            draft_event: r.draft_event,
            draft_body: r.draft_body,
            status: r.status,
            submitted_at: r.submitted_at,
            created_at: r.created_at,
            updated_at: r.updated_at,
        }
    }
}

/// One row in `pr_review_comments`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PRReviewCommentRecord {
    pub id: Uuid,
    pub review_id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub path: String,
    pub line: i32,
    pub side: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_line: Option<i32>,
    pub body: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub angle: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub severity: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_comment_id: Option<i64>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl From<PrReviewComment> for PRReviewCommentRecord {
    fn from(c: PrReviewComment) -> Self {
        Self {
            id: c.id,
            review_id: c.review_id,
            workspace_id: c.workspace_id,
            user_id: c.user_id,
            path: c.path,
            line: c.line,
            side: c.side,
            start_line: c.start_line,
            body: c.body,
            source: c.source,
            angle: c.angle,
            severity: c.severity,
            status: c.status,
            github_comment_id: c.github_comment_id,
            created_at: c.created_at,
            updated_at: c.updated_at,
        }
    }
}

/// One row in `pr_prereview_runs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreReviewRunRecord {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_id: Option<Uuid>,
    pub repo_owner: String,
    pub repo_name: String,
    pub pr_number: i32,
    pub head_sha: String,
    pub status: String,
    pub angles: Vec<String>,
    pub summary_md: String,
    pub findings_count: i32,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<DateTime<Utc>>,
}

impl From<PrPrereviewRun> for PreReviewRunRecord {
    fn from(r: PrPrereviewRun) -> Self {
        let angles: Vec<String> = serde_json::from_value(r.angles_json).unwrap_or_default();
        Self {
            id: r.id,
            workspace_id: r.workspace_id,
            user_id: r.user_id,
            review_id: r.review_id,
            repo_owner: r.repo_owner,
            repo_name: r.repo_name,
            pr_number: r.pr_number,
            head_sha: r.head_sha,
            status: r.status,
            angles,
            summary_md: r.summary_md,
            findings_count: r.findings_count,
            created_at: r.created_at,
            finished_at: r.finished_at,
        }
    }
}

/// Aggregates the user's current local workbench state for one PR.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveReviewState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<PRReviewRecord>,
    pub pending_reviews: Vec<PRReviewRecord>,
    pub comments: Vec<PRReviewCommentRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_prereview: Option<PreReviewRunRecord>,
}

#[derive(Debug, Clone, Default)]
pub struct DraftReviewInput {
    pub repo_owner: String,
    pub repo_name: String,
    pub pr_number: i32,
    pub pr_url: String,
    pub title: String,
    pub head_sha: String,
    pub base_sha: String,
    pub draft_event: String,
    pub draft_body: String,
}

#[derive(Debug, Clone, Default)]
pub struct AddCommentInput {
    pub path: String,
    pub line: i32,
    pub side: String,
    pub start_line: Option<i32>,
    pub body: String,
    pub source: String,
    pub angle: String,
    pub severity: String,
    pub status: String,
}

#[derive(Debug, Clone, Default)]
pub struct UpdateCommentInput {
    pub body: Option<String>,
    pub line: Option<i32>,
    pub side: Option<String>,
    pub start_line: Option<i32>,
}

#[derive(Debug, Clone, Default)]
pub struct ProposeReviewInput {
    pub session_id: Option<Uuid>,
    pub persona_id: Option<Uuid>,
    pub repo_owner: String,
    pub repo_name: String,
    pub pr_number: i32,
    pub pr_url: String,
    pub title: String,
    pub head_sha: String,
    pub base_sha: String,
    pub draft_event: String,
    pub draft_body: String,
    pub comments: Vec<AddCommentInput>,
}

fn normalize_review_event(ev: &str) -> Result<&'static str, AppError> {
    let ev = ev.trim().to_uppercase();
    if ev.is_empty() {
        return Ok("COMMENT");
    }
    match ev.as_str() {
        "COMMENT" => Ok("COMMENT"),
        "APPROVE" => Ok("APPROVE"),
        "REQUEST_CHANGES" => Ok("REQUEST_CHANGES"),
        _ => Err(AppError::invalid(
            "event",
            "must be COMMENT, APPROVE, or REQUEST_CHANGES",
        )),
    }
}

fn normalize_side(side: &str) -> &'static str {
    if side.trim().eq_ignore_ascii_case("LEFT") {
        "LEFT"
    } else {
        "RIGHT"
    }
}

fn normalize_source(src: &str) -> &'static str {
    match src.trim().to_lowercase().as_str() {
        "ai_prereview" => "ai_prereview",
        "persona" => "persona",
        _ => "user",
    }
}

fn normalize_angle(angle: &str) -> &'static str {
    match angle.trim().to_lowercase().as_str() {
        "correctness" => "correctness",
        "security" => "security",
        "migrations_perf" => "migrations_perf",
        "tests" => "tests",
        _ => "",
    }
}

fn normalize_severity(sev: &str) -> &'static str {
    match sev.trim().to_lowercase().as_str() {
        "blocker" => "blocker",
        "warning" => "warning",
        "suggestion" => "suggestion",
        "nit" => "nit",
        _ => "",
    }
}

fn normalize_comment_status(st: &str) -> &'static str {
    match st.trim().to_lowercase().as_str() {
        "suggested" => "suggested",
        "promoted" => "promoted",
        "dismissed" => "dismissed",
        "submitted" => "submitted",
        _ => "draft",
    }
}

impl WorkbenchStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn get_active_review(
        &self,
        ws: Uuid,
        user: Uuid,
        owner: &str,
        repo: &str,
        number: i32,
    ) -> Result<ActiveReviewState, GitHubPrError> {
        let mut out = ActiveReviewState::default();
        let reviews: Vec<PrReview> = sqlx::query_as(
            r#"
            SELECT * FROM pr_reviews
            WHERE workspace_id = $1 AND user_id = $2
              AND lower(repo_owner) = lower($3) AND lower(repo_name) = lower($4) AND pr_number = $5
              AND status IN ('draft', 'pending_approval')
            ORDER BY updated_at DESC
            "#,
        )
        .bind(ws)
        .bind(user)
        .bind(owner)
        .bind(repo)
        .bind(number)
        .fetch_all(&self.pool)
        .await?;

        let mut review_ids = Vec::new();
        for r in reviews {
            let rec = PRReviewRecord::from(r);
            match rec.status.as_str() {
                "draft" if out.draft.is_none() => {
                    review_ids.push(rec.id);
                    out.draft = Some(rec);
                }
                "pending_approval" => {
                    review_ids.push(rec.id);
                    out.pending_reviews.push(rec);
                }
                _ => {}
            }
        }

        if !review_ids.is_empty() {
            let comments: Vec<PrReviewComment> = sqlx::query_as(
                r#"
                SELECT * FROM pr_review_comments
                WHERE review_id = ANY($1) AND status <> 'dismissed'
                ORDER BY path ASC, line ASC, created_at ASC
                "#,
            )
            .bind(&review_ids)
            .fetch_all(&self.pool)
            .await?;
            out.comments = comments
                .into_iter()
                .map(PRReviewCommentRecord::from)
                .collect();
        }

        let run: Option<PrPrereviewRun> = sqlx::query_as(
            r#"
            SELECT * FROM pr_prereview_runs
            WHERE workspace_id = $1 AND user_id = $2
              AND lower(repo_owner) = lower($3) AND lower(repo_name) = lower($4) AND pr_number = $5
            ORDER BY created_at DESC
            LIMIT 1
            "#,
        )
        .bind(ws)
        .bind(user)
        .bind(owner)
        .bind(repo)
        .bind(number)
        .fetch_optional(&self.pool)
        .await?;
        out.latest_prereview = run.map(PreReviewRunRecord::from);

        Ok(out)
    }

    pub async fn upsert_draft_review(
        &self,
        ws: Uuid,
        user: Uuid,
        input: DraftReviewInput,
    ) -> Result<PRReviewRecord, GitHubPrError> {
        let owner = input.repo_owner.trim();
        let repo = input.repo_name.trim();
        if owner.is_empty() || repo.is_empty() || input.pr_number <= 0 {
            return Err(GitHubPrError::App(AppError::invalid(
                "pull_request",
                "owner, repo, and pr_number are required",
            )));
        }
        let ev = normalize_review_event(&input.draft_event)?;

        let existing_id: Option<Uuid> = sqlx::query_scalar(
            r#"
            SELECT id FROM pr_reviews
            WHERE workspace_id = $1 AND user_id = $2
              AND lower(repo_owner) = lower($3) AND lower(repo_name) = lower($4) AND pr_number = $5
              AND status = 'draft'
            ORDER BY updated_at DESC
            LIMIT 1
            "#,
        )
        .bind(ws)
        .bind(user)
        .bind(owner)
        .bind(repo)
        .bind(input.pr_number)
        .fetch_optional(&self.pool)
        .await?;

        let row: PrReview = if let Some(id) = existing_id {
            sqlx::query_as(
                r#"
                UPDATE pr_reviews
                SET draft_event = $2,
                    draft_body = $3,
                    head_sha = CASE WHEN $4 <> '' THEN $4 ELSE head_sha END,
                    base_sha = CASE WHEN $5 <> '' THEN $5 ELSE base_sha END,
                    title = CASE WHEN $6 <> '' THEN $6 ELSE title END,
                    pr_url = CASE WHEN $7 <> '' THEN $7 ELSE pr_url END,
                    updated_at = now()
                WHERE id = $1
                RETURNING *
                "#,
            )
            .bind(id)
            .bind(ev)
            .bind(&input.draft_body)
            .bind(&input.head_sha)
            .bind(&input.base_sha)
            .bind(&input.title)
            .bind(&input.pr_url)
            .fetch_one(&self.pool)
            .await?
        } else {
            sqlx::query_as(
                r#"
                INSERT INTO pr_reviews (
                    workspace_id, user_id, repo_owner, repo_name, pr_number,
                    pr_url, title, head_sha, base_sha, draft_event, draft_body, status
                ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, 'draft')
                RETURNING *
                "#,
            )
            .bind(ws)
            .bind(user)
            .bind(owner)
            .bind(repo)
            .bind(input.pr_number)
            .bind(&input.pr_url)
            .bind(&input.title)
            .bind(&input.head_sha)
            .bind(&input.base_sha)
            .bind(ev)
            .bind(&input.draft_body)
            .fetch_one(&self.pool)
            .await?
        };
        Ok(PRReviewRecord::from(row))
    }

    pub async fn add_comment(
        &self,
        ws: Uuid,
        user: Uuid,
        review_id: Uuid,
        input: AddCommentInput,
    ) -> Result<PRReviewCommentRecord, GitHubPrError> {
        let path = input.path.trim();
        let body = input.body.trim();
        if path.is_empty() {
            return Err(GitHubPrError::App(AppError::invalid("path", "required")));
        }
        if input.line < 1 {
            return Err(GitHubPrError::App(AppError::invalid(
                "line",
                "must be >= 1",
            )));
        }
        if body.is_empty() {
            return Err(GitHubPrError::App(AppError::invalid("body", "required")));
        }
        let exists: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM pr_reviews WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
        )
        .bind(review_id)
        .bind(ws)
        .bind(user)
        .fetch_optional(&self.pool)
        .await?;
        if exists.is_none() {
            return Err(GitHubPrError::App(AppError::not_found()));
        }
        let start_line = input.start_line.filter(|&sl| sl >= 1 && sl < input.line);
        let row: PrReviewComment = sqlx::query_as(
            r#"
            INSERT INTO pr_review_comments (
                review_id, workspace_id, user_id, path, line, side, start_line,
                body, source, angle, severity, status
            ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
            RETURNING *
            "#,
        )
        .bind(review_id)
        .bind(ws)
        .bind(user)
        .bind(path)
        .bind(input.line)
        .bind(normalize_side(&input.side))
        .bind(start_line)
        .bind(body)
        .bind(normalize_source(&input.source))
        .bind(normalize_angle(&input.angle))
        .bind(normalize_severity(&input.severity))
        .bind(normalize_comment_status(&input.status))
        .fetch_one(&self.pool)
        .await?;

        let _ = sqlx::query("UPDATE pr_reviews SET updated_at = now() WHERE id = $1")
            .bind(review_id)
            .execute(&self.pool)
            .await;

        Ok(PRReviewCommentRecord::from(row))
    }

    pub async fn update_comment(
        &self,
        ws: Uuid,
        user: Uuid,
        comment_id: Uuid,
        input: UpdateCommentInput,
    ) -> Result<PRReviewCommentRecord, GitHubPrError> {
        let cur: PrReviewComment = sqlx::query_as(
            "SELECT * FROM pr_review_comments WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
        )
        .bind(comment_id)
        .bind(ws)
        .bind(user)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| GitHubPrError::App(AppError::not_found()))?;

        let body = if let Some(b) = input.body {
            let trimmed = b.trim().to_owned();
            if trimmed.is_empty() {
                return Err(GitHubPrError::App(AppError::invalid("body", "required")));
            }
            trimmed
        } else {
            cur.body
        };
        let line = if let Some(l) = input.line {
            if l < 1 {
                return Err(GitHubPrError::App(AppError::invalid(
                    "line",
                    "must be >= 1",
                )));
            }
            l
        } else {
            cur.line
        };
        let side = input
            .side
            .as_deref()
            .map(|s| normalize_side(s).to_owned())
            .unwrap_or(cur.side);
        let start_line = match input.start_line {
            Some(sl) if sl >= 1 && sl < line => Some(sl),
            Some(_) => None,
            None => cur.start_line,
        };

        let updated: PrReviewComment = sqlx::query_as(
            r#"
            UPDATE pr_review_comments
            SET body = $2, line = $3, side = $4, start_line = $5, updated_at = now()
            WHERE id = $1
            RETURNING *
            "#,
        )
        .bind(comment_id)
        .bind(&body)
        .bind(line)
        .bind(&side)
        .bind(start_line)
        .fetch_one(&self.pool)
        .await?;
        Ok(PRReviewCommentRecord::from(updated))
    }

    pub async fn delete_comment(
        &self,
        ws: Uuid,
        user: Uuid,
        comment_id: Uuid,
    ) -> Result<(), GitHubPrError> {
        let res = sqlx::query(
            "DELETE FROM pr_review_comments WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
        )
        .bind(comment_id)
        .bind(ws)
        .bind(user)
        .execute(&self.pool)
        .await?;
        if res.rows_affected() == 0 {
            return Err(GitHubPrError::App(AppError::not_found()));
        }
        Ok(())
    }

    pub async fn promote_suggestion(
        &self,
        ws: Uuid,
        user: Uuid,
        comment_id: Uuid,
        edited_body: &str,
    ) -> Result<PRReviewCommentRecord, GitHubPrError> {
        let row: Option<PrReviewComment> = sqlx::query_as(
            r#"
            UPDATE pr_review_comments
            SET status = 'promoted',
                body = CASE WHEN $4 <> '' THEN $4 ELSE body END,
                updated_at = now()
            WHERE id = $1 AND workspace_id = $2 AND user_id = $3
            RETURNING *
            "#,
        )
        .bind(comment_id)
        .bind(ws)
        .bind(user)
        .bind(edited_body.trim())
        .fetch_optional(&self.pool)
        .await?;
        row.map(PRReviewCommentRecord::from)
            .ok_or_else(|| GitHubPrError::App(AppError::not_found()))
    }

    pub async fn dismiss_suggestion(
        &self,
        ws: Uuid,
        user: Uuid,
        comment_id: Uuid,
    ) -> Result<PRReviewCommentRecord, GitHubPrError> {
        let row: Option<PrReviewComment> = sqlx::query_as(
            r#"
            UPDATE pr_review_comments
            SET status = 'dismissed', updated_at = now()
            WHERE id = $1 AND workspace_id = $2 AND user_id = $3
            RETURNING *
            "#,
        )
        .bind(comment_id)
        .bind(ws)
        .bind(user)
        .fetch_optional(&self.pool)
        .await?;
        row.map(PRReviewCommentRecord::from)
            .ok_or_else(|| GitHubPrError::App(AppError::not_found()))
    }

    pub async fn propose_review(
        &self,
        ws: Uuid,
        user: Uuid,
        input: ProposeReviewInput,
    ) -> Result<(PRReviewRecord, Vec<PRReviewCommentRecord>), GitHubPrError> {
        let owner = input.repo_owner.trim();
        let repo = input.repo_name.trim();
        if owner.is_empty() || repo.is_empty() || input.pr_number <= 0 {
            return Err(GitHubPrError::App(AppError::invalid(
                "pull_request",
                "owner, repo, and pr_number are required",
            )));
        }
        let ev = normalize_review_event(&input.draft_event)?;

        let mut tx = self.pool.begin().await?;
        let rev: PrReview = sqlx::query_as(
            r#"
            INSERT INTO pr_reviews (
                workspace_id, user_id, session_id, persona_id, repo_owner, repo_name, pr_number,
                pr_url, title, head_sha, base_sha, draft_event, draft_body, status
            ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, 'pending_approval')
            RETURNING *
            "#,
        )
        .bind(ws)
        .bind(user)
        .bind(input.session_id)
        .bind(input.persona_id)
        .bind(owner)
        .bind(repo)
        .bind(input.pr_number)
        .bind(&input.pr_url)
        .bind(&input.title)
        .bind(&input.head_sha)
        .bind(&input.base_sha)
        .bind(ev)
        .bind(&input.draft_body)
        .fetch_one(&mut *tx)
        .await?;

        let mut comments = Vec::with_capacity(input.comments.len());
        for c in input.comments {
            let path = c.path.trim();
            let body = c.body.trim();
            if path.is_empty() || c.line < 1 || body.is_empty() {
                continue;
            }
            let start_line = c.start_line.filter(|&sl| sl >= 1 && sl < c.line);
            let rec: PrReviewComment = sqlx::query_as(
                r#"
                INSERT INTO pr_review_comments (
                    review_id, workspace_id, user_id, path, line, side, start_line,
                    body, source, angle, severity, status
                ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'persona', $9, $10, 'draft')
                RETURNING *
                "#,
            )
            .bind(rev.id)
            .bind(ws)
            .bind(user)
            .bind(path)
            .bind(c.line)
            .bind(normalize_side(&c.side))
            .bind(start_line)
            .bind(body)
            .bind(normalize_angle(&c.angle))
            .bind(normalize_severity(&c.severity))
            .fetch_one(&mut *tx)
            .await?;
            comments.push(PRReviewCommentRecord::from(rec));
        }

        tx.commit().await?;
        Ok((PRReviewRecord::from(rev), comments))
    }

    pub async fn list_pending_reviews(
        &self,
        ws: Uuid,
        user: Uuid,
    ) -> Result<Vec<PRReviewRecord>, GitHubPrError> {
        let rows: Vec<PrReview> = sqlx::query_as(
            r#"
            SELECT * FROM pr_reviews
            WHERE workspace_id = $1 AND user_id = $2 AND status = 'pending_approval'
            ORDER BY created_at DESC
            "#,
        )
        .bind(ws)
        .bind(user)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(PRReviewRecord::from).collect())
    }

    pub async fn get_review(
        &self,
        ws: Uuid,
        user: Uuid,
        review_id: Uuid,
    ) -> Result<(PRReviewRecord, Vec<PRReviewCommentRecord>), GitHubPrError> {
        let rev: PrReview = sqlx::query_as(
            "SELECT * FROM pr_reviews WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
        )
        .bind(review_id)
        .bind(ws)
        .bind(user)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| GitHubPrError::App(AppError::not_found()))?;

        let comments: Vec<PrReviewComment> = sqlx::query_as(
            r#"
            SELECT * FROM pr_review_comments
            WHERE review_id = $1 AND status <> 'dismissed'
            ORDER BY path ASC, line ASC, created_at ASC
            "#,
        )
        .bind(review_id)
        .fetch_all(&self.pool)
        .await?;
        Ok((
            PRReviewRecord::from(rev),
            comments
                .into_iter()
                .map(PRReviewCommentRecord::from)
                .collect(),
        ))
    }

    pub async fn claim_review_for_submit(
        &self,
        ws: Uuid,
        user: Uuid,
        review_id: Uuid,
    ) -> Result<(PRReviewRecord, String, Vec<PRReviewCommentRecord>), GitHubPrError> {
        let mut tx = self.pool.begin().await?;
        let cur: PrReview = sqlx::query_as(
            "SELECT * FROM pr_reviews WHERE id = $1 AND workspace_id = $2 AND user_id = $3 FOR UPDATE",
        )
        .bind(review_id)
        .bind(ws)
        .bind(user)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| GitHubPrError::App(AppError::not_found()))?;

        if cur.status != "draft" && cur.status != "pending_approval" {
            return Err(GitHubPrError::App(AppError::conflict(format!(
                "review is already {}",
                cur.status
            ))));
        }
        let prior_status = cur.status;

        let claimed: PrReview = sqlx::query_as(
            r#"
            UPDATE pr_reviews
            SET status = 'submitting', updated_at = now()
            WHERE id = $1 AND workspace_id = $2 AND user_id = $3 AND status IN ('draft', 'pending_approval')
            RETURNING *
            "#,
        )
        .bind(review_id)
        .bind(ws)
        .bind(user)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| GitHubPrError::App(AppError::conflict("review is already submitting")))?;

        let comments: Vec<PrReviewComment> = sqlx::query_as(
            r#"
            SELECT * FROM pr_review_comments
            WHERE review_id = $1 AND status <> 'dismissed'
            ORDER BY path ASC, line ASC, created_at ASC
            "#,
        )
        .bind(review_id)
        .fetch_all(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok((
            PRReviewRecord::from(claimed),
            prior_status,
            comments
                .into_iter()
                .map(PRReviewCommentRecord::from)
                .collect(),
        ))
    }

    pub async fn revert_review_submit(
        &self,
        review_id: Uuid,
        prior_status: &str,
    ) -> Result<(), GitHubPrError> {
        let status = if prior_status == "pending_approval" {
            "pending_approval"
        } else {
            "draft"
        };
        sqlx::query(
            "UPDATE pr_reviews SET status = $2, updated_at = now() WHERE id = $1 AND status = 'submitting'",
        )
        .bind(review_id)
        .bind(status)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn mark_review_submitted(
        &self,
        review_id: Uuid,
        submitted_comment_ids: &[Uuid],
    ) -> Result<PRReviewRecord, GitHubPrError> {
        let mut tx = self.pool.begin().await?;
        let row: PrReview = sqlx::query_as(
            r#"
            UPDATE pr_reviews
            SET status = 'submitted', submitted_at = now(), updated_at = now()
            WHERE id = $1 AND status IN ('submitting', 'draft', 'pending_approval')
            RETURNING *
            "#,
        )
        .bind(review_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| GitHubPrError::App(AppError::not_found()))?;

        if !submitted_comment_ids.is_empty() {
            sqlx::query(
                r#"
                UPDATE pr_review_comments
                SET status = 'submitted', updated_at = now()
                WHERE review_id = $1 AND id = ANY($2)
                "#,
            )
            .bind(review_id)
            .bind(submitted_comment_ids)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(PRReviewRecord::from(row))
    }

    pub async fn reject_review(
        &self,
        ws: Uuid,
        user: Uuid,
        review_id: Uuid,
    ) -> Result<PRReviewRecord, GitHubPrError> {
        let row: Option<PrReview> = sqlx::query_as(
            r#"
            UPDATE pr_reviews
            SET status = 'rejected', updated_at = now()
            WHERE id = $1 AND workspace_id = $2 AND user_id = $3 AND status IN ('draft', 'pending_approval')
            RETURNING *
            "#,
        )
        .bind(review_id)
        .bind(ws)
        .bind(user)
        .fetch_optional(&self.pool)
        .await?;
        row.map(PRReviewRecord::from)
            .ok_or_else(|| GitHubPrError::App(AppError::not_found()))
    }

    pub async fn local_review_statuses(
        &self,
        ws: Uuid,
        user: Uuid,
    ) -> Result<HashMap<String, String>, GitHubPrError> {
        let rows: Vec<(String, String, i32, String)> = sqlx::query_as(
            r#"
            SELECT repo_owner, repo_name, pr_number, status
            FROM pr_reviews
            WHERE workspace_id = $1 AND user_id = $2 AND status IN ('pending_approval', 'draft', 'submitted')
            ORDER BY updated_at DESC
            "#,
        )
        .bind(ws)
        .bind(user)
        .fetch_all(&self.pool)
        .await?;

        let rank = |s: &str| match s {
            "submitted" => 1,
            "draft" => 2,
            "pending_approval" => 3,
            _ => 0,
        };
        let mut out: HashMap<String, String> = HashMap::new();
        for (owner, repo, num, status) in rows {
            let key = format!("{}/{}#{num}", owner.to_lowercase(), repo.to_lowercase());
            let cur_rank = out.get(&key).map(|s| rank(s)).unwrap_or(0);
            if rank(&status) > cur_rank {
                out.insert(key, status);
            }
        }
        Ok(out)
    }

    /// Returns the reviewer's viewed marks on one pull request, keyed by file path.
    pub async fn list_file_views(
        &self,
        ws: Uuid,
        user: Uuid,
        owner: &str,
        repo: &str,
        number: i32,
    ) -> Result<HashMap<String, FileView>, GitHubPrError> {
        let rows: Vec<(String, String, DateTime<Utc>)> = sqlx::query_as(
            r#"
            SELECT path, patch_hash, viewed_at
            FROM pr_file_views
            WHERE workspace_id = $1 AND user_id = $2
              AND repo_owner = lower($3) AND repo_name = lower($4) AND pr_number = $5
            "#,
        )
        .bind(ws)
        .bind(user)
        .bind(owner)
        .bind(repo)
        .bind(number)
        .fetch_all(&self.pool)
        .await?;

        let mut out = HashMap::with_capacity(rows.len());
        for (path, patch_hash, viewed_at) in rows {
            out.insert(
                path.clone(),
                FileView {
                    path,
                    patch_hash,
                    viewed_at,
                },
            );
        }
        Ok(out)
    }

    /// Marks one file viewed at `patch_hash`, or clears the mark when `viewed` is false.
    #[allow(clippy::too_many_arguments)]
    pub async fn set_file_viewed(
        &self,
        ws: Uuid,
        user: Uuid,
        owner: &str,
        repo: &str,
        number: i32,
        path: &str,
        patch_hash: &str,
        viewed: bool,
    ) -> Result<(), GitHubPrError> {
        let path = path.trim();
        let patch_hash = patch_hash.trim();
        if path.is_empty() || path.len() > 4096 {
            return Err(GitHubPrError::App(AppError::invalid(
                "path",
                "the file's path in the pull request is required",
            )));
        }
        if !viewed {
            sqlx::query(
                r#"
                DELETE FROM pr_file_views
                WHERE workspace_id = $1 AND user_id = $2
                  AND repo_owner = lower($3) AND repo_name = lower($4) AND pr_number = $5 AND path = $6
                "#,
            )
            .bind(ws)
            .bind(user)
            .bind(owner)
            .bind(repo)
            .bind(number)
            .bind(path)
            .execute(&self.pool)
            .await?;
            return Ok(());
        }
        if patch_hash.is_empty() || patch_hash.len() > 128 {
            return Err(GitHubPrError::App(AppError::invalid(
                "patch_hash",
                "the patch_hash of the diff that was viewed is required",
            )));
        }
        sqlx::query(
            r#"
            INSERT INTO pr_file_views (workspace_id, user_id, repo_owner, repo_name, pr_number, path, patch_hash)
            VALUES ($1, $2, lower($3), lower($4), $5, $6, $7)
            ON CONFLICT (workspace_id, user_id, repo_owner, repo_name, pr_number, path)
            DO UPDATE SET patch_hash = EXCLUDED.patch_hash, viewed_at = now()
            "#,
        )
        .bind(ws)
        .bind(user)
        .bind(owner)
        .bind(repo)
        .bind(number)
        .bind(path)
        .bind(patch_hash)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}
