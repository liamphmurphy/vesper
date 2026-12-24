//! Chat composer slash commands, `@mention` completion, attachment rules, `[[wiki-link` triggers,
//! knowledge context serialization, prefill merge, and `/roundtable` prompt building
//! (`ChatComposerLogic.swift`).

use std::collections::HashSet;

const KNOWLEDGE_CONTEXT_MARKER: &str = "\n\n<!-- vesper:knowledge-context -->\n";

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatSlashCommand {
    pub name: String,
    pub args: Option<String>,
    pub hint: String,
    pub free: bool,
    pub optional_arg: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatParsedCommand {
    pub name: String,
    pub arg: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum CcChatCommandMenuState {
    Command { query: String },
    Arg { name: String, query: String },
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatCompareOption {
    pub name: String,
    pub harness: String,
    pub harness_label: String,
    pub model: String,
    pub model_label: String,
    pub is_default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatMentionCandidate {
    pub id: String,
    pub name: String,
    pub handle: Option<String>,
    pub is_default: bool,
    pub in_chat_list: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatMentionTrigger {
    pub query: String,
    pub utf16_location: i64,
    pub utf16_length: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatTextEditResult {
    pub text: String,
    pub cursor_utf16: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatWikiLinkTrigger {
    pub start_utf16: i64,
    pub end_utf16: i64,
    pub query: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatKnowledgePassage {
    pub path: String,
    pub excerpt: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum CcChatRoundtableResolution {
    Prompt { text: String },
    Error { message: String },
}

fn all_slash_commands() -> Vec<CcChatSlashCommand> {
    let cmd = |name: &str, args: Option<&str>, hint: &str, free: bool, optional_arg: bool| {
        CcChatSlashCommand {
            name: name.into(),
            args: args.map(Into::into),
            hint: hint.into(),
            free,
            optional_arg,
        }
    };
    vec![
        cmd(
            "model",
            Some("model"),
            "Switch the model for the next message",
            false,
            false,
        ),
        cmd(
            "effort",
            Some("effort"),
            "Set the reasoning effort for the next message",
            false,
            false,
        ),
        cmd(
            "persona",
            Some("persona"),
            "Start a new chat with another persona",
            false,
            false,
        ),
        cmd(
            "workflow",
            Some("workflow"),
            "Run one of your published workflows",
            false,
            false,
        ),
        cmd("new", None, "Start a new conversation", false, false),
        cmd(
            "temp",
            None,
            "Start a temporary chat (no memory, auto-pruned after 24h)",
            false,
            false,
        ),
        cmd(
            "compact",
            Some("focus"),
            "Compact context onto a fresh window (optional focus)",
            true,
            true,
        ),
        cmd(
            "repo",
            Some("repository"),
            "Select a repository in this conversation",
            false,
            false,
        ),
        cmd("memory", None, "Open your memory", false, false),
        cmd("stop", None, "Stop the current reply", false, false),
        cmd(
            "steer",
            Some("guidance"),
            "Steer the current reply mid-turn without discarding work",
            true,
            false,
        ),
        cmd(
            "aside",
            Some("question"),
            "Ask about the current reply without stopping it",
            true,
            false,
        ),
        cmd(
            "queue",
            Some("message"),
            "Send this once the current reply ends",
            true,
            false,
        ),
        cmd(
            "design",
            Some("what to design"),
            "Create a design (flow, diagram or wireframe) beside the chat",
            true,
            false,
        ),
        cmd(
            "music",
            Some("what to compose"),
            "Generate a music track in this chat",
            true,
            true,
        ),
        cmd(
            "compare",
            Some("model"),
            "Get a second opinion from another model without switching this chat",
            false,
            false,
        ),
        cmd(
            "roundtable",
            Some("personas & topic"),
            "Ask multiple personas for concise sequential takes",
            true,
            false,
        ),
        cmd(
            "outline",
            None,
            "Open the thread outline (bookmarks, links, checklists, diffs, files)",
            false,
            false,
        ),
        cmd(
            "schedule",
            Some("prompt"),
            "Schedule this conversation or adjust its recurring cadence",
            true,
            true,
        ),
        cmd(
            "thinking",
            Some("on|off"),
            "Show or hide live thinking blocks inline in the transcript",
            false,
            true,
        ),
        cmd(
            "rollback",
            Some("turn"),
            "Preview and roll back a mutating turn to its pre-turn checkpoint",
            false,
            true,
        ),
    ]
}

#[uniffi::export]
pub fn cc_chat_composer_slash_commands() -> Vec<CcChatSlashCommand> {
    all_slash_commands()
}

#[uniffi::export]
pub fn cc_chat_composer_design_request(brief: String) -> String {
    format!("Create a design: {}", brief.trim())
}

#[uniffi::export]
pub fn cc_chat_composer_literal_body(text: String) -> String {
    if let Some(rest) = text.strip_prefix("//") {
        format!("/{rest}")
    } else {
        text
    }
}

#[uniffi::export]
pub fn cc_chat_composer_parse_command(text: String) -> Option<CcChatParsedCommand> {
    let trimmed = text.trim_end_matches([' ', '\t', '\r', '\n']);
    if !trimmed.starts_with('/') || trimmed.starts_with("//") || trimmed.contains('\n') {
        return None;
    }
    let rest = &trimmed[1..];
    let first = rest.chars().next()?;
    if !first.is_ascii_alphabetic() {
        return None;
    }
    let mut end = 0usize;
    for (idx, ch) in rest.char_indices() {
        if ch.is_ascii_alphanumeric() || ch == '-' {
            end = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    let name = rest[..end].to_ascii_lowercase();
    if name.is_empty() {
        return None;
    }
    if end == rest.len() {
        return Some(CcChatParsedCommand {
            name,
            arg: String::new(),
        });
    }
    let sep = rest[end..].chars().next()?;
    if sep != ' ' && sep != '\t' {
        return None;
    }
    let arg = rest[end..].trim().to_string();
    Some(CcChatParsedCommand { name, arg })
}

#[uniffi::export]
pub fn cc_chat_composer_command_menu(text: String) -> Option<CcChatCommandMenuState> {
    if !text.starts_with('/') || text.starts_with("//") || text.contains('\n') {
        return None;
    }
    let rest = &text[1..];
    if let Some(sep_idx) = rest.find([' ', '\t']) {
        let name = rest[..sep_idx].to_ascii_lowercase();
        let all = all_slash_commands();
        let cmd = all.into_iter().find(|c| c.name == name)?;
        if cmd.args.is_none() || cmd.free {
            return None;
        }
        let query = rest[sep_idx..].trim_start_matches([' ', '\t']).to_string();
        if cmd.name == "compare" && query.chars().any(char::is_whitespace) {
            return None;
        }
        return Some(CcChatCommandMenuState::Arg {
            name: cmd.name,
            query,
        });
    }
    if rest.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        Some(CcChatCommandMenuState::Command {
            query: rest.to_string(),
        })
    } else {
        None
    }
}

#[uniffi::export]
pub fn cc_chat_composer_matching_commands(query: String) -> Vec<CcChatSlashCommand> {
    let q = query.trim().to_ascii_lowercase();
    let pool = all_slash_commands();
    if q.is_empty() {
        return pool;
    }
    let mut prefix = Vec::new();
    let mut contains = Vec::new();
    for cmd in pool {
        if cmd.name.starts_with(&q) {
            prefix.push(cmd);
        } else if cmd.name.contains(&q) || cmd.hint.to_ascii_lowercase().contains(&q) {
            contains.push(cmd);
        }
    }
    prefix.extend(contains);
    prefix
}

#[uniffi::export]
pub fn cc_chat_composer_apply_command_completion(name: String, has_args: bool) -> String {
    if has_args {
        format!("/{name} ")
    } else {
        format!("/{name}")
    }
}

// MARK: - @mention

fn utf16_to_byte_offset(text: &str, utf16_offset: usize) -> usize {
    let mut u16_pos = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        if u16_pos >= utf16_offset {
            return byte_idx;
        }
        u16_pos += ch.len_utf16();
    }
    text.len()
}

fn byte_to_utf16_offset(text: &str, byte_offset: usize) -> usize {
    text[..byte_offset].encode_utf16().count()
}

#[uniffi::export]
pub fn cc_chat_composer_detect_mention_trigger(
    text: String,
    cursor_utf16: i64,
) -> Option<CcChatMentionTrigger> {
    let total_u16 = text.encode_utf16().count();
    let clamped = (cursor_utf16.max(0) as usize).min(total_u16);
    if clamped == 0 {
        return None;
    }
    let end_byte = utf16_to_byte_offset(&text, clamped);
    let prefix = &text[..end_byte];
    let line_start = prefix.rfind('\n').map(|i| i + 1).unwrap_or(0);
    let current_line = &prefix[line_start..];
    if current_line.chars().filter(|&c| c == '`').count() % 2 == 1 {
        return None;
    }
    let at_rel = current_line.rfind('@')?;
    if at_rel > 0 {
        let before = current_line[..at_rel].chars().next_back()?;
        if !before.is_whitespace() && before != '(' && before != '[' {
            return None;
        }
    }
    let query = &current_line[at_rel + 1..];
    if query.contains('\n') || query.contains("  ") {
        return None;
    }
    let at_byte = line_start + at_rel;
    let location = byte_to_utf16_offset(&text, at_byte);
    Some(CcChatMentionTrigger {
        query: query.to_string(),
        utf16_location: location as i64,
        utf16_length: (clamped - location) as i64,
    })
}

#[uniffi::export]
pub fn cc_chat_composer_rank_mention_candidates(
    candidates: Vec<CcChatMentionCandidate>,
    query: String,
    participant_ids: Vec<String>,
) -> Vec<CcChatMentionCandidate> {
    let participants: HashSet<String> = participant_ids.into_iter().collect();
    let q = query.trim().to_lowercase();
    let mut eligible: Vec<CcChatMentionCandidate> = candidates
        .into_iter()
        .filter(|c| c.in_chat_list || participants.contains(&c.id))
        .collect();

    if q.is_empty() {
        eligible.sort_by(|a, b| {
            let ap = participants.contains(&a.id);
            let bp = participants.contains(&b.id);
            bp.cmp(&ap)
                .then_with(|| b.is_default.cmp(&a.is_default))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        return eligible;
    }

    let mut scored: Vec<(CcChatMentionCandidate, u8)> = eligible
        .into_iter()
        .filter_map(|c| {
            let name = c.name.to_lowercase();
            let handle = c.handle.as_deref().unwrap_or("").to_lowercase();
            let is_part = participants.contains(&c.id);
            let score = if name == q || (!handle.is_empty() && handle == q) {
                if is_part { 0 } else { 1 }
            } else if name.starts_with(&q) {
                if is_part { 2 } else { 3 }
            } else if !handle.is_empty() && handle.starts_with(&q) {
                if is_part { 4 } else { 5 }
            } else if name.contains(&q) || (!handle.is_empty() && handle.contains(&q)) {
                if is_part { 6 } else { 7 }
            } else {
                return None;
            };
            Some((c, score))
        })
        .collect();

    scored.sort_by(|a, b| {
        a.1.cmp(&b.1)
            .then_with(|| b.0.is_default.cmp(&a.0.is_default))
            .then_with(|| a.0.name.to_lowercase().cmp(&b.0.name.to_lowercase()))
    });
    scored.into_iter().map(|(c, _)| c).collect()
}

#[uniffi::export]
pub fn cc_chat_composer_insert_mention(
    candidate_name: String,
    text: String,
    utf16_location: i64,
    utf16_length: i64,
) -> CcChatTextEditResult {
    let total_u16 = text.encode_utf16().count();
    if utf16_location < 0 || utf16_length < 0 {
        return CcChatTextEditResult {
            text,
            cursor_utf16: total_u16 as i64,
        };
    }
    let start_u16 = utf16_location as usize;
    let end_u16 = start_u16.saturating_add(utf16_length as usize);
    if end_u16 > total_u16 {
        return CcChatTextEditResult {
            text,
            cursor_utf16: total_u16 as i64,
        };
    }
    let start_b = utf16_to_byte_offset(&text, start_u16);
    let end_b = utf16_to_byte_offset(&text, end_u16);
    let insertion = format!("@{candidate_name} ");
    let mut updated = String::with_capacity(text.len() + insertion.len());
    updated.push_str(&text[..start_b]);
    updated.push_str(&insertion);
    updated.push_str(&text[end_b..]);
    let next_cursor = start_u16 + insertion.encode_utf16().count();
    CcChatTextEditResult {
        text: updated,
        cursor_utf16: next_cursor as i64,
    }
}

// MARK: - Attachment Rules

const MAX_ATTACHMENT_BYTES: i64 = 25 * 1024 * 1024;
const MAX_ATTACHMENT_COUNT: i64 = 5;
const ALLOWED_EXTENSIONS: &[&str] = &[
    "pdf", "png", "jpg", "jpeg", "gif", "webp", "txt", "md", "csv", "json", "zip",
];
const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp"];

#[uniffi::export]
pub fn cc_chat_composer_file_extension(filename: String) -> String {
    let Some(dot) = filename.rfind('.') else {
        return String::new();
    };
    if dot + 1 >= filename.len() {
        return String::new();
    }
    filename[dot + 1..].to_ascii_lowercase()
}

#[uniffi::export]
pub fn cc_chat_composer_attachment_problem(filename: String, size_bytes: i64) -> Option<String> {
    let ext = cc_chat_composer_file_extension(filename);
    if !ALLOWED_EXTENSIONS.contains(&ext.as_str()) {
        return Some("type not supported".into());
    }
    if size_bytes <= 0 {
        return Some("file is empty".into());
    }
    if size_bytes > MAX_ATTACHMENT_BYTES {
        return Some("over 25 MB".into());
    }
    None
}

#[uniffi::export]
pub fn cc_chat_composer_attachment_can_add(
    current_count: i64,
    filename: String,
    size_bytes: i64,
) -> Option<String> {
    if current_count >= MAX_ATTACHMENT_COUNT {
        return Some(format!(
            "at most {MAX_ATTACHMENT_COUNT} attachments per message"
        ));
    }
    cc_chat_composer_attachment_problem(filename, size_bytes)
}

#[uniffi::export]
pub fn cc_chat_composer_pasted_image_name(content_type: String, index: i64) -> String {
    let raw_subtype = content_type.split('/').nth(1).unwrap_or("png");
    let clean = raw_subtype
        .split([';', '+'])
        .next()
        .unwrap_or("png")
        .to_ascii_lowercase();
    let ext = if clean == "jpeg" {
        "jpg"
    } else if clean.is_empty() {
        "png"
    } else {
        clean.as_str()
    };
    format!("pasted-image-{index}.{ext}")
}

#[uniffi::export]
pub fn cc_chat_composer_attachment_badge(filename: String) -> String {
    let ext = cc_chat_composer_file_extension(filename);
    if IMAGE_EXTENSIONS.contains(&ext.as_str()) {
        return "IMG".into();
    }
    if ALLOWED_EXTENSIONS.contains(&ext.as_str()) {
        ext.to_ascii_uppercase()
    } else {
        "FILE".into()
    }
}

#[uniffi::export]
pub fn cc_chat_composer_attachment_mime_type(filename: String) -> String {
    match cc_chat_composer_file_extension(filename).as_str() {
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "txt" => "text/plain",
        "md" => "text/markdown",
        "csv" => "text/csv",
        "json" => "application/json",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
    .to_string()
}

// MARK: - Wiki-link Trigger, Knowledge Context & Prefill

#[uniffi::export]
pub fn cc_chat_composer_detect_wiki_link_trigger(
    text: String,
    cursor_utf16: i64,
) -> Option<CcChatWikiLinkTrigger> {
    let total_u16 = text.encode_utf16().count();
    let clamped = (cursor_utf16.max(0) as usize).min(total_u16);
    if clamped < 2 {
        return None;
    }
    let end_byte = utf16_to_byte_offset(&text, clamped);
    let prefix = &text[..end_byte];
    let open_byte = prefix.rfind("[[")?;
    let after_open = &prefix[open_byte + 2..];
    if after_open.contains(']') || after_open.contains('\n') {
        return None;
    }
    let start_utf16 = byte_to_utf16_offset(&text, open_byte);
    Some(CcChatWikiLinkTrigger {
        start_utf16: start_utf16 as i64,
        end_utf16: clamped as i64,
        query: after_open.to_string(),
    })
}

#[uniffi::export]
pub fn cc_chat_composer_strip_wiki_link_trigger(
    text: String,
    start_utf16: i64,
    end_utf16: i64,
) -> CcChatTextEditResult {
    let total_u16 = text.encode_utf16().count();
    let start = (start_utf16.max(0) as usize).min(total_u16);
    let end = (end_utf16.max(start as i64) as usize).min(total_u16);
    let start_b = utf16_to_byte_offset(&text, start);
    let end_b = utf16_to_byte_offset(&text, end);
    let mut combined = String::with_capacity(text.len());
    combined.push_str(&text[..start_b]);
    combined.push_str(&text[end_b..]);
    CcChatTextEditResult {
        text: combined,
        cursor_utf16: start as i64,
    }
}

#[uniffi::export(default(viewing_page_path = None, attached_pages = [], attached_folders = [], passages = []))]
pub fn cc_chat_composer_with_knowledge_context(
    body: String,
    viewing_page_path: Option<String>,
    attached_pages: Vec<String>,
    attached_folders: Vec<String>,
    passages: Vec<CcChatKnowledgePassage>,
) -> String {
    let mut lines: Vec<String> = Vec::new();
    if let Some(viewing) = viewing_page_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        lines.push(format!("Viewing page {viewing}."));
    }
    for page in attached_pages {
        if !page.trim().is_empty() {
            lines.push(format!("Attached page {page}."));
        }
    }
    for folder in attached_folders {
        if !folder.trim().is_empty() {
            lines.push(format!("Attached folder {folder}."));
        }
    }
    for passage in passages {
        if !passage.excerpt.trim().is_empty() {
            lines.push(format!(
                "Attached passage from {}: {}",
                passage.path, passage.excerpt
            ));
        }
    }
    if lines.is_empty() {
        return body;
    }
    let suffix = format!("{KNOWLEDGE_CONTEXT_MARKER}{}", lines.join("\n"));
    if body.ends_with(&suffix) {
        body
    } else {
        format!("{body}{suffix}")
    }
}

// MARK: - Roundtable

#[uniffi::export]
pub fn cc_chat_composer_roundtable_build_selected(
    selected_names: Vec<String>,
    topic: String,
) -> CcChatRoundtableResolution {
    let mut unique: Vec<String> = Vec::new();
    for raw_name in selected_names {
        let clean = raw_name.trim();
        if !clean.is_empty() && !unique.iter().any(|u| u.eq_ignore_ascii_case(clean)) {
            unique.push(clean.to_string());
        }
    }
    if unique.len() < 2 {
        return CcChatRoundtableResolution::Error {
            message: "Pick at least 2 personas for a roundtable.".into(),
        };
    }
    let clean_topic = topic.trim();
    if clean_topic.is_empty() {
        return CcChatRoundtableResolution::Error {
            message: "Provide a topic or question for the roundtable.".into(),
        };
    }
    let mentions = unique
        .iter()
        .map(|n| format!("@{n}"))
        .collect::<Vec<_>>()
        .join(" ");
    let replies = unique.len().max(2);
    CcChatRoundtableResolution::Prompt {
        text: format!(
            "{mentions} — Roundtable (keep it to {replies} replies): each persona give one concise, distinct take on this without repeating earlier points.\n\n{clean_topic}"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_slash_commands_and_mentions() {
        let parsed = cc_chat_composer_parse_command("/model claude-opus  ".into()).unwrap();
        assert_eq!(parsed.name, "model");
        assert_eq!(parsed.arg, "claude-opus");
        assert_eq!(cc_chat_composer_parse_command("//escaped".into()), None);
        assert_eq!(
            cc_chat_composer_literal_body("//escaped".into()),
            "/escaped"
        );

        let trigger = cc_chat_composer_detect_mention_trigger("ask @ju".into(), 7).unwrap();
        assert_eq!(trigger.query, "ju");
        assert_eq!(trigger.utf16_location, 4);
        let inserted = cc_chat_composer_insert_mention(
            "Judy".into(),
            "ask @ju".into(),
            trigger.utf16_location,
            trigger.utf16_length,
        );
        assert_eq!(inserted.text, "ask @Judy ");
        assert_eq!(inserted.cursor_utf16, 10);
    }

    #[test]
    fn validates_attachments_and_roundtable() {
        assert_eq!(
            cc_chat_composer_attachment_problem("notes.pdf".into(), 1024),
            None
        );
        assert_eq!(
            cc_chat_composer_attachment_problem("app.exe".into(), 1024),
            Some("type not supported".into())
        );
        assert_eq!(cc_chat_composer_attachment_badge("shot.png".into()), "IMG");
    }
}
