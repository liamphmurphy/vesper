//! Tests for `videos.rs` (port of `server/internal/runner/videos_internal_test.go`
//! and `server/internal/runner/chat_videos_test.go` from the runner's side).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use super::*;
use crate::engine::chat_images::tests::{MemStore, PNG, running_chat, with_store};
use crate::engine::test_support::{Env, setup};

/// Builds a minimal valid MP4 buffer with `ftyp`, `moov` (`mvhd` + `trak` with
/// `tkhd` and `mdia`/`hdlr`/`minf`/`stbl`/`stsd`) reporting the given
/// duration (ms), dimensions, and 4cc codec (e.g. `b"avc1"` -> `"H.264"`).
fn minimal_mp4(duration_ms: u32, width: u32, height: u32, codec: &[u8; 4]) -> Vec<u8> {
    fn mp4_box(typ: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let len = (8 + payload.len()) as u32;
        let mut out = Vec::with_capacity(len as usize);
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(typ);
        out.extend_from_slice(payload);
        out
    }

    let ftyp = mp4_box(b"ftyp", b"isom\0\0\x02\0isomiso2avc1mp41");

    // mvhd v0: version/flags(4) + creation(4) + mod(4) + timescale(4) + duration(4) + rest(12)
    let mut mvhd_payload = vec![0u8; 32];
    mvhd_payload[12..16].copy_from_slice(&1000u32.to_be_bytes());
    mvhd_payload[16..20].copy_from_slice(&duration_ms.to_be_bytes());
    let mvhd = mp4_box(b"mvhd", &mvhd_payload);

    // tkhd: 84 bytes, last 8 bytes are width<<16 and height<<16.
    let mut tkhd_payload = vec![0u8; 84];
    tkhd_payload[76..80].copy_from_slice(&(width << 16).to_be_bytes());
    tkhd_payload[80..84].copy_from_slice(&(height << 16).to_be_bytes());
    let tkhd = mp4_box(b"tkhd", &tkhd_payload);

    // hdlr: version/flags(4) + pre_defined(4) + handler_type(4)
    let mut hdlr_payload = vec![0u8; 16];
    hdlr_payload[8..12].copy_from_slice(b"vide");
    let hdlr = mp4_box(b"hdlr", &hdlr_payload);

    // stsd: version/flags(4) + count(4) + entry_size(4) + codec(4)
    let mut stsd_payload = vec![0u8; 16];
    stsd_payload[4..8].copy_from_slice(&1u32.to_be_bytes());
    stsd_payload[8..12].copy_from_slice(&8u32.to_be_bytes());
    stsd_payload[12..16].copy_from_slice(codec);
    let stsd = mp4_box(b"stsd", &stsd_payload);
    let stbl = mp4_box(b"stbl", &stsd);
    let minf = mp4_box(b"minf", &stbl);

    let mut mdia_payload = Vec::new();
    mdia_payload.extend_from_slice(&hdlr);
    mdia_payload.extend_from_slice(&minf);
    let mdia = mp4_box(b"mdia", &mdia_payload);

    let mut trak_payload = Vec::new();
    trak_payload.extend_from_slice(&tkhd);
    trak_payload.extend_from_slice(&mdia);
    let trak = mp4_box(b"trak", &trak_payload);

    let mut moov_payload = Vec::new();
    moov_payload.extend_from_slice(&mvhd);
    moov_payload.extend_from_slice(&trak);
    let moov = mp4_box(b"moov", &moov_payload);

    let mut out = Vec::new();
    out.extend_from_slice(&ftyp);
    out.extend_from_slice(&moov);
    out
}

/// Inserts a running video job for the chat's run.
async fn video_job(
    e: &Env,
    c: &RunCtx,
    chat: Uuid,
    title: &str,
    stage: &str,
    script: &str,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO chat_video_jobs (workspace_id, user_id, chat_id, run_id, title, width, height, fps, duration_ms, script_path, stage)
         VALUES ($1, $2, $3, $4, $5, 640, 360, 30, 2000, $6, $7) RETURNING id",
    )
    .bind(e.ws)
    .bind(e.me)
    .bind(chat)
    .bind(c.run.id)
    .bind(title)
    .bind(script)
    .bind(stage)
    .fetch_one(&e.pool)
    .await
    .unwrap()
}

async fn get_job(e: &Env, id: Uuid) -> ChatVideoJob {
    sqlx::query_as("SELECT * FROM chat_video_jobs WHERE id = $1")
        .bind(id)
        .fetch_one(&e.pool)
        .await
        .unwrap()
}

fn job_dir(e: &Env, c: &RunCtx, id: Uuid) -> PathBuf {
    let d =
        PathBuf::from(e.runner.backend.workspace_dir(&c.run.id.to_string())).join(video_dir(id));
    std::fs::create_dir_all(&d).unwrap();
    d
}

// --- Unit tests (Go videos_internal_test.go) ---

#[test]
fn test_frame_slot() {
    let cases = [
        ("preview.jpg", Some(("preview", 0))),
        ("poster.jpg", Some(("poster", 0))),
        ("stills/0120.png", Some(("still", 120))),
        ("stills/3.jpeg", Some(("still", 3))),
        ("strip/07.jpg", Some(("strip", 7))),
        ("strip/30.jpg", None),
        ("stills/a.png", None),
        ("strip/1.gif", None),
        ("notes.txt", None),
    ];
    for (rel, want) in cases {
        assert_eq!(frame_slot(rel), want, "{rel}");
    }
}

#[test]
fn test_clean_progress() {
    let p = clean_progress(VideoProgress {
        frames_done: 900,
        frames_total: 450,
        stage: String::new(),
        note: " H.264\nCRF 18 ".into(),
    });
    assert_eq!(p.frames_done, 450);
    assert_eq!(p.frames_total, 450);
    assert_eq!(p.note, "H.264 CRF 18");

    let p = clean_progress(VideoProgress {
        frames_done: 5,
        frames_total: -1,
        stage: String::new(),
        note: String::new(),
    });
    assert_eq!((p.frames_done, p.frames_total), (0, 0));
}

#[test]
fn test_script_tail() {
    let (n, tail) = script_tail("a\nb\n\n\nc\nd\ne\nf\ng\n\n");
    assert_eq!(n, 9);
    assert_eq!(tail, "b\nc\nd\ne\nf\ng");

    let (n, tail) = script_tail("");
    assert_eq!((n, tail.as_str()), (0, ""));
}

#[test]
fn test_video_filename() {
    assert_eq!(
        video_filename("Black cat — on a rainy street!"),
        "black-cat-on-a-rainy-street.mp4"
    );
    assert_eq!(video_filename("猫"), "video.mp4");
}

// --- Integration tests (Go chat_videos_test.go) ---

// Go TestChatVideoRendersAndSavesToLibrary: copies stills, filmstrip, preview
// and poster, records progress + redacted script tail, stores the finished MP4
// with what its boxes say, and keeps it in the Library with its own poster.
#[tokio::test]
async fn chat_video_renders_and_saves_to_library() {
    let Some(e) = setup().await else { return };
    let store = Arc::new(MemStore::default());
    let r = with_store(&e, Arc::clone(&store));
    let (c, _, chat) = running_chat(&e, "claude-code").await;
    let id = video_job(
        &e,
        &c,
        chat,
        "Black cat on a rainy street",
        "render",
        "render.py",
    )
    .await;
    let ws_root = PathBuf::from(e.runner.backend.workspace_dir(&c.run.id.to_string()));
    let dir = job_dir(&e, &c, id);
    std::fs::create_dir_all(dir.join("stills")).unwrap();
    std::fs::create_dir_all(dir.join("strip")).unwrap();

    // Script with a secret that must be redacted.
    std::fs::write(
        ws_root.join("render.py"),
        "import sys\nTOKEN = 'super-secret-value'\ndef main():\n    pass\n\nif __name__ == '__main__':\n    main()\n",
    )
    .unwrap();
    std::fs::write(
        dir.join(VIDEO_PROGRESS_FILE),
        r#"{"frames_done": 60, "frames_total": 60, "stage": "encode", "note": "H.264 (libx264, CRF 18)"}"#,
    )
    .unwrap();
    std::fs::write(dir.join("stills/0000.png"), PNG).unwrap();
    std::fs::write(dir.join("stills/0030.png"), PNG).unwrap();
    std::fs::write(dir.join("strip/00.png"), PNG).unwrap();
    std::fs::write(dir.join("strip/29.png"), PNG).unwrap();
    std::fs::write(dir.join(VIDEO_PREVIEW_FILE), PNG).unwrap();
    std::fs::write(dir.join(VIDEO_POSTER_FILE), PNG).unwrap();

    let secret = HashMap::from([("SECRET".to_string(), "super-secret-value".to_string())]);
    let sync = VideoSync::new(Arc::clone(&r), c.clone(), secret);
    sync.tick(&e.ctx, false).await;

    let j = get_job(&e, id).await;
    assert_eq!(j.stage, VIDEO_STAGE_ENCODE);
    assert_eq!((j.frames_done, j.frames_total), (60, 60));
    assert_eq!(j.stage_note, "H.264 (libx264, CRF 18)");
    assert_eq!(j.script_lines, 7);
    assert!(j.script_tail.ends_with("    main()"), "{}", j.script_tail);
    assert!(
        !j.script_tail.contains("super-secret-value"),
        "secret leaked: {}",
        j.script_tail
    );

    let frames = qv::chat_video_frames(&e.pool, &[id]).await.unwrap();
    let got: HashSet<String> = frames
        .iter()
        .map(|f| format!("{}/{}", f.kind, f.idx))
        .collect();
    for want in [
        "still/0",
        "still/30",
        "strip/0",
        "strip/29",
        "preview/0",
        "poster/0",
    ] {
        assert!(got.contains(want), "frames {got:?} missing {want}");
    }
    assert_eq!(frames.len(), 6);
    for f in &frames {
        assert!(
            store.0.lock().unwrap().contains_key(&f.blob_key),
            "frame {}/{} not stored",
            f.kind,
            f.idx
        );
    }

    // Move to save without output yet: waits until turn end.
    sqlx::query("UPDATE chat_video_jobs SET stage = 'save' WHERE id = $1")
        .bind(id)
        .execute(&e.pool)
        .await
        .unwrap();
    sync.tick(&e.ctx, false).await;
    assert_eq!(get_job(&e, id).await.state, "running");

    // Write valid MP4 and tick.
    let mp4 = minimal_mp4(2000, 640, 360, b"avc1");
    std::fs::write(dir.join(VIDEO_OUTPUT_FILE), &mp4).unwrap();
    sync.tick(&e.ctx, false).await;

    let j = get_job(&e, id).await;
    assert_eq!(j.state, "done", "{j:?}");
    assert_eq!(j.output_content_type.as_deref(), Some("video/mp4"));
    assert_eq!(j.output_codec, "H.264");
    assert_eq!(j.output_duration_ms, Some(2000));
    assert_eq!(
        j.output_filename.as_deref(),
        Some("black-cat-on-a-rainy-street.mp4")
    );
    let lib_id = j.library_item_id.expect("library item");
    let lib: (String, String, Option<String>, Option<i32>, Option<i32>, Option<i32>) =
        sqlx::query_as(
            "SELECT kind, blob_key, poster_key, duration_ms, width, height FROM library_items WHERE id = $1",
        )
        .bind(lib_id)
        .fetch_one(&e.pool)
        .await
        .unwrap();
    assert_eq!(lib.0, "video");
    assert_eq!(Some(lib.1.as_str()), j.output_blob_key.as_deref());
    let poster = lib.2.expect("poster key");
    assert_eq!((lib.3, lib.4, lib.5), (Some(2000), Some(640), Some(360)));
    assert!(store.0.lock().unwrap().contains_key(&poster));
    assert!(store.0.lock().unwrap().contains_key(&lib.1));
    e.finish().await;
}

// Go TestChatVideoUnfinishedFailsAtTurnEnd: a job left running fails when the
// turn ends, as stopped when the run was stopped.
#[tokio::test]
async fn chat_video_unfinished_fails_at_turn_end() {
    let Some(e) = setup().await else { return };
    let store = Arc::new(MemStore::default());
    let r = with_store(&e, Arc::clone(&store));
    let (c, _, chat) = running_chat(&e, "claude-code").await;

    let id = video_job(&e, &c, chat, "Half done", "encode", "").await;
    let sync = VideoSync::new(Arc::clone(&r), c.clone(), HashMap::new());
    r.finish_video_sync(&e.ctx, &sync).await;
    let j = get_job(&e, id).await;
    assert_eq!(j.state, "failed");
    assert_eq!(j.failure_kind.as_deref(), Some(VIDEO_FAILURE_ERROR));
    assert!(j.error.as_deref().unwrap_or("").contains("ended before"));

    // Stopped run marks failure_kind = stopped.
    let id2 = video_job(&e, &c, chat, "Stopped", "render", "").await;
    sqlx::query("UPDATE runs SET state = 'cancelled' WHERE id = $1")
        .bind(c.run.id)
        .execute(&e.pool)
        .await
        .unwrap();
    let sync2 = VideoSync::new(Arc::clone(&r), c.clone(), HashMap::new());
    r.finish_video_sync(&e.ctx, &sync2).await;
    let j2 = get_job(&e, id2).await;
    assert_eq!(j2.state, "failed");
    assert_eq!(j2.failure_kind.as_deref(), Some(VIDEO_FAILURE_STOPPED));
    assert!(j2.error.as_deref().unwrap_or("").contains("Stopped before"));
    e.finish().await;
}

// Go TestChatVideoMissingFileFails and TestChatVideoWithoutStorageFails.
#[tokio::test]
async fn chat_video_missing_file_and_no_storage_fail() {
    let Some(e) = setup().await else { return };
    let store = Arc::new(MemStore::default());
    let r = with_store(&e, Arc::clone(&store));
    let (c, _, chat) = running_chat(&e, "claude-code").await;

    let missing = video_job(&e, &c, chat, "Nothing", "save", "").await;
    job_dir(&e, &c, missing);
    let sync = VideoSync::new(Arc::clone(&r), c.clone(), HashMap::new());
    r.finish_video_sync(&e.ctx, &sync).await;
    let j = get_job(&e, missing).await;
    assert_eq!(j.state, "failed");
    assert!(j.error.as_deref().unwrap_or("").contains("no video file"));
    assert!(j.library_item_id.is_none());

    // Non-MP4 file fails immediately.
    let bad = video_job(&e, &c, chat, "Not MP4", "save", "").await;
    std::fs::write(job_dir(&e, &c, bad).join(VIDEO_OUTPUT_FILE), b"not an mp4").unwrap();
    sync.tick(&e.ctx, false).await;
    let j = get_job(&e, bad).await;
    assert_eq!(j.state, "failed");
    assert!(j.error.as_deref().unwrap_or("").contains("isn't an MP4"));

    // Without storage configured, saving fails cleanly.
    let nostore = video_job(&e, &c, chat, "Nowhere", "save", "").await;
    let sync_no_store = VideoSync::new(Arc::clone(&e.runner), c.clone(), HashMap::new());
    sync_no_store.tick(&e.ctx, false).await;
    let j = get_job(&e, nostore).await;
    assert_eq!(j.state, "failed");
    assert!(j.error.as_deref().unwrap_or("").contains("no storage"));
    assert!(j.library_item_id.is_none());
    e.finish().await;
}
