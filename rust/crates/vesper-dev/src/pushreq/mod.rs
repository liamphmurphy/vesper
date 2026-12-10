//! Port of `server/internal/pushreq`.
//!
//! GitHub REST/GraphQL shipping for push requests, draft PR promotion,
//! checkpoint ref naming, and checkpoint containment verification & cleanup.

pub mod checkpoints;
pub mod github;
pub mod refs;
pub mod ship;

pub use checkpoints::{
    CheckpointTarget, checkpoint_contained, cleanup_chat_checkpoints,
    cleanup_chat_checkpoints_at_pr, cleanup_checkpoints, commit_contained_in_pr,
};
pub use github::{
    CompareCommit, CompareFile, CompareResult, DEFAULT_BASE_URL, GitHub, PullRequest, PushReqError,
    https_url, parse_pr_url, parse_repo,
};
pub use refs::{CHECKPOINT_REF_PREFIX, LEGACY_CHECKPOINT_PREFIX, checkpoint_refs};
pub use ship::{
    Commit, INTERRUPTED_ERROR, STAGING_PREFIX, ShipResult, discard, ensure_draft_pr,
    fail_interrupted, finish, ship, staging_branch,
};

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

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
                    let mut buf = vec![0u8; 16384];
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    let raw = String::from_utf8_lossy(&buf[..n]);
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
}
