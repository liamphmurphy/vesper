//! Port of `server/internal/canvas/comments.go`: versions, comment threads,
//! their anchors across versions, and the context documents a turn is given.
//!
//! `html.UnescapeString` (used to build an element's label) is replaced by
//! [`html_unescape`], which knows the common named entities and numeric
//! references rather than the full HTML5 table.

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_db::models::{ChatCanvasComment, ChatCanvasVersion, ChatCanvase};

use super::queries::{self, NewCommentRow};
use super::service::{Actor, KIND_DECK, KIND_DESIGN, KIND_SVG, Service, db, normalize};
use super::svg::{Elem, find, name_end, scan};
use crate::design;

const CONTEXT_LEN: usize = 32;
const MAX_QUOTE: usize = 4000;
const MAX_LABEL: usize = 60;
const MAX_EXCERPT: usize = 400;
/// How much surrounding text must match to pick between repeats of a quote;
/// a character or two matches by chance.
const MIN_CONTEXT: usize = 4;

/// Where on an SVG a comment was placed, as fractions of its size.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

/// What a comment points at. Text offsets are UTF-16 code units, as a browser
/// counts them, into the version named by the comment's seq.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Anchor {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end: Option<i64>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub quote: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub prefix: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub suffix: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub vid: String,
    /// A design node id; `point` is where in its box (fractions 0–1).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub node: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tag: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub point: Option<Point>,
}

fn invalid(field: &str, msg: impl Into<String>) -> AppError {
    AppError::invalid(field, msg)
}

fn anchor_value(a: &Anchor) -> Result<serde_json::Value, AppError> {
    serde_json::to_value(a).map_err(AppError::internal)
}

fn anchor_of(v: &serde_json::Value) -> Result<Anchor, AppError> {
    serde_json::from_value(v.clone()).map_err(AppError::internal)
}

/// Converts a UTF-16 offset to a byte offset, or `None` when it splits a
/// character or runs past the end.
pub(crate) fn byte_offset(s: &str, u16: i64) -> Option<usize> {
    if u16 < 0 {
        return None;
    }
    let mut n: i64 = 0;
    for (i, r) in s.char_indices() {
        if n == u16 {
            return Some(i);
        }
        if n > u16 {
            return None;
        }
        n += r.len_utf16() as i64;
    }
    (n == u16).then_some(s.len())
}

pub(crate) fn utf16_len(s: &str) -> i64 {
    s.chars().map(|c| c.len_utf16() as i64).sum()
}

fn tail(s: &str, n: usize) -> &str {
    if s.len() <= n {
        return s;
    }
    let mut i = s.len() - n;
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    &s[i..]
}

fn head(s: &str, n: usize) -> &str {
    if s.len() <= n {
        return s;
    }
    let mut n = n;
    while n > 0 && !s.is_char_boundary(n) {
        n -= 1;
    }
    &s[..n]
}

pub(crate) fn text_anchor_at(body: &str, start: usize, end: usize) -> Anchor {
    Anchor {
        start: Some(utf16_len(&body[..start])),
        end: Some(utf16_len(&body[..end])),
        quote: body[start..end].to_owned(),
        prefix: tail(&body[..start], CONTEXT_LEN).to_owned(),
        suffix: head(&body[end..], CONTEXT_LEN).to_owned(),
        ..Anchor::default()
    }
}

pub(crate) fn new_text_anchor(body: &str, start: i64, end: i64) -> Result<Anchor, AppError> {
    let (Some(s), Some(e)) = (byte_offset(body, start), byte_offset(body, end)) else {
        return Err(invalid("anchor", "that selection isn't in this version"));
    };
    if s >= e {
        return Err(invalid("anchor", "that selection isn't in this version"));
    }
    if e - s > MAX_QUOTE {
        return Err(invalid("anchor", "select a shorter passage"));
    }
    Ok(text_anchor_at(body, s, e))
}

fn common_suffix(a: &[u8], b: &[u8]) -> usize {
    a.iter()
        .rev()
        .zip(b.iter().rev())
        .take_while(|(x, y)| x == y)
        .count()
}

fn common_prefix(a: &[u8], b: &[u8]) -> usize {
    a.iter().zip(b.iter()).take_while(|(x, y)| x == y).count()
}

/// Finds a passage in a new body. The occurrence with the most matching
/// context wins, then the nearest; a quote that recurs with none of its
/// context is treated as gone rather than pinned to a guess.
pub(crate) fn move_text_anchor(body: &str, a: &Anchor) -> Option<Anchor> {
    if a.quote.is_empty() {
        return None;
    }
    let old = a.start.and_then(|s| byte_offset(body, s)).unwrap_or(0);
    let mut best: Option<usize> = None;
    let (mut best_score, mut best_dist, mut found) = (-1i64, 0usize, 0usize);
    let mut from = 0usize;
    while let Some(i) = body[from..].find(&a.quote) {
        let at = from + i;
        from = at + body[at..].chars().next().map_or(1, char::len_utf8);
        found += 1;
        let bytes = body.as_bytes();
        let score = (common_suffix(&bytes[..at], a.prefix.as_bytes())
            + common_prefix(&bytes[at + a.quote.len()..], a.suffix.as_bytes()))
            as i64;
        let dist = at.abs_diff(old);
        if score > best_score || (score == best_score && dist < best_dist) {
            best = Some(at);
            best_score = score;
            best_dist = dist;
        }
    }
    let best = best?;
    if found > 1 && best_score < MIN_CONTEXT as i64 {
        return None;
    }
    Some(text_anchor_at(body, best, best + a.quote.len()))
}

/// Unescapes the HTML entities an SVG label can hold.
fn html_unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let decoded = rest.find(';').filter(|&j| j <= 10).and_then(|j| {
            let name = &rest[1..j];
            let c = match name {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some('\u{a0}'),
                _ => name.strip_prefix('#').and_then(|n| {
                    match n.strip_prefix(['x', 'X']) {
                        Some(h) => u32::from_str_radix(h, 16),
                        None => n.parse::<u32>(),
                    }
                    .ok()
                    .and_then(char::from_u32)
                }),
            };
            c.map(|c| (c, j + 1))
        });
        match decoded {
            Some((c, n)) => {
                out.push(c);
                rest = &rest[n..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Replaces every `<...>` with a space.
fn strip_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('<') {
        match rest[i..].find('>') {
            Some(j) => {
                out.push_str(&rest[..i]);
                out.push(' ');
                rest = &rest[i + j + 1..];
            }
            None => break,
        }
    }
    out.push_str(rest);
    out
}

fn describe_elem(body: &str, e: &Elem) -> (String, String) {
    let open = &body[e.start + 1..e.tag_end];
    let tag = open[..name_end(open)].to_owned();
    let mut label = String::new();
    if !e.self_closed() {
        let inner = html_unescape(&strip_tags(&body[e.tag_end..e.close_at]));
        label = inner.split_whitespace().collect::<Vec<_>>().join(" ");
    }
    if label.chars().count() > MAX_LABEL {
        label = format!("{}…", label.chars().take(MAX_LABEL).collect::<String>());
    }
    (tag, label)
}

fn point_ok(p: &Point) -> bool {
    (0.0..=1.0).contains(&p.x) && (0.0..=1.0).contains(&p.y)
}

pub(crate) fn svg_anchor(body: &str, vid: &str, p: Option<Point>) -> Result<Anchor, AppError> {
    let all = scan(body)?;
    let Some(e) = find(&all, vid) else {
        return Err(invalid(
            "anchor",
            format!("no element {vid:?} in this version"),
        ));
    };
    if p.as_ref().is_some_and(|p| !point_ok(p)) {
        return Err(invalid("anchor", "point must be within the drawing"));
    }
    let (tag, label) = describe_elem(body, e);
    Ok(Anchor {
        vid: vid.to_owned(),
        tag,
        label,
        point: p,
        ..Anchor::default()
    })
}

/// Pins a comment on a design node, at a point in its box.
fn design_anchor(body: &str, node: &str, p: Option<Point>) -> Result<Anchor, AppError> {
    if !design::has_node(body, node) {
        return Err(invalid(
            "anchor",
            format!("no node {node:?} in this version"),
        ));
    }
    if p.as_ref().is_some_and(|p| !point_ok(p)) {
        return Err(invalid(
            "anchor",
            "point must be within the node's box (fractions 0 to 1)",
        ));
    }
    let d = design::describe(body, node)?;
    Ok(Anchor {
        node: node.to_owned(),
        tag: d.kind,
        label: d.name,
        point: p,
        ..Anchor::default()
    })
}

/// Carries every comment thread on to a newly written version.
async fn reanchor(
    conn: &mut PgConnection,
    c: &ChatCanvase,
    v: &ChatCanvasVersion,
) -> Result<(), AppError> {
    let rows = queries::list_chat_canvas_comments(conn, c.id)
        .await
        .map_err(db)?;
    for r in rows {
        if r.parent_id.is_some() {
            continue;
        }
        let a = anchor_of(&r.anchor)?;
        let (a, ok) = if c.kind == KIND_DESIGN {
            match design_anchor(&v.body, &a.node, a.point) {
                Ok(next) => (next, true),
                Err(_) => (a, false),
            }
        } else if c.kind == KIND_SVG {
            match svg_anchor(&v.body, &a.vid, a.point) {
                Ok(next) => (next, true),
                Err(_) => (a, false),
            }
        } else {
            match move_text_anchor(&v.body, &a) {
                Some(next) => (next, true),
                None => (a, false),
            }
        };
        queries::reanchor_chat_canvas_comment(conn, r.id, &anchor_value(&a)?, v.seq, !ok)
            .await
            .map_err(db)?;
    }
    Ok(())
}

/// Writes `body` as the version after `cur`, inside [`Service::lock`], and
/// carries the comment threads on to it.
pub async fn write_version(
    conn: &mut PgConnection,
    c: &ChatCanvase,
    cur: &ChatCanvasVersion,
    body: &str,
    note: &str,
    by: &Actor,
) -> Result<ChatCanvasVersion, AppError> {
    if body == cur.body {
        return Err(invalid("body", "this changes nothing"));
    }
    let v =
        queries::create_chat_canvas_version(conn, c.id, cur.seq + 1, body, note, &by.kind, by.id)
            .await
            .map_err(db)?;
    queries::touch_chat_canvas(conn, c.id).await.map_err(db)?;
    reanchor(conn, c, &v).await?;
    Ok(v)
}

fn stale(cur: i32, base: i32) -> AppError {
    AppError::conflict(format!(
        "this canvas is at version {cur}, not {base}; reload it and try again"
    ))
}

/// A person's comment. A reply sets `parent_id`; anything else sets either
/// `start` and `end` or `vid` (or `node` on a design).
#[derive(Debug, Clone, Default)]
pub struct NewComment {
    pub seq: i32,
    pub parent_id: Option<Uuid>,
    pub start: Option<i64>,
    pub end: Option<i64>,
    pub vid: String,
    /// A design node id.
    pub node: String,
    pub point: Option<Point>,
    pub body: String,
}

fn clean_body(body: &str) -> Result<String, AppError> {
    let body = body.trim();
    let n = body.chars().count();
    if !(1..=4000).contains(&n) {
        return Err(invalid("body", "provide 1–4000 characters"));
    }
    Ok(body.to_owned())
}

async fn add_reply(
    conn: &mut PgConnection,
    c: &ChatCanvase,
    cur: &ChatCanvasVersion,
    parent: Uuid,
    body: &str,
    by: &Actor,
    status: &str,
) -> Result<ChatCanvasComment, AppError> {
    let p = queries::get_chat_canvas_comment(conn, parent, c.id)
        .await
        .map_err(db)?
        .ok_or_else(|| invalid("parent_id", "no such comment on this canvas"))?;
    if p.parent_id.is_some() {
        return Err(invalid(
            "parent_id",
            "reply to the first comment of a thread",
        ));
    }
    if p.status == "draft" {
        return Err(invalid("parent_id", "that comment hasn't been sent yet"));
    }
    if !status.is_empty() && status != p.status {
        queries::set_chat_canvas_comment_status(conn, p.id, status)
            .await
            .map_err(db)?;
    }
    queries::create_chat_canvas_comment(
        conn,
        NewCommentRow {
            canvas_id: c.id,
            parent_id: Some(p.id),
            seq: cur.seq,
            author_type: &by.kind,
            author_id: by.id,
            body,
            anchor: &serde_json::json!({}),
            status: "open",
            suggestion: None,
        },
    )
    .await
    .map_err(db)
}

/// Decks have no comments yet (ADR: deferred); the persona's suggestions are
/// reviewed as changes instead. Designs take node-anchored comments.
fn no_comments(kind: &str) -> Result<(), AppError> {
    if kind == KIND_DECK {
        return Err(invalid("canvas_id", "a slide deck can't take comments yet"));
    }
    Ok(())
}

/// A comment an agent starts, on one passage or element.
#[derive(Debug, Clone, Default)]
pub struct AgentComment {
    pub quote: String,
    pub vid: String,
    /// A design node id.
    pub node: String,
    pub point: Option<Point>,
    pub body: String,
    pub suggestion: Option<String>,
}

async fn top_level(
    conn: &mut PgConnection,
    canvas: Uuid,
    id: Uuid,
) -> Result<ChatCanvasComment, AppError> {
    match queries::get_chat_canvas_comment(conn, id, canvas)
        .await
        .map_err(db)?
    {
        Some(r) if r.parent_id.is_none() => Ok(r),
        _ => Err(AppError::NotFound),
    }
}

impl Service {
    /// Replaces the body with a person's own edit, written as a new version.
    pub async fn save(
        &self,
        chat: Uuid,
        id: Uuid,
        base: i32,
        body: &str,
        note: &str,
        by: &Actor,
    ) -> Result<ChatCanvasVersion, AppError> {
        let mut l = self.lock(chat, id).await?;
        if base != l.current.seq {
            return Err(stale(l.current.seq, base));
        }
        let next = normalize(&l.canvas.kind, body)?;
        let (canvas, current) = (l.canvas.clone(), l.current.clone());
        let v = write_version(l.conn(), &canvas, &current, &next, note, by).await?;
        l.commit().await?;
        Ok(v)
    }

    /// Makes an earlier version current by writing it again.
    pub async fn restore(
        &self,
        chat: Uuid,
        id: Uuid,
        seq: i32,
        by: &Actor,
    ) -> Result<ChatCanvasVersion, AppError> {
        let mut l = self.lock(chat, id).await?;
        let (canvas, current) = (l.canvas.clone(), l.current.clone());
        let old = queries::get_chat_canvas_version(l.conn(), canvas.id, seq)
            .await
            .map_err(db)?
            .ok_or(AppError::NotFound)?;
        let v = write_version(
            l.conn(),
            &canvas,
            &current,
            &old.body,
            &format!("Restored v{seq}"),
            by,
        )
        .await?;
        l.commit().await?;
        Ok(v)
    }

    /// Adds a person's draft comment, or a reply to an existing thread, which
    /// goes back to open if it had been addressed.
    pub async fn add_comment(
        &self,
        chat: Uuid,
        id: Uuid,
        input: NewComment,
        by: &Actor,
    ) -> Result<ChatCanvasComment, AppError> {
        let body = clean_body(&input.body)?;
        let mut l = self.lock(chat, id).await?;
        let (c, cur) = (l.canvas.clone(), l.current.clone());
        no_comments(&c.kind)?;
        if let Some(parent) = input.parent_id {
            let out = add_reply(l.conn(), &c, &cur, parent, &body, by, "open").await?;
            l.commit().await?;
            return Ok(out);
        }
        if input.seq != cur.seq {
            return Err(stale(cur.seq, input.seq));
        }
        let a = if c.kind == KIND_DESIGN {
            design_anchor(&cur.body, &input.node, input.point)?
        } else if c.kind == KIND_SVG {
            svg_anchor(&cur.body, &input.vid, input.point)?
        } else {
            match (input.start, input.end) {
                (Some(s), Some(e)) => new_text_anchor(&cur.body, s, e)?,
                _ => {
                    return Err(invalid(
                        "anchor",
                        "start and end are required on a text canvas",
                    ));
                }
            }
        };
        let out = queries::create_chat_canvas_comment(
            l.conn(),
            NewCommentRow {
                canvas_id: c.id,
                parent_id: None,
                seq: cur.seq,
                author_type: &by.kind,
                author_id: by.id,
                body: &body,
                anchor: &anchor_value(&a)?,
                status: "draft",
                suggestion: None,
            },
        )
        .await
        .map_err(db)?;
        l.commit().await?;
        Ok(out)
    }

    /// Opens a thread from an agent. Text is found by quote, which must occur
    /// exactly once. A suggestion is only offered on a text canvas.
    pub async fn add_agent_comment(
        &self,
        chat: Uuid,
        id: Uuid,
        input: AgentComment,
        by: &Actor,
    ) -> Result<ChatCanvasComment, AppError> {
        let body = clean_body(&input.body)?;
        let mut l = self.lock(chat, id).await?;
        let (c, cur) = (l.canvas.clone(), l.current.clone());
        no_comments(&c.kind)?;
        let a = if c.kind == KIND_DESIGN {
            if input.suggestion.is_some() {
                return Err(invalid(
                    "suggestion",
                    "only a text canvas takes suggestions",
                ));
            }
            design_anchor(&cur.body, &input.node, input.point)?
        } else if c.kind == KIND_SVG {
            if input.suggestion.is_some() {
                return Err(invalid(
                    "suggestion",
                    "only a text canvas takes suggestions",
                ));
            }
            svg_anchor(&cur.body, &input.vid, None)?
        } else {
            if input.quote.is_empty() || input.quote.len() > MAX_QUOTE {
                return Err(invalid(
                    "quote",
                    format!("quote the passage, at most {MAX_QUOTE} bytes"),
                ));
            }
            let n = cur.body.matches(&input.quote).count();
            if n != 1 {
                return Err(invalid(
                    "quote",
                    format!(
                        "matched {n} times; it must match exactly once, so include more surrounding text"
                    ),
                ));
            }
            let at = cur.body.find(&input.quote).unwrap_or(0);
            text_anchor_at(&cur.body, at, at + input.quote.len())
        };
        let out = queries::create_chat_canvas_comment(
            l.conn(),
            NewCommentRow {
                canvas_id: c.id,
                parent_id: None,
                seq: cur.seq,
                author_type: &by.kind,
                author_id: by.id,
                body: &body,
                anchor: &anchor_value(&a)?,
                status: "open",
                suggestion: input.suggestion.as_deref(),
            },
        )
        .await
        .map_err(db)?;
        l.commit().await?;
        Ok(out)
    }

    /// Adds an agent's reply to a thread, marking it addressed if asked.
    pub async fn reply(
        &self,
        chat: Uuid,
        id: Uuid,
        comment: Uuid,
        body: &str,
        addressed: bool,
        by: &Actor,
    ) -> Result<ChatCanvasComment, AppError> {
        let text = clean_body(body)?;
        let status = if addressed { "addressed" } else { "" };
        let mut l = self.lock(chat, id).await?;
        let (c, cur) = (l.canvas.clone(), l.current.clone());
        let out = add_reply(l.conn(), &c, &cur, comment, &text, by, status).await?;
        l.commit().await?;
        Ok(out)
    }

    /// Moves a sent thread between open, addressed and resolved.
    pub async fn set_status(
        &self,
        chat: Uuid,
        id: Uuid,
        comment: Uuid,
        status: &str,
    ) -> Result<ChatCanvasComment, AppError> {
        if !["open", "addressed", "resolved"].contains(&status) {
            return Err(invalid("status", "use open, addressed or resolved"));
        }
        let mut l = self.lock(chat, id).await?;
        let cid = l.canvas.id;
        let r = top_level(l.conn(), cid, comment).await?;
        if r.status == "draft" {
            return Err(AppError::conflict("send this comment first, or delete it"));
        }
        let out = queries::set_chat_canvas_comment_status(l.conn(), r.id, status)
            .await
            .map_err(db)?;
        l.commit().await?;
        Ok(out)
    }

    /// Removes a comment that was never sent.
    pub async fn delete_draft(&self, chat: Uuid, id: Uuid, comment: Uuid) -> Result<(), AppError> {
        let mut l = self.lock(chat, id).await?;
        let cid = l.canvas.id;
        let n = queries::delete_chat_canvas_draft_comment(l.conn(), comment, cid)
            .await
            .map_err(db)?;
        if n == 0 {
            return Err(AppError::NotFound);
        }
        l.commit().await
    }

    /// Replaces a comment's passage with the agent's suggested text.
    pub async fn apply_suggestion(
        &self,
        chat: Uuid,
        id: Uuid,
        comment: Uuid,
        by: &Actor,
    ) -> Result<ChatCanvasVersion, AppError> {
        let mut l = self.lock(chat, id).await?;
        let (c, cur) = (l.canvas.clone(), l.current.clone());
        let r = top_level(l.conn(), c.id, comment).await?;
        let Some(suggestion) = r.suggestion.clone() else {
            return Err(AppError::conflict(
                "this comment has no suggestion to apply",
            ));
        };
        if r.target_lost {
            return Err(AppError::conflict(
                "the passage this comment was on has changed",
            ));
        }
        let a = anchor_of(&r.anchor)?;
        let changed = || AppError::conflict("the passage this comment was on has changed");
        let (Some(s), Some(e)) = (a.start, a.end) else {
            return Err(changed());
        };
        let (Some(start), Some(end)) = (byte_offset(&cur.body, s), byte_offset(&cur.body, e))
        else {
            return Err(changed());
        };
        if start > end || cur.body[start..end] != a.quote {
            return Err(changed());
        }
        let next = normalize(
            &c.kind,
            &format!("{}{}{}", &cur.body[..start], suggestion, &cur.body[end..]),
        )?;
        let v = write_version(l.conn(), &c, &cur, &next, "Applied a suggestion", by).await?;
        queries::clear_chat_canvas_comment_suggestion(l.conn(), r.id)
            .await
            .map_err(db)?;
        queries::set_chat_canvas_comment_status(l.conn(), r.id, "addressed")
            .await
            .map_err(db)?;
        l.commit().await?;
        Ok(v)
    }

    /// Moves drafts to open and returns which ones did. At least one of `ids`
    /// must be on this canvas and still unresolved.
    pub async fn open(&self, chat: Uuid, id: Uuid, ids: &[Uuid]) -> Result<Vec<Uuid>, AppError> {
        let mut l = self.lock(chat, id).await?;
        let cid = l.canvas.id;
        let mut live = false;
        for &comment in ids {
            match top_level(l.conn(), cid, comment).await {
                Ok(r) => live = live || r.status != "resolved",
                Err(AppError::NotFound) => {
                    return Err(invalid(
                        "comment_ids",
                        format!("{comment} isn't a comment on this canvas"),
                    ));
                }
                Err(e) => return Err(e),
            }
        }
        if !live {
            return Err(invalid(
                "comment_ids",
                "name at least one unresolved comment",
            ));
        }
        let opened = queries::open_chat_canvas_draft_comments(l.conn(), cid, ids)
            .await
            .map_err(db)?;
        l.commit().await?;
        Ok(opened)
    }
}

fn excerpt(body: &str, a: &Anchor) -> String {
    let Ok(all) = scan(body) else {
        return String::new();
    };
    let Some(e) = find(&all, &a.vid) else {
        return String::new();
    };
    let out = &body[e.start..e.end];
    if out.len() > MAX_EXCERPT {
        return format!("{}…", head(out, MAX_EXCERPT));
    }
    out.to_owned()
}

/// Go's `%q` for a string.
pub(crate) fn go_quote(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            '\x07' => o.push_str("\\a"),
            '\x08' => o.push_str("\\b"),
            '\x0c' => o.push_str("\\f"),
            '\x0b' => o.push_str("\\v"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                let _ = write!(o, "\\x{:02x}", c as u32);
            }
            c if c.is_control() => {
                let _ = write!(o, "\\u{:04x}", c as u32);
            }
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// Go's `%g` for the plain numbers used in context documents.
fn fmt_g(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e21 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

/// What a turn is given when a person sends comments: the canvas as it
/// stands and every thread still waiting on a change. Returns the canvas
/// title and the document.
pub async fn context_doc(
    conn: &mut PgConnection,
    chat: Uuid,
    id: Uuid,
) -> Result<(String, String), AppError> {
    let c = queries::get_chat_canvas(conn, id, chat)
        .await
        .map_err(db)?
        .ok_or(AppError::NotFound)?;
    let v = queries::latest_chat_canvas_version(conn, c.id)
        .await
        .map_err(db)?;
    let rows = queries::list_chat_canvas_comments(conn, c.id)
        .await
        .map_err(db)?;
    let who = |r: &ChatCanvasComment| {
        if r.author_type == "user" {
            "Person"
        } else {
            "You"
        }
    };
    let mut b = String::new();
    let reply = if c.kind == KIND_DESIGN {
        "design_reply"
    } else {
        "canvas_reply"
    };
    let _ = write!(
        b,
        "# Canvas {}\n\ncanvas_id: {}\nkind: {}\nversion: {}\n\n## Open comments\n\nAct on these, then answer each with {reply} (addressed: true once it's done).\n",
        go_quote(&c.title),
        c.id,
        c.kind,
        v.seq
    );
    for r in &rows {
        if r.parent_id.is_some() || r.status != "open" {
            continue;
        }
        let a = anchor_of(&r.anchor)?;
        let _ = write!(b, "\n### Comment {}\n", r.id);
        if r.target_lost {
            b.push_str("Its original target is no longer in this version.\n");
        } else if c.kind == KIND_DESIGN {
            let _ = write!(b, "On node {} ({} {})", a.node, a.tag, go_quote(&a.label));
            if let Some(p) = &a.point {
                let _ = write!(
                    b,
                    " at {:.0}% across, {:.0}% down",
                    p.x * 100.0,
                    p.y * 100.0
                );
            }
            b.push_str(":\n");
        } else if c.kind == KIND_SVG {
            let _ = write!(
                b,
                "On element data-vid={} (<{}>):\n```xml\n{}\n```\n",
                go_quote(&a.vid),
                a.tag,
                excerpt(&v.body, &a)
            );
        } else {
            let _ = write!(b, "On this passage:\n> {}\n", a.quote.replace('\n', "\n> "));
        }
        let _ = write!(b, "\n{}: {}\n", who(r), r.body);
        for x in &rows {
            if x.parent_id == Some(r.id) {
                let _ = writeln!(b, "{}: {}", who(x), x.body);
            }
        }
    }
    if c.kind == KIND_DESIGN {
        b.push_str("\n## Current content\n\nA design is big: look at it with design_outline, design_read and design_render, and change it with design_patch.\n");
        return Ok((c.title, b));
    }
    let _ = write!(b, "\n## Current content\n\n{}\n", v.body);
    Ok((c.title, b))
}

/// The part of a design page the person was looking at.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Viewport {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub zoom: f64,
}

/// What a person had selected in a design when they sent a message
/// (ADR-designs §3.7): the page, the node ids and the viewport.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Selection {
    pub page: String,
    pub nodes: Vec<String>,
    pub viewport: Viewport,
}

/// Bounds a selection.
pub const MAX_SELECTED_NODES: usize = 100;

fn id_like(s: &str, prefix: &str) -> bool {
    s.strip_prefix(prefix).is_some_and(|rest| {
        (1..=40).contains(&rest.len())
            && rest
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    })
}

impl Selection {
    /// Validates a selection's shape (not that it exists).
    pub fn check(&self) -> Result<(), AppError> {
        let bad = |msg: String| invalid("context_refs", format!("selection: {msg}"));
        if !id_like(&self.page, "p_") {
            return Err(bad("page must be a page id".into()));
        }
        if self.nodes.len() > MAX_SELECTED_NODES {
            return Err(bad(format!("select at most {MAX_SELECTED_NODES} nodes")));
        }
        for n in &self.nodes {
            if !id_like(n, "n_") {
                return Err(bad(format!("{} isn't a node id", go_quote(n))));
            }
        }
        let v = &self.viewport;
        if [v.x, v.y, v.w, v.h, v.zoom].iter().any(|f| !f.is_finite()) {
            return Err(bad("viewport numbers must be finite".into()));
        }
        if v.w < 0.0 || v.h < 0.0 || v.zoom <= 0.0 {
            return Err(bad("viewport needs a size and a positive zoom".into()));
        }
        Ok(())
    }
}

/// Says a selection was attached to something that isn't a design.
pub fn err_not_design() -> AppError {
    invalid(
        "context_refs",
        "a selection can only be attached to a design canvas",
    )
}

/// The context a turn gets for a design with a selection: short, naming the
/// design, page, viewport and each selected node, not the body. Returns the
/// canvas title and the document.
pub async fn selection_doc(
    conn: &mut PgConnection,
    chat: Uuid,
    id: Uuid,
    sel: &Selection,
) -> Result<(String, String), AppError> {
    let c = queries::get_chat_canvas(conn, id, chat)
        .await
        .map_err(db)?
        .ok_or(AppError::NotFound)?;
    if c.kind != KIND_DESIGN {
        return Err(err_not_design());
    }
    let v = queries::latest_chat_canvas_version(conn, c.id)
        .await
        .map_err(db)?;
    if !design::has_page(&v.body, &sel.page) {
        return Err(invalid(
            "context_refs",
            format!("selection: page {} isn't in this design", sel.page),
        ));
    }
    let vp = &sel.viewport;
    let mut b = String::new();
    let _ = write!(
        b,
        "# Design {}\n\ncanvas_id: {}\nversion: {}\npage: {}\nviewport: x={} y={} w={} h={} zoom={}\n\n## Selected nodes\n\n",
        go_quote(&c.title),
        c.id,
        v.seq,
        sel.page,
        fmt_g(vp.x),
        fmt_g(vp.y),
        fmt_g(vp.w),
        fmt_g(vp.h),
        fmt_g(vp.zoom)
    );
    if sel.nodes.is_empty() {
        b.push_str("Nothing is selected.\n");
    }
    for node in &sel.nodes {
        let n = design::describe(&v.body, node)?;
        if !n.found {
            let _ = writeln!(b, "- {node}: no longer in this design");
            continue;
        }
        let _ = write!(b, "- {}: {} {}", n.id, n.kind, go_quote(&n.name));
        if let Some(bx) = &n.r#box {
            let _ = write!(
                b,
                " box x={} y={} w={} h={}",
                fmt_g(bx.x),
                fmt_g(bx.y),
                fmt_g(bx.w),
                fmt_g(bx.h)
            );
        }
        b.push('\n');
    }
    b.push_str("\nWhen the person says this/these, they mean the selected nodes. Look at them with design_read (node_ids) or design_render; this note doesn't include the design.\n");
    Ok((c.title, b))
}
