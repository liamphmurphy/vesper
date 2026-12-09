//! Port of `server/internal/canvas/canvas.go`: the documents and SVG mockups
//! that sit beside a chat.
//!
//! The `jsonschema` struct tags on Go's `Op` (the MCP tool descriptions) are
//! not ported; they belong to the MCP layer.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_db::models::{ChatCanvasVersion, ChatCanvase};

use super::comments::write_version;
use super::queries;
use super::svg::{apply_svg_op, scan, stamp};
use crate::deck;
use crate::design;

pub const KIND_TEXT: &str = "text";
pub const KIND_SVG: &str = "svg";
pub const KIND_DECK: &str = "deck";
pub const KIND_DESIGN: &str = "design";
/// Bounds one version, in bytes, except where [`max_body_for`] says otherwise.
const MAX_BODY: usize = 512 * 1024;
const MAX_OPS: usize = 100;

/// The one place a kind's body cap is chosen: designs get
/// [`design::MAX_BODY`] (ADR-designs §3.1), everything else [`MAX_BODY`].
pub fn max_body_for(kind: &str) -> usize {
    if kind == KIND_DESIGN {
        design::MAX_BODY
    } else {
        MAX_BODY
    }
}

pub(crate) fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

/// Who wrote a version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Actor {
    /// `user` or an agent type (Go `Type`).
    pub kind: String,
    pub id: Uuid,
}

/// A canvas to create.
#[derive(Debug, Clone, Default)]
pub struct NewCanvas {
    pub kind: String,
    pub title: String,
    pub body: String,
    pub note: String,
}

/// One edit. A text canvas uses `find` and `replace`; an SVG canvas uses
/// `op`, `vid` and whichever of the other fields that op needs; a deck uses
/// `op`, `id`, `after`, `slide` and `value`; a design uses `op`, `id`,
/// `after` and `value`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Op {
    /// Text canvas: the exact text to change; it must occur exactly once.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub find: String,
    /// Text canvas: what to put in its place; omit to delete it.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub replace: String,
    /// SVG: `set_attrs`, `set_text`, `replace`, `insert` or `remove`. Deck:
    /// `set_theme`, `insert_slide`, `set_slide`, `move_slide`, `remove_slide`,
    /// `insert_element`, `set_element` or `remove_element`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub op: String,
    /// SVG: the `data-vid` of the element to act on. Omit only to append to the root.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub vid: String,
    /// `set_attrs`: attributes to set; an empty value removes one.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub attrs: BTreeMap<String, String>,
    /// `set_text`: the element's new text.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub text: String,
    /// `replace` and `insert`: exactly one SVG element.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub markup: String,
    /// `insert`: before or after the vid element, or append inside it.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub position: String,
    /// Deck: the slide or element id the op acts on.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub id: String,
    /// Deck: the id to place it after; omit to put a slide first or an element on top.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub after: String,
    /// Deck `insert_element`: the slide id to add the element to.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub slide: String,
    /// Design: the op's other fields. Deck: the slide, element, fields or theme.
    #[serde(skip_serializing_if = "Map::is_empty")]
    pub value: Map<String, Value>,
}

/// Validates a body for its kind and returns it in canonical form.
pub fn normalize(kind: &str, body: &str) -> Result<String, AppError> {
    if body.trim().is_empty() {
        return Err(AppError::invalid("body", "provide some content"));
    }
    let limit = max_body_for(kind);
    if body.len() > limit {
        return Err(AppError::invalid(
            "body",
            format!("must be valid UTF-8 and at most {} KB", limit / 1024),
        ));
    }
    match kind {
        KIND_SVG => stamp(body),
        KIND_DECK => deck::normalize(body),
        KIND_DESIGN => design::normalize(body),
        _ => Ok(body.to_owned()),
    }
}

fn apply_text(body: &str, i: usize, op: &Op) -> Result<String, AppError> {
    if op.find.is_empty() {
        return Err(AppError::invalid(
            "ops",
            format!("op {i}: find is required on a text canvas"),
        ));
    }
    let n = body.matches(&op.find).count();
    if n != 1 {
        return Err(AppError::invalid(
            "ops",
            format!(
                "op {i}: find matched {n} times; it must match exactly once, so include more surrounding text"
            ),
        ));
    }
    Ok(body.replacen(&op.find, &op.replace, 1))
}

/// Prefixes an op's index to a validation error, keeping its field.
fn wrap_op_err(i: usize, e: AppError) -> AppError {
    match e {
        AppError::Invalid { field, message } => AppError::Invalid {
            field,
            message: format!("op {i}: {message}"),
        },
        other => other,
    }
}

/// Runs ops in order on a body and returns the normalised result.
pub fn apply(kind: &str, body: &str, ops: &[Op]) -> Result<String, AppError> {
    if ops.is_empty() || ops.len() > MAX_OPS {
        return Err(AppError::invalid(
            "ops",
            format!("provide 1 to {MAX_OPS} ops"),
        ));
    }
    if kind == KIND_DECK {
        let dops: Vec<deck::Op> = ops
            .iter()
            .map(|op| deck::Op {
                op: op.op.clone(),
                id: op.id.clone(),
                after: op.after.clone(),
                slide: op.slide.clone(),
                value: op.value.clone(),
            })
            .collect();
        // deck::apply validates the result and enforces deck::MAX_BODY (= MAX_BODY) in encode.
        return deck::apply(body, &dops);
    }
    if kind == KIND_DESIGN {
        return design::apply(body, &design_ops(ops));
    }
    let mut body = body.to_owned();
    for (i, op) in ops.iter().enumerate() {
        if kind == KIND_SVG {
            let all = scan(&body).map_err(|e| wrap_op_err(i, e))?;
            body = apply_svg_op(&body, &all, op).map_err(|e| wrap_op_err(i, e))?;
            continue;
        }
        body = apply_text(&body, i, op)?;
    }
    normalize(kind, &body)
}

/// Turns canvas ops into design ops: `value` carries the op's fields, and
/// `op`, `id` and `after` fill in op, id and after.
pub fn design_ops(ops: &[Op]) -> Vec<design::Op> {
    ops.iter()
        .map(|op| {
            let mut d: design::Op = op.value.clone();
            for (k, v) in [("op", &op.op), ("id", &op.id), ("after", &op.after)] {
                if !v.is_empty() {
                    d.insert(k.to_owned(), Value::String(v.clone()));
                }
            }
            d
        })
        .collect()
}

/// A canvas held `FOR UPDATE` in a transaction, with its current version.
/// Dropping it without [`Locked::commit`] rolls the transaction back.
pub struct Locked {
    pub tx: Transaction<'static, Postgres>,
    pub canvas: ChatCanvase,
    pub current: ChatCanvasVersion,
}

impl Locked {
    /// The transaction's connection, for queries and [`write_version`].
    pub fn conn(&mut self) -> &mut PgConnection {
        &mut self.tx
    }

    pub async fn commit(self) -> Result<(), AppError> {
        self.tx.commit().await.map_err(db)
    }
}

/// The canvas service.
#[derive(Clone)]
pub struct Service {
    pub pool: PgPool,
}

impl Service {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Holds the canvas row in a transaction, so versions and anchors change
    /// together (Go `Service.locked` / `Locked`, which take a callback; here
    /// the caller gets the transaction back and commits it). Not found when
    /// the canvas isn't in the chat.
    pub async fn lock(&self, chat: Uuid, id: Uuid) -> Result<Locked, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let canvas = queries::lock_chat_canvas(&mut tx, id, chat)
            .await
            .map_err(db)?
            .ok_or(AppError::NotFound)?;
        let current = queries::latest_chat_canvas_version(&mut tx, canvas.id)
            .await
            .map_err(db)?;
        Ok(Locked {
            tx,
            canvas,
            current,
        })
    }

    /// Makes a canvas and its first version.
    pub async fn create(
        &self,
        chat: Uuid,
        input: NewCanvas,
        by: &Actor,
    ) -> Result<(ChatCanvase, ChatCanvasVersion), AppError> {
        let title = input.title.split_whitespace().collect::<Vec<_>>().join(" ");
        let n = title.chars().count();
        if !(1..=200).contains(&n) {
            return Err(AppError::invalid("title", "provide 1–200 characters"));
        }
        if ![KIND_TEXT, KIND_SVG, KIND_DECK, KIND_DESIGN].contains(&input.kind.as_str()) {
            return Err(AppError::invalid("kind", "use text, svg, deck or design"));
        }
        let body = normalize(&input.kind, &input.body)?;
        let mut tx = self.pool.begin().await.map_err(db)?;
        let c = queries::create_chat_canvas(&mut tx, chat, &input.kind, &title)
            .await
            .map_err(db)?;
        let v = queries::create_chat_canvas_version(
            &mut tx,
            c.id,
            1,
            &body,
            &input.note,
            &by.kind,
            by.id,
        )
        .await
        .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok((c, v))
    }

    /// Applies ops on top of version `base`, which must still be current: an
    /// edit made against text someone has since changed is refused, not
    /// merged.
    pub async fn patch(
        &self,
        chat: Uuid,
        id: Uuid,
        base: i32,
        ops: &[Op],
        note: &str,
        by: &Actor,
    ) -> Result<ChatCanvasVersion, AppError> {
        self.patch_with(chat, id, base, note, by, |c, body| {
            apply(&c.kind, body, ops)
        })
        .await
    }

    /// [`Service::patch`] with the edit as a function of the current body,
    /// run holding the canvas: 409 when `base` isn't the current version.
    pub async fn patch_with(
        &self,
        chat: Uuid,
        id: Uuid,
        base: i32,
        note: &str,
        by: &Actor,
        edit: impl FnOnce(&ChatCanvase, &str) -> Result<String, AppError>,
    ) -> Result<ChatCanvasVersion, AppError> {
        let mut l = self.lock(chat, id).await?;
        if base != l.current.seq {
            return Err(AppError::conflict(format!(
                "this canvas is at version {}, not {base}; read it again and redo your edit",
                l.current.seq
            )));
        }
        let body = edit(&l.canvas, &l.current.body)?;
        if body == l.current.body {
            return Err(AppError::invalid("ops", "these ops change nothing"));
        }
        let (canvas, current) = (l.canvas.clone(), l.current.clone());
        let v = write_version(l.conn(), &canvas, &current, &body, note, by).await?;
        l.commit().await?;
        Ok(v)
    }
}
