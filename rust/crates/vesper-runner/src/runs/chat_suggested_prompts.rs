//! Port of `server/internal/runs/chat_suggested_prompts.go`: the clickable
//! follow-ups offered in the composer rail after an assistant reply settles,
//! parsed from a ```followups fence the reply ends with.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::PgExecutor;
use vesper_core::error::AppError;

use super::chat_personas::chat_speaker_id;
use crate::personas::store::get_persona;
use crate::store::models::ChatSession;

/// Caps the composer rail to at most three follow-ups.
pub const MAX_SUGGESTED_PROMPTS: usize = 3;
/// Bounds the short card title.
pub const MAX_SUGGESTED_PROMPT_LABEL_RUNES: usize = 60;
/// Bounds the optional second-line preview.
pub const MAX_SUGGESTED_PROMPT_SUBTITLE_RUNES: usize = 90;
/// Bounds the full message sent on the person's behalf.
pub const MAX_SUGGESTED_PROMPT_BODY_RUNES: usize = 600;

/// One clickable follow-up offered in the composer rail after an assistant
/// reply settles.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuggestedPrompt {
    #[serde(default)]
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub subtitle: String,
    #[serde(default)]
    pub prompt: String,
}

/// Whether the persona answering this chat's turn may offer suggested
/// follow-up prompts. The built-in Assistant (no speaker) defaults to
/// enabled; a deleted persona is disabled.
pub async fn speaker_suggests_followups<'e>(
    db: impl PgExecutor<'e>,
    chat: &ChatSession,
) -> Result<bool, AppError> {
    let Some(id) = chat_speaker_id(chat) else {
        return Ok(true);
    };
    let p = get_persona(db, id, chat.workspace_id, chat.created_by)
        .await
        .map_err(AppError::internal)?;
    Ok(p.is_some_and(|p| p.suggest_followups))
}

/// Strips any ```followups fences from `body` so raw markup never enters
/// `body_md`, then returns the suggestions (as the JSON stored in the
/// `suggested_prompts` column) when the speaker allows them and the reply
/// does not already ask for input via a choices or ask card.
pub async fn gate_and_extract_suggested_prompts<'e>(
    db: impl PgExecutor<'e>,
    chat: &ChatSession,
    body: &str,
) -> Result<(String, Option<Value>), AppError> {
    let (clean_body, items) = extract_suggested_prompts(body);
    if items.is_empty() {
        return Ok((clean_body, None));
    }
    if !speaker_suggests_followups(db, chat).await? {
        return Ok((clean_body, None));
    }
    let raw = serde_json::to_value(&items).map_err(AppError::internal)?;
    Ok((clean_body, Some(raw)))
}

/// Decodes a stored `suggested_prompts` JSONB payload.
pub fn parse_suggested_prompts(raw: &[u8]) -> Vec<SuggestedPrompt> {
    if raw.len() <= 2 {
        return Vec::new();
    }
    match serde_json::from_slice::<Vec<SuggestedPrompt>>(raw) {
        Ok(parsed) => normalize_suggested_prompts(parsed),
        Err(_) => Vec::new(),
    }
}

/// Removes all ```followups / ~~~followups fenced blocks from `body` and
/// parses up to [`MAX_SUGGESTED_PROMPTS`] from the last non-empty block. If
/// the remaining reply contains a ```choices or ```ask block, suggestions
/// are suppressed so the reply does not compete with its own prompt card.
pub fn extract_suggested_prompts(body: &str) -> (String, Vec<SuggestedPrompt>) {
    if body.is_empty() || (!body.contains("```") && !body.contains("~~~")) {
        return (body.to_owned(), Vec::new());
    }

    let normalized = body.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();

    let mut out_lines: Vec<&str> = Vec::new();
    let mut last_followup_block: &[&str] = &[];
    let mut has_interactive_prompt_block = false;
    let mut stripped_any = false;

    let mut i = 0;
    while i < lines.len() {
        let Some((ch, length, info)) = parse_fence_opener(lines[i]) else {
            out_lines.push(lines[i]);
            i += 1;
            continue;
        };

        let lang = first_info_token(info);
        let mut j = i + 1;
        while j < lines.len() {
            if is_fence_closer(lines[j], ch, length) {
                break;
            }
            j += 1;
        }
        let block_lines = &lines[i + 1..j];
        let next_idx = if j < lines.len() { j + 1 } else { j };

        match lang.as_str() {
            "followups" => {
                stripped_any = true;
                if !parse_followups_block(block_lines).is_empty() {
                    last_followup_block = block_lines;
                }
                i = next_idx;
                continue;
            }
            "choices" | "ask" => has_interactive_prompt_block = true,
            _ => {}
        }

        out_lines.extend_from_slice(&lines[i..next_idx]);
        i = next_idx;
    }

    if !stripped_any {
        return (body.to_owned(), Vec::new());
    }

    let clean = clean_stripped_markdown(&out_lines);
    if has_interactive_prompt_block || last_followup_block.is_empty() {
        return (clean, Vec::new());
    }
    (clean, parse_followups_block(last_followup_block))
}

/// A line opening a fenced block: the fence character, its length and the
/// info string. Mirrors CommonMark §4.5.
fn parse_fence_opener(line: &str) -> Option<(u8, usize, &str)> {
    let b = line.as_bytes();
    let mut indent = 0;
    while indent < b.len() && indent < 3 && b[indent] == b' ' {
        indent += 1;
    }
    let rest = &line[indent..];
    let rb = rest.as_bytes();
    if rb.len() < 3 || (rb[0] != b'`' && rb[0] != b'~') {
        return None;
    }
    let ch = rb[0];
    let mut length = 0;
    while length < rb.len() && rb[length] == ch {
        length += 1;
    }
    if length < 3 {
        return None;
    }
    let info = rest[length..].trim();
    // CommonMark §4.5: backtick info strings cannot contain backticks.
    if ch == b'`' && info.contains('`') {
        return None;
    }
    Some((ch, length, info))
}

fn is_fence_closer(line: &str, ch: u8, min_len: usize) -> bool {
    let b = line.as_bytes();
    let mut indent = 0;
    while indent < b.len() && indent < 3 && b[indent] == b' ' {
        indent += 1;
    }
    let rest = &line[indent..];
    let rb = rest.as_bytes();
    let mut n = 0;
    while n < rb.len() && rb[n] == ch {
        n += 1;
    }
    if n < min_len {
        return false;
    }
    rest[n..].trim().is_empty()
}

fn first_info_token(info: &str) -> String {
    info.split_whitespace()
        .next()
        .map(str::to_lowercase)
        .unwrap_or_default()
}

fn clean_stripped_markdown(lines: &[&str]) -> String {
    // Trim trailing blank lines left behind where the trailing fence sat, and
    // collapse runs of 3+ consecutive blank lines down to at most 2.
    let mut collapsed: Vec<&str> = Vec::with_capacity(lines.len());
    let mut blanks = 0;
    for line in lines {
        if line.trim().is_empty() {
            blanks += 1;
            if blanks > 2 {
                continue;
            }
        } else {
            blanks = 0;
        }
        collapsed.push(line);
    }
    while collapsed.last().is_some_and(|l| l.trim().is_empty()) {
        collapsed.pop();
    }
    let start = collapsed
        .iter()
        .position(|l| !l.trim().is_empty())
        .unwrap_or(collapsed.len());
    collapsed[start..].join("\n")
}

/// One entry of a JSON followups block (the keys Go accepts, matched
/// case-insensitively like `encoding/json`).
#[derive(Default)]
struct JsonSuggestedPrompt {
    label: String,
    title: String,
    subtitle: String,
    detail: String,
    prompt: String,
}

/// Go's `encoding/json` string field: case-insensitive key, null/absent is "",
/// any other type is an error.
fn json_string_field(obj: &Map<String, Value>, key: &str) -> Result<String, ()> {
    match obj.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)) {
        None | Some((_, Value::Null)) => Ok(String::new()),
        Some((_, Value::String(s))) => Ok(s.clone()),
        Some(_) => Err(()),
    }
}

/// Decodes a JSON array of entry objects (null entries are zero values).
fn json_entries(arr: &[Value]) -> Result<Vec<JsonSuggestedPrompt>, ()> {
    arr.iter()
        .map(|v| match v {
            Value::Null => Ok(JsonSuggestedPrompt::default()),
            Value::Object(o) => Ok(JsonSuggestedPrompt {
                label: json_string_field(o, "label")?,
                title: json_string_field(o, "title")?,
                subtitle: json_string_field(o, "subtitle")?,
                detail: json_string_field(o, "detail")?,
                prompt: json_string_field(o, "prompt")?,
            }),
            _ => Err(()),
        })
        .collect()
}

fn parse_followups_block(lines: &[&str]) -> Vec<SuggestedPrompt> {
    let raw = lines.join("\n");
    let raw = raw.trim();
    if raw.is_empty() {
        return Vec::new();
    }

    // JSON fallback: either an array of objects or {"items": [...]}.
    if raw.starts_with('[') || raw.starts_with('{') {
        let items = parse_json_followups(raw);
        if !items.is_empty() {
            return items;
        }
    }

    let mut parsed = Vec::new();
    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let trimmed = strip_followup_list_prefix(trimmed);
        if trimmed.is_empty() {
            continue;
        }
        let parts: Vec<&str> = trimmed.splitn(3, '|').map(str::trim).collect();
        let item = match parts.len() {
            3 => SuggestedPrompt {
                label: parts[0].to_owned(),
                subtitle: parts[1].to_owned(),
                prompt: parts[2].to_owned(),
            },
            2 => SuggestedPrompt {
                label: parts[0].to_owned(),
                subtitle: String::new(),
                prompt: parts[1].to_owned(),
            },
            _ => SuggestedPrompt {
                label: parts[0].to_owned(),
                subtitle: String::new(),
                prompt: parts[0].to_owned(),
            },
        };
        parsed.push(item);
    }
    normalize_suggested_prompts(parsed)
}

fn parse_json_followups(raw: &str) -> Vec<SuggestedPrompt> {
    let Ok(value) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };
    let list: Vec<JsonSuggestedPrompt> = if raw.starts_with('[') {
        let Value::Array(arr) = &value else {
            return Vec::new();
        };
        match json_entries(arr) {
            Ok(list) => list,
            Err(()) => {
                // Also accept an array of plain strings.
                let plain: Result<Vec<String>, ()> = arr
                    .iter()
                    .map(|v| match v {
                        Value::String(s) => Ok(s.clone()),
                        Value::Null => Ok(String::new()),
                        _ => Err(()),
                    })
                    .collect();
                match plain {
                    Ok(plain) => plain
                        .into_iter()
                        .map(|s| JsonSuggestedPrompt {
                            label: s.clone(),
                            prompt: s,
                            ..JsonSuggestedPrompt::default()
                        })
                        .collect(),
                    Err(()) => return Vec::new(),
                }
            }
        }
    } else {
        let Value::Object(wrapper) = &value else {
            return Vec::new();
        };
        let mut lists: [Vec<JsonSuggestedPrompt>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for (slot, key) in lists.iter_mut().zip(["items", "followups", "suggestions"]) {
            match wrapper.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)) {
                None | Some((_, Value::Null)) => {}
                Some((_, Value::Array(arr))) => match json_entries(arr) {
                    Ok(l) => *slot = l,
                    Err(()) => return Vec::new(),
                },
                Some(_) => return Vec::new(),
            }
        }
        let [items, followups, suggestions] = lists;
        if !items.is_empty() {
            items
        } else if !followups.is_empty() {
            followups
        } else {
            suggestions
        }
    };

    let parsed = list
        .into_iter()
        .map(|entry| {
            let mut label = entry.label.trim().to_owned();
            if label.is_empty() {
                label = entry.title.trim().to_owned();
            }
            let mut subtitle = entry.subtitle.trim().to_owned();
            if subtitle.is_empty() {
                subtitle = entry.detail.trim().to_owned();
            }
            let mut prompt = entry.prompt.trim().to_owned();
            if prompt.is_empty() {
                prompt = label.clone();
            }
            if label.is_empty() {
                label = prompt.clone();
            }
            SuggestedPrompt {
                label,
                subtitle,
                prompt,
            }
        })
        .collect();
    normalize_suggested_prompts(parsed)
}

fn strip_followup_list_prefix(line: &str) -> &str {
    for prefix in ["- ", "* ", "• "] {
        if let Some(rest) = line.strip_prefix(prefix) {
            return rest.trim();
        }
    }
    // Strip numbered list prefixes like "1. " or "2) ".
    let b = line.as_bytes();
    let mut i = 0;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    if i > 0 && i < b.len() && (b[i] == b'.' || b[i] == b')') {
        let rest = &line[i + 1..];
        if rest.starts_with(' ') || rest.starts_with('\t') {
            return rest.trim();
        }
    }
    line
}

fn normalize_suggested_prompts(input: Vec<SuggestedPrompt>) -> Vec<SuggestedPrompt> {
    let mut out: Vec<SuggestedPrompt> = Vec::with_capacity(input.len().min(MAX_SUGGESTED_PROMPTS));
    let mut seen_prompts = HashSet::new();
    let mut seen_labels = HashSet::new();
    for raw in input {
        let mut label = compact_single_line(&raw.label);
        let mut subtitle = compact_single_line(&raw.subtitle);
        let mut prompt = raw.prompt.trim().to_owned();
        if prompt.is_empty() {
            prompt = label.clone();
        }
        if label.is_empty() {
            label = compact_single_line(&prompt);
        }
        if label.is_empty() || prompt.is_empty() {
            continue;
        }
        label = truncate_runes(&label, MAX_SUGGESTED_PROMPT_LABEL_RUNES);
        subtitle = truncate_runes(&subtitle, MAX_SUGGESTED_PROMPT_SUBTITLE_RUNES);
        prompt = truncate_runes(&prompt, MAX_SUGGESTED_PROMPT_BODY_RUNES);
        if subtitle.to_lowercase() == label.to_lowercase() {
            subtitle.clear();
        }
        let prompt_key = prompt.to_lowercase();
        let label_key = label.to_lowercase();
        if seen_prompts.contains(&prompt_key) || seen_labels.contains(&label_key) {
            continue;
        }
        seen_prompts.insert(prompt_key);
        seen_labels.insert(label_key);
        out.push(SuggestedPrompt {
            label,
            subtitle,
            prompt,
        });
        if out.len() >= MAX_SUGGESTED_PROMPTS {
            break;
        }
    }
    out
}

fn compact_single_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_runes(s: &str, max_runes: usize) -> String {
    if max_runes == 0 || s.chars().count() <= max_runes {
        return s.to_owned();
    }
    s.chars()
        .take(max_runes)
        .collect::<String>()
        .trim()
        .to_owned()
}

#[cfg(test)]
#[path = "chat_suggested_prompts_tests.rs"]
mod tests;
