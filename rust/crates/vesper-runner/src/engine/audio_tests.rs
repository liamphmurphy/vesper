//! Tests for `audio.rs` (Go `chat_audio_test.go`, from the runner's side:
//! Go's tests start and finish jobs through the API's audio tools, which
//! aren't in this crate, so the jobs are made with SQL here).

use std::path::PathBuf;
use std::sync::Arc;

use super::*;
use crate::engine::chat_images::tests::{MemStore, running_chat, with_store};
use crate::engine::test_support::{Env, setup};

/// A one-second 8 kHz mono WAV.
fn wav() -> Vec<u8> {
    let rate = 8000usize;
    let mut data = Vec::with_capacity(rate * 2);
    for i in 0..rate {
        let t = i as f64 / rate as f64;
        let v = ((2.0 * std::f64::consts::PI * 440.0 * t).sin() * 16000.0) as i16;
        data.extend_from_slice(&v.to_le_bytes());
    }
    let mut b = Vec::new();
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&((36 + data.len()) as u32).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&(rate as u32).to_le_bytes());
    b.extend_from_slice(&((rate * 2) as u32).to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&(data.len() as u32).to_le_bytes());
    b.extend_from_slice(&data);
    b
}

/// A running code-rendered audio job of the chat's run, at `stage`.
async fn audio_job(e: &Env, c: &RunCtx, chat: Uuid, stage: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO chat_audio_jobs (workspace_id, user_id, chat_id, run_id, title, duration_ms, stage, method)
         VALUES ($1, $2, $3, $4, 'Metal Riff: Demo!', 2000, $5, 'sox') RETURNING id",
    )
    .bind(e.ws)
    .bind(e.me)
    .bind(chat)
    .bind(c.run.id)
    .bind(stage)
    .fetch_one(&e.pool)
    .await
    .unwrap()
}

async fn job(e: &Env, id: Uuid) -> ChatAudioJob {
    sqlx::query_as("SELECT * FROM chat_audio_jobs WHERE id = $1")
        .bind(id)
        .fetch_one(&e.pool)
        .await
        .unwrap()
}

/// The job's directory in the run's workspace, created.
fn job_dir(e: &Env, c: &RunCtx, id: Uuid) -> PathBuf {
    let d =
        PathBuf::from(e.runner.backend.workspace_dir(&c.run.id.to_string())).join(audio_dir(id));
    std::fs::create_dir_all(&d).unwrap();
    d
}

// progress.json decodes as Go's json.Unmarshal does.
#[test]
fn progress_decodes_leniently_like_go() {
    let p = |b: &[u8]| parse_audio_progress(b);
    assert_eq!(
        p(br#"{"percent": null, "note": "mixing"}"#),
        Some(AudioProgress {
            percent: 0,
            note: "mixing".into()
        })
    );
    assert_eq!(
        p(b"{\"percent\": 40, \"note\": \"a\xffb\"}"),
        Some(AudioProgress {
            percent: 40,
            note: "a\u{fffd}b".into()
        })
    );
    assert_eq!(p(br#"{"percent": 40, "no"#), None, "half-written");
    assert_eq!(
        p(br#"{"percent": 4.5}"#),
        None,
        "Go's int rejects a fraction"
    );
}

#[test]
fn progress_and_filenames_are_cleaned() {
    let p = clean_audio_progress(AudioProgress {
        percent: 140,
        note: format!(" mixing\nstems {}", "x".repeat(200)),
    });
    assert_eq!(p.percent, 100);
    assert!(p.note.starts_with("mixing stems x") && p.note.chars().count() == 120);
    assert_eq!(
        clean_audio_progress(AudioProgress {
            percent: -3,
            note: String::new()
        })
        .percent,
        0
    );
    assert_eq!(
        audio_filename("Metal Riff: Demo!", ".vesper-run/audio/x/audio.wav"),
        "metal-riff-demo.wav"
    );
    assert_eq!(audio_filename("¡¡", "a/audio.mp3"), "audio.mp3");
    let long = audio_filename(&"ab-".repeat(40), "a/audio.ogg");
    assert!(
        long.len() <= 84 && !long.trim_end_matches(".ogg").ends_with('-'),
        "{long}"
    );
}

// Go TestChatAudioRendersAndSavesToLibrary, from the runner's side: the
// renderer's progress is copied once per change, and a saved job's file is
// stored, kept in the Library with its waveform, and the job finished.
#[tokio::test]
async fn progress_is_copied_and_a_finished_file_saved_to_the_library() {
    let Some(e) = setup().await else { return };
    let store = Arc::new(MemStore::default());
    let r = with_store(&e, Arc::clone(&store));
    let (c, _, chat) = running_chat(&e, "claude-code").await;
    let id = audio_job(&e, &c, chat, "render").await;
    let dir = job_dir(&e, &c, id);
    let mut stamps = AudioStamps::new();

    std::fs::write(
        dir.join(AUDIO_PROGRESS_FILE),
        r#"{"percent": 40, "note": "rendering\ndrums"}"#,
    )
    .unwrap();
    r.tick_audio(&e.ctx, &c, &mut stamps, false).await;
    let j = job(&e, id).await;
    assert_eq!((j.percent, j.stage_note.as_str()), (40, "rendering drums"));
    // A half-written file is read again on the next tick.
    std::fs::write(dir.join(AUDIO_PROGRESS_FILE), r#"{"percent": 7"#).unwrap();
    r.tick_audio(&e.ctx, &c, &mut stamps, false).await;
    assert_eq!(job(&e, id).await.percent, 40);

    sqlx::query("UPDATE chat_audio_jobs SET stage = 'save' WHERE id = $1")
        .bind(id)
        .execute(&e.pool)
        .await
        .unwrap();
    // Not rendered yet: waited for until the turn ends.
    r.tick_audio(&e.ctx, &c, &mut stamps, false).await;
    assert_eq!(job(&e, id).await.state, "running");

    let body = wav();
    std::fs::write(dir.join("audio.wav"), &body).unwrap();
    r.tick_audio(&e.ctx, &c, &mut stamps, false).await;
    let j = job(&e, id).await;
    assert_eq!(j.state, "done", "{j:?}");
    assert_eq!(j.output_filename.as_deref(), Some("metal-riff-demo.wav"));
    assert_eq!(j.output_content_type.as_deref(), Some("audio/wav"));
    assert_eq!(j.output_duration_ms, Some(1000));
    let key = j.output_blob_key.clone().unwrap();
    assert!(
        key.starts_with(&format!("chat-audio/{}/{id}/audio-", e.ws)) && key.ends_with(".wav"),
        "{key}"
    );
    assert_eq!(store.0.lock().unwrap()[&key], body);
    let lib: (Uuid, String, Option<i32>, Option<Vec<u8>>, String) = sqlx::query_as(
        "SELECT id, kind, duration_ms, peaks, source FROM library_items WHERE blob_key = $1",
    )
    .bind(&key)
    .fetch_one(&e.pool)
    .await
    .unwrap();
    assert_eq!(Some(lib.0), j.library_item_id);
    assert_eq!(
        (lib.1.as_str(), lib.2, lib.4.as_str()),
        ("audio", Some(1000), "generated")
    );
    assert!(lib.3.is_some_and(|p| !p.is_empty()));
    e.finish().await;
}

// Go TestChatAudioFinishedWithoutAFileFails and
// TestChatAudioUndecodableFormatKeepsNoWaveform's failure side: a missing
// file fails at the turn's end, a mislabelled one at once.
#[tokio::test]
async fn a_missing_or_mislabelled_file_fails_the_job() {
    let Some(e) = setup().await else { return };
    let store = Arc::new(MemStore::default());
    let r = with_store(&e, Arc::clone(&store));
    let (c, _, chat) = running_chat(&e, "claude-code").await;
    let missing = audio_job(&e, &c, chat, "save").await;
    job_dir(&e, &c, missing);
    let mut stamps = AudioStamps::new();
    r.tick_audio(&e.ctx, &c, &mut stamps, true).await;
    let j = job(&e, missing).await;
    assert_eq!(j.state, "failed");
    assert_eq!(
        j.error.as_deref(),
        Some(
            format!(
                "There was no audio file in {} (audio.wav, audio.mp3, audio.ogg or audio.m4a).",
                audio_dir(missing)
            )
            .as_str()
        )
    );

    let wrong = audio_job(&e, &c, chat, "save").await;
    std::fs::write(
        job_dir(&e, &c, wrong).join("audio.mp3"),
        b"plain text, not audio",
    )
    .unwrap();
    r.tick_audio(&e.ctx, &c, &mut stamps, false).await;
    let j = job(&e, wrong).await;
    assert_eq!(j.failure_kind.as_deref(), Some("error"));
    assert_eq!(
        j.error.as_deref(),
        Some(
            format!(
                "The file at {}/audio.mp3 isn't the audio its extension says.",
                audio_dir(wrong)
            )
            .as_str()
        )
    );

    // Without storage nothing can be saved.
    let nostore = audio_job(&e, &c, chat, "save").await;
    e.runner.tick_audio(&e.ctx, &c, &mut stamps, false).await;
    assert_eq!(
        job(&e, nostore).await.error.as_deref(),
        Some("Vesper has no storage configured for audio, so it couldn't be saved.")
    );
    assert!(store.keys().is_empty());
    e.finish().await;
}

// Go TestChatAudioUnfinishedFailsAtTurnEnd: jobs still running when the
// turn ends fail, as stopped when the run was.
#[tokio::test]
async fn unfinished_jobs_fail_when_the_turn_ends() {
    let Some(e) = setup().await else { return };
    let (c, _, chat) = running_chat(&e, "claude-code").await;
    let a = audio_job(&e, &c, chat, "render").await;
    e.runner.fail_leftover_audio(&e.ctx, &c).await;
    let j = job(&e, a).await;
    assert_eq!(
        (
            j.state.as_str(),
            j.failure_kind.as_deref(),
            j.error.as_deref()
        ),
        (
            "failed",
            Some("error"),
            Some("The reply ended before the audio was finished.")
        )
    );
    let b = audio_job(&e, &c, chat, "render").await;
    sqlx::query("UPDATE runs SET state = 'cancelled' WHERE id = $1")
        .bind(c.run.id)
        .execute(&e.pool)
        .await
        .unwrap();
    e.runner.fail_leftover_audio(&e.ctx, &c).await;
    let j = job(&e, b).await;
    assert_eq!(
        (j.failure_kind.as_deref(), j.error.as_deref()),
        (
            Some("stopped"),
            Some("Stopped before the audio was finished.")
        )
    );
    e.finish().await;
}
