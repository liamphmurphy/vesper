//! Port of `chat_steer_test.go`, plus DB tests of the steer flow that the
//! Go suite covers through the runner.

use uuid::Uuid;
use vesper_core::error::AppError;

use super::*;

fn steer(body: &str) -> ChatSteer {
    ChatSteer {
        body: body.to_owned(),
        ..blank_steer()
    }
}

#[test]
fn format_steer_delivery_unanchored_preserves_body() {
    assert_eq!(
        format_steer_delivery(&steer("  switch to sqlite  ")),
        "switch to sqlite"
    );
}

#[test]
fn format_steer_delivery_anchored_single_line_with_hunk() {
    let got = format_steer_delivery(&ChatSteer {
        file_path: Some("server/internal/runner/microvm_pool.go".into()),
        line_number: Some(148),
        hunk_context: Some("+ p.cond.Broadcast()".into()),
        ..steer("Zero out vm.leaseOwner first.")
    });
    assert!(
        got.contains("[Mid-turn line steer at server/internal/runner/microvm_pool.go:148]"),
        "{got}"
    );
    assert!(got.contains("+ p.cond.Broadcast()"), "{got}");
    assert!(got.ends_with("Zero out vm.leaseOwner first."), "{got}");
}

#[test]
fn format_steer_delivery_anchored_line_range() {
    let got = format_steer_delivery(&ChatSteer {
        file_path: Some("macos/Sources/Vesper/Native/Chat/ChatScreen.swift".into()),
        line_number: Some(120),
        end_line_number: Some(134),
        ..steer("Keep persona picker visible.")
    });
    assert!(
        got.contains(
            "[Mid-turn line steer at macos/Sources/Vesper/Native/Chat/ChatScreen.swift:120-134]"
        ),
        "{got}"
    );
}

fn anchor(fp: &str, ln: i32, end: i32, hunk: &str) -> SteerAnchor {
    SteerAnchor {
        file_path: fp.to_owned(),
        line_number: ln,
        end_line_number: end,
        hunk_context: hunk.to_owned(),
    }
}

#[test]
fn validate_steer_anchor_cases() {
    assert_eq!(validate_steer_anchor(None).unwrap(), None);
    assert_eq!(
        validate_steer_anchor(Some(&SteerAnchor::default())).unwrap(),
        None
    );
    for (bad, why) in [
        (anchor("../secret.go", 1, 0, ""), "traversal"),
        (anchor("/etc/passwd", 1, 0, ""), "absolute path"),
        (anchor("a.go", 10, 5, ""), "end < start"),
        (anchor("a.go", 0, 5, ""), "end without start"),
    ] {
        assert!(
            validate_steer_anchor(Some(&bad)).is_err(),
            "expected {why} rejection"
        );
    }
    let valid = validate_steer_anchor(Some(&anchor("./server/a.go", 12, 15, "x := 1")))
        .unwrap()
        .unwrap();
    assert_eq!(valid, anchor("server/a.go", 12, 15, "x := 1"));
}

#[test]
fn clean_path_matches_go() {
    for (input, want) in [
        ("", "."),
        ("a/b/../c", "a/c"),
        ("./a//b/", "a/b"),
        ("a/..", "."),
        ("a/../..", ".."),
        ("../../x", "../../x"),
        ("/..", "/"),
    ] {
        assert_eq!(clean_path(input), want, "{input:?}");
    }
}

#[test]
fn steer_text_is_trimmed_to_the_hunk_limit() {
    let long = "x".repeat(MAX_CHAT_STEER_HUNK_RUNES + 50);
    let got = validate_steer_anchor(Some(&anchor("a.go", 1, 0, &long)))
        .unwrap()
        .unwrap();
    assert_eq!(got.hunk_context.chars().count(), MAX_CHAT_STEER_HUNK_RUNES);
}

mod db {
    use super::*;
    use crate::runs::chat::{ChatInput, ChatMessageInput};
    use crate::store::chat as qc;
    use vesper_db::testdb;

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

    async fn running_chat(e: &Env) -> ChatSession {
        e.svc
            .start_chat(
                e.ws,
                e.user,
                ChatInput {
                    message: Some(ChatMessageInput {
                        body: "refactor the pool".to_owned(),
                        ..ChatMessageInput::default()
                    }),
                    ..ChatInput::default()
                },
            )
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn steer_queues_lists_claims_and_withdraws() {
        let Some(e) = env().await else { return };
        let chat = running_chat(&e).await;
        let run = qc::get_chat_session(&e.svc.pool, chat.id, e.ws)
            .await
            .unwrap()
            .unwrap()
            .current_run_id
            .unwrap();

        let err = e.svc.steer_chat(e.ws, e.user, chat.id, "   ").await;
        assert!(matches!(err, Err(AppError::Invalid { .. })), "{err:?}");
        let err = e.svc.steer_chat(e.ws, Uuid::new_v4(), chat.id, "hi").await;
        assert!(matches!(err, Err(AppError::NotFound)), "{err:?}");

        let a = anchor("src/a.rs", 3, 0, "");
        let (st, msg) = e
            .svc
            .steer_chat_anchored(e.ws, e.user, chat.id, " use sqlite ", Some(&a))
            .await
            .unwrap();
        assert_eq!((st.state.as_str(), msg.role.as_str()), ("pending", "user"));
        assert_eq!(st.run_id, run);
        assert!(
            msg.body_md
                .starts_with("[Mid-turn line steer at src/a.rs:3]")
        );
        let listed = e.svc.list_chat_steers(e.ws, e.user, chat.id).await.unwrap();
        assert_eq!(listed.len(), 1);

        // Claiming delivers it once and records the lifecycle event.
        let (claimed, text) = e.svc.claim_pending_chat_steers(run, "hook").await.unwrap();
        assert_eq!(claimed.len(), 1);
        assert_eq!(text, claimed[0].formatted);
        assert!(text.ends_with("use sqlite"));
        let (again, _) = e.svc.claim_pending_chat_steers(run, "hook").await.unwrap();
        assert!(again.is_empty());
        let events = crate::store::runs::list_run_events(&e.svc.pool, run, 0)
            .await
            .unwrap();
        assert!(events.iter().any(|ev| {
            let p = ev.payload.to_string();
            p.contains("chat_steered") && p.contains("\"channel\":\"hook\"")
        }));

        // A delivered steer can't be withdrawn.
        let err = e.svc.delete_chat_steer(e.ws, e.user, chat.id, st.id).await;
        assert!(matches!(err, Err(AppError::Conflict { .. })), "{err:?}");

        // A pending one can, and takes its message with it.
        let (st2, msg2) = e
            .svc
            .steer_chat(e.ws, e.user, chat.id, "second")
            .await
            .unwrap();
        e.svc
            .delete_chat_steer(e.ws, e.user, chat.id, st2.id)
            .await
            .unwrap();
        assert!(
            qc::get_chat_message(&e.svc.pool, msg2.id)
                .await
                .unwrap()
                .is_none()
        );
        let err = e.svc.delete_chat_steer(e.ws, e.user, chat.id, st2.id).await;
        assert!(matches!(err, Err(AppError::NotFound)), "{err:?}");
        assert!(
            e.svc
                .list_pending_chat_approvals(e.ws, e.user, chat.id)
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn fallback_interrupts_and_resume_answers_a_pending_steer() {
        let Some(e) = env().await else { return };
        let chat = running_chat(&e).await;
        let run = qc::get_chat_session(&e.svc.pool, chat.id, e.ws)
            .await
            .unwrap()
            .unwrap()
            .current_run_id
            .unwrap();
        let (st, msg) = e
            .svc
            .steer_chat(e.ws, e.user, chat.id, "change course")
            .await
            .unwrap();

        let mut conn = e.svc.pool.acquire().await.unwrap();
        let paused = e
            .svc
            .fallback_chat_steer_to_interrupt(&mut conn, chat.id, run, st.id, msg.id, 0)
            .await
            .unwrap();
        // The turn hadn't been claimed by a process, so it stopped at once
        // and the steer's message started the next turn.
        let after = qc::get_chat_session(&e.svc.pool, chat.id, e.ws)
            .await
            .unwrap()
            .unwrap();
        assert!(!paused || after.interrupt_message_id == Some(msg.id));
        let st_after = qc::get_chat_steer(&e.svc.pool, st.id, chat.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(st_after.state, "fallback");

        // Nothing pending is left to resume; the chat's state is untouched.
        e.svc
            .resume_pending_chat_steer(&mut conn, chat.id, run, 0)
            .await
            .unwrap();
    }
}
