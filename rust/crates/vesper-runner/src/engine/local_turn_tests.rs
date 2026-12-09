//! Ports of Go's `local_turn_test.go`, plus unit checks of the prompt and
//! history helpers.

use std::sync::{Arc, Mutex};

use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use uuid::Uuid;
use vesper_harness::local::{DiscoveredModel, KIND_OPENAI_COMPAT};

use super::*;
use vesper_core::secrets::SecretBox;

use crate::engine::stream::tests::CapturePublisher;
use crate::engine::test_support::{Env, setup};
use crate::engine::warm_session::tests::{big_stack, chat_state, messages, run_turn, talker};
use crate::localmodel::UpsertProviderInput;
use crate::runs::chat::{ChatInput, ChatMessageInput};

#[test]
fn clip_runes_cuts_on_characters() {
    assert_eq!(clip_runes("héllo", 2), "hé");
    assert_eq!(clip_runes("hé", 5), "hé");
    assert_eq!(clip_runes("", 0), "");
}

fn provider(kind: &str, models: Vec<DiscoveredModel>) -> Provider {
    Provider {
        id: Uuid::nil(),
        workspace_id: Uuid::nil(),
        name: String::new(),
        kind: kind.into(),
        base_url: String::new(),
        has_api_key: false,
        default_model: String::new(),
        fast_model: String::new(),
        deep_model: String::new(),
        enabled: true,
        auto_fallback: false,
        background_tasks_local: false,
        discovered_models: models,
        last_checked_at: None,
        last_status: String::new(),
        last_error: String::new(),
        created_at: Utc::now(),
        updated_at: Utc::now(),
    }
}

#[test]
fn context_window_comes_from_discovery_or_the_apple_default() {
    let m = |id: &str, w: i64| DiscoveredModel {
        id: id.into(),
        context_window: w,
        ..DiscoveredModel::default()
    };
    let p = provider(KIND_OPENAI_COMPAT, vec![m("a", 0), m("b", 32000)]);
    assert_eq!(local_model_context_window(&p, "b"), 32000);
    assert_eq!(local_model_context_window(&p, "a"), 0);
    let apple = provider(KIND_APPLE_FOUNDATION, vec![]);
    assert_eq!(local_model_context_window(&apple, "x"), 4096);
}

/// Requests an OpenAI-compatible stand-in received: (Authorization, body).
type Seen = Arc<Mutex<Vec<(String, Value)>>>;

/// Serves `/v1/chat/completions` as an SSE stream replying "Local reply
/// #N.", recording each request.
async fn fake_provider() -> (String, Seen, tokio::task::JoinHandle<()>) {
    fake_provider_replying(|n| format!("Local reply #{n}.")).await
}

/// [`fake_provider`], replying `reply(N)` to the Nth request.
async fn fake_provider_replying(
    reply: fn(usize) -> String,
) -> (String, Seen, tokio::task::JoinHandle<()>) {
    let ln = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = ln.local_addr().unwrap();
    let seen: Seen = Arc::default();
    let s = Arc::clone(&seen);
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = ln.accept().await else {
                return;
            };
            let s = Arc::clone(&s);
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 8192];
                let (head_end, len) = loop {
                    let n = sock.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&buf[..i]).to_lowercase();
                        let len = head
                            .lines()
                            .find_map(|l| l.strip_prefix("content-length:"))
                            .and_then(|v| v.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        break (i + 4, len);
                    }
                };
                while buf.len() < head_end + len {
                    let n = sock.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                let auth = head
                    .lines()
                    .find_map(|l| {
                        l.to_lowercase()
                            .starts_with("authorization:")
                            .then(|| l["authorization:".len()..].trim().to_string())
                    })
                    .unwrap_or_default();
                let body: Value = serde_json::from_slice(&buf[head_end..]).unwrap_or(Value::Null);
                let n = {
                    let mut s = s.lock().unwrap();
                    s.push((auth, body));
                    s.len()
                };
                let reply = reply(n);
                let c1 = serde_json::json!({"id": "x", "object": "chat.completion.chunk",
                    "choices": [{"index": 0, "delta": {"role": "assistant", "content": reply}}]});
                let c2 = serde_json::json!({"id": "x", "object": "chat.completion.chunk",
                    "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}],
                    "usage": {"prompt_tokens": 42, "completion_tokens": 11, "total_tokens": 53}});
                let sse = format!("data: {c1}\n\ndata: {c2}\n\ndata: [DONE]\n\n");
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                    sse.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    (format!("http://{addr}/v1"), seen, task)
}

async fn add_provider(e: &Env, base_url: &str, api_key: Option<&str>) {
    LocalModels::new(e.pool.clone())
        .upsert_provider(
            e.ws,
            UpsertProviderInput {
                name: "LAN model".into(),
                kind: KIND_OPENAI_COMPAT.into(),
                base_url: base_url.into(),
                api_key: api_key.map(str::to_string),
                default_model: "lan-model".into(),
                enabled: Some(true),
                ..UpsertProviderInput::default()
            },
        )
        .await
        .unwrap();
}

/// Starts a chat on the local harness with a persona that can't code.
async fn local_chat(e: &Env, body: &str) -> Uuid {
    let p = talker(e).await;
    let input = ChatInput {
        title: "Local".into(),
        harness: HARNESS_LOCAL.into(),
        model: "lan-model".into(),
        persona_id: Some(p.id),
        message: Some(ChatMessageInput {
            body: body.into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    e.runs.start_chat(e.ws, e.me, input).await.unwrap().id
}

// A local chat runs in-process against the provider, and its next turn
// sends the earlier conversation along (the endpoint is stateless).
#[test]
fn a_local_chat_runs_in_process_and_forwards_its_history() {
    big_stack(|| async {
        let Some(e) = setup().await else { return };
        let (url, seen, server) = fake_provider().await;
        add_provider(&e, &url, None).await;
        let chat = local_chat(&e, "Hello local model!").await;
        run_turn(&e.runner, &e, chat).await;
        assert_eq!(chat_state(&e, chat).await, "idle");
        assert_eq!(
            messages(&e, chat, "assistant").await,
            vec!["Local reply #1."]
        );
        let (src, micros): (Option<String>, i64) = sqlx::query_as(
            "SELECT r.cost_source, r.cost_usd_micros FROM runs r JOIN chat_sessions s ON s.current_run_id = r.id WHERE s.id = $1",
        )
        .bind(chat)
        .fetch_one(&e.pool)
        .await
        .unwrap();
        assert_eq!((src.as_deref(), micros), (Some("computed"), 0));

        e.runs
            .post_chat_message(
                e.ws,
                e.me,
                chat,
                ChatMessageInput {
                    body: "What did I say earlier?".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        run_turn(&e.runner, &e, chat).await;
        assert_eq!(chat_state(&e, chat).await, "idle");

        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 2, "requests to the provider");
        // The MCP endpoint is unreachable in tests, so no tools are sent.
        assert_eq!(seen[0].1["model"], "lan-model");
        assert!(
            seen[0]
                .1
                .get("tools")
                .is_none_or(|t| t.as_array().is_none_or(|a| a.is_empty()))
        );
        let roles: Vec<&str> = seen[1].1["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["role"].as_str().unwrap_or(""))
            .collect();
        assert_eq!(roles, vec!["system", "user", "assistant", "user"]);
        let msgs = &seen[1].1["messages"];
        assert_eq!(msgs[1]["content"], "Hello local model!");
        assert!(msgs[2]["content"].as_str().unwrap().contains("reply #1"));
        server.abort();
        e.finish().await;
    });
}

// An unreachable provider fails the turn with a message the person sees.
#[test]
fn an_unreachable_provider_is_reported() {
    big_stack(|| async {
        let Some(e) = setup().await else { return };
        let ln = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = ln.local_addr().unwrap();
        drop(ln);
        add_provider(&e, &format!("http://{addr}/v1"), None).await;
        let chat = local_chat(&e, "Hello?").await;
        run_turn(&e.runner, &e, chat).await;
        let system = messages(&e, chat, "system").await;
        assert!(
            system.iter().any(|m| !m.trim().is_empty()),
            "no failure message: {system:?}"
        );
        e.finish().await;
    });
}

// No enabled provider: the turn says which model nothing could serve.
#[test]
fn a_model_no_provider_serves_is_reported() {
    big_stack(|| async {
        let Some(e) = setup().await else { return };
        add_provider(&e, "http://127.0.0.1:9/v1", None).await;
        let chat = local_chat(&e, "Hello?").await;
        // Disabled after the chat chose it.
        sqlx::query("UPDATE local_model_providers SET enabled = false")
            .execute(&e.pool)
            .await
            .unwrap();
        run_turn(&e.runner, &e, chat).await;
        let system = messages(&e, chat, "system").await;
        assert!(
            system
                .iter()
                .any(|m| m.contains("No enabled local model provider could serve")),
            "failure message: {system:?}"
        );
        e.finish().await;
    });
}

// History skips the current turn's own messages, keeps the newest within
// the budget, and returns them oldest first.
#[tokio::test]
async fn chat_history_is_budgeted_and_oldest_first() {
    let Some(e) = setup().await else { return };
    add_provider(&e, "http://127.0.0.1:9/v1", None).await;
    let chat = local_chat(&e, "first").await;
    let session: Uuid = chat;
    let turn: Uuid = Uuid::new_v4();
    for (role, body) in [
        ("assistant", "reply one"),
        ("user", "second"),
        ("assistant", "reply two"),
    ] {
        sqlx::query(
            "INSERT INTO chat_messages (session_id, seq, role, body_md)
             VALUES ($1, (SELECT coalesce(max(seq), 0) + 1 FROM chat_messages WHERE session_id = $1), $2, $3)",
        )
        .bind(session)
        .bind(role)
        .bind(body)
        .execute(&e.pool)
        .await
        .unwrap();
    }
    let all = e.runner.local_chat_history(session, turn, 1000).await;
    let got: Vec<(&str, &str)> = all
        .iter()
        .map(|m| (m.role.as_str(), m.content.as_str()))
        .collect();
    assert_eq!(
        got,
        vec![
            ("user", "first"),
            ("assistant", "reply one"),
            ("user", "second"),
            ("assistant", "reply two"),
        ]
    );
    // A budget for the newest message only clips nothing older in.
    let few = e.runner.local_chat_history(session, turn, 12).await;
    let got: Vec<&str> = few.iter().map(|m| m.content.as_str()).collect();
    assert_eq!(got, vec!["reply two"]);
    // A budget smaller than the newest message clips it.
    let clipped = e.runner.local_chat_history(session, turn, 5).await;
    assert_eq!(clipped.len(), 1);
    assert_eq!(clipped[0].content, "reply");
    e.finish().await;
}

// The provider's API key is resolved after the reply streamer starts, and
// a reply that echoes it is still scrubbed from the streamed deltas.
#[test]
fn streamed_deltas_never_carry_the_provider_api_key() {
    // Split so the repository's secret scan doesn't read it as a real key.
    const API_KEY: &str = concat!("sk-", "local-0123456789abcdef");
    big_stack(|| async {
        let Some(mut e) = setup().await else { return };
        // base64("0123456789abcdef0123456789abcdef")
        let secret_box = Arc::new(
            SecretBox::new("MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=")
                .unwrap()
                .unwrap(),
        );
        let deltas = Arc::new(CapturePublisher::default());
        {
            let r = Arc::get_mut(&mut e.runner).expect("sole runner handle");
            r.secret_box = Some(Arc::clone(&secret_box));
            r.events = Some(deltas.clone());
        }
        let (url, seen, server) =
            fake_provider_replying(|_| format!("Your key is {API_KEY}.")).await;
        LocalModels {
            secret_box: Some(secret_box),
            ..LocalModels::new(e.pool.clone())
        }
        .upsert_provider(
            e.ws,
            UpsertProviderInput {
                name: "LAN model".into(),
                kind: KIND_OPENAI_COMPAT.into(),
                base_url: url,
                api_key: Some(API_KEY.into()),
                default_model: "lan-model".into(),
                enabled: Some(true),
                ..UpsertProviderInput::default()
            },
        )
        .await
        .unwrap();
        let chat = local_chat(&e, "What's my key?").await;
        run_turn(&e.runner, &e, chat).await;
        assert_eq!(chat_state(&e, chat).await, "idle");
        assert_eq!(
            seen.lock().unwrap()[0].0,
            format!("Bearer {API_KEY}"),
            "the provider got the key"
        );

        let streamed: String = deltas.deltas().iter().map(|d| d.delta.as_str()).collect();
        assert!(streamed.contains("Your key is"), "{streamed:?}");
        assert!(!streamed.contains(API_KEY), "{streamed:?}");
        server.abort();
        e.finish().await;
    });
}
