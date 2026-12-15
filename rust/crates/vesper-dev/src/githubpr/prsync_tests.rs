#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

use super::*;

#[test]
fn parses_github_pr_urls_only() {
    assert_eq!(
        parse_pr_url("https://github.com/acme/app/pull/42/files"),
        Some(PrRef {
            owner: "acme".into(),
            repo: "app".into(),
            number: 42
        })
    );
    assert_eq!(parse_pr_url("https://github.com/acme/app/issues/4"), None);
    assert_eq!(parse_pr_url("https://gitlab.com/acme/app/pull/4"), None);
    assert_eq!(parse_pr_url("https://github.com/acme/app/pull/x"), None);
}

#[test]
fn check_runs_keep_the_latest_run_per_name() {
    // ci/test failed, then a re-run passed: only the re-run counts.
    let rerun = br#"{"check_runs":[
        {"id":1,"name":"ci/test","status":"completed","conclusion":"failure","completed_at":"2026-12-01T00:00:00Z"},
        {"id":2,"name":"ci/test","status":"completed","conclusion":"success","completed_at":"2026-12-01T00:05:00Z"},
        {"id":3,"name":"lint","status":"completed","conclusion":"success","completed_at":null}
    ]}"#;
    let s = summarize_check_runs(rerun).unwrap();
    assert_eq!((s.ci_state, s.failed.len()), ("passing", 0));

    let failing = br#"{"check_runs":[
        {"id":1,"name":"ci/test","status":"completed","conclusion":"timed_out","completed_at":"2026-12-01T00:00:00Z",
         "html_url":"https://github.com/acme/app/runs/1","output":{"title":"Timed out","summary":null}},
        {"id":2,"name":"lint","status":"in_progress","conclusion":null}
    ]}"#;
    let s = summarize_check_runs(failing).unwrap();
    assert_eq!(s.ci_state, "failing");
    assert_eq!(
        s.failed[0].details_url,
        "https://github.com/acme/app/runs/1"
    );
    assert!(s.failed_at.is_some());

    let pending = br#"{"check_runs":[{"id":2,"name":"lint","status":"queued"}]}"#;
    assert_eq!(summarize_check_runs(pending).unwrap().ci_state, "pending");
    assert_eq!(
        summarize_check_runs(br#"{"check_runs":[]}"#)
            .unwrap()
            .ci_state,
        "unknown"
    );
}

#[test]
fn rest_comments_group_into_threads_by_root() {
    let comments: Vec<RestComment> = serde_json::from_str(
        r#"[
        {"id":10,"path":"a.rs","line":3,"body":" fix this ","html_url":"u10","created_at":"2026-12-01T00:00:00Z","user":{"login":"julia"}},
        {"id":11,"in_reply_to_id":10,"path":"a.rs","body":"done?","html_url":"u11","created_at":"2026-12-01T01:00:00Z","user":null},
        {"id":12,"path":"b.rs","original_line":9,"body":"nit","created_at":"2026-12-01T00:30:00Z"}
    ]"#,
    )
    .unwrap();
    let threads = group_rest_threads(comments);
    assert_eq!(threads.len(), 2);
    assert_eq!(threads[0].id, "rest-10");
    assert_eq!(threads[0].comments.len(), 2);
    assert_eq!(threads[0].comments[0].body, "fix this");
    assert_eq!(threads[0].comments[1].author, "reviewer");
    assert_eq!(
        threads[0].updated_at.to_rfc3339(),
        "2026-12-01T01:00:00+00:00"
    );
    assert_eq!(threads[1].line, 9);
}

/// What the fake GitHub serves; tests change it between passes.
#[derive(Clone)]
struct Fake {
    pr: String,
    pr_etag: String,
    checks: String,
    comments: String,
}

/// A GitHub stand-in that honours `If-None-Match` on the PR endpoint.
async fn fake_github(state: Arc<Mutex<Fake>>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let state = Arc::clone(&state);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 32768];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let raw = String::from_utf8_lossy(&buf[..n]).to_string();
                let head = raw.split("\r\n\r\n").next().unwrap_or_default();
                let path = head
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/")
                    .to_owned();
                let if_none_match = head
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.eq_ignore_ascii_case("if-none-match")
                            .then(|| v.trim().to_owned())
                    })
                    .unwrap_or_default();
                let f = state.lock().unwrap().clone();
                let (status, body, etag) = if path.ends_with("/pulls/7") {
                    if !if_none_match.is_empty() && if_none_match == f.pr_etag {
                        (304, String::new(), f.pr_etag)
                    } else {
                        (200, f.pr, f.pr_etag)
                    }
                } else if path.contains("/check-runs") {
                    (200, f.checks, String::new())
                } else if path.contains("/pulls/7/comments") {
                    (200, f.comments, String::new())
                } else {
                    (404, r#"{"message":"not found"}"#.to_owned(), String::new())
                };
                let etag_header = if etag.is_empty() {
                    String::new()
                } else {
                    format!("ETag: {etag}\r\n")
                };
                let resp = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\n{etag_header}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });
    format!("http://{addr}")
}

/// No stored token: the syncer falls back to unauthenticated REST.
struct NoToken;

impl Revealer for NoToken {
    fn reveal(
        &self,
        _ws: Uuid,
        _name: &str,
    ) -> super::super::approvals::BoxFuture<'_, Result<String, GitHubPrError>> {
        Box::pin(async { Err(GitHubPrError::Message("no secret".into())) })
    }
}

const OPEN_PR: &str = r#"{"state":"open","merged":false,"draft":false,"head":{"sha":"sha1"}}"#;
const FAILING: &str = r#"{"check_runs":[{"id":1,"name":"ci/test","status":"completed","conclusion":"failure","completed_at":"2026-12-01T00:00:00Z"}]}"#;
const PASSING: &str = r#"{"check_runs":[{"id":2,"name":"ci/test","status":"completed","conclusion":"success","completed_at":"2026-12-01T01:00:00Z"}]}"#;

async fn queued(pool: &PgPool) -> Vec<String> {
    sqlx::query_scalar("SELECT detail FROM automation_outbox WHERE kind = 'pr_event' ORDER BY id")
        .fetch_all(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn sync_tracks_ci_reviews_and_merge_and_queues_each_transition_once() {
    let db = match vesper_db::testdb::new().await {
        Ok(db) => db,
        Err(e) if e.is_skip() => return,
        Err(e) => panic!("testdb: {e}"),
    };
    let pool = db.pool.clone();
    let ws: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (slug, name) VALUES ('prsync', 'PR sync') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let user: Uuid = sqlx::query_scalar(
        "INSERT INTO users (workspace_id, name, email, initials, password_hash) VALUES ($1, 'Liam', 'l@example.com', 'L', 'x') RETURNING id",
    )
    .bind(ws)
    .fetch_one(&pool)
    .await
    .unwrap();
    let agent: Uuid = sqlx::query_scalar(
        "INSERT INTO agents (workspace_id, name, handle) VALUES ($1, 'Agent', 'test-agent') RETURNING id",
    )
    .bind(ws)
    .fetch_one(&pool)
    .await
    .unwrap();
    let chat: Uuid = sqlx::query_scalar(
        "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, state)
         VALUES ($1, 'PR', $2, $3, 'claude', 'sonnet', 'idle') RETURNING id",
    )
    .bind(ws)
    .bind(user)
    .bind(agent)
    .fetch_one(&pool)
    .await
    .unwrap();
    let push: Uuid = sqlx::query_scalar(
        "INSERT INTO push_requests (workspace_id, user_id, chat_id, agent_id, repo_url, branch, title, state, pr_url, pr_state)
         VALUES ($1, $2, $3, $4, 'https://github.com/acme/app.git', 'feat/x', 'Fix', 'pushed',
                 'https://github.com/acme/app/pull/7', 'open') RETURNING id",
    )
    .bind(ws)
    .bind(user)
    .bind(chat)
    .bind(agent)
    .fetch_one(&pool)
    .await
    .unwrap();

    let fake = Arc::new(Mutex::new(Fake {
        pr: OPEN_PR.into(),
        pr_etag: "\"pr1\"".into(),
        checks: FAILING.into(),
        comments: "[]".into(),
    }));
    let syncer = PrSyncer {
        pool: pool.clone(),
        secrets: Arc::new(NoToken),
        github: Arc::new(Service::new(fake_github(Arc::clone(&fake)).await)),
        min_age_secs: 0,
    };

    // 1. First sight of a failing check: feedback stored, one ci_failed.
    assert_eq!(syncer.once().await.unwrap(), 1);
    let (ci, failed, etag): (String, i32, String) = sqlx::query_as(
        "SELECT ci_state, failed_checks_count, pr_etag FROM pr_feedback WHERE workspace_id = $1",
    )
    .bind(ws)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (ci.as_str(), failed, etag.as_str()),
        ("failing", 1, "\"pr1\"")
    );
    assert_eq!(queued(&pool).await, ["ci_failed"]);

    // 2. Same failure, PR unchanged (304), a new review comment: only the
    //    review is news.
    fake.lock().unwrap().comments = r#"[{"id":5,"path":"a.rs","line":1,"body":"why?","created_at":"2026-12-01T02:00:00Z","user":{"login":"julia"}}]"#.into();
    syncer.once().await.unwrap();
    assert_eq!(queued(&pool).await, ["ci_failed", "review_comment"]);
    let threads: i32 =
        sqlx::query_scalar("SELECT unresolved_threads FROM pr_feedback WHERE workspace_id = $1")
            .bind(ws)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(threads, 1);

    // 3. Nothing changed: nothing queued.
    syncer.once().await.unwrap();
    assert_eq!(queued(&pool).await.len(), 2);

    // 4. CI goes green.
    fake.lock().unwrap().checks = PASSING.into();
    syncer.once().await.unwrap();
    assert_eq!(queued(&pool).await[2..], ["ci_passed"]);

    // 5. Merged: pr_state moves, the PR leaves the poll set.
    {
        let mut f = fake.lock().unwrap();
        f.pr = r#"{"state":"closed","merged":true,"head":{"sha":"sha1"}}"#.into();
        f.pr_etag = "\"pr2\"".into();
    }
    syncer.once().await.unwrap();
    let state: Option<String> =
        sqlx::query_scalar("SELECT pr_state FROM push_requests WHERE id = $1")
            .bind(push)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(state.as_deref(), Some("merged"));
    assert_eq!(queued(&pool).await[3..], ["merged"]);
    assert_eq!(syncer.once().await.unwrap(), 0);
}
