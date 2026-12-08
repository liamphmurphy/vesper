//! Several personas in one chat: who answers a message (the speaker,
//! mentions and relay limits), the group note, relays between personas,
//! persona and character proposals, and the participant controls.
//! Port of `server/internal/runs/chat_personas.go`. Not ported: the
//! `avatar_prompt` of `propose_persona`, which needs `chat_images.go`.

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::json;
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::agentdef::caps_of;
use vesper_harness::gocompat::go_quote;

use super::chat::{ChatTurnOptions, lock_chat, one};
use super::{Service, TERMINAL, is_chat_purpose};
use crate::personas::character::check_character_svg;
use crate::personas::service::{
    Draft, NewInput, Owner, check_draft, create_locked, lock_owner, notify_chats,
};
use crate::personas::store::{
    Persona, SetPersonaCharacterParams, get_persona, list_personas, persona_name_taken,
    set_persona_character,
};
use crate::store::chat::{
    self as qc, AppendChatMessageParams, CreatePersonaCharacterProposalParams,
    CreatePersonaProposalParams, PersonaProposalAvatarsRow, SetChatSpeakerParams,
    add_chat_participant,
};
use crate::store::coordinator::{
    UpdateChatSessionCoordinatorStateParams, count_pending_chat_approvals,
    update_chat_session_coordinator_state,
};
use crate::store::models::{
    ChatAttachment, ChatSession, PersonaCharacterProposal, PersonaProposal,
};
use crate::store::runs as q;

/// Bounds the replies personas hand to each other after one message from the
/// person, so two personas can't mention each other forever.
pub const MAX_RELAY_TURNS: i32 = 4;
/// Bounds what a message from the person may raise the relay limit to.
pub const MAX_RELAY_LIMIT: i32 = 50;
/// Bounds proposals waiting in one chat.
pub const MAX_PENDING_PERSONA_PROPOSALS: i32 = 3;
/// Bounds character proposals waiting across targets in one chat.
pub const MAX_PENDING_CHARACTER_PROPOSALS: i32 = 10;
/// Bounds why a persona proposes another.
pub const MAX_PROPOSAL_REASON_RUNES: usize = 500;

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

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

/// Appends a system message to the chat (no context refs or citations).
async fn system_message(
    conn: &mut PgConnection,
    chat_id: Uuid,
    body: String,
) -> Result<(), AppError> {
    one(qc::append_chat_message(
        conn,
        &AppendChatMessageParams {
            session_id: chat_id,
            role: "system".to_owned(),
            body_md: body,
            context_refs: json!([]),
            citations: json!([]),
            ..AppendChatMessageParams::default()
        },
    )
    .await)?;
    Ok(())
}

/// How many replies personas may hand on since the person last wrote.
fn relay_limit(chat: &ChatSession) -> i32 {
    if chat.relay_limit > 0 {
        chat.relay_limit
    } else {
        MAX_RELAY_TURNS
    }
}

/// The chat's host (when it has one) and its participants, in the order
/// they joined.
async fn chat_persona_ids(
    conn: &mut PgConnection,
    chat: &ChatSession,
) -> Result<Vec<Uuid>, AppError> {
    let rows = qc::chat_participants(conn, &[chat.id]).await.map_err(db)?;
    let mut out: Vec<Uuid> = chat.persona_id.into_iter().collect();
    for r in rows {
        if !out.contains(&r.persona_id) {
            out.push(r.persona_id);
        }
    }
    Ok(out)
}

/// The "Other personas" section of a chat turn's instructions, rendered
/// fresh every turn: who is answering, who else is in the conversation, and
/// how to bring someone in. Empty when the person has a single persona that
/// can't create others, so such chats read as before.
pub async fn group_note(conn: &mut PgConnection, chat: &ChatSession) -> Result<String, AppError> {
    let ps = owner_personas(conn, chat).await?;
    let speaker = chat_speaker_id(chat);
    let (mut can_create, mut can_picture) = (false, false);
    if let Some(p) = speaker.and_then(|id| ps.iter().find(|p| p.id == id)) {
        can_create = p.can_create_personas;
        // avatar_prompt queues a generate_image job, which inline-image harnesses don't use.
        can_picture = p.can_generate_images && !caps_of(&chat.harness).chat_inline_image_gen;
    }
    if ps.len() < 2 && !can_create {
        return Ok(String::new());
    }
    let ids = chat_persona_ids(conn, chat).await?;
    let others_in: Vec<String> = ids
        .iter()
        .filter(|id| Some(**id) != speaker)
        .map(|id| persona_name(&ps, Some(*id)))
        .collect();
    let others: Vec<String> = ps
        .iter()
        .filter(|p| Some(p.id) != speaker && !ids.contains(&p.id))
        .map(|p| p.name.trim().to_owned())
        .collect();
    let mut b = format!(
        "- You are answering this turn as {}.\n",
        persona_name(&ps, speaker)
    );
    if !others_in.is_empty() {
        b.push_str(&format!("- Also in this conversation: {}. Earlier replies may be theirs, not yours: don't take credit for them or treat them as your own words.\n", others_in.join(", ")));
    }
    if !others.is_empty() {
        b.push_str(&format!(
            "- The person's other personas: {}.\n",
            others.join(", ")
        ));
    }
    if !others_in.is_empty() || !others.is_empty() {
        b.push_str("- To bring a persona in, write @ and their name in your reply, only when the person asks for them or their view would clearly help; they answer after you. Don't write @ before a name just to talk about them.\n");
    }
    if can_create {
        b.push_str("- You may propose a new persona with propose_persona when the person asks for one. Nothing is created until they approve it in the chat, and a new persona starts without coding or image permissions.\n");
        if can_picture {
            b.push_str("- Give it a face: pass avatar_prompt, describing a portrait of it, and the image becomes its profile picture and reference likeness once the person approves.\n");
        }
        b.push_str("- Or give it an animated 64×64 SVG character with character_svg instead (read the vesper-persona-character skill first).\n");
    }
    Ok(b)
}

/// Drops the chat's queued personas, keeping its speaker and relay count.
async fn clear_queue(conn: &mut PgConnection, chat: &ChatSession) -> Result<(), AppError> {
    if chat.queued_persona_ids.is_empty() {
        return Ok(());
    }
    one(qc::set_chat_speaker(
        conn,
        &SetChatSpeakerParams {
            id: chat.id,
            speaker_persona_id: chat.speaker_persona_id,
            queued_persona_ids: Vec::new(),
            relay_turns: chat.relay_turns,
            relay_limit: chat.relay_limit,
        },
    )
    .await)?;
    Ok(())
}

impl Service {
    /// Runs in the runner's transaction right after a turn's reply is stored
    /// and the chat went idle (the chat lock is held). Personas the reply
    /// mentions join the queue; the next queued persona then gets its own
    /// turn. `ok` is false when the turn failed or was stopped: the queue is
    /// dropped.
    pub async fn relay_chat(
        &self,
        conn: &mut PgConnection,
        chat_id: Uuid,
        reply: &str,
        ok: bool,
    ) -> Result<(), AppError> {
        let chat = one(qc::lock_chat_session_by_id(&mut *conn, chat_id).await)?;
        if !ok || chat.archived || chat.state == "running" {
            return clear_queue(conn, &chat).await;
        }
        let ps = owner_personas(conn, &chat).await?;
        let from = chat_speaker_id(&chat);
        let mut queue = chat.queued_persona_ids.clone();
        if reply.contains('@') {
            for id in persona_mentions(reply, &ps) {
                if from == Some(id) || queue.contains(&id) {
                    continue;
                }
                join_chat(conn, &chat, id).await?;
                queue.push(id);
            }
        }
        let mut next = None;
        while next.is_none() && !queue.is_empty() {
            let id = queue.remove(0);
            next = ps.iter().find(|p| p.id == id);
        }
        let Some(next) = next else {
            return clear_queue(conn, &chat).await;
        };
        let limit = relay_limit(&chat);
        if chat.relay_turns >= limit {
            clear_queue(conn, &chat).await?;
            return system_message(conn, chat.id, format!("Paused the hand-off to {} after {limit} replies in a row. Mention @{} to continue, or say how many more replies they may take (\"talk up to 25 messages\").", next.name, next.name)).await;
        }
        let from_name = persona_name(&ps, from);
        let chat = one(qc::set_chat_speaker(
            &mut *conn,
            &SetChatSpeakerParams {
                id: chat.id,
                speaker_persona_id: Some(next.id),
                queued_persona_ids: queue,
                relay_turns: chat.relay_turns + 1,
                relay_limit: chat.relay_limit,
            },
        )
        .await)?;
        let body = format!(
            "(Vesper: {from_name} brought you into the conversation in their last reply. Answer as {}: pick up from there and add what you can, without repeating what has been said.)",
            next.name.trim()
        );
        self.start_chat_turn(
            conn,
            chat,
            &body,
            "medium",
            true,
            0,
            0,
            ChatTurnOptions::default(),
        )
        .await?;
        Ok(())
    }
}

/// What propose_persona asks for: a voice, and optionally a picture
/// (`avatar_prompt`) or an animated SVG character (`character_svg`).
#[derive(Debug, Clone, Default)]
pub struct PersonaProposalInput {
    pub name: String,
    pub tone: String,
    pub color: String,
    pub instructions: String,
    pub reason: String,
    pub avatar_prompt: String,
    pub character_svg: String,
    pub suggest_followups: Option<bool>,
}

/// Where a proposed persona's picture stands.
pub const PROPOSAL_AVATAR_PENDING: &str = "pending";
pub const PROPOSAL_AVATAR_READY: &str = "ready";
pub const PROPOSAL_AVATAR_FAILED: &str = "failed";

/// The picture of each proposal that asked for one, by proposal id.
/// Proposals without a picture are absent.
pub async fn persona_proposal_avatars(
    conn: &mut PgConnection,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, PersonaProposalAvatarsRow>, AppError> {
    let rows = qc::persona_proposal_avatars(conn, ids).await.map_err(db)?;
    Ok(rows.into_iter().map(|r| (r.proposal_id, r)).collect())
}

/// Reconciles a child thread's `coordinator_state` with its live pending
/// approval count (Go `SyncCoordinatorChildState`, `coordinator.go`, which
/// isn't ported yet). Call inside any transaction that changes a chat's
/// proposals or approvals.
async fn sync_coordinator_child_state(
    conn: &mut PgConnection,
    chat_id: Uuid,
) -> Result<(), AppError> {
    let Some(chat) = qc::lock_chat_session_by_id(&mut *conn, chat_id)
        .await
        .map_err(db)?
    else {
        return Ok(());
    };
    if chat.parent_coordinator_chat_id.is_none() {
        return Ok(());
    }
    let cur = chat.coordinator_state.clone().unwrap_or_default();
    if cur == super::chat::COORDINATOR_STATE_PAUSED_BUDGET {
        return Ok(());
    }
    let pending = one(count_pending_chat_approvals(&mut *conn, Some(chat.id)).await)?;
    let next = if pending > 0 {
        "waiting_on_you"
    } else if cur == "waiting_on_you" {
        if chat.state == "running" {
            "working"
        } else {
            "ready_for_review"
        }
    } else {
        return Ok(());
    };
    if next == cur {
        return Ok(());
    }
    one(update_chat_session_coordinator_state(
        conn,
        &UpdateChatSessionCoordinatorStateParams {
            id: chat.id,
            coordinator_state: Some(next.to_owned()),
            ..UpdateChatSessionCoordinatorStateParams::default()
        },
    )
    .await)?;
    Ok(())
}

/// The chat when `user` created it; anyone else's reads as not found.
pub(super) async fn read_own_chat(
    conn: &mut PgConnection,
    ws: Uuid,
    user: Uuid,
    id: Uuid,
) -> Result<ChatSession, AppError> {
    match qc::get_chat_session(conn, id, ws).await.map_err(db)? {
        Some(chat) if chat.created_by == user => Ok(chat),
        _ => Err(AppError::not_found()),
    }
}

/// A decided persona proposal and, when an approval came with a picture,
/// the generated image to make the new persona's avatar from.
#[derive(Debug, Clone)]
pub struct PersonaDecision {
    pub proposal: PersonaProposal,
    pub avatar: Option<ChatAttachment>,
}

/// A decided character proposal; `old_avatar_key` is a replaced avatar blob
/// the caller should remove after commit.
#[derive(Debug, Clone)]
pub struct PersonaCharacterDecision {
    pub proposal: PersonaCharacterProposal,
    pub target: Persona,
    pub old_avatar_key: Option<String>,
}

impl Service {
    /// Records a persona the chat's current speaker wants to create. Only a
    /// persona with `can_create_personas` may propose, read fresh so turning
    /// it off applies at once; the person approves or declines it from the
    /// chat ([`Service::decide_persona_proposal`]). Nothing is created until
    /// then. An `avatar_prompt` queues an image job with the proposal in Go;
    /// that needs `chat_images.go`, which isn't ported, so it is refused
    /// after the same checks.
    pub async fn propose_persona(
        &self,
        ws: Uuid,
        run_id: Uuid,
        input: PersonaProposalInput,
    ) -> Result<PersonaProposal, AppError> {
        let d = check_draft(Draft {
            name: input.name.clone(),
            tone: input.tone.clone(),
            color: input.color.clone(),
            instructions: input.instructions.clone(),
        })?;
        let reason = input.reason.trim().to_owned();
        if reason.chars().count() > MAX_PROPOSAL_REASON_RUNES {
            return Err(AppError::invalid(
                "reason",
                format!("must be at most {MAX_PROPOSAL_REASON_RUNES} characters"),
            ));
        }
        let has_prompt = !input.avatar_prompt.trim().is_empty();
        let has_char = !input.character_svg.trim().is_empty();
        if has_prompt && has_char {
            return Err(AppError::invalid(
                "character_svg",
                "provide either avatar_prompt or character_svg, not both",
            ));
        }
        let char_svg = if has_char {
            Some(check_character_svg(&input.character_svg)?)
        } else {
            None
        };
        if has_prompt {
            self.prepare_proposal_avatar(ws, run_id).await?;
        }
        let mut tx = self.pool.begin().await.map_err(db)?;
        let run = one(q::get_run(&mut *tx, run_id, ws).await)?;
        if !is_chat_purpose(&run.purpose) || run.state != "running" {
            return Err(AppError::conflict(
                "propose_persona only works while you are answering a message in a chat",
            ));
        }
        let Some(found) = qc::chat_session_for_run(&mut *tx, Some(run.id))
            .await
            .map_err(db)?
        else {
            return Err(AppError::conflict(
                "this chat run is no longer attached to a chat",
            ));
        };
        let chat = one(qc::lock_chat_session(&mut *tx, found.id, ws).await)?;
        let Some(speaker) = chat_speaker_id(&chat) else {
            return Err(AppError::conflict(
                "The built-in Assistant can't create personas; tell the person to enable it for a persona in Manage personas.",
            ));
        };
        let p = match get_persona(&mut *tx, speaker, ws, chat.created_by)
            .await
            .map_err(db)?
        {
            Some(p) if p.can_create_personas => p,
            _ => {
                return Err(AppError::conflict(
                    "This persona can't create personas; tell the person it isn't enabled in Manage personas.",
                ));
            }
        };
        let n = one(qc::count_pending_persona_proposals(&mut *tx, chat.id).await)?;
        if n >= MAX_PENDING_PERSONA_PROPOSALS {
            return Err(AppError::conflict(format!(
                "{n} proposals are already waiting for the person; ask them to decide those first."
            )));
        }
        if persona_name_taken(&mut *tx, ws, chat.created_by, &d.name, None)
            .await
            .map_err(db)?
        {
            return Err(AppError::invalid(
                "name",
                "the person already has a persona with this name; pick another",
            ));
        }
        let out = one(qc::create_persona_proposal(
            &mut *tx,
            &CreatePersonaProposalParams {
                chat_id: chat.id,
                run_id: Some(run.id),
                proposed_by: Some(p.id),
                name: d.name,
                tone: d.tone,
                color: d.color,
                custom_instructions: d.instructions,
                reason,
                avatar_job_id: None,
                character_svg: char_svg,
                suggest_followups: input.suggest_followups,
            },
        )
        .await)?;
        one(qc::bump_chat_revision(&mut *tx, chat.id).await)?;
        sync_coordinator_child_state(&mut tx, chat.id).await?;
        tx.commit().await.map_err(db)?;
        Ok(out)
    }

    /// Checks an `avatar_prompt` like a generate_image call, with errors that
    /// name the field the persona should drop. Go then prepares the image
    /// request (`prepareChatImage`, `chat_images.go`), which isn't ported:
    /// this refuses the prompt.
    async fn prepare_proposal_avatar(&self, ws: Uuid, run_id: Uuid) -> Result<(), AppError> {
        let run = one(q::get_run(&self.pool, run_id, ws).await)?;
        // Harnesses with inline image generation make images into their outbox without a job to tie to the proposal.
        if caps_of(&run.harness).chat_inline_image_gen {
            return Err(AppError::conflict(
                "avatar_prompt isn't available in a Codex chat. Propose the persona without it; the person can give it a picture in Manage personas.",
            ));
        }
        Err(AppError::internal(
            "avatar_prompt needs prepareChatImage (chat_images.go), which isn't ported yet",
        ))
    }

    /// A chat's proposals, oldest first.
    pub async fn list_persona_proposals(
        &self,
        ws: Uuid,
        user: Uuid,
        chat_id: Uuid,
    ) -> Result<Vec<PersonaProposal>, AppError> {
        let mut conn = self.pool.acquire().await.map_err(db)?;
        let chat = read_own_chat(&mut conn, ws, user, chat_id).await?;
        qc::list_persona_proposals(&mut *conn, chat.id)
            .await
            .map_err(db)
    }

    /// Approves or declines a pending proposal. Approving creates the persona
    /// (voice only: every capability off), adds it to the chat and, when the
    /// chat is idle, lets it introduce itself. A proposal whose picture is
    /// still being made can't be approved yet; a ready picture becomes the
    /// persona's reference likeness in the Library, and is returned for the
    /// caller to store as its avatar, which needs blob I/O outside this
    /// transaction.
    pub async fn decide_persona_proposal(
        &self,
        ws: Uuid,
        user: Uuid,
        chat_id: Uuid,
        id: Uuid,
        approve: bool,
    ) -> Result<PersonaDecision, AppError> {
        let o = Owner {
            workspace_id: ws,
            user_id: user,
        };
        let mut tx = self.pool.begin().await.map_err(db)?;
        // The owner's persona lock before the chat lock, the order a persona
        // delete takes them in.
        lock_owner(&mut tx, o).await?;
        let chat = lock_chat(&mut tx, ws, user, chat_id).await?;
        let Some(prop) = qc::lock_persona_proposal(&mut *tx, id, chat.id)
            .await
            .map_err(db)?
        else {
            return Err(AppError::not_found());
        };
        if prop.state != "pending" {
            return Err(AppError::conflict(format!(
                "this proposal was already {}",
                prop.state
            )));
        }
        let ps = owner_personas(&mut tx, &chat).await?;
        let by = prop
            .proposed_by
            .map_or_else(|| "A persona".to_owned(), |p| persona_name(&ps, Some(p)));
        if !approve {
            let proposal =
                one(qc::decide_persona_proposal(&mut *tx, "declined", None, prop.id).await)?;
            system_message(
                &mut tx,
                chat.id,
                format!("You declined {by}'s proposed persona {}.", prop.name),
            )
            .await?;
            one(qc::bump_chat_revision(&mut *tx, chat.id).await)?;
            sync_coordinator_child_state(&mut tx, chat.id).await?;
            tx.commit().await.map_err(db)?;
            return Ok(PersonaDecision {
                proposal,
                avatar: None,
            });
        }
        let avatars = persona_proposal_avatars(&mut tx, &[prop.id]).await?;
        let avatar = avatars.get(&prop.id);
        if avatar.is_some_and(|a| a.avatar_state == PROPOSAL_AVATAR_PENDING) {
            return Err(AppError::conflict(format!(
                "{}'s picture is still being made; approve again in a moment, or decline.",
                prop.name
            )));
        }
        let created = create_locked(
            &mut tx,
            o,
            &NewInput {
                name: prop.name.clone(),
                tone: Some(prop.tone.clone()),
                color: Some(prop.color.clone()),
                instructions: Some(prop.custom_instructions.clone()),
                character_svg: prop.character_svg.clone(),
                suggest_followups: Some(prop.suggest_followups),
                ..NewInput::default()
            },
        )
        .await?;
        let mut picture = None;
        if let Some(attachment) = avatar.and_then(|a| a.attachment_id) {
            picture = use_as_persona_reference(&mut tx, o, attachment, created.id).await?;
        }
        join_chat(&mut tx, &chat, created.id).await?;
        let proposal =
            one(
                qc::decide_persona_proposal(&mut *tx, "approved", Some(created.id), prop.id).await,
            )?;
        system_message(
            &mut tx,
            chat.id,
            format!(
                "You approved {}, proposed by {by}. They joined the conversation.",
                created.name
            ),
        )
        .await?;
        let chat = one(qc::bump_chat_revision(&mut *tx, chat.id).await)?;
        sync_coordinator_child_state(&mut tx, chat.id).await?;
        self.introduce(&mut tx, chat, &created, &by).await?;
        tx.commit().await.map_err(db)?;
        Ok(PersonaDecision {
            proposal,
            avatar: picture,
        })
    }

    /// Gives a newly approved persona a first turn to say hello, when the
    /// chat can take one now; otherwise it waits to be mentioned.
    async fn introduce(
        &self,
        conn: &mut PgConnection,
        mut chat: ChatSession,
        p: &Persona,
        by: &str,
    ) -> Result<(), AppError> {
        if chat.archived || chat.state == "running" {
            return Ok(());
        }
        if let Some(run_id) = chat.current_run_id {
            let run = one(q::lock_run(&mut *conn, run_id).await)?;
            let ended = TERMINAL.contains(&run.state.as_str());
            if run.state != "waiting" && !ended {
                return Ok(());
            }
            if ended {
                // The segment ended (idle cleanup); the turn starts a fresh one.
                let state = chat.state.clone();
                chat = one(qc::set_chat_run_state(&mut *conn, chat.id, None, &state).await)?;
            }
        }
        let chat = one(qc::set_chat_speaker(
            &mut *conn,
            &SetChatSpeakerParams {
                id: chat.id,
                speaker_persona_id: Some(p.id),
                queued_persona_ids: Vec::new(),
                relay_turns: 0,
                relay_limit: 0,
            },
        )
        .await)?;
        let body = format!(
            "(Vesper: the person just approved you, {}, a new persona {by} proposed. Introduce yourself in a sentence or two, in your own voice, and say how you can help with the conversation so far.)",
            p.name.trim()
        );
        self.start_chat_turn(
            conn,
            chat,
            &body,
            "low",
            true,
            0,
            0,
            ChatTurnOptions::default(),
        )
        .await?;
        Ok(())
    }
}

/// Marks the Library copy of a generated chat image as `persona`'s reference
/// likeness, so the images it makes later keep its face, and returns the
/// attachment. It returns `None` when the person has since deleted the
/// image. A Library copy deleted on its own, or one the person already uses
/// as another reference, is left as it is.
async fn use_as_persona_reference(
    conn: &mut PgConnection,
    o: Owner,
    attachment_id: Uuid,
    persona: Uuid,
) -> Result<Option<ChatAttachment>, AppError> {
    let Some(att) = qc::get_chat_attachment(&mut *conn, attachment_id, o.workspace_id, o.user_id)
        .await
        .map_err(db)?
    else {
        return Ok(None);
    };
    // LockLibraryReferences (library.sql): serializes one person's reference
    // changes, so replacing one never trips the one-per-role unique indexes.
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended('library-references:' || $1::uuid::text || ':' || $2::uuid::text, 0))",
    )
    .bind(o.workspace_id)
    .bind(o.user_id)
    .execute(&mut *conn)
    .await
    .map_err(db)?;
    // LibraryItemByBlobKey (library.sql): the person's Library copy of a
    // generated chat image, which shares the attachment's object.
    let item: Option<(Uuid, Option<String>)> = sqlx::query_as(
        "SELECT id, reference FROM library_items
         WHERE workspace_id = $1 AND user_id = $2 AND blob_key = $3 AND kind = 'image'
         ORDER BY created_at LIMIT 1",
    )
    .bind(o.workspace_id)
    .bind(o.user_id)
    .bind(&att.blob_key)
    .fetch_optional(&mut *conn)
    .await
    .map_err(db)?;
    let Some((item_id, reference)) = item else {
        return Ok(Some(att));
    };
    if reference.is_some() {
        return Ok(Some(att));
    }
    // The persona is new, so it has no reference to unmark first.
    // SetLibraryReference (library.sql).
    sqlx::query_scalar::<_, Uuid>(
        "UPDATE library_items SET reference = 'persona', reference_persona_id = $1
         WHERE id = $2 AND workspace_id = $3 AND user_id = $4 RETURNING id",
    )
    .bind(persona)
    .bind(item_id)
    .bind(o.workspace_id)
    .bind(o.user_id)
    .fetch_one(&mut *conn)
    .await
    .map_err(db)?;
    Ok(Some(att))
}

/// What propose_persona_character submits.
#[derive(Debug, Clone, Default)]
pub struct PersonaCharacterProposalInput {
    pub persona_name: String,
    pub svg: String,
    pub summary: String,
}

fn resolve_character_target(
    ps: &[Persona],
    chat: &ChatSession,
    persona_name: &str,
) -> Result<Persona, AppError> {
    let name = persona_name.trim();
    if !name.is_empty() {
        return ps
            .iter()
            .find(|p| equal_fold(p.name.trim(), name))
            .cloned()
            .ok_or_else(|| {
                AppError::invalid(
                    "persona",
                    format!(
                        "no persona named {}; pick one of your personas",
                        go_quote(name)
                    ),
                )
            });
    }
    if let Some(p) = chat_speaker_id(chat).and_then(|id| ps.iter().find(|p| p.id == id)) {
        return Ok(p.clone());
    }
    if ps.is_empty() {
        return Err(AppError::conflict(
            "there are no personas yet; create or propose a persona first",
        ));
    }
    Err(AppError::invalid(
        "persona",
        "specify which persona this character is for (pass persona)",
    ))
}

impl Service {
    /// Validates and records an animated SVG character proposal for a
    /// persona. Re-proposing for the same target persona supersedes any
    /// earlier pending proposal in the same chat so iterative tweaking keeps
    /// one active preview card.
    pub async fn propose_persona_character(
        &self,
        ws: Uuid,
        run_id: Uuid,
        input: PersonaCharacterProposalInput,
    ) -> Result<(PersonaCharacterProposal, Persona), AppError> {
        let svg = check_character_svg(&input.svg)?;
        let summary = input.summary.trim().to_owned();
        if summary.chars().count() > MAX_PROPOSAL_REASON_RUNES {
            return Err(AppError::invalid(
                "summary",
                format!("must be at most {MAX_PROPOSAL_REASON_RUNES} characters"),
            ));
        }
        let mut tx = self.pool.begin().await.map_err(db)?;
        let run = one(q::get_run(&mut *tx, run_id, ws).await)?;
        if !is_chat_purpose(&run.purpose) || run.state != "running" {
            return Err(AppError::conflict(
                "propose_persona_character only works while you are answering a message in a chat",
            ));
        }
        let Some(found) = qc::chat_session_for_run(&mut *tx, Some(run.id))
            .await
            .map_err(db)?
        else {
            return Err(AppError::conflict(
                "this chat run is no longer attached to a chat",
            ));
        };
        let chat = one(qc::lock_chat_session(&mut *tx, found.id, ws).await)?;
        let ps = owner_personas(&mut tx, &chat).await?;
        let target = resolve_character_target(&ps, &chat, &input.persona_name)?;
        qc::supersede_pending_character_proposals(&mut *tx, chat.id, target.id)
            .await
            .map_err(db)?;
        let n = one(qc::count_pending_persona_character_proposals(&mut *tx, chat.id).await)?;
        if n >= MAX_PENDING_CHARACTER_PROPOSALS {
            return Err(AppError::conflict(format!(
                "{n} character proposals are already waiting for the person; ask them to decide those first."
            )));
        }
        let proposed_by = chat_speaker_id(&chat).filter(|s| ps.iter().any(|p| p.id == *s));
        let out = one(qc::create_persona_character_proposal(
            &mut *tx,
            &CreatePersonaCharacterProposalParams {
                chat_id: chat.id,
                run_id: Some(run.id),
                proposed_by,
                target_persona_id: target.id,
                character_svg: svg,
                summary,
            },
        )
        .await)?;
        one(qc::bump_chat_revision(&mut *tx, chat.id).await)?;
        tx.commit().await.map_err(db)?;
        Ok((out, target))
    }

    /// A chat's character proposals, oldest first.
    pub async fn list_persona_character_proposals(
        &self,
        ws: Uuid,
        user: Uuid,
        chat_id: Uuid,
    ) -> Result<Vec<PersonaCharacterProposal>, AppError> {
        let mut conn = self.pool.acquire().await.map_err(db)?;
        let chat = read_own_chat(&mut conn, ws, user, chat_id).await?;
        qc::list_persona_character_proposals(&mut *conn, chat.id)
            .await
            .map_err(db)
    }

    /// Approves or declines a pending character proposal. Approving updates
    /// the target persona's `character_svg` and notifies its chats; any
    /// replaced avatar blob key is returned for post-commit cleanup.
    pub async fn decide_persona_character_proposal(
        &self,
        ws: Uuid,
        user: Uuid,
        chat_id: Uuid,
        id: Uuid,
        approve: bool,
    ) -> Result<PersonaCharacterDecision, AppError> {
        let o = Owner {
            workspace_id: ws,
            user_id: user,
        };
        let mut tx = self.pool.begin().await.map_err(db)?;
        lock_owner(&mut tx, o).await?;
        let chat = lock_chat(&mut tx, ws, user, chat_id).await?;
        let Some(prop) = qc::lock_persona_character_proposal(&mut *tx, id, chat.id)
            .await
            .map_err(db)?
        else {
            return Err(AppError::not_found());
        };
        if prop.state != "pending" {
            return Err(AppError::conflict(format!(
                "this character proposal was already {}",
                prop.state
            )));
        }
        let Some(target) = get_persona(&mut *tx, prop.target_persona_id, ws, user)
            .await
            .map_err(db)?
        else {
            return Err(AppError::conflict("that persona no longer exists"));
        };
        if !approve {
            let proposal =
                one(qc::decide_persona_character_proposal(&mut *tx, "declined", prop.id).await)?;
            system_message(
                &mut tx,
                chat.id,
                format!(
                    "You declined the proposed animated character for {}.",
                    target.name
                ),
            )
            .await?;
            one(qc::bump_chat_revision(&mut *tx, chat.id).await)?;
            sync_coordinator_child_state(&mut tx, chat.id).await?;
            tx.commit().await.map_err(db)?;
            return Ok(PersonaCharacterDecision {
                proposal,
                target,
                old_avatar_key: None,
            });
        }
        let proposal =
            one(qc::decide_persona_character_proposal(&mut *tx, "approved", prop.id).await)?;
        let old_avatar_key = target.avatar_key.clone();
        let updated = one(set_persona_character(
            &mut *tx,
            &SetPersonaCharacterParams {
                id: target.id,
                workspace_id: ws,
                user_id: user,
                character_svg: prop.character_svg.clone(),
                set_avatar: true,
                avatar_key: None,
                avatar_content_type: None,
            },
        )
        .await)?;
        notify_chats(&mut tx, target.id).await?;
        system_message(
            &mut tx,
            chat.id,
            format!("You updated {}'s animated character.", target.name),
        )
        .await?;
        one(qc::bump_chat_revision(&mut *tx, chat.id).await)?;
        tx.commit().await.map_err(db)?;
        Ok(PersonaCharacterDecision {
            proposal,
            target: updated,
            old_avatar_key,
        })
    }

    /// Joins one of the caller's personas to the chat as a guest.
    pub async fn add_chat_participant(
        &self,
        ws: Uuid,
        user: Uuid,
        chat_id: Uuid,
        persona_id: Uuid,
    ) -> Result<ChatSession, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let chat = lock_chat(&mut tx, ws, user, chat_id).await?;
        if chat.archived {
            return Err(AppError::conflict("the chat is archived"));
        }
        key_share_persona(&mut tx, ws, user, persona_id).await?;
        join_chat(&mut tx, &chat, persona_id).await?;
        let out = one(qc::bump_chat_revision(&mut *tx, chat.id).await)?;
        tx.commit().await.map_err(db)?;
        Ok(out)
    }

    /// Removes a guest persona from the chat. The host persona cannot be
    /// removed. If the removed guest was the active speaker, the speaker
    /// falls back to the host.
    pub async fn remove_chat_participant(
        &self,
        ws: Uuid,
        user: Uuid,
        chat_id: Uuid,
        persona_id: Uuid,
    ) -> Result<ChatSession, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let chat = lock_chat(&mut tx, ws, user, chat_id).await?;
        if chat.archived {
            return Err(AppError::conflict("the chat is archived"));
        }
        if chat.persona_id == Some(persona_id) {
            return Err(AppError::conflict("cannot remove the chat's host persona"));
        }
        qc::remove_chat_participant(&mut *tx, chat.id, persona_id)
            .await
            .map_err(db)?;
        let speaker_changed = chat.speaker_persona_id == Some(persona_id);
        let next_speaker = if speaker_changed {
            chat.persona_id
        } else {
            chat.speaker_persona_id
        };
        let next_queue: Vec<Uuid> = chat
            .queued_persona_ids
            .iter()
            .copied()
            .filter(|id| *id != persona_id)
            .collect();
        if speaker_changed || next_queue.len() != chat.queued_persona_ids.len() {
            one(qc::set_chat_speaker(
                &mut *tx,
                &SetChatSpeakerParams {
                    id: chat.id,
                    speaker_persona_id: next_speaker,
                    queued_persona_ids: next_queue,
                    relay_turns: chat.relay_turns,
                    relay_limit: chat.relay_limit,
                },
            )
            .await)?;
        }
        let out = one(qc::bump_chat_revision(&mut *tx, chat.id).await)?;
        tx.commit().await.map_err(db)?;
        Ok(out)
    }

    /// Changes which persona answers the next message without an explicit
    /// `@mention`. `None` resets to the chat's host persona.
    pub async fn set_chat_default_speaker(
        &self,
        ws: Uuid,
        user: Uuid,
        chat_id: Uuid,
        persona_id: Option<Uuid>,
    ) -> Result<ChatSession, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let chat = lock_chat(&mut tx, ws, user, chat_id).await?;
        if chat.archived {
            return Err(AppError::conflict("the chat is archived"));
        }
        let target = match persona_id {
            Some(id) => {
                key_share_persona(&mut tx, ws, user, id).await?;
                join_chat(&mut tx, &chat, id).await?;
                Some(id)
            }
            None => chat.persona_id,
        };
        one(qc::set_chat_speaker(
            &mut *tx,
            &SetChatSpeakerParams {
                id: chat.id,
                speaker_persona_id: target,
                queued_persona_ids: chat.queued_persona_ids.clone(),
                relay_turns: chat.relay_turns,
                relay_limit: chat.relay_limit,
            },
        )
        .await)?;
        let out = one(qc::bump_chat_revision(&mut *tx, chat.id).await)?;
        tx.commit().await.map_err(db)?;
        Ok(out)
    }
}

/// Checks that one of the person's personas exists and holds it until the
/// transaction ends, so a concurrent delete waits (`KeySharePersona`,
/// `personas.sql`). A persona that isn't theirs is not found.
async fn key_share_persona(
    conn: &mut PgConnection,
    ws: Uuid,
    user: Uuid,
    id: Uuid,
) -> Result<(), AppError> {
    let held: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM personas WHERE id = $1 AND workspace_id = $2 AND user_id = $3 FOR KEY SHARE",
    )
    .bind(id)
    .bind(ws)
    .bind(user)
    .fetch_optional(conn)
    .await
    .map_err(db)?;
    held.map(|_| ()).ok_or_else(AppError::not_found)
}

#[cfg(test)]
#[path = "chat_personas_tests.rs"]
mod tests;
