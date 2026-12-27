//! The runner callbacks of `chat_interrupt.rs`, driven at the store level
//! (the runner tests cover them end to end: a stopped reply merges, and
//! recovery delivers a message that interrupted a dead turn).

use vesper_db::testdb;

use super::*;
use crate::runs::chat::{ChatInput, ChatMessageInput};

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
    async fn start(&self) -> ChatSession {
        self.svc
            .start_chat(
                self.ws,
                self.user,
                ChatInput {
                    title: "Interrupts".into(),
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

    async fn turns(&self, run: Uuid) -> Vec<RunTurn> {
        q::list_turns(&self.svc.pool, run).await.unwrap()
    }

    async fn message(&self, chat: Uuid, body: &str) -> crate::store::models::ChatMessage {
        qc::list_chat_messages(&self.svc.pool, chat, 0, 100)
            .await
            .unwrap()
            .into_iter()
            .find(|m| m.body_md == body)
            .unwrap()
    }
}

#[tokio::test]
async fn resume_answers_the_interrupting_message_with_the_stopped_reply() {
    let Some(e) = env().await else { return };
    let chat = e.start().await;
    e.post(chat.id, "Summarize the design doc").await;
    let run_id = e.chat(chat.id).await.current_run_id.unwrap();

    // The runner claims the turn and the reply starts.
    let since = chrono::Utc::now() - chrono::Duration::seconds(5);
    sqlx::query("UPDATE run_turns SET status = 'running', process_started_at = now() WHERE run_id = $1 AND status = 'pending'")
        .bind(run_id)
        .execute(&e.svc.pool)
        .await
        .unwrap();
    q::set_run_state(&e.svc.pool, run_id, "running", None, None)
        .await
        .unwrap()
        .unwrap();
    q::add_run_event(
        &e.svc.pool,
        run_id,
        "message",
        &serde_json::json!({"role": "assistant", "text": "The doc proposes"}),
    )
    .await
    .unwrap();
    q::add_run_event(
        &e.svc.pool,
        run_id,
        "tool_call",
        &serde_json::json!({"tool": "read_page"}),
    )
    .await
    .unwrap();

    // The person interrupts: the reply is paused and the message waits.
    e.post(chat.id, "Actually just the risks section").await;
    let waiting = e.chat(chat.id).await;
    let msg = e.message(chat.id, "Actually just the risks section").await;
    assert_eq!(waiting.interrupt_message_id, Some(msg.id));

    // The stopped turn's process exits: the runner ends the turn, the
    // segment waits again and the chat is idle.
    qc::finish_unfinished_chat_turns(&e.svc.pool, run_id)
        .await
        .unwrap();
    q::set_run_state(&e.svc.pool, run_id, "waiting", Some("human_reply"), None)
        .await
        .unwrap()
        .unwrap();
    qc::set_chat_run_state(&e.svc.pool, chat.id, Some(run_id), "idle")
        .await
        .unwrap()
        .unwrap();
    let mut tx = e.svc.pool.begin().await.unwrap();
    e.svc
        .resume_interrupted_chat(&mut tx, chat.id, run_id, Some(since), 0)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let after = e.chat(chat.id).await;
    assert_eq!(after.interrupt_message_id, None);
    assert_eq!(after.state, "running");
    let turns = e.turns(run_id).await;
    let last = turns.last().unwrap();
    for want in [
        "the person interrupted your reply",
        "Summarize the design doc",
        "The doc proposes",
        "read_page",
        "Actually just the risks section",
    ] {
        assert!(
            last.input_message.contains(want),
            "missing {want:?} in:\n{}",
            last.input_message
        );
    }
    let bound = e.message(chat.id, "Actually just the risks section").await;
    assert_eq!(bound.run_turn_id, Some(last.id));

    // Nothing waits any more: a second call changes nothing.
    let mut tx = e.svc.pool.begin().await.unwrap();
    e.svc
        .resume_interrupted_chat(&mut tx, chat.id, run_id, Some(since), 0)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(e.turns(run_id).await.len(), turns.len());
}

#[tokio::test]
async fn restart_moves_the_message_to_a_fresh_segment() {
    let Some(e) = env().await else { return };
    let chat = e.start().await;
    e.post(chat.id, "First question").await;
    let c = e.chat(chat.id).await;
    let run_id = c.current_run_id.unwrap();
    let turn = e.turns(run_id).await.pop().unwrap();

    let mut tx = e.svc.pool.begin().await.unwrap();
    let run = q::lock_run(&mut *tx, run_id).await.unwrap().unwrap();
    let chat_row = qc::lock_chat_session_by_id(&mut *tx, chat.id)
        .await
        .unwrap()
        .unwrap();
    assert!(
        e.svc
            .restart_chat_segment(&mut tx, chat_row, &run, &turn)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();

    let old = q::get_run(&e.svc.pool, run_id, e.ws)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(old.state, "completed");
    assert_eq!(
        old.outcome.as_deref(),
        Some("The chat's session wasn't available on this runner.")
    );
    let after = e.chat(chat.id).await;
    let new_run = after.current_run_id.unwrap();
    assert_ne!(new_run, run_id);
    let new_turn = e.turns(new_run).await.pop().unwrap();
    assert!(new_turn.input_message.contains("First question"));
    let msg = e.message(chat.id, "First question").await;
    assert_eq!(msg.run_id, Some(new_run));
    assert_eq!(msg.run_turn_id, Some(new_turn.id));
    e.message(chat.id, CHAT_SEGMENT_RESTARTED).await;
}

#[tokio::test]
async fn restart_leaves_turns_without_a_message_alone() {
    let Some(e) = env().await else { return };
    let chat = e.start().await;
    e.post(chat.id, "Hello").await;
    let run_id = e.chat(chat.id).await.current_run_id.unwrap();
    let mut turn = e.turns(run_id).await.pop().unwrap();
    turn.id = Uuid::new_v4(); // no message answers this turn

    let mut tx = e.svc.pool.begin().await.unwrap();
    let run = q::lock_run(&mut *tx, run_id).await.unwrap().unwrap();
    let chat_row = qc::lock_chat_session_by_id(&mut *tx, chat.id)
        .await
        .unwrap()
        .unwrap();
    assert!(
        !e.svc
            .restart_chat_segment(&mut tx, chat_row, &run, &turn)
            .await
            .unwrap()
    );
    tx.rollback().await.unwrap();
    assert_eq!(
        e.chat(chat.id).await.current_run_id,
        Some(run_id),
        "nothing changed"
    );
}

impl Env {
    /// Ends the chat's turn the way a node settles one that failed before the
    /// harness answered: the turn is done, the segment waits and the chat is
    /// left failed, with no reply.
    async fn fail_turn(&self, chat: Uuid, run: Uuid) {
        qc::finish_unfinished_chat_turns(&self.svc.pool, run)
            .await
            .unwrap();
        q::set_run_state(&self.svc.pool, run, "waiting", Some("human_reply"), None)
            .await
            .unwrap()
            .unwrap();
        qc::set_chat_run_state(&self.svc.pool, chat, Some(run), "failed")
            .await
            .unwrap()
            .unwrap();
    }
}

#[tokio::test]
async fn next_message_carries_one_whose_turn_ended_without_a_reply() {
    let Some(e) = env().await else { return };
    let chat = e.start().await;
    e.post(chat.id, "Why does it say 8 sessions?").await;
    let run_id = e.chat(chat.id).await.current_run_id.unwrap();
    // The turn never reaches the harness: the reused session never sees it.
    e.fail_turn(chat.id, run_id).await;

    e.post(chat.id, "It went back down to 2").await;
    let after = e.chat(chat.id).await;
    assert_eq!(after.current_run_id, Some(run_id), "the segment is reused");
    let last = e.turns(run_id).await.pop().unwrap();
    let first = last
        .input_message
        .find("Why does it say 8 sessions?")
        .unwrap_or_else(|| panic!("earlier message missing in:\n{}", last.input_message));
    let second = last.input_message.find("It went back down to 2").unwrap();
    assert!(first < second, "the earlier message comes first");
    assert!(last.input_message.contains("got no reply"));
}

#[tokio::test]
async fn answered_messages_are_not_carried_forward() {
    let Some(e) = env().await else { return };
    let chat = e.start().await;
    e.post(chat.id, "First question").await;
    let run_id = e.chat(chat.id).await.current_run_id.unwrap();
    qc::append_chat_message(
        &e.svc.pool,
        &AppendChatMessageParams {
            session_id: chat.id,
            role: "assistant".into(),
            body_md: "First answer".into(),
            run_id: Some(run_id),
            context_refs: serde_json::json!([]),
            citations: serde_json::json!([]),
            ..AppendChatMessageParams::default()
        },
    )
    .await
    .unwrap()
    .unwrap();
    qc::finish_unfinished_chat_turns(&e.svc.pool, run_id)
        .await
        .unwrap();
    q::set_run_state(&e.svc.pool, run_id, "waiting", Some("human_reply"), None)
        .await
        .unwrap()
        .unwrap();
    qc::set_chat_run_state(&e.svc.pool, chat.id, Some(run_id), "idle")
        .await
        .unwrap()
        .unwrap();

    e.post(chat.id, "Second question").await;
    let last = e.turns(run_id).await.pop().unwrap();
    assert!(last.input_message.contains("Second question"));
    assert!(
        !last.input_message.contains("First question"),
        "an answered message is not repeated:\n{}",
        last.input_message
    );
}
