//! Runs every `chat.sql` query against a migrated database: the SQL is only
//! checked at runtime, so each one executes at least once here.

use super::*;
use chrono::{Duration, Utc};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;
use vesper_db::testdb;

struct Env {
    _db: testdb::TestDb,
    pool: PgPool,
    ws: Uuid,
    me: Uuid,
    agent: Uuid,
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
    let ws = me.workspace_id;
    // No row when the seed already made the assistant.
    let created = create_assistant_agent(
        &pool,
        &CreateAssistantAgentParams {
            workspace_id: ws,
            name: "Assistant".into(),
            handle: "assistant".into(),
            role: "assistant".into(),
            model: "m".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let agent = assistant_agent(&pool, ws).await.unwrap().unwrap();
    if let Some(c) = created {
        assert_eq!(c, agent);
    }
    let agent = agent.id;
    Some(Env {
        _db: db,
        pool,
        ws,
        me: me.id,
        agent,
    })
}

impl Env {
    async fn chat(&self, title: &str) -> ChatSession {
        create_chat_session(
            &self.pool,
            &CreateChatSessionParams {
                workspace_id: self.ws,
                title: title.into(),
                created_by: self.me,
                agent_id: self.agent,
                harness: "claude_code".into(),
                model: "m".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .unwrap()
    }

    async fn msg(&self, chat: Uuid, role: &str, body: &str) -> ChatMessage {
        self.msg_with(chat, role, body, None, None, None).await
    }

    async fn msg_with(
        &self,
        chat: Uuid,
        role: &str,
        body: &str,
        run: Option<Uuid>,
        turn: Option<Uuid>,
        persona: Option<Uuid>,
    ) -> ChatMessage {
        append_chat_message(
            &self.pool,
            &AppendChatMessageParams {
                session_id: chat,
                role: role.into(),
                body_md: body.into(),
                harness: Some("claude_code".into()),
                model: Some("m".into()),
                run_id: run,
                run_turn_id: turn,
                context_refs: json!([]),
                citations: json!([]),
                usage: Some(json!({"input_tokens": 3})),
                persona_id: persona,
            },
        )
        .await
        .unwrap()
        .unwrap()
    }

    async fn persona(&self, name: &str) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO personas (workspace_id, user_id, name) VALUES ($1, $2, $3) RETURNING id",
        )
        .bind(self.ws)
        .bind(self.me)
        .bind(name)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    async fn run(&self) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO runs (workspace_id, agent_id, mode, state, resolved_spec, harness, model, purpose) \
             VALUES ($1, $2, 'managed', 'running', '{}', 'claude_code', 'm', 'chat') RETURNING id",
        )
        .bind(self.ws)
        .bind(self.agent)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    async fn turn(&self, run: Uuid, seq: i32, status: &str) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO run_turns (run_id, seq, trigger, status) VALUES ($1, $2, 'start', $3) RETURNING id",
        )
        .bind(run)
        .bind(seq)
        .bind(status)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    async fn event(&self, run: Uuid, ty: &str, payload: serde_json::Value) {
        sqlx::query("INSERT INTO run_events (run_id, type, payload) VALUES ($1, $2, $3)")
            .bind(run)
            .bind(ty)
            .bind(payload)
            .execute(&self.pool)
            .await
            .unwrap();
    }

    async fn upload(&self, name: &str, content_type: &str) -> ChatAttachment {
        create_chat_attachment(
            &self.pool,
            &CreateChatAttachmentParams {
                workspace_id: self.ws,
                user_id: self.me,
                filename: name.into(),
                content_type: content_type.into(),
                size_bytes: 10,
                blob_key: format!("chat/{name}"),
            },
        )
        .await
        .unwrap()
        .unwrap()
    }
}

#[tokio::test]
async fn sessions() {
    let Some(e) = env().await else { return };
    let p = &e.pool;
    assert_eq!(
        default_chat_agent(p, e.ws).await.unwrap().map(|a| a.kind),
        sqlx::query_scalar::<_, String>(
            "SELECT kind FROM agents WHERE workspace_id = $1 AND kind = 'main' AND archived_at IS NULL LIMIT 1"
        )
        .bind(e.ws)
        .fetch_optional(p)
        .await
        .unwrap()
    );
    let c = e.chat("first").await;
    assert_eq!(c.title, "first");
    assert_eq!(c.created_by, e.me);

    let conn = vec![Uuid::new_v4()];
    let c = set_chat_connectors(p, c.id, Some(&conn))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(c.connector_ids, Some(conn.clone()));
    let c = set_chat_repo(p, c.id, Some("https://example.com/r.git"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(c.repo_url.as_deref(), Some("https://example.com/r.git"));
    let c = set_chat_commit_email(p, c.id, e.ws, Some("me@example.com"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(c.commit_email.as_deref(), Some("me@example.com"));
    add_chat_work_branches(
        p,
        &["a".into(), "b".into(), "a".into(), "c".into()],
        2,
        c.id,
    )
    .await
    .unwrap();
    let c = get_chat_session(p, c.id, e.ws).await.unwrap().unwrap();
    assert_eq!(c.work_branches, vec!["a".to_string(), "b".to_string()]);

    let list = list_chat_sessions(p, e.ws, e.me, 10).await.unwrap();
    assert!(list.iter().any(|s| s.id == c.id));

    assert!(
        rename_chat_session(p, c.id, e.ws, "x", c.revision + 7)
            .await
            .unwrap()
            .is_none()
    );
    let c = rename_chat_session(p, c.id, e.ws, "renamed", c.revision)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(c.title, "renamed");
    let c = archive_chat_session(p, c.id, e.ws, c.revision)
        .await
        .unwrap()
        .unwrap();
    assert!(c.archived);
    let archived = list_chats_for_user(
        p,
        &ListChatsForUserParams {
            workspace_id: e.ws,
            created_by: e.me,
            archived: true,
            persona_filter: "all".into(),
            space_filter: "".into(),
            row_limit: 10,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        archived.iter().map(|s| s.id).collect::<Vec<_>>(),
        vec![c.id]
    );
    let c = unarchive_chat_session(p, c.id).await.unwrap().unwrap();
    assert!(!c.archived);
    sqlx::query("UPDATE chat_sessions SET hidden = true WHERE id = $1")
        .bind(c.id)
        .execute(p)
        .await
        .unwrap();
    let c = unhide_chat_session(p, c.id).await.unwrap().unwrap();
    assert!(!c.hidden);
    assert!(lock_chat_session(p, c.id, e.ws).await.unwrap().is_some());
    assert!(lock_chat_session_by_id(p, c.id).await.unwrap().is_some());
    let c = set_chat_selection(
        p,
        &SetChatSelectionParams {
            id: c.id,
            harness: "codex".into(),
            model: "gpt".into(),
            effort: "high".into(),
            auto_model: true,
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        (c.harness.as_str(), c.effort.as_str(), c.auto_model),
        ("codex", "high", true)
    );
    let c = update_chat_title_archived(p, c.id, "t2", false)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(c.title, "t2");
    let c = set_chat_title(p, c.id, "t3").await.unwrap().unwrap();
    let rev = c.revision;
    let c = bump_chat_revision(p, c.id).await.unwrap().unwrap();
    assert_eq!(c.revision, rev + 1);
    set_chat_agent(p, c.id, e.agent).await.unwrap();
    let c = set_chat_compact_pending(p, c.id, true, "focus")
        .await
        .unwrap()
        .unwrap();
    assert!(c.compact_pending);
    assert_eq!(c.compact_focus, "focus");
    let c = set_chat_auto_rollover(p, c.id, Some(5000))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(c.auto_rollover_tokens, Some(5000));

    // Personas, speakers and participants.
    let host = e.persona("Host").await;
    let guest = e.persona("Guest").await;
    let c = set_chat_speaker(
        p,
        &SetChatSpeakerParams {
            speaker_persona_id: Some(host),
            queued_persona_ids: vec![guest],
            relay_turns: 1,
            relay_limit: 4,
            id: c.id,
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(c.speaker_persona_id, Some(host));
    assert_eq!(c.queued_persona_ids, vec![guest]);
    add_chat_participant(p, c.id, guest).await.unwrap();
    add_chat_participant(p, c.id, guest).await.unwrap();
    let parts = chat_participants(p, &[c.id]).await.unwrap();
    assert_eq!(
        parts,
        vec![ChatParticipantsRow {
            chat_id: c.id,
            persona_id: guest
        }]
    );
    let by_persona = list_chats_for_user(
        p,
        &ListChatsForUserParams {
            workspace_id: e.ws,
            created_by: e.me,
            persona_filter: "id".into(),
            persona_id: Some(guest),
            space_filter: "none".into(),
            row_limit: 10,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(by_persona.len(), 1);
    remove_chat_participant(p, c.id, guest).await.unwrap();
    assert!(chat_participants(p, &[c.id]).await.unwrap().is_empty());

    // Interrupts and forks.
    let m = e.msg(c.id, "user", "hello").await;
    let c = set_chat_interrupt(p, Some(m.id), c.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(c.interrupt_message_id, Some(m.id));
    let fork = create_forked_chat_session(
        p,
        &CreateForkedChatSessionParams {
            workspace_id: e.ws,
            title: "fork".into(),
            created_by: e.me,
            agent_id: e.agent,
            harness: "claude_code".into(),
            model: "m".into(),
            persona_id: Some(host),
            repo_url: Some("https://example.com/r.git".into()),
            connector_ids: Some(conn.clone()),
            auto_rollover_tokens: Some(9),
            forked_from_chat_id: Some(c.id),
            forked_from_message_id: Some(m.id),
            last_message_at: Some(Utc::now()),
            ..Default::default()
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(fork.forked_from_chat_id, Some(c.id));
    assert_eq!(fork.connector_ids, Some(conn));
    assert_eq!(fork.secret_ids, None);
    let fork = set_chat_fork_origin(p, fork.id, None, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(fork.forked_from_message_id, None);

    // Scheduled chats and chat history access.
    assert_eq!(
        is_scheduled_run_chat(p, Some(c.id)).await.unwrap(),
        Some(false)
    );
    let task: Uuid = sqlx::query_scalar(
        "INSERT INTO scheduled_tasks (workspace_id, user_id, name, kind, frequency, chat_id) \
         VALUES ($1, $2, 'daily', 'prompt', 'daily', $3) RETURNING id",
    )
    .bind(e.ws)
    .bind(e.me)
    .bind(c.id)
    .fetch_one(p)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO scheduled_task_runs (task_id, trigger, chat_id) VALUES ($1, 'manual', $2)",
    )
    .bind(task)
    .bind(c.id)
    .execute(p)
    .await
    .unwrap();
    assert_eq!(
        is_scheduled_run_chat(p, Some(c.id)).await.unwrap(),
        Some(true)
    );
    let scheduled = list_chats_for_user(
        p,
        &ListChatsForUserParams {
            workspace_id: e.ws,
            created_by: e.me,
            scheduled_only: true,
            persona_filter: "all".into(),
            space_filter: "".into(),
            row_limit: 10,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        scheduled.iter().map(|s| s.id).collect::<Vec<_>>(),
        vec![c.id]
    );
    let hist = ChatHistorySessionParams {
        id: c.id,
        workspace_id: e.ws,
        user_id: e.me,
        any_persona: false,
        persona_id: Some(host),
    };
    assert!(chat_history_session(p, &hist).await.unwrap().is_none());
    let hist = ChatHistorySessionParams {
        any_persona: true,
        ..hist
    };
    assert!(chat_history_session(p, &hist).await.unwrap().is_some());

    // Temporary chats expire; deletion removes the row.
    let tmp = create_chat_session(
        p,
        &CreateChatSessionParams {
            workspace_id: e.ws,
            title: "tmp".into(),
            created_by: e.me,
            agent_id: e.agent,
            harness: "claude_code".into(),
            model: "m".into(),
            temporary: true,
            ..Default::default()
        },
    )
    .await
    .unwrap()
    .unwrap();
    let expired = expired_temporary_chats(p, Some(Utc::now() + Duration::hours(1)), 10)
        .await
        .unwrap();
    assert_eq!(
        expired,
        vec![ExpiredTemporaryChatsRow {
            id: tmp.id,
            workspace_id: e.ws,
            created_by: e.me
        }]
    );
    delete_chat_session(p, tmp.id).await.unwrap();
    assert!(get_chat_session(p, tmp.id, e.ws).await.unwrap().is_none());
}

#[tokio::test]
async fn messages() {
    let Some(e) = env().await else { return };
    let p = &e.pool;
    let persona = e.persona("Writer").await;
    let c = e.chat("msgs").await;
    let u1 = e.msg(c.id, "user", "the quick brown fox jumps").await;
    assert_eq!(u1.seq, 1);
    assert_eq!(u1.usage, Some(json!({"input_tokens": 3})));
    let a1 = e
        .msg_with(
            c.id,
            "assistant",
            "a reply about foxes",
            None,
            None,
            Some(persona),
        )
        .await;
    let sys = e.msg(c.id, "system", "boom").await;
    let u2 = e.msg(c.id, "user", "second https://example.com/x").await;
    assert_eq!(u2.seq, 4);
    assert!(
        get_chat_session(p, c.id, e.ws)
            .await
            .unwrap()
            .unwrap()
            .last_message_at
            .is_some()
    );

    set_chat_message_code_changes(p, a1.id, &json!([{"path": "a.rs"}]))
        .await
        .unwrap();
    set_chat_message_suggested_prompts(p, a1.id, &json!(["next?"]))
        .await
        .unwrap();
    let a1 = get_chat_message(p, a1.id).await.unwrap().unwrap();
    assert_eq!(a1.code_changes, json!([{"path": "a.rs"}]));
    assert_eq!(a1.suggested_prompts, json!(["next?"]));

    let after = list_chat_messages(p, c.id, 1, 10).await.unwrap();
    assert_eq!(
        after.iter().map(|m| m.seq).collect::<Vec<_>>(),
        vec![2, 3, 4]
    );
    let recent = list_recent_chat_messages(p, 5, c.id, 10).await.unwrap();
    assert_eq!(recent.len(), 3);
    assert_eq!(recent[0].body_md, "secon");
    assert_eq!(recent[1].persona_name, "Writer");
    assert_eq!(count_chat_history(p, c.id).await.unwrap(), Some(3));
    let counts = chat_message_counts(p, &[c.id]).await.unwrap();
    assert_eq!(
        counts,
        vec![ChatMessageCountsRow {
            session_id: c.id,
            n: 4,
            unread: 1
        }]
    );
    let errs = chat_last_errors(p, &[c.id]).await.unwrap();
    assert_eq!(
        errs,
        vec![ChatLastErrorsRow {
            session_id: c.id,
            body_md: "boom".into()
        }]
    );
    let page = page_chat_messages(
        p,
        &PageChatMessagesParams {
            session_id: c.id,
            after_seq: Some(1),
            before_seq: None,
            newest_first: true,
            row_limit: 2,
        },
    )
    .await
    .unwrap();
    assert_eq!(page.iter().map(|m| m.seq).collect::<Vec<_>>(), vec![4, 3]);
    assert_eq!(
        first_chat_user_message_body(p, c.id)
            .await
            .unwrap()
            .as_deref(),
        Some("the quick brown fox jumps")
    );
    assert_eq!(
        previous_chat_user_message(p, c.id, u2.seq)
            .await
            .unwrap()
            .map(|m| m.id),
        Some(u1.id)
    );
    assert_eq!(
        last_chat_user_message(p, c.id).await.unwrap().map(|m| m.id),
        Some(u2.id)
    );
    assert_eq!(
        list_matching_chat_user_messages(p, "https://example.com/x", c.id)
            .await
            .unwrap(),
        vec![u2.body_md.clone()]
    );

    set_chat_message_body(p, sys.id, "edited").await.unwrap();
    assert_eq!(
        get_chat_message(p, sys.id).await.unwrap().unwrap().body_md,
        "edited"
    );
    let a1 = set_chat_message_checklist_state(p, a1.id, c.id, &json!({"0": true}))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(a1.checklist_state, json!({"0": true}));
    let checklists = list_recent_assistant_checklist_messages(p, c.id)
        .await
        .unwrap();
    assert_eq!(checklists.len(), 1);
    assert_eq!(checklists[0].id, a1.id);
    let a1 = set_chat_message_bookmark(p, a1.id, c.id, true)
        .await
        .unwrap()
        .unwrap();
    assert!(a1.bookmarked && a1.bookmarked_at.is_some());
    let marks = list_bookmarked_chat_messages(p, c.id, 10).await.unwrap();
    assert_eq!(marks.len(), 1);
    assert_eq!(
        (marks[0].id, marks[0].persona_name.as_str()),
        (a1.id, "Writer")
    );
    set_chat_message_git_ref(p, a1.id, Some("main"), Some("abc"))
        .await
        .unwrap();
    let a1 = get_chat_message_by_id(p, a1.id, c.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(a1.git_branch.as_deref(), Some("main"));
    assert_eq!(a1.git_commit_sha.as_deref(), Some("abc"));

    // Search.
    let hits = search_chat_messages(p, "fox", e.ws, e.me, 10)
        .await
        .unwrap();
    assert_eq!(hits.len(), 2);
    assert!(
        hits.iter()
            .any(|h| h.persona_name.as_deref() == Some("Writer"))
    );
    assert!(hits.iter().all(|h| h.chat_title == "msgs"));
    let other = e.chat("other").await;
    let hist = search_chat_history(
        p,
        &SearchChatHistoryParams {
            row_limit: 10,
            query: "fox".into(),
            workspace_id: e.ws,
            user_id: e.me,
            current_chat_id: other.id,
            any_persona: true,
            persona_id: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(hist.len(), 1);
    assert_eq!(hist[0].session_id, c.id);
    assert!(hist[0].snippet.contains('\u{E000}'));

    // Read position.
    mark_chat_read(p, 100, c.id).await.unwrap();
    let c2 = get_chat_session(p, c.id, e.ws).await.unwrap().unwrap();
    assert_eq!(c2.last_read_seq, 4);

    // Forking copies messages up to a seq, including photos an older reply
    // stored (the retired server photo pass wrote them; nothing does now).
    let payload = serde_json::json!({"v":1,"items":[]});
    let reply = list_chat_messages_up_to_seq(p, c.id, 2).await.unwrap();
    sqlx::query("UPDATE chat_messages SET photos = $2 WHERE id = $1")
        .bind(reply[1].id)
        .bind(&payload)
        .execute(p)
        .await
        .unwrap();
    let upto = list_chat_messages_up_to_seq(p, c.id, 2).await.unwrap();
    assert_eq!(upto.len(), 2);
    let copy = copy_chat_message_for_fork(
        p,
        &CopyChatMessageForForkParams {
            session_id: other.id,
            seq: 1,
            role: upto[1].role.clone(),
            body_md: upto[1].body_md.clone(),
            harness: upto[1].harness.clone(),
            model: upto[1].model.clone(),
            context_refs: upto[1].context_refs.clone(),
            citations: upto[1].citations.clone(),
            code_changes: upto[1].code_changes.clone(),
            persona_id: upto[1].persona_id,
            git_branch: upto[1].git_branch.clone(),
            git_commit_sha: upto[1].git_commit_sha.clone(),
            photos: upto[1].photos.clone(),
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(copy.body_md, "a reply about foxes");
    assert_eq!(copy.session_id, other.id);
    assert_eq!(copy.photos, Some(payload));

    // Deletion.
    delete_chat_message_by_id(p, sys.id, c.id).await.unwrap();
    assert!(get_chat_message(p, sys.id).await.unwrap().is_none());
    delete_chat_messages_after(p, c.id, 1).await.unwrap();
    assert_eq!(list_chat_messages(p, c.id, 0, 10).await.unwrap().len(), 1);
}

#[tokio::test]
async fn runs_and_turns() {
    let Some(e) = env().await else { return };
    let p = &e.pool;
    let c = e.chat("run").await;
    let run = e.run().await;
    let c = set_chat_run_state(p, c.id, Some(run), "running")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(c.state, "running");
    assert_eq!(
        chat_session_for_run(p, Some(run))
            .await
            .unwrap()
            .map(|s| s.id),
        Some(c.id)
    );
    assert_eq!(owns_chat_run(p, run, e.ws, e.me).await.unwrap(), Some(true));
    assert_eq!(
        owns_chat_run(p, run, e.ws, Uuid::new_v4()).await.unwrap(),
        Some(false)
    );

    let t1 = e.turn(run, 1, "running").await;
    let t2 = e.turn(run, 2, "pending").await;
    assert_eq!(has_running_chat_turn(p, run).await.unwrap(), Some(true));
    assert_eq!(
        pending_chat_turn(p, run).await.unwrap().map(|t| t.id),
        Some(t2)
    );

    let since = Utc::now() - Duration::hours(1);
    let u = e
        .msg_with(
            c.id,
            "user",
            "please read the spec",
            Some(run),
            Some(t1),
            None,
        )
        .await;
    assert_eq!(
        chat_message_for_turn(p, Some(t1))
            .await
            .unwrap()
            .map(|m| m.id),
        Some(u.id)
    );
    assert_eq!(
        chat_user_mentions(p, "read the spec", Some(run))
            .await
            .unwrap(),
        Some(true)
    );
    assert_eq!(
        chat_user_mentions(p, "nope", Some(run)).await.unwrap(),
        Some(false)
    );
    let waiting = e.msg(c.id, "user", "wait").await;
    set_chat_message_turn(
        p,
        &SetChatMessageTurnParams {
            id: waiting.id,
            run_id: Some(run),
            run_turn_id: Some(t2),
            harness: Some("codex".into()),
            model: Some("gpt".into()),
        },
    )
    .await
    .unwrap();
    let waiting = get_chat_message(p, waiting.id).await.unwrap().unwrap();
    assert_eq!(waiting.run_turn_id, Some(t2));
    assert_eq!(waiting.harness.as_deref(), Some("codex"));

    // Events.
    e.event(
        run,
        "tool_call",
        json!({"tool": "WebSearch", "input": {"q": "x"}}),
    )
    .await;
    e.event(run, "tool_result", json!({"tool": "WebSearch"}))
        .await;
    e.event(run, "message", json!({"role": "assistant", "text": "hi"}))
        .await;
    e.event(run, "message", json!({"role": "user", "text": "no"}))
        .await;
    let web = run_web_search_events(p, run).await.unwrap();
    assert_eq!(
        web.iter().map(|r| r.r#type.as_str()).collect::<Vec<_>>(),
        vec!["tool_call", "tool_result"]
    );
    let interrupted = interrupted_turn_events(p, run, since).await.unwrap();
    assert_eq!(interrupted.len(), 2);
    assert_eq!(
        interrupted[1].payload,
        json!({"role": "assistant", "text": "hi"})
    );

    // Citations.
    let artifact: Uuid = sqlx::query_scalar(
        "INSERT INTO artifacts (workspace_id, type, title, author_type, author_id, audience) \
         VALUES ($1, 'spec', 'Spec', 'user', $2, 'shared') RETURNING id",
    )
    .bind(e.ws)
    .bind(e.me)
    .fetch_one(p)
    .await
    .unwrap();
    let version: Uuid = sqlx::query_scalar(
        "INSERT INTO artifact_versions (artifact_id, seq, label, created_by_type, created_by_id, body_md) \
         VALUES ($1, 1, 'v1', 'user', $2, '# Intro') RETURNING id",
    )
    .bind(artifact)
    .bind(e.me)
    .fetch_one(p)
    .await
    .unwrap();
    let section: Uuid = sqlx::query_scalar(
        "INSERT INTO artifact_sections (version_id, position, level, anchor, heading) \
         VALUES ($1, 0, 1, 'intro', 'Intro') RETURNING id",
    )
    .bind(version)
    .fetch_one(p)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO artifact_reads (version_id, agent_id, run_id, section_id) VALUES ($1, $2, $3, $4), ($1, $2, $3, NULL)",
    )
    .bind(version)
    .bind(e.agent)
    .bind(run)
    .bind(section)
    .execute(p)
    .await
    .unwrap();
    let cites = chat_turn_citations(p, Some(run), since).await.unwrap();
    assert_eq!(cites.len(), 2);
    assert!(cites.iter().all(|r| r.artifact_id == artifact
        && r.version_id == version
        && r.version == "v1"
        && r.r#type == "spec"));
    assert!(cites.iter().any(|r| r.section.as_deref() == Some("intro")));

    // Approvals and the dock.
    assert!(pending_approval_for_run(p, run).await.unwrap().is_none());
    let approval: Uuid = sqlx::query_scalar(
        "INSERT INTO approval_requests (workspace_id, run_id, agent_id, scope, action_summary, chat_id) \
         VALUES ($1, $2, $3, 'shell', 'run it', $4) RETURNING id",
    )
    .bind(e.ws)
    .bind(run)
    .bind(e.agent)
    .bind(c.id)
    .fetch_one(p)
    .await
    .unwrap();
    assert_eq!(
        pending_approval_for_run(p, run)
            .await
            .unwrap()
            .map(|a| a.id),
        Some(approval)
    );
    let dock = persona_dock_chats(p, e.ws, e.me).await.unwrap();
    assert_eq!(dock.len(), 1);
    assert_eq!(dock[0].id, c.id);
    assert!(dock[0].waiting_approval);
    assert_eq!(dock[0].harness, "claude_code");

    // The turn ends.
    finish_unfinished_chat_turns(p, run).await.unwrap();
    assert_eq!(has_running_chat_turn(p, run).await.unwrap(), Some(false));
    assert!(pending_chat_turn(p, run).await.unwrap().is_none());
    let c = set_chat_run_state(p, c.id, None, "idle")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(c.current_run_id, None);
    assert!(chat_session_for_run(p, Some(run)).await.unwrap().is_none());
    assert_eq!(
        chat_session_for_ended_run(p, Some(run))
            .await
            .unwrap()
            .map(|s| s.id),
        Some(c.id)
    );
}

#[tokio::test]
async fn attachments() {
    let Some(e) = env().await else { return };
    let p = &e.pool;
    let c = e.chat("files").await;
    let m = e.msg(c.id, "user", "see pic").await;
    let a = e.upload("a.png", "image/png").await;
    let b = e.upload("b.txt", "text/plain").await;
    let stale = e.upload("stale.png", "image/png").await;
    assert_eq!(
        get_chat_attachment(p, a.id, e.ws, e.me).await.unwrap(),
        Some(a.clone())
    );
    assert!(
        get_chat_attachment(p, a.id, e.ws, Uuid::new_v4())
            .await
            .unwrap()
            .is_none()
    );
    let bound = attach_chat_attachments(p, Some(m.id), &[a.id, b.id, Uuid::new_v4()], e.ws, e.me)
        .await
        .unwrap();
    assert_eq!(bound.len(), 2);
    assert!(bound.iter().all(|x| x.message_id == Some(m.id)));
    let reply = e.msg(c.id, "assistant", "here").await;
    let g = create_generated_chat_attachment(
        p,
        &CreateGeneratedChatAttachmentParams {
            workspace_id: e.ws,
            user_id: e.me,
            message_id: Some(reply.id),
            filename: "gen.png".into(),
            content_type: "image/png".into(),
            size_bytes: 100,
            blob_key: "chat/gen.png".into(),
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(g.source, "generated");
    assert_eq!(
        chat_attachment_bytes(p, e.ws, e.me).await.unwrap(),
        Some(30)
    );
    sqlx::query(
        "INSERT INTO library_items (workspace_id, user_id, title, filename, content_type, size_bytes, blob_key, chat_id, message_id) \
         VALUES ($1, $2, 'Lib', 'lib.png', 'image/png', 7, 'lib/lib.png', $3, $4)",
    )
    .bind(e.ws)
    .bind(e.me)
    .bind(c.id)
    .bind(reply.id)
    .execute(p)
    .await
    .unwrap();
    assert_eq!(
        chat_generated_image_bytes(p, e.ws, e.me).await.unwrap(),
        Some(107)
    );
    let listed = list_chat_attachments_for_messages(p, &[m.id, reply.id])
        .await
        .unwrap();
    assert_eq!(listed.len(), 3);
    let visual = list_chat_visual_attachments(p, c.id, 10).await.unwrap();
    assert_eq!(visual.len(), 2);
    assert!(
        visual
            .iter()
            .any(|v| v.id == g.id && v.message_role == "assistant")
    );
    let lib = list_chat_visual_library_items(p, Some(c.id), e.ws, e.me, 10)
        .await
        .unwrap();
    assert_eq!(lib.len(), 1);
    assert_eq!(lib[0].message_seq, Some(reply.seq));

    let keys = delete_stale_chat_attachments(p, Utc::now() + Duration::hours(1), 10)
        .await
        .unwrap();
    assert_eq!(keys, vec![stale.blob_key.clone()]);
    assert!(
        get_chat_attachment(p, stale.id, e.ws, e.me)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn persona_proposals() {
    let Some(e) = env().await else { return };
    let p = &e.pool;
    let c = e.chat("proposals").await;
    let run = e.run().await;
    let turn = e.turn(run, 1, "running").await;
    let job: Uuid = sqlx::query_scalar(
        "INSERT INTO chat_image_jobs (workspace_id, run_id, turn_id, chat_id, prompt, model, harness) \
         VALUES ($1, $2, $3, $4, 'a cat', 'img', 'codex') RETURNING id",
    )
    .bind(e.ws)
    .bind(run)
    .bind(turn)
    .bind(c.id)
    .fetch_one(p)
    .await
    .unwrap();
    let prop = create_persona_proposal(
        p,
        &CreatePersonaProposalParams {
            chat_id: c.id,
            run_id: Some(run),
            proposed_by: None,
            name: "Coach".into(),
            tone: "friendly".into(),
            color: "#aabbcc".into(),
            custom_instructions: "be kind".into(),
            reason: "you asked".into(),
            avatar_job_id: Some(job),
            character_svg: None,
            suggest_followups: None,
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert!(prop.suggest_followups);
    assert_eq!(prop.state, "pending");
    let avatars = persona_proposal_avatars(p, &[prop.id]).await.unwrap();
    assert_eq!(
        avatars,
        vec![PersonaProposalAvatarsRow {
            proposal_id: prop.id,
            attachment_id: None,
            avatar_state: "pending".into()
        }]
    );
    assert_eq!(
        count_pending_persona_proposals(p, c.id).await.unwrap(),
        Some(1)
    );
    assert_eq!(
        list_persona_proposals(p, c.id).await.unwrap(),
        vec![prop.clone()]
    );
    assert!(
        lock_persona_proposal(p, prop.id, c.id)
            .await
            .unwrap()
            .is_some()
    );
    let made = e.persona("Coach").await;
    let decided = decide_persona_proposal(p, "approved", Some(made), prop.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(decided.state, "approved");
    assert_eq!(decided.persona_id, Some(made));
    assert_eq!(
        count_pending_persona_proposals(p, c.id).await.unwrap(),
        Some(0)
    );

    let svg = "<svg/>".to_string();
    let cp = |svg: String| CreatePersonaCharacterProposalParams {
        chat_id: c.id,
        run_id: Some(run),
        proposed_by: None,
        target_persona_id: made,
        character_svg: svg,
        summary: "new look".into(),
    };
    let first = create_persona_character_proposal(p, &cp(svg.clone()))
        .await
        .unwrap()
        .unwrap();
    supersede_pending_character_proposals(p, c.id, made)
        .await
        .unwrap();
    let second = create_persona_character_proposal(p, &cp(svg))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        count_pending_persona_character_proposals(p, c.id)
            .await
            .unwrap(),
        Some(1)
    );
    let all = list_persona_character_proposals(p, c.id).await.unwrap();
    assert_eq!(
        all.iter()
            .map(|x| (x.id, x.state.as_str()))
            .collect::<Vec<_>>(),
        vec![(first.id, "superseded"), (second.id, "pending")]
    );
    assert!(
        lock_persona_character_proposal(p, second.id, c.id)
            .await
            .unwrap()
            .is_some()
    );
    let done = decide_persona_character_proposal(p, "declined", second.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(done.state, "declined");
    assert!(done.decided_at.is_some());
}

#[tokio::test]
async fn steers() {
    let Some(e) = env().await else { return };
    let p = &e.pool;
    let c = e.chat("steer").await;
    let run = e.run().await;
    let m = e.msg(c.id, "user", "go").await;
    let mk = |body: &str| CreateChatSteerParams {
        session_id: c.id,
        run_id: run,
        message_id: m.id,
        body: body.into(),
        file_path: Some("src/a.rs".into()),
        line_number: Some(3),
        end_line_number: Some(5),
        hunk_context: Some("@@".into()),
    };
    let s1 = create_chat_steer(p, &mk("one")).await.unwrap().unwrap();
    assert_eq!(s1.state, "pending");
    assert_eq!(s1.line_number, Some(3));
    let s2 = create_chat_steer(p, &mk("two")).await.unwrap().unwrap();
    let s3 = create_chat_steer(p, &mk("three")).await.unwrap().unwrap();
    let s4 = create_chat_steer(p, &mk("four")).await.unwrap().unwrap();
    assert_eq!(list_chat_steers(p, c.id, 10).await.unwrap().len(), 4);
    assert_eq!(
        get_chat_steer(p, s2.id, c.id)
            .await
            .unwrap()
            .map(|s| s.body),
        Some("two".into())
    );
    let claimed = claim_next_chat_steer(p, run).await.unwrap().unwrap();
    assert_eq!((claimed.id, claimed.state.as_str()), (s1.id, "delivered"));
    let taken = take_next_pending_chat_steer(p, run).await.unwrap().unwrap();
    assert_eq!((taken.id, taken.state.as_str()), (s2.id, "fallback"));
    assert_eq!(
        delete_pending_chat_steer(p, s3.id, c.id)
            .await
            .unwrap()
            .map(|s| s.id),
        Some(s3.id)
    );
    assert!(
        delete_pending_chat_steer(p, s1.id, c.id)
            .await
            .unwrap()
            .is_none()
    );
    mark_chat_steer_state(p, s1.id, "expired").await.unwrap();
    assert_eq!(
        get_chat_steer(p, s1.id, c.id).await.unwrap().unwrap().state,
        "expired"
    );
    expire_run_chat_steers(p, run).await.unwrap();
    assert_eq!(
        get_chat_steer(p, s4.id, c.id).await.unwrap().unwrap().state,
        "expired"
    );
    assert!(claim_next_chat_steer(p, run).await.unwrap().is_none());
}
