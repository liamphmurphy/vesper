//! Bridge the recording ports to the same person-scoped services as the Knowledge UI.
use futures_util::future::BoxFuture;
use std::sync::Arc;
use uuid::Uuid;
use vesper_comms::recordings::{
    SemanticMatch, SemanticSearchQuery, SemanticSearcher, WikiExporter, WikiSave, WikiSaveMode,
    WikiSaveResult,
};
use vesper_core::error::AppError;
use vesper_knowledge::{semantic, wiki};

pub(super) struct Notes(pub Arc<wiki::Service>);
impl WikiExporter for Notes {
    fn save_as_user<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        save: WikiSave,
    ) -> BoxFuture<'a, Result<WikiSaveResult, AppError>> {
        Box::pin(async move {
            let (mode, page_id, base_id) = match save.mode {
                WikiSaveMode::Create => (wiki::MODE_CREATE, None, None),
                WikiSaveMode::Replace { page, base } => {
                    (wiki::MODE_REPLACE, Some(page), Some(base))
                }
            };
            let saved = self
                .0
                .save_as_user_at_path(
                    ws,
                    user,
                    wiki::Save {
                        path: save.path,
                        page_id,
                        base_id,
                        title: save.title,
                        body: save.body,
                        note: save.note,
                        mode: mode.into(),
                        ..Default::default()
                    },
                )
                .await?;
            Ok(WikiSaveResult {
                note_id: saved.note.id,
                version_id: saved
                    .version
                    .map(|v| v.id)
                    .or(saved.note.current_version_id),
                path: saved.note.path,
                created: saved.created,
            })
        })
    }
}
pub(super) struct Recall(pub Arc<semantic::Service>);
impl SemanticSearcher for Recall {
    fn search_workspace<'a>(
        &'a self,
        q: SemanticSearchQuery,
    ) -> BoxFuture<'a, Result<Vec<SemanticMatch>, AppError>> {
        Box::pin(async move {
            let rows = self
                .0
                .search_workspace(semantic::WorkspaceSearchQuery {
                    workspace_id: q.workspace_id,
                    user_id: q.user_id,
                    space_id: q.space_id,
                    persona_id: None,
                    query: q.query,
                    kinds: Vec::new(),
                    include_agent: q.include_agent,
                    is_local_model: false,
                    respect_settings: q.respect_settings,
                    limit: q.limit,
                })
                .await?;
            Ok(rows
                .into_iter()
                .map(|v| SemanticMatch {
                    kind: v.kind,
                    id: v.id,
                    title: v.title,
                    path: v.path,
                    snippet: v.snippet,
                    score: v.score,
                })
                .collect())
        })
    }
}
