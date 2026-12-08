//! Tests of `chat_audio.go` (the Go suite has none of its own): the job
//! lifecycle against a database, and the music turn check.

use vesper_db::testdb;

use super::*;
use crate::personas::service::{self as personas, NewInput, Owner};
use crate::runs::chat::{ChatInput, ChatMessageInput};
use crate::store::runs as q;

#[test]
fn stage_order_and_paths() {
    assert!(audio_stage_order(AUDIO_STAGE_COMPOSE) < audio_stage_order(AUDIO_STAGE_RENDER));
    assert!(audio_stage_order(AUDIO_STAGE_CHECK) < audio_stage_order(AUDIO_STAGE_SAVE));
    let id = Uuid::nil();
    assert_eq!(audio_dir(id), format!(".vesper-run/audio/{id}"));
    assert_eq!(
        audio_output_paths(id),
        [".wav", ".mp3", ".ogg", ".m4a"].map(|e| format!(".vesper-run/audio/{id}/audio{e}"))
    );
}

#[test]
fn method_is_one_bounded_line() {
    assert_eq!(
        clean_audio_method(" MIDI →\nFluidSynth ").unwrap(),
        "MIDI → FluidSynth"
    );
    assert_eq!(clean_audio_method("").unwrap(), "");
    assert!(clean_audio_method(&"m".repeat(MAX_AUDIO_METHOD_RUNES + 1)).is_err());
    assert!(clean_audio_method(&"é".repeat(MAX_AUDIO_METHOD_RUNES)).is_ok());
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
    Some(Env {
        svc: Service::new(pool),
        ws: me.workspace_id,
        user: me.id,
        _db: db,
    })
}

impl Env {
    /// A chat whose persona may run code, with its first turn running.
    async fn coding_chat(&self, code: bool) -> (ChatSession, Uuid) {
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

fn input(title: &str) -> StartChatAudioInput {
    StartChatAudioInput {
        title: title.to_owned(),
        duration_sec: 12.5,
        method: "synth\nsine".to_owned(),
        script: "./make.py".to_owned(),
    }
}

#[tokio::test]
async fn an_audio_job_runs_through_its_stages() {
    let Some(e) = env().await else { return };
    let (chat, run) = e.coding_chat(true).await;
    let job = e
        .svc
        .start_chat_audio(e.ws, run, input(" Theme "))
        .await
        .unwrap();
    assert_eq!(job.title, "Theme");
    assert_eq!(job.duration_ms, 12500);
    assert_eq!(job.method, "synth sine");
    assert_eq!(job.script_path, "make.py");
    assert_eq!(job.chat_id, Some(chat.id));
    assert_eq!(
        (job.stage.as_str(), job.state.as_str()),
        (AUDIO_STAGE_COMPOSE, "running")
    );

    let checks = [AudioCheck {
        label: " Peak under 0 dB ".into(),
        passed: Some(false),
    }];
    let job = e
        .svc
        .update_chat_audio(
            e.ws,
            run,
            job.id,
            "check",
            Some(&checks),
            Some("v2.py"),
            Some("MIDI"),
        )
        .await
        .unwrap();
    assert_eq!(job.stage, AUDIO_STAGE_CHECK);
    assert_eq!(
        (job.script_path.as_str(), job.method.as_str()),
        ("v2.py", "MIDI")
    );
    assert_eq!(
        job.checks,
        serde_json::json!([{"label": "Peak under 0 dB", "passed": false}])
    );

    let err = e
        .svc
        .update_chat_audio(e.ws, run, job.id, "render", None, None, None)
        .await;
    assert!(matches!(err, Err(AppError::Conflict { .. })), "{err:?}");
    let err = e
        .svc
        .update_chat_audio(e.ws, run, job.id, "compose", None, None, None)
        .await;
    assert!(matches!(err, Err(AppError::Invalid { .. })), "{err:?}");
    let err = e
        .svc
        .update_chat_audio(
            e.ws,
            run,
            job.id,
            "check",
            None,
            None,
            Some(&"m".repeat(201)),
        )
        .await;
    assert!(matches!(err, Err(AppError::Invalid { .. })), "{err:?}");
    // Nothing given keeps what the job has.
    let job = e
        .svc
        .update_chat_audio(e.ws, run, job.id, "check", None, None, None)
        .await
        .unwrap();
    assert_eq!(
        (job.script_path.as_str(), job.method.as_str()),
        ("v2.py", "MIDI")
    );
    assert_eq!(job.checks.as_array().map(Vec::len), Some(1));

    let job = e.svc.finish_chat_audio(e.ws, run, job.id).await.unwrap();
    assert_eq!(job.stage, AUDIO_STAGE_SAVE);
    for res in [
        e.svc.finish_chat_audio(e.ws, run, job.id).await,
        e.svc.fail_chat_audio(e.ws, run, job.id, "x", "").await,
        e.svc
            .update_chat_audio(e.ws, run, job.id, "check", None, None, None)
            .await,
    ] {
        assert!(matches!(res, Err(AppError::Conflict { .. })), "{res:?}");
    }
}

#[tokio::test]
async fn failing_a_job_and_the_per_turn_cap() {
    let Some(e) = env().await else { return };
    let (_, run) = e.coding_chat(true).await;
    let job = e.svc.start_chat_audio(e.ws, run, input("A")).await.unwrap();
    let err = e.svc.fail_chat_audio(e.ws, run, job.id, " ", "").await;
    assert!(matches!(err, Err(AppError::Invalid { .. })), "{err:?}");
    let job = e
        .svc
        .fail_chat_audio(e.ws, run, job.id, " no synth ", " log tail ")
        .await
        .unwrap();
    assert_eq!(job.state, "failed");
    assert_eq!(job.error.as_deref(), Some("no synth"));
    assert_eq!(job.error_log, "log tail");
    assert_eq!(job.failure_kind.as_deref(), Some("error"));
    let err = e.svc.finish_chat_audio(e.ws, run, job.id).await;
    match err {
        Err(AppError::Conflict { message, .. }) => {
            assert!(message.contains("already failed"), "{message}")
        }
        other => panic!("{other:?}"),
    }
    // The failed job still counts toward the reply's cap.
    for n in 1..MAX_CHAT_AUDIO_JOBS_PER_TURN {
        e.svc
            .start_chat_audio(e.ws, run, input(&format!("a{n}")))
            .await
            .unwrap();
    }
    let err = e.svc.start_chat_audio(e.ws, run, input("one more")).await;
    assert!(matches!(err, Err(AppError::Conflict { .. })), "{err:?}");
    for bad in [
        StartChatAudioInput {
            title: String::new(),
            ..input("x")
        },
        StartChatAudioInput {
            duration_sec: 0.01,
            ..input("x")
        },
        StartChatAudioInput {
            duration_sec: 4000.0,
            ..input("x")
        },
        StartChatAudioInput {
            script: "/abs".into(),
            ..input("x")
        },
        StartChatAudioInput {
            method: "m".repeat(201),
            ..input("x")
        },
    ] {
        let err = e.svc.start_chat_audio(e.ws, run, bad).await;
        assert!(matches!(err, Err(AppError::Invalid { .. })), "{err:?}");
    }
    let (_, plain) = e.coding_chat(false).await;
    let err = e.svc.start_chat_audio(e.ws, plain, input("x")).await;
    match err {
        Err(AppError::Conflict { message, .. }) => assert!(
            message.contains("Rendering audio needs a chat that can run code"),
            "{message}"
        ),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_music_turn_works_without_code() {
    let Some(e) = env().await else { return };
    let (chat, run) = e.coding_chat(false).await;
    let (r, c, t) = e.svc.chat_turn_for_music(e.ws, run).await.unwrap();
    assert_eq!((r.id, c.id, t.run_id), (run, chat.id, run));
    assert_eq!(t.status, "running");
    q::set_run_state(&e.svc.pool, run, "waiting", None, None)
        .await
        .unwrap()
        .unwrap();
    let err = e.svc.chat_turn_for_music(e.ws, run).await;
    match err {
        Err(AppError::Conflict { message, .. }) => assert!(
            message.contains("only works while you are answering"),
            "{message}"
        ),
        other => panic!("{other:?}"),
    }
    // A run that isn't a chat's.
    sqlx::query("UPDATE runs SET purpose = 'research', state = 'running' WHERE id = $1")
        .bind(run)
        .execute(&e.svc.pool)
        .await
        .unwrap();
    let err = e.svc.chat_turn_for_music(e.ws, run).await;
    match err {
        Err(AppError::Conflict { message, .. }) => {
            assert!(message.contains("only works in a chat"), "{message}")
        }
        other => panic!("{other:?}"),
    }
}
