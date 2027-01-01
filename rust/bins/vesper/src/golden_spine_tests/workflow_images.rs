//! Workflow image steps on the Node Link spine: a harness-drawn step stores
//! the picture its node staged, and a Gemini-engine step is drawn by the
//! control plane without a node.
use super::*;
use vesper_runner::personas::service::{NewInput, Owner, Service};
use vesper_runner::runs::workflow::WorkflowEdit;
use vesper_runner::runs::workflow::WorkflowStart;
use vesper_runner::runs::workflow_graph::{
    NODE_AGENT, NODE_CHAT, NODE_TRIGGER, WorkflowConfig, WorkflowEdge, WorkflowGraph, WorkflowNode,
};

fn node(id: &str, typ: &str, config: WorkflowConfig) -> WorkflowNode {
    WorkflowNode {
        id: id.into(),
        typ: typ.into(),
        title: id.into(),
        config,
        ..WorkflowNode::default()
    }
}

fn edge(from: &str, to: &str) -> WorkflowEdge {
    WorkflowEdge {
        from: from.into(),
        to: to.into(),
        ..WorkflowEdge::default()
    }
}

/// Starts a workflow whose `gen` step draws an image on `engine` ("" for the
/// chat's own harness engine) from a chat on `chat_harness`, and returns its
/// run id.
async fn start_image_workflow_on(spine: &Spine, chat_harness: &str, engine: &str) -> Uuid {
    let personas = Service {
        pool: spine.pool.clone(),
    };
    let artist = personas
        .create(
            Owner {
                workspace_id: spine.workspace_id,
                user_id: spine.user_id,
            },
            &NewInput {
                name: "Artist".into(),
                images: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let chat = spine
        .runs
        .start_chat(
            spine.workspace_id,
            spine.user_id,
            ChatInput {
                title: "Workflow images".into(),
                harness: chat_harness.into(),
                persona_id: Some(artist.id),
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .id;
    let graph = WorkflowGraph {
        nodes: vec![
            node("start", NODE_TRIGGER, WorkflowConfig::default()),
            node(
                "gen",
                NODE_AGENT,
                WorkflowConfig {
                    prompt: "Draw {{input}}".into(),
                    images: true,
                    image_engine: engine.into(),
                    ..WorkflowConfig::default()
                },
            ),
            node("post", NODE_CHAT, WorkflowConfig::default()),
        ],
        edges: vec![edge("start", "gen"), edge("gen", "post")],
    };
    let (ws, user) = (spine.workspace_id, spine.user_id);
    let wf = spine
        .runs
        .create_workflow(ws, user, "art", "")
        .await
        .unwrap();
    spine
        .runs
        .save_workflow(
            ws,
            user,
            wf.id,
            WorkflowEdit {
                graph: Some(graph),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    spine.runs.publish_workflow(ws, user, wf.id).await.unwrap();
    spine
        .runs
        .start_workflow(
            ws,
            user,
            chat,
            WorkflowStart {
                workflow_id: wf.id,
                input: "a map".into(),
                message_id: None,
            },
        )
        .await
        .unwrap()
        .id
}

/// Starts a workflow whose `gen` step draws an image on `engine` ("" for the
/// chat's own harness engine) and returns its run id.
async fn start_image_workflow(spine: &Spine, engine: &str) -> Uuid {
    start_image_workflow_on(spine, "codex", engine).await
}

/// The workflow run's state and error once it leaves `running`.
async fn finished(spine: &Spine, run: Uuid) -> (String, String) {
    for _ in 0..600 {
        let row: (String, String) =
            sqlx::query_as("SELECT state, error FROM workflow_runs WHERE id = $1")
                .bind(run)
                .fetch_one(&spine.pool)
                .await
                .unwrap();
        if row.0 != "running" {
            return row;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("workflow run {run} never finished");
}

async fn gen_images(spine: &Spine, run: Uuid) -> Vec<(String, String, String)> {
    sqlx::query_as(
        "SELECT i.filename, i.content_type, i.blob_key FROM workflow_step_images i \
         JOIN workflow_steps s ON s.id = i.step_id WHERE s.run_id = $1 AND s.node_id = 'gen'",
    )
    .bind(run)
    .fetch_all(&spine.pool)
    .await
    .unwrap()
}

fn image_mode(spine: &Spine, step: &str) {
    std::fs::write(
        spine._dir.path().join("harness-env"),
        format!("export FAKE_HARNESS_MODE=workflow-image\nexport FAKE_IMAGE_STEP={step}\n"),
    )
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn golden_spine_stores_a_harness_drawn_workflow_image() {
    let Some(spine) = Spine::start().await else {
        return;
    };
    image_mode(&spine, "ok");
    let run = start_image_workflow(&spine, "").await;
    let (state, error) = finished(&spine, run).await;
    assert_eq!((state.as_str(), error.as_str()), ("done", ""), "{error}");
    let images = gen_images(&spine, run).await;
    assert_eq!(images.len(), 1, "{images:?}");
    assert_eq!(images[0].1, "image/png");
    let stored = spine.blobs.get("artifacts", &images[0].2).await;
    assert!(stored.is_ok(), "the image's blob is stored");
    // Nothing staged for the turn is left behind in the transcript bucket.
    let leftover: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM run_events WHERE payload->>'state' = 'chat_images_skipped'",
    )
    .fetch_one(&spine.pool)
    .await
    .unwrap();
    assert_eq!(leftover, 0);
    spine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn golden_spine_fails_a_workflow_image_step_that_left_no_image() {
    let Some(spine) = Spine::start().await else {
        return;
    };
    image_mode(&spine, "empty");
    let run = start_image_workflow(&spine, "").await;
    let (state, error) = finished(&spine, run).await;
    assert_eq!(state, "failed");
    assert_eq!(error, "gen: The step finished without producing an image.");
    assert!(gen_images(&spine, run).await.is_empty());
    spine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn golden_spine_fails_a_refused_workflow_image_step_as_moderation() {
    let Some(spine) = Spine::start().await else {
        return;
    };
    image_mode(&spine, "moderation");
    let run = start_image_workflow(&spine, "").await;
    let (state, error) = finished(&spine, run).await;
    assert_eq!(state, "failed");
    assert!(
        error.starts_with("gen: The image was rejected by moderation: "),
        "{error}"
    );
    spine.stop().await;
}

// The Gemini engine never reaches a node: with no Gemini key the control
// plane fails the step itself. The fake harness would draw a picture if a
// node ran it, so a failed run proves it didn't.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn golden_spine_draws_gemini_workflow_images_on_the_control_plane() {
    let Some(spine) = Spine::start().await else {
        return;
    };
    image_mode(&spine, "ok");
    let run = start_image_workflow(&spine, "gemini").await;
    let (state, error) = finished(&spine, run).await;
    assert_eq!(state, "failed", "{error}");
    assert!(error.starts_with("gen: "), "{error}");
    assert!(error.contains("Gemini"), "{error}");
    assert!(gen_images(&spine, run).await.is_empty());
    let turn_code: Option<i32> = sqlx::query_scalar(
        "SELECT t.exit_code FROM run_turns t JOIN runs r ON r.id = t.run_id \
         WHERE r.purpose = 'workflow' AND r.workspace_id = $1",
    )
    .bind(spine.workspace_id)
    .fetch_one(&spine.pool)
    .await
    .unwrap();
    assert_eq!(turn_code, Some(1));
    spine.stop().await;
}

struct StubGemini(
    Result<
        vesper_runner::engine::chat_images::MediaImage,
        vesper_runner::engine::chat_images::MediaError,
    >,
);

impl vesper_runner::engine::chat_images::ImageGenerator for StubGemini {
    fn generate_image<'a>(
        &'a self,
        _req: vesper_runner::engine::chat_images::MediaImageRequest,
    ) -> futures_util::future::BoxFuture<
        'a,
        Result<
            vesper_runner::engine::chat_images::MediaImage,
            vesper_runner::engine::chat_images::MediaError,
        >,
    > {
        let r = self.0.clone();
        Box::pin(async move { r })
    }
}

impl vesper_runner::engine::chat_images::ImageMedia for StubGemini {
    fn resolve_image<'a>(
        &'a self,
        _workspace_id: Uuid,
        _engine: &'a str,
    ) -> futures_util::future::BoxFuture<
        'a,
        Result<
            Arc<dyn vesper_runner::engine::chat_images::ImageGenerator>,
            vesper_runner::engine::chat_images::MediaError,
        >,
    > {
        let g: Arc<dyn vesper_runner::engine::chat_images::ImageGenerator> =
            Arc::new(StubGemini(self.0.clone()));
        Box::pin(async move { Ok(g) })
    }
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDRfake";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn golden_spine_stores_a_gemini_workflow_image_made_on_the_control_plane() {
    use vesper_runner::engine::chat_images::MediaImage;
    let stub = Arc::new(StubGemini(Ok(MediaImage {
        data: PNG.to_vec(),
        filename_ext: String::new(),
        model: "imagen".into(),
    })));
    let Some(spine) = Spine::start_with(None, Some(stub)).await else {
        return;
    };
    // A node that ran this step would fail it: the fake draws nothing here.
    image_mode(&spine, "empty");
    let run = start_image_workflow(&spine, "gemini").await;
    let (state, error) = finished(&spine, run).await;
    assert_eq!((state.as_str(), error.as_str()), ("done", ""), "{error}");
    let images = gen_images(&spine, run).await;
    assert_eq!(images.len(), 1, "{images:?}");
    assert!(images[0].0.starts_with("gemini-"), "{images:?}");
    let output: String = sqlx::query_scalar(
        "SELECT output FROM workflow_steps WHERE run_id = $1 AND node_id = 'gen'",
    )
    .bind(run)
    .fetch_one(&spine.pool)
    .await
    .unwrap();
    assert_eq!(output, "Generated an image with Gemini API (imagen).");
    spine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn golden_spine_fails_a_filtered_gemini_workflow_image_as_moderation() {
    use vesper_runner::engine::chat_images::{MediaError, MediaErrorKind};
    let stub = Arc::new(StubGemini(Err(MediaError {
        kind: MediaErrorKind::Filtered,
        message: String::new(),
    })));
    let Some(spine) = Spine::start_with(None, Some(stub)).await else {
        return;
    };
    let run = start_image_workflow(&spine, "gemini").await;
    let (state, error) = finished(&spine, run).await;
    assert_eq!(state, "failed");
    assert_eq!(
        error,
        "gen: The image was rejected by moderation: blocked by safety filter"
    );
    assert!(gen_images(&spine, run).await.is_empty());
    spine.stop().await;
}

/// Antigravity saves generated images inside its own home directory rather than
/// `.vesper-run/outbox/`; the Node Link executor must collect and stage them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn golden_spine_collects_antigravity_workflow_images() {
    let Some(spine) = Spine::start().await else {
        return;
    };
    image_mode(&spine, "ok");
    let run = start_image_workflow_on(&spine, "antigravity", "").await;
    let (state, error) = finished(&spine, run).await;
    assert_eq!((state.as_str(), error.as_str()), ("done", ""), "{error}");
    let images = gen_images(&spine, run).await;
    assert_eq!(images.len(), 1, "{images:?}");
    assert!(images[0].0.starts_with("agy-"), "{images:?}");
    assert_eq!(images[0].1, "image/png");
    let stored = spine.blobs.get("artifacts", &images[0].2).await;
    assert!(stored.is_ok(), "the collected image's blob is stored");
    spine.stop().await;
}

/// A workflow step with `image_engine: "auto"` inherits the workspace's chosen
/// image engine instead of sticking to the chat's harness.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn golden_spine_auto_workflow_step_uses_workspace_image_engine() {
    use vesper_runner::engine::chat_images::MediaImage;
    let stub = Arc::new(StubGemini(Ok(MediaImage {
        data: PNG.to_vec(),
        filename_ext: String::new(),
        model: "imagen".into(),
    })));
    let Some(spine) = Spine::start_with(None, Some(stub)).await else {
        return;
    };
    spine
        .runs
        .set_workspace_image_engine(spine.workspace_id, "gemini")
        .await
        .unwrap();
    // If the node ran Antigravity instead of Gemini API, empty mode would fail.
    image_mode(&spine, "empty");
    let run = start_image_workflow_on(&spine, "antigravity", "auto").await;
    let (state, error) = finished(&spine, run).await;
    assert_eq!((state.as_str(), error.as_str()), ("done", ""), "{error}");
    let images = gen_images(&spine, run).await;
    assert_eq!(images.len(), 1, "{images:?}");
    assert!(images[0].0.starts_with("gemini-"), "{images:?}");
    spine.stop().await;
}
