//! Right-rail Knowledge Inspector logic: markdown heading extraction with UTF-16 offsets,
//! word/char/reading-time stats, outline section builders, screen labels, and tab model builder.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutlineHeading {
    pub index: i64,
    pub level: i64,
    pub text: String,
    pub segment_index: i64,
    pub utf16_location: i64,
    pub utf16_length: i64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProseSegmentInput {
    pub segment_index: i64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentStats {
    pub words: usize,
    pub characters: usize,
    pub reading_minutes: usize,
}

/// Computes word count, character count, and estimated reading time (at 200 wpm, min 1 when non-empty).
pub fn document_stats(markdown: &str) -> DocumentStats {
    let words = markdown.split_whitespace().count();
    let characters = markdown.chars().count();
    let reading_minutes = if words == 0 { 0 } else { words.div_ceil(200) };
    DocumentStats {
        words,
        characters,
        reading_minutes,
    }
}

/// Scans ATX headings (`#` .. `######`) in a single prose segment, skipping YAML frontmatter
/// and fenced code blocks, computing exact UTF-16 line offsets and lengths.
fn scan_headings_in_text(text: &str, segment_index: i64, start_index: i64) -> Vec<OutlineHeading> {
    if !text.contains('#') {
        return Vec::new();
    }

    // Split into lines keeping track of UTF-16 offsets (excluding line break characters).
    let mut lines: Vec<(&str, usize, usize)> = Vec::new();
    let mut utf16_pos: usize = 0;
    let mut start_byte: usize = 0;
    let bytes = text.as_bytes();
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx] == b'\n' || bytes[idx] == b'\r' {
            let line = &text[start_byte..idx];
            let line_u16 = line.encode_utf16().count();
            lines.push((line, utf16_pos, line_u16));
            utf16_pos += line_u16;
            if bytes[idx] == b'\r' && idx + 1 < bytes.len() && bytes[idx + 1] == b'\n' {
                utf16_pos += 2;
                idx += 2;
            } else {
                utf16_pos += 1;
                idx += 1;
            }
            start_byte = idx;
        } else {
            idx += 1;
        }
    }
    if start_byte <= bytes.len() {
        let line = &text[start_byte..];
        let line_u16 = line.encode_utf16().count();
        lines.push((line, utf16_pos, line_u16));
    }

    let mut line_index = 0usize;
    if let Some((first, _, _)) = lines.first()
        && *first == "---"
    {
        let mut j = 1;
        while j < lines.len() {
            if lines[j].0 == "---" || lines[j].0 == "..." {
                line_index = j + 1;
                break;
            }
            j += 1;
        }
    }

    let mut open_fence_char: Option<char> = None;
    let mut open_fence_len: usize = 0;
    let mut out = Vec::new();
    let mut next_idx = start_index;

    while line_index < lines.len() {
        let (line, u16_loc, u16_len) = lines[line_index];
        line_index += 1;

        let leading_spaces = line.bytes().take_while(|&b| b == b' ').count();
        let after_indent = &line[leading_spaces..];

        // Check fenced code block open/close (up to 3 leading spaces).
        if leading_spaces <= 3
            && let Some(first_ch) = after_indent.chars().next()
            && (first_ch == '`' || first_ch == '~')
        {
            let marker_len = after_indent.chars().take_while(|&c| c == first_ch).count();
            if marker_len >= 3 {
                let info = after_indent[marker_len..].trim();
                if let Some(cur) = open_fence_char {
                    if first_ch == cur && marker_len >= open_fence_len && info.is_empty() {
                        open_fence_char = None;
                        open_fence_len = 0;
                    }
                    continue;
                } else if first_ch != '`' || !info.contains('`') {
                    open_fence_char = Some(first_ch);
                    open_fence_len = marker_len;
                    continue;
                }
            }
        }

        if open_fence_char.is_some() {
            continue;
        }

        if leading_spaces <= 3 && after_indent.starts_with('#') {
            let level = after_indent.bytes().take_while(|&b| b == b'#').count();
            if (1..=6).contains(&level) {
                let rest = &after_indent[level..];
                if rest.starts_with(' ') || rest.starts_with('\t') {
                    let mut content = rest.trim();
                    // Strip optional closing ATX hashes preceded by space
                    if let Some(stripped) = strip_closing_hashes(content) {
                        content = stripped;
                    }
                    let trimmed = content.trim();
                    if !trimmed.is_empty() {
                        out.push(OutlineHeading {
                            index: next_idx,
                            level: level as i64,
                            text: trimmed.to_string(),
                            segment_index,
                            utf16_location: u16_loc as i64,
                            utf16_length: u16_len as i64,
                        });
                        next_idx += 1;
                    }
                }
            }
        }
    }

    out
}

fn strip_closing_hashes(s: &str) -> Option<&str> {
    let trimmed_end = s.trim_end_matches('#');
    if trimmed_end.len() < s.len()
        && (trimmed_end.is_empty() || trimmed_end.ends_with(' ') || trimmed_end.ends_with('\t'))
    {
        Some(trimmed_end.trim_end())
    } else {
        None
    }
}

pub fn extract_headings(segments: &[ProseSegmentInput]) -> Vec<OutlineHeading> {
    let mut all = Vec::new();
    for seg in segments {
        let mut found = scan_headings_in_text(&seg.text, seg.segment_index, all.len() as i64);
        all.append(&mut found);
    }
    all
}

pub fn parse_heading_index(item_id: &str) -> Option<i64> {
    let (prefix, _) = item_id.split_once(':')?;
    prefix.parse::<i64>().ok()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutlineRow {
    pub id: String,
    pub title: String,
    pub trailing: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutlineSectionPayload {
    pub id: String,
    pub title: String,
    pub aside: Option<String>,
    pub empty_text: Option<String>,
    pub rows: Vec<OutlineRow>,
}

pub fn build_outline_section(headings: &[OutlineHeading]) -> OutlineSectionPayload {
    if headings.is_empty() {
        return OutlineSectionPayload {
            id: "outline".to_string(),
            title: "Outline".to_string(),
            aside: None,
            empty_text: Some("No headings yet. Start a line with # to add one.".to_string()),
            rows: Vec::new(),
        };
    }
    let top_level = headings.iter().map(|h| h.level).min().unwrap_or(1);
    let rows = headings
        .iter()
        .map(|h| {
            let depth = (h.level - top_level).max(0) as usize;
            let title = if depth > 0 {
                format!("{}↳ {}", "  ".repeat(depth), h.text)
            } else {
                h.text.clone()
            };
            OutlineRow {
                id: format!("{}:{}", h.index, h.text),
                title,
                trailing: format!("H{}", h.level),
            }
        })
        .collect();
    OutlineSectionPayload {
        id: "outline".to_string(),
        title: "Outline".to_string(),
        aside: Some(headings.len().to_string()),
        empty_text: None,
        rows,
    }
}

pub fn screen_label(kind: &str, start_kind: Option<&str>, folder: Option<&str>) -> String {
    match kind {
        "home" => "Home".to_string(),
        "graph" => "Graph".to_string(),
        "connect" => "Connect".to_string(),
        "search" => "Search".to_string(),
        "start" => match start_kind.unwrap_or("document") {
            "sheet" => "Sheets".to_string(),
            "deck" => "Decks".to_string(),
            "design" => "Designs".to_string(),
            _ => "Documents".to_string(),
        },
        "page" => "Page".to_string(),
        "base" => "Base".to_string(),
        "folderBase" => {
            let f = folder.unwrap_or("");
            if f.is_empty() {
                "Base".to_string()
            } else {
                format!("{f} Base")
            }
        }
        "legacyWiki" => "Wiki".to_string(),
        "attachment" => "Attachment".to_string(),
        _ => "Home".to_string(),
    }
}

pub fn parse_general_chat_id(payload_json: Option<&str>) -> Option<String> {
    let raw = payload_json?;
    let val: serde_json::Value = serde_json::from_str(raw).ok()?;
    let chat_id = val.get("chatId")?.as_str()?;
    if chat_id.is_empty() {
        None
    } else {
        Some(chat_id.to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectorTabSpec {
    pub id: String,
    pub label: String,
    pub icon: String,
    pub unread: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectorModelSpec {
    pub active_tab_id: String,
    pub tabs: Vec<InspectorTabSpec>,
}

pub fn build_inspector_tabs(
    is_page: bool,
    show_outline: bool,
    pending_reviews: usize,
    active_tab_id: &str,
) -> InspectorModelSpec {
    let mut tabs = vec![InspectorTabSpec {
        id: "chat".to_string(),
        label: "Chat".to_string(),
        icon: "msg".to_string(),
        unread: None,
    }];
    if is_page {
        if show_outline {
            tabs.push(InspectorTabSpec {
                id: "outline".to_string(),
                label: "Outline".to_string(),
                icon: "outline".to_string(),
                unread: None,
            });
        }
        tabs.extend([
            InspectorTabSpec {
                id: "links".to_string(),
                label: "Links".to_string(),
                icon: "link".to_string(),
                unread: None,
            },
            InspectorTabSpec {
                id: "related".to_string(),
                label: "Related".to_string(),
                icon: "search".to_string(),
                unread: None,
            },
            InspectorTabSpec {
                id: "properties".to_string(),
                label: "Properties".to_string(),
                icon: "sliders".to_string(),
                unread: None,
            },
            InspectorTabSpec {
                id: "query".to_string(),
                label: "Query".to_string(),
                icon: "table".to_string(),
                unread: None,
            },
            InspectorTabSpec {
                id: "history".to_string(),
                label: "History".to_string(),
                icon: "history".to_string(),
                unread: None,
            },
            InspectorTabSpec {
                id: "reviews".to_string(),
                label: "Reviews".to_string(),
                icon: "reviews".to_string(),
                unread: if pending_reviews > 0 {
                    Some(true)
                } else {
                    None
                },
            },
        ]);
    }
    let resolved_active_id = if tabs.iter().any(|t| t.id == active_tab_id) {
        active_tab_id.to_string()
    } else {
        tabs.first()
            .map(|t| t.id.clone())
            .unwrap_or_else(|| "chat".to_string())
    };
    InspectorModelSpec {
        active_tab_id: resolved_active_id,
        tabs,
    }
}

#[derive(Debug, Deserialize)]
struct ExtractHeadingsInput {
    segments: Vec<ProseSegmentInput>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ParseHeadingIndexInput {
    item_id: String,
}

#[derive(Debug, Deserialize)]
struct BuildOutlineInput {
    headings: Vec<OutlineHeading>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ScreenLabelInput {
    kind: String,
    #[serde(default)]
    start_kind: Option<String>,
    #[serde(default)]
    folder: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ParseGeneralChatInput {
    payload_json: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BuildTabsInput {
    is_page: bool,
    show_outline: bool,
    pending_reviews: usize,
    active_tab_id: String,
}

#[derive(Debug, Deserialize)]
struct StatsInput {
    markdown: String,
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "inspector.extract_headings" => {
            let input: ExtractHeadingsInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&extract_headings(&input.segments)).map_err(|e| e.to_string())
        }
        "inspector.parse_heading_index" => {
            let input: ParseHeadingIndexInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&serde_json::json!({
                "index": parse_heading_index(&input.item_id)
            }))
            .map_err(|e| e.to_string())
        }
        "inspector.build_outline" => {
            let input: BuildOutlineInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&build_outline_section(&input.headings))
                .map_err(|e| e.to_string())
        }
        "inspector.screen_label" => {
            let input: ScreenLabelInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let label = screen_label(
                &input.kind,
                input.start_kind.as_deref(),
                input.folder.as_deref(),
            );
            serde_json::to_string(&serde_json::json!({ "label": label })).map_err(|e| e.to_string())
        }
        "inspector.parse_general_chat_id" => {
            let input: ParseGeneralChatInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let chat_id = parse_general_chat_id(input.payload_json.as_deref());
            serde_json::to_string(&serde_json::json!({ "chatId": chat_id }))
                .map_err(|e| e.to_string())
        }
        "inspector.build_tabs" => {
            let input: BuildTabsInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let spec = build_inspector_tabs(
                input.is_page,
                input.show_outline,
                input.pending_reviews,
                &input.active_tab_id,
            );
            serde_json::to_string(&spec).map_err(|e| e.to_string())
        }
        "inspector.stats" => {
            let input: StatsInput = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&document_stats(&input.markdown)).map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown inspector op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_headings_skips_fences_and_computes_utf16_offsets() {
        let md = "# Top Title\n\nIntro 🚀.\n\n```markdown\n# Not A Heading\n```\n\n## Details";
        let headings = extract_headings(&[ProseSegmentInput {
            segment_index: 0,
            text: md.to_string(),
        }]);
        assert_eq!(headings.len(), 2);
        assert_eq!(headings[0].level, 1);
        assert_eq!(headings[0].text, "Top Title");
        assert_eq!(headings[0].utf16_location, 0);
        assert_eq!(headings[0].utf16_length, 11);
        assert_eq!(headings[1].level, 2);
        assert_eq!(headings[1].text, "Details");
        // Rocket emoji is 2 UTF-16 code units
        let expected_loc = md[..md.find("## Details").unwrap()].encode_utf16().count() as i64;
        assert_eq!(headings[1].utf16_location, expected_loc);
        assert_eq!(parse_heading_index("2:After Table"), Some(2));
        assert_eq!(parse_heading_index("invalid"), None);
    }

    #[test]
    fn outline_indentation_and_tabs_builder() {
        let headings = vec![
            OutlineHeading {
                index: 0,
                level: 2,
                text: "Overview".into(),
                segment_index: 0,
                utf16_location: 0,
                utf16_length: 11,
            },
            OutlineHeading {
                index: 1,
                level: 3,
                text: "Architecture".into(),
                segment_index: 0,
                utf16_location: 12,
                utf16_length: 16,
            },
        ];
        let sec = build_outline_section(&headings);
        assert_eq!(sec.aside.as_deref(), Some("2"));
        assert_eq!(sec.rows[0].title, "Overview");
        assert_eq!(sec.rows[1].title, "  ↳ Architecture");

        let tabs = build_inspector_tabs(true, false, 1, "outline");
        assert_eq!(tabs.active_tab_id, "chat");
        assert_eq!(tabs.tabs.last().unwrap().unread, Some(true));
        assert_eq!(
            parse_general_chat_id(Some("{\"chatId\":\"c-42\"}")),
            Some("c-42".into())
        );
    }
}
