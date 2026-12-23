//! Chat outline category metadata, markdown code-fence/link extraction, filtering, and counting
//! (`ChatOutlineLogic.swift`).

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use regex::Regex;
use vesper_client_rich_blocks::cards::{
    parse_rb_choices, parse_rb_gallery, parse_rb_product, parse_rb_recommend,
    parse_rb_research_plan, parse_rb_space_move, parse_rb_workflow_run,
};
use vesper_client_rich_blocks::comparisons::parse_rb_diff;
use vesper_client_rich_blocks::data::parse_rb_code_group;
use vesper_client_rich_blocks::interactive::briefing::{RbBriefingItem, parse_rb_briefing};
use vesper_client_store::chat_stream::transcript::{CsSegment, cs_parse_message};

use super::inspector::cc_chat_inspector_stripped_prompt_preview;
use super::rich_block::{ALL_KINDS, cc_chat_rich_block_classify};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum CcChatOutlineCategory {
    All,
    Bookmarks,
    Links,
    Checklists,
    Code,
    Files,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatOutlineCategoryMeta {
    pub label: String,
    pub system_image: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatOutlineItem {
    pub id: String,
    pub category: CcChatOutlineCategory,
    pub message_id: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub badge: Option<String>,
    pub href: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatOutlineCategoryCount {
    pub category: CcChatOutlineCategory,
    pub count: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatOutlineExtractResult {
    pub items: Vec<CcChatOutlineItem>,
    pub seen_links: Vec<String>,
}

/// A message's role as the outline sees it; system messages never produce rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcOutlineRole {
    User,
    Assistant,
    System,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcOutlineAttachment {
    pub id: String,
    pub filename: String,
    pub content_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcOutlineCodeChange {
    pub path: String,
    /// The wire status (`added`, `modified`, `deleted`, `renamed`), shown as written.
    pub status: String,
    pub additions: i64,
    pub deletions: i64,
}

/// The few `ChatMessage` fields the outline reads; `API.ChatMessage` itself isn't visible to Rust.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcOutlineMessage {
    pub id: String,
    pub role: CcOutlineRole,
    pub persona_name: Option<String>,
    pub bookmarked: bool,
    pub body_md: String,
    pub attachments: Vec<CcOutlineAttachment>,
    pub code_changes: Vec<CcOutlineCodeChange>,
    /// Persisted checklist ticks keyed by the item's index as a string.
    pub checklist_state: HashMap<String, bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcOutlineCanvas {
    pub id: String,
    pub title: String,
    pub is_design: bool,
}

const BASE_RICH_NON_CODE_FENCES: &[&str] = &[
    "recommend",
    "gallery",
    "product",
    "choices",
    "dispatch",
    "workflow-run",
    "space-move",
    "research-plan",
    "chart",
    "stats",
    "compare",
    "timeline",
    "tree",
    "graph",
    "plot",
    "datatable",
    "kv",
    "json-tree",
    "http",
    "tabs",
    "details",
    "mermaid",
    "svg-image",
    "svg-steps",
    "app",
    "pdf",
    "playground",
    "canvas",
];

fn md_link_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\[([^\]]+)\]\((https?://[^)\s]+)\)").expect("valid regex"))
}

#[uniffi::export]
pub fn cc_chat_outline_category_meta(category: CcChatOutlineCategory) -> CcChatOutlineCategoryMeta {
    match category {
        CcChatOutlineCategory::All => CcChatOutlineCategoryMeta {
            label: "All".into(),
            system_image: "list.bullet".into(),
        },
        CcChatOutlineCategory::Bookmarks => CcChatOutlineCategoryMeta {
            label: "Pinned".into(),
            system_image: "bookmark.fill".into(),
        },
        CcChatOutlineCategory::Links => CcChatOutlineCategoryMeta {
            label: "Links".into(),
            system_image: "link".into(),
        },
        CcChatOutlineCategory::Checklists => CcChatOutlineCategoryMeta {
            label: "Checklists".into(),
            system_image: "checklist".into(),
        },
        CcChatOutlineCategory::Code => CcChatOutlineCategoryMeta {
            label: "Diffs & Code".into(),
            system_image: "chevron.left.forwardslash.chevron.right".into(),
        },
        CcChatOutlineCategory::Files => CcChatOutlineCategoryMeta {
            label: "Files".into(),
            system_image: "doc.text".into(),
        },
    }
}

#[uniffi::export]
pub fn cc_chat_outline_filter(
    items: Vec<CcChatOutlineItem>,
    category: CcChatOutlineCategory,
    query: String,
) -> Vec<CcChatOutlineItem> {
    let q = query.trim().to_lowercase();
    items
        .into_iter()
        .filter(|item| {
            if category != CcChatOutlineCategory::All && item.category != category {
                return false;
            }
            if q.is_empty() {
                return true;
            }
            item.title.to_lowercase().contains(&q)
                || item
                    .subtitle
                    .as_deref()
                    .map(|s| s.to_lowercase().contains(&q))
                    .unwrap_or(false)
                || item
                    .badge
                    .as_deref()
                    .map(|b| b.to_lowercase().contains(&q))
                    .unwrap_or(false)
        })
        .collect()
}

#[uniffi::export]
pub fn cc_chat_outline_counts(items: Vec<CcChatOutlineItem>) -> Vec<CcChatOutlineCategoryCount> {
    let mut bookmarks = 0i64;
    let mut links = 0i64;
    let mut checklists = 0i64;
    let mut code = 0i64;
    let mut files = 0i64;
    for item in &items {
        match item.category {
            CcChatOutlineCategory::All => {}
            CcChatOutlineCategory::Bookmarks => bookmarks += 1,
            CcChatOutlineCategory::Links => links += 1,
            CcChatOutlineCategory::Checklists => checklists += 1,
            CcChatOutlineCategory::Code => code += 1,
            CcChatOutlineCategory::Files => files += 1,
        }
    }
    vec![
        CcChatOutlineCategoryCount {
            category: CcChatOutlineCategory::All,
            count: items.len() as i64,
        },
        CcChatOutlineCategoryCount {
            category: CcChatOutlineCategory::Bookmarks,
            count: bookmarks,
        },
        CcChatOutlineCategoryCount {
            category: CcChatOutlineCategory::Links,
            count: links,
        },
        CcChatOutlineCategoryCount {
            category: CcChatOutlineCategory::Checklists,
            count: checklists,
        },
        CcChatOutlineCategoryCount {
            category: CcChatOutlineCategory::Code,
            count: code,
        },
        CcChatOutlineCategoryCount {
            category: CcChatOutlineCategory::Files,
            count: files,
        },
    ]
}

#[uniffi::export]
pub fn cc_chat_outline_extract_markdown(
    md: String,
    message_id: String,
    author: String,
    extra_rich_fences: Vec<String>,
    seen_links: Vec<String>,
) -> CcChatOutlineExtractResult {
    let mut rich_set: HashSet<String> = BASE_RICH_NON_CODE_FENCES
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    for tag in extra_rich_fences {
        rich_set.insert(tag);
    }

    let mut seen: HashSet<String> = seen_links.into_iter().collect();
    let mut items = Vec::new();
    let normalized = md.replace("\r\n", "\n");
    let mut in_fence = false;
    let mut fence_idx = 0usize;

    for line in normalized.split('\n') {
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            if !in_fence {
                in_fence = true;
                let info = trimmed[3..]
                    .split_whitespace()
                    .next()
                    .map(|s| s.to_ascii_lowercase())
                    .unwrap_or_default();
                if !info.is_empty() && !rich_set.contains(&info) {
                    items.push(CcChatOutlineItem {
                        id: format!("mdcode:{message_id}:{fence_idx}"),
                        category: CcChatOutlineCategory::Code,
                        message_id: message_id.clone(),
                        title: format!("{info} snippet"),
                        subtitle: Some(author.clone()),
                        badge: Some(info),
                        href: None,
                    });
                    fence_idx += 1;
                }
            } else {
                in_fence = false;
            }
            continue;
        }
        if in_fence {
            continue;
        }
        for cap in md_link_re().captures_iter(line) {
            let label = cap[1].trim();
            let url = cap[2].trim();
            if seen.insert(url.to_string()) {
                let host = host_label(url);
                items.push(CcChatOutlineItem {
                    id: format!("mdlink:{message_id}:{url}"),
                    category: CcChatOutlineCategory::Links,
                    message_id: message_id.clone(),
                    title: if label.is_empty() {
                        host.clone()
                    } else {
                        label.to_string()
                    },
                    subtitle: Some(host),
                    badge: None,
                    href: Some(url.to_string()),
                });
            }
        }
    }

    CcChatOutlineExtractResult {
        items,
        seen_links: seen.into_iter().collect(),
    }
}

fn item(
    id: String,
    category: CcChatOutlineCategory,
    message_id: &str,
    title: String,
    subtitle: Option<String>,
    badge: Option<String>,
    href: Option<String>,
) -> CcChatOutlineItem {
    CcChatOutlineItem {
        id,
        category,
        message_id: message_id.to_string(),
        title,
        subtitle,
        badge,
        href,
    }
}

/// The host of a URL, or empty when it has none: what the cards show instead of the raw link.
fn host_or_empty(raw_url: &str) -> String {
    if !raw_url.contains("://") {
        return String::new();
    }
    let host = host_label(raw_url);
    if host == raw_url { String::new() } else { host }
}

fn joined_non_empty(parts: impl IntoIterator<Item = Option<String>>) -> String {
    parts
        .into_iter()
        .flatten()
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(" \u{b7} ")
}

fn briefing_source_label(entry: &RbBriefingItem) -> Option<String> {
    if let Some(source) = entry.source.as_ref().filter(|s| !s.is_empty()) {
        return Some(source.clone());
    }
    let host = host_or_empty(entry.url.as_deref()?);
    (!host.is_empty()).then_some(host)
}

/// Builds the chat outline: pinned messages, files, code changes, checklists, diffs, code groups,
/// canvases and every link, in message order. Segment indexes in row ids count only the segments
/// the transcript draws, so they match the transcript's own numbering.
#[uniffi::export]
pub fn cc_chat_outline_build(
    messages: Vec<CcOutlineMessage>,
    canvases: Vec<CcOutlineCanvas>,
) -> Vec<CcChatOutlineItem> {
    let mut items = Vec::new();
    let mut seen_links: HashSet<String> = HashSet::new();
    let canvas_by_id: HashMap<&str, &CcOutlineCanvas> =
        canvases.iter().map(|c| (c.id.as_str(), c)).collect();
    let extra_fences: Vec<String> = ALL_KINDS.iter().map(|k| k.fence_tag()).collect();

    for m in messages.iter().filter(|m| m.role != CcOutlineRole::System) {
        let author = match m.role {
            CcOutlineRole::User => "You".to_string(),
            _ => m
                .persona_name
                .clone()
                .unwrap_or_else(|| "Assistant".to_string()),
        };

        if m.bookmarked {
            let preview = cc_chat_inspector_stripped_prompt_preview(m.body_md.clone(), 100);
            items.push(item(
                format!("bm:{}", m.id),
                CcChatOutlineCategory::Bookmarks,
                &m.id,
                if preview.is_empty() {
                    "Message".into()
                } else {
                    preview
                },
                Some(author.clone()),
                Some("Pinned".into()),
                None,
            ));
        }

        for att in &m.attachments {
            let ext = att
                .content_type
                .split('/')
                .rfind(|part| !part.is_empty())
                .map_or_else(|| "FILE".to_string(), str::to_uppercase);
            items.push(item(
                format!("att:{}:{}", m.id, att.id),
                CcChatOutlineCategory::Files,
                &m.id,
                att.filename.clone(),
                Some(author.clone()),
                Some(ext),
                None,
            ));
        }

        for ch in &m.code_changes {
            items.push(item(
                format!("chg:{}:{}", m.id, ch.path),
                CcChatOutlineCategory::Code,
                &m.id,
                ch.path.clone(),
                Some(format!("{author} \u{b7} {}", ch.status)),
                Some(format!("+{} -{}", ch.additions, ch.deletions)),
                None,
            ));
        }

        let parsed = cs_parse_message(
            m.body_md.clone(),
            m.role == CcOutlineRole::Assistant,
            vec![],
            None,
            false,
        );
        let mut seg_idx = 0usize;
        for seg in &parsed.segments {
            let idx = seg_idx;
            match seg {
                CsSegment::Markdown { text } => {
                    let extracted = cc_chat_outline_extract_markdown(
                        text.clone(),
                        m.id.clone(),
                        author.clone(),
                        extra_fences.clone(),
                        seen_links.iter().cloned().collect(),
                    );
                    items.extend(extracted.items);
                    seen_links.extend(extracted.seen_links);
                }
                CsSegment::Checklist { items: rows } => {
                    let done = rows
                        .iter()
                        .filter(|row| {
                            m.checklist_state
                                .get(&row.index.to_string())
                                .copied()
                                .unwrap_or(row.default_checked)
                        })
                        .count();
                    items.push(item(
                        format!("chk:{}:{idx}", m.id),
                        CcChatOutlineCategory::Checklists,
                        &m.id,
                        rows.first()
                            .map_or_else(|| "Checklist".to_string(), |row| row.text.clone()),
                        Some(format!("{author} \u{b7} {done}/{} completed", rows.len())),
                        Some(format!("{done}/{}", rows.len())),
                        None,
                    ));
                }
                CsSegment::Canvas { id } => {
                    let canvas = canvas_by_id.get(id.as_str());
                    items.push(item(
                        format!("canvas:{}:{id}:{idx}", m.id),
                        CcChatOutlineCategory::Files,
                        &m.id,
                        canvas.map_or_else(|| "Canvas".to_string(), |c| c.title.clone()),
                        Some(author.clone()),
                        Some(
                            if canvas.is_some_and(|c| c.is_design) {
                                "Design"
                            } else {
                                "Doc"
                            }
                            .into(),
                        ),
                        None,
                    ));
                }
                CsSegment::RecommendGroup { sources } => {
                    let cards: Vec<_> = sources
                        .iter()
                        .filter_map(|s| parse_rb_recommend(s.clone()))
                        .collect();
                    if cards.is_empty() {
                        continue;
                    }
                    for card in cards {
                        if !seen_links.insert(card.url.clone()) {
                            continue;
                        }
                        items.push(item(
                            format!("link:{}:{}", m.id, card.url),
                            CcChatOutlineCategory::Links,
                            &m.id,
                            host_or_empty(&card.url),
                            Some(if card.note.is_empty() {
                                card.url.clone()
                            } else {
                                card.note.clone()
                            }),
                            Some("Recommend".into()),
                            Some(card.url),
                        ));
                    }
                }
                CsSegment::RichBlockFence { kind, source } => {
                    let Some(rich) = cc_chat_rich_block_classify(Some(kind.clone()))
                        .filter(|k| &k.fence_tag() == kind)
                    else {
                        continue;
                    };
                    if rich == super::rich_block::CcChatRichBlockKind::Briefing
                        && let Ok(briefing) = parse_rb_briefing(source.clone())
                    {
                        for entry in briefing.items {
                            let Some(url) = entry.url.clone() else {
                                continue;
                            };
                            if !seen_links.insert(url.clone()) {
                                continue;
                            }
                            items.push(item(
                                format!("link:{}:{url}", m.id),
                                CcChatOutlineCategory::Links,
                                &m.id,
                                entry.headline.clone(),
                                Some(joined_non_empty([
                                    briefing_source_label(&entry),
                                    entry.meta.clone(),
                                ])),
                                Some(entry.tag.clone().unwrap_or_else(|| "Briefing".into())),
                                Some(url),
                            ));
                        }
                    }
                }
                CsSegment::SpecialFence { kind, source, info } => {
                    if !special_fence_is_drawn(kind, source) {
                        continue;
                    }
                    match kind.as_str() {
                        "diff" => {
                            if let Ok(spec) = parse_rb_diff(source.clone(), info.clone()) {
                                items.push(item(
                                    format!("diff:{}:{idx}", m.id),
                                    CcChatOutlineCategory::Code,
                                    &m.id,
                                    spec.title.unwrap_or_else(|| "Diff".into()),
                                    Some(author.clone()),
                                    Some("diff".into()),
                                    None,
                                ));
                            }
                        }
                        "code-group" => {
                            if let Ok(spec) = parse_rb_code_group(source.clone()) {
                                items.push(item(
                                    format!("cg:{}:{idx}", m.id),
                                    CcChatOutlineCategory::Code,
                                    &m.id,
                                    spec.title.unwrap_or_else(|| "Code group".into()),
                                    Some(author.clone()),
                                    Some(format!("{} files", spec.tabs.len())),
                                    None,
                                ));
                            }
                        }
                        "gallery" => {
                            for entry in parse_rb_gallery(source.clone())
                                .map(|g| g.items)
                                .unwrap_or_default()
                            {
                                let Some(u) = entry.url.clone().or(entry.image.clone()) else {
                                    continue;
                                };
                                if !seen_links.insert(u.clone()) {
                                    continue;
                                }
                                items.push(item(
                                    format!("link:{}:{u}", m.id),
                                    CcChatOutlineCategory::Links,
                                    &m.id,
                                    entry.caption.unwrap_or_else(|| host_or_empty(&u)),
                                    Some(entry.source.unwrap_or_else(|| host_or_empty(&u))),
                                    Some("Image".into()),
                                    Some(u),
                                ));
                            }
                        }
                        "product" => {
                            for entry in parse_rb_product(source.clone())
                                .map(|p| p.items)
                                .unwrap_or_default()
                            {
                                let Some(u) = entry.url.clone().or(entry.image.clone()) else {
                                    continue;
                                };
                                if !seen_links.insert(u.clone()) {
                                    continue;
                                }
                                items.push(item(
                                    format!("link:{}:{u}", m.id),
                                    CcChatOutlineCategory::Links,
                                    &m.id,
                                    entry.name,
                                    Some(joined_non_empty([entry.price, Some(host_or_empty(&u))])),
                                    Some("Product".into()),
                                    Some(u),
                                ));
                            }
                        }
                        _ => {}
                    }
                }
                CsSegment::Embedded { .. } | CsSegment::Pdf { .. } | CsSegment::Callout { .. } => {}
            }
            seg_idx += 1;
        }

        for source in parsed.sources.iter().filter(|s| !s.url.is_empty()) {
            if !seen_links.insert(source.url.clone()) {
                continue;
            }
            items.push(item(
                format!("src:{}:{}", m.id, source.url),
                CcChatOutlineCategory::Links,
                &m.id,
                if source.title.is_empty() {
                    host_or_empty(&source.url)
                } else {
                    source.title.clone()
                },
                Some(host_or_empty(&source.url)),
                source.number.map(|n| format!("[{n}]")),
                Some(source.url.clone()),
            ));
        }
    }

    items
}

/// Whether the transcript draws this special fence at all. The visualization fences always draw
/// (a bad spec shows an error banner); the optional-card fences vanish when their card won't parse.
fn special_fence_is_drawn(kind: &str, source: &str) -> bool {
    match kind {
        "chart" | "stats" | "diff" | "compare" | "timeline" | "tree" | "compare-images"
        | "graph" | "plot" | "map" | "datatable" | "code-group" | "kv" | "json-tree" | "http"
        | "tabs" | "details" => true,
        "choices" => parse_rb_choices(source.to_string()).is_some(),
        "gallery" => parse_rb_gallery(source.to_string()).is_some(),
        "product" => parse_rb_product(source.to_string()).is_some(),
        "workflow-run" => parse_rb_workflow_run(source.to_string()).is_some(),
        "space-move" => parse_rb_space_move(source.to_string()).is_some(),
        "research-plan" => parse_rb_research_plan(source.to_string()).is_some(),
        _ => false,
    }
}

fn host_label(raw_url: &str) -> String {
    let Some((_, after_scheme)) = raw_url.split_once("://") else {
        return raw_url.to_string();
    };
    let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority.rsplit('@').next().unwrap_or("");
    let host = host_port.split(':').next().unwrap_or("");
    if host.is_empty() {
        raw_url.to_string()
    } else {
        host.strip_prefix("www.").unwrap_or(host).to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_code_fences_and_links_skipping_rich_blocks() {
        let md =
            "See [Docs](https://www.swift.org/docs)\n```swift\nlet x = 1\n```\n```chart\n{}\n```";
        let res =
            cc_chat_outline_extract_markdown(md.into(), "m1".into(), "Judy".into(), vec![], vec![]);
        assert_eq!(res.items.len(), 2);
        assert_eq!(res.items[0].category, CcChatOutlineCategory::Links);
        assert_eq!(res.items[0].title, "Docs");
        assert_eq!(res.items[1].category, CcChatOutlineCategory::Code);
        assert_eq!(res.items[1].badge, Some("swift".into()));

        let filtered = cc_chat_outline_filter(
            res.items.clone(),
            CcChatOutlineCategory::Code,
            "swift".into(),
        );
        assert_eq!(filtered.len(), 1);
        let counts = cc_chat_outline_counts(res.items);
        assert_eq!(
            counts
                .iter()
                .find(|c| c.category == CcChatOutlineCategory::All)
                .unwrap()
                .count,
            2
        );
    }

    fn message(id: &str, role: CcOutlineRole, body: &str) -> CcOutlineMessage {
        CcOutlineMessage {
            id: id.into(),
            role,
            persona_name: Some("Judy".into()),
            bookmarked: false,
            body_md: body.into(),
            attachments: vec![],
            code_changes: vec![],
            checklist_state: HashMap::new(),
        }
    }

    fn ids(items: &[CcChatOutlineItem]) -> Vec<&str> {
        items.iter().map(|i| i.id.as_str()).collect()
    }

    #[test]
    fn build_covers_message_metadata_and_skips_system_messages() {
        let mut user = message("u1", CcOutlineRole::User, "\n  Pin me please  \nmore");
        user.bookmarked = true;
        user.attachments = vec![
            CcOutlineAttachment {
                id: "a1".into(),
                filename: "shot.png".into(),
                content_type: "image/png".into(),
            },
            CcOutlineAttachment {
                id: "a2".into(),
                filename: "blob".into(),
                content_type: String::new(),
            },
        ];
        user.code_changes = vec![CcOutlineCodeChange {
            path: "a.rs".into(),
            status: "modified".into(),
            additions: 3,
            deletions: 1,
        }];
        let system = message("s1", CcOutlineRole::System, "[a](https://x.dev)");
        let empty_pin = {
            let mut m = message("e1", CcOutlineRole::Assistant, "");
            m.bookmarked = true;
            m.persona_name = None;
            m
        };
        let items = cc_chat_outline_build(vec![user, system, empty_pin], vec![]);
        assert_eq!(
            ids(&items),
            ["bm:u1", "att:u1:a1", "att:u1:a2", "chg:u1:a.rs", "bm:e1"]
        );
        assert_eq!(items[0].title, "Pin me please");
        assert_eq!(items[0].subtitle.as_deref(), Some("You"));
        assert_eq!(items[0].badge.as_deref(), Some("Pinned"));
        assert_eq!(items[1].badge.as_deref(), Some("PNG"));
        assert_eq!(items[2].badge.as_deref(), Some("FILE"));
        assert_eq!(items[3].subtitle.as_deref(), Some("You \u{b7} modified"));
        assert_eq!(items[3].badge.as_deref(), Some("+3 -1"));
        assert_eq!(items[4].title, "Message");
        assert_eq!(items[4].subtitle.as_deref(), Some("Assistant"));
    }

    #[test]
    fn build_numbers_segments_by_what_the_transcript_draws() {
        let canvas_id = "11111111-1111-4111-8111-111111111111";
        let body = format!(
            "- [x] ship it\n- [ ] test it\n\n```diff\n--- a\n+++ b\n@@ -1 +1 @@\n-x\n+y\n```\n\n```code-group\n{{\"title\":\"Pair\",\"tabs\":[{{\"label\":\"a\",\"code\":\"1\"}},{{\"label\":\"b\",\"code\":\"2\"}}]}}\n```\n\n```canvas\n{canvas_id}\n```\n"
        );
        let mut m = message("m1", CcOutlineRole::Assistant, &body);
        m.checklist_state = HashMap::from([("1".to_string(), true)]);
        let canvases = vec![CcOutlineCanvas {
            id: canvas_id.into(),
            title: "Plan".into(),
            is_design: true,
        }];
        let items = cc_chat_outline_build(vec![m], canvases);
        let chk = items.iter().find(|i| i.id.starts_with("chk:")).unwrap();
        assert_eq!(chk.title, "ship it");
        assert_eq!(chk.badge.as_deref(), Some("2/2"));
        assert_eq!(chk.subtitle.as_deref(), Some("Judy \u{b7} 2/2 completed"));
        let cg = items.iter().find(|i| i.id.starts_with("cg:")).unwrap();
        assert_eq!(cg.title, "Pair");
        assert_eq!(cg.badge.as_deref(), Some("2 files"));
        assert!(items.iter().any(|i| i.id.starts_with("diff:m1:")));
        let canvas = items.iter().find(|i| i.id.starts_with("canvas:")).unwrap();
        assert_eq!(canvas.title, "Plan");
        assert_eq!(canvas.badge.as_deref(), Some("Design"));
    }

    #[test]
    fn build_collects_each_link_once_across_cards_sources_and_markdown() {
        let body = concat!(
            "See [Docs](https://www.swift.org/docs) and again [Docs](https://www.swift.org/docs).\n\n",
            "```recommend\nhttps://example.com/a\nWorth a read\n```\n\n",
            "```gallery\n{\"items\":[{\"image\":\"https://img.example.com/p.png\",\"caption\":\"Pic\"}]}\n```\n\n",
            "```product\n{\"items\":[{\"name\":\"Widget\",\"url\":\"https://shop.example.com/w\",\"price\":\"$5\"}]}\n```\n\n",
            "```briefing\n{\"items\":[{\"headline\":\"News\",\"url\":\"https://news.example.com/n\",\"meta\":\"today\"}]}\n```\n\n",
            "Sources:\n1. [Docs](https://www.swift.org/docs)\n2. [Other](https://other.dev/x)\n"
        );
        let items =
            cc_chat_outline_build(vec![message("m1", CcOutlineRole::Assistant, body)], vec![]);
        let links: Vec<_> = items
            .iter()
            .filter(|i| i.category == CcChatOutlineCategory::Links)
            .collect();
        let hrefs: Vec<_> = links.iter().filter_map(|i| i.href.as_deref()).collect();
        assert_eq!(
            hrefs,
            [
                "https://www.swift.org/docs",
                "https://example.com/a",
                "https://img.example.com/p.png",
                "https://shop.example.com/w",
                "https://news.example.com/n",
                "https://other.dev/x",
            ]
        );
        assert_eq!(links[1].title, "example.com");
        assert_eq!(links[1].subtitle.as_deref(), Some("Worth a read"));
        assert_eq!(links[1].badge.as_deref(), Some("Recommend"));
        assert_eq!(links[2].title, "Pic");
        assert_eq!(links[2].badge.as_deref(), Some("Image"));
        assert_eq!(
            links[3].subtitle.as_deref(),
            Some("$5 \u{b7} shop.example.com")
        );
        assert_eq!(
            links[4].subtitle.as_deref(),
            Some("news.example.com \u{b7} today")
        );
        assert_eq!(links[4].badge.as_deref(), Some("Briefing"));
        assert_eq!(links[5].badge.as_deref(), Some("[2]"));
    }
}
