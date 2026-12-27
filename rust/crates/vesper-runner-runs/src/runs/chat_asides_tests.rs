//! Tests of asides. The check that queueing a follow-up on an aside
//! conflicts is left out: follow-ups aren't ported yet.

use std::sync::Arc;

use chrono::Duration;
use serde_json::{Value, json};
use vesper_db::testdb;
use vesper_harness::agentdef::{HARNESS_CLAUDE_CODE, HARNESS_CODEX, Mode, OPTION_ASIDE};

use super::*;
use crate::chatmodels::{DiscoverError, Model};
use crate::personas::service as personas;
use crate::runs::chat_fork::ForkChatInput;
use crate::runs::spec;
use crate::store::chat::{AppendChatMessageParams, ListChatsForUserParams, append_chat_message};

fn live_event(typ: &str, payload: Value) -> LiveTurnEventsRow {
    LiveTurnEventsRow {
        typ: typ.to_owned(),
        payload: payload.to_string(),
    }
}

/// A long reply's opening steps reach the aside as an outline, not dropped:
/// the aside has to see what the reply set out to do, not only its last
/// steps.
#[test]
fn render_live_turn_keeps_long_reply_from_its_start() {
    let mut rows = vec![live_event(
        "message",
        json!({"role": "assistant", "text": "Plan: migrate the retry queue to\nexponential backoff."}),
    )];
    for i in 0..150 {
        rows.push(live_event(
            "tool_call",
            json!({"tool": "Read", "input": {"file_path": format!("/repo/f{i:03}.go")}}),
        ));
        rows.push(live_event(
            "tool_result",
            json!({"output": "ok ".repeat(150)}),
        ));
        if i == 3 {
            rows.push(live_event(
                "tool_result",
                json!({"output": "go: build failed", "is_error": true}),
            ));
        }
    }
    rows.push(live_event(
        "message",
        json!({"role": "assistant", "text": "Now running the tests."}),
    ));

    let got = render_live_turn(&rows, Duration::seconds(90));

    let (before, after) = got
        .split_once("Latest steps, in full:")
        .unwrap_or_else(|| panic!("no full section:\n{got}"));
    for want in [
        "Earlier steps, in brief:",
        "- You wrote: Plan: migrate the retry queue to exponential backoff.",
        r#"- Called Read {"file_path":"/repo/f000.go"}"#,
        "- Error: go: build failed",
    ] {
        assert!(before.contains(want), "outline lacks {want:?}:\n{before}");
    }
    assert!(
        !before.contains("ok ok"),
        "a successful result reached the outline:\n{before}"
    );
    assert!(
        !got.contains("earliest steps left out"),
        "steps were dropped though the outline has room:\n{got}"
    );
    assert!(
        after.contains("Called Read {\"file_path\":\"/repo/f149.go\"}")
            && after.contains("> Now running the tests."),
        "latest steps aren't in full:\n{after}"
    );
    let n = got.chars().count();
    assert!(
        n <= ASIDE_SNAPSHOT_RUNES + ASIDE_OUTLINE_RUNES + 500,
        "snapshot is {n} runes, over its budget"
    );
    assert!(got.contains("(for 1m30s so far)"), "{got}");
}

/// A short reply is given in full, with no outline.
#[test]
fn render_live_turn_short_reply_in_full() {
    let got = render_live_turn(
        &[
            live_event(
                "message",
                json!({"role": "assistant", "text": "Working on it."}),
            ),
            live_event(
                "tool_call",
                json!({"tool": "Bash", "input": {"command": "go test ./..."}}),
            ),
        ],
        Duration::seconds(1),
    );
    assert!(
        !got.contains("in brief") && !got.contains("left out"),
        "a short reply was outlined:\n{got}"
    );
    assert!(
        got.contains("Working on it.")
            && got.contains(r#"Called Bash {"command":"go test ./..."}"#),
        "short reply incomplete:\n{got}"
    );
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
    personas::Service { pool: pool.clone() }
        .create(
            personas::Owner {
                workspace_id: me.workspace_id,
                user_id: me.id,
            },
            &personas::NewInput {
                name: "Pair".to_owned(),
                is_default: true,
                code: Some(true),
                repos: Some(vec!["https://github.com/acme/app".to_owned()]),
                ..personas::NewInput::default()
            },
        )
        .await
        .unwrap();
    Some(Env {
        svc: Service::new(pool),
        ws: me.workspace_id,
        user: me.id,
        _db: db,
    })
}

impl Env {
    async fn start(&self, body: Option<&str>) -> ChatSession {
        self.svc
            .start_chat(
                self.ws,
                self.user,
                ChatInput {
                    message: body.map(|b| ChatMessageInput {
                        body: b.to_owned(),
                        ..ChatMessageInput::default()
                    }),
                    ..ChatInput::default()
                },
            )
            .await
            .unwrap()
    }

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

    async fn messages(&self, id: Uuid) -> Vec<ChatMessage> {
        qc::list_chat_messages(&self.svc.pool, id, 0, 200)
            .await
            .unwrap()
    }

    async fn user_messages(&self, id: Uuid) -> Vec<String> {
        self.messages(id)
            .await
            .into_iter()
            .filter(|m| m.role == "user")
            .map(|m| m.body_md)
            .collect()
    }

    async fn prompt_of(&self, chat: &ChatSession) -> String {
        let turns = q::list_turns(&self.svc.pool, chat.current_run_id.unwrap())
            .await
            .unwrap();
        assert_eq!(turns.len(), 1, "turns of {}", chat.id);
        turns[0].input_message.clone()
    }

    async fn upsert_code_review(
        &self,
        chat: Uuid,
        branch: &str,
        commits: Value,
        files: Value,
        live: bool,
    ) {
        sqlx::query(
            "INSERT INTO chat_code_reviews (chat_id, repo_url, branch, base_sha, head_sha, commits, files, dirty, live, tree)
             VALUES ($1, 'https://github.com/acme/app', $2, '1111111222222', 'abc1234567890', $3, $4, true, $5, '[]')",
        )
        .bind(chat)
        .bind(branch)
        .bind(commits)
        .bind(files)
        .bind(live)
        .execute(&self.svc.pool)
        .await
        .unwrap();
    }

    async fn aside_spec(&self, chat: &ChatSession) -> vesper_harness::agentdef::Resolved {
        let run = q::get_run(&self.svc.pool, chat.current_run_id.unwrap(), self.ws)
            .await
            .unwrap()
            .unwrap();
        spec(&run).unwrap()
    }
}

fn is_conflict<T>(r: &Result<T, AppError>) -> bool {
    matches!(r, Err(AppError::Conflict { .. }))
}

fn is_invalid<T>(r: &Result<T, AppError>) -> bool {
    matches!(r, Err(AppError::Invalid { .. }))
}

/// An aside is a hidden, read-only chat answered by a fresh session that
/// sees the parent's running reply; it never touches the parent's
/// conversation.
#[tokio::test]
async fn chat_aside() {
    let Some(e) = env().await else { return };
    let parent = e.start(Some("fix the flaky retry test")).await;
    let r = e
        .svc
        .start_chat_aside(e.ws, e.user, parent.id, "   ", None)
        .await;
    assert!(r.is_err(), "an empty aside was accepted");

    // What the running reply has done so far.
    let run = e.chat(parent.id).await.current_run_id.unwrap();
    for (typ, payload) in [
        (
            "message",
            json!({"role": "assistant", "text": "Reproducing it first."}),
        ),
        (
            "tool_call",
            json!({"id": "t1", "tool": "Bash", "input": {"command": "go test ./runner -count=50"}}),
        ),
        (
            "tool_result",
            json!({"id": "t1", "tool": "Bash", "output": "--- FAIL: TestRetry (2.00s)\nFAIL 3 of 50"}),
        ),
    ] {
        q::add_run_event(&e.svc.pool, run, typ, &payload)
            .await
            .unwrap();
    }

    // The code it has changed so far, as the runner's live review records it.
    e.upsert_code_review(
        parent.id,
        "fix/flaky-retry",
        json!([]),
        json!([{
            "path": "runner/retry.go", "status": "modified", "additions": 1, "deletions": 1,
            "patch": "@@ -40 +40 @@\n-time.Sleep(time.Second)\n+time.Sleep(backoff(attempt))",
        }]),
        true,
    )
    .await;

    let aside = e
        .svc
        .start_chat_aside(
            e.ws,
            e.user,
            parent.id,
            "how many runs failed so far?",
            None,
        )
        .await
        .unwrap();
    assert!(
        aside.hidden
            && aside.parent_chat_id == Some(parent.id)
            && aside.repo_url.is_none()
            && aside.state == "running",
        "aside chat {aside:?}"
    );
    assert!(
        aside.harness == parent.harness && aside.model == parent.model,
        "aside runs {}/{}, parent {}/{}",
        aside.harness,
        aside.model,
        parent.harness,
        parent.model
    );
    assert_eq!(
        e.user_messages(aside.id).await,
        ["how many runs failed so far?"],
        "aside stored more than the question"
    );
    assert_eq!(
        e.user_messages(parent.id).await.len(),
        1,
        "the aside reached the parent's conversation"
    );
    let c = e.chat(parent.id).await;
    assert!(
        c.state == "running" && c.current_run_id == Some(run),
        "the aside disturbed the running reply: {c:?}"
    );

    // Its turn sees the conversation, the live reply and the question, and
    // isn't asked to retitle.
    let prompt = e.prompt_of(&aside).await;
    for want in [
        "fix the flaky retry test",
        "Reproducing it first.",
        "Called Bash",
        "go test ./runner -count=50",
        "FAIL 3 of 50",
        "Branch diff snapshot",
        "branch fix/flaky-retry",
        "modified runner/retry.go (+1/-1)",
        "+time.Sleep(backoff(attempt))",
        "this is an aside",
        "how many runs failed so far?",
    ] {
        assert!(
            prompt.contains(want),
            "aside prompt lacks {want:?}:\n{prompt}"
        );
    }
    assert!(
        !prompt.contains("different harness or model"),
        "an aside was told other models answered the conversation"
    );
    assert!(
        !prompt.contains("set_chat_title"),
        "an aside was asked to title itself"
    );

    // Read-only, whatever the persona answering the parent may do.
    let spec = e.aside_spec(&aside).await;
    assert!(
        spec.harness_options.get(OPTION_ASIDE).map(String::as_str) == Some("true")
            && spec.harness_options.get("sandbox").map(String::as_str) == Some("read-only")
            && spec.mode("repo:write") != Mode::Allowed
            && spec.mcp_servers.is_empty(),
        "aside spec isn't read-only: {:?} {:?}",
        spec.harness_options,
        spec.scopes
    );

    // Hidden from the chat list; listed under its parent.
    let list = qc::list_chats_for_user(
        &e.svc.pool,
        &ListChatsForUserParams {
            workspace_id: e.ws,
            created_by: e.user,
            persona_filter: "all".to_owned(),
            space_filter: "all".to_owned(),
            row_limit: 50,
            ..ListChatsForUserParams::default()
        },
    )
    .await
    .unwrap();
    assert!(
        list.iter().all(|c| c.id != aside.id),
        "the aside is in the chat list"
    );
    let asides = e
        .svc
        .list_chat_asides(e.ws, e.user, parent.id)
        .await
        .unwrap();
    assert!(
        asides.len() == 1 && asides[0].id == aside.id,
        "parent's asides {asides:?}"
    );

    // At most MAX_LIVE_ASIDES answer at once.
    for _ in 1..MAX_LIVE_ASIDES {
        e.svc
            .start_chat_aside(e.ws, e.user, parent.id, "still there?", None)
            .await
            .unwrap();
    }
    let r = e
        .svc
        .start_chat_aside(e.ws, e.user, parent.id, "one too many", None)
        .await;
    assert!(is_conflict(&r), "aside past the limit: {r:?}");

    // Once it has answered, its segment ends, and the parent's revision
    // moves so its clients refetch the asides.
    e.end_turn(aside.id, "idle").await;
    let revision = |id| {
        let pool = e.svc.pool.clone();
        let ws = e.ws;
        async move {
            qc::get_chat_session(&pool, id, ws)
                .await
                .unwrap()
                .unwrap()
                .revision
        }
    };
    let before = revision(parent.id).await;
    let mut conn = e.svc.pool.acquire().await.unwrap();
    end_aside(&mut conn, aside.id).await.unwrap();
    drop(conn);
    let r = q::get_run(&e.svc.pool, aside.current_run_id.unwrap(), e.ws)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(r.state, "completed", "answered aside's run is {}", r.state);
    assert!(
        revision(parent.id).await > before,
        "ending an aside must bump its parent's revision"
    );

    // Nothing running: there's nothing to ask about.
    e.end_turn(parent.id, "idle").await;
    let r = e
        .svc
        .start_chat_aside(e.ws, e.user, parent.id, "and now?", None)
        .await;
    assert!(is_conflict(&r), "aside on an idle chat: {r:?}");

    // Deleting the chat deletes its asides.
    e.svc.delete_chat(e.ws, e.user, parent.id).await.unwrap();
    let gone = qc::get_chat_session(&e.svc.pool, aside.id, e.ws)
        .await
        .unwrap();
    assert!(gone.is_none(), "the aside outlived its chat");
}

/// A thread is an aside anchored to one message: it can start while nothing
/// runs, its first turn sees that message, and the person can keep replying.
#[tokio::test]
async fn chat_thread() {
    let Some(e) = env().await else { return };
    let parent = e
        .start(Some("compare kokoro and piper for local tts"))
        .await;
    e.end_turn(parent.id, "idle").await;
    let msgs = e.messages(parent.id).await;
    assert!(!msgs.is_empty(), "no parent messages");
    let anchor = msgs[0].id;

    // Without an anchor an idle chat has nothing to ask about; with one it does.
    let r = e
        .svc
        .start_chat_aside(e.ws, e.user, parent.id, "why these two?", None)
        .await;
    assert!(is_conflict(&r), "unanchored aside on an idle chat: {r:?}");
    let thread = e
        .svc
        .start_chat_aside(e.ws, e.user, parent.id, "why these two?", Some(anchor))
        .await
        .unwrap();
    assert!(
        thread.anchor_message_id == Some(anchor)
            && thread.parent_chat_id.is_some()
            && thread.hidden,
        "thread chat {thread:?}"
    );
    assert!(
        thread.title.starts_with("Thread: "),
        "thread titled {:?}",
        thread.title
    );
    let prompt = e.prompt_of(&thread).await;
    for want in [
        "The message this thread is about",
        "compare kokoro and piper",
        "this is a thread",
        "why these two?",
    ] {
        assert!(
            prompt.contains(want),
            "thread prompt lacks {want:?}:\n{prompt}"
        );
    }
    assert!(
        !prompt.contains("still running"),
        "a thread on an idle chat was told about a running reply"
    );
    assert_eq!(
        e.user_messages(parent.id).await.len(),
        1,
        "the thread reached the parent's conversation"
    );

    // The person keeps replying in it once it has answered: its run waits,
    // as a chat's does.
    e.end_turn(thread.id, "idle").await;
    e.svc
        .post_chat_message(
            e.ws,
            e.user,
            thread.id,
            ChatMessageInput {
                body: "and for long texts?".to_owned(),
                ..ChatMessageInput::default()
            },
        )
        .await
        .unwrap();
    let got = e.user_messages(thread.id).await;
    assert!(
        got.len() == 2 && got[1] == "and for long texts?",
        "thread messages {got:?}"
    );

    // The anchor must be a person's or persona's message of this very chat.
    let other = e.start(Some("unrelated")).await;
    let foreign = e.messages(other.id).await;
    let r = e
        .svc
        .start_chat_aside(e.ws, e.user, parent.id, "?", Some(foreign[0].id))
        .await;
    assert!(is_invalid(&r), "thread on another chat's message: {r:?}");
}

#[tokio::test]
async fn chat_second_opinion() {
    let Some(mut e) = env().await else { return };
    e.svc.model_discovery = Some(Arc::new(|harness, _key| {
        Box::pin(async move {
            let m = |id: &str, label: &str| {
                Ok::<_, DiscoverError>(vec![Model {
                    id: id.to_owned(),
                    label: label.to_owned(),
                    default: true,
                    ..Model::default()
                }])
            };
            match harness.as_str() {
                HARNESS_CLAUDE_CODE => m("claude-sonnet-4-6", "Sonnet 4.6"),
                HARNESS_CODEX => m("gpt-5.4", "GPT-5.4"),
                _ => m("default", "Default"),
            }
        })
    }));

    // Empty idle chat with no messages or code reviews cannot start a second opinion.
    let empty = e.start(None).await;
    let r = e
        .svc
        .start_chat_aside_with(
            e.ws,
            e.user,
            empty.id,
            AsideInput {
                second_opinion: true,
                harness: HARNESS_CODEX.to_owned(),
                ..AsideInput::default()
            },
        )
        .await;
    assert!(
        is_conflict(&r),
        "empty idle chat second opinion: got {r:?}, want conflict"
    );

    let parent = e.start(Some("implement optimistic locking")).await;
    e.end_turn(parent.id, "idle").await;
    let reply = append_chat_message(
        &e.svc.pool,
        &AppendChatMessageParams {
            session_id: parent.id,
            role: "assistant".to_owned(),
            body_md: "Added revision check in store/lock.go.".to_owned(),
            context_refs: json!([]),
            citations: json!([]),
            ..AppendChatMessageParams::default()
        },
    )
    .await
    .unwrap()
    .unwrap();
    let before_parent = e.chat(parent.id).await;
    let repo_url = "https://github.com/acme/app";
    e.upsert_code_review(
        parent.id,
        "feat/optimistic",
        json!([{"sha": "abc1234567890", "subject": "Add optimistic revision check"}]),
        json!([{
            "path": "store/lock.go", "status": "modified", "additions": 2, "deletions": 0,
            "patch": "@@ -10,0 +11,2 @@\n+if rev != cur {\n+  return ErrConflict\n+}",
        }]),
        false,
    )
    .await;

    // Unknown repository filter fails validation (422).
    let r = e
        .svc
        .start_chat_aside_with(
            e.ws,
            e.user,
            parent.id,
            AsideInput {
                second_opinion: true,
                harness: HARNESS_CODEX.to_owned(),
                repository: "https://github.com/acme/other".to_owned(),
                ..AsideInput::default()
            },
        )
        .await;
    assert!(
        is_invalid(&r),
        "unknown repository filter: got {r:?}, want validation error"
    );

    // Empty body defaults prompt; nil anchor auto-anchors to newest assistant
    // reply; parent chat's harness/model/run stays untouched.
    let aside = e
        .svc
        .start_chat_aside_with(
            e.ws,
            e.user,
            parent.id,
            AsideInput {
                second_opinion: true,
                harness: HARNESS_CODEX.to_owned(),
                repository: repo_url.to_owned(),
                ..AsideInput::default()
            },
        )
        .await
        .unwrap();
    assert!(
        aside.second_opinion && aside.hidden && aside.parent_chat_id == Some(parent.id),
        "unexpected second opinion chat: {aside:?}"
    );
    assert_eq!(
        aside.anchor_message_id,
        Some(reply.id),
        "expected auto-anchor to {}",
        reply.id
    );
    assert!(
        aside.harness == HARNESS_CODEX && aside.model == "gpt-5.4",
        "second opinion selection = {}/{}, want codex/gpt-5.4",
        aside.harness,
        aside.model
    );
    let after_parent = e.chat(parent.id).await;
    assert!(
        after_parent.harness == before_parent.harness
            && after_parent.model == before_parent.model
            && after_parent.current_run_id.is_some()
            && after_parent.current_run_id == before_parent.current_run_id,
        "parent chat was mutated: before={before_parent:?} after={after_parent:?}"
    );
    assert_eq!(
        e.user_messages(parent.id).await.len(),
        1,
        "second opinion polluted parent user messages"
    );

    let prompt = e.prompt_of(&aside).await;
    for want in [
        "implement optimistic locking",
        "Added revision check in store/lock.go.",
        "feat/optimistic",
        "abc1234",
        "store/lock.go",
        "+if rev != cur",
        "second-opinion aside",
        "Give an independent second opinion on this reply",
    ] {
        assert!(
            prompt.contains(want),
            "second opinion prompt lacks {want:?}:\n{prompt}"
        );
    }

    let spec = e.aside_spec(&aside).await;
    assert!(
        spec.harness_options.get(OPTION_ASIDE).map(String::as_str) == Some("true")
            && spec.harness_options.get("sandbox").map(String::as_str) == Some("read-only")
            && spec.mode("repo:write") != Mode::Allowed,
        "second opinion spec not read-only: {:?} {:?}",
        spec.harness_options,
        spec.scopes
    );

    // Forking a second opinion adopts the harness and model it was asked on,
    // pinned, with the parent's settings.
    let critique = e.messages(aside.id).await;
    let forked = e
        .svc
        .fork_chat(
            e.ws,
            e.user,
            aside.id,
            ForkChatInput {
                message_id: critique.last().unwrap().id,
                ..ForkChatInput::default()
            },
        )
        .await
        .unwrap();
    assert!(
        forked.harness == HARNESS_CODEX && forked.model == "gpt-5.4" && !forked.auto_model,
        "second opinion fork selection = {}/{} auto={}",
        forked.harness,
        forked.model,
        forked.auto_model
    );
    assert_eq!(forked.persona_id, after_parent.persona_id);
    let divider = e
        .messages(forked.id)
        .await
        .into_iter()
        .find(|m| m.role == "system")
        .expect("no divider in the fork");
    assert!(
        divider.body_md.contains("a second opinion (codex"),
        "divider {:?}",
        divider.body_md
    );
}

async fn append(e: &Env, chat: Uuid, role: &str, body: &str) -> ChatMessage {
    append_chat_message(
        &e.svc.pool,
        &AppendChatMessageParams {
            session_id: chat,
            role: role.to_owned(),
            body_md: body.to_owned(),
            context_refs: json!([]),
            citations: json!([]),
            ..AppendChatMessageParams::default()
        },
    )
    .await
    .unwrap()
    .unwrap()
}

/// Forking a thread promotes it into a top-level chat: the parent's messages
/// through the anchor, a divider, then the thread, with the parent's persona,
/// repositories and full tools, branched from the anchor's commit.
#[tokio::test]
async fn fork_thread_into_new_chat() {
    let Some(e) = env().await else { return };
    let parent = e.start(Some("compare kokoro and piper")).await;
    e.end_turn(parent.id, "idle").await;
    // The fork keeps the parent's Space, where coding happens.
    sqlx::query(
        "WITH sp AS (INSERT INTO chat_spaces (workspace_id, user_id, name) \
         VALUES ($1, $2, 'TTS') RETURNING id) \
         UPDATE chat_sessions SET space_id = (SELECT id FROM sp) WHERE id = $3",
    )
    .bind(e.ws)
    .bind(e.user)
    .bind(parent.id)
    .execute(&e.svc.pool)
    .await
    .unwrap();
    let reply = append(&e, parent.id, "assistant", "Kokoro is smaller.").await;
    let sha = "abcdef0123456789";
    qc::set_chat_message_git_ref(&e.svc.pool, reply.id, Some("feat/tts"), Some(sha))
        .await
        .unwrap();
    append(&e, parent.id, "user", "after the thread's anchor").await;
    let parent = e.chat(parent.id).await;

    let thread = e
        .svc
        .start_chat_aside(e.ws, e.user, parent.id, "why smaller?", Some(reply.id))
        .await
        .unwrap();
    e.end_turn(thread.id, "idle").await;
    let answer = append(&e, thread.id, "assistant", "Fewer parameters.").await;

    // The fork point must be one of the aside's own messages.
    let r = e
        .svc
        .fork_chat(
            e.ws,
            e.user,
            thread.id,
            ForkChatInput {
                message_id: reply.id,
                ..ForkChatInput::default()
            },
        )
        .await;
    assert!(matches!(r, Err(AppError::NotFound)), "{r:?}");

    let forked = e
        .svc
        .fork_chat(
            e.ws,
            e.user,
            thread.id,
            ForkChatInput {
                message_id: answer.id,
                branch_repo: true,
                ..ForkChatInput::default()
            },
        )
        .await
        .unwrap();
    assert!(
        !forked.hidden && forked.parent_chat_id.is_none() && forked.anchor_message_id.is_none(),
        "fork is still an aside: {forked:?}"
    );
    assert_eq!(forked.forked_from_chat_id, Some(parent.id));
    assert_eq!(forked.forked_from_message_id, Some(reply.id));
    assert_eq!(forked.title, "Fork of why smaller?");
    assert_eq!(forked.persona_id, parent.persona_id);
    assert_eq!(forked.repo_url, parent.repo_url);
    assert_eq!(forked.connector_ids, parent.connector_ids);
    assert_eq!(
        (
            forked.harness.as_str(),
            forked.model.as_str(),
            forked.auto_model
        ),
        (
            parent.harness.as_str(),
            parent.model.as_str(),
            parent.auto_model
        )
    );

    let copied: Vec<(String, String)> = e
        .messages(forked.id)
        .await
        .into_iter()
        .map(|m| (m.role, m.body_md))
        .collect();
    let roles: Vec<&str> = copied.iter().map(|(r, _)| r.as_str()).collect();
    assert_eq!(
        roles,
        ["user", "assistant", "system", "user", "assistant"],
        "{copied:?}"
    );
    assert_eq!(copied[1].1, "Kokoro is smaller.");
    assert!(
        copied[2].1.contains("a thread about the message above"),
        "{:?}",
        copied[2].1
    );
    assert_eq!(copied[3].1, "why smaller?");
    assert_eq!(copied[4].1, "Fewer parameters.");
    assert_eq!(e.chat(forked.id).await.last_read_seq, 5);

    let repos: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT repo_url, checkpoint_branch, fork_branch FROM chat_repositories WHERE chat_id = $1",
    )
    .bind(forked.id)
    .fetch_all(&e.svc.pool)
    .await
    .unwrap();
    let parent_repos: Vec<(String,)> =
        sqlx::query_as("SELECT repo_url FROM chat_repositories WHERE chat_id = $1")
            .bind(parent.id)
            .fetch_all(&e.svc.pool)
            .await
            .unwrap();
    assert_eq!(repos.len(), parent_repos.len(), "{repos:?}");
    assert!(!repos.is_empty(), "the parent's repository wasn't attached");
    assert_eq!(repos[0].1.as_deref(), Some(sha), "{repos:?}");
    assert!(
        repos[0]
            .2
            .as_deref()
            .is_some_and(|b| b.starts_with("feat/fork-")),
        "{repos:?}"
    );

    // Its first turn is a full session, not a read-only aside, and carries
    // the forked history.
    e.svc
        .post_chat_message(
            e.ws,
            e.user,
            forked.id,
            ChatMessageInput {
                body: "now make the switch".to_owned(),
                ..ChatMessageInput::default()
            },
        )
        .await
        .unwrap();
    let forked = e.chat(forked.id).await;
    let prompt = e.prompt_of(&forked).await;
    for want in [
        crate::runs::handoff::FORK_LEAD,
        "Kokoro is smaller.",
        "Fewer parameters.",
        "now make the switch",
    ] {
        assert!(prompt.contains(want), "{want:?} missing from {prompt}");
    }
    assert!(
        !prompt.contains("after the thread's anchor"),
        "a message after the anchor was forked:\n{prompt}"
    );
    let spec = e.aside_spec(&forked).await;
    assert!(
        !spec.harness_options.contains_key(OPTION_ASIDE)
            && spec.mode("repo:write") == Mode::Allowed,
        "fork is still read-only: {:?} {:?}",
        spec.harness_options,
        spec.scopes
    );
}

/// A live aside forks with the parent's messages saved by the time it was
/// asked, so the running reply's later messages stay out.
#[tokio::test]
async fn fork_live_aside_cuts_parent_at_the_question() {
    let Some(e) = env().await else { return };
    let parent = e.start(Some("run the migration")).await;
    let aside = e
        .svc
        .start_chat_aside(e.ws, e.user, parent.id, "which tables first?", None)
        .await
        .unwrap();
    // The main reply lands after the aside was asked.
    e.end_turn(parent.id, "idle").await;
    append(&e, parent.id, "assistant", "Migration finished.").await;
    e.end_turn(aside.id, "idle").await;
    append(&e, aside.id, "assistant", "users, then orders.").await;
    let question = e
        .messages(aside.id)
        .await
        .into_iter()
        .find(|m| m.role == "user")
        .unwrap();

    // Forking at the question leaves the answer out.
    let forked = e
        .svc
        .fork_chat(
            e.ws,
            e.user,
            aside.id,
            ForkChatInput {
                message_id: question.id,
                title: "Table order".to_owned(),
                ..ForkChatInput::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(forked.title, "Table order");
    let copied: Vec<(String, String)> = e
        .messages(forked.id)
        .await
        .into_iter()
        .map(|m| (m.role, m.body_md))
        .collect();
    let parent_first = e.messages(parent.id).await[0].id;
    assert_eq!(forked.forked_from_message_id, Some(parent_first));
    assert_eq!(copied.len(), 3, "{copied:?}");
    assert_eq!(
        copied[0],
        ("user".to_owned(), "run the migration".to_owned())
    );
    assert!(
        copied[1].0 == "system" && copied[1].1.contains("an aside asked during the reply"),
        "{copied:?}"
    );
    assert_eq!(
        copied[2],
        ("user".to_owned(), "which tables first?".to_owned())
    );
}

#[test]
fn go_seconds_string_matches_duration_round() {
    for (ms, want) in [
        (0, "0s"),
        (499, "0s"),
        (500, "1s"),
        (90_000, "1m30s"),
        (3_723_400, "1h2m3s"),
        (-1_500, "-2s"),
    ] {
        assert_eq!(
            go_seconds_string(Duration::milliseconds(ms)),
            want,
            "{ms}ms"
        );
    }
}
