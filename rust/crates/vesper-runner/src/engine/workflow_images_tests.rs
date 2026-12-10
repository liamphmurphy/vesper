//! Tests for `workflow_images.rs` (Go `workflow_images_test.go`, at the
//! runner's boundary: Go's tests drive whole workflows through the API's
//! engine, which isn't in this crate). The step's agent run is a running
//! run made a workflow step's.

use std::sync::Arc;

use serde_json::json;
use uuid::Uuid;
use vesper_harness::agentdef::OPTION_IMAGE_ENGINE;

use super::*;
use crate::engine::chat_images::tests::{
    FakeMedia, FakeMediaService, MemStore, PNG, events, running_chat, with_store,
};
use crate::engine::chat_images::{MediaError, MediaImage};
use crate::engine::test_support::{Env, setup};

/// Makes `run` the agent run of the running `judge` step of a two-step
/// workflow whose `gen` step made an image (stored in `store`). Returns the
/// judge step's id.
async fn workflow(e: &Env, chat: Uuid, run: Uuid, store: &MemStore) -> Uuid {
    let graph = json!({
        "nodes": [{"id": "gen", "type": "agent", "title": "Gen"}, {"id": "judge", "type": "agent", "title": "Judge"}],
        "edges": [{"from": "gen", "to": "judge"}],
    });
    let wf: Uuid = sqlx::query_scalar(
        "INSERT INTO workflow_runs (workspace_id, user_id, chat_id, name, version, graph, input) VALUES ($1, $2, $3, 'Art', 1, $4, 'go') RETURNING id",
    )
    .bind(e.ws)
    .bind(e.me)
    .bind(chat)
    .bind(graph)
    .fetch_one(&e.pool)
    .await
    .unwrap();
    let gen_step: Uuid = sqlx::query_scalar(
        "INSERT INTO workflow_steps (run_id, node_id, attempt, state, output) VALUES ($1, 'gen', 1, 'done', 'made one') RETURNING id",
    )
    .bind(wf)
    .fetch_one(&e.pool)
    .await
    .unwrap();
    store.insert("gen/key", PNG);
    sqlx::query(
        "INSERT INTO workflow_step_images (step_id, run_id, filename, content_type, size_bytes, blob_key) VALUES ($1, $2, 'gen.png', 'image/png', $3, 'gen/key')",
    )
    .bind(gen_step)
    .bind(wf)
    .bind(PNG.len() as i64)
    .execute(&e.pool)
    .await
    .unwrap();
    sqlx::query_scalar(
        "INSERT INTO workflow_steps (run_id, node_id, attempt, state, agent_run_id) VALUES ($1, 'judge', 1, 'running', $2) RETURNING id",
    )
    .bind(wf)
    .bind(run)
    .fetch_one(&e.pool)
    .await
    .unwrap()
}

async fn step_images(e: &Env, step: Uuid) -> Vec<(String, String, String)> {
    sqlx::query_as("SELECT filename, content_type, blob_key FROM workflow_step_images WHERE step_id = $1 ORDER BY id")
        .bind(step)
        .fetch_all(&e.pool)
        .await
        .unwrap()
}

async fn step_output(e: &Env, step: Uuid) -> String {
    sqlx::query_scalar("SELECT output FROM workflow_steps WHERE id = $1")
        .bind(step)
        .fetch_one(&e.pool)
        .await
        .unwrap()
}

// A step sees the images of earlier steps as files and inline copies; an
// image step also gets its outbox. Without attachment storage it can't.
#[tokio::test]
async fn a_step_gets_the_images_of_earlier_steps() {
    let Some(e) = setup().await else { return };
    let store = Arc::new(MemStore::default());
    let (mut c, _, chat) = running_chat(&e, "claude-code").await;
    workflow(&e, chat, c.run.id, &store).await;
    let r = with_store(&e, Arc::clone(&store));

    let (files, attachments) = r.workflow_turn_images(&e.ctx, &c).await.unwrap();
    assert_eq!(
        attachments
            .iter()
            .filter_map(|a| a.path.as_deref())
            .collect::<Vec<_>>(),
        vec![".vesper-run/workflow-images/1.png"]
    );
    assert_eq!(files[".vesper-run/workflow-images/1.png"], PNG);
    assert!(!files.contains_key(".vesper-run/outbox/.keep"));
    let inline = attachments[0].inline.as_ref().unwrap();
    assert_eq!(
        (inline.media_type.as_str(), inline.data.as_slice()),
        ("image/png", PNG)
    );

    c.spec
        .harness_options
        .insert(OPTION_IMAGE_GENERATION.into(), "true".into());
    let (files, _) = r.workflow_turn_images(&e.ctx, &c).await.unwrap();
    assert!(files.contains_key(".vesper-run/outbox/.keep"));

    let err = e.runner.workflow_turn_images(&e.ctx, &c).await.unwrap_err();
    assert_eq!(
        err.to_string(),
        "Couldn't load the images from earlier steps: no attachment storage is configured."
    );
    e.finish().await;
}

// Go TestWorkflowImagePipeline and TestWorkflowImageStepWithoutAnImageFails,
// from the step's end: what it left in its outbox is stored against it, and
// a step that left nothing fails, saying a refusal is one.
#[tokio::test]
async fn an_image_steps_outbox_is_stored_against_it() {
    let Some(e) = setup().await else { return };
    let store = Arc::new(MemStore::default());
    let (c, _, chat) = running_chat(&e, "codex").await;
    let step = workflow(&e, chat, c.run.id, &store).await;
    let r = with_store(&e, Arc::clone(&store));
    let none = HashMap::new();

    let err = r
        .finish_workflow_image_step(&e.ctx, &c, &TurnResult::default(), 0, None, &none)
        .await
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "The step finished without producing an image."
    );
    sqlx::query("UPDATE workflow_steps SET output = 'Refused: this violates the content policy.' WHERE id = $1")
        .bind(step)
        .execute(&e.pool)
        .await
        .unwrap();
    let err = r
        .finish_workflow_image_step(&e.ctx, &c, &TurnResult::default(), 0, None, &none)
        .await
        .unwrap_err();
    assert!(
        err.to_string()
            .starts_with("The image was rejected by moderation: "),
        "{err}"
    );
    // A failed harness is reported the usual way unless it was a refusal.
    assert!(
        r.finish_workflow_image_step(
            &e.ctx,
            &c,
            &TurnResult {
                error: "boom".into(),
                ..TurnResult::default()
            },
            0,
            Some("exit"),
            &none
        )
        .await
        .is_err()
    );
    sqlx::query("UPDATE workflow_steps SET output = '' WHERE id = $1")
        .bind(step)
        .execute(&e.pool)
        .await
        .unwrap();
    assert!(
        r.finish_workflow_image_step(
            &e.ctx,
            &c,
            &TurnResult {
                error: "boom".into(),
                ..TurnResult::default()
            },
            1,
            None,
            &none
        )
        .await
        .is_ok()
    );

    let outbox = std::path::Path::new(&e.runner.backend.workspace_dir(&c.run.id.to_string()))
        .join(".vesper-run/outbox");
    std::fs::create_dir_all(&outbox).unwrap();
    std::fs::write(outbox.join("fox.png"), PNG).unwrap();
    std::fs::write(outbox.join("notes.txt"), "not an image").unwrap();
    r.finish_workflow_image_step(&e.ctx, &c, &TurnResult::default(), 0, None, &none)
        .await
        .unwrap();
    let imgs = step_images(&e, step).await;
    assert_eq!(imgs.len(), 1);
    assert_eq!(
        (imgs[0].0.as_str(), imgs[0].1.as_str()),
        ("fox.png", "image/png")
    );
    assert_eq!(store.0.lock().unwrap()[&imgs[0].2], PNG);
    assert_eq!(step_output(&e, step).await, "Generated an image.");

    // A stopped run's images don't count.
    sqlx::query("UPDATE runs SET state = 'cancelled' WHERE id = $1")
        .bind(c.run.id)
        .execute(&e.pool)
        .await
        .unwrap();
    r.finish_workflow_image_step(&e.ctx, &c, &TurnResult::default(), 0, None, &none)
        .await
        .unwrap();
    assert_eq!(step_images(&e, step).await.len(), 1);
    e.finish().await;
}

/// A workflow run on the Gemini API engine, with `media` as its provider.
async fn gemini_step(
    e: &Env,
    store: &Arc<MemStore>,
    media: Arc<FakeMedia>,
) -> (Arc<Runner>, RunCtx, RunTurn, Uuid) {
    let (mut c, turn, chat) = running_chat(e, "codex").await;
    let step = workflow(e, chat, c.run.id, store).await;
    sqlx::query("UPDATE runs SET purpose = 'workflow' WHERE id = $1")
        .bind(c.run.id)
        .execute(&e.pool)
        .await
        .unwrap();
    c.run.purpose = "workflow".into();
    c.spec
        .harness_options
        .insert(OPTION_IMAGE_ENGINE.into(), "gemini".into());
    let mut r = Runner::new(
        crate::engine::runner_lifecycle::Config {
            attachment_bucket: "artifacts".into(),
            ..e.runner.cfg.clone()
        },
        e.pool.clone(),
        Arc::clone(&e.runner.backend),
    );
    r.blobs = Some(store.clone());
    r.attachments = Some(store.clone());
    r.media = Some(Arc::new(FakeMediaService(media)));
    (Arc::new(r), c, turn, step)
}

// Go TestWorkflowImageStepOnGeminiAPI: the step's image is made in-process
// from its prompt and the earlier steps' images, stored against it, and the
// turn ends cleanly.
#[tokio::test]
async fn a_gemini_step_makes_its_image_in_process() {
    let Some(e) = setup().await else { return };
    let store = Arc::new(MemStore::default());
    let fake = FakeMedia::new(Ok(MediaImage {
        data: PNG.to_vec(),
        filename_ext: String::new(),
        model: "imagen".into(),
    }));
    let (r, c, turn, step) = gemini_step(&e, &store, Arc::clone(&fake)).await;
    r.run_workflow_gemini_image_step(&e.ctx, &c, &turn).await;

    let req = fake.requests.lock().unwrap()[0].clone();
    assert_eq!(req.prompt, turn.input_message);
    assert_eq!(req.references[0].data, PNG);
    let imgs = step_images(&e, step).await;
    let name = format!("gemini-{}.png", &c.run.id.to_string()[..8]);
    assert_eq!((imgs.len(), imgs[0].0.clone()), (1, name));
    assert_eq!(
        step_output(&e, step).await,
        "Generated an image with Gemini API (imagen)."
    );
    let ended = events(&e, c.run.id, "lifecycle").await;
    assert!(
        ended
            .iter()
            .any(|p| p["state"] == "turn_ended" && p["exit_code"] == 0),
        "{ended:?}"
    );
    let results = events(&e, c.run.id, "tool_result").await;
    assert_eq!(results[0]["is_error"], false);
    let code: Option<i32> = sqlx::query_scalar("SELECT exit_code FROM run_turns WHERE id = $1")
        .bind(turn.id)
        .fetch_one(&e.pool)
        .await
        .unwrap();
    assert_eq!(code, Some(0));
    e.finish().await;
}

// A filtered request fails the step as a moderation refusal; a provider
// error fails it with the provider's message.
#[tokio::test]
async fn a_refused_gemini_step_fails_the_run() {
    let Some(e) = setup().await else { return };
    let store = Arc::new(MemStore::default());
    for (err, want, kind) in [
        (
            MediaError {
                kind: MediaErrorKind::Filtered,
                message: String::new(),
            },
            "The image was rejected by moderation: blocked by safety filter",
            Some("moderation"),
        ),
        (
            MediaError {
                kind: MediaErrorKind::Other,
                message: "bad key".into(),
            },
            "bad key",
            None,
        ),
    ] {
        let (r, c, turn, step) = gemini_step(&e, &store, FakeMedia::new(Err(err))).await;
        r.run_workflow_gemini_image_step(&e.ctx, &c, &turn).await;
        let (state, outcome): (String, Option<String>) =
            sqlx::query_as("SELECT state, outcome FROM runs WHERE id = $1")
                .bind(c.run.id)
                .fetch_one(&e.pool)
                .await
                .unwrap();
        assert_eq!((state.as_str(), outcome.as_deref()), ("failed", Some(want)));
        let results = events(&e, c.run.id, "tool_result").await;
        assert_eq!(results[0]["failure_kind"].as_str(), kind);
        assert!(step_images(&e, step).await.is_empty());
    }
    e.finish().await;
}
