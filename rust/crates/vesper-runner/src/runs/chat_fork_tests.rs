//! Port of `TestForkChatPrefixAndBranchRepo` (`chat_compact_fork_test.go`)
//! and tests of the title and branch checks.

use crate::personas::service as personas;
use crate::runs::chat::{ChatInput, ChatMessageInput};
use crate::runs::handoff::FORK_LEAD;
use crate::store::models::ChatSession;
use vesper_db::testdb;

use super::*;
use crate::store::chat as qc;
use crate::store::runs as q;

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
    async fn chat(&self, id: Uuid) -> ChatSession {
        qc::get_chat_session(&self.svc.pool, id, self.ws)
            .await
            .unwrap()
            .unwrap()
    }

    /// Stands in for the runner finishing the chat's turn: the segment waits
    /// for the person and the chat takes the given state.
    async fn end_turn(&self, id: Uuid, state: &str) {
        let run = self.chat(id).await.current_run_id.unwrap();
        q::set_run_state(&self.svc.pool, run, "waiting", None, None)
            .await
            .unwrap()
            .unwrap();
        qc::set_chat_run_state(&self.svc.pool, id, Some(run), state)
            .await
            .unwrap()
            .unwrap();
    }
}

#[test]
fn default_fork_title_names_the_source() {
    assert_eq!(default_fork_title("  "), "Forked chat");
    assert_eq!(default_fork_title(" Plan "), "Fork of Plan");
    let long = default_fork_title(&"a".repeat(300));
    assert_eq!(long.chars().count(), MAX_FORK_TITLE_RUNES);
}

#[test]
fn default_aside_fork_title_drops_the_aside_prefix() {
    assert_eq!(default_aside_fork_title("Aside: why?"), "Fork of why?");
    assert_eq!(default_aside_fork_title("Thread: why?"), "Fork of why?");
    assert_eq!(
        default_aside_fork_title("Second opinion: is this safe?"),
        "Fork of is this safe?"
    );
    assert_eq!(default_aside_fork_title("Plain"), "Fork of Plain");
    assert_eq!(default_aside_fork_title("Aside: "), "Forked chat");
}

#[tokio::test]
async fn fork_chat_prefix_and_branch_repo() {
    let Some(e) = env().await else { return };
    let (ws, user) = (e.ws, e.user);
    let coder = personas::Service {
        pool: e.svc.pool.clone(),
    }
    .create(
        personas::Owner {
            workspace_id: ws,
            user_id: user,
        },
        &personas::NewInput {
            name: "Fork Coder".into(),
            code: Some(true),
            ..personas::NewInput::default()
        },
    )
    .await
    .unwrap();
    let src = e
        .svc
        .start_chat(
            ws,
            user,
            ChatInput {
                title: "Original feature".into(),
                persona_id: Some(coder.id),
                repo_url: "https://github.com/acme/forkable".into(),
                ..ChatInput::default()
            },
        )
        .await
        .unwrap();
    let post = |body: &str| {
        e.svc.post_chat_message(
            ws,
            user,
            src.id,
            ChatMessageInput {
                body: body.into(),
                ..Default::default()
            },
        )
    };
    post("Step 1 prompt").await.unwrap();
    let c1 = e.chat(src.id).await;
    qc::finish_unfinished_chat_turns(&e.svc.pool, c1.current_run_id.unwrap())
        .await
        .unwrap();
    e.end_turn(src.id, "idle").await;

    let a1 = qc::append_chat_message(
        &e.svc.pool,
        &qc::AppendChatMessageParams {
            session_id: src.id,
            role: "assistant".into(),
            body_md: "Step 1 answer".into(),
            run_id: c1.current_run_id,
            context_refs: serde_json::json!([]),
            citations: serde_json::json!([]),
            ..Default::default()
        },
    )
    .await
    .unwrap()
    .unwrap();
    let sha1 = "1111222233334444";
    qc::set_chat_message_git_ref(&e.svc.pool, a1.id, Some("feat/orig-work"), Some(sha1))
        .await
        .unwrap();

    // A later message after the fork point must NOT be copied.
    post("Wrong turn to fork away from").await.unwrap();

    let bad = e
        .svc
        .fork_chat(
            ws,
            user,
            src.id,
            ForkChatInput {
                message_id: a1.id,
                branch_repo: true,
                branch_name: "bad branch name!".into(),
                ..Default::default()
            },
        )
        .await;
    assert!(matches!(bad, Err(AppError::Invalid { .. })), "{bad:?}");
    let bad = e
        .svc
        .fork_chat(
            ws,
            user,
            src.id,
            ForkChatInput {
                message_id: a1.id,
                branch_name: "feat/x".into(),
                ..Default::default()
            },
        )
        .await;
    assert!(
        matches!(bad, Err(AppError::Invalid { .. })),
        "branch_name needs branch_repo: {bad:?}"
    );
    let missing = e
        .svc
        .fork_chat(
            ws,
            user,
            src.id,
            ForkChatInput {
                message_id: Uuid::new_v4(),
                ..Default::default()
            },
        )
        .await;
    assert!(matches!(missing, Err(AppError::NotFound)), "{missing:?}");

    let forked = e
        .svc
        .fork_chat(
            ws,
            user,
            src.id,
            ForkChatInput {
                message_id: a1.id,
                branch_repo: true,
                branch_name: "feat/alt-path".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(forked.forked_from_chat_id, Some(src.id));
    assert_eq!(forked.forked_from_message_id, Some(a1.id));
    assert_eq!(forked.title, "Fork of Original feature");
    let copied = qc::list_chat_messages(&e.svc.pool, forked.id, 0, 50)
        .await
        .unwrap();
    assert_eq!(copied.len(), 2, "{copied:?}");
    assert_eq!(copied[0].body_md, "Step 1 prompt");
    assert_eq!(copied[1].body_md, "Step 1 answer");
    assert!(copied[1].run_id.is_none());
    assert_eq!(copied[1].git_commit_sha.as_deref(), Some(sha1));
    assert_eq!(e.chat(forked.id).await.last_read_seq, 2);
    let repos: Vec<(Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT checkpoint_branch, fork_branch FROM chat_repositories WHERE chat_id = $1",
    )
    .bind(forked.id)
    .fetch_all(&e.svc.pool)
    .await
    .unwrap();
    assert_eq!(
        repos,
        [(Some(sha1.to_owned()), Some("feat/alt-path".to_owned()))]
    );

    // The first turn on the forked chat delivers the fork lead and the copied history.
    e.svc
        .post_chat_message(
            ws,
            user,
            forked.id,
            ChatMessageInput {
                body: "Try alternative design".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let run = e.chat(forked.id).await.current_run_id.unwrap();
    let turns = q::list_turns(&e.svc.pool, run).await.unwrap();
    let prompt = &turns[0].input_message;
    for want in [
        FORK_LEAD,
        "Step 1 prompt",
        "Step 1 answer",
        "Try alternative design",
    ] {
        assert!(prompt.contains(want), "{want:?} missing from {prompt}");
    }
}
