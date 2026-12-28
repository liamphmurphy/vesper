//! GitHub REST/GraphQL shipping for push requests, draft PR promotion,
//! checkpoint ref naming, and checkpoint containment verification & cleanup.

pub mod checkpoints;
pub mod github;
pub mod lfs;
pub mod refs;
pub mod ship;

pub use checkpoints::{
    CheckpointTarget, checkpoint_contained, cleanup_chat_checkpoints,
    cleanup_chat_checkpoints_at_pr, cleanup_checkpoints, commit_contained_in_pr,
};
pub use github::{
    CompareCommit, CompareFile, CompareResult, DEFAULT_BASE_URL, GATE_STATUS_CONTEXT, GitHub,
    PullRequest, PushReqError, https_url, parse_pr_url, parse_repo,
};
pub use lfs::{cleanup_staged_lfs_objects, upload_staged_lfs_objects};
pub use refs::{CHECKPOINT_REF_PREFIX, LEGACY_CHECKPOINT_PREFIX, checkpoint_refs};
pub use ship::{
    Commit, INTERRUPTED_ERROR, STAGING_PREFIX, ShipResult, discard, discard_with_blobs,
    ensure_draft_pr, fail_interrupted, finish, ship, ship_with_blobs, staging_branch,
};

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use chrono::Utc;
    use serde_json::json;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;
    use uuid::Uuid;

    use super::*;

    #[test]
    fn parse_repo_and_pr_url_and_refs() {
        assert_eq!(
            parse_repo("https://github.com/acme/vesper.git"),
            Some(("acme".into(), "vesper".into()))
        );
        assert_eq!(
            parse_repo("git@github.com:acme/vesper.git"),
            Some(("acme".into(), "vesper".into()))
        );
        assert_eq!(
            https_url("ssh://git@github.com/acme/vesper"),
            Some("https://github.com/acme/vesper.git".into())
        );
        assert!(parse_repo("https://gitlab.com/acme/vesper").is_none());

        assert_eq!(
            parse_pr_url("https://github.com/acme/vesper/pull/42/files"),
            Some(("acme".into(), "vesper".into(), 42))
        );
        assert!(parse_pr_url("https://github.com/acme/vesper/issues/42").is_none());

        assert_eq!(
            checkpoint_refs("refs/vesper/checkpoints/abc"),
            vec!["refs/vesper/checkpoints/abc"]
        );
        assert_eq!(
            checkpoint_refs("vesper-checkpoint/abc"),
            vec![
                "refs/heads/vesper-checkpoint/abc",
                "refs/vesper/checkpoints/abc"
            ]
        );
    }

    async fn spawn_fake_gh(
        handler: impl Fn(&str, &str, &str) -> (u16, String) + Send + Sync + 'static,
    ) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let handler = Arc::new(handler);
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                let handler = Arc::clone(&handler);
                tokio::spawn(async move {
                    let mut buf = Vec::with_capacity(16384);
                    let mut chunk = [0u8; 4096];
                    loop {
                        let n = s.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        if let Some(hdr_end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            let body_start = hdr_end + 4;
                            let head_str = String::from_utf8_lossy(&buf[..hdr_end]);
                            let content_len = head_str
                                .lines()
                                .find_map(|l| {
                                    let (k, v) = l.split_once(':')?;
                                    k.trim()
                                        .eq_ignore_ascii_case("content-length")
                                        .then(|| v.trim().parse::<usize>().ok())
                                        .flatten()
                                })
                                .unwrap_or(0);
                            if buf.len() >= body_start + content_len {
                                break;
                            }
                        }
                    }
                    if buf.is_empty() {
                        return;
                    }
                    let raw = String::from_utf8_lossy(&buf);
                    let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
                    let first = head.lines().next().unwrap_or_default();
                    let mut parts = first.split_whitespace();
                    let method = parts.next().unwrap_or("GET");
                    let path = parts.next().unwrap_or("/");
                    let (status, resp_body) = handler(method, path, body);
                    let resp = format!(
                        "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                        resp_body.len()
                    );
                    let _ = s.write_all(resp.as_bytes()).await;
                });
            }
        });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn ship_creates_branch_opens_pr_and_finishes_in_db() {
        let calls = Arc::new(Mutex::new(Vec::<String>::new()));
        let calls_c = Arc::clone(&calls);
        let base_url = spawn_fake_gh(move |method, path, _body| {
            calls_c.lock().expect("lock").push(format!("{method} {path}"));
            match (method, path) {
                ("GET", p) if p.contains("/git/ref/heads/") => (404, r#"{"message":"Not Found"}"#.into()),
                ("POST", p) if p.ends_with("/git/refs") => (201, r#"{"ref":"refs/heads/feat"}"#.into()),
                ("GET", p) if p.contains("/pulls?") => (200, "[]".into()),
                ("POST", p) if p.ends_with("/pulls") => (
                    201,
                    r#"{"number":7,"node_id":"PR_7","html_url":"https://github.com/acme/app/pull/7","title":"Add feature","draft":false}"#.into(),
                ),
                ("DELETE", p) if p.contains("/git/refs/") => (204, String::new()),
                _ => (404, r#"{"message":"unhandled"}"#.into()),
            }
        })
        .await;

        let gh = GitHub::with_base_url(base_url, "tok");

        let db = match vesper_db::testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("testdb: {e}"),
        };
        let ws_id: Uuid = sqlx::query_scalar(
            "INSERT INTO workspaces (slug, name) VALUES ('pr-test', 'PR Test') RETURNING id",
        )
        .fetch_one(&db.pool)
        .await
        .expect("ws");
        let user_id: Uuid = sqlx::query_scalar(
            "INSERT INTO users (workspace_id, name, email, initials, password_hash) VALUES ($1, 'A', 'a@example.com', 'A', 'x') RETURNING id",
        )
        .bind(ws_id)
        .fetch_one(&db.pool)
        .await
        .expect("user");
        let agent_id: Uuid = sqlx::query_scalar(
            "INSERT INTO agents (workspace_id, name, handle) VALUES ($1, 'Bot', 'bot') RETURNING id",
        )
        .bind(ws_id)
        .fetch_one(&db.pool)
        .await
        .expect("agent");
        let chat_id: Uuid = sqlx::query_scalar(
            "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, effort) VALUES ($1, 'Chat', $2, $3, 'codex', 'm', 'high') RETURNING id",
        )
        .bind(ws_id)
        .bind(user_id)
        .bind(agent_id)
        .fetch_one(&db.pool)
        .await
        .expect("chat");
        sqlx::query(
            "INSERT INTO chat_repositories (chat_id, repo_url, directory) VALUES ($1, $2, 'app')",
        )
        .bind(chat_id)
        .bind("https://github.com/acme/app.git")
        .execute(&db.pool)
        .await
        .expect("chat_repo");

        let req_row: vesper_db::models::PushRequest = sqlx::query_as(
            r#"
            INSERT INTO push_requests (
                workspace_id, user_id, chat_id, agent_id, repo_url, branch,
                base_branch, head_sha, staging_ref, title, body, draft, state
            ) VALUES ($1, $2, $3, $4, $5, 'feat/x', 'main', 'abc1234', $6, 'Add feature', 'body', false, 'pushing')
            RETURNING *
            "#,
        )
        .bind(ws_id)
        .bind(user_id)
        .bind(chat_id)
        .bind(agent_id)
        .bind("https://github.com/acme/app.git")
        .bind(staging_branch(Uuid::new_v4()))
        .fetch_one(&db.pool)
        .await
        .expect("insert push_request");

        let ship_res = ship(&gh, &req_row).await.expect("ship");
        assert_eq!(ship_res.pr_number, 7);
        assert!(ship_res.opened);
        assert_eq!(ship_res.pr_state, "open");

        let finished = finish(&db.pool, &req_row, Ok(&ship_res))
            .await
            .expect("finish");
        assert_eq!(finished.state, "pushed");
        assert_eq!(finished.pr_number, Some(7));

        let branches: Vec<String> = sqlx::query_scalar(
            "SELECT work_branches FROM chat_repositories WHERE chat_id = $1 AND repo_url = $2",
        )
        .bind(chat_id)
        .bind("https://github.com/acme/app.git")
        .fetch_one(&db.pool)
        .await
        .expect("work_branches");
        assert_eq!(branches, vec!["feat/x"]);

        db.close().await;
    }

    #[tokio::test]
    async fn checkpoint_contained_levels_1_to_4() {
        let base_url = spawn_fake_gh(|_method, path, _body| {
            if path.contains("compare/head1...ckpt_behind") {
                (
                    200,
                    r#"{"status":"behind","ahead_by":0,"behind_by":2}"#.into(),
                )
            } else if path.contains("compare/head1...ckpt_same_tree") {
                (
                    200,
                    r#"{"status":"diverged","ahead_by":1,"behind_by":1,"base_commit":{"sha":"head1","commit":{"tree":{"sha":"tree_same"}}},"merge_base_commit":{"sha":"mb","commit":{"tree":{"sha":"tree_mb"}}},"commits":[{"sha":"ckpt_same_tree","commit":{"tree":{"sha":"tree_same"}}}]}"#.into(),
                )
            } else {
                (404, r#"{"message":"Not Found"}"#.into())
            }
        })
        .await;
        let gh = GitHub::with_base_url(base_url, "tok");

        // Level 1: exact SHA
        assert!(
            commit_contained_in_pr(&gh, "acme", "app", "head1", "head1", "")
                .await
                .expect("l1")
        );
        // Level 2: ancestor
        assert!(
            commit_contained_in_pr(&gh, "acme", "app", "head1", "ckpt_behind", "")
                .await
                .expect("l2")
        );
        // Level 3: identical tree
        assert!(
            commit_contained_in_pr(&gh, "acme", "app", "head1", "ckpt_same_tree", "")
                .await
                .expect("l3")
        );
    }

    #[tokio::test]
    async fn fail_interrupted_fails_only_stale_pushing_requests() {
        let db = match vesper_db::testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("testdb: {e}"),
        };
        let ws_id: Uuid = sqlx::query_scalar(
            "INSERT INTO workspaces (slug, name) VALUES ('pr-int', 'PR Int') RETURNING id",
        )
        .fetch_one(&db.pool)
        .await
        .expect("ws");
        let user_id: Uuid = sqlx::query_scalar(
            "INSERT INTO users (workspace_id, name, email, initials, password_hash) VALUES ($1, 'A', 'a@example.com', 'A', 'x') RETURNING id",
        )
        .bind(ws_id)
        .fetch_one(&db.pool)
        .await
        .expect("user");
        let agent_id: Uuid = sqlx::query_scalar(
            "INSERT INTO agents (workspace_id, name, handle) VALUES ($1, 'Bot', 'bot') RETURNING id",
        )
        .bind(ws_id)
        .fetch_one(&db.pool)
        .await
        .expect("agent");
        let chat_id: Uuid = sqlx::query_scalar(
            "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, effort) VALUES ($1, 'Chat', $2, $3, 'codex', 'm', 'high') RETURNING id",
        )
        .bind(ws_id)
        .bind(user_id)
        .bind(agent_id)
        .fetch_one(&db.pool)
        .await
        .expect("chat");
        let insert = |state: &'static str, age: &'static str| {
            let pool = db.pool.clone();
            async move {
                sqlx::query_scalar::<_, Uuid>(
                    "INSERT INTO push_requests (workspace_id, user_id, chat_id, agent_id, repo_url, branch, base_branch, head_sha, title, body, state, decided_at) \
                     VALUES ($1, $2, $3, $4, 'https://github.com/acme/app.git', 'feat/x', 'main', 'abc1234', 't', 'b', $5, now() - $6::interval) RETURNING id",
                )
                .bind(ws_id)
                .bind(user_id)
                .bind(chat_id)
                .bind(agent_id)
                .bind(state)
                .bind(age)
                .fetch_one(&pool)
                .await
                .expect("insert push_request")
            }
        };
        let stale = insert("pushing", "10 minutes").await;
        let fresh = insert("pushing", "5 seconds").await;
        let pushed = insert("pushed", "10 minutes").await;

        assert_eq!(
            fail_interrupted(&db.pool).await.expect("fail_interrupted"),
            1
        );

        let state_of = |id: Uuid| {
            let pool = db.pool.clone();
            async move {
                sqlx::query_as::<_, (String, Option<String>)>(
                    "SELECT state, error FROM push_requests WHERE id = $1",
                )
                .bind(id)
                .fetch_one(&pool)
                .await
                .expect("select")
            }
        };
        assert_eq!(
            state_of(stale).await,
            ("failed".to_owned(), Some(INTERRUPTED_ERROR.to_owned()))
        );
        assert_eq!(state_of(fresh).await.0, "pushing");
        assert_eq!(state_of(pushed).await.0, "pushed");

        db.close().await;
    }

    async fn seed_push_request(pool: &sqlx::PgPool, slug: &str) -> vesper_db::models::PushRequest {
        let ws_id: Uuid = sqlx::query_scalar(
            "INSERT INTO workspaces (slug, name) VALUES ($1, 'PR Gate Test') RETURNING id",
        )
        .bind(slug)
        .fetch_one(pool)
        .await
        .expect("ws");
        let user_id: Uuid = sqlx::query_scalar(
            "INSERT INTO users (workspace_id, name, email, initials, password_hash) VALUES ($1, 'A', 'a@example.com', 'A', 'x') RETURNING id",
        )
        .bind(ws_id)
        .fetch_one(pool)
        .await
        .expect("user");
        let agent_id: Uuid = sqlx::query_scalar(
            "INSERT INTO agents (workspace_id, name, handle) VALUES ($1, 'Bot', 'bot') RETURNING id",
        )
        .bind(ws_id)
        .fetch_one(pool)
        .await
        .expect("agent");
        let chat_id: Uuid = sqlx::query_scalar(
            "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, effort) VALUES ($1, 'Chat', $2, $3, 'codex', 'm', 'high') RETURNING id",
        )
        .bind(ws_id)
        .bind(user_id)
        .bind(agent_id)
        .fetch_one(pool)
        .await
        .expect("chat");
        sqlx::query(
            "INSERT INTO chat_repositories (chat_id, repo_url, directory) VALUES ($1, $2, 'app')",
        )
        .bind(chat_id)
        .bind("https://github.com/acme/app.git")
        .execute(pool)
        .await
        .expect("chat_repo");

        sqlx::query_as(
            r#"
            INSERT INTO push_requests (
                workspace_id, user_id, chat_id, agent_id, repo_url, branch,
                base_branch, head_sha, staging_ref, title, body, draft, state
            ) VALUES ($1, $2, $3, $4, 'https://github.com/acme/app.git', 'feat/x', 'main', 'abc1234', $5, 'Add feature', 'body', false, 'pushing')
            RETURNING *
            "#,
        )
        .bind(ws_id)
        .bind(user_id)
        .bind(chat_id)
        .bind(agent_id)
        .bind(staging_branch(Uuid::new_v4()))
        .fetch_one(pool)
        .await
        .expect("insert push_request")
    }

    #[tokio::test]
    async fn auto_ship_refuses_failed_or_inconclusive_gate_report() {
        let calls = Arc::new(Mutex::new(Vec::<String>::new()));
        let calls_c = Arc::clone(&calls);
        let base_url = spawn_fake_gh(move |method, path, _body| {
            calls_c
                .lock()
                .expect("lock")
                .push(format!("{method} {path}"));
            (500, r#"{"message":"unexpected call"}"#.into())
        })
        .await;
        let gh = GitHub::with_base_url(base_url, "tok");

        let db = match vesper_db::testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("testdb: {e}"),
        };
        let mut r = seed_push_request(&db.pool, "pr-gate-refuse").await;
        r.auto = true;
        r.decided_at = None;
        r.draft = false;

        for bad_report in [
            json!({"status": "failed", "failed_count": 1}),
            json!({"status": "passed", "verdict": "inconclusive", "error_count": 1}),
            json!({"status": "skipped", "gates_skipped": true}),
            json!({"status": "passed", "config_modified": true}),
            json!({"status": "running"}),
        ] {
            r.gate_report = Some(bad_report);
            let err = ship(&gh, &r).await.expect_err("auto ship must refuse");
            assert!(
                matches!(err, PushReqError::Refusal(_)),
                "expected Refusal, got {err:?}"
            );
        }
        assert!(
            calls.lock().expect("lock").is_empty(),
            "refused auto ship must not touch GitHub"
        );

        db.close().await;
    }

    #[tokio::test]
    async fn human_override_ships_and_posts_audit_commit_status() {
        let posted_status = Arc::new(Mutex::new(Option::<serde_json::Value>::None));
        let posted_c = Arc::clone(&posted_status);
        let base_url = spawn_fake_gh(move |method, path, body| match (method, path) {
            ("GET", p) if p.contains("/git/ref/heads/") => {
                (404, r#"{"message":"Not Found"}"#.into())
            }
            ("POST", p) if p.ends_with("/git/refs") => {
                (201, r#"{"ref":"refs/heads/feat/x"}"#.into())
            }
            ("GET", p) if p.contains("/pulls?") => (200, "[]".into()),
            ("POST", p) if p.ends_with("/pulls") => (
                201,
                r#"{"number":8,"node_id":"PR_8","html_url":"https://github.com/acme/app/pull/8","title":"Add feature","draft":false}"#
                    .into(),
            ),
            ("POST", p) if p.ends_with("/statuses/abc1234") => {
                let parsed: serde_json::Value =
                    serde_json::from_str(body).expect("valid status JSON");
                *posted_c.lock().expect("lock") = Some(parsed);
                (201, r#"{"state":"success"}"#.into())
            }
            ("DELETE", p) if p.contains("/git/refs/") => (204, String::new()),
            _ => (404, r#"{"message":"unhandled"}"#.into()),
        })
        .await;
        let gh = GitHub::with_base_url(base_url, "tok");

        let db = match vesper_db::testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("testdb: {e}"),
        };
        let mut r = seed_push_request(&db.pool, "pr-gate-override").await;
        r.auto = false;
        r.decided_at = Some(Utc::now());
        r.draft = false;
        r.gate_report = Some(json!({
            "status": "failed",
            "verdict": "inconclusive",
            "error_count": 1
        }));

        let res = ship(&gh, &r).await.expect("human override ship");
        assert_eq!(res.pr_number, 8);
        assert_eq!(res.pr_state, "open");

        let status = posted_status
            .lock()
            .expect("lock")
            .clone()
            .expect("commit status posted");
        assert_eq!(status["context"], GATE_STATUS_CONTEXT);
        assert_eq!(status["state"], "success");
        assert!(
            status["description"]
                .as_str()
                .unwrap_or_default()
                .contains("infra bypass"),
            "unexpected description: {status}"
        );
        assert_eq!(status["target_url"], "https://github.com/acme/app/pull/8");

        db.close().await;
    }

    /// Fake GitHub for stale-base tests: `compare` answers `(compare_status,
    /// compare_body)`; every other call is recorded in `calls` and succeeds.
    async fn spawn_compare_gh(
        compare_status: u16,
        compare_body: &'static str,
        calls: Arc<Mutex<Vec<String>>>,
    ) -> GitHub {
        let base_url = spawn_fake_gh(move |method, path, _body| {
            if path.contains("/compare/") {
                return (compare_status, compare_body.into());
            }
            calls
                .lock()
                .expect("lock")
                .push(format!("{method} {path}"));
            match (method, path) {
                ("GET", p) if p.contains("/git/ref/heads/") => {
                    (404, r#"{"message":"Not Found"}"#.into())
                }
                ("POST", p) if p.ends_with("/git/refs") => {
                    (201, r#"{"ref":"refs/heads/feat/x"}"#.into())
                }
                ("GET", p) if p.contains("/pulls?") => (200, "[]".into()),
                ("POST", p) if p.ends_with("/pulls") => (
                    201,
                    r#"{"number":9,"node_id":"PR_9","html_url":"https://github.com/acme/app/pull/9","title":"Add feature","draft":false}"#
                        .into(),
                ),
                ("POST", p) if p.contains("/statuses/") => (201, r#"{"state":"success"}"#.into()),
                ("DELETE", p) if p.contains("/git/refs/") => (204, String::new()),
                _ => (404, r#"{"message":"unhandled"}"#.into()),
            }
        })
        .await;
        GitHub::with_base_url(base_url, "tok")
    }

    #[tokio::test]
    async fn human_approved_ship_refuses_branch_behind_base() {
        let calls = Arc::new(Mutex::new(Vec::<String>::new()));
        let gh =
            spawn_compare_gh(200, r#"{"status":"diverged","behind_by":2}"#, calls.clone()).await;
        let db = match vesper_db::testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("testdb: {e}"),
        };
        let mut r = seed_push_request(&db.pool, "pr-stale-refuse").await;
        r.auto = false;
        r.decided_at = Some(Utc::now());
        r.draft = false;
        r.gate_report = Some(json!({"status": "failed", "error_count": 1}));

        let err = ship(&gh, &r).await.expect_err("stale base must refuse");
        match err {
            PushReqError::Refusal(m) => {
                assert!(m.contains("2 commits behind main"), "unexpected: {m}")
            }
            other => panic!("expected Refusal, got {other:?}"),
        }
        assert!(
            calls.lock().expect("lock").is_empty(),
            "refused ship must not push a ref or open a PR"
        );
        db.close().await;
    }

    #[tokio::test]
    async fn ship_ignores_behind_by_when_current_draft_skipped_or_compare_fails() {
        let db = match vesper_db::testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("testdb: {e}"),
        };
        let seeded = seed_push_request(&db.pool, "pr-stale-allow").await;
        let behind = r#"{"status":"diverged","behind_by":2}"#;
        // (compare status, compare body, draft, gates_skipped)
        let cases: [(u16, &'static str, bool, bool); 5] = [
            (200, r#"{"status":"ahead","behind_by":0}"#, false, false),
            (200, behind, true, false),
            (200, behind, false, true),
            (500, r#"{"message":"boom"}"#, false, false),
            (404, r#"{"message":"Not Found"}"#, false, false),
        ];
        for (status, body, draft, skipped) in cases {
            let calls = Arc::new(Mutex::new(Vec::<String>::new()));
            let gh = spawn_compare_gh(status, body, calls.clone()).await;
            let mut r = seeded.clone();
            r.auto = false;
            r.decided_at = Some(Utc::now());
            r.draft = draft;
            r.gate_report = Some(if skipped {
                json!({"status": "skipped", "gates_skipped": true})
            } else {
                json!({"status": "passed"})
            });
            let res = ship(&gh, &r)
                .await
                .unwrap_or_else(|e| panic!("case {status} {draft} {skipped}: {e:?}"));
            assert_eq!(res.pr_number, 9);
            assert!(!calls.lock().expect("lock").is_empty());
        }
        db.close().await;
    }

    #[tokio::test]
    async fn create_commit_status_truncates_utf8_description_to_140_chars() {
        let posted = Arc::new(Mutex::new(Option::<serde_json::Value>::None));
        let posted_c = Arc::clone(&posted);
        let base_url = spawn_fake_gh(move |method, path, body| match (method, path) {
            ("POST", "/repos/acme/app/statuses/deadbeef") => {
                let parsed: serde_json::Value =
                    serde_json::from_str(body).expect("valid status JSON");
                *posted_c.lock().expect("lock") = Some(parsed);
                (201, r#"{"state":"success"}"#.into())
            }
            _ => (404, r#"{"message":"not found"}"#.into()),
        })
        .await;
        let gh = GitHub::with_base_url(base_url, "tok");
        let long_desc = "é".repeat(200);
        gh.create_commit_status(
            "acme",
            "app",
            "deadbeef",
            GATE_STATUS_CONTEXT,
            "success",
            &long_desc,
            None,
        )
        .await
        .expect("post status");

        let payload = posted.lock().expect("lock").clone().expect("posted");
        let desc = payload["description"].as_str().expect("description");
        assert_eq!(desc.chars().count(), 140);
        assert!(payload.get("target_url").is_none());
    }

    #[tokio::test]
    async fn ship_with_blobs_uploads_staged_lfs_before_branch_push_and_cleans_up() {
        use sha2::{Digest as _, Sha256};
        use vesper_core::blob::Store as BlobStore;
        use vesper_core::config::BLOB_LFS_STAGING_BUCKET;

        let asset_bytes = b"godot-tilemap-atlas-binary-content-1234567890".to_vec();
        let asset_oid = hex::encode(Sha256::digest(&asset_bytes));
        let asset_size = asset_bytes.len() as u64;
        let req_id = Uuid::new_v4();
        let blob_key = format!("{req_id}/{asset_oid}");

        let tmp = tempfile::tempdir().expect("tempdir");
        let blobs = BlobStore::with_dir(
            tmp.path().join("blobs"),
            vec![BLOB_LFS_STAGING_BUCKET.to_string()],
        );
        blobs.ensure_buckets().await.expect("ensure buckets");
        blobs
            .put(
                BLOB_LFS_STAGING_BUCKET,
                &blob_key,
                std::io::Cursor::new(asset_bytes.clone()),
                asset_size,
                "application/octet-stream",
            )
            .await
            .expect("stage lfs blob");

        let events = Arc::new(Mutex::new(Vec::<String>::new()));
        let events_c = Arc::clone(&events);
        let oid_c = asset_oid.clone();
        let uploaded_body = Arc::new(Mutex::new(Vec::<u8>::new()));
        let uploaded_body_c = Arc::clone(&uploaded_body);
        let base_url_slot = Arc::new(Mutex::new(String::new()));
        let base_url_slot_c = Arc::clone(&base_url_slot);

        let base_url = spawn_fake_gh(move |method, path, body| {
            events_c.lock().unwrap().push(format!("{method} {path}"));
            let base = base_url_slot_c.lock().unwrap().clone();
            if method == "POST" && path == "/acme/game.git/info/lfs/objects/batch" {
                let parsed: serde_json::Value = serde_json::from_str(body).unwrap();
                assert_eq!(parsed["operation"], "upload");
                let resp = json!({
                    "transfer": "basic",
                    "objects": [{
                        "oid": oid_c,
                        "size": asset_size,
                        "actions": {
                            "upload": {
                                "href": format!("{base}/lfs-upload/{oid_c}"),
                                "header": { "X-Upload-Token": "upload-ok" }
                            },
                            "verify": {
                                "href": format!("{base}/lfs-verify"),
                                "header": { "X-Verify-Token": "verify-ok" }
                            }
                        }
                    }]
                });
                return (200, resp.to_string());
            }
            if method == "PUT" && path == format!("/lfs-upload/{oid_c}") {
                *uploaded_body_c.lock().unwrap() = body.as_bytes().to_vec();
                return (200, String::new());
            }
            if method == "POST" && path == "/lfs-verify" {
                return (200, String::new());
            }
            if method == "GET" && path == "/repos/acme/game/git/ref/heads/feat/assets" {
                return (404, r#"{"message":"Not Found"}"#.into());
            }
            if method == "POST" && path == "/repos/acme/game/git/refs" {
                return (201, r#"{"ref":"refs/heads/feat/assets"}"#.into());
            }
            if method == "GET" && path.starts_with("/repos/acme/game/pulls?") {
                return (200, "[]".into());
            }
            if method == "POST" && path == "/repos/acme/game/pulls" {
                return (
                    201,
                    r#"{"number":7,"node_id":"PR_7","html_url":"https://github.com/acme/game/pull/7","title":"Add hero sprite","body":"","draft":false,"state":"open"}"#.into(),
                );
            }
            if method == "DELETE" && path.starts_with("/repos/acme/game/git/refs/") {
                return (204, String::new());
            }
            (404, format!(r#"{{"message":"unexpected {method} {path}"}}"#))
        })
        .await;
        *base_url_slot.lock().unwrap() = base_url.clone();

        let gh = GitHub::with_base_url(base_url, "tok");
        let req = vesper_db::models::PushRequest {
            id: req_id,
            workspace_id: Uuid::new_v4(),
            user_id: Uuid::new_v4(),
            chat_id: Uuid::new_v4(),
            run_id: None,
            persona_id: None,
            agent_id: Uuid::new_v4(),
            repo_url: "https://github.com/acme/game.git".into(),
            branch: "feat/assets".into(),
            base_branch: Some("main".into()),
            base_sha: Some("1".repeat(40)),
            head_sha: Some("2".repeat(40)),
            staging_ref: Some(staging_branch(req_id)),
            commits: json!([]),
            files: json!([]),
            title: "Add hero sprite".into(),
            body: String::new(),
            draft: false,
            state: "pushing".into(),
            auto: false,
            pr_url: None,
            pr_number: None,
            error: None,
            created_at: Utc::now(),
            decided_at: Some(Utc::now()),
            turn_id: None,
            message_id: None,
            pr_state: None,
            pr_synced_at: None,
            gate_report: Some(json!({"status": "skipped", "gates_skipped": true})),
            lfs_objects: json!([{
                "oid": asset_oid,
                "size": asset_size,
                "path": "assets/hero.png",
                "blob_key": blob_key
            }]),
        };

        // Before approval, zero LFS uploads have occurred and staged blob exists.
        assert!(events.lock().unwrap().is_empty());
        assert!(blobs.get(BLOB_LFS_STAGING_BUCKET, &blob_key).await.is_ok());

        // Ship uploads LFS batch + PUT + verify BEFORE creating the branch ref, then cleans up lfs-staging.
        let res = ship_with_blobs(&gh, Some(&blobs), &req)
            .await
            .expect("ship with lfs");
        assert_eq!(res.pr_number, 7);
        assert_eq!(*uploaded_body.lock().unwrap(), asset_bytes);

        let log = events.lock().unwrap().clone();
        let pos_batch = log
            .iter()
            .position(|e| e == "POST /acme/game.git/info/lfs/objects/batch")
            .expect("batch called");
        let pos_put = log
            .iter()
            .position(|e| e == &format!("PUT /lfs-upload/{asset_oid}"))
            .expect("put called");
        let pos_verify = log
            .iter()
            .position(|e| e == "POST /lfs-verify")
            .expect("verify called");
        let pos_ref = log
            .iter()
            .position(|e| e == "POST /repos/acme/game/git/refs")
            .expect("branch ref created");
        assert!(pos_batch < pos_put && pos_put < pos_verify && pos_verify < pos_ref);

        // Staged LFS blob must be cleaned up after ship.
        assert!(blobs.get(BLOB_LFS_STAGING_BUCKET, &blob_key).await.is_err());

        // Decline path deletes staged LFS blob without calling upload.
        blobs
            .put(
                BLOB_LFS_STAGING_BUCKET,
                &blob_key,
                std::io::Cursor::new(asset_bytes),
                asset_size,
                "application/octet-stream",
            )
            .await
            .expect("re-stage blob");
        let count_before = events.lock().unwrap().len();
        discard_with_blobs(&gh, Some(&blobs), &req).await;
        assert!(blobs.get(BLOB_LFS_STAGING_BUCKET, &blob_key).await.is_err());
        let after_events = &events.lock().unwrap()[count_before..];
        assert!(
            !after_events.iter().any(|e| e.contains("info/lfs")),
            "decline must never upload LFS blobs"
        );
    }
}
