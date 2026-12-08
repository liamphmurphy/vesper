//! Port of `server/internal/runs/workflow_images.go`: a step with Images set
//! generates pictures on an image engine, and they are stored against that
//! step's attempt. A step that makes none passes on what it received, so
//! Generate -> Verify -> Gate -> Chat delivers Generate's image even though
//! Verify only writes text.
//!
//! Picking an engine (Go `PickImageEngineWith`, `image_engine.go`, not ported
//! yet) joins as the stand-in [`ImageEnginePicker`] on
//! [`WorkflowSeams`](super::workflow::WorkflowSeams): without one an image
//! step fails with "Image steps aren't available to this process". The
//! engine names and `ImageEnginePreference` are mirrored privately.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use futures_util::future::BoxFuture;
use regex::Regex;
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::agentdef::can_make_images;

use super::chat_personas::chat_speaker_id;
use super::workflow::WorkflowEngine;
use super::workflow_graph::{
    NODE_AGENT, WorkflowGraph, WorkflowNode, workflow_order, workflow_parents,
};
use crate::chatmodels::Harness;
use crate::personas::store::get_persona;
use crate::store::models::ChatSession;
use crate::store::runner;
use crate::store::workflows::{self as qw, LatestWorkflowStepsRow, ListWorkflowRunImagesRow};

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

/// Bounds the image tool calls and the stored images of one attempt.
pub const MAX_WORKFLOW_IMAGES_PER_STEP: usize = 4;
/// Bounds what one step is shown from earlier steps.
const MAX_WORKFLOW_INPUT_IMAGES: usize = 8;
/// Bounds model discovery, which runs under the chat's lock.
const WORKFLOW_IMAGE_LOOKUP: Duration = Duration::from_secs(20);

/// Go's `EngineAuto` and `EngineGemini` (`image_engine.go`, not ported yet).
pub(super) const ENGINE_AUTO: &str = "auto";
pub(super) const ENGINE_GEMINI: &str = "gemini";

/// The step instructions' image section, with `%d` replaced by
/// [`MAX_WORKFLOW_IMAGES_PER_STEP`] (Go `workflowImageInstructions`).
pub(super) fn workflow_image_instructions() -> String {
    format!(
        "\n\nThis step generates images. Use your image generation tool, make at most {MAX_WORKFLOW_IMAGES_PER_STEP}, and copy each final file into .vesper-run/outbox/ with cp (png, jpeg, webp or gif). You can't change anything else. An image step that leaves no image in the outbox fails, whatever you submit."
    )
}

/// For Antigravity, whose generator saves into its own folder: the runner
/// moves the images, so the step must not copy (Go
/// `workflowImageInstructionsCollected`).
pub(super) fn workflow_image_instructions_collected() -> String {
    format!(
        "\n\nThis step generates images. Use your image generation tool and make at most {MAX_WORKFLOW_IMAGES_PER_STEP}; Vesper collects each image from where your tool saved it, so don't copy or move them. You can't change anything else. An image step that produces no image fails, whatever you submit."
    )
}

/// One stored image and the attempt that made it.
pub type WorkflowImage = ListWorkflowRunImagesRow;

/// Which images each node's newest attempt carries: its own, else everything
/// its parents carry. Only newest attempts count, so a retry never sees an
/// earlier attempt's images, and a stale node carries nothing.
pub fn workflow_images_by_node(
    g: &WorkflowGraph,
    rows: &[LatestWorkflowStepsRow],
    all: &[WorkflowImage],
) -> HashMap<String, Vec<WorkflowImage>> {
    let mut out: HashMap<String, Vec<WorkflowImage>> = HashMap::new();
    let (order, ok) = workflow_order(g);
    if !ok || all.is_empty() {
        return out;
    }
    let parents = workflow_parents(g);
    for n in &order {
        let Some(row) = rows.iter().find(|r| r.node_id == n.id) else {
            continue;
        };
        if row.state == "stale" || row.state == "failed" {
            continue;
        }
        let mut own: Vec<WorkflowImage> = all
            .iter()
            .filter(|i| i.step_id == row.id)
            .cloned()
            .collect();
        if own.is_empty() {
            own = parent_images(parents.get(&n.id).map_or(&[][..], Vec::as_slice), &out);
        }
        out.insert(n.id.clone(), own);
    }
    out
}

/// Joins what parents carry; two branches can carry the same image.
fn parent_images(
    parents: &[String],
    carried: &HashMap<String, Vec<WorkflowImage>>,
) -> Vec<WorkflowImage> {
    let mut out = Vec::new();
    let mut seen: HashSet<Uuid> = HashSet::new();
    for p in parents {
        for i in carried.get(p).into_iter().flatten() {
            if seen.insert(i.id) {
                out.push(i.clone());
            }
        }
    }
    out
}

/// What a node receives from the steps before it.
pub(super) fn workflow_input_images(
    g: &WorkflowGraph,
    node: &str,
    rows: &[LatestWorkflowStepsRow],
    all: &[WorkflowImage],
) -> Vec<WorkflowImage> {
    let parents = workflow_parents(g);
    let mut inp = parent_images(
        parents.get(node).map_or(&[][..], Vec::as_slice),
        &workflow_images_by_node(g, rows, all),
    );
    inp.truncate(MAX_WORKFLOW_INPUT_IMAGES);
    inp
}

/// The images to show the running step `agent_run`.
pub async fn workflow_step_input_images(
    conn: &mut PgConnection,
    agent_run: Uuid,
) -> Result<Vec<WorkflowImage>, AppError> {
    let run = qw::workflow_run_for_agent_run(&mut *conn, Some(agent_run))
        .await
        .map_err(db)?
        .ok_or_else(|| db(sqlx::Error::RowNotFound))?;
    let step = qw::workflow_step_for_agent_run(&mut *conn, Some(agent_run))
        .await
        .map_err(db)?
        .ok_or_else(|| db(sqlx::Error::RowNotFound))?;
    let g = super::workflow_graph::parse_workflow_graph(&run.graph)?;
    let rows = qw::latest_workflow_steps(&mut *conn, run.id)
        .await
        .map_err(db)?;
    let all = qw::list_workflow_run_images(&mut *conn, run.id)
        .await
        .map_err(db)?;
    Ok(workflow_input_images(&g, &step.node_id, &rows, &all))
}

/// Whether a finished step was asked for an image and has none. The runner
/// fails such a step first, with Codex's reason; this keeps a step that
/// ended any other way from passing on text alone.
pub(super) async fn workflow_step_wanted_image(
    conn: &mut PgConnection,
    g: &WorkflowGraph,
    r: &LatestWorkflowStepsRow,
) -> Result<bool, AppError> {
    if !g
        .nodes
        .iter()
        .any(|n| n.id == r.node_id && n.typ == NODE_AGENT && n.config.images)
    {
        return Ok(false);
    }
    let n = qw::count_workflow_step_images(&mut *conn, r.id)
        .await
        .map_err(db)?;
    Ok(n == 0)
}

/// Checks that the persona a step runs as may make images: the node's
/// persona, else the persona answering the chat. A non-empty result is the
/// reason the step can't run.
pub(super) async fn workflow_image_persona(
    conn: &mut PgConnection,
    chat: &ChatSession,
    n: &WorkflowNode,
) -> Result<String, AppError> {
    const PICK: &str = "Image steps need a persona that can generate images: pick one for this step, or run it from a chat with one.";
    let mut id = chat_speaker_id(chat);
    if !n.config.persona_id.is_empty() {
        match Uuid::parse_str(&n.config.persona_id) {
            Ok(parsed) => id = Some(parsed),
            Err(_) => return Ok("This step's persona no longer exists.".to_owned()),
        }
    }
    let Some(id) = id else {
        return Ok(PICK.to_owned());
    };
    match get_persona(&mut *conn, id, chat.workspace_id, chat.created_by)
        .await
        .map_err(db)?
    {
        None => {
            if n.config.persona_id.is_empty() {
                Ok(PICK.to_owned())
            } else {
                Ok("This step's persona no longer exists.".to_owned())
            }
        }
        Some(p) if !p.can_generate_images => Ok(format!(
            "{} can't generate images. Turn it on in Manage personas, or pick another persona for this step.",
            p.name
        )),
        Some(_) => Ok(String::new()),
    }
}

/// The Gemini API image provider's readiness (Go `GeminiImageInfo`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GeminiImageInfo {
    pub available: bool,
    pub model: String,
    pub reason: String,
}

/// An image engine and model chosen for a request, or the reason none was.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImagePick {
    pub engine: String,
    pub model: String,
    pub reason: String,
}

/// Chooses the engine and model that make an image (Go `PickImageEngineWith`,
/// `image_engine.go`): `preference` is an engine, `auto` or empty. A
/// stand-in until that file is ported.
pub trait ImageEnginePicker: Send + Sync {
    fn pick(&self, catalog: &[Harness], gemini: &GeminiImageInfo, preference: &str) -> ImagePick;
}

/// Reports whether the Gemini media provider is ready for image generation in
/// a workspace: (model, available, reason) (Go `Service.GeminiImageStatus`).
pub type GeminiImageStatusFn =
    Arc<dyn Fn(Uuid) -> BoxFuture<'static, (String, bool, String)> + Send + Sync>;

/// The engine a request should use: the persona's own choice when it has one,
/// else the workspace's (Go `ImageEnginePreference`, `image_engine.go`).
async fn image_engine_preference(
    conn: &mut PgConnection,
    ws: Uuid,
    persona_engine: &str,
) -> Result<String, AppError> {
    if !persona_engine.is_empty() && persona_engine != ENGINE_AUTO {
        return Ok(persona_engine.to_owned());
    }
    let Some(engine) = runner::workspace_image_engine(&mut *conn, ws)
        .await
        .map_err(db)?
    else {
        return Ok(ENGINE_AUTO.to_owned());
    };
    if persona_engine == ENGINE_AUTO {
        return Ok(ENGINE_AUTO.to_owned());
    }
    Ok(engine)
}

impl WorkflowEngine {
    /// Picks the harness and model for an image step: the step's own engine,
    /// else its persona's, else the workspace's. Returns
    /// `(engine, model, reason)`; a non-empty reason is why it can't run.
    pub(super) async fn workflow_image_engine(
        &self,
        conn: &mut PgConnection,
        chat: &ChatSession,
        n: &WorkflowNode,
    ) -> Result<(String, String, String), AppError> {
        let mut preference = n.config.image_engine.clone();
        if preference.is_empty() {
            let persona_engine = workflow_persona_image_engine(conn, chat, n).await?;
            preference = image_engine_preference(conn, chat.workspace_id, &persona_engine).await?;
        }
        // A chat already on the engine keeps its own model.
        if (preference == ENGINE_AUTO || preference == chat.harness)
            && can_make_images(&chat.harness)
            && !chat.model.is_empty()
        {
            return Ok((chat.harness.clone(), chat.model.clone(), String::new()));
        }
        let Some(picker) = &self.seams.image_engines else {
            return Ok((
                String::new(),
                String::new(),
                "Image steps aren't available to this process.".to_owned(),
            ));
        };
        // Go bounds the lookup with a context deadline, which fails the call.
        let catalog = tokio::time::timeout(
            WORKFLOW_IMAGE_LOOKUP,
            self.catalog.list(Some(&mut *conn), chat.workspace_id),
        )
        .await
        .map_err(|_| AppError::internal("context deadline exceeded"))??;
        let gemini = self.gemini_image_info(chat.workspace_id).await;
        let pick = picker.pick(&catalog, &gemini, &preference);
        if !pick.reason.is_empty() {
            return Ok((
                String::new(),
                String::new(),
                format!(
                    "Image steps need an image engine: {}. Configure one in Settings → Workspace → Media providers, then run this again.",
                    pick.reason
                ),
            ));
        }
        Ok((pick.engine, pick.model, String::new()))
    }

    async fn gemini_image_info(&self, ws: Uuid) -> GeminiImageInfo {
        match &self.seams.gemini_image_status {
            None => GeminiImageInfo {
                reason: "isn't configured".to_owned(),
                ..GeminiImageInfo::default()
            },
            Some(f) => {
                let (model, ok, reason) = f(ws).await;
                GeminiImageInfo {
                    available: ok,
                    model,
                    reason,
                }
            }
        }
    }
}

/// The engine the persona a step runs as has chosen.
async fn workflow_persona_image_engine(
    conn: &mut PgConnection,
    chat: &ChatSession,
    n: &WorkflowNode,
) -> Result<String, AppError> {
    let mut id = chat_speaker_id(chat);
    if !n.config.persona_id.is_empty() {
        match Uuid::parse_str(&n.config.persona_id) {
            Ok(parsed) => id = Some(parsed),
            Err(_) => return Ok(String::new()),
        }
    }
    let Some(id) = id else {
        return Ok(String::new());
    };
    Ok(
        get_persona(&mut *conn, id, chat.workspace_id, chat.created_by)
            .await
            .map_err(db)?
            .map(|p| p.image_engine)
            .unwrap_or_default(),
    )
}

static WORKFLOW_IMAGE_LINK_RE: LazyLock<Regex> = LazyLock::new(|| {
    // The pattern is a literal that compiles.
    #[allow(clippy::expect_used)]
    Regex::new(r"!\[[^\]]*\]\(([^)]*)\)").expect("workflow image link pattern")
});

/// Drops markdown images that point at local files. A step's images are
/// delivered by Vesper, so a link to one would only break.
pub(super) fn strip_workflow_image_links(body: &str) -> String {
    WORKFLOW_IMAGE_LINK_RE
        .replace_all(body, |c: &regex::Captures<'_>| {
            let target = c[1].trim().to_lowercase();
            if target.starts_with("http://") || target.starts_with("https://") {
                c[0].to_owned()
            } else {
                String::new()
            }
        })
        .trim()
        .to_owned()
}

/// Numbers the Library items of a step that made several.
pub(super) fn workflow_image_title(title: &str, i: usize, total: usize) -> String {
    if total < 2 {
        return title.to_owned();
    }
    format!("{title} ({})", i + 1)
}

#[cfg(test)]
#[path = "workflow_images_tests.rs"]
mod tests;
