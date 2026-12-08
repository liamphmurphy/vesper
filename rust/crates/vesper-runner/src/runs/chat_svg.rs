//! Port of `server/internal/runs/chat_svg.go`: gating the rich blocks a
//! persona may show (SVG images, workflows) on its capabilities.

use std::borrow::Cow;
use std::sync::LazyLock;

use regex::Regex;
use sqlx::PgConnection;
use vesper_core::error::AppError;

use super::chat_personas::chat_speaker_id;
use crate::personas::store::get_persona;
use crate::store::learning::learning_course_for_chat;
use crate::store::models::ChatSession;

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

/// Matches the opening of an ```` ```svg-image ```` or ```` ```svg-steps ````
/// fence wherever Markdown could start one, including inside a list or
/// blockquote (Go `svgFenceRe`; `\b` is ASCII-only as in RE2).
static SVG_FENCE_RE: LazyLock<Regex> = LazyLock::new(|| {
    // The pattern is a literal that compiles.
    #[allow(clippy::expect_used)]
    Regex::new(r"(?i)(`{3,}|~{3,})([ \t]*)svg-(?:image|steps)(?-u:\b)").expect("svg fence pattern")
});

/// Rewrites every svg-image / svg-steps fence opening in `body` to a plain
/// `svg` fence.
pub(super) fn rewrite_svg_fences(body: &str) -> Cow<'_, str> {
    SVG_FENCE_RE.replace_all(body, "${1}${2}svg")
}

/// Whether the persona answering the chat's turn (its speaker, else its host)
/// may show SVG images. A deleted persona and the built-in Assistant can't.
pub async fn speaker_can_create_svgs(
    conn: &mut PgConnection,
    chat: &ChatSession,
) -> Result<bool, AppError> {
    let Some(id) = chat_speaker_id(chat) else {
        return Ok(false);
    };
    let p = get_persona(&mut *conn, id, chat.workspace_id, chat.created_by)
        .await
        .map_err(db)?;
    Ok(p.is_some_and(|p| p.can_create_svgs))
}

/// Whether a reply in this chat may show SVG images: a module's tutor always
/// can, since Learn teaches with diagrams whichever persona is tutoring, and
/// any other chat follows its speaker's capability.
pub async fn chat_can_draw_svgs(
    conn: &mut PgConnection,
    chat: &ChatSession,
) -> Result<bool, AppError> {
    if chat.hidden
        && learning_course_for_chat(&mut *conn, chat.id)
            .await
            .map_err(db)?
            .is_some()
    {
        return Ok(true);
    }
    speaker_can_create_svgs(conn, chat).await
}

/// Whether the persona answering the chat's turn may propose workflows. A
/// deleted persona and the built-in Assistant can't.
pub async fn speaker_can_create_workflows(
    conn: &mut PgConnection,
    chat: &ChatSession,
) -> Result<bool, AppError> {
    let Some(id) = chat_speaker_id(chat) else {
        return Ok(false);
    };
    let p = get_persona(&mut *conn, id, chat.workspace_id, chat.created_by)
        .await
        .map_err(db)?;
    Ok(p.is_some_and(|p| p.can_create_workflows))
}

/// Turns the svg-image fences in a reply into ordinary svg code blocks when
/// its speaker may not show SVG images, so the capability doesn't rest on the
/// prompt. It runs when the reply is stored: replies already in a chat keep
/// their images if the capability is later turned off.
pub async fn gate_svg_fences(
    conn: &mut PgConnection,
    chat: &ChatSession,
    body: &str,
) -> Result<String, AppError> {
    if !SVG_FENCE_RE.is_match(body) {
        return Ok(body.to_owned());
    }
    if chat_can_draw_svgs(conn, chat).await? {
        return Ok(body.to_owned());
    }
    Ok(rewrite_svg_fences(body).into_owned())
}

#[cfg(test)]
#[path = "chat_svg_tests.rs"]
mod tests;
