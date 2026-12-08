//! Tests of `webfetch.go` (the Go suite has none of its own; the policy
//! package covers the allowlist end to end).

use serde_json::json;
use uuid::Uuid;
use vesper_db::testdb;

use super::*;
use crate::runs::Service;
use crate::runs::chat::{ChatInput, ChatMessageInput};
use crate::store::runs as q;

struct Env {
    svc: Service,
    run: Uuid,
    _db: testdb::TestDb,
}

async fn env(first_message: &str) -> Option<Env> {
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
    let svc = Service::new(pool);
    let chat = svc
        .start_chat(
            me.workspace_id,
            me.id,
            ChatInput {
                message: Some(ChatMessageInput {
                    body: first_message.to_owned(),
                    ..ChatMessageInput::default()
                }),
                ..ChatInput::default()
            },
        )
        .await
        .unwrap();
    Some(Env {
        svc,
        run: chat.current_run_id.unwrap(),
        _db: db,
    })
}

impl Env {
    async fn event(&self, typ: &str, payload: serde_json::Value) {
        q::add_run_event(&self.svc.pool, self.run, typ, &payload)
            .await
            .unwrap();
    }

    async fn allowed(&self, url: &str) -> bool {
        let mut conn = self.svc.pool.acquire().await.unwrap();
        web_fetch_allowed(&mut conn, self.run, url).await.unwrap()
    }
}

#[tokio::test]
async fn web_fetch_allows_urls_the_person_wrote() {
    let Some(e) = env("please read https://example.com/docs and summarize").await else {
        return;
    };
    assert!(e.allowed("https://example.com/docs").await);
    assert!(e.allowed("  https://example.com/docs  ").await);
    assert!(!e.allowed("https://example.com/other").await);
    assert!(!e.allowed("   ").await);
}

#[tokio::test]
async fn web_fetch_allows_only_links_of_the_runs_own_search_results() {
    let Some(e) = env("find me something").await else {
        return;
    };
    let output = "Web search results for query: \"acme\"\nLinks: [{\"url\":\"https://acme.test/a\"},{\"url\":\"https://acme.test/b\"}]";
    e.event(
        "tool_call",
        json!({"tool":"WebSearch","id":"t1","input":{"query":"acme"}}),
    )
    .await;
    // A repeated id can't swap the query the results are checked against.
    e.event(
        "tool_call",
        json!({"tool":"WebSearch","id":"t1","input":{"query":"forged"}}),
    )
    .await;
    e.event(
        "tool_result",
        json!({"tool":"WebSearch","id":"t1","output":output}),
    )
    .await;
    assert!(e.allowed("https://acme.test/a").await);
    assert!(e.allowed("https://acme.test/b").await);
    assert!(!e.allowed("https://acme.test/c").await);

    // Pre-parsed links win over the clipped output.
    e.event(
        "tool_call",
        json!({"tool":"WebSearch","id":"t2","input":{"query":"q2"}}),
    )
    .await;
    e.event(
        "tool_result",
        json!({"tool":"WebSearch","id":"t2","links":["https://q2.test/x"],"output":"clipped"}),
    )
    .await;
    assert!(e.allowed("https://q2.test/x").await);

    // Errors, results without a call, and a result whose header echoes a
    // different query never allow anything.
    e.event(
        "tool_call",
        json!({"tool":"WebSearch","id":"t3","input":{"query":"q3"}}),
    )
    .await;
    e.event(
        "tool_result",
        json!({"tool":"WebSearch","id":"t3","is_error":true,"links":["https://err.test/x"]}),
    )
    .await;
    e.event(
        "tool_result",
        json!({"tool":"WebSearch","id":"nocall","links":["https://nocall.test/x"]}),
    )
    .await;
    e.event(
        "tool_call",
        json!({"tool":"WebSearch","id":"t4","input":{"query":"real"}}),
    )
    .await;
    e.event(
        "tool_result",
        json!({"tool":"WebSearch","id":"t4","output":"Web search results for query: \"other\"\nLinks: [{\"url\":\"https://forged.test/x\"}]"}),
    )
    .await;
    // A malformed payload is skipped, not fatal.
    e.event("tool_result", json!({"tool":"WebSearch","id":5}))
        .await;
    for url in [
        "https://err.test/x",
        "https://nocall.test/x",
        "https://forged.test/x",
    ] {
        assert!(!e.allowed(url).await, "{url}");
    }
}
