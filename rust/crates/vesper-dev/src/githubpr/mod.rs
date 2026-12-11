//! Port of `server/internal/githubpr`.
//!
//! GitHub PR review requests, authored PR approval syncing, CI rollup and
//! merging, local PR review workbench storage, 4-angle static pre-review,
//! deterministic review guide, and GitHub workbench REST/GraphQL operations.

pub mod approvals;
pub mod ci_merge;
pub mod guide;
pub mod prereview;
pub mod review_requests;
pub mod review_store;
pub mod workbench;

pub use approvals::{ApprovalSyncer, Approved, Revealer};
pub use ci_merge::{
    CI_STATE_FAILING, CI_STATE_NONE, CI_STATE_PASSING, CI_STATE_PENDING, MERGE_METHOD_MERGE,
    MERGE_METHOD_REBASE, MERGE_METHOD_SQUASH, MergeInput, MergeResult, PRCISummary, PRCommitStatus,
    summarize_ci,
};
pub use guide::{
    FileView, GUIDE_CATEGORY_CODE, GUIDE_CATEGORY_CONFIG, GUIDE_CATEGORY_DOCS,
    GUIDE_CATEGORY_MECHANICAL, GUIDE_CATEGORY_TEST, GUIDE_RISK_HIGH, GUIDE_RISK_LOW,
    GUIDE_RISK_MEDIUM, GUIDE_VIEW_CHANGED, GUIDE_VIEW_UNVIEWED, GUIDE_VIEW_VIEWED, GuideEvidence,
    GuideFile, GuideStop, GuideSummary, ReviewGuide, build_review_guide, patch_hash,
};
pub use prereview::{
    DEFAULT_PRE_REVIEW_ANGLES, PreReviewFinding, PreReviewResult, run_parallel_pre_review,
};
pub use review_requests::{
    DEFAULT_BASE_URL, DEFAULT_TTL, Feed, GitHubPrError, ReviewRequest, Service,
};
pub use review_store::{
    ActiveReviewState, AddCommentInput, DraftReviewInput, PRReviewCommentRecord, PRReviewRecord,
    PreReviewRunRecord, ProposeReviewInput, UpdateCommentInput, WorkbenchStore,
};
pub use workbench::{
    CheckRunLog, PRCheckRun, PRCommit, PRDetail, PRFile, PRFileContent, PRReviewCommentItem,
    PRReviewSummary, PRReviewThreadItem, SubmitReviewComment, SubmitReviewInput, SubmittedReview,
    WorkbenchFeed, WorkbenchPRItem, sanitize_and_cap_log, validate_git_ref,
    validate_repo_file_path,
};

/// Decodes JSON `null` as the type's default, as Go's decoder does: GitHub
/// sends `null` for objects the token can't see (e.g. a PR in a repository it
/// lost access to), and `#[serde(default)]` alone only covers missing keys.
pub(crate) fn null_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + serde::Deserialize<'de>,
{
    Ok(<Option<T> as serde::Deserialize>::deserialize(d)?.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use chrono::Utc;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;
    use uuid::Uuid;

    use super::*;

    async fn spawn_mock_github(
        handler: impl Fn(&str, &str, &str) -> (u16, String) + Send + Sync + 'static,
    ) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let handler = Arc::new(handler);
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let handler = Arc::clone(&handler);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 32768];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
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
                    let _ = stream.write_all(resp.as_bytes()).await;
                });
            }
        });
        format!("http://{addr}")
    }

    #[test]
    fn summarize_ci_rollup() {
        let empty = summarize_ci(&[], &[]);
        assert_eq!(empty.state, CI_STATE_NONE);

        let passing = summarize_ci(
            &[
                PRCheckRun {
                    status: "completed".into(),
                    conclusion: "success".into(),
                    ..Default::default()
                },
                PRCheckRun {
                    status: "completed".into(),
                    conclusion: "skipped".into(),
                    ..Default::default()
                },
            ],
            &[PRCommitStatus {
                context: "vercel".into(),
                state: "success".into(),
                ..Default::default()
            }],
        );
        assert_eq!(passing.state, CI_STATE_PASSING);
        assert_eq!(passing.passing, 2);
        assert_eq!(passing.skipped, 1);

        let failing = summarize_ci(
            &[PRCheckRun {
                status: "completed".into(),
                conclusion: "cancelled".into(),
                ..Default::default()
            }],
            &[],
        );
        assert_eq!(failing.state, CI_STATE_FAILING);
    }

    #[test]
    fn build_review_guide_ranks_migration_and_auth_and_skips_mechanical() {
        let detail = PRDetail {
            head_sha: "abc".into(),
            files: vec![
                PRFile {
                    filename: "Cargo.lock".into(),
                    status: "modified".into(),
                    additions: 100,
                    deletions: 50,
                    patch: "@@ -1,2 +1,2 @@\n-old\n+new".into(),
                    ..Default::default()
                },
                PRFile {
                    filename: "migrations/001_drop.sql".into(),
                    status: "added".into(),
                    additions: 2,
                    patch:
                        "@@ -0,0 +1,2 @@\n+DROP TABLE legacy;\n+ALTER TABLE users ADD COLUMN x int;"
                            .into(),
                    ..Default::default()
                },
                PRFile {
                    filename: "internal/auth/tokens.go".into(),
                    status: "modified".into(),
                    additions: 2,
                    patch: "@@ -10,1 +10,2 @@\n func verify() {\n+\tgo func() {}()\n".into(),
                    ..Default::default()
                },
            ],
            check_runs: vec![PRCheckRun {
                name: "ci/test".into(),
                status: "completed".into(),
                conclusion: "failure".into(),
                ..Default::default()
            }],
            ..Default::default()
        };

        let mut views = HashMap::new();
        views.insert(
            "internal/auth/tokens.go".to_owned(),
            FileView {
                path: "internal/auth/tokens.go".to_owned(),
                patch_hash: patch_hash(&detail.files[2]),
                viewed_at: Utc::now(),
            },
        );

        let guide = build_review_guide(&detail, &[], &views);
        assert_eq!(guide.summary.mechanical, 1);
        assert_eq!(guide.summary.viewed, 1);
        assert_eq!(guide.summary.failing_checks, vec!["ci/test"]);
        assert_eq!(guide.stops.len(), 2);
        assert_eq!(guide.stops[0].level, GUIDE_RISK_HIGH);
        assert!(guide.stops.iter().all(|s| s.path != "Cargo.lock"));
    }

    #[test]
    fn sanitize_and_cap_log_strips_ansi_and_caps() {
        let raw = "\x1b[31mERROR\x1b[0m\r\nline2\r\n";
        let (clean, trunc) = sanitize_and_cap_log(raw, 1024);
        assert_eq!(clean, "ERROR\nline2\n");
        assert!(!trunc);

        let big = "a".repeat(200);
        let (capped, trunc) = sanitize_and_cap_log(&big, 50);
        assert!(trunc);
        assert!(capped.len() <= 50);
    }

    #[tokio::test]
    async fn service_review_requests_approved_and_merge_pr() {
        let base_url = spawn_mock_github(|method, path, body| match (method, path) {
            ("POST", "/graphql") if body.contains("ReviewRequests") => (
                200,
                r#"{"data":{"viewer":{"login":"liam"},"search":{"nodes":[{"number":42,"title":"Fix bug","url":"https://github.com/acme/vesper/pull/42","isDraft":false,"additions":10,"deletions":2,"createdAt":"2026-01-01T00:00:00Z","updatedAt":"2026-01-02T00:00:00Z","repository":{"nameWithOwner":"acme/vesper"},"author":{"login":"alice","avatarUrl":""},"reviewRequests":{"nodes":[{"requestedReviewer":{"__typename":"User","login":"liam"}}]}}]}}}"#.into(),
            ),
            ("POST", "/graphql") if body.contains("Authored") => (
                200,
                r#"{"data":{"search":{"nodes":[{"number":9,"title":"Ready PR","url":"https://github.com/acme/vesper/pull/9","isDraft":false,"repository":{"nameWithOwner":"acme/vesper"},"latestOpinionatedReviews":{"nodes":[{"state":"APPROVED","submittedAt":"2026-01-03T00:00:00Z","author":{"login":"bob"}}]}}]}}}"#.into(),
            ),
            ("PUT", p) if p.ends_with("/pulls/9/merge") => (
                200,
                r#"{"merged":true,"sha":"deadbeef","message":"Pull Request successfully merged"}"#.into(),
            ),
            _ => (404, r#"{"message":"not found"}"#.into()),
        })
        .await;

        let svc = Service::new(base_url);
        let feed = svc
            .list_review_requests(Uuid::new_v4(), "tok", true)
            .await
            .expect("review requests");
        assert_eq!(feed.viewer_login, "liam");
        assert_eq!(feed.items.len(), 1);
        assert!(feed.items[0].direct);

        let approved = svc.list_approved("tok").await.expect("approved");
        assert_eq!(approved.len(), 1);
        assert_eq!(approved[0].approver, "bob");

        let merged = svc
            .merge_pr(
                "tok",
                "acme",
                "vesper",
                9,
                MergeInput {
                    method: MERGE_METHOD_SQUASH.into(),
                    expected_head_sha: "abc1234".into(),
                    ..Default::default()
                },
            )
            .await
            .expect("merge");
        assert!(merged.merged);
        assert_eq!(merged.method, "squash");
    }

    #[tokio::test]
    async fn merge_pr_enforces_ci_and_vesper_gates_unless_allow_non_green() {
        let merge_puts = Arc::new(AtomicUsize::new(0));
        let merge_puts_c = Arc::clone(&merge_puts);
        let base_url = spawn_mock_github(move |method, path, _body| match (method, path) {
            ("GET", p) if p.contains("/commits/sha_gate_fail/check-runs") => (
                200,
                r#"{"total_count":1,"check_runs":[{"id":1,"name":"ci/build","status":"completed","conclusion":"success","html_url":"https://github.com/acme/vesper/runs/1"}]}"#
                    .into(),
            ),
            ("GET", p) if p.contains("/commits/sha_gate_fail/status") => (
                200,
                r#"{"statuses":[{"context":"vesper/gates","state":"failure","description":"PR quality gates failed"}]}"#
                    .into(),
            ),
            ("GET", p) if p.contains("/commits/sha_check_fail/check-runs") => (
                200,
                r#"{"total_count":1,"check_runs":[{"id":2,"name":"ci/test","status":"completed","conclusion":"failure","html_url":"https://github.com/acme/vesper/runs/2"}]}"#
                    .into(),
            ),
            ("GET", p) if p.contains("/commits/sha_check_fail/status") => (
                200,
                r#"{"statuses":[{"context":"vesper/gates","state":"success","description":"PR quality gates passed"}]}"#
                    .into(),
            ),
            ("GET", p) if p.contains("/commits/sha_pending/check-runs") => (
                200,
                r#"{"total_count":1,"check_runs":[{"id":3,"name":"ci/lint","status":"in_progress","conclusion":"","html_url":"https://github.com/acme/vesper/runs/3"}]}"#
                    .into(),
            ),
            ("GET", p) if p.contains("/commits/sha_pending/status") => (
                200,
                r#"{"statuses":[{"context":"vesper/gates","state":"pending","description":"Running PR quality gates"}]}"#
                    .into(),
            ),
            ("GET", p) if p.contains("/commits/sha_all_green/check-runs") => (
                200,
                r#"{"total_count":1,"check_runs":[{"id":4,"name":"ci/test","status":"completed","conclusion":"success","html_url":"https://github.com/acme/vesper/runs/4"}]}"#
                    .into(),
            ),
            ("GET", p) if p.contains("/commits/sha_all_green/status") => (
                200,
                r#"{"statuses":[{"context":"vesper/gates","state":"success","description":"PR quality gates passed"}]}"#
                    .into(),
            ),
            ("PUT", p) if p.ends_with("/pulls/9/merge") => {
                merge_puts_c.fetch_add(1, Ordering::SeqCst);
                (
                    200,
                    r#"{"merged":true,"sha":"deadbeef","message":"Pull Request successfully merged"}"#
                        .into(),
                )
            }
            _ => (404, r#"{"message":"not found"}"#.into()),
        })
        .await;

        let svc = Service::new(base_url);

        // 1. Failing vesper/gates commit status blocks merge without calling PUT /merge.
        let err = svc
            .merge_pr(
                "tok",
                "acme",
                "vesper",
                9,
                MergeInput {
                    method: MERGE_METHOD_SQUASH.into(),
                    expected_head_sha: "sha_gate_fail".into(),
                    allow_non_green: false,
                    ..Default::default()
                },
            )
            .await
            .expect_err("failing vesper/gates status must block merge");
        assert!(
            matches!(err, GitHubPrError::App(_)),
            "expected AppError conflict, got {err:?}"
        );
        assert!(
            err.to_string().contains(
                "cannot merge while CI or vesper/gates is failing (1 failing of 2 checks)"
            )
        );
        assert_eq!(merge_puts.load(Ordering::SeqCst), 0);

        // 2. Failing check-run blocks merge without calling PUT /merge.
        let err = svc
            .merge_pr(
                "tok",
                "acme",
                "vesper",
                9,
                MergeInput {
                    method: MERGE_METHOD_SQUASH.into(),
                    expected_head_sha: "sha_check_fail".into(),
                    allow_non_green: false,
                    ..Default::default()
                },
            )
            .await
            .expect_err("failing check-run must block merge");
        assert!(matches!(err, GitHubPrError::App(_)));
        assert!(
            err.to_string().contains(
                "cannot merge while CI or vesper/gates is failing (1 failing of 2 checks)"
            )
        );
        assert_eq!(merge_puts.load(Ordering::SeqCst), 0);

        // 3. Pending check-run / commit status blocks merge without calling PUT /merge.
        let err = svc
            .merge_pr(
                "tok",
                "acme",
                "vesper",
                9,
                MergeInput {
                    method: MERGE_METHOD_SQUASH.into(),
                    expected_head_sha: "sha_pending".into(),
                    allow_non_green: false,
                    ..Default::default()
                },
            )
            .await
            .expect_err("pending CI/gates must block merge");
        assert!(matches!(err, GitHubPrError::App(_)));
        assert!(err.to_string().contains(
            "cannot merge while CI or vesper/gates is still pending (2 pending of 2 checks)"
        ));
        assert_eq!(merge_puts.load(Ordering::SeqCst), 0);

        // 4. allow_non_green = true overrides failing status and merges.
        let overridden = svc
            .merge_pr(
                "tok",
                "acme",
                "vesper",
                9,
                MergeInput {
                    method: MERGE_METHOD_SQUASH.into(),
                    expected_head_sha: "sha_gate_fail".into(),
                    allow_non_green: true,
                    ..Default::default()
                },
            )
            .await
            .expect("override merge");
        assert!(overridden.merged);
        assert_eq!(merge_puts.load(Ordering::SeqCst), 1);

        // 5. Green check-runs + green vesper/gates status merges with allow_non_green = false.
        let green = svc
            .merge_pr(
                "tok",
                "acme",
                "vesper",
                9,
                MergeInput {
                    method: MERGE_METHOD_REBASE.into(),
                    expected_head_sha: "sha_all_green".into(),
                    allow_non_green: false,
                    ..Default::default()
                },
            )
            .await
            .expect("green merge");
        assert!(green.merged);
        assert_eq!(green.method, "rebase");
        assert_eq!(merge_puts.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn workbench_store_and_prereview_db_lifecycle() {
        let db = match vesper_db::testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("testdb: {e}"),
        };

        let ws_id: Uuid = sqlx::query_scalar(
            "INSERT INTO workspaces (slug, name) VALUES ('ghpr-test', 'GHPR Test') RETURNING id",
        )
        .fetch_one(&db.pool)
        .await
        .expect("ws");
        let user_id: Uuid = sqlx::query_scalar(
            "INSERT INTO users (workspace_id, name, email, initials, password_hash) VALUES ($1, 'Liam', 'liam@example.com', 'L', 'x') RETURNING id",
        )
        .bind(ws_id)
        .fetch_one(&db.pool)
        .await
        .expect("user");

        let st = WorkbenchStore::new(db.pool.clone());

        // File views roundtrip.
        st.set_file_viewed(ws_id, user_id, "Acme", "Vesper", 10, "a.go", "hash1", true)
            .await
            .expect("set viewed");
        let views = st
            .list_file_views(ws_id, user_id, "acme", "vesper", 10)
            .await
            .expect("list views");
        assert_eq!(views["a.go"].patch_hash, "hash1");

        // Run parallel pre-review against a diff with a security + correctness issue.
        let detail = PRDetail {
            owner: "acme".into(),
            repo: "vesper".into(),
            repository: "acme/vesper".into(),
            number: 10,
            title: "Test PR".into(),
            url: "https://github.com/acme/vesper/pull/10".into(),
            head_sha: "1111111".into(),
            base_sha: "0000000".into(),
            files: vec![PRFile {
                filename: "server/handler.go".into(),
                status: "modified".into(),
                patch: "@@ -1,1 +1,4 @@\n package handler\n+func run() {\n+\t_ = doWork()\n+\tq := fmt.Sprintf(\"SELECT * FROM users WHERE id = %s\", id)\n+}\n".into(),
                ..Default::default()
            }],
            ..Default::default()
        };

        let pre = run_parallel_pre_review(&st, ws_id, user_id, &detail, &[])
            .await
            .expect("prereview");
        assert!(!pre.findings.is_empty());
        assert!(!pre.comments.is_empty());
        assert_eq!(pre.run.status, "completed");

        // Promote first suggestion, update it, claim & submit review.
        let first_id = pre.comments[0].id;
        let promoted = st
            .promote_suggestion(ws_id, user_id, first_id, "Please fix SQL injection")
            .await
            .expect("promote");
        assert_eq!(promoted.status, "promoted");

        let (claimed, prior, _) = st
            .claim_review_for_submit(ws_id, user_id, pre.review.id)
            .await
            .expect("claim");
        assert_eq!(claimed.status, "submitting");
        assert_eq!(prior, "draft");

        let submitted = st
            .mark_review_submitted(pre.review.id, &[first_id])
            .await
            .expect("mark submitted");
        assert_eq!(submitted.status, "submitted");

        let statuses = st
            .local_review_statuses(ws_id, user_id)
            .await
            .expect("statuses");
        assert_eq!(
            statuses.get("acme/vesper#10").map(String::as_str),
            Some("submitted")
        );

        db.close().await;
    }
}
