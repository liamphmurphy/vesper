//! Narrow port traits for cross-crate services (`wiki`, `semantic`, `calendar`)
//! so `vesper-comms::recordings` stays free of dependencies on `vesper-knowledge`
//! or `vesper-runner`. ApplicationServices installs the Knowledge adapters.

use futures_util::future::BoxFuture;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_db::models::Reminder;

/// Semantic source kinds.
pub const KIND_PAGE: &str = "page";
pub const KIND_RECORDING: &str = "recording";
pub const KIND_MAIL: &str = "mail";
pub const KIND_CALENDAR: &str = "calendar";

/// Write mode for [`WikiSave`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WikiSaveMode {
    Create,
    Replace { page: Uuid, base: Uuid },
}

/// Input to [`WikiExporter::save_as_user`].
#[derive(Debug, Clone)]
pub struct WikiSave {
    pub path: String,
    pub title: Option<String>,
    pub body: String,
    pub mode: WikiSaveMode,
    pub note: String,
}

/// Output of [`WikiExporter::save_as_user`].
#[derive(Debug, Clone)]
pub struct WikiSaveResult {
    pub note_id: Uuid,
    pub version_id: Option<Uuid>,
    pub path: Option<String>,
    pub created: bool,
}

/// Port for the wiki service's save-as-user operation.
pub trait WikiExporter: Send + Sync {
    fn save_as_user<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        save: WikiSave,
    ) -> BoxFuture<'a, Result<WikiSaveResult, AppError>>;
}

/// Input to [`SemanticSearcher::search_workspace`].
#[derive(Debug, Clone)]
pub struct SemanticSearchQuery {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub space_id: Option<Uuid>,
    pub query: String,
    pub include_agent: bool,
    pub respect_settings: bool,
    pub limit: usize,
}

/// One search match returned by [`SemanticSearcher::search_workspace`].
#[derive(Debug, Clone)]
pub struct SemanticMatch {
    pub kind: String,
    pub id: Uuid,
    pub title: String,
    pub path: String,
    pub snippet: String,
    pub score: f64,
}

/// Port for the semantic service's workspace search.
pub trait SemanticSearcher: Send + Sync {
    fn search_workspace<'a>(
        &'a self,
        query: SemanticSearchQuery,
    ) -> BoxFuture<'a, Result<Vec<SemanticMatch>, AppError>>;
}

/// Filter for [`ReminderSyncer::list_reminders`].
#[derive(Debug, Clone, Default)]
pub struct ReminderFilter {
    pub completed: Option<bool>,
    pub list_name: String,
    pub limit: usize,
}

/// Input to [`ReminderSyncer::create_reminder`].
#[derive(Debug, Clone)]
pub struct CreateReminderInput {
    pub list_name: String,
    pub title: String,
    pub notes: String,
    pub priority: i32,
}

/// Port for the calendar service's reminder listing and creation
/// (implemented by `calendar::Service`).
pub trait ReminderSyncer: Send + Sync {
    fn create_once<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        input: CreateReminderInput,
    ) -> BoxFuture<'a, Result<Option<Reminder>, AppError>> {
        Box::pin(async move { self.create_reminder(ws, user, input).await.map(Some) })
    }
    fn list_reminders<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        filter: ReminderFilter,
    ) -> BoxFuture<'a, Result<Vec<Reminder>, AppError>>;

    fn create_reminder<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        input: CreateReminderInput,
    ) -> BoxFuture<'a, Result<Reminder, AppError>>;
}
