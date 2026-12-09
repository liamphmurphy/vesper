//! Port of `server/internal/wiki/memory.go`: the wiki pages a run starts with.

use chrono::Utc;
use serde::Serialize;
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::pageview;

use super::queries::get_artifact;
use crate::artifacts::record_read;
use crate::links::Target;

/// One wiki page a run starts with (docs/dev/plan.md §12.3).
#[derive(Debug, Clone, Default, Serialize)]
pub struct ContextPage {
    pub target: Target,
    /// What to pass to `read_page`.
    #[serde(rename = "ref")]
    pub reference: String,
    /// Why it's here.
    pub reason: String,
    pub markdown: String,
    #[serde(skip_serializing_if = "is_false")]
    pub truncated: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub preview: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// Logs each delivered page as one read by the agent (§6.5: files count as
/// one read per file when the run starts).
pub async fn record_context_reads(
    conn: &mut PgConnection,
    ws: Uuid,
    agent_id: Uuid,
    run_id: Option<Uuid>,
    pages: &[ContextPage],
) -> Result<(), AppError> {
    let now = Utc::now();
    let viewer = pageview::from().user_id;
    for p in pages {
        let Some(id) = p.target.id else {
            continue;
        };
        let Some(a) = get_artifact(conn, ws, id, viewer).await? else {
            continue;
        };
        record_read(conn, &a, agent_id, run_id, "", Some(now)).await?;
    }
    Ok(())
}
