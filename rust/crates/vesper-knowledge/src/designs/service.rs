//! Port of `server/internal/designs/designs.go`.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::blob;
use vesper_core::error::AppError;
use vesper_db::models::{
    ChatCanvasVersion, ChatCanvase, ChatSession, ChatSpace, DesignAsset, DesignProposal,
};

use super::ports::ChatDeleter;
use super::queries::{self, NewProposal};
use super::worker::Worker;
use crate::canvas::{self, Actor, NewCanvas};
use crate::design;
use crate::docs::ports::{ChatStarter, StartChatInput};
use crate::slides::{self, MyCanvas, NewAsset};

/// Marks the Designs app's space in `chat_spaces.app`.
pub const APP_NAME: &str = "designs";

/// Reaches every chat the Designs app starts (ADR §3.9).
pub const SPACE_INSTRUCTIONS: &str = r#"This chat belongs to one design in the person's Designs app: the design canvas in this chat (find its canvas_id with design_list). They see it in an editor and talk to you from a panel beside it.

How to work on it:
- Outline first: call design_outline to see the pages and nodes, then design_read the nodes you will change before you touch them. Never guess ids.
- Change it with design_patch, against the version you read. While you answer, your patches build a draft only you see (design_read, design_outline and design_render show it), so finish the work before you reply. When your reply ends the person gets the result as one suggestion of the net changes, which they accept or reject, unless they let you edit directly. Say in a sentence what you changed. Don't patch the same thing again while a suggestion is pending.
- Use the design's tokens ("$name"), not hex, for colours; design_read shows each token's value. Use auto layout (auto_layout, hug and fill sizing) for UI, not hand-placed coordinates.
- Give every op a specific why, for example "Make the button stand out" rather than "Update button". The person reads it in the review.
- Never paste the design's JSON into the chat. Refer to nodes by name.
- For a diagram (a flow, states, an architecture), write it as a Mermaid flowchart and design_import it rather than placing shapes and connectors op by op; add notes with add_sticky.
- design_render a frame to check your work before you reply.
- When the person says "this" or "these", they mean the nodes selected in their editor, which arrive with their message. If a message tells you what they rejected and why, take it on board and don't suggest it again.
- Comments on nodes are in design_comments; answer them with design_reply (addressed once done), or flag something yourself with design_comment.
Keep replies short."#;

/// Names a design started without a title.
pub const UNTITLED_TITLE: &str = "Untitled design";

/// Caps a design image's longest side (ADR §3.6).
pub const MAX_ASSET_EDGE: u32 = 4096;

pub(super) const MAX_SUMMARY: usize = 500;
const MAX_REASON: usize = 500;

const SPACE_COLUMNS: &str = "id, workspace_id, user_id, name, description, color, instructions, persona_id, connector_ids, space_memory, created_at, updated_at, app, local_only, capability_profile, coordinator_chat_id, coordinator_default_tier, coordinator_thread_budget_tokens, coordinator_max_parallel, vm_deps, pr_gates";
const VERSION_COLUMNS: &str = "id, canvas_id, seq, body, note, author_type, author_id, created_at";

pub(super) fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

pub struct Service {
    pub pool: PgPool,
    /// Stand-in for `runs.Service.StartChat`; `None` turns design creation off.
    pub chats: Option<Arc<dyn ChatStarter>>,
    /// Stand-in for `runs.Service.DeleteChat`; `None` skips the cleanup of a
    /// copy whose images couldn't be copied.
    pub chat_deleter: Option<Arc<dyn ChatDeleter>>,
    /// Renders designs; `blobs` and `bucket` hold their images, which go to the
    /// worker as data URIs. Any may be absent: rendering is then unavailable.
    pub worker: Option<Arc<Worker>>,
    pub blobs: Option<Arc<blob::Store>>,
    pub bucket: String,
}

/// A design's switches (Go `GetDesignSettingsRow`).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Settings {
    pub canvas_id: Uuid,
    pub direct_edit: bool,
    pub persona_paused: bool,
}

/// Collapses whitespace and checks the length (Go `CleanTitle`).
pub fn clean_title(title: &str) -> Result<String, AppError> {
    let mut title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty() {
        title = UNTITLED_TITLE.to_owned();
    }
    if title.chars().count() > 200 {
        return Err(AppError::invalid("title", "must be at most 200 characters"));
    }
    Ok(title)
}

/// Checks an uploaded image (PNG or JPEG, 10 MB, 4096 px on a side) and keys
/// it under `designs/{workspace}/{user}/{sha256}`.
pub fn read_asset(
    r: &mut dyn std::io::Read,
    ws: Uuid,
    user: Uuid,
) -> Result<slides::Asset, AppError> {
    let mut a = slides::read_asset(r, ws, user)?;
    if a.width > MAX_ASSET_EDGE || a.height > MAX_ASSET_EDGE {
        return Err(AppError::invalid(
            "file",
            format!("images are at most {MAX_ASSET_EDGE} pixels on a side"),
        ));
    }
    let rest = a.key.strip_prefix("slides/").unwrap_or(&a.key).to_owned();
    a.key = format!("designs/{rest}");
    Ok(a)
}

fn is_starter(starter: &str) -> bool {
    !starter.is_empty() && starter != "blank"
}

impl Service {
    pub fn new(pool: PgPool, chats: Option<Arc<dyn ChatStarter>>) -> Self {
        Self {
            pool,
            chats,
            chat_deleter: None,
            worker: None,
            blobs: None,
            bucket: String::new(),
        }
    }

    pub(super) fn canvases(&self) -> canvas::Service {
        canvas::Service::new(self.pool.clone())
    }

    /// The person's Designs space, made the first time it's needed.
    pub async fn ensure_space(&self, ws: Uuid, user: Uuid) -> Result<ChatSpace, AppError> {
        let found: Option<ChatSpace> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {SPACE_COLUMNS} FROM chat_spaces WHERE workspace_id = $1 AND user_id = $2 AND app = $3::text"
        )))
        .bind(ws)
        .bind(user)
        .bind(APP_NAME)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?;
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
        .bind("Designs")
        .bind("Flows, diagrams and wireframes you design with the assistant.")
        .bind("teal")
        .bind(SPACE_INSTRUCTIONS)
        .bind(APP_NAME)
        .fetch_one(&self.pool)
        .await
        .map_err(db)
    }

    /// Makes a chat in the Designs space holding a design canvas with `body`.
    async fn start(
        &self,
        ws: Uuid,
        user: Uuid,
        title: &str,
        body: String,
        note: String,
    ) -> Result<(ChatCanvase, ChatSession), AppError> {
        let Some(chats) = self.chats.as_ref() else {
            return Err(AppError::conflict(
                "designs can't be started: no chat service is configured",
            ));
        };
        let sp = self.ensure_space(ws, user).await?;
        let chat = chats
            .start_chat(
                ws,
                user,
                StartChatInput {
                    title: title.to_owned(),
                    space_id: Some(sp.id),
                },
            )
            .await?;
        let (cv, _) = self
            .canvases()
            .create(
                chat.id,
                NewCanvas {
                    kind: canvas::KIND_DESIGN.to_owned(),
                    title: title.to_owned(),
                    body,
                    note,
                },
                &Actor {
                    kind: "user".to_owned(),
                    id: user,
                },
            )
            .await?;
        Ok((cv, chat))
    }

    /// Starts a design from a starter ([`design::STARTERS`]; "" is blank). The
    /// last argument of Go's `Create` (the theme) is unused and dropped.
    pub async fn create(
        &self,
        ws: Uuid,
        user: Uuid,
        title: &str,
        starter: &str,
    ) -> Result<(ChatCanvase, ChatSession), AppError> {
        let title = clean_title(title)?;
        let body = design::starter(starter)?;
        let note = if is_starter(starter) {
            format!("Started from the {starter} starter")
        } else {
            String::new()
        };
        self.start(ws, user, &title, body, note).await
    }

    /// Starts a design from a starter in an existing chat: a persona's
    /// `design_create`, so the design opens beside the conversation that asked
    /// for it and the persona's design tools reach it there. In a turn (`turn`
    /// set) the design starts blank and the starter goes into the turn's draft,
    /// so its placeholder frames are only ever the persona's scaffolding: the
    /// person sees what the persona made of them when the turn ends.
    pub async fn create_in_chat(
        &self,
        chat: &ChatSession,
        title: &str,
        starter: &str,
        by: &Actor,
        run_id: Option<Uuid>,
        turn: Option<Uuid>,
    ) -> Result<(ChatCanvase, ChatCanvasVersion), AppError> {
        let title = clean_title(title)?;
        let mut body = design::starter(starter)?;
        let mut starter = starter.to_owned();
        let mut seed: Vec<design::Op> = Vec::new();
        if turn.is_some() && is_starter(&starter) {
            let blank = design::starter("blank")?;
            let name = starter.clone();
            let why = move |_: &str| format!("Start from the {name} starter");
            if let Ok(ops) = design::diff(&blank, &body, Some(why)) {
                seed = ops;
                body = blank;
                starter = String::new();
            }
        }
        let note = if is_starter(&starter) {
            format!("Started from the {starter} starter")
        } else {
            String::new()
        };
        let (cv, v) = self
            .canvases()
            .create(
                chat.id,
                NewCanvas {
                    kind: canvas::KIND_DESIGN.to_owned(),
                    title: title.clone(),
                    body,
                    note,
                },
                by,
            )
            .await?;
        if !seed.is_empty() {
            let mut conn = self.pool.acquire().await.map_err(db)?;
            queries::create_design_proposal(
                &mut conn,
                &NewProposal {
                    canvas_id: cv.id,
                    chat_id: Some(chat.id),
                    run_id,
                    turn_id: turn,
                    agent_id: by.id,
                    base_seq: v.seq,
                    summary: format!("Draft {title}"),
                    ops: Value::Array(seed.into_iter().map(Value::Object).collect()),
                    status: STATUS_DRAFT.to_owned(),
                    result_seq: None,
                },
            )
            .await
            .map_err(db)?;
        }
        Ok((cv, v))
    }

    /// Copies a design's current version, with fresh ids and its images into a
    /// new design and chat. Proposals and switches stay behind.
    pub async fn duplicate(
        &self,
        ws: Uuid,
        user: Uuid,
        src: &MyCanvas,
    ) -> Result<(ChatCanvase, ChatSession), AppError> {
        let cur: Option<ChatCanvasVersion> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {VERSION_COLUMNS} FROM chat_canvas_versions WHERE canvas_id = $1 ORDER BY seq DESC LIMIT 1"
        )))
        .bind(src.id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?;
        let Some(cur) = cur else {
            return Err(AppError::not_found());
        };
        let body = design::remint(&cur.body)?;
        let title: String = format!("Copy of {}", src.title).chars().take(200).collect();
        let (cv, chat) = self
            .start(ws, user, &title, body, format!("Copied from {}", src.title))
            .await?;
        let mut conn = self.pool.acquire().await.map_err(db)?;
        if let Err(e) = queries::copy_design_assets(&mut conn, cv.id, src.id).await {
            // Don't leave a copy whose images are missing.
            if let Some(d) = &self.chat_deleter {
                let _ = d.delete_chat(ws, user, chat.id).await;
            }
            return Err(db(e));
        }
        Ok((cv, chat))
    }

    /// Sets a design's title.
    pub async fn rename(&self, cv: &MyCanvas, title: &str) -> Result<(), AppError> {
        let title = clean_title(title)?;
        sqlx::query("UPDATE chat_canvases SET title = $1, updated_at = now() WHERE id = $2")
            .bind(title)
            .bind(cv.id)
            .execute(&self.pool)
            .await
            .map_err(db)?;
        Ok(())
    }

    /// Changes the switches that are set.
    pub async fn update_settings(
        &self,
        id: Uuid,
        direct_edit: Option<bool>,
        paused: Option<bool>,
    ) -> Result<Settings, AppError> {
        let mut conn = self.pool.acquire().await.map_err(db)?;
        let mut cur = match queries::get_design_settings(&mut conn, id).await {
            Ok(s) => s,
            Err(sqlx::Error::RowNotFound) => return Err(AppError::not_found()),
            Err(e) => return Err(db(e)),
        };
        if let Some(v) = direct_edit {
            cur.direct_edit = v;
        }
        if let Some(v) = paused {
            cur.persona_paused = v;
        }
        queries::upsert_design_settings(&mut conn, id, cur.direct_edit, cur.persona_paused)
            .await
            .map_err(db)?;
        Ok(cur)
    }

    /// Lists an image under a design, holding the blob's sweep lock (see
    /// [`slides::Service::add_asset`]).
    pub async fn add_asset(&self, p: NewAsset) -> Result<DesignAsset, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        slides::service::lock_deck_blob(&mut tx, &p.blob_key)
            .await
            .map_err(db)?;
        let row = queries::create_design_asset(&mut tx, &p)
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(row)
    }
}

// ---- proposals ----

/// A turn's work in progress (`drafts.go`).
pub const STATUS_DRAFT: &str = "draft";
/// A proposal state (ADR §3.7).
pub const STATUS_PENDING: &str = "pending";
pub const STATUS_RESOLVED: &str = "resolved";
pub const STATUS_APPLIED: &str = "applied";

/// A decision state (ADR §3.7).
pub const ACCEPTED: &str = "accepted";
pub const REJECTED: &str = "rejected";
pub const STALE: &str = "stale";

/// A persona's `design_patch`.
#[derive(Debug, Clone)]
pub struct Patch {
    pub canvas_id: Uuid,
    pub chat_id: Uuid,
    pub run_id: Option<Uuid>,
    /// The chat turn the patch is part of: its ops join that turn's draft
    /// (`drafts.rs`). `None` outside a turn, where a patch stands alone.
    pub turn_id: Option<Uuid>,
    pub agent_id: Uuid,
    pub base: i32,
    pub summary: String,
    pub ops: Vec<design::Op>,
}

/// What a patch became: a pending proposal, or (direct edit on) an applied one
/// with the version it wrote. `nodes` are the nodes its ops are about, with the
/// ids minted for any the persona left unnamed.
#[derive(Debug, Clone, Default)]
pub struct Proposed {
    pub proposal: Option<DesignProposal>,
    pub version: Option<ChatCanvasVersion>,
    pub nodes: Vec<String>,
}

pub(super) fn ops_value(ops: &[design::Op]) -> Value {
    Value::Array(ops.iter().cloned().map(Value::Object).collect())
}

pub(super) fn ops_of(v: &Value) -> Result<Vec<design::Op>, AppError> {
    design::decode_ops(&serde_json::to_vec(v).map_err(AppError::internal)?)
}

impl Service {
    /// Takes a persona's patch on a design. During a chat turn it joins the
    /// turn's draft, published when the turn ends (`drafts.rs`). Outside one,
    /// with direct edit off (the default) it dry-runs the ops and holds them
    /// as a pending proposal, leaving the design untouched; with it on, it
    /// applies them as a version by the persona and records the proposal as
    /// applied. Either way the patch must be against the current version (409
    /// otherwise), and a paused design refuses it.
    pub async fn propose(&self, mut p: Patch) -> Result<Proposed, AppError> {
        let summary = p.summary.trim().to_owned();
        let n = summary.chars().count();
        if !(1..=MAX_SUMMARY).contains(&n) {
            return Err(AppError::invalid(
                "summary",
                format!("sum the patch up in 1–{MAX_SUMMARY} characters"),
            ));
        }
        if p.ops.is_empty() || p.ops.len() > 100 {
            return Err(AppError::invalid("ops", "provide 1 to 100 ops"));
        }
        for (i, op) in p.ops.iter().enumerate() {
            design::check_op(i, op, true)?;
        }
        design::mint_ids(&mut p.ops);
        let nodes = design::touches(&p.ops);
        let raw = ops_value(&p.ops);
        if p.turn_id.is_some() {
            let mut out = self.draft(&p, &summary, raw).await?;
            out.nodes = nodes;
            return Ok(out);
        }
        let mut l = self.canvases().lock(p.chat_id, p.canvas_id).await?;
        let (c, cur) = (l.canvas.clone(), l.current.clone());
        if c.kind != canvas::KIND_DESIGN {
            return Err(AppError::invalid("canvas_id", "isn't a design"));
        }
        let set = queries::get_design_settings(l.conn(), c.id)
            .await
            .map_err(db)?;
        if set.persona_paused {
            return Err(AppError::conflict(
                "the person paused persona edits on this design; wait until they resume",
            ));
        }
        if p.base != cur.seq {
            return Err(AppError::conflict(format!(
                "this design is at version {}, not {}; read it again and redo your patch",
                cur.seq, p.base
            )));
        }
        let body = design::apply(&cur.body, &p.ops)?;
        if body == cur.body {
            return Err(AppError::invalid("ops", "these ops change nothing"));
        }
        let mut input = NewProposal {
            canvas_id: c.id,
            chat_id: Some(p.chat_id),
            run_id: p.run_id,
            turn_id: None,
            agent_id: p.agent_id,
            base_seq: cur.seq,
            summary: summary.clone(),
            ops: raw,
            status: STATUS_PENDING.to_owned(),
            result_seq: None,
        };
        let mut version = None;
        if set.direct_edit {
            let v = canvas::write_version(
                l.conn(),
                &c,
                &cur,
                &body,
                &summary,
                &Actor {
                    kind: "agent".to_owned(),
                    id: p.agent_id,
                },
            )
            .await?;
            input.status = STATUS_APPLIED.to_owned();
            input.result_seq = Some(v.seq);
            version = Some(v);
        }
        let proposal = queries::create_design_proposal(l.conn(), &input)
            .await
            .map_err(db)?;
        l.commit().await?;
        Ok(Proposed {
            proposal: Some(proposal),
            version,
            nodes,
        })
    }
}

/// The person's call on one op of a proposal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decision {
    pub i: i64,
    pub state: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
}

/// A resolved proposal and the version accepting it wrote, if any.
#[derive(Debug, Clone)]
pub struct Resolved {
    pub proposal: DesignProposal,
    pub version: Option<ChatCanvasVersion>,
}

impl Service {
    /// Records the person's decision on every op of a pending proposal and
    /// applies the accepted ones on the current version (not the proposal's
    /// base): ops are id-keyed, so they rebase. An accepted op that no longer
    /// applies (its target is gone) is marked stale and skipped, so the
    /// person's own later edits win. Accepting an op that needs another the
    /// person rejected is refused.
    pub async fn resolve(
        &self,
        cv: &MyCanvas,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        decisions: &[Decision],
    ) -> Result<Resolved, AppError> {
        let mut l = self.canvases().lock(cv.chat_id, cv.id).await?;
        let (c, cur) = (l.canvas.clone(), l.current.clone());
        let Some(p) = queries::lock_design_proposal(l.conn(), id, c.id)
            .await
            .map_err(db)?
        else {
            return Err(AppError::not_found());
        };
        if p.status != STATUS_PENDING {
            return Err(AppError::conflict(format!(
                "this suggestion was already {}",
                p.status
            )));
        }
        let ops = ops_of(&p.ops)?;
        let mut states = check_decisions(&ops, decisions)?;
        let mut accepted = Vec::new();
        let mut at = Vec::new();
        for (i, op) in ops.iter().enumerate() {
            if states[i].state == ACCEPTED {
                accepted.push(op.clone());
                at.push(i);
            }
        }
        let mut result_seq = None;
        let mut version = None;
        if !accepted.is_empty() {
            let (body, applied) = design::apply_each(&cur.body, &accepted)?;
            let mut n = 0;
            for (k, ok) in applied.iter().enumerate() {
                if *ok {
                    n += 1;
                } else {
                    states[at[k]].state = STALE.to_owned();
                }
            }
            if n > 0 && body != cur.body {
                let note = format!("Accepted {n} of {} suggested changes", ops.len());
                let v = canvas::write_version(
                    l.conn(),
                    &c,
                    &cur,
                    &body,
                    &note,
                    &Actor {
                        kind: "user".to_owned(),
                        id: user,
                    },
                )
                .await?;
                result_seq = Some(v.seq);
                if queries::mark_my_canvas_reviewed(l.conn(), c.id, ws, user, v.seq)
                    .await
                    .map_err(db)?
                    .is_none()
                {
                    return Err(db(sqlx::Error::RowNotFound));
                }
                version = Some(v);
            }
        }
        let raw = serde_json::to_value(&states).map_err(AppError::internal)?;
        let proposal = queries::resolve_design_proposal(l.conn(), p.id, &raw, result_seq)
            .await
            .map_err(db)?;
        l.commit().await?;
        // The resolution is saved; telling the persona is best effort.
        let who = self.person_name(ws, user).await;
        let msg = feedback_text(&who, &proposal.summary, &ops, &states);
        if let (false, Some(chat)) = (msg.is_empty(), proposal.chat_id)
            && let Err(e) = self.post_feedback(chat, cv.id, &msg).await
        {
            tracing::error!(canvas = %cv.id, err = %e, "posting design review feedback");
        }
        Ok(Resolved { proposal, version })
    }

    async fn person_name(&self, ws: Uuid, user: Uuid) -> String {
        let name: Option<String> =
            sqlx::query_scalar("SELECT name FROM users WHERE id = $1 AND workspace_id = $2")
                .bind(user)
                .bind(ws)
                .fetch_optional(&self.pool)
                .await
                .ok()
                .flatten();
        match name.as_deref().map(str::trim) {
            Some(n) if !n.is_empty() => n.to_owned(),
            _ => "The person".to_owned(),
        }
    }

    /// Records the notice as a system message in the design's chat, carrying a
    /// canvas ref so the next turn's prompt includes it
    /// (`runner.ChatTurnContext`). It starts no turn. Concurrent appenders to
    /// a chat collide on the message seq, so it retries.
    async fn post_feedback(&self, chat: Uuid, canvas_id: Uuid, body: &str) -> Result<(), AppError> {
        let refs = json!([{ "kind": "canvas", "id": canvas_id }]);
        let mut conn = self.pool.acquire().await.map_err(db)?;
        let mut attempt = 0;
        loop {
            match queries::append_system_message(&mut conn, chat, body, &refs).await {
                Ok(()) => return Ok(()),
                Err(e) => {
                    let unique = e
                        .as_database_error()
                        .and_then(|d| d.code())
                        .is_some_and(|c| c == "23505");
                    if attempt >= 3 || !unique {
                        return Err(db(e));
                    }
                    attempt += 1;
                }
            }
        }
    }
}

/// Words what the persona should hear after a review: each rejected op with
/// its why and the person's reason, and each stale op. It's empty when
/// everything was accepted.
pub fn feedback_text(who: &str, summary: &str, ops: &[design::Op], states: &[Decision]) -> String {
    let why = |i: usize| {
        ops.get(i)
            .and_then(|o| o.get("why"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned()
    };
    let mut lines = Vec::new();
    for (i, d) in states.iter().enumerate() {
        if d.state == REJECTED {
            let mut l = format!("{who} rejected '{}'", why(i));
            if !d.reason.is_empty() {
                l.push_str(": ");
                l.push_str(&d.reason);
            }
            lines.push(l);
        } else if d.state == STALE {
            lines.push(format!(
                "'{}' was accepted but no longer applied (what it changed is gone), so it was skipped",
                why(i)
            ));
        }
    }
    if lines.is_empty() {
        return String::new();
    }
    format!(
        "Review of your design suggestion \"{summary}\":\n- {}",
        lines.join("\n- ")
    )
}

/// Wants exactly one accepted or rejected decision per op, so a review can't
/// skip one by accident, and no accepted op that needs an op the person
/// rejected (one that creates what it refers to).
pub fn check_decisions(ops: &[design::Op], ds: &[Decision]) -> Result<Vec<Decision>, AppError> {
    let mut out: Vec<Option<Decision>> = vec![None; ops.len()];
    for d in ds {
        let Some(slot) = usize::try_from(d.i).ok().filter(|&i| i < ops.len()) else {
            return Err(AppError::invalid(
                "decisions",
                format!("op {} isn't in this suggestion (it has {})", d.i, ops.len()),
            ));
        };
        if out[slot].is_some() {
            return Err(AppError::invalid(
                "decisions",
                format!("op {} is decided twice", d.i),
            ));
        }
        if d.state != ACCEPTED && d.state != REJECTED {
            return Err(AppError::invalid(
                "decisions",
                format!("op {}: state must be accepted or rejected", d.i),
            ));
        }
        let mut d = d.clone();
        d.reason = d.reason.trim().to_owned();
        if d.reason.chars().count() > MAX_REASON {
            return Err(AppError::invalid(
                "decisions",
                format!("op {}: a reason is at most {MAX_REASON} characters", d.i),
            ));
        }
        if d.state == ACCEPTED {
            d.reason.clear();
        }
        out[slot] = Some(d);
    }
    let mut decided = Vec::with_capacity(out.len());
    for (i, d) in out.into_iter().enumerate() {
        let Some(d) = d else {
            return Err(AppError::invalid(
                "decisions",
                format!("decide op {i} too: every change needs accepted or rejected"),
            ));
        };
        decided.push(d);
    }
    for (j, deps) in design::deps(ops).iter().enumerate() {
        for &i in deps {
            if decided[j].state == ACCEPTED && decided[i].state == REJECTED {
                return Err(AppError::invalid(
                    "decisions",
                    format!(
                        "op {j} needs op {i}, which you rejected; reject op {j} too or accept op {i}"
                    ),
                ));
            }
        }
    }
    Ok(decided)
}
