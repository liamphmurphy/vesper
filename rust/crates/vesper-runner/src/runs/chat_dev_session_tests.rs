//! Port of `chat_dev_session_test.go`, plus DB tests of the Step Into Run
//! operations and the queries they run.

use uuid::Uuid;
use vesper_db::testdb;

use super::*;
use crate::runs::chat::{ChatInput, ChatMessageInput};

#[test]
fn parse_git_numstat_and_status_orders_and_classifies() {
    let numstat = "8\t2\tserver/internal/runner/microvm_pool.go\n3\t1\tserver/internal/runner/microvm_pool_test.go\n";
    let porcelain = " M server/internal/runner/microvm_pool.go\n M server/internal/runner/microvm_pool_test.go\n?? notes.tmp\n?? .vesper-run/internal.json\n";
    let files = parse_git_numstat_and_status(numstat, porcelain);
    assert_eq!(files.len(), 3, "{files:?}");
    assert_eq!(files[0].path, "server/internal/runner/microvm_pool.go");
    assert_eq!((files[0].additions, files[0].deletions), (8, 2));
    assert_eq!(files[0].status, "modified");
    assert_eq!(files[2].path, "notes.tmp");
    assert_eq!(files[2].status, "untracked");
}

#[test]
fn parse_git_numstat_and_status_renames_binaries_and_statuses() {
    let numstat = "-\t-\timg.png\n1\t1\ta.txt\n2\t0\ta.txt\nbad line\n";
    let porcelain = "A  added.txt\n D gone.txt\nR  old.txt -> \"new name.txt\"\n";
    let files = parse_git_numstat_and_status(numstat, porcelain);
    let got: Vec<(&str, i64, i64, &str)> = files
        .iter()
        .map(|f| (f.path.as_str(), f.additions, f.deletions, f.status.as_str()))
        .collect();
    assert_eq!(
        got,
        vec![
            ("img.png", 0, 0, "modified"),
            ("a.txt", 3, 1, "modified"),
            ("added.txt", 0, 0, "added"),
            ("gone.txt", 0, 0, "deleted"),
            ("new name.txt", 0, 0, "modified"),
        ]
    );
}

#[test]
fn format_human_edits_handoff_lists_edits_and_diff() {
    let files = vec![DevSessionEditedFile {
        path: "server/internal/runner/microvm_pool.go".into(),
        additions: 8,
        deletions: 2,
        status: "modified".into(),
    }];
    let out = format_human_edits_handoff(
        "8f31c2a99999",
        &files,
        "+vm.leaseOwner = \"\"",
        "Run -race tests next.",
        true,
    );
    for want in [
        "base 8f31c2a",
        "Manual edits synced (1 files, +8 −2)",
        "sync_workspace_edits",
        "Run -race tests next.",
        "run_pr_gates",
        "```diff",
    ] {
        assert!(out.contains(want), "handoff missing {want:?}:\n{out}");
    }
    let none = format_human_edits_handoff("", &[], "", "", false);
    assert_eq!(
        none,
        "[Handed back from Step Into Run (/dev)]\nNo uncommitted file edits were made in `/dev`."
    );
}

#[test]
fn parse_dev_session_edited_files_is_lenient() {
    assert!(parse_dev_session_edited_files(&Value::Null).is_empty());
    assert!(parse_dev_session_edited_files(&json!("x")).is_empty());
    let got = parse_dev_session_edited_files(
        &json!([{"path":"a","additions":1,"deletions":2,"status":"added"}]),
    );
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].status, "added");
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

impl Env {
    async fn start(&self, body: &str) -> ChatSession {
        self.svc
            .start_chat(
                self.ws,
                self.user,
                ChatInput {
                    message: Some(ChatMessageInput {
                        body: body.to_owned(),
                        ..ChatMessageInput::default()
                    }),
                    ..ChatInput::default()
                },
            )
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn dev_session_attach_hand_back_and_detach() {
    let Some(e) = env().await else { return };
    let chat = e.start("fix the flaky test").await;
    let p = &e.svc.pool;

    // A repository and a code review the session resolves its target from.
    sqlx::query(
        "INSERT INTO chat_repositories (chat_id, repo_url, directory) VALUES ($1, 'https://example.com/r.git', 'r')",
    )
    .bind(chat.id)
    .execute(p)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO chat_code_reviews (chat_id, repo_url, branch, head_sha, dirty, live)
         VALUES ($1, 'https://example.com/r.git', 'feat', 'abc', true, false)",
    )
    .bind(chat.id)
    .execute(p)
    .await
    .unwrap();

    // No row yet: a stopped placeholder.
    let v = e
        .svc
        .get_chat_dev_session(e.ws, e.user, chat.id)
        .await
        .unwrap();
    assert!(!v.has_row);
    assert!(v.available);
    assert_eq!(v.session.state, "stopped");
    assert_eq!(v.session.repo_url, "https://example.com/r.git");
    assert_eq!(v.session.repo_dir, "r");
    assert_eq!(v.session.branch, "feat");

    // Handing back before attaching conflicts.
    let err = e
        .svc
        .hand_back_chat_dev_session(e.ws, e.user, chat.id, HandBackInput::default())
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::Conflict { .. }), "{err:?}");

    // Attaching stops the running turn and queues the attach.
    let v = e
        .svc
        .attach_chat_dev_session(e.ws, e.user, chat.id, "")
        .await
        .unwrap();
    assert!(v.has_row && v.available);
    assert_eq!(v.session.state, "attaching");
    assert_eq!(v.session.action.as_deref(), Some("attach"));
    assert_eq!(v.session.repo_dir, "r");
    assert_eq!(v.session.branch, "feat");
    assert_eq!(v.session.run_id, chat.current_run_id);

    let v = e
        .svc
        .get_chat_dev_session(e.ws, e.user, chat.id)
        .await
        .unwrap();
    assert!(v.has_row);
    assert_eq!(v.session.state, "attaching");

    // A too-long note is invalid.
    let err = e
        .svc
        .hand_back_chat_dev_session(
            e.ws,
            e.user,
            chat.id,
            HandBackInput {
                message: "x".repeat(8001),
                ..HandBackInput::default()
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::Invalid { .. }), "{err:?}");

    let v = e
        .svc
        .hand_back_chat_dev_session(
            e.ws,
            e.user,
            chat.id,
            HandBackInput {
                message: "  look at this  ".into(),
                revert: false,
                run_gates: true,
            },
        )
        .await
        .unwrap();
    assert_eq!(v.session.state, "handing_back");
    assert_eq!(v.session.action.as_deref(), Some("hand_back"));
    assert_eq!(
        v.session.action_payload,
        json!({"message": "look at this", "run_gates": true})
    );

    let v = e
        .svc
        .hand_back_chat_dev_session(
            e.ws,
            e.user,
            chat.id,
            HandBackInput {
                revert: true,
                ..HandBackInput::default()
            },
        )
        .await
        .unwrap_err();
    // `handing_back` is not attached: reverting must wait.
    assert!(matches!(v, AppError::Conflict { .. }), "{v:?}");

    let v = e
        .svc
        .detach_chat_dev_session(e.ws, e.user, chat.id)
        .await
        .unwrap();
    assert_eq!(v.session.state, "stopped");
    assert_eq!(v.session.action.as_deref(), Some("detach"));

    // Someone else's chat reads as not found.
    let err = e
        .svc
        .get_chat_dev_session(e.ws, Uuid::new_v4(), chat.id)
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::NotFound), "{err:?}");
}

#[tokio::test]
async fn dev_session_revert_and_detach_without_row() {
    let Some(e) = env().await else { return };
    let chat = e.start("hello").await;
    let v = e
        .svc
        .detach_chat_dev_session(e.ws, e.user, chat.id)
        .await
        .unwrap();
    assert!(!v.has_row);
    assert_eq!(v.session.state, "stopped");

    e.svc
        .attach_chat_dev_session(e.ws, e.user, chat.id, "")
        .await
        .unwrap();
    let v = e
        .svc
        .hand_back_chat_dev_session(
            e.ws,
            e.user,
            chat.id,
            HandBackInput {
                revert: true,
                ..HandBackInput::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(v.session.action.as_deref(), Some("revert"));
    assert_eq!(v.session.action_payload, json!({}));
}
