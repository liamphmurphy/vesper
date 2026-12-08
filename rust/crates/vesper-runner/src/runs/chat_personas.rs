//! Who answers a chat message: the speaker, mentions and relay limits.
//! Partial port of `server/internal/runs/chat_personas.go`, declared from
//! `chat.rs`: only what posting a message needs. Persona proposals, relays
//! between personas and the rest of that file aren't ported yet.

use std::sync::LazyLock;

use regex::Regex;
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;

use crate::personas::store::{Persona, list_personas};
use crate::store::chat::add_chat_participant;
use crate::store::models::ChatSession;

/// Bounds what a message from the person may raise the relay limit to.
pub const MAX_RELAY_LIMIT: i32 = 50;

/// The persona answering the chat: the speaker, else its host.
pub fn chat_speaker_id(chat: &ChatSession) -> Option<Uuid> {
    chat.speaker_persona_id.or(chat.persona_id)
}

/// The context a dock appends to a message: Knowledge's page context and
/// the run or ticket beside the work chat. It is source material, so
/// mentions and hand-off instructions there must not change chat controls.
const CONTEXT_MARKERS: [&str; 4] = [
    "\n\n<!-- vesper:knowledge-context -->\n",
    "\n\n<!-- vesper:work-context -->\n",
    "\n\n<!-- vesper:custom-app-context -->\n",
    "\n\n<!-- vesper:maps-context -->\n",
];

/// The human-authored portion of a chat message body, stripping any
/// appended dock context block.
pub fn chat_request_text(body: &str) -> &str {
    let mut body = body;
    for marker in CONTEXT_MARKERS {
        if let Some((before, _)) = body.split_once(marker) {
            body = before;
        }
    }
    body
}

#[allow(clippy::expect_used)]
static WORD_RUNE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\p{L}\p{Nd}_]$").expect("static regex"));

/// Go's `isWordRune`: a letter, a decimal digit or `_`.
pub(super) fn is_word_rune(c: char) -> bool {
    let mut buf = [0; 4];
    WORD_RUNE.is_match(c.encode_utf8(&mut buf))
}

/// Go's `strings.EqualFold`, compared character by character under simple
/// case folding.
fn equal_fold(a: &str, b: &str) -> bool {
    fn fold(c: char) -> char {
        let mut lower = c.to_lowercase();
        match (lower.next(), lower.next()) {
            (Some(l), None) => l,
            _ => c,
        }
    }
    a.chars().count() == b.chars().count()
        && a.chars().zip(b.chars()).all(|(x, y)| fold(x) == fold(y))
}

/// The personas `@`-mentioned in `body`, in order of first mention. The
/// longest name wins where names overlap; a mention must stand alone
/// (`me@atlas.dev` mentions nobody).
pub fn persona_mentions(body: &str, ps: &[Persona]) -> Vec<Uuid> {
    let body = chat_request_text(body);
    let mut by_len: Vec<&Persona> = ps.iter().collect();
    by_len.sort_by_key(|p| std::cmp::Reverse(p.name.chars().count()));
    let mut out = Vec::new();
    let mut prev = ' ';
    for (i, c) in body.char_indices() {
        if c != '@' || is_word_rune(prev) {
            prev = c;
            continue;
        }
        prev = c;
        let rest = &body[i + 1..];
        for p in &by_len {
            let name = p.name.trim();
            let Some(head) = rest.get(..name.len()) else {
                continue;
            };
            if !equal_fold(head, name) {
                continue;
            }
            if rest[name.len()..].chars().next().is_some_and(is_word_rune) {
                continue;
            }
            if !out.contains(&p.id) {
                out.push(p.id);
            }
            break;
        }
    }
    out
}

/// Number words a relay limit may be written in.
const NUMBER_WORDS: [(&str, i32); 17] = [
    ("one", 1),
    ("two", 2),
    ("three", 3),
    ("four", 4),
    ("five", 5),
    ("six", 6),
    ("seven", 7),
    ("eight", 8),
    ("nine", 9),
    ("ten", 10),
    ("eleven", 11),
    ("twelve", 12),
    ("fifteen", 15),
    ("twenty", 20),
    ("thirty", 30),
    ("forty", 40),
    ("fifty", 50),
];

/// "talk up to 25 messages", "go for another ten rounds", "no more than 3
/// replies". Go's `\b`, `\d` and `\s` are ASCII, spelled out here.
#[allow(clippy::expect_used)]
static RELAY_COUNT: LazyLock<Regex> = LazyLock::new(|| {
    let mut words: Vec<&str> = NUMBER_WORDS.iter().map(|(w, _)| *w).collect();
    words.sort_unstable();
    let number = format!("([0-9]{{1,4}}|{})", words.join("|"));
    Regex::new(&format!(
        r"(?i)(?-u:\b)(?:up to|for|another|at most|max(?:imum)?(?: of)?|limit(?:ed)?(?: it)? (?:of|to|at)|no more than|keep (?:it )?(?:to|under)|until|talk|chat|go|continue)[\t\n\f\r ]+{number}[\t\n\f\r ]+(?:more[\t\n\f\r ]+)?(?:messages?|replies|reply|responses?|turns?|rounds?|exchanges?|times|hand-?offs?)(?-u:\b)"
    ))
    .expect("static regex")
});

/// "talk with no limit", "unlimited replies".
#[allow(clippy::expect_used)]
static RELAY_UNLIMITED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?-u:\b)(?:no (?:message |reply |turn )?limit|unlimited (?:messages|replies|turns|rounds))(?-u:\b)")
        .expect("static regex")
});

/// How many replies the person's message lets personas hand to each other
/// ("talk up to 25 messages"), capped at [`MAX_RELAY_LIMIT`]; 0 when the
/// message doesn't say.
pub fn relay_limit_in(body: &str) -> i32 {
    let body = chat_request_text(body);
    if RELAY_UNLIMITED.is_match(body) {
        return MAX_RELAY_LIMIT;
    }
    let Some(m) = RELAY_COUNT.captures(body).and_then(|c| c.get(1)) else {
        return 0;
    };
    let word = m.as_str().to_lowercase();
    let n = NUMBER_WORDS
        .iter()
        .find(|(w, _)| *w == word)
        .map(|(_, n)| *n)
        .unwrap_or_else(|| m.as_str().parse().unwrap_or(0));
    n.min(MAX_RELAY_LIMIT)
}

/// The chat creator's personas.
pub(super) async fn owner_personas(
    conn: &mut PgConnection,
    chat: &ChatSession,
) -> Result<Vec<Persona>, AppError> {
    list_personas(conn, chat.workspace_id, chat.created_by)
        .await
        .map_err(AppError::internal)
}

/// The trimmed name of persona `id` among `ps`, or "Assistant".
pub(super) fn persona_name(ps: &[Persona], id: Option<Uuid>) -> String {
    id.and_then(|id| ps.iter().find(|p| p.id == id))
        .map_or_else(|| "Assistant".to_owned(), |p| p.name.trim().to_owned())
}

/// Adds a persona to the chat's participants (the host already is one).
async fn join_chat(conn: &mut PgConnection, chat: &ChatSession, id: Uuid) -> Result<(), AppError> {
    if chat.persona_id == Some(id) {
        return Ok(());
    }
    add_chat_participant(conn, chat.id, id)
        .await
        .map_err(AppError::internal)
}

/// Who answers a person's message: the first persona it mentions (the rest
/// queue, in order), else whoever spoke last. Mentioned personas join.
pub(super) async fn route_human_message(
    conn: &mut PgConnection,
    chat: &ChatSession,
    body: &str,
) -> Result<(Option<Uuid>, Vec<Uuid>), AppError> {
    if !body.contains('@') {
        return Ok((chat_speaker_id(chat), Vec::new()));
    }
    let ps = owner_personas(conn, chat).await?;
    let ids = persona_mentions(body, &ps);
    let Some((&first, rest)) = ids.split_first() else {
        return Ok((chat_speaker_id(chat), Vec::new()));
    };
    for &id in &ids {
        join_chat(conn, chat, id).await?;
    }
    Ok((Some(first), rest.to_vec()))
}
