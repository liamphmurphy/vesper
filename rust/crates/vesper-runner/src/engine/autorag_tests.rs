//! Tests for `autorag.rs` (Go `autorag_test.go`, against a stand-in
//! recall: the semantic service and its embedder aren't ported).

use std::sync::{Arc, Mutex};

use serde_json::json;

use super::*;
use crate::engine::chat_images::tests::{events, running_chat};
use crate::engine::test_support::setup;

/// Recalls `items` for every turn and keeps the queries.
struct FakeRecall {
    items: Vec<Value>,
    queries: Mutex<Vec<RecallQuery>>,
    indexed: Vec<Uuid>,
}

impl TurnRecall for FakeRecall {
    fn indexed_memory_ids<'a>(
        &'a self,
        _owner: MemoryOwner,
    ) -> BoxFuture<'a, Result<Vec<Uuid>, AppError>> {
        let ids = self.indexed.clone();
        Box::pin(async move { Ok(ids) })
    }
    fn recall_for_turn<'a>(&'a self, q: RecallQuery) -> BoxFuture<'a, Result<Recall, AppError>> {
        self.queries.lock().unwrap().push(q);
        let items = self.items.clone();
        Box::pin(async move {
            Ok(Recall {
                items,
                elapsed_ms: 3,
                model: "local-concepts".into(),
                prompt: "\n<relevant_context>WAL</relevant_context>".into(),
            })
        })
    }
}

// Go TestChatAutoRAGInjectsContextAndEmitsProvenanceEvent and
// TestChatAutoRAGUsesCleanUserMessageNotTurnScaffolding: the recall gets
// the person's own message, not the turn's scaffolding; its prompt suffix is
// returned and a context_recalled event carries the items.
#[tokio::test]
async fn a_chat_turn_recalls_context_for_the_persons_message() {
    let Some(e) = setup().await else { return };
    let (c, turn, chat) = running_chat(&e, "claude-code").await;
    sqlx::query("UPDATE run_turns SET input_message = 'scaffolding: hello' WHERE id = $1")
        .bind(turn.id)
        .execute(&e.pool)
        .await
        .unwrap();

    assert!(
        e.runner
            .chat_auto_rag_prompt(&e.ctx, &c, &turn)
            .await
            .is_none(),
        "off without a recall"
    );

    let indexed = Uuid::new_v4();
    let recall = Arc::new(FakeRecall {
        items: vec![json!({"kind": "wiki", "title": "Postgres WAL"})],
        queries: Mutex::new(Vec::new()),
        indexed: vec![indexed],
    });
    let mut r = Runner::new(
        e.runner.cfg.clone(),
        e.pool.clone(),
        Arc::clone(&e.runner.backend),
    );
    r.recall = Some(recall.clone());
    let prompt = r.chat_auto_rag_prompt(&e.ctx, &c, &turn).await;
    assert_eq!(
        prompt.as_deref(),
        Some("\n<relevant_context>WAL</relevant_context>")
    );
    let q = recall.queries.lock().unwrap()[0].clone();
    assert_eq!(q.prompt, "hello");
    assert_eq!((q.chat_id, q.user_id, q.workspace_id), (chat, e.me, e.ws));
    assert_eq!(q.already_indexed_memory_ids, Some(HashSet::from([indexed])));
    assert!(!q.is_local_model);
    let ev = events(&e, c.run.id, "lifecycle").await;
    let ev = ev
        .iter()
        .find(|p| p["state"] == "context_recalled")
        .expect("context_recalled");
    assert_eq!(
        ev["items"],
        json!([{"kind": "wiki", "title": "Postgres WAL"}])
    );
    assert_eq!(
        (ev["elapsed_ms"].clone(), ev["model"].clone()),
        (json!(3), json!("local-concepts"))
    );

    // Automatic follow-ups and temporary chats recall nothing.
    let mut follow = turn.clone();
    follow.trigger = "image_followup".into();
    assert!(r.chat_auto_rag_prompt(&e.ctx, &c, &follow).await.is_none());
    sqlx::query("UPDATE chat_sessions SET temporary = true WHERE id = $1")
        .bind(chat)
        .execute(&e.pool)
        .await
        .unwrap();
    assert!(r.chat_auto_rag_prompt(&e.ctx, &c, &turn).await.is_none());
    assert_eq!(recall.queries.lock().unwrap().len(), 1);
    e.finish().await;
}

// Nothing recalled: no suffix and no event.
#[tokio::test]
async fn an_empty_recall_adds_nothing() {
    let Some(e) = setup().await else { return };
    let (c, turn, _) = running_chat(&e, "claude-code").await;
    let mut r = Runner::new(
        e.runner.cfg.clone(),
        e.pool.clone(),
        Arc::clone(&e.runner.backend),
    );
    r.recall = Some(Arc::new(FakeRecall {
        items: Vec::new(),
        queries: Mutex::new(Vec::new()),
        indexed: Vec::new(),
    }));
    assert!(r.chat_auto_rag_prompt(&e.ctx, &c, &turn).await.is_none());
    let ev = events(&e, c.run.id, "lifecycle").await;
    assert!(!ev.iter().any(|p| p["state"] == "context_recalled"));
    e.finish().await;
}
