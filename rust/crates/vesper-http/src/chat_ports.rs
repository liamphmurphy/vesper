//! The stand-ins the Knowledge services and the runs service share (Go wires
//! `runs.Service` straight into them): starting and deleting chats, resolving
//! a message's canvas context refs, and the design worker's connection.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::Value;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_knowledge::canvas::{
    Selection, context_doc as canvas_context_doc, selection_doc as canvas_selection_doc,
};
use vesper_knowledge::designs::worker::Worker as DesignWorker;
use vesper_knowledge::designs::{ChatDeleter, Service as DesignsService};
use vesper_knowledge::docs::{ChatStarter, Service as DocsService, StartChatInput};
use vesper_knowledge::slides::Service as SlidesService;
use vesper_runner::runs::Service as RunsService;
use vesper_runner::runs::chat::ChatInput;
use vesper_runner::runs::chatrefs::{CanvasRefs, ChatRefs};

use crate::AppState;

const ARTIFACT_BUCKET: &str = "artifacts";

/// Go `DESIGN_WORKER_URL`'s default (`config.Load`).
const DEFAULT_DESIGN_WORKER_URL: &str = "http://127.0.0.1:3000/internal/designs";

/// `runs.Service.StartChat` / `DeleteChat` for the Docs, Designs and Slides
/// services, which can't depend on the runner.
pub struct RunsChats {
    runs: Arc<RunsService>,
    pool: sqlx::PgPool,
}

impl RunsChats {
    pub fn new(runs: Arc<RunsService>, pool: sqlx::PgPool) -> Self {
        Self { runs, pool }
    }
}

impl ChatStarter for RunsChats {
    fn start_chat<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        input: StartChatInput,
    ) -> BoxFuture<'a, Result<vesper_db::models::ChatSession, AppError>> {
        Box::pin(async move {
            let chat = ChatInput {
                title: input.title,
                space_id: input.space_id,
                ..ChatInput::default()
            };
            let started = self.runs.start_chat(ws, user, chat).await?;
            // The runner and the knowledge services each have their own
            // (identical) row type; read the row back as the latter.
            sqlx::query_as::<_, vesper_db::models::ChatSession>(
                "SELECT * FROM chat_sessions WHERE id = $1",
            )
            .bind(started.id)
            .fetch_one(&self.pool)
            .await
            .map_err(AppError::internal)
        })
    }
}

impl ChatDeleter for RunsChats {
    fn delete_chat<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move { self.runs.delete_chat(ws, user, id).await })
    }
}

/// Go `canvas.SelectionDoc` / `canvas.ContextDoc` for resolving a message's
/// canvas context refs (the runner's `CanvasRefs` stand-in).
pub struct KnowledgeCanvasRefs;

impl CanvasRefs for KnowledgeCanvasRefs {
    fn check_selection(&self, selection: &Value) -> Result<(), AppError> {
        selection_of(selection)?.check()
    }

    fn selection_doc<'a>(
        &'a self,
        conn: &'a mut sqlx::PgConnection,
        chat: Uuid,
        canvas: Uuid,
        selection: &'a Value,
    ) -> BoxFuture<'a, Result<Option<(String, String)>, AppError>> {
        Box::pin(async move {
            let sel = selection_of(selection)?;
            found(canvas_selection_doc(conn, chat, canvas, &sel).await)
        })
    }

    fn context_doc<'a>(
        &'a self,
        conn: &'a mut sqlx::PgConnection,
        chat: Uuid,
        canvas: Uuid,
    ) -> BoxFuture<'a, Result<Option<(String, String)>, AppError>> {
        Box::pin(async move { found(canvas_context_doc(conn, chat, canvas).await) })
    }
}

fn selection_of(v: &Value) -> Result<Selection, AppError> {
    serde_json::from_value(v.clone())
        .map_err(|e| AppError::invalid("context_refs", format!("selection: {e}")))
}

/// Go's `pgx.ErrNoRows` is `None`.
fn found(r: Result<(String, String), AppError>) -> Result<Option<(String, String)>, AppError> {
    match r {
        Ok(doc) => Ok(Some(doc)),
        Err(AppError::NotFound) => Ok(None),
        Err(e) => Err(e),
    }
}

/// The chat-ref resolver every runs service (the API's and the runner's)
/// is built with, so a `{"kind":"canvas"}` ref resolves.
pub fn canvas_chat_refs() -> ChatRefs {
    ChatRefs {
        canvas: Some(Arc::new(KnowledgeCanvasRefs)),
    }
}

fn chats(state: &AppState) -> Arc<RunsChats> {
    Arc::new(RunsChats::new(Arc::clone(&state.runs), state.pool.clone()))
}

/// A Docs service that can start a document's chat.
pub fn docs_service(state: &AppState) -> DocsService {
    DocsService::new(state.pool.clone(), Some(chats(state)))
}

/// A Designs service that can start and delete a design's chat.
pub fn designs_service(state: &AppState) -> DesignsService {
    let chats = chats(state);
    let mut svc = DesignsService::new(state.pool.clone(), Some(chats.clone()));
    svc.chat_deleter = Some(chats);
    svc
}

/// A Slides service that can start a deck's chat.
pub fn slides_service(state: &AppState) -> SlidesService {
    SlidesService::new(state.pool.clone(), Some(chats(state)))
}

/// The design worker's `(url, token)`: what the app supervisor handed the
/// state, else Go's `config.Load` environment (`vesper serve`).
pub fn design_worker_endpoint(
    configured: Option<&(Arc<str>, Arc<str>)>,
    env_url: Option<String>,
    env_token: Option<String>,
) -> (String, String) {
    if let Some((url, token)) = configured {
        return (url.to_string(), token.to_string());
    }
    (
        env_url
            .filter(|u| !u.is_empty())
            .unwrap_or_else(|| DEFAULT_DESIGN_WORKER_URL.to_owned()),
        env_token.unwrap_or_default(),
    )
}

/// A Designs service wired to the in-process Rust design engine (or an
/// explicit remote worker override when configured) and the blob store.
pub fn designs_renderer(state: &AppState) -> DesignsService {
    let mut svc = designs_service(state);
    let worker = if let Some((url, token)) = state.design_worker.as_ref() {
        DesignWorker::new(url.as_ref(), token.as_ref())
    } else if let (Ok(url), Ok(token)) = (
        std::env::var("DESIGN_WORKER_URL"),
        std::env::var("DESIGN_WORKER_TOKEN"),
    ) && !url.trim().is_empty()
        && !token.trim().is_empty()
    {
        DesignWorker::new(url, token)
    } else {
        let font_dir = state.pdf_fonts_dir.as_deref().map(|d| d.join("designs"));
        DesignWorker::local(font_dir)
    };
    svc.worker = Some(Arc::new(worker));
    svc.blobs = Some(Arc::clone(&state.blobs));
    svc.bucket = ARTIFACT_BUCKET.to_owned();
    svc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configured_worker_wins_over_env() {
        let cfg: (Arc<str>, Arc<str>) = (Arc::from("http://127.0.0.1:9/x"), Arc::from("tok"));
        let got = design_worker_endpoint(
            Some(&cfg),
            Some("http://env".to_owned()),
            Some("envtok".to_owned()),
        );
        assert_eq!(got, ("http://127.0.0.1:9/x".to_owned(), "tok".to_owned()));
    }

    #[test]
    fn env_is_the_serve_fallback_with_go_default_url() {
        assert_eq!(
            design_worker_endpoint(None, None, None),
            (DEFAULT_DESIGN_WORKER_URL.to_owned(), String::new())
        );
        assert_eq!(
            design_worker_endpoint(None, Some("http://w".into()), Some("t".into())),
            ("http://w".to_owned(), "t".to_owned())
        );
    }
}
