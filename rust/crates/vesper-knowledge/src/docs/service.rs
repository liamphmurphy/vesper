//! Docs app: documents the person
//! writes with the assistant. A document is a text canvas; one started from
//! the app lives in its own chat in the person's Docs space, which keeps those
//! chats out of the chat list and the Spaces menu.
//!
//! `runs.Service.StartChat` is reached through the [`ChatStarter`] port
//! (`ports.rs`); without one, [`Service::create`] refuses.

use std::sync::Arc;

use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_db::models::{ChatCanvase, ChatSession, ChatSpace};

use super::ports::{ChatStarter, StartChatInput};
use crate::canvas::{self, Actor, NewCanvas};

/// Marks the Docs app's space in `chat_spaces.app`.
pub const APP_NAME: &str = "docs";

/// Reaches every chat the Docs app starts.
pub const SPACE_INSTRUCTIONS: &str = "This chat belongs to one document in the person's Docs app: the text canvas in this chat. They see it full page and talk to you from a drawer beside it. Work on that document: canvas_read it, then make changes with canvas_patch rather than pasting text into your reply or creating another canvas, unless they ask for a new document. Keep replies short, saying what you changed.";

/// Names a document started without a title.
pub const UNTITLED_TITLE: &str = "Untitled document";

/// How a document saved to the Library is stored.
pub const LIBRARY_CONTENT_TYPE: &str = "text/markdown; charset=utf-8";

const SPACE_COLUMNS: &str = "id, workspace_id, user_id, name, description, color, instructions, persona_id, connector_ids, space_memory, created_at, updated_at, app, local_only, capability_profile, coordinator_chat_id, coordinator_default_tier, coordinator_thread_budget_tokens, coordinator_max_parallel, vm_deps, pr_gates, resource_overrides, default_backend, host_node_id, host_locked, host_approval_mode";

pub struct Service {
    pub pool: PgPool,
    /// Port for `runs.Service.StartChat`; `None` turns document creation off.
    pub chats: Option<Arc<dyn ChatStarter>>,
}

impl Service {
    pub fn new(pool: PgPool, chats: Option<Arc<dyn ChatStarter>>) -> Self {
        Self { pool, chats }
    }

    /// The person's Docs space, made the first time it's needed.
    pub async fn ensure_space(&self, ws: Uuid, user: Uuid) -> Result<ChatSpace, AppError> {
        let found: Option<ChatSpace> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {SPACE_COLUMNS} FROM chat_spaces WHERE workspace_id = $1 AND user_id = $2 AND app = $3::text"
        )))
        .bind(ws)
        .bind(user)
        .bind(APP_NAME)
        .fetch_optional(&self.pool)
        .await
        .map_err(AppError::internal)?;
        if let Some(sp) = found {
            return Ok(sp);
        }
        // ON CONFLICT: two tabs opening the app at once get the same space.
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "INSERT INTO chat_spaces (workspace_id, user_id, name, description, color, instructions, connector_ids, space_memory, app)
VALUES ($1, $2, $3, $4, $5, $6, '{{}}', true, $7::text)
ON CONFLICT (workspace_id, user_id, app) WHERE app IS NOT NULL DO UPDATE SET updated_at = chat_spaces.updated_at
RETURNING {SPACE_COLUMNS}"
        )))
        .bind(ws)
        .bind(user)
        .bind("Docs")
        .bind("Documents you write with the assistant.")
        .bind("blue")
        .bind(SPACE_INSTRUCTIONS)
        .bind(APP_NAME)
        .fetch_one(&self.pool)
        .await
        .map_err(AppError::internal)
    }

    /// Starts a document: a chat in the Docs space holding a new text canvas
    /// whose first version is the title as a heading.
    pub async fn create(
        &self,
        ws: Uuid,
        user: Uuid,
        title: &str,
    ) -> Result<(ChatCanvase, ChatSession), AppError> {
        let Some(chats) = self.chats.as_ref() else {
            return Err(AppError::conflict(
                "documents can't be started: no chat service is configured",
            ));
        };
        let mut title = title.split_whitespace().collect::<Vec<_>>().join(" ");
        if title.is_empty() {
            title = UNTITLED_TITLE.to_owned();
        }
        let sp = self.ensure_space(ws, user).await?;
        let chat = chats
            .start_chat(
                ws,
                user,
                StartChatInput {
                    title: title.clone(),
                    space_id: Some(sp.id),
                },
            )
            .await?;
        let (cv, _) = canvas::Service::new(self.pool.clone())
            .create(
                chat.id,
                NewCanvas {
                    kind: canvas::KIND_TEXT.to_owned(),
                    title: title.clone(),
                    body: format!("# {title}\n"),
                    note: String::new(),
                },
                &Actor {
                    kind: "user".to_owned(),
                    id: user,
                },
            )
            .await?;
        Ok((cv, chat))
    }
}

/// Addresses a saved copy by its content, so saving unchanged text again
/// finds the copy already made.
pub fn library_key(ws: Uuid, user: Uuid, body: &[u8]) -> String {
    format!(
        "library-docs/{ws}/{user}/{}",
        hex::encode(Sha256::digest(body))
    )
}

/// Fits a document's title to the Library's limit.
pub fn library_title(title: &str) -> String {
    title.chars().take(299).collect()
}

/// Replaces each run of characters `bad` matches with one space.
fn space_runs(s: &str, bad: impl Fn(char) -> bool) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_run = false;
    for c in s.chars() {
        if bad(c) {
            if !in_run {
                out.push(' ');
            }
            in_run = true;
        } else {
            out.push(c);
            in_run = false;
        }
    }
    out
}

fn fields(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The Markdown file a saved document downloads as.
pub fn library_filename(title: &str) -> String {
    let safe = space_runs(title, |c| {
        !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ' ' | '-'))
    });
    let mut name = fields(&safe)
        .trim_matches(|c| matches!(c, ' ' | '.' | '-'))
        .to_owned();
    if name.is_empty() {
        name = "document".to_owned();
    }
    name.truncate(200);
    format!("{name}.md")
}

/// Where a promoted document goes: the path the person gave, else the
/// document's title made safe for a page name. A wiki path can't hold the
/// characters that break `[[links]]` to it (`artifacts.ValidNotePath`), nor
/// `/`, which would file a title like "Q3 / Q4 plan" under a folder.
pub fn wiki_path(requested: &str, title: &str) -> String {
    let p = requested.trim();
    if !p.is_empty() {
        return p.to_owned();
    }
    let mut name = fields(&space_runs(title, |c| {
        matches!(c, '[' | ']' | '#' | '|' | '^' | '/')
    }));
    if name.is_empty() {
        name = UNTITLED_TITLE.to_owned();
    }
    name.chars().take(300).collect()
}

/// The page a promoted document becomes: the text as it is, then a line
/// naming the document it came from, so a reader can tell it began as a draft.
pub fn wiki_body(body: &str, title: &str, date: &str) -> String {
    format!(
        "{}\n\n---\n\n_Promoted from the Doc “{}” on {date}._\n",
        body.trim_end_matches('\n'),
        title.trim()
    )
}
