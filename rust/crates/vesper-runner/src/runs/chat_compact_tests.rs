//! Port of `TestCompactChatManualAndAutoRollover`,
//! `TestCompactPreservesPinnedMessagesAndDefaultAutoRollover` and
//! `TestWorkspaceDefaultAutoRolloverPrecedenceAndBehavior`
//! (`chat_compact_fork_test.go`), plus the git brief's limits.

use serde_json::json;
use vesper_db::testdb;

use super::*;
use crate::runs::chat::{ChatInput, ChatMessageInput, ChatPatchInput};
use crate::runs::handoff::COMPACT_LEAD;
use crate::store::code_review::{UpsertChatCodeReviewParams, upsert_chat_code_review};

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
    async fn start(&self, title: &str) -> ChatSession {
        self.svc
            .start_chat(
                self.ws,
                self.user,
                ChatInput {
                    title: title.into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap()
    }

    async fn post(&self, id: Uuid, body: &str) {
        self.svc
            .post_chat_message(
                self.ws,
                self.user,
                id,
                ChatMessageInput {
                    body: body.into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
    }

    async fn chat(&self, id: Uuid) -> ChatSession {
        qc::get_chat_session(&self.svc.pool, id, self.ws)
            .await
            .unwrap()
            .unwrap()
    }

    async fn run(&self, id: Uuid) -> crate::store::models::Run {
        q::get_run(&self.svc.pool, id, self.ws)
            .await
            .unwrap()
            .unwrap()
    }

    async fn last_prompt(&self, run: Uuid) -> String {
        let turns = q::list_turns(&self.svc.pool, run).await.unwrap();
        turns.last().unwrap().input_message.clone()
    }

    /// Stands in for the runner finishing the chat's turn: its turns end,
    /// the segment waits for the person and the chat takes `state`.
    async fn end_turn(&self, id: Uuid, state: &str) {
        let run = self.chat(id).await.current_run_id.unwrap();
        qc::finish_unfinished_chat_turns(&self.svc.pool, run)
            .await
            .unwrap();
        q::set_run_state(&self.svc.pool, run, "waiting", None, None)
            .await
            .unwrap()
            .unwrap();
        qc::set_chat_run_state(&self.svc.pool, id, Some(run), state)
            .await
            .unwrap()
            .unwrap();
    }

    /// Stands in for the runner saving the harness session and context size.
    async fn set_session(&self, run: Uuid, session: &str, tokens: i64) {
        runner::set_run_session(&self.svc.pool, run, Some(session))
            .await
            .unwrap();
        runner::set_run_context_tokens(&self.svc.pool, run, tokens)
            .await
            .unwrap();
    }
}

fn is_conflict(e: &AppError) -> bool {
    matches!(e, AppError::Conflict { .. })
}

#[tokio::test]
async fn compact_chat_manual_and_auto_rollover() {
    let Some(mut e) = env().await else { return };
    let chat = e.start("Compactable chat").await;
    // An empty chat can't be compacted yet.
    assert!(e.svc.compact_chat(e.ws, e.user, chat.id, "").await.is_err());

    // A running chat refuses /compact.
    e.post(chat.id, "Investigate auth bug").await;
    let err = e
        .svc
        .compact_chat(e.ws, e.user, chat.id, "keep auth")
        .await
        .unwrap_err();
    assert!(is_conflict(&err), "{err:?}");

    let run_id = e.chat(chat.id).await.current_run_id.unwrap();
    e.set_session(run_id, "harness-sess-1", 95_000).await;
    e.end_turn(chat.id, "idle").await;
    let sha = "abc1234567890abcdef";
    upsert_chat_code_review(
        &e.svc.pool,
        &UpsertChatCodeReviewParams {
            chat_id: chat.id,
            repo_url: "https://github.com/acme/repo".into(),
            branch: Some("feat/auth-fix".into()),
            head_sha: Some(sha.into()),
            files: json!([{"path": "server/auth.go", "status": "modified"}]),
            commits: json!([{"sha": sha, "subject": "tighten token check"}]),
            dirty: true,
            tree: Some(json!([])),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    // A manual /compact clears the CLI session and context size but keeps the run.
    let compacted = e
        .svc
        .compact_chat(e.ws, e.user, chat.id, "preserve auth invariants")
        .await
        .unwrap();
    assert!(compacted.compact_pending);
    assert_eq!(compacted.compact_focus, "preserve auth invariants");
    assert_eq!(compacted.current_run_id, Some(run_id));
    let run = e.run(run_id).await;
    assert_eq!(run.harness_session_id, None);
    assert_eq!(run.context_tokens, 0);

    // The next message gets the compacted prompt with focus and git brief.
    e.post(chat.id, "Now add tests").await;
    let c2 = e.chat(chat.id).await;
    assert_eq!(c2.current_run_id, Some(run_id));
    assert!(!c2.compact_pending);
    assert_eq!(c2.compact_focus, "");
    let prompt = e.last_prompt(run_id).await;
    for want in [
        COMPACT_LEAD,
        "preserve auth invariants",
        "## Workspace git state",
        "feat/auth-fix",
        "server/auth.go",
        "Now add tests",
    ] {
        assert!(prompt.contains(want), "missing {want:?} in:\n{prompt}");
    }

    // Past the server's rollover threshold the next turn compacts by itself.
    e.end_turn(chat.id, "idle").await;
    e.set_session(run_id, "harness-sess-2", 15_000).await;
    e.svc.rollover_context_tokens = 10_000;
    e.post(chat.id, "Continue past rollover").await;
    let run = e.run(run_id).await;
    assert_eq!(run.harness_session_id, None);
    assert_eq!(run.context_tokens, 0);
    assert!(e.last_prompt(run_id).await.contains(COMPACT_LEAD));

    // A chat's own threshold of 0 turns automatic rollover off.
    e.end_turn(chat.id, "idle").await;
    let before = e.chat(chat.id).await;
    e.svc
        .update_chat(
            e.ws,
            e.user,
            chat.id,
            ChatPatchInput {
                revision: before.revision,
                auto_rollover_set: true,
                auto_rollover_tokens: Some(0),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    e.set_session(run_id, "harness-sess-3", 99_000).await;
    e.post(chat.id, "Keep same session").await;
    assert_eq!(
        e.run(run_id).await.harness_session_id.as_deref(),
        Some("harness-sess-3")
    );
}

#[tokio::test]
async fn compact_preserves_pinned_messages_and_default_auto_rollover() {
    let Some(e) = env().await else { return };
    let chat = e.start("Pinned compact").await;
    assert_eq!(
        effective_chat_auto_rollover(&chat, 0),
        DEFAULT_CHAT_AUTO_ROLLOVER_TOKENS
    );

    e.post(chat.id, "Constraint: never drop audit logs").await;
    let run_id = e.chat(chat.id).await.current_run_id.unwrap();
    e.end_turn(chat.id, "idle").await;
    let msgs = qc::list_chat_messages(&e.svc.pool, chat.id, 0, 10)
        .await
        .unwrap();
    qc::set_chat_message_bookmark(&e.svc.pool, msgs[0].id, chat.id, true)
        .await
        .unwrap()
        .unwrap();

    // The default threshold fires once the context reaches it.
    e.set_session(
        run_id,
        "harness-default-auto",
        DEFAULT_CHAT_AUTO_ROLLOVER_TOKENS,
    )
    .await;
    e.post(chat.id, "Next step after auto-compact").await;
    let prompt = e.last_prompt(run_id).await;
    for want in [
        COMPACT_LEAD,
        "## Pinned messages (preserved verbatim across compaction)",
        "Constraint: never drop audit logs",
    ] {
        assert!(prompt.contains(want), "missing {want:?} in:\n{prompt}");
    }
}

#[tokio::test]
async fn workspace_default_auto_rollover_precedence_and_behavior() {
    let Some(mut e) = env().await else { return };
    let chat = e.start("Workspace default rollover").await;

    assert_eq!(
        effective_workspace_auto_rollover(None, 0),
        DEFAULT_CHAT_AUTO_ROLLOVER_TOKENS
    );
    assert_eq!(effective_workspace_auto_rollover(None, 200_000), 200_000);
    assert_eq!(effective_workspace_auto_rollover(Some(0), 200_000), 0);
    assert_eq!(
        effective_workspace_auto_rollover(Some(500_000), 200_000),
        500_000
    );
    let mut overridden = chat.clone();
    overridden.auto_rollover_tokens = Some(250_000);
    assert_eq!(
        effective_chat_auto_rollover_with_workspace(&overridden, Some(500_000), 200_000),
        250_000
    );
    overridden.auto_rollover_tokens = Some(0);
    assert_eq!(
        effective_chat_auto_rollover_with_workspace(&overridden, Some(500_000), 200_000),
        0
    );

    // A workspace default of 0 keeps the session past the server's threshold.
    e.post(chat.id, "Turn 1").await;
    let run_id = e.chat(chat.id).await.current_run_id.unwrap();
    e.end_turn(chat.id, "idle").await;
    e.svc.rollover_context_tokens = 10_000;
    runner::set_workspace_default_auto_rollover(&e.svc.pool, e.ws, Some(0))
        .await
        .unwrap();
    e.set_session(run_id, "harness-ws-disabled", 50_000).await;
    e.post(chat.id, "Turn 2 with ws default off").await;
    assert_eq!(
        e.run(run_id).await.harness_session_id.as_deref(),
        Some("harness-ws-disabled")
    );
    e.end_turn(chat.id, "idle").await;

    // A workspace default of 40k rolls a 50k context over.
    runner::set_workspace_default_auto_rollover(&e.svc.pool, e.ws, Some(40_000))
        .await
        .unwrap();
    e.post(chat.id, "Turn 3 with ws default 40k").await;
    assert_eq!(e.run(run_id).await.harness_session_id, None);
}

#[tokio::test]
async fn git_brief_skips_empty_reviews_and_caps_files() {
    let Some(e) = env().await else { return };
    let chat = e.start("Brief").await;
    let mut conn = e.svc.pool.acquire().await.unwrap();
    assert_eq!(build_chat_git_brief(&mut conn, chat.id).await.unwrap(), "");

    // A review with nothing to say is left out.
    upsert_chat_code_review(
        &e.svc.pool,
        &UpsertChatCodeReviewParams {
            chat_id: chat.id,
            repo_url: "https://github.com/acme/empty".into(),
            commits: json!([]),
            files: json!([]),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let files: Vec<_> = (0..35)
        .map(|i| json!({"path": format!("f{i}.rs"), "status": "added"}))
        .collect();
    upsert_chat_code_review(
        &e.svc.pool,
        &UpsertChatCodeReviewParams {
            chat_id: chat.id,
            repo_url: "https://github.com/acme/repo".into(),
            commits: json!([]),
            files: json!(files),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let brief = build_chat_git_brief(&mut conn, chat.id).await.unwrap();
    assert!(!brief.contains("acme/empty"), "{brief}");
    assert!(brief.starts_with("- Repository: https://github.com/acme/repo"));
    assert_eq!(brief.matches(": f").count(), MAX_GIT_BRIEF_FILES);
    assert!(brief.ends_with("- (+5 more files)"), "{brief}");
}
