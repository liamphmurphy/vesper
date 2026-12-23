//! Before a person's message starts a turn, a set of cheap rules judge it
//! against the recent conversation. A rule can change the turn's effort or
//! add a hidden note for the persona; every firing is logged as a
//! `chat_classified` lifecycle event, so its hit rate can be read back.
//! Notes carry fixed text only, never the person's words.
//! The classified-turn wrappers fold into
//! [`Service::start_classified_chat_turn`].

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::json;
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;

use super::chat::{ChatCaps, ChatTurnOptions, chat_caps};
use super::chat_personas::{
    chat_request_text, chat_speaker_id, owner_personas, persona_mentions, persona_name,
};
use crate::chatmodels::{auto_level, mentions_code};
use crate::runs::{Service, event};
use crate::store::chat::list_recent_chat_messages;
use crate::store::models::{ChatSession, Run, RunTurn};
use crate::store::runs::{mark_turn_spoken, set_turn_effort_reasons};

/// How far back the rules look.
const CLASSIFIER_HISTORY: i32 = 12;
const CLASSIFIER_ROW_CHARS: i32 = 4000;
/// The length of a reply worth inheriting effort from.
const SUBSTANTIAL_REPLY: usize = 1500;
/// The longest message treated as a bare go-ahead.
const CONFIRMATION_WORDS: usize = 8;
const MENTION_STREAK: usize = 2;

const AUTO_LEVELS: [&str; 4] = ["low", "medium", "high", "xhigh"];

/// Rule regexps; their `\b` and `\S` are ASCII, spelled out here.
macro_rules! static_regex {
    ($name:ident, $re:expr) => {
        #[allow(clippy::expect_used)]
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($re).expect("static regex"));
    };
}
static_regex!(
    CONFIRMATION,
    r"^(yes|yep|yeah|yup|sure|ok|okay|go ahead|do it|ship it|sounds good|lgtm|please do|proceed|let'?s (do it|go))(?-u:\b)"
);
static_regex!(
    CHOICES_FENCE,
    r"(?m)^ {0,3}(`{3,}|~{3,})[ \t]*choices(?-u:\b)"
);
static_regex!(
    RETRY,
    r"(?-u:\b)(try again|redo (it|that)|that'?s (wrong|not right|incorrect)|(doesn'?t|didn'?t) work|still (broken|wrong|failing)|think harder|look again|you missed|not what i)(?-u:\b)"
);
static_regex!(
    CORRECTION,
    r"^(no|nope|wait|stop|actually|hold on|not that)(?-u:\b)|(?-u:\b)instead(?-u:\b)"
);
static_regex!(
    REPO_ASK,
    r"(?-u:\b)(repo|repository|codebase|branch|pull request|merged|latest changes|the code)(?-u:\b)"
);
static_regex!(
    IMAGE_ASK,
    r"(?-u:\b)(draw|generate|make|create|paint)(?-u:\b).{0,30}(?-u:\b)(image|picture|photo|illustration|portrait)(?-u:\b)"
);
static_regex!(
    CODE_ASK,
    r"(?-u:\b)(fix|implement|refactor|commit|push|open a (pr|pull request))(?-u:\b)"
);
static_regex!(
    MEMORY_ASK,
    r"(?-u:\b)(remember (that|this|to)|i told you|like i said|as i (said|mentioned)|i (always|never) (want|prefer|like))(?-u:\b)"
);
static_regex!(
    MEMORY_NOT,
    r"(?-u:\b)(don'?t|do not|do you|can'?t|cannot) remember(?-u:\b)"
);
static_regex!(LINK, r"https?://[^\t\n\f\r ]+");

/// A published workflow the rules may point at.
#[derive(Clone, Debug, sqlx::FromRow)]
struct PublishedWorkflow {
    id: Uuid,
    name: String,
}

/// What the rules judge a message by.
#[derive(Clone, Debug, Default)]
struct TurnSignals {
    body: String,
    interrupted: bool,
    edited: bool,
    prev_user: String,
    prev_assistant: String,
    caps: ChatCaps,
    /// Another persona the person keeps bringing in, if any.
    repeat_mention: String,
    /// The person's published workflows.
    workflows: Vec<PublishedWorkflow>,
}

/// The rules' verdict on one message.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct TurnDecision {
    pub(super) level: String,
    notes: Vec<String>,
    pub(super) fired: Vec<String>,
}

/// The rules that raise a turn's effort level.
const LEVEL_RULES: [&str; 2] = ["confirmation", "effort_mismatch"];

/// The automatic effort for a turn said out loud: the person is waiting in
/// silence, so a quick answer beats a deliberate one.
const VOICE_LEVEL: &str = "low";

/// Asks for a reply that sounds right read aloud.
const SPOKEN_REPLY_NOTE: &str = "the person said this out loud in Live Voice and will hear your reply spoken. Answer the way you'd talk: one to three short sentences, with no Markdown, lists, tables, code or links unless they ask for them. If it needs real work, say in a sentence what you'll do, then do it.";

impl TurnDecision {
    fn fire(&mut self, name: &str, note: &str) {
        self.fired.push(name.to_owned());
        if !note.is_empty() {
            self.notes.push(note.to_owned());
        }
    }

    /// The fired rules that raised the turn's level.
    fn effort_reasons(&self) -> Vec<String> {
        self.fired
            .iter()
            .filter(|f| LEVEL_RULES.contains(&f.as_str()))
            .cloned()
            .collect()
    }

    /// Shapes the turn for Live Voice: the quickest automatic effort, which
    /// overrides any rule that raised it (a chat's chosen effort still
    /// wins), and a note to answer briefly.
    fn spoken(&mut self) {
        self.level = VOICE_LEVEL.to_owned();
        self.fired.retain(|f| !LEVEL_RULES.contains(&f.as_str()));
        self.fire("live_voice", SPOKEN_REPLY_NOTE);
    }

    /// The turn's prompt with the decision's notes after it, at the end so a
    /// note never disturbs the cached prefix.
    fn prompt(&self, prompt: &str) -> String {
        let mut out = prompt.to_owned();
        for n in &self.notes {
            out.push_str("\n\n(Vesper: ");
            out.push_str(n);
            out.push(')');
        }
        out
    }
}

/// The index of `l` in the auto levels: -1 when not a level.
fn level_index(l: &str) -> i64 {
    AUTO_LEVELS
        .iter()
        .position(|x| *x == l)
        .map_or(-1, |i| i as i64)
}

fn higher_level(a: &str, b: &str) -> String {
    if level_index(b) > level_index(a) {
        b.to_owned()
    } else {
        a.to_owned()
    }
}

fn step_level(level: &str) -> String {
    let i = (level_index(level) + 1).min(AUTO_LEVELS.len() as i64 - 1);
    AUTO_LEVELS[usize::try_from(i).unwrap_or(0)].to_owned()
}

/// Applies the rules. It is pure; [`classify_chat_turn`] gathers the signals.
fn classify_turn(mut s: TurnSignals) -> TurnDecision {
    s.body = chat_request_text(&s.body).to_owned();
    s.prev_user = chat_request_text(&s.prev_user).to_owned();
    let t = s.body.trim().to_lowercase();
    let words = t.split_whitespace().count();
    let level = auto_level(&s.body);
    let mut d = TurnDecision {
        level: level.to_owned(),
        ..TurnDecision::default()
    };
    let had_reply = !s.prev_assistant.is_empty();
    let code = mentions_code(&t) || REPO_ASK.is_match(&t);

    // A go-ahead carries the weight of what it approves.
    if had_reply
        && words <= CONFIRMATION_WORDS
        && (CONFIRMATION.is_match(&t) || CHOICES_FENCE.is_match(&s.prev_assistant))
    {
        let mut inherited = higher_level(level, auto_level(&s.prev_user));
        if s.prev_assistant.len() >= SUBSTANTIAL_REPLY {
            inherited = higher_level(&inherited, "high");
        }
        if inherited != level {
            d.level = inherited;
            d.fire("confirmation", "");
        }
    }
    if (had_reply && RETRY.is_match(&t)) || s.edited {
        d.level = step_level(&higher_level(&d.level, auto_level(&s.prev_user)));
        d.fire("effort_mismatch", "");
    }
    if s.interrupted && CORRECTION.is_match(&t) {
        d.fire("course_correction", "The person stopped your last reply to correct it. Re-read what they asked before continuing, and don't resume the stopped approach unless it still fits.");
    }
    if s.caps.repo_coding() && code {
        d.fire("needs_code", "This message looks like it depends on the repository. Fetch the latest and read the relevant code before answering; don't rely on what you remember of it.");
    }
    if !s.repeat_mention.is_empty() {
        d.fire(
            "persona_fit",
            &format!(
                "In this conversation the person keeps bringing in {}. If this message suits them better, suggest it in a sentence, naming them without the @ sign.",
                s.repeat_mention
            ),
        );
    }
    if IMAGE_ASK.is_match(&t) && !s.caps.images {
        d.fire("capability_mismatch", "This message seems to ask for a generated image, which you aren't allowed to make. Say so, and that image generation can be enabled in the persona's settings, instead of attempting it.");
    } else if s.caps.code_needs_space() && CODE_ASK.is_match(&t) && code {
        d.fire("capability_mismatch", "This message seems to ask for changes to code. Code work happens in a Space, not in Chat: say so briefly and offer to move this chat with propose_chat_move instead of attempting it.");
    } else if !s.caps.coding() && CODE_ASK.is_match(&t) && code {
        d.fire("capability_mismatch", "This message seems to ask for changes to code, which you can't make in this chat. Say so, and that it needs a persona allowed to write code, instead of attempting it.");
    }
    if let Some(w) = s.workflows.iter().find(|w| names_workflow(&t, &w.name)) {
        d.fire(
            "workflow_match",
            &format!(
                "This message names the published workflow {}. Offer it with a workflow-run card unless the person is only asking about it.",
                w.id
            ),
        );
    }
    if MEMORY_ASK.is_match(&t) && !MEMORY_NOT.is_match(&t) {
        d.fire("memory_worthy", "This message may state something durable or refer to something said before. Check memory if it refers back, and save it if it's a lasting preference or fact, unless it's sensitive.");
    }
    if LINK.is_match(&s.body) {
        d.fire("has_link", "The person included a link. Open it, or read its transcript if it's a video, before answering about it.");
    }
    d
}

/// Whether lowered `text` refers to a workflow by name. A one-word name must
/// sit beside the word "workflow": a workflow called "test" shouldn't match
/// every message about tests.
fn names_workflow(text: &str, name: &str) -> bool {
    let name = name.trim().to_lowercase();
    if name.is_empty() {
        return false;
    }
    let q = regex::escape(&name);
    let b = r"(?-u:\b)";
    let pattern = if name.contains(' ') {
        format!("{b}{q}{b}")
    } else {
        format!("{b}{q} workflow{b}|{b}workflow (called |named )?{q}{b}")
    };
    Regex::new(&pattern).is_ok_and(|re| re.is_match(text))
}

/// Gathers the signals for a person's message and judges it. The message
/// itself may already be stored (an edit, or an interruption that waited).
/// The caller holds the chat lock and has set the speaker.
async fn classify_chat_turn(
    conn: &mut PgConnection,
    chat: &ChatSession,
    body: &str,
    interrupted: bool,
    edited: bool,
) -> Result<TurnDecision, AppError> {
    let mut s = TurnSignals {
        body: body.to_owned(),
        interrupted,
        edited,
        ..TurnSignals::default()
    };
    let mut rows = list_recent_chat_messages(
        &mut *conn,
        CLASSIFIER_ROW_CHARS,
        chat.id,
        CLASSIFIER_HISTORY,
    )
    .await
    .map_err(AppError::internal)?;
    if rows
        .first()
        .is_some_and(|r| r.role == "user" && body.starts_with(&r.body_md))
    {
        rows.remove(0);
    }
    let mut earlier = Vec::new();
    for r in &rows {
        if r.role == "user" {
            if s.prev_user.is_empty() {
                s.prev_user = r.body_md.clone();
            }
            earlier.push(r.body_md.as_str());
        } else if s.prev_assistant.is_empty() && s.prev_user.is_empty() {
            s.prev_assistant = r.body_md.clone();
        }
    }
    s.caps = chat_caps(conn, chat).await?;
    s.workflows = sqlx::query_as(
        // ListPublishedWorkflows (workflows.sql), the columns the rules read.
        "SELECT id, name FROM workflows WHERE workspace_id = $1 AND user_id = $2 AND published IS NOT NULL ORDER BY name, id LIMIT 30",
    )
    .bind(chat.workspace_id)
    .bind(chat.created_by)
    .fetch_all(&mut *conn)
    .await
    .map_err(AppError::internal)?;
    if !body.contains('@') && earlier.iter().any(|b| b.contains('@')) {
        let ps = owner_personas(conn, chat).await?;
        let speaker = chat_speaker_id(chat);
        let mut counts: HashMap<String, usize> = HashMap::new();
        for b in &earlier {
            for id in persona_mentions(b, &ps) {
                if speaker != Some(id) {
                    *counts.entry(persona_name(&ps, Some(id))).or_default() += 1;
                }
            }
        }
        if let Some(p) = ps
            .iter()
            .find(|p| counts.get(p.name.trim()).copied().unwrap_or(0) >= MENTION_STREAK)
        {
            s.repeat_mention = p.name.trim().to_owned();
        }
    }
    Ok(classify_turn(s))
}

impl Service {
    /// Starts the turn for a person's message under the rules' verdict and
    /// logs what fired.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn start_classified_chat_turn(
        &self,
        conn: &mut PgConnection,
        chat: ChatSession,
        prompt: &str,
        body: &str,
        interrupted: bool,
        edited: bool,
        voice: bool,
        handoff_chars: usize,
        auto_rollover_default: i64,
        opts: ChatTurnOptions,
    ) -> Result<(ChatSession, Run, RunTurn), AppError> {
        let mut d = classify_chat_turn(conn, &chat, body, interrupted, edited).await?;
        if voice {
            d.spoken();
        }
        let (chat, run, mut turn) = self
            .start_chat_turn(
                conn,
                chat,
                &d.prompt(prompt),
                &d.level,
                false,
                handoff_chars,
                auto_rollover_default,
                opts,
            )
            .await?;
        if voice {
            mark_turn_spoken(&mut *conn, turn.id)
                .await
                .map_err(AppError::internal)?;
            turn.spoken = true;
        }
        if d.fired.is_empty() {
            return Ok((chat, run, turn));
        }
        // A chosen effort ignores the level, so only an automatic turn has
        // reasons to show.
        let reasons = d.effort_reasons();
        if chat.effort.is_empty() && !reasons.is_empty() {
            set_turn_effort_reasons(&mut *conn, turn.id, &reasons)
                .await
                .map_err(AppError::internal)?;
            turn.effort_reasons = reasons;
        }
        event(
            conn,
            run.id,
            "lifecycle",
            json!({"state": "chat_classified", "fired": d.fired, "level": d.level, "chat_effort": chat.effort}),
        )
        .await
        .map_err(AppError::internal)?;
        Ok((chat, run, turn))
    }
}

#[cfg(test)]
#[path = "chat_classifiers_tests.rs"]
mod tests;
