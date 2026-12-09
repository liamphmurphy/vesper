//! Narrow stand-in traits for cross-crate services (`wiki`, `semantic`, `calendar`)
//! so `vesper-comms::recordings` stays free of dependencies on `vesper-knowledge`
//! or `vesper-runner`.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_db::models::Reminder;

use super::service::Recording;

/// Semantic source kinds (mirrors `server/internal/semantic/service.go`).
pub const KIND_PAGE: &str = "page";
pub const KIND_RECORDING: &str = "recording";
pub const KIND_MAIL: &str = "mail";
pub const KIND_CALENDAR: &str = "calendar";

/// Write mode for [`WikiSave`] (mirrors `server/internal/wiki/wiki.go` `ModeReplace`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WikiSaveMode {
    Replace,
}

/// Input to [`WikiExporter::save_as_user`] (mirrors `server/internal/wiki/wiki.go` `wiki.Save`).
#[derive(Debug, Clone)]
pub struct WikiSave {
    pub path: String,
    pub title: Option<String>,
    pub body: String,
    pub mode: WikiSaveMode,
    pub note: String,
}

/// Output of [`WikiExporter::save_as_user`] (mirrors `server/internal/wiki/wiki.go` `wiki.Result`).
#[derive(Debug, Clone)]
pub struct WikiSaveResult {
    pub note_id: Uuid,
    pub path: Option<String>,
    pub created: bool,
}

/// Stand-in for `server/internal/wiki.Service.SaveAsUser`.
pub trait WikiExporter: Send + Sync {
    fn save_as_user<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        save: WikiSave,
    ) -> BoxFuture<'a, Result<WikiSaveResult, AppError>>;
}

/// Input to [`SemanticSearcher::search_workspace`]
/// (mirrors `server/internal/semantic/service.go` `WorkspaceSearchQuery`).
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

/// One search match returned by [`SemanticSearcher::search_workspace`]
/// (mirrors `server/internal/semantic/service.go` `semantic.Match`).
#[derive(Debug, Clone)]
pub struct SemanticMatch {
    pub kind: String,
    pub id: Uuid,
    pub title: String,
    pub path: String,
    pub snippet: String,
    pub score: f64,
}

/// Stand-in for `server/internal/semantic.Service.SearchWorkspace`.
pub trait SemanticSearcher: Send + Sync {
    fn search_workspace<'a>(
        &'a self,
        query: SemanticSearchQuery,
    ) -> BoxFuture<'a, Result<Vec<SemanticMatch>, AppError>>;
}

/// Filter for [`ReminderSyncer::list_reminders`]
/// (mirrors `server/internal/calendar/reminders.go` `ReminderFilter`).
#[derive(Debug, Clone, Default)]
pub struct ReminderFilter {
    pub completed: Option<bool>,
    pub list_name: String,
    pub limit: usize,
}

/// Input to [`ReminderSyncer::create_reminder`]
/// (mirrors `server/internal/calendar/reminders.go` `CreateReminderInput`).
#[derive(Debug, Clone)]
pub struct CreateReminderInput {
    pub list_name: String,
    pub title: String,
    pub notes: String,
    pub priority: i32,
}

/// Stand-in for `server/internal/calendar.Service.{ListReminders,CreateReminder}`.
pub trait ReminderSyncer: Send + Sync {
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

/// Callback invoked asynchronously when a recording transitions to `ready`
/// (mirrors `server/internal/recordings/service.go` `OnRecordingReady`).
pub type OnRecordingReadyFn = Arc<dyn Fn(Recording) -> BoxFuture<'static, ()> + Send + Sync>;
