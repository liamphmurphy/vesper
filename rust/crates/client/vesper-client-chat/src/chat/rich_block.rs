//! Rich reply blocks: kind classification, display metadata, the parsed block every shell draws,
//! and Knowledge path sanitization (`RichBlocks/ChatRichBlock.swift`).

use vesper_client_rich_blocks::RbError;
use vesper_client_rich_blocks::engineering::{
    RbChangeset, RbCodeTour, RbCron, RbFlame, RbLogs, RbRun, RbStacktrace, parse_rb_changeset,
    parse_rb_code_tour, parse_rb_cron, parse_rb_flame, parse_rb_logs, parse_rb_run,
    parse_rb_stacktrace,
};
use vesper_client_rich_blocks::interactive::ask::{RbAsk, parse_rb_ask};
use vesper_client_rich_blocks::interactive::briefing::{RbBriefing, parse_rb_briefing};
use vesper_client_rich_blocks::interactive::itinerary::{RbItinerary, parse_rb_itinerary};
use vesper_client_rich_blocks::interactive::quiz::{RbQuiz, parse_rb_quiz};
use vesper_client_rich_blocks::interactive::recipe::{RbRecipe, parse_rb_recipe};
use vesper_client_rich_blocks::interactive::week::{RbWeek, parse_rb_week};
use vesper_client_rich_blocks::interactive::workout::{RbWorkout, parse_rb_workout};
use vesper_client_rich_blocks::planning::{
    RbAnnotate, RbDecision, RbEstimate, RbGauge, RbPalette, RbPositions, parse_rb_annotate,
    parse_rb_decision, parse_rb_estimate, parse_rb_gauge, parse_rb_palette, parse_rb_positions,
};
use vesper_client_rich_blocks::tabletop::{
    RbHandout, RbInitiative, RbScene, RbStatblock, parse_rb_handout, parse_rb_initiative,
    parse_rb_scene, parse_rb_statblock,
};

pub const MAX_KNOWLEDGE_SEGMENTS: usize = 9;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum CcChatRichBlockKind {
    Run,
    Stacktrace,
    Changeset,
    Flame,
    Logs,
    Cron,
    CodeTour,
    Estimate,
    Decision,
    Positions,
    Palette,
    Gauge,
    Annotate,
    Ask,
    Quiz,
    Week,
    Workout,
    Recipe,
    Itinerary,
    Briefing,
    Statblock,
    Initiative,
    Handout,
    Scene,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatRichBlockMeta {
    pub display_name: String,
    pub symbol: String,
    pub placeholder_label: String,
    pub status_scene_raw: String,
    pub status_phrase: String,
}

#[uniffi::export]
pub fn cc_chat_rich_block_classify(info: Option<String>) -> Option<CcChatRichBlockKind> {
    let first = info?.split_whitespace().next()?.to_ascii_lowercase();
    match first.as_str() {
        "run" => Some(CcChatRichBlockKind::Run),
        "stacktrace" => Some(CcChatRichBlockKind::Stacktrace),
        "changeset" => Some(CcChatRichBlockKind::Changeset),
        "flame" => Some(CcChatRichBlockKind::Flame),
        "logs" => Some(CcChatRichBlockKind::Logs),
        "cron" => Some(CcChatRichBlockKind::Cron),
        "code-tour" => Some(CcChatRichBlockKind::CodeTour),
        "estimate" => Some(CcChatRichBlockKind::Estimate),
        "decision" => Some(CcChatRichBlockKind::Decision),
        "positions" => Some(CcChatRichBlockKind::Positions),
        "palette" => Some(CcChatRichBlockKind::Palette),
        "gauge" => Some(CcChatRichBlockKind::Gauge),
        "annotate" => Some(CcChatRichBlockKind::Annotate),
        "ask" => Some(CcChatRichBlockKind::Ask),
        "quiz" => Some(CcChatRichBlockKind::Quiz),
        "week" => Some(CcChatRichBlockKind::Week),
        "workout" => Some(CcChatRichBlockKind::Workout),
        "recipe" => Some(CcChatRichBlockKind::Recipe),
        "itinerary" => Some(CcChatRichBlockKind::Itinerary),
        "briefing" | "hero" => Some(CcChatRichBlockKind::Briefing),
        "statblock" => Some(CcChatRichBlockKind::Statblock),
        "initiative" => Some(CcChatRichBlockKind::Initiative),
        "handout" => Some(CcChatRichBlockKind::Handout),
        "scene" => Some(CcChatRichBlockKind::Scene),
        _ => None,
    }
}

/// Every kind, in declaration order: the fence tags the outline treats as rich blocks.
pub(crate) const ALL_KINDS: [CcChatRichBlockKind; 24] = [
    CcChatRichBlockKind::Run,
    CcChatRichBlockKind::Stacktrace,
    CcChatRichBlockKind::Changeset,
    CcChatRichBlockKind::Flame,
    CcChatRichBlockKind::Logs,
    CcChatRichBlockKind::Cron,
    CcChatRichBlockKind::CodeTour,
    CcChatRichBlockKind::Estimate,
    CcChatRichBlockKind::Decision,
    CcChatRichBlockKind::Positions,
    CcChatRichBlockKind::Palette,
    CcChatRichBlockKind::Gauge,
    CcChatRichBlockKind::Annotate,
    CcChatRichBlockKind::Ask,
    CcChatRichBlockKind::Quiz,
    CcChatRichBlockKind::Week,
    CcChatRichBlockKind::Workout,
    CcChatRichBlockKind::Recipe,
    CcChatRichBlockKind::Itinerary,
    CcChatRichBlockKind::Briefing,
    CcChatRichBlockKind::Statblock,
    CcChatRichBlockKind::Initiative,
    CcChatRichBlockKind::Handout,
    CcChatRichBlockKind::Scene,
];

#[uniffi::export]
impl CcChatRichBlockKind {
    /// The fence tag that opens the block: what `cc_chat_rich_block_classify` reads back (it also
    /// takes `hero` for a briefing).
    pub fn fence_tag(&self) -> String {
        match self {
            CcChatRichBlockKind::Run => "run",
            CcChatRichBlockKind::Stacktrace => "stacktrace",
            CcChatRichBlockKind::Changeset => "changeset",
            CcChatRichBlockKind::Flame => "flame",
            CcChatRichBlockKind::Logs => "logs",
            CcChatRichBlockKind::Cron => "cron",
            CcChatRichBlockKind::CodeTour => "code-tour",
            CcChatRichBlockKind::Estimate => "estimate",
            CcChatRichBlockKind::Decision => "decision",
            CcChatRichBlockKind::Positions => "positions",
            CcChatRichBlockKind::Palette => "palette",
            CcChatRichBlockKind::Gauge => "gauge",
            CcChatRichBlockKind::Annotate => "annotate",
            CcChatRichBlockKind::Ask => "ask",
            CcChatRichBlockKind::Quiz => "quiz",
            CcChatRichBlockKind::Week => "week",
            CcChatRichBlockKind::Workout => "workout",
            CcChatRichBlockKind::Recipe => "recipe",
            CcChatRichBlockKind::Itinerary => "itinerary",
            CcChatRichBlockKind::Briefing => "briefing",
            CcChatRichBlockKind::Statblock => "statblock",
            CcChatRichBlockKind::Initiative => "initiative",
            CcChatRichBlockKind::Handout => "handout",
            CcChatRichBlockKind::Scene => "scene",
        }
        .into()
    }
}

#[uniffi::export]
pub fn cc_chat_rich_block_meta(kind: CcChatRichBlockKind) -> CcChatRichBlockMeta {
    let (display_name, symbol, placeholder_label, status_scene_raw, status_phrase) = match kind {
        CcChatRichBlockKind::Run => (
            "Command run",
            "terminal",
            "Formatting command output…",
            "tests",
            "formatting a command run",
        ),
        CcChatRichBlockKind::Stacktrace => (
            "Stack trace",
            "exclamationmark.triangle",
            "Reading the stack trace…",
            "reading-code",
            "laying out a stack trace",
        ),
        CcChatRichBlockKind::Changeset => (
            "Changes",
            "doc.badge.plus",
            "Listing changes…",
            "writing-code",
            "listing changed files",
        ),
        CcChatRichBlockKind::Flame => (
            "Flame graph",
            "flame",
            "Building flame graph…",
            "chart",
            "building a flame graph",
        ),
        CcChatRichBlockKind::Logs => (
            "Logs",
            "text.alignleft",
            "Formatting logs…",
            "terminal",
            "formatting logs",
        ),
        CcChatRichBlockKind::Cron => (
            "Schedule",
            "clock.arrow.circlepath",
            "Reading the schedule…",
            "schedule",
            "reading a schedule",
        ),
        CcChatRichBlockKind::CodeTour => (
            "Code tour",
            "point.topleft.down.to.point.bottomright.curvepath",
            "Preparing code tour…",
            "reading-code",
            "preparing a code tour",
        ),
        CcChatRichBlockKind::Estimate => (
            "Estimate",
            "gauge.with.dots.needle.33percent",
            "Building estimate…",
            "chart",
            "estimating the work",
        ),
        CcChatRichBlockKind::Decision => (
            "Decision",
            "checkmark.seal",
            "Writing up the decision…",
            "choices",
            "writing up a decision",
        ),
        CcChatRichBlockKind::Positions => (
            "Positions",
            "person.3",
            "Lining up positions…",
            "choices",
            "lining up positions",
        ),
        CcChatRichBlockKind::Palette => (
            "Palette",
            "paintpalette",
            "Mixing palette…",
            "design",
            "mixing a palette",
        ),
        CcChatRichBlockKind::Gauge => (
            "Progress",
            "target",
            "Measuring progress…",
            "chart",
            "measuring progress",
        ),
        CcChatRichBlockKind::Annotate => (
            "Annotated image",
            "mappin.and.ellipse",
            "Annotating image…",
            "image-view",
            "annotating an image",
        ),
        CcChatRichBlockKind::Ask => (
            "A few questions",
            "questionmark.bubble",
            "Preparing questions…",
            "choices",
            "preparing a few questions",
        ),
        CcChatRichBlockKind::Quiz => (
            "Quiz",
            "rectangle.on.rectangle.angled",
            "Shuffling flashcards…",
            "learning",
            "preparing a quiz",
        ),
        CcChatRichBlockKind::Week => (
            "Week",
            "calendar",
            "Laying out the week…",
            "schedule",
            "laying out the week",
        ),
        CcChatRichBlockKind::Workout => (
            "Workout",
            "dumbbell",
            "Planning workout…",
            "schedule",
            "planning a workout",
        ),
        CcChatRichBlockKind::Recipe => (
            "Recipe",
            "fork.knife",
            "Writing recipe…",
            "wiki",
            "writing a recipe",
        ),
        CcChatRichBlockKind::Itinerary => (
            "Itinerary",
            "airplane",
            "Planning itinerary…",
            "web",
            "planning an itinerary",
        ),
        CcChatRichBlockKind::Briefing => (
            "Briefing",
            "newspaper",
            "Composing briefing…",
            "web",
            "composing a briefing",
        ),
        CcChatRichBlockKind::Statblock => (
            "Stat block",
            "shield.lefthalf.filled",
            "Writing stat block…",
            "wiki",
            "writing a stat block",
        ),
        CcChatRichBlockKind::Initiative => (
            "Initiative",
            "list.number",
            "Rolling initiative…",
            "choices",
            "rolling initiative",
        ),
        CcChatRichBlockKind::Handout => (
            "Handout",
            "scroll",
            "Inking the handout…",
            "image",
            "preparing a handout",
        ),
        CcChatRichBlockKind::Scene => (
            "Scene",
            "theatermasks",
            "Setting the scene…",
            "writing-reply",
            "setting the scene",
        ),
    };
    CcChatRichBlockMeta {
        display_name: display_name.into(),
        symbol: symbol.into(),
        placeholder_label: placeholder_label.into(),
        status_scene_raw: status_scene_raw.into(),
        status_phrase: status_phrase.into(),
    }
}

/// One parsed rich block. The fence tags share one transcript segment so each platform's
/// exhaustive switch handles them in one place; a new kind is added here, in
/// `CcChatRichBlockKind`, and in its group's parser and card.
// Payloads stay unboxed: UniFFI lowers records by value and has no `Box<Record>` type, and a
// block is parsed once per fence, so the size spread costs nothing.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum CcChatRichBlock {
    Run(RbRun),
    Stacktrace(RbStacktrace),
    Changeset(RbChangeset),
    Flame(RbFlame),
    Logs(RbLogs),
    Cron(RbCron),
    CodeTour(RbCodeTour),
    Estimate(RbEstimate),
    Decision(RbDecision),
    Positions(RbPositions),
    Palette(RbPalette),
    Gauge(RbGauge),
    Annotate(RbAnnotate),
    Ask(RbAsk),
    Quiz(RbQuiz),
    Week(RbWeek),
    Workout(RbWorkout),
    Recipe(RbRecipe),
    Itinerary(RbItinerary),
    Briefing(RbBriefing),
    Statblock(RbStatblock),
    Initiative(RbInitiative),
    Handout(RbHandout),
    Scene(RbScene),
}

/// Parses a rich block's fence body; the error is the message the card shows instead.
#[uniffi::export]
pub fn cc_chat_rich_block_parse(
    kind: CcChatRichBlockKind,
    source: String,
) -> Result<CcChatRichBlock, RbError> {
    Ok(match kind {
        CcChatRichBlockKind::Run => CcChatRichBlock::Run(parse_rb_run(source)?),
        CcChatRichBlockKind::Stacktrace => {
            CcChatRichBlock::Stacktrace(parse_rb_stacktrace(source)?)
        }
        CcChatRichBlockKind::Changeset => CcChatRichBlock::Changeset(parse_rb_changeset(source)?),
        CcChatRichBlockKind::Flame => CcChatRichBlock::Flame(parse_rb_flame(source)?),
        CcChatRichBlockKind::Logs => CcChatRichBlock::Logs(parse_rb_logs(source)?),
        CcChatRichBlockKind::Cron => CcChatRichBlock::Cron(parse_rb_cron(source)?),
        CcChatRichBlockKind::CodeTour => CcChatRichBlock::CodeTour(parse_rb_code_tour(source)?),
        CcChatRichBlockKind::Estimate => CcChatRichBlock::Estimate(parse_rb_estimate(source)?),
        CcChatRichBlockKind::Decision => CcChatRichBlock::Decision(parse_rb_decision(source)?),
        CcChatRichBlockKind::Positions => CcChatRichBlock::Positions(parse_rb_positions(source)?),
        CcChatRichBlockKind::Palette => CcChatRichBlock::Palette(parse_rb_palette(source)?),
        CcChatRichBlockKind::Gauge => CcChatRichBlock::Gauge(parse_rb_gauge(source)?),
        CcChatRichBlockKind::Annotate => CcChatRichBlock::Annotate(parse_rb_annotate(source)?),
        CcChatRichBlockKind::Ask => CcChatRichBlock::Ask(parse_rb_ask(source)?),
        CcChatRichBlockKind::Quiz => CcChatRichBlock::Quiz(parse_rb_quiz(source)?),
        CcChatRichBlockKind::Week => CcChatRichBlock::Week(parse_rb_week(source)?),
        CcChatRichBlockKind::Workout => CcChatRichBlock::Workout(parse_rb_workout(source)?),
        CcChatRichBlockKind::Recipe => CcChatRichBlock::Recipe(parse_rb_recipe(source)?),
        CcChatRichBlockKind::Itinerary => CcChatRichBlock::Itinerary(parse_rb_itinerary(source)?),
        CcChatRichBlockKind::Briefing => CcChatRichBlock::Briefing(parse_rb_briefing(source)?),
        CcChatRichBlockKind::Statblock => CcChatRichBlock::Statblock(parse_rb_statblock(source)?),
        CcChatRichBlockKind::Initiative => {
            CcChatRichBlock::Initiative(parse_rb_initiative(source)?)
        }
        CcChatRichBlockKind::Handout => CcChatRichBlock::Handout(parse_rb_handout(source)?),
        CcChatRichBlockKind::Scene => CcChatRichBlock::Scene(parse_rb_scene(source)?),
    })
}

#[uniffi::export]
impl CcChatRichBlock {
    pub fn kind(&self) -> CcChatRichBlockKind {
        match self {
            CcChatRichBlock::Run(_) => CcChatRichBlockKind::Run,
            CcChatRichBlock::Stacktrace(_) => CcChatRichBlockKind::Stacktrace,
            CcChatRichBlock::Changeset(_) => CcChatRichBlockKind::Changeset,
            CcChatRichBlock::Flame(_) => CcChatRichBlockKind::Flame,
            CcChatRichBlock::Logs(_) => CcChatRichBlockKind::Logs,
            CcChatRichBlock::Cron(_) => CcChatRichBlockKind::Cron,
            CcChatRichBlock::CodeTour(_) => CcChatRichBlockKind::CodeTour,
            CcChatRichBlock::Estimate(_) => CcChatRichBlockKind::Estimate,
            CcChatRichBlock::Decision(_) => CcChatRichBlockKind::Decision,
            CcChatRichBlock::Positions(_) => CcChatRichBlockKind::Positions,
            CcChatRichBlock::Palette(_) => CcChatRichBlockKind::Palette,
            CcChatRichBlock::Gauge(_) => CcChatRichBlockKind::Gauge,
            CcChatRichBlock::Annotate(_) => CcChatRichBlockKind::Annotate,
            CcChatRichBlock::Ask(_) => CcChatRichBlockKind::Ask,
            CcChatRichBlock::Quiz(_) => CcChatRichBlockKind::Quiz,
            CcChatRichBlock::Week(_) => CcChatRichBlockKind::Week,
            CcChatRichBlock::Workout(_) => CcChatRichBlockKind::Workout,
            CcChatRichBlock::Recipe(_) => CcChatRichBlockKind::Recipe,
            CcChatRichBlock::Itinerary(_) => CcChatRichBlockKind::Itinerary,
            CcChatRichBlock::Briefing(_) => CcChatRichBlockKind::Briefing,
            CcChatRichBlock::Statblock(_) => CcChatRichBlockKind::Statblock,
            CcChatRichBlock::Initiative(_) => CcChatRichBlockKind::Initiative,
            CcChatRichBlock::Handout(_) => CcChatRichBlockKind::Handout,
            CcChatRichBlock::Scene(_) => CcChatRichBlockKind::Scene,
        }
    }

    /// The header title: the block's own, else the kind's name.
    pub fn title(&self) -> String {
        let own = match self {
            CcChatRichBlock::Run(s) => s.title.as_deref(),
            CcChatRichBlock::Stacktrace(s) => s.title.as_deref(),
            CcChatRichBlock::Changeset(s) => s.title.as_deref(),
            CcChatRichBlock::Flame(s) => s.title.as_deref(),
            CcChatRichBlock::Logs(s) => s.title.as_deref(),
            CcChatRichBlock::Cron(s) => s.title.as_deref(),
            CcChatRichBlock::CodeTour(s) => s.title.as_deref(),
            CcChatRichBlock::Estimate(s) => s.title.as_deref(),
            CcChatRichBlock::Decision(s) => s.title.as_deref(),
            CcChatRichBlock::Positions(s) => s.title.as_deref(),
            CcChatRichBlock::Palette(s) => s.title.as_deref(),
            CcChatRichBlock::Gauge(s) => s.title.as_deref(),
            CcChatRichBlock::Annotate(s) => s.title.as_deref(),
            CcChatRichBlock::Ask(s) => s.title.as_deref(),
            CcChatRichBlock::Quiz(s) => s.title.as_deref(),
            CcChatRichBlock::Week(s) => s.title.as_deref(),
            CcChatRichBlock::Workout(s) => s.title.as_deref(),
            CcChatRichBlock::Recipe(s) => s.title.as_deref(),
            CcChatRichBlock::Itinerary(s) => s.title.as_deref(),
            CcChatRichBlock::Briefing(s) => s.title.as_deref(),
            CcChatRichBlock::Statblock(s) => Some(s.title.as_str()),
            CcChatRichBlock::Initiative(s) => s.title.as_deref(),
            CcChatRichBlock::Handout(s) => s.title.as_deref(),
            CcChatRichBlock::Scene(s) => s.title.as_deref(),
        };
        match own.map(str::trim) {
            Some(own) if !own.is_empty() => own.to_string(),
            _ => cc_chat_rich_block_meta(self.kind()).display_name,
        }
    }

    /// The block as ordinary markdown, for platforms without its native card and for export.
    /// None for the kinds whose fallback the shell writes: a week is laid out with the zone
    /// database, and a gauge's currencies need the platform's number formatter.
    pub fn portable_markdown_fallback(&self) -> Option<String> {
        Some(match self {
            CcChatRichBlock::Run(s) => s.markdown_fallback(),
            CcChatRichBlock::Stacktrace(s) => s.markdown_fallback(),
            CcChatRichBlock::Changeset(s) => s.markdown_fallback(),
            CcChatRichBlock::Flame(s) => s.markdown_fallback(),
            CcChatRichBlock::Logs(s) => s.markdown_fallback(),
            CcChatRichBlock::Cron(s) => s.markdown_fallback(),
            CcChatRichBlock::CodeTour(s) => s.markdown_fallback(),
            CcChatRichBlock::Decision(s) => s.markdown_fallback(),
            CcChatRichBlock::Positions(s) => s.markdown_fallback(),
            CcChatRichBlock::Annotate(s) => s.markdown_fallback(),
            CcChatRichBlock::Statblock(s) => s.markdown_fallback(),
            CcChatRichBlock::Initiative(s) => s.markdown_fallback(),
            CcChatRichBlock::Handout(s) => s.markdown_fallback(),
            CcChatRichBlock::Scene(s) => s.markdown_fallback(),
            CcChatRichBlock::Ask(s) => s.markdown_fallback(),
            CcChatRichBlock::Quiz(s) => s.markdown_fallback(),
            CcChatRichBlock::Workout(s) => s.markdown_fallback(),
            CcChatRichBlock::Recipe(s) => s.markdown_fallback(),
            CcChatRichBlock::Itinerary(s) => s.markdown_fallback(),
            CcChatRichBlock::Briefing(s) => s.markdown_fallback(),
            _ => return None,
        })
    }
}

#[uniffi::export(default(fallback = "Untitled"))]
pub fn cc_chat_rich_block_knowledge_segment(raw: String, fallback: String) -> String {
    let mut cleaned = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if matches!(ch, '[' | ']' | '#' | '|' | '^' | '/' | '\\') || (ch as u32) < 32 {
            cleaned.push(' ');
        } else {
            cleaned.push(ch);
        }
    }
    let mut base = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    while let Some(stripped) = base.strip_suffix(".md") {
        base = stripped.trim().to_string();
    }
    if base.is_empty() || base == "." || base == ".." {
        fallback
    } else {
        base
    }
}

#[uniffi::export]
pub fn cc_chat_rich_block_knowledge_path(
    explicit: Option<String>,
    default_folder: String,
    name: String,
) -> String {
    let leaf = cc_chat_rich_block_knowledge_segment(name, "Untitled".into());
    let given = explicit.as_deref().map(str::trim).unwrap_or("");
    if given.is_empty() {
        let folder = cc_chat_rich_block_knowledge_segment(default_folder, "Untitled".into());
        return format!("{folder}/{leaf}");
    }
    let mut parts: Vec<String> = given
        .split('/')
        .filter(|s| !s.is_empty())
        .map(|s| cc_chat_rich_block_knowledge_segment(s.to_string(), "Untitled".into()))
        .collect();
    if given.ends_with('/') || parts.is_empty() {
        parts.push(leaf);
    }
    if parts.len() > MAX_KNOWLEDGE_SEGMENTS {
        let last = parts.pop().unwrap_or_default();
        parts.truncate(MAX_KNOWLEDGE_SEGMENTS - 1);
        parts.push(last);
    }
    parts.join("/")
}

#[uniffi::export]
pub fn cc_chat_rich_block_knowledge_candidate(path: String, attempt: i64) -> String {
    if attempt <= 1 {
        path
    } else {
        format!("{path} {attempt}")
    }
}

#[uniffi::export]
pub fn cc_chat_rich_block_is_path_taken(status_code: i64, message: String) -> bool {
    (status_code == 400 || status_code == 409) && message.contains("already exists")
}

#[uniffi::export]
pub fn cc_chat_rich_block_looks_like_json(code: String) -> bool {
    code.trim().starts_with('{')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_blocks_with_their_kind_title_and_fallback() {
        let run = cc_chat_rich_block_parse(
            CcChatRichBlockKind::Run,
            r#"{"title":"  Repro  ","runs":[{"command":"make","exitCode":0}]}"#.into(),
        )
        .unwrap();
        assert_eq!(run.kind(), CcChatRichBlockKind::Run);
        assert_eq!(run.title(), "Repro");
        assert_eq!(
            run.portable_markdown_fallback().as_deref(),
            Some("**Repro**\n\nexit 0\n\n```sh\n$ make\n```")
        );

        let untitled = cc_chat_rich_block_parse(
            CcChatRichBlockKind::Changeset,
            r#"{"title":" ","files":[{"path":"a.rs"}]}"#.into(),
        )
        .unwrap();
        assert_eq!(untitled.title(), "Changes");

        let week = cc_chat_rich_block_parse(
            CcChatRichBlockKind::Week,
            r#"{"start":"2026-12-07"}"#.into(),
        )
        .unwrap();
        assert_eq!(week.portable_markdown_fallback(), None);

        let quiz = cc_chat_rich_block_parse(
            CcChatRichBlockKind::Quiz,
            r#"{"cards":[{"front":"Q","back":"A"}]}"#.into(),
        )
        .unwrap();
        assert_eq!(
            quiz.portable_markdown_fallback().as_deref(),
            Some("**1. Q**\n\nA")
        );

        let error = cc_chat_rich_block_parse(CcChatRichBlockKind::Estimate, "nope".into());
        assert!(matches!(error, Err(RbError::Invalid { .. })));
    }

    #[test]
    fn classifies_kinds_and_sanitizes_knowledge_paths() {
        assert_eq!(
            cc_chat_rich_block_classify(Some("  Code-Tour extra".into())),
            Some(CcChatRichBlockKind::CodeTour)
        );
        assert_eq!(
            cc_chat_rich_block_classify(Some("briefing".into())),
            Some(CcChatRichBlockKind::Briefing)
        );
        assert_eq!(
            cc_chat_rich_block_classify(Some("HERO".into())),
            Some(CcChatRichBlockKind::Briefing)
        );
        assert_eq!(cc_chat_rich_block_classify(Some("swift".into())), None);
        for kind in ALL_KINDS {
            assert_eq!(
                cc_chat_rich_block_classify(Some(kind.fence_tag())),
                Some(kind)
            );
        }
        assert_eq!(
            ALL_KINDS
                .iter()
                .map(CcChatRichBlockKind::fence_tag)
                .collect::<std::collections::HashSet<_>>()
                .len(),
            ALL_KINDS.len()
        );
        assert_eq!(
            cc_chat_rich_block_knowledge_path(
                Some("Campaign/#1 [NPCs]/Mara".into()),
                "NPCs".into(),
                "Mara".into()
            ),
            "Campaign/1 NPCs/Mara"
        );
        assert_eq!(
            cc_chat_rich_block_knowledge_path(
                Some("Campaign/NPCs/".into()),
                "NPCs".into(),
                "Mara".into()
            ),
            "Campaign/NPCs/Mara"
        );
        assert_eq!(
            cc_chat_rich_block_knowledge_candidate("Decisions/Auth".into(), 2),
            "Decisions/Auth 2"
        );
    }
}
