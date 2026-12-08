//! Port of `chat_followups_db_test.go`.

use crate::runs::chat::{ChatInput, ChatMessageInput};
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

    async fn user_messages(&self, id: Uuid) -> Vec<String> {
        qc::list_chat_messages(&self.svc.pool, id, 0, 200)
            .await
            .unwrap()
            .into_iter()
            .filter(|m| m.role == "user")
            .map(|m| m.body_md)
            .collect()
    }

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

/// Follow-ups wait for the running reply, go out one per finished turn in the
/// order they were queued, and stay held after a turn that failed or was
/// stopped.
#[tokio::test]
async fn chat_followup_queue() {
    let Some(e) = env().await else { return };
    let chat = e.start("fix the flaky test").await;
    let (ws, user) = (e.ws, e.user);
    for body in ["then open a PR", "and update the docs"] {
        e.svc
            .queue_chat_followup(ws, user, chat.id, body)
            .await
            .unwrap();
    }
    assert_eq!(
        e.user_messages(chat.id).await.len(),
        1,
        "queueing interrupted the reply"
    );
    let c = e.chat(chat.id).await;
    assert!(c.state == "running" && c.interrupt_message_id.is_none());

    // The reply ends: the oldest follow-up is sent as the next message.
    let send = |e: &Env| {
        let svc = e.svc.clone();
        let id = chat.id;
        async move {
            let mut conn = svc.pool.acquire().await.unwrap();
            svc.send_next_followup(&mut conn, id, 0).await.unwrap();
        }
    };
    e.end_turn(chat.id, "idle").await;
    send(&e).await;
    let got = e.user_messages(chat.id).await;
    assert!(got.len() == 2 && got[1] == "then open a PR", "{got:?}");
    assert_eq!(e.chat(chat.id).await.state, "running");
    let left = e.svc.list_chat_followups(ws, user, chat.id).await.unwrap();
    assert!(
        left.len() == 1 && left[0].body == "and update the docs",
        "{left:?}"
    );

    // A busy chat keeps its queue for the turn that is running.
    send(&e).await;
    assert_eq!(e.user_messages(chat.id).await.len(), 2);

    // A failed turn holds the queue.
    e.end_turn(chat.id, "failed").await;
    send(&e).await;
    assert_eq!(e.user_messages(chat.id).await.len(), 2);

    e.svc
        .delete_chat_followup(ws, user, chat.id, left[0].id)
        .await
        .unwrap();
    let err = e
        .svc
        .delete_chat_followup(ws, user, chat.id, left[0].id)
        .await;
    assert!(matches!(err, Err(AppError::NotFound)), "{err:?}");

    // Queued to an idle chat with nothing waiting: the reply already ended,
    // so it goes now.
    e.end_turn(chat.id, "idle").await;
    e.svc
        .queue_chat_followup(ws, user, chat.id, "one more thing")
        .await
        .unwrap();
    let got = e.user_messages(chat.id).await;
    assert!(got.len() == 3 && got[2] == "one more thing", "{got:?}");
    assert!(
        e.svc
            .list_chat_followups(ws, user, chat.id)
            .await
            .unwrap()
            .is_empty()
    );

    // Someone else's chat is not found.
    let err = e
        .svc
        .queue_chat_followup(ws, Uuid::new_v4(), chat.id, "hi")
        .await;
    assert!(matches!(err, Err(AppError::NotFound)), "{err:?}");
}
