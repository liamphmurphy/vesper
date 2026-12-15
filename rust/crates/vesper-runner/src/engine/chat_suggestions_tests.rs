//! Tests for `chat_suggestions.rs`: parsing a model's reply and generating starters.

use std::path::Path;
use std::sync::Arc;

use chrono::Utc;
use serde_json::{Value, json};
use uuid::Uuid;

use super::*;
use crate::engine::runner_sweep::TEMPORARY_CHAT_TTL;
use crate::engine::test_support::{Env, big_stack, setup};
use crate::runs::chat::{ChatInput, ChatMessageInput};
use crate::store::chat as qc;
use crate::store::chat_suggestions as qcs;

async fn suggestions(e: &Env) -> Option<Vec<ChatSuggestion>> {
    let raw = qcs::get_chat_suggestions(&e.pool, e.ws, e.me)
        .await
        .ok()??;
    Some(serde_json::from_value(raw).expect("unmarshal suggestions"))
}

async fn remember(e: &Env, typ: &str, title: &str, summary: &str) {
    sqlx::query(
        "INSERT INTO memories (workspace_id, user_id, title, summary, body, type, source)
         VALUES ($1, $2, $3, $4, $4, $5, 'manual')",
    )
    .bind(e.ws)
    .bind(e.me)
    .bind(title)
    .bind(summary)
    .bind(typ)
    .execute(&e.pool)
    .await
    .expect("insert memory");
}

async fn backdate_chats(e: &Env) {
    sqlx::query("UPDATE chat_sessions SET last_message_at = now() - interval '1 hour'")
        .execute(&e.pool)
        .await
        .expect("backdate chats");
}

async fn start_chat(e: &Env, body: &str) -> Uuid {
    e.runs
        .start_chat(
            e.ws,
            e.me,
            ChatInput {
                message: Some(ChatMessageInput::with_body(body.to_string())),
                ..ChatInput::default()
            },
        )
        .await
        .expect("start chat")
        .id
}

async fn chat_state(e: &Env, id: Uuid) -> String {
    qc::get_chat_session(&e.pool, id, e.ws)
        .await
        .expect("get chat")
        .expect("chat exists")
        .state
}

/// Settles each chat's queued turn the way a finished Node Link turn leaves
/// it: turns done, run waiting on the person, chat idle. The suggestions
/// worker only cares that the conversation is idle, not how the turn ran.
async fn settle_chats_idle(e: &Env, ids: &[Uuid]) {
    for &id in ids {
        let chat = qc::get_chat_session(&e.pool, id, e.ws)
            .await
            .expect("get chat")
            .expect("chat exists");
        let run_id = chat.current_run_id.expect("chat has a run");
        let run = crate::store::runs::get_run(&e.pool, run_id, e.ws)
            .await
            .expect("get run")
            .expect("run exists");
        let mut tx = e.pool.begin().await.expect("begin");
        qc::finish_unfinished_chat_turns(&mut *tx, run_id)
            .await
            .expect("finish turns");
        crate::engine::chat::idle_chat(&mut tx, &chat, &run, "idle")
            .await
            .expect("idle chat");
        tx.commit().await.expect("commit");
        assert_eq!(chat_state(e, id).await, "idle");
    }
}

fn harness_calls(path: &Path) -> Vec<Value> {
    let raw = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(err) => panic!("read harness log: {err}"),
    };
    raw.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| serde_json::from_str(l).expect("parse harness log line"))
        .collect()
}

#[test]
fn parse_chat_suggestions_validates_and_sanitizes() {
    let entry = |title: &str, prompt: &str, icon: &str| {
        format!(r#"{{"title":"{title}","prompt":"{prompt}","icon":"{icon}"}}"#)
    };
    let four = format!(
        "{}{}",
        format!("{},", entry("Title", "A prompt", "dice")).repeat(3),
        entry("Last", "Final prompt", "bad")
    );
    let got = parse_chat_suggestions(&format!("```json\n[{four}]\n```")).expect("parse valid");
    assert_eq!(got.len(), 4);
    assert_eq!(got[0].icon, "dice");
    assert_eq!(got[3].icon, "msg");

    let long_title = entry(
        &"x".repeat(CHAT_SUGGESTION_TITLE_SIZE + 1),
        "A prompt",
        "dice",
    );
    let cases = [
        ("prose", "I can't help with that.".to_string()),
        ("malformed", "[{]".to_string()),
        (
            "too few",
            format!("[{}]", entry("Title", "A prompt", "dice")),
        ),
        (
            "too long",
            format!(
                "[{}{}]",
                format!("{},", entry("Title", "A prompt", "dice")).repeat(3),
                long_title
            ),
        ),
        (
            "blank",
            format!(
                "[{}{}]",
                format!("{},", entry("Title", "A prompt", "dice")).repeat(3),
                entry(" ", "A prompt", "dice")
            ),
        ),
    ];
    for (name, answer) in cases {
        match parse_chat_suggestions(&answer) {
            Ok(out) => panic!("{name}: accepted {out:?}"),
            Err(err) => {
                assert!(
                    !err.to_string().contains("can't help"),
                    "{name}: error repeats the model's text: {err}"
                );
            }
        }
    }

    let five = format!(
        "{}{}",
        format!("{},", entry("Title", "A prompt", "dice")).repeat(4),
        entry("Fifth", "A prompt", "dice")
    );
    let got = parse_chat_suggestions(&format!("[{five}]")).expect("five entries");
    assert_eq!(got.len(), 4);
}

#[test]
fn chat_suggestions_generated_once_from_safe_context() {
    big_stack(|| async {
        let Some(e) = setup().await else { return };
        let log = e.dir.path().join("harness.log");
        e.setenv("FAKE_HARNESS_LOG", log.to_str().unwrap());
        e.setenv("FAKE_HARNESS_MODE", "chat");

        let chat_id = start_chat(&e, "Planning a dungeon crawl").await;
        settle_chats_idle(&e, &[chat_id]).await;
        remember(
            &e,
            "project",
            "Writing a novel",
            "A sci-fi book about traded emotions",
        )
        .await;
        remember(
            &e,
            "life",
            "Private diagnosis",
            "Something the grid must not show",
        )
        .await;

        // A conversation that only just happened is left to settle.
        e.setenv("FAKE_HARNESS_MODE", "suggestions");
        let before = harness_calls(&log).len();
        e.runner.sweep(&e.ctx).await;
        e.runner.wait().await;
        assert_eq!(harness_calls(&log).len(), before);
        assert!(suggestions(&e).await.is_none());

        backdate_chats(&e).await;
        e.runner.sweep(&e.ctx).await;
        e.runner.wait().await;
        let got = suggestions(&e).await.expect("generated suggestions");
        assert_eq!(got.len(), 4);
        assert_eq!(got[0].icon, "dice");
        assert_eq!(got[1].icon, "msg");

        let calls = harness_calls(&log);
        assert_eq!(calls.len(), before + 1);
        let call = calls.last().unwrap();
        let prompt = call["full_prompt"].as_str().unwrap_or("");
        for want in ["Writing a novel", "Planning a dungeon crawl"] {
            assert!(prompt.contains(want), "prompt missing {want:?}");
        }
        for not in ["Private diagnosis", "Chat reply"] {
            assert!(!prompt.contains(not), "prompt leaked {not:?}");
        }
        assert_eq!(call["model"].as_str(), Some("claude-haiku-5-5"));
        assert!(
            !call["cwd"]
                .as_str()
                .unwrap_or("")
                .contains(&chat_id.to_string()),
            "ran in the chat's workspace: {}",
            call["cwd"]
        );

        // New activity doesn't regenerate inside the retry window, but does after it.
        sqlx::query("UPDATE chat_suggestions SET generated_at = now() - interval '1 hour'")
            .execute(&e.pool)
            .await
            .expect("backdate generated_at");
        sqlx::query("UPDATE chat_sessions SET last_message_at = now() - interval '6 minutes'")
            .execute(&e.pool)
            .await
            .expect("update last_message_at");
        e.runner.sweep(&e.ctx).await;
        e.runner.wait().await;
        assert_eq!(harness_calls(&log).len(), before + 1);

        sqlx::query("UPDATE chat_suggestions SET attempted_at = now() - interval '7 hours'")
            .execute(&e.pool)
            .await
            .expect("backdate attempted_at");
        e.runner.sweep(&e.ctx).await;
        e.runner.wait().await;
        assert_eq!(harness_calls(&log).len(), before + 2);

        e.finish().await;
    });
}

#[test]
fn chat_suggestions_bad_answer_keeps_nothing_and_backs_off() {
    big_stack(|| async {
        let Some(e) = setup().await else { return };
        let log = e.dir.path().join("harness.log");
        e.setenv("FAKE_HARNESS_LOG", log.to_str().unwrap());
        e.setenv("FAKE_HARNESS_MODE", "chat");

        let chat_id = start_chat(&e, "Hello there").await;
        settle_chats_idle(&e, &[chat_id]).await;
        let before = harness_calls(&log).len();
        backdate_chats(&e).await; // "chat" mode answers with prose, not suggestions

        e.runner.sweep(&e.ctx).await;
        e.runner.wait().await;
        e.runner.sweep(&e.ctx).await;
        e.runner.wait().await;

        assert_eq!(harness_calls(&log).len(), before + 1);
        assert!(suggestions(&e).await.is_none());

        e.finish().await;
    });
}

#[tokio::test]
async fn forget_clears_suggestions_and_discards_in_flight_batch() {
    let Some(e) = setup().await else { return };
    let claimed = qcs::claim_chat_suggestions(&e.pool, e.ws, e.me, Utc::now())
        .await
        .expect("claim")
        .expect("claimed row");
    let items = json!([{"title": "t", "prompt": "p", "icon": "msg"}]);
    let saved = qcs::save_chat_suggestions(&e.pool, &items, e.ws, e.me, claimed)
        .await
        .expect("save");
    assert_eq!(saved, 1);

    // Forgetting a memory clears the chat_suggestions row.
    qcs::clear_chat_suggestions(&e.pool, e.ws, e.me)
        .await
        .expect("clear");
    assert!(suggestions(&e).await.is_none());

    let late = qcs::save_chat_suggestions(&e.pool, &items, e.ws, e.me, claimed)
        .await
        .expect("late save");
    assert_eq!(late, 0);

    e.finish().await;
}

#[test]
fn clearing_suggestions_regenerates_on_next_sweep() {
    big_stack(|| async {
        let Some(e) = setup().await else { return };
        e.setenv("FAKE_HARNESS_MODE", "chat");
        let keep = start_chat(&e, "Keep working on the renderer").await;
        let gone = start_chat(&e, "Throwaway question").await;
        settle_chats_idle(&e, &[keep, gone]).await;

        e.setenv("FAKE_HARNESS_MODE", "suggestions");
        backdate_chats(&e).await;
        e.runner.sweep(&e.ctx).await;
        e.runner.wait().await;
        assert_eq!(suggestions(&e).await.expect("initial").len(), 4);

        // Deleting a regular chat clears the batch immediately, and the next sweep
        // replaces it instead of backing off for 6 hours.
        e.runs
            .delete_chat(e.ws, e.me, gone)
            .await
            .expect("delete chat");
        assert!(suggestions(&e).await.is_none());
        e.runner.sweep(&e.ctx).await;
        e.runner.wait().await;
        assert_eq!(suggestions(&e).await.expect("regenerated").len(), 4);

        // Same after clearing suggestions (as memory.Forget does).
        qcs::clear_chat_suggestions(&e.pool, e.ws, e.me)
            .await
            .expect("clear");
        assert!(suggestions(&e).await.is_none());
        e.runner.sweep(&e.ctx).await;
        e.runner.wait().await;
        assert_eq!(suggestions(&e).await.expect("regenerated 2").len(), 4);

        e.finish().await;
    });
}

#[test]
fn deleting_temporary_or_hidden_chat_keeps_suggestions() {
    big_stack(|| async {
        let Some(mut e) = setup().await else { return };
        Arc::get_mut(&mut e.runner)
            .expect("exclusive runner")
            .scheduled = Some(e.runs.clone());

        let log = e.dir.path().join("harness.log");
        e.setenv("FAKE_HARNESS_LOG", log.to_str().unwrap());
        e.setenv("FAKE_HARNESS_MODE", "chat");

        let keep = start_chat(&e, "Regular conversation").await;
        let temp_manual = e
            .runs
            .start_chat(
                e.ws,
                e.me,
                ChatInput {
                    title: "Temp manual".into(),
                    temporary: true,
                    message: Some(ChatMessageInput::with_body("Ephemeral 1".into())),
                    ..ChatInput::default()
                },
            )
            .await
            .expect("temp manual")
            .id;
        let temp_expired = e
            .runs
            .start_chat(
                e.ws,
                e.me,
                ChatInput {
                    title: "Temp expired".into(),
                    temporary: true,
                    message: Some(ChatMessageInput::with_body("Ephemeral 2".into())),
                    ..ChatInput::default()
                },
            )
            .await
            .expect("temp expired")
            .id;
        let hidden = e
            .runs
            .start_chat(
                e.ws,
                e.me,
                ChatInput {
                    title: "Hidden chat".into(),
                    hidden: true,
                    message: Some(ChatMessageInput::with_body("Internal".into())),
                    ..ChatInput::default()
                },
            )
            .await
            .expect("hidden")
            .id;

        settle_chats_idle(&e, &[keep, temp_manual, temp_expired, hidden]).await;

        e.setenv("FAKE_HARNESS_MODE", "suggestions");
        backdate_chats(&e).await;
        e.runner.sweep(&e.ctx).await;
        e.runner.wait().await;
        assert_eq!(suggestions(&e).await.expect("initial").len(), 4);
        let calls_after_gen = harness_calls(&log).len();

        e.runs
            .delete_chat(e.ws, e.me, hidden)
            .await
            .expect("delete hidden");
        e.runs
            .delete_chat(e.ws, e.me, temp_manual)
            .await
            .expect("delete temp manual");
        assert_eq!(
            suggestions(&e).await.expect("kept after hidden/temp").len(),
            4
        );

        // Expire temp_expired past TEMPORARY_CHAT_TTL and sweep: it should be
        // deleted without clearing or regenerating suggestions.
        let expired_at =
            Utc::now() - chrono::Duration::seconds((TEMPORARY_CHAT_TTL.as_secs() + 3600) as i64);
        sqlx::query("UPDATE chat_sessions SET last_message_at = $1 WHERE id = $2")
            .bind(expired_at)
            .bind(temp_expired)
            .execute(&e.pool)
            .await
            .expect("expire temp chat");
        e.runner.sweep(&e.ctx).await;
        e.runner.wait().await;

        assert!(
            qc::get_chat_session(&e.pool, temp_expired, e.ws)
                .await
                .expect("check expired")
                .is_none(),
            "expired temporary chat was not swept"
        );
        assert_eq!(
            suggestions(&e).await.expect("kept after temp sweep").len(),
            4
        );
        assert_eq!(harness_calls(&log).len(), calls_after_gen);

        e.finish().await;
    });
}
