//! Rich reply block kind classification, display metadata, and Knowledge path sanitization
//! (`RichBlocks/ChatRichBlock.swift`).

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
