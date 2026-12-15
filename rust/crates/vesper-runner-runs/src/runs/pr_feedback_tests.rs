//! Tests of `pr_feedback.rs` (the HTTP layer exercises it too; these cover
//! the prompt and the service with its queries).

use serde_json::{Value, json};
use vesper_db::testdb;

use super::*;
use crate::runs::chat::ChatInput;
use crate::store::chat as qc;

fn feedback() -> PrFeedbackData {
    PrFeedbackData {
        ci_state: "failing".into(),
        failed_checks_count: 1,
        failed_checks: vec![PrCheckFailure {
            name: "lint".into(),
            conclusion: "failure".into(),
            details_url: "https://ci.example/lint".into(),
            title: "Lint failed".into(),
            summary: "line one\nline two".into(),
        }],
        unresolved_threads: 1,
        review_threads: vec![PrReviewThread {
            path: "src/a.rs".into(),
            line: 12,
            url: "https://github.com/acme/app/pull/1#r1".into(),
            diff_hunk: "@@ -1 +1 @@".into(),
            outdated: true,
            comments: vec![PrReviewComment {
                author: "sam".into(),
                body: "rename this".into(),
                ..PrReviewComment::default()
            }],
            ..PrReviewThread::default()
        }],
    }
}

#[test]
fn prompt_for_ci_review_and_all() {
    let fb = feedback();
    let all = format_pr_feedback_prompt("all", "https://pr", "feat", &fb, true).unwrap();
    assert!(
        all.starts_with("Fix the failing CI checks and address the unresolved review comments on pull request https://pr (existing branch `feat`).\n\n"),
        "{all}"
    );
    for want in [
        "## Failing CI Checks (1)\n\n1. **lint** (failure) — Lint failed\n   Details: https://ci.example/lint\n   line one\n   line two\n",
        "## Unresolved Review Threads (1)\n\n### 1. `src/a.rs:12` (outdated)\nLink: https://github.com/acme/app/pull/1#r1\n```diff\n@@ -1 +1 @@\n```\n- **@sam**: rename this\n",
        "commit on `feat`, and call `request_push` targeting that branch so the pull request updates.\n",
    ] {
        assert!(all.contains(want), "missing {want:?} in:\n{all}");
    }

    let ci = format_pr_feedback_prompt("ci", "https://pr", "", &fb, false).unwrap();
    assert!(ci.starts_with("Fix the failing CI checks on pull request https://pr.\n\n"));
    assert!(!ci.contains("Unresolved Review Threads"));
    assert!(ci.ends_with(
        "commit on `the PR branch`, and push your updates to the pull request branch before finishing.\n"
    ));

    let review = format_pr_feedback_prompt("review", "https://pr", "feat", &fb, true).unwrap();
    assert!(review.starts_with("Address the unresolved review comments on pull request"));
    assert!(!review.contains("Failing CI Checks"));
}

#[test]
fn prompt_errors() {
    let empty = PrFeedbackData::default();
    assert!(matches!(
        format_pr_feedback_prompt("nope", "u", "b", &empty, true),
        Err(AppError::Invalid { field, .. }) if field == "mode"
    ));
    for (mode, msg) in [
        (
            "ci",
            "no failing CI checks are recorded for this pull request",
        ),
        (
            "review",
            "no unresolved review comments are recorded for this pull request",
        ),
        (
            "all",
            "no failing CI checks or unresolved review comments are recorded for this pull request",
        ),
    ] {
        let err = format_pr_feedback_prompt(mode, "u", "b", &empty, true).unwrap_err();
        assert_eq!(err.to_string(), msg);
    }
}

#[test]
fn decode_reads_the_stored_payloads() {
    let row = PrFeedback {
        workspace_id: Uuid::nil(),
        pr_url: "u".into(),
        head_sha: String::new(),
        pr_etag: String::new(),
        checks_etag: String::new(),
        reviews_etag: String::new(),
        ci_state: "failing".into(),
        failed_checks_count: 2,
        failed_checks: json!([{"name":"a","conclusion":"failure"},{"name":null}]),
        unresolved_threads: 1,
        review_threads: json!([{"id":"t","path":"p","line":3,"comments":[{"author":"x","body":"b","created_at":"2026-01-02T03:04:05Z"}]}]),
        ci_failed_at: None,
        review_updated_at: None,
        updated_at: chrono::Utc::now(),
        id: Uuid::nil(),
    };
    let d = decode_pr_feedback(&row);
    assert_eq!(
        (
            d.ci_state.as_str(),
            d.failed_checks_count,
            d.unresolved_threads
        ),
        ("failing", 2, 1)
    );
    assert_eq!(d.failed_checks.len(), 2);
    assert_eq!(d.failed_checks[1].name, "");
    assert_eq!(d.review_threads[0].line, 3);
    assert_eq!(d.review_threads[0].comments[0].author, "x");
    let bad = PrFeedback {
        failed_checks: json!("nope"),
        ..row
    };
    assert!(decode_pr_feedback(&bad).failed_checks.is_empty());
}

struct Env {
    svc: Service,
    ws: Uuid,
    user: Uuid,
    _db: testdb::TestDb,
}

async fn env() -> Option<Env> {
    let db = match testdb::new().await {
        Ok(db) => db,
        Err(e) if e.is_skip() => return None,
        Err(e) => panic!("{e}"),
    };
    let pool = db.pool.clone();
    vesper_db::seed::run(&pool, &vesper_db::seed::Options::default(), |p| {
        Ok::<_, std::convert::Infallible>(p.to_string())
    })
    .await
    .unwrap();
    let me = vesper_db::identity::get_local_user(&pool)
        .await
        .unwrap()
        .unwrap();
    Some(Env {
        svc: Service::new(pool),
        ws: me.workspace_id,
        user: me.id,
        _db: db,
    })
}

const REPO: &str = "https://github.com/acme/app.git";
const PR: &str = "https://github.com/acme/app/pull/7";

impl Env {
    /// An idle chat (no turn running).
    async fn chat(&self) -> ChatSession {
        self.svc
            .start_chat(
                self.ws,
                self.user,
                ChatInput {
                    title: "PR work".into(),
                    ..ChatInput::default()
                },
            )
            .await
            .unwrap()
    }

    async fn push_request(
        &self,
        chat: &ChatSession,
        state: &str,
        pr_url: Option<&str>,
        pr_state: Option<&str>,
        gate_report: Option<Value>,
    ) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO push_requests (workspace_id, user_id, chat_id, agent_id, repo_url, branch, title, state, pr_url, pr_state, gate_report)
             VALUES ($1, $2, $3, $4, $5, 'feat/x', 'Fix it', $6, $7, $8, $9) RETURNING id",
        )
        .bind(self.ws)
        .bind(self.user)
        .bind(chat.id)
        .bind(chat.agent_id)
        .bind(REPO)
        .bind(state)
        .bind(pr_url)
        .bind(pr_state)
        .bind(gate_report)
        .fetch_one(&self.svc.pool)
        .await
        .unwrap()
    }

    async fn feedback_row(&self) {
        sqlx::query(
            "INSERT INTO pr_feedback (workspace_id, pr_url, ci_state, failed_checks_count, failed_checks, unresolved_threads, review_threads)
             VALUES ($1, $2, 'failing', 1, $3, 1, $4)",
        )
        .bind(self.ws)
        .bind(PR)
        .bind(json!([{"name":"lint","conclusion":"failure"}]))
        .bind(json!([{"id":"t","path":"a.rs","line":1,"comments":[{"author":"sam","body":"fix"}]}]))
        .execute(&self.svc.pool)
        .await
        .unwrap();
    }

    async fn read_items(&self) -> Vec<String> {
        sqlx::query_scalar("SELECT item_id FROM inbox_reads WHERE user_id = $1 ORDER BY item_id")
            .bind(self.user)
            .fetch_all(&self.svc.pool)
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn address_push_request_pr_feedback_posts_the_prompt() {
    let Some(e) = env().await else { return };
    let chat = e.chat().await;
    let id = e
        .push_request(&chat, "pushed", Some(PR), Some("open"), None)
        .await;

    // Bad mode, unknown request.
    let err = e
        .svc
        .address_push_request_pr_feedback(e.ws, e.user, id, "x")
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::Invalid { .. }), "{err:?}");
    let err = e
        .svc
        .address_push_request_pr_feedback(e.ws, e.user, Uuid::new_v4(), "ci")
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::NotFound), "{err:?}");
    // No feedback synced yet.
    let err = e
        .svc
        .address_push_request_pr_feedback(e.ws, e.user, id, "ci")
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), "no PR feedback has been synced yet");

    e.feedback_row().await;
    let msg = e
        .svc
        .address_push_request_pr_feedback(e.ws, e.user, id, "all")
        .await
        .unwrap();
    assert_eq!(msg.role, "user");
    assert!(
        msg.body_md.starts_with("Fix the failing CI checks and address the unresolved review comments on pull request https://github.com/acme/app/pull/7 (existing branch `feat/x`)"),
        "{}",
        msg.body_md
    );

    // The chat now builds on the PR's branch in its repository.
    let chat = qc::get_chat_session(&e.svc.pool, chat.id, e.ws)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(chat.repo_url.as_deref(), Some(REPO));
    assert_eq!(chat.work_branches, vec!["feat/x".to_owned()]);
    let attached: Vec<(String, Vec<String>)> =
        sqlx::query_as("SELECT directory, work_branches FROM chat_repositories WHERE chat_id = $1")
            .bind(chat.id)
            .fetch_all(&e.svc.pool)
            .await
            .unwrap();
    assert_eq!(
        attached,
        vec![(
            ".vesper-run/repos/acme/app".to_owned(),
            vec!["feat/x".to_owned()]
        )]
    );
    assert_eq!(
        e.read_items().await,
        vec![
            format!("pr_ci_failed:push:{id}"),
            format!("pr_review_comments:push:{id}")
        ]
    );
}

#[tokio::test]
async fn address_push_request_pr_feedback_conflicts() {
    let Some(e) = env().await else { return };
    let chat = e.chat().await;
    e.feedback_row().await;

    let pending = e.push_request(&chat, "pending", None, None, None).await;
    let err = e
        .svc
        .address_push_request_pr_feedback(e.ws, e.user, pending, "ci")
        .await
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "this push request has no open pull request"
    );

    let merged = e
        .push_request(&chat, "pushed", Some(PR), Some("merged"), None)
        .await;
    let err = e
        .svc
        .address_push_request_pr_feedback(e.ws, e.user, merged, "ci")
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), "pull request is already merged");

    // Nothing to fix in the requested mode.
    sqlx::query("UPDATE pr_feedback SET review_threads = '[]'")
        .execute(&e.svc.pool)
        .await
        .unwrap();
    let open = e
        .push_request(&chat, "pushed", Some(PR), Some("draft"), None)
        .await;
    let err = e
        .svc
        .address_push_request_pr_feedback(e.ws, e.user, open, "review")
        .await
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "no unresolved review comments are recorded for this pull request"
    );

    // An archived chat has to be restored first.
    sqlx::query("UPDATE chat_sessions SET archived = true WHERE id = $1")
        .bind(chat.id)
        .execute(&e.svc.pool)
        .await
        .unwrap();
    let err = e
        .svc
        .address_push_request_pr_feedback(e.ws, e.user, open, "ci")
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), "restore the chat before sending");
}
