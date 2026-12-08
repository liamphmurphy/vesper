//! Tests of `chat_videos.go` (the Go suite has none of its own, only its
//! integration tests through the Agent API): the pure helpers, and the job
//! lifecycle against a database.

use vesper_db::testdb;

use super::*;
use crate::personas::service::{self as personas, NewInput, Owner};
use crate::runs::chat::{ChatInput, ChatMessageInput};
use crate::store::runs as q;

#[test]
fn script_paths_are_relative_and_clean() {
    for (raw, want) in [
        ("", ""),
        ("  ", ""),
        (" render.py ", "render.py"),
        ("./a//b/../c.js", "a/c.js"),
        ("a/./b", "a/b"),
    ] {
        assert_eq!(clean_video_script(raw).unwrap(), want, "{raw:?}");
    }
    let too_long = "a".repeat(301);
    for bad in ["/etc/passwd", "..", "../x", "a/../../x", too_long.as_str()] {
        assert!(
            matches!(clean_video_script(bad), Err(AppError::Invalid { .. })),
            "{bad:?}"
        );
    }
    assert_eq!(path_clean(""), ".");
    assert_eq!(path_clean("/../a"), "/a");
    assert_eq!(path_clean("a/.."), ".");
}

#[test]
fn tail_keeps_the_end_on_a_character_boundary() {
    assert_eq!(tail_bytes("hello", 10), "hello");
    assert_eq!(tail_bytes("hello", 3), "llo");
    // "é" is two bytes: cutting inside it drops the whole character.
    assert_eq!(tail_bytes("aéb", 2), "b");
    assert_eq!(tail_bytes("aéb", 3), "éb");
    assert_eq!(tail_bytes("abc", 0), "");
}

#[test]
fn stages_only_move_forward() {
    assert!(video_stage_index(VIDEO_STAGE_WRITE) < video_stage_index(VIDEO_STAGE_STILLS));
    assert!(video_stage_index(VIDEO_STAGE_ENCODE) < video_stage_index(VIDEO_STAGE_SAVE));
    assert_eq!(video_stage_index("bogus"), -1);
    assert_eq!(
        video_dir(Uuid::nil()),
        format!(".vesper-run/videos/{}", Uuid::nil())
    );
}

#[test]
fn checks_are_trimmed_and_bounded() {
    let ok = clean_checks(
        &[
            (" Looks right ".into(), Some(true)),
            ("Pending".into(), None),
        ],
        8,
    )
    .unwrap();
    assert_eq!(
        ok,
        serde_json::json!([
            {"label": "Looks right", "passed": true},
            {"label": "Pending", "passed": null}
        ])
    );
    assert!(clean_checks(&[(" ".into(), None)], 8).is_err());
    assert!(clean_checks(&[("x".repeat(121), None)], 8).is_err());
    assert!(clean_checks(&vec![("x".into(), None); 9], 8).is_err());
    assert_eq!(clean_checks(&[], 8).unwrap(), serde_json::json!([]));
}

pub(super) struct Env {
    pub svc: Service,
    pub ws: Uuid,
    pub user: Uuid,
    pub _db: testdb::TestDb,
}

pub(super) async fn env() -> Option<Env> {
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
    /// A chat whose persona may run code, with its first turn running.
    pub(super) async fn coding_chat(&self, code: bool) -> (ChatSession, Uuid) {
        let p = personas::Service {
            pool: self.svc.pool.clone(),
        }
        .create(
            Owner {
                workspace_id: self.ws,
                user_id: self.user,
            },
            &NewInput {
                name: format!("coder {code} {}", Uuid::new_v4()),
                code: Some(code),
                images: Some(true),
                ..NewInput::default()
            },
        )
        .await
        .unwrap();
        let chat = self
            .svc
            .start_chat(
                self.ws,
                self.user,
                ChatInput {
                    persona_id: Some(p.id),
                    message: Some(ChatMessageInput {
                        body: "make me a thing".to_owned(),
                        ..ChatMessageInput::default()
                    }),
                    ..ChatInput::default()
                },
            )
            .await
            .unwrap();
        let run = chat.current_run_id.unwrap();
        q::set_run_state(&self.svc.pool, run, "running", None, None)
            .await
            .unwrap()
            .unwrap();
        // The runner starts the turn the chat's first message queued.
        sqlx::query("UPDATE run_turns SET status = 'running', process_started_at = now() WHERE run_id = $1 AND status = 'pending'")
            .bind(run)
            .execute(&self.svc.pool)
            .await
            .unwrap();
        (chat, run)
    }
}

fn input(title: &str) -> StartChatVideoInput {
    StartChatVideoInput {
        title: title.to_owned(),
        width: 1280,
        height: 720,
        fps: 30,
        duration_sec: 5.0,
        script: "./render.py".to_owned(),
    }
}

#[tokio::test]
async fn a_video_job_runs_through_its_stages() {
    let Some(e) = env().await else { return };
    let (chat, run) = e.coding_chat(true).await;
    let job = e
        .svc
        .start_chat_video(e.ws, run, input(" Intro "))
        .await
        .unwrap();
    assert_eq!(job.title, "Intro");
    assert_eq!(
        (job.width, job.height, job.fps, job.duration_ms),
        (1280, 720, 30, 5000)
    );
    assert_eq!(job.script_path, "render.py");
    assert_eq!(job.chat_id, Some(chat.id));
    assert_eq!(job.stage, VIDEO_STAGE_WRITE);
    assert_eq!(job.state, "running");

    let checks = [VideoCheck {
        label: " Frame 1 is sharp ".into(),
        passed: Some(true),
    }];
    let job = e
        .svc
        .update_chat_video(
            e.ws,
            run,
            job.id,
            "render",
            Some(&checks),
            Some("./v2/render.py"),
        )
        .await
        .unwrap();
    assert_eq!(job.stage, VIDEO_STAGE_RENDER);
    assert_eq!(job.script_path, "v2/render.py");
    assert_eq!(
        job.checks,
        serde_json::json!([{"label": "Frame 1 is sharp", "passed": true}])
    );
    assert!(job.render_started_at.is_some());

    // Stages never go back; an unknown stage is refused; checks are bounded.
    let err = e
        .svc
        .update_chat_video(e.ws, run, job.id, "stills", None, None)
        .await;
    assert!(matches!(err, Err(AppError::Conflict { .. })), "{err:?}");
    let err = e
        .svc
        .update_chat_video(e.ws, run, job.id, "save", None, None)
        .await;
    assert!(matches!(err, Err(AppError::Invalid { .. })), "{err:?}");
    let too_many = vec![
        VideoCheck {
            label: "x".into(),
            passed: None
        };
        MAX_VIDEO_CHECKS + 1
    ];
    let err = e
        .svc
        .update_chat_video(e.ws, run, job.id, "encode", Some(&too_many), None)
        .await;
    assert!(matches!(err, Err(AppError::Invalid { .. })), "{err:?}");
    // Omitted checks and script keep what the job has.
    let job = e
        .svc
        .update_chat_video(e.ws, run, job.id, "encode", None, None)
        .await
        .unwrap();
    assert_eq!(job.script_path, "v2/render.py");
    assert_eq!(job.checks.as_array().map(Vec::len), Some(1));

    let job = e.svc.finish_chat_video(e.ws, run, job.id).await.unwrap();
    assert_eq!(job.stage, VIDEO_STAGE_SAVE);
    assert_eq!(job.state, "running");
    // Being saved: the agent can't touch it.
    for res in [
        e.svc.finish_chat_video(e.ws, run, job.id).await,
        e.svc.fail_chat_video(e.ws, run, job.id, "x", "").await,
        e.svc
            .update_chat_video(e.ws, run, job.id, "encode", None, None)
            .await,
    ] {
        assert!(matches!(res, Err(AppError::Conflict { .. })), "{res:?}");
    }
}

#[tokio::test]
async fn failing_a_job_records_why_and_ends_it() {
    let Some(e) = env().await else { return };
    let (_, run) = e.coding_chat(true).await;
    let job = e
        .svc
        .start_chat_video(e.ws, run, input("Clip"))
        .await
        .unwrap();
    let err = e.svc.fail_chat_video(e.ws, run, job.id, "  ", "log").await;
    assert!(matches!(err, Err(AppError::Invalid { .. })), "{err:?}");
    let log = format!("{}é{}", "x".repeat(10), "y".repeat(MAX_VIDEO_LOG_BYTES));
    let long_reason = "r".repeat(MAX_VIDEO_ERROR_RUNES + 50);
    let job = e
        .svc
        .fail_chat_video(e.ws, run, job.id, &long_reason, &log)
        .await
        .unwrap();
    assert_eq!(job.state, "failed");
    assert_eq!(job.failure_kind.as_deref(), Some(VIDEO_FAILURE_ERROR));
    assert_eq!(
        job.error.as_deref().map(|s| s.chars().count()),
        Some(MAX_VIDEO_ERROR_RUNES)
    );
    assert_eq!(job.error_log.len(), MAX_VIDEO_LOG_BYTES);
    assert!(job.finished_at.is_some());
    // A finished job is closed to further changes.
    let err = e.svc.finish_chat_video(e.ws, run, job.id).await;
    match err {
        Err(AppError::Conflict { message, .. }) => {
            assert!(message.contains("already failed"), "{message}")
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn start_checks_its_input_the_turn_and_the_cap() {
    let Some(e) = env().await else { return };
    let (_, run) = e.coding_chat(true).await;
    let bad = |f: &dyn Fn(&mut StartChatVideoInput)| {
        let mut i = input("T");
        f(&mut i);
        i
    };
    for i in [
        bad(&|i| i.title = "  ".into()),
        bad(&|i| i.title = "t".repeat(MAX_VIDEO_TITLE_RUNES + 1)),
        bad(&|i| i.width = 15),
        bad(&|i| i.height = 4321),
        bad(&|i| i.fps = 0),
        bad(&|i| i.fps = 241),
        bad(&|i| i.duration_sec = 0.05),
        bad(&|i| i.duration_sec = 3601.0),
        bad(&|i| i.duration_sec = f64::NAN),
        bad(&|i| i.script = "../x".into()),
    ] {
        let err = e.svc.start_chat_video(e.ws, run, i).await;
        assert!(matches!(err, Err(AppError::Invalid { .. })), "{err:?}");
    }
    for n in 0..MAX_CHAT_VIDEO_JOBS_PER_TURN {
        e.svc
            .start_chat_video(e.ws, run, input(&format!("v{n}")))
            .await
            .unwrap();
    }
    let err = e.svc.start_chat_video(e.ws, run, input("one more")).await;
    assert!(matches!(err, Err(AppError::Conflict { .. })), "{err:?}");

    // A job of another run isn't this run's to move.
    let (_, other) = e.coding_chat(true).await;
    let job = e
        .svc
        .start_chat_video(e.ws, other, input("mine"))
        .await
        .unwrap();
    let err = e.svc.finish_chat_video(e.ws, run, job.id).await;
    assert!(matches!(err, Err(AppError::Invalid { .. })), "{err:?}");
}

#[tokio::test]
async fn video_tools_need_a_coding_chat_with_a_running_turn() {
    let Some(e) = env().await else { return };
    let (_, plain) = e.coding_chat(false).await;
    let err = e.svc.start_chat_video(e.ws, plain, input("T")).await;
    match err {
        Err(AppError::Conflict { message, .. }) => {
            assert!(
                message.contains("needs a chat that can run code"),
                "{message}"
            )
        }
        other => panic!("{other:?}"),
    }
    // A run that isn't running (the turn ended).
    let (_, run) = e.coding_chat(true).await;
    q::set_run_state(&e.svc.pool, run, "waiting", None, None)
        .await
        .unwrap()
        .unwrap();
    let err = e.svc.start_chat_video(e.ws, run, input("T")).await;
    match err {
        Err(AppError::Conflict { message, .. }) => {
            assert!(
                message.contains("only work while you are answering"),
                "{message}"
            )
        }
        other => panic!("{other:?}"),
    }
    // A run that isn't a chat run at all.
    let err = e
        .svc
        .start_chat_video(e.ws, Uuid::new_v4(), input("T"))
        .await;
    assert!(err.is_err());
}
