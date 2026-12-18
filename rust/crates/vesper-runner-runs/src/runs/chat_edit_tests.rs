//! Tests of `chat_edit.rs`.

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

#[test]
fn edit_note_for_a_retry_and_an_edit() {
    assert!(edit_note("same", "same").contains("try your last reply again"));
    let note = edit_note("line one\nline two", "new");
    assert!(note.contains("> line one\n> line two)"), "{note}");
    let long = "é".repeat(EDIT_QUOTE_RUNES + 10);
    let note = edit_note(&long, "new");
    assert!(
        note.contains(&format!("{}…", "é".repeat(EDIT_QUOTE_RUNES))),
        "truncated quote"
    );
}

#[tokio::test]
async fn edit_last_message_replaces_the_turn() {
    let Some(e) = env().await else { return };
    let chat = e.start("first draft").await;
    let (ws, user) = (e.ws, e.user);
    let none = ChatEditOptions::default();

    let err = e
        .svc
        .edit_last_chat_message(ws, user, chat.id, "x", none.clone())
        .await;
    assert!(
        matches!(err, Err(AppError::Conflict { .. })),
        "running: {err:?}"
    );
    let err = e
        .svc
        .edit_last_chat_message(ws, user, chat.id, " ", none.clone())
        .await;
    assert!(matches!(err, Err(AppError::Invalid { .. })), "{err:?}");

    e.end_turn(chat.id, "idle").await;
    let first = qc::list_chat_messages(&e.svc.pool, chat.id, 0, 10)
        .await
        .unwrap()[0]
        .id;
    e.svc
        .post_chat_message(
            ws,
            user,
            chat.id,
            ChatMessageInput {
                body: "second".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    e.end_turn(chat.id, "idle").await;

    let out = e
        .svc
        .edit_last_chat_message(ws, user, chat.id, "  second, better ", none)
        .await
        .unwrap();
    assert_eq!(out.body_md, "second, better");
    assert!(out.run_turn_id.is_some());
    let msgs = e.user_messages(chat.id).await;
    assert_eq!(msgs, ["first draft", "second, better"]);
    assert_ne!(out.id, first);
    let run = e.chat(chat.id).await.current_run_id.unwrap();
    let turns = q::list_turns(&e.svc.pool, run).await.unwrap();
    let prompt = &turns.last().unwrap().input_message;
    assert!(
        prompt.contains("edited their last message") && prompt.ends_with("second, better"),
        "{prompt}"
    );
    assert_eq!(e.chat(chat.id).await.state, "running");
}

#[tokio::test]
async fn lost_ack_reuses_delivery_and_edit_rejects_stale_tail() {
    let Some(e) = env().await else { return };
    let id = e.start("previous").await.id;
    e.end_turn(id, "idle").await;
    let message = ChatMessageInput {
        body: "repeat".into(),
        delivery_id: Some(Uuid::new_v4()),
        ..Default::default()
    };
    let first = e
        .svc
        .post_chat_message(e.ws, e.user, id, message.clone())
        .await
        .unwrap();
    let again = e
        .svc
        .post_chat_message(e.ws, e.user, id, message)
        .await
        .unwrap();
    assert_eq!(first.id, again.id);
    e.end_turn(id, "idle").await;
    let opts = ChatEditOptions {
        expected_tail: Some(vec![(first.id, "earlier wording".into())]),
        ..Default::default()
    };
    assert!(matches!(
        e.svc
            .edit_last_chat_message(e.ws, e.user, id, "edited", opts)
            .await,
        Err(AppError::Conflict { .. })
    ));
    assert_eq!(e.user_messages(id).await, ["previous", "repeat"]);
}
