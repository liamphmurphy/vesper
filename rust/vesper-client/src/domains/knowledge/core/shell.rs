//! Knowledge Shell domain logic: routing, explorer tree, flattening, decor, filtering,
//! drag-to-move, multi-select, bulk plans, search filter, properties, home/start/capture,
//! editor target seam, and Obsidian vault import helpers.
//! Mirrors `macos/Sources/VesperCore/Native/KnowledgeShellLogic.swift`.

use crate::domains::knowledge::core::types::{
    KnowledgeAttachmentWire, KnowledgeEmbedWire, KnowledgeImportJobWire, KnowledgeImportResultWire,
    KnowledgeNetworkWire, KnowledgePageInputWire, KnowledgePageRowDto, KnowledgeVaultEntryWire,
    KnowledgeVaultPlanWire, contains_folded, encode_query_items, fold_diacritics_lower,
    natural_standard_cmp, normalize_folder_path, percent_encode_unreserved,
};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Number, Value};
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::OnceLock;

pub const ATTACHMENTS_FOLDER_NAME: &str = "attachments";
const DRAG_PAYLOAD_PREFIX: &str = "vesper-knowledge-drag:";
const TITLE_PREFIX_SEPARATORS: &[&str] = &[" - ", " \u{2014} ", " \u{2013} ", ": "];
const TITLE_PREFIX_MAX_LENGTH: usize = 24;

// MARK: - Wire Models

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KnowledgeTreeFolderWire {
    pub name: String,
    pub path: String,
    #[serde(default)]
    pub folders: Vec<KnowledgeTreeFolderWire>,
    #[serde(default)]
    pub pages: Vec<KnowledgePageRowDto>,
    #[serde(default)]
    pub attachments: Vec<KnowledgeAttachmentWire>,
    #[serde(default)]
    pub count: i64,
    #[serde(default)]
    pub word_count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum KnowledgeExplorerRowKindWire {
    Folder {
        folder: KnowledgeTreeFolderWire,
    },
    Page {
        page: KnowledgePageRowDto,
    },
    Attachment {
        attachment: KnowledgeAttachmentWire,
    },
    ShowMore {
        folder_path: String,
        hidden_count: i64,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KnowledgeExplorerRowWire {
    pub id: String,
    pub depth: i64,
    pub kind: KnowledgeExplorerRowKindWire,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct KnowledgeExplorerDecorWire {
    pub title_prefixes: BTreeMap<String, String>,
    pub shared_folders: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KnowledgeDragItemWire {
    pub kind: String,
    pub id: String,
    pub path: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ref_val: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// Wire format matching Swift's `KnowledgeDragItem` (`Codable` synthesized keys).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KnowledgeDragItemSwiftWire {
    pub kind: String,
    pub id: String,
    pub path: String,
    pub title: String,
    #[serde(rename = "ref", default, skip_serializing_if = "Option::is_none")]
    pub ref_val: Option<String>,
    #[serde(
        rename = "contentType",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub content_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum KnowledgeDestinationWire {
    Home,
    Start { kind: String },
    Search { initial_query: Option<String> },
    Connect,
    Graph,
    Base { id: String },
    FolderBase { folder: String },
    Page { id: String },
    Attachment { id: String },
    LegacyWiki { path: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum KnowledgeMovePlanWire {
    MovePage {
        id: String,
        new_path: String,
        title: Option<String>,
    },
    MoveFolder {
        from: String,
        to: String,
        updated_expanded: Vec<String>,
    },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct KnowledgeSelectionWire {
    #[serde(default)]
    pub selected: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focused: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KnowledgeSearchFilterWire {
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub tag: String,
    #[serde(default)]
    pub folder: String,
    #[serde(default)]
    pub property_key: String,
    #[serde(default)]
    pub property_value: String,
    #[serde(default)]
    pub audience: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub orphans_only: bool,
    #[serde(default)]
    pub unresolved_only: bool,
    #[serde(default)]
    pub include_agent: bool,
    #[serde(default = "default_limit")]
    pub limit: i64,
    #[serde(default)]
    pub offset: i64,
}

fn default_limit() -> i64 {
    100
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KnowledgePageQueryWire {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audience: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub properties: Option<BTreeMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orphans: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unresolved: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_agent: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TagCountWire {
    pub tag: String,
    pub count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PropertyEntryWire {
    pub key: String,
    pub value: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KnowledgeUnresolvedSourceWire {
    pub id: String,
    pub title: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KnowledgeUnresolvedTargetWire {
    pub name: String,
    pub sources: Vec<KnowledgeUnresolvedSourceWire>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KnowledgeHomeSummaryWire {
    pub pages_to_review: Vec<KnowledgePageRowDto>,
    pub inbox_captures: Vec<KnowledgePageRowDto>,
    pub agent_proposals: Vec<KnowledgePageRowDto>,
    pub latest_page: Option<KnowledgePageRowDto>,
    pub other_recent_pages: Vec<KnowledgePageRowDto>,
    pub kind_counts: BTreeMap<String, i64>,
    pub top_tags: Vec<TagCountWire>,
    pub unresolved_count: i64,
    pub orphan_count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum KnowledgePageContentTargetWire {
    Sheet {
        workbook_id: String,
        hosted_path: String,
    },
    Deck {
        canvas_id: String,
        hosted_path: String,
    },
    Design {
        canvas_id: String,
        hosted_path: String,
    },
    Pdf {
        source_path: String,
        title: String,
    },
    HostedPage {
        hosted_path: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KnowledgeImportEntryClassificationWire {
    pub filter: String,
    pub note: String,
    pub symbol: String,
    pub tone: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KnowledgeImportReportSummaryWire {
    pub created_or_updated: i64,
    pub unchanged: i64,
    pub conflicts: i64,
    pub skipped_or_failed: i64,
    pub failures: Vec<KnowledgeImportResultWire>,
}

// MARK: - 1. Routing

pub fn destination(
    screen: &str,
    path: &str,
    params: &HashMap<String, String>,
    query: &HashMap<String, String>,
) -> KnowledgeDestinationWire {
    match screen {
        "knowledgeGraph" => KnowledgeDestinationWire::Graph,
        "knowledgePage" => {
            if path.starts_with("/wiki/") {
                return KnowledgeDestinationWire::LegacyWiki {
                    path: path.to_string(),
                };
            }
            if let Some(id) = params.get("id")
                && !id.is_empty()
            {
                return KnowledgeDestinationWire::Page { id: id.clone() };
            }
            if let Some(rest) = params.get("*")
                && !rest.is_empty()
            {
                return KnowledgeDestinationWire::LegacyWiki {
                    path: path.to_string(),
                };
            }
            KnowledgeDestinationWire::Home
        }
        "knowledge" => {
            if path == "/knowledge/connect" {
                return KnowledgeDestinationWire::Connect;
            }
            if path == "/knowledge/bases" {
                let folder = query.get("folder").map(|s| s.trim()).unwrap_or("");
                return KnowledgeDestinationWire::FolderBase {
                    folder: normalize_folder_path(folder),
                };
            }
            if path.starts_with("/knowledge/bases/")
                && let Some(id) = params.get("id")
                && !id.is_empty()
            {
                return KnowledgeDestinationWire::Base { id: id.clone() };
            }
            if path.starts_with("/knowledge/attachments/")
                && let Some(id) = params.get("id")
                && !id.is_empty()
            {
                return KnowledgeDestinationWire::Attachment { id: id.clone() };
            }
            if let Some(raw_kind) = query.get("kind") {
                let lowered = raw_kind.trim().to_ascii_lowercase();
                if matches!(lowered.as_str(), "document" | "sheet" | "deck" | "design") {
                    return KnowledgeDestinationWire::Start { kind: lowered };
                }
            }
            let wants_search = query.get("search").is_some_and(|v| v == "1")
                || query.get("q").is_some_and(|v| !v.trim().is_empty())
                || query.get("tag").is_some_and(|v| !v.trim().is_empty());
            if wants_search {
                return KnowledgeDestinationWire::Search {
                    initial_query: query.get("q").cloned(),
                };
            }
            KnowledgeDestinationWire::Home
        }
        _ => KnowledgeDestinationWire::Home,
    }
}

pub fn attachment_route(id: &str) -> String {
    format!("/knowledge/attachments/{}", percent_encode_unreserved(id))
}

pub fn base_route(id: &str) -> String {
    format!("/knowledge/bases/{}", percent_encode_unreserved(id))
}

pub fn folder_base_route(folder: &str) -> String {
    let clean = normalize_folder_path(folder);
    if clean.is_empty() {
        return "/knowledge/bases".to_string();
    }
    let qs = encode_query_items(&[("folder".to_string(), clean)]);
    format!("/knowledge/bases?{qs}")
}

pub fn markdown_embed_block(refs: &[String]) -> String {
    refs.iter()
        .map(|r| format!("![[{r}]]"))
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn dropped_markdown(item: &KnowledgeDragItemSwiftWire, option_held: bool) -> Option<String> {
    match item.kind.as_str() {
        "page" => {
            let trimmed_path = item.path.trim();
            let target = if trimmed_path.is_empty() {
                item.title.trim()
            } else {
                trimmed_path
            };
            if target.is_empty() {
                return None;
            }
            if option_held {
                Some(format!("![[{target}]]"))
            } else {
                Some(format!("[[{target}]]"))
            }
        }
        "attachment" => {
            let raw_ref = match item.ref_val.as_deref() {
                Some(r) if !r.trim().is_empty() => r.trim(),
                _ => item.path.trim(),
            };
            if raw_ref.is_empty() {
                return None;
            }
            Some(format!("![[{raw_ref}]]"))
        }
        _ => None,
    }
}

pub fn drag_as_embed(item: &KnowledgeDragItemSwiftWire) -> Option<KnowledgeEmbedWire> {
    if item.kind != "attachment" {
        return None;
    }
    let ref_val = item.ref_val.as_deref().filter(|s| !s.is_empty())?;
    let url = item.url.as_deref().filter(|s| !s.is_empty())?;
    Some(KnowledgeEmbedWire {
        ref_val: format!("![[{ref_val}]]"),
        kind: "file".to_string(),
        title: Some(item.title.clone()),
        markdown: None,
        url: Some(url.to_string()),
        content_type: item.content_type.clone(),
        available: true,
        data: None,
    })
}

pub fn drag_encode(item: &KnowledgeDragItemSwiftWire) -> String {
    match serde_json::to_string(item) {
        Ok(json) => format!("{DRAG_PAYLOAD_PREFIX}{json}"),
        Err(_) => String::new(),
    }
}

pub fn drag_decode(raw: &str) -> Option<KnowledgeDragItemSwiftWire> {
    let json = raw.strip_prefix(DRAG_PAYLOAD_PREFIX)?;
    serde_json::from_str(json).ok()
}

// MARK: - 2. Multi-Select

pub fn selection_click(
    state: &KnowledgeSelectionWire,
    id: &str,
    ids: &[String],
    modifier: &str,
) -> KnowledgeSelectionWire {
    let mut selected: HashSet<String> = state.selected.iter().cloned().collect();
    let mut focused = state.focused.clone();
    let mut anchor = state.anchor.clone();

    match modifier {
        "toggle" => {
            if selected.contains(id) {
                selected.remove(id);
                focused = if selected.is_empty() {
                    None
                } else if focused.as_deref() == Some(id) {
                    ids.iter().find(|x| selected.contains(*x)).cloned()
                } else {
                    focused
                };
                return KnowledgeSelectionWire {
                    selected: sorted_vec(selected),
                    focused,
                    anchor,
                };
            }
            selected.insert(id.to_string());
            anchor = Some(id.to_string());
        }
        "extend" => {
            let range = anchor.as_deref().and_then(|a| {
                let from = ids.iter().position(|x| x == a)?;
                let to = ids.iter().position(|x| x == id)?;
                Some((from.min(to), from.max(to)))
            });
            if let Some((lo, hi)) = range {
                selected = ids[lo..=hi].iter().cloned().collect();
            } else {
                selected.clear();
                selected.insert(id.to_string());
                anchor = Some(id.to_string());
            }
        }
        _ => {
            selected.clear();
            selected.insert(id.to_string());
            anchor = Some(id.to_string());
        }
    }
    focused = Some(id.to_string());

    KnowledgeSelectionWire {
        selected: sorted_vec(selected),
        focused,
        anchor,
    }
}

pub fn selection_select_all(
    state: &KnowledgeSelectionWire,
    ids: &[String],
) -> KnowledgeSelectionWire {
    let selected: HashSet<String> = ids.iter().cloned().collect();
    let focused = match state.focused.as_deref() {
        Some(f) if ids.iter().any(|x| x == f) => Some(f.to_string()),
        _ => ids.first().cloned(),
    };
    let anchor = focused.clone();
    KnowledgeSelectionWire {
        selected: sorted_vec(selected),
        focused,
        anchor,
    }
}

pub fn selection_prune(state: &KnowledgeSelectionWire, ids: &[String]) -> KnowledgeSelectionWire {
    let present: HashSet<&str> = ids.iter().map(String::as_str).collect();
    let selected: HashSet<String> = state
        .selected
        .iter()
        .filter(|x| present.contains(x.as_str()))
        .cloned()
        .collect();
    let focused = match state.focused.as_deref() {
        Some(f) if !present.contains(f) => ids.iter().find(|x| selected.contains(*x)).cloned(),
        other => other.map(String::from),
    };
    let anchor = match state.anchor.as_deref() {
        Some(a) if !present.contains(a) => focused.clone(),
        other => other.map(String::from),
    };
    KnowledgeSelectionWire {
        selected: sorted_vec(selected),
        focused,
        anchor,
    }
}

pub fn selection_targets(state: &KnowledgeSelectionWire, id: &str, ids: &[String]) -> Vec<String> {
    let selected: HashSet<&str> = state.selected.iter().map(String::as_str).collect();
    if selected.contains(id) && selected.len() > 1 {
        ids.iter()
            .filter(|x| selected.contains(x.as_str()))
            .cloned()
            .collect()
    } else {
        vec![id.to_string()]
    }
}

fn sorted_vec(set: HashSet<String>) -> Vec<String> {
    let mut v: Vec<String> = set.into_iter().collect();
    v.sort();
    v
}

// MARK: - 3. Tree Building, Flattening & Explorer Decor

struct MutableFolder {
    name: String,
    path: String,
    folders: HashMap<String, MutableFolder>,
    pages: Vec<KnowledgePageRowDto>,
    attachments: Vec<KnowledgeAttachmentWire>,
    count: i64,
    word_count: i64,
}

impl MutableFolder {
    fn new(name: String, path: String) -> Self {
        Self {
            name,
            path,
            folders: HashMap::new(),
            pages: Vec::new(),
            attachments: Vec::new(),
            count: 0,
            word_count: 0,
        }
    }

    fn freeze(self, depth: usize, prioritize_inbox: bool) -> KnowledgeTreeFolderWire {
        let mut subfolders: Vec<MutableFolder> = self.folders.into_values().collect();
        subfolders.sort_by(|lhs, rhs| {
            if prioritize_inbox && depth == 0 {
                let l_inbox = lhs.name == "Inbox";
                let r_inbox = rhs.name == "Inbox";
                if l_inbox != r_inbox {
                    return if l_inbox {
                        Ordering::Less
                    } else {
                        Ordering::Greater
                    };
                }
            }
            let cmp = natural_standard_cmp(&lhs.name, &rhs.name);
            if cmp != Ordering::Equal {
                return cmp;
            }
            lhs.path.cmp(&rhs.path)
        });
        let sorted_subfolders = subfolders
            .into_iter()
            .map(|f| f.freeze(depth + 1, prioritize_inbox))
            .collect();

        let daily = !self.pages.is_empty() && self.pages.iter().all(|p| is_iso_date(&p.title));
        let mut sorted_pages = self.pages;
        sorted_pages.sort_by(|lhs, rhs| {
            if daily {
                if lhs.title != rhs.title {
                    return rhs.title.cmp(&lhs.title);
                }
                return lhs.id.cmp(&rhs.id);
            }
            let cmp = natural_standard_cmp(&lhs.title, &rhs.title);
            if cmp != Ordering::Equal {
                return cmp;
            }
            lhs.id.cmp(&rhs.id)
        });

        let mut sorted_attachments = self.attachments;
        sorted_attachments.sort_by(|lhs, rhs| {
            let cmp = natural_standard_cmp(&lhs.filename, &rhs.filename);
            if cmp != Ordering::Equal {
                return cmp;
            }
            lhs.id.cmp(&rhs.id)
        });

        KnowledgeTreeFolderWire {
            name: self.name,
            path: self.path,
            folders: sorted_subfolders,
            pages: sorted_pages,
            attachments: sorted_attachments,
            count: self.count,
            word_count: self.word_count,
        }
    }
}

pub fn build_tree(
    rows: &[KnowledgePageRowDto],
    attachments: &[KnowledgeAttachmentWire],
    prioritize_inbox: bool,
    include_empty_attachments_folder: bool,
) -> KnowledgeTreeFolderWire {
    let mut root = MutableFolder::new(String::new(), String::new());
    for row in rows {
        let segs: Vec<&str> = row.path.split('/').filter(|s| !s.is_empty()).collect();
        root.count += 1;
        root.word_count += row.word_count;
        let mut current = &mut root;
        if segs.len() > 1 {
            for &seg in &segs[..segs.len() - 1] {
                let next_path = if current.path.is_empty() {
                    seg.to_string()
                } else {
                    format!("{}/{seg}", current.path)
                };
                let child = current
                    .folders
                    .entry(seg.to_string())
                    .or_insert_with(|| MutableFolder::new(seg.to_string(), next_path));
                child.count += 1;
                child.word_count += row.word_count;
                current = child;
            }
        }
        current.pages.push(row.clone());
    }
    if !attachments.is_empty() || include_empty_attachments_folder {
        let target = root
            .folders
            .entry(ATTACHMENTS_FOLDER_NAME.to_string())
            .or_insert_with(|| {
                MutableFolder::new(
                    ATTACHMENTS_FOLDER_NAME.to_string(),
                    ATTACHMENTS_FOLDER_NAME.to_string(),
                )
            });
        target.attachments.extend(attachments.iter().cloned());
        target.count += attachments.len() as i64;
        root.count += attachments.len() as i64;
    }
    root.freeze(0, prioritize_inbox)
}

pub fn flatten_tree(
    root: &KnowledgeTreeFolderWire,
    expanded: &HashSet<String>,
    show_all: &HashSet<String>,
    active_attachment_id: Option<&str>,
    attachment_cap: i64,
) -> Vec<KnowledgeExplorerRowWire> {
    let mut out = Vec::new();
    let cap = attachment_cap.max(1) as usize;

    fn walk(
        folder: &KnowledgeTreeFolderWire,
        depth: i64,
        expanded: &HashSet<String>,
        show_all: &HashSet<String>,
        active_attachment_id: Option<&str>,
        cap: usize,
        out: &mut Vec<KnowledgeExplorerRowWire>,
    ) {
        for sub in &folder.folders {
            out.push(KnowledgeExplorerRowWire {
                id: format!("f:{}", sub.path),
                depth,
                kind: KnowledgeExplorerRowKindWire::Folder {
                    folder: sub.clone(),
                },
            });
            if expanded.contains(&sub.path) {
                walk(
                    sub,
                    depth + 1,
                    expanded,
                    show_all,
                    active_attachment_id,
                    cap,
                    out,
                );
            }
        }
        for page in &folder.pages {
            out.push(KnowledgeExplorerRowWire {
                id: format!("p:{}", page.id),
                depth,
                kind: KnowledgeExplorerRowKindWire::Page { page: page.clone() },
            });
        }

        let show_all_here = show_all.contains(&folder.path);
        let visible_attachments: Vec<&KnowledgeAttachmentWire> = if show_all_here
            || folder.attachments.len() <= cap
        {
            folder.attachments.iter().collect()
        } else {
            folder
                .attachments
                .iter()
                .enumerate()
                .filter(|(idx, att)| *idx < cap || active_attachment_id == Some(att.id.as_str()))
                .map(|(_, att)| att)
                .collect()
        };

        for att in &visible_attachments {
            out.push(KnowledgeExplorerRowWire {
                id: format!("a:{}", att.id),
                depth,
                kind: KnowledgeExplorerRowKindWire::Attachment {
                    attachment: (*att).clone(),
                },
            });
        }

        let hidden = folder
            .attachments
            .len()
            .saturating_sub(visible_attachments.len());
        if hidden > 0 {
            out.push(KnowledgeExplorerRowWire {
                id: format!("more:{}", folder.path),
                depth,
                kind: KnowledgeExplorerRowKindWire::ShowMore {
                    folder_path: folder.path.clone(),
                    hidden_count: hidden as i64,
                },
            });
        }
    }

    walk(
        root,
        0,
        expanded,
        show_all,
        active_attachment_id,
        cap,
        &mut out,
    );
    out
}

pub fn format_word_count(count: i64) -> String {
    if count <= 0 {
        return String::new();
    }
    if count < 1_000 {
        return count.to_string();
    }
    if count < 1_000_000 {
        let k = count as f64 / 1_000.0;
        let rounded_tenths = (k * 10.0).round() / 10.0;
        if rounded_tenths >= 1_000.0 {
            return "1M".to_string();
        }
        if rounded_tenths >= 100.0 {
            return format!("{}k", k.round() as i64);
        }
        if rounded_tenths == rounded_tenths.round() {
            return format!("{}k", rounded_tenths as i64);
        }
        return format!("{rounded_tenths:.1}k");
    }
    let m = count as f64 / 1_000_000.0;
    let rounded_tenths = (m * 10.0).round() / 10.0;
    if rounded_tenths == rounded_tenths.round() {
        return format!("{}M", rounded_tenths as i64);
    }
    format!("{rounded_tenths:.1}M")
}

fn format_grouped_i64(n: i64) -> String {
    let neg = n < 0;
    let digits = n.unsigned_abs().to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 + 1);
    if neg {
        out.push('-');
    }
    let len = digits.len();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (len - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

pub fn format_word_count_tooltip(count: i64) -> String {
    let formatted = format_grouped_i64(count);
    if count == 1 {
        format!("{formatted} word")
    } else {
        format!("{formatted} words")
    }
}

fn leading_label(title: &str) -> Option<String> {
    let mut cut: Option<usize> = None;
    for &sep in TITLE_PREFIX_SEPARATORS {
        if let Some(pos) = title.find(sep) {
            let end = pos + sep.len();
            if cut.is_none_or(|c| end < c) {
                cut = Some(end);
            }
        }
    }
    let cut = cut?;
    if cut >= title.len() {
        return None;
    }
    let prefix = &title[..cut];
    let rest = &title[cut..];
    if prefix.chars().count() > TITLE_PREFIX_MAX_LENGTH
        || prefix.trim().is_empty()
        || rest.trim().is_empty()
    {
        return None;
    }
    Some(prefix.to_string())
}

pub fn shared_title_prefix(titles: &[String]) -> Option<String> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for title in titles {
        if let Some(prefix) = leading_label(title) {
            *counts.entry(prefix).or_insert(0) += 1;
        }
    }
    counts
        .into_iter()
        .filter(|(_, count)| *count >= 3 && *count * 2 >= titles.len())
        .max_by(|(lk, lv), (rk, rv)| lv.cmp(rv).then_with(|| rk.cmp(lk)))
        .map(|(k, _)| k)
}

pub fn explorer_title(title: &str, dropping_prefix: Option<&str>) -> String {
    if let Some(prefix) = dropping_prefix
        && let Some(rest) = title.strip_prefix(prefix)
    {
        return rest.trim().to_string();
    }
    title.to_string()
}

pub fn explorer_decor(root: &KnowledgeTreeFolderWire) -> KnowledgeExplorerDecorWire {
    let mut title_prefixes = BTreeMap::new();
    let mut shared_folders = Vec::new();

    fn walk(
        folder: &KnowledgeTreeFolderWire,
        title_prefixes: &mut BTreeMap<String, String>,
        shared_folders: &mut Vec<String>,
    ) -> bool {
        let titles: Vec<String> = folder.pages.iter().map(|p| p.title.clone()).collect();
        if let Some(prefix) = shared_title_prefix(&titles) {
            title_prefixes.insert(folder.path.clone(), prefix);
        }
        let mut all_shared =
            folder.attachments.is_empty() && folder.pages.iter().all(|p| p.audience == "shared");
        for sub in &folder.folders {
            if !walk(sub, title_prefixes, shared_folders) {
                all_shared = false;
            }
        }
        if all_shared && folder.count > 0 && !folder.path.is_empty() {
            shared_folders.push(folder.path.clone());
        }
        all_shared
    }

    walk(root, &mut title_prefixes, &mut shared_folders);
    shared_folders.sort();
    KnowledgeExplorerDecorWire {
        title_prefixes,
        shared_folders,
    }
}

pub fn filter_attachments(
    attachments: &[KnowledgeAttachmentWire],
    text: &str,
) -> Vec<KnowledgeAttachmentWire> {
    let q = text.trim();
    if q.is_empty() {
        return attachments.to_vec();
    }
    let qf = fold_diacritics_lower(q);
    attachments
        .iter()
        .filter(|att| {
            contains_folded(&att.filename, &qf)
                || contains_folded(&att.path, &qf)
                || contains_folded(&att.content_type, &qf)
        })
        .cloned()
        .collect()
}

pub fn filter_rows(rows: &[KnowledgePageRowDto], text: &str) -> Vec<KnowledgePageRowDto> {
    let q = text.trim();
    if q.is_empty() {
        return rows.to_vec();
    }
    let qf = fold_diacritics_lower(q);
    rows.iter()
        .filter(|row| {
            contains_folded(&row.title, &qf)
                || contains_folded(&row.path, &qf)
                || contains_folded(&row.summary, &qf)
                || tags_of(&row.properties)
                    .iter()
                    .any(|t| contains_folded(t, &qf))
        })
        .cloned()
        .collect()
}

pub fn find_folder(path: &str, root: &KnowledgeTreeFolderWire) -> Option<KnowledgeTreeFolderWire> {
    let normalized = normalize_folder_path(path);
    if normalized.is_empty() {
        return Some(root.clone());
    }
    for sub in &root.folders {
        if sub.path == normalized {
            return Some(sub.clone());
        }
        if normalized.starts_with(&format!("{}/", sub.path))
            && let Some(hit) = find_folder(&normalized, sub)
        {
            return Some(hit);
        }
    }
    None
}

// MARK: - 4. Paths, Slugs, Rename, Duplicate & Drag-to-Move

pub fn slug(title: &str) -> String {
    let mut runs = Vec::new();
    let mut current = String::new();
    for ch in title.to_lowercase().chars() {
        if ch.is_alphanumeric() {
            current.push(ch);
        } else if !current.is_empty() {
            runs.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        runs.push(current);
    }
    runs.join("-")
}

pub fn page_href(id: &str, title: &str) -> String {
    let s = slug(title);
    if s.is_empty() {
        format!("/knowledge/{id}")
    } else {
        format!("/knowledge/{id}/{s}")
    }
}

pub fn page_href_for_row(row: &KnowledgePageRowDto) -> String {
    if row.kind == "sheet"
        && let Some(wid) = row.sheet_workbook_id.as_deref()
        && !wid.is_empty()
    {
        return format!("/sheets/{wid}");
    }
    if row.kind == "design"
        && let Some(cid) = row.canvas_id.as_deref()
        && !cid.is_empty()
    {
        return format!("/apps/designs/{cid}");
    }
    if row.kind == "deck"
        && let Some(cid) = row.canvas_id.as_deref()
        && !cid.is_empty()
    {
        return format!("/apps/slides/{cid}");
    }
    page_href(&row.id, &row.title)
}

pub fn parent_of(path: &str) -> String {
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if segs.len() <= 1 {
        return String::new();
    }
    segs[..segs.len() - 1].join("/")
}

pub fn name_of(path: &str) -> String {
    path.split('/')
        .rfind(|s| !s.is_empty())
        .unwrap_or(path)
        .to_string()
}

pub fn join_path(folder: &str, name: &str) -> String {
    let f = normalize_folder_path(folder);
    let n = name.trim_matches('/');
    if f.is_empty() {
        return n.to_string();
    }
    if n.is_empty() {
        return f;
    }
    format!("{f}/{n}")
}

pub fn ancestors(path: Option<&str>) -> Vec<String> {
    let Some(path) = path else {
        return Vec::new();
    };
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if segs.len() <= 1 {
        return Vec::new();
    }
    (1..segs.len()).map(|i| segs[..i].join("/")).collect()
}

pub fn folder_paths(root: &KnowledgeTreeFolderWire) -> Vec<String> {
    let mut out = Vec::new();
    fn walk(f: &KnowledgeTreeFolderWire, out: &mut Vec<String>) {
        for sub in &f.folders {
            out.push(sub.path.clone());
            walk(sub, out);
        }
    }
    walk(root, &mut out);
    out.sort_by(|lhs, rhs| natural_standard_cmp(lhs, rhs).then_with(|| lhs.cmp(rhs)));
    out
}

pub fn name_error(name: &str) -> Option<String> {
    if name.trim().is_empty() {
        return Some("Give it a name.".to_string());
    }
    if name.contains('/') {
        return Some(
            "Names can\u{2019}t contain /. Use Move to\u{2026} to put it in another folder."
                .to_string(),
        );
    }
    None
}

pub fn moved_path(path: &str, from: &str, to: &str) -> String {
    if path == from || path.starts_with(&format!("{from}/")) {
        format!("{to}{}", &path[from.len()..])
    } else {
        path.to_string()
    }
}

pub fn move_targets(folders: &[String], path: &str, is_folder: bool, filter: &str) -> Vec<String> {
    let here = parent_of(path);
    let q = filter.trim().to_lowercase();
    let mut all = Vec::with_capacity(folders.len() + 1);
    all.push(String::new());
    all.extend(folders.iter().cloned());

    let prefix = format!("{path}/");
    all.into_iter()
        .filter(|target| {
            if *target == here {
                return false;
            }
            if is_folder && (target == path || target.starts_with(&prefix)) {
                return false;
            }
            if !q.is_empty() && !target.to_lowercase().contains(&q) {
                return false;
            }
            true
        })
        .collect()
}

pub fn plan_drop(
    item: &KnowledgeDragItemSwiftWire,
    destination_folder: &str,
    expanded: &[String],
) -> Option<KnowledgeMovePlanWire> {
    let dest = normalize_folder_path(destination_folder);
    match item.kind.as_str() {
        "page" => {
            if parent_of(&item.path) == dest {
                return None;
            }
            let new_path = join_path(&dest, &name_of(&item.path));
            Some(KnowledgeMovePlanWire::MovePage {
                id: item.id.clone(),
                new_path,
                title: None,
            })
        }
        "folder" => {
            if item.path.is_empty() {
                return None;
            }
            if dest == parent_of(&item.path) {
                return None;
            }
            if dest == item.path || dest.starts_with(&format!("{}/", item.path)) {
                return None;
            }
            let to = join_path(&dest, &name_of(&item.path));
            if to == item.path {
                return None;
            }
            let mut next_expanded: HashSet<String> = expanded
                .iter()
                .map(|e| moved_path(e, &item.path, &to))
                .collect();
            for anc in ancestors(Some(&to)) {
                next_expanded.insert(anc);
            }
            Some(KnowledgeMovePlanWire::MoveFolder {
                from: item.path.clone(),
                to,
                updated_expanded: sorted_vec(next_expanded),
            })
        }
        _ => None,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PageRenamePlanWire {
    pub title: String,
    pub path: String,
}

pub fn plan_page_rename(page: &KnowledgePageRowDto, new_name: &str) -> Option<PageRenamePlanWire> {
    let trimmed = new_name.trim();
    if name_error(trimmed).is_some() {
        return None;
    }
    let base = if page.path.is_empty() {
        page.title.as_str()
    } else {
        page.path.as_str()
    };
    let new_path = join_path(&parent_of(base), trimmed);
    if trimmed == page.title && new_path == page.path {
        return None;
    }
    Some(PageRenamePlanWire {
        title: trimmed.to_string(),
        path: new_path,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FolderRenamePlanWire {
    pub from: String,
    pub to: String,
    pub updated_expanded: Vec<String>,
}

pub fn plan_folder_rename(
    folder_path: &str,
    new_name: &str,
    expanded: &[String],
) -> Option<FolderRenamePlanWire> {
    let from = normalize_folder_path(folder_path);
    let trimmed = new_name.trim();
    if from.is_empty() || name_error(trimmed).is_some() {
        return None;
    }
    let to = join_path(&parent_of(&from), trimmed);
    if to == from {
        return None;
    }
    let next_expanded: HashSet<String> =
        expanded.iter().map(|e| moved_path(e, &from, &to)).collect();
    Some(FolderRenamePlanWire {
        from,
        to,
        updated_expanded: sorted_vec(next_expanded),
    })
}

#[derive(Debug, Clone, Deserialize)]
pub struct DuplicatePageInputArgs {
    pub title: String,
    pub path: Option<String>,
    pub body_md: Option<String>,
    #[serde(default)]
    pub properties: BTreeMap<String, Value>,
    pub audience: String,
    pub existing_paths: Vec<String>,
}

pub fn duplicate_page_input(args: &DuplicatePageInputArgs) -> KnowledgePageInputWire {
    let trimmed_title = args.title.trim();
    let base_title = if trimmed_title.is_empty() {
        "Untitled"
    } else {
        trimmed_title
    };
    let folder = parent_of(args.path.as_deref().unwrap_or(""));
    let lowered_existing: HashSet<String> = args
        .existing_paths
        .iter()
        .map(|p| p.to_lowercase())
        .collect();

    let mut candidate_title = format!("{base_title} copy");
    let mut candidate_path = join_path(&folder, &candidate_title);
    let mut n = 2;
    while lowered_existing.contains(&candidate_path.to_lowercase()) {
        candidate_title = format!("{base_title} copy {n}");
        candidate_path = join_path(&folder, &candidate_title);
        n += 1;
    }

    KnowledgePageInputWire {
        title: Some(candidate_title),
        path: Some(candidate_path),
        body_md: Some(args.body_md.clone().unwrap_or_default()),
        properties: if args.properties.is_empty() {
            None
        } else {
            Some(args.properties.clone())
        },
        audience: Some(if args.audience == "shared" {
            "shared".to_string()
        } else {
            "private".to_string()
        }),
        base_version_id: None,
        note: None,
        template: None,
    }
}

pub fn next_untitled_path(folder: &str, existing_paths: &[String], base_name: &str) -> String {
    let clean_folder = normalize_folder_path(folder);
    let lowered: HashSet<String> = existing_paths.iter().map(|p| p.to_lowercase()).collect();
    let first = join_path(&clean_folder, base_name);
    if !lowered.contains(&first.to_lowercase()) {
        return first;
    }
    let mut idx = 2;
    loop {
        let candidate = join_path(&clean_folder, &format!("{base_name} {idx}"));
        if !lowered.contains(&candidate.to_lowercase()) {
            return candidate;
        }
        idx += 1;
    }
}

// MARK: - 5. Multi-Select & Bulk Plans

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MinimalDeletePlanWire {
    pub folders: Vec<String>,
    pub page_ids: Vec<String>,
    pub affected_page_count: i64,
}

pub fn minimal_delete_plan(
    selected_row_ids: &[String],
    all_pages: &[KnowledgePageRowDto],
) -> MinimalDeletePlanWire {
    let mut raw_folders: Vec<String> = selected_row_ids
        .iter()
        .filter_map(|s| s.strip_prefix("f:"))
        .map(normalize_folder_path)
        .filter(|s| !s.is_empty())
        .collect();
    raw_folders.sort_by_key(|s| s.len());

    let mut top_folders: Vec<String> = Vec::new();
    for f in raw_folders {
        let covered = top_folders
            .iter()
            .any(|t| f == *t || f.starts_with(&format!("{t}/")));
        if !covered {
            top_folders.push(f);
        }
    }
    top_folders.sort();

    let mut by_id: HashMap<&str, &KnowledgePageRowDto> = HashMap::new();
    for page in all_pages {
        by_id.insert(page.id.as_str(), page);
    }

    let mut page_ids: Vec<String> = selected_row_ids
        .iter()
        .filter_map(|s| s.strip_prefix("p:"))
        .filter(|id| {
            let Some(page) = by_id.get(*id) else {
                return false;
            };
            !top_folders
                .iter()
                .any(|folder| page.path.starts_with(&format!("{folder}/")) || page.path == *folder)
        })
        .map(String::from)
        .collect();
    page_ids.sort();
    page_ids.dedup();

    let mut affected: HashSet<&str> = all_pages
        .iter()
        .filter(|page| {
            top_folders
                .iter()
                .any(|folder| page.path.starts_with(&format!("{folder}/")) || page.path == *folder)
        })
        .map(|p| p.id.as_str())
        .collect();
    for id in &page_ids {
        affected.insert(id.as_str());
    }
    let affected_page_count = affected.len() as i64;

    MinimalDeletePlanWire {
        folders: top_folders,
        page_ids,
        affected_page_count,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FolderMoveWire {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PageMoveWire {
    pub id: String,
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BulkMovePlanWire {
    pub folders: Vec<FolderMoveWire>,
    pub pages: Vec<PageMoveWire>,
}

pub fn bulk_move_plan(
    selected_row_ids: &[String],
    destination_folder: &str,
    all_pages: &[KnowledgePageRowDto],
) -> BulkMovePlanWire {
    let dest = normalize_folder_path(destination_folder);
    let mut raw_folders: Vec<String> = selected_row_ids
        .iter()
        .filter_map(|s| s.strip_prefix("f:"))
        .map(normalize_folder_path)
        .filter(|s| !s.is_empty())
        .collect();
    raw_folders.sort_by_key(|s| s.len());

    let mut top_folders: Vec<String> = Vec::new();
    for f in raw_folders {
        let covered = top_folders
            .iter()
            .any(|t| f == *t || f.starts_with(&format!("{t}/")));
        if !covered {
            top_folders.push(f);
        }
    }

    let folder_moves: Vec<FolderMoveWire> = top_folders
        .iter()
        .filter_map(|folder| {
            if dest == parent_of(folder)
                || dest == *folder
                || dest.starts_with(&format!("{folder}/"))
            {
                return None;
            }
            let to = join_path(&dest, &name_of(folder));
            if to == *folder {
                None
            } else {
                Some(FolderMoveWire {
                    from: folder.clone(),
                    to,
                })
            }
        })
        .collect();

    let mut by_id: HashMap<&str, &KnowledgePageRowDto> = HashMap::new();
    for page in all_pages {
        by_id.insert(page.id.as_str(), page);
    }

    let mut selected_page_ids: Vec<&str> = selected_row_ids
        .iter()
        .filter_map(|s| s.strip_prefix("p:"))
        .collect();
    selected_page_ids.sort();
    selected_page_ids.dedup();

    let page_moves: Vec<PageMoveWire> = selected_page_ids
        .into_iter()
        .filter_map(|id| {
            let page = by_id.get(id)?;
            let inside_moved = top_folders
                .iter()
                .any(|folder| page.path.starts_with(&format!("{folder}/")) || page.path == *folder);
            if inside_moved || parent_of(&page.path) == dest {
                return None;
            }
            Some(PageMoveWire {
                id: id.to_string(),
                path: join_path(&dest, &name_of(&page.path)),
            })
        })
        .collect();

    BulkMovePlanWire {
        folders: folder_moves,
        pages: page_moves,
    }
}

pub fn bulk_audience_targets(
    selected_row_ids: &[String],
    all_pages: &[KnowledgePageRowDto],
    audience: &str,
) -> Vec<KnowledgePageRowDto> {
    if audience != "private" && audience != "shared" {
        return Vec::new();
    }
    let selected_folders: Vec<String> = selected_row_ids
        .iter()
        .filter_map(|s| s.strip_prefix("f:"))
        .map(normalize_folder_path)
        .filter(|s| !s.is_empty())
        .collect();
    let selected_page_ids: HashSet<&str> = selected_row_ids
        .iter()
        .filter_map(|s| s.strip_prefix("p:"))
        .collect();

    all_pages
        .iter()
        .filter(|page| {
            if page.audience == "agent" || page.audience == audience {
                return false;
            }
            if selected_page_ids.contains(page.id.as_str()) {
                return true;
            }
            selected_folders
                .iter()
                .any(|folder| page.path.starts_with(&format!("{folder}/")) || page.path == *folder)
        })
        .cloned()
        .collect()
}

// MARK: - 6. Search Filter & Property / Tag Parsing

pub fn search_has_active_filters(f: &KnowledgeSearchFilterWire) -> bool {
    !f.text.trim().is_empty()
        || !f.tag.trim().trim_matches('#').is_empty()
        || !normalize_folder_path(&f.folder).is_empty()
        || !f.property_key.trim().is_empty()
        || !f.property_value.trim().is_empty()
        || f.audience.is_some()
        || f.kind.is_some()
        || f.orphans_only
        || f.unresolved_only
        || f.include_agent
}

pub fn search_requires_post_query(f: &KnowledgeSearchFilterWire) -> bool {
    !f.property_key.trim().is_empty() && !f.property_value.trim().is_empty()
}

pub fn search_build_query(f: &KnowledgeSearchFilterWire) -> KnowledgePageQueryWire {
    let trimmed_text = f.text.trim();
    let trimmed_tag = f.tag.trim().trim_start_matches('#');
    let trimmed_folder = normalize_folder_path(&f.folder);
    let trimmed_key = f.property_key.trim();
    let trimmed_val = f.property_value.trim();

    let props = if !trimmed_key.is_empty() && !trimmed_val.is_empty() {
        let mut map = BTreeMap::new();
        map.insert(
            trimmed_key.to_string(),
            parse_property_filter_value(trimmed_val),
        );
        Some(map)
    } else {
        None
    };

    let include_agent_flag = f.include_agent || f.audience.as_deref() == Some("agent");
    KnowledgePageQueryWire {
        text: if trimmed_text.is_empty() {
            None
        } else {
            Some(trimmed_text.to_string())
        },
        folder: if trimmed_folder.is_empty() {
            None
        } else {
            Some(trimmed_folder)
        },
        tag: if trimmed_tag.is_empty() {
            None
        } else {
            Some(trimmed_tag.to_string())
        },
        audience: f.audience.clone(),
        properties: props,
        orphans: if f.orphans_only { Some(true) } else { None },
        unresolved: if f.unresolved_only { Some(true) } else { None },
        include_agent: if include_agent_flag { Some(true) } else { None },
        kind: f.kind.clone(),
        limit: Some(f.limit),
        offset: if f.offset > 0 { Some(f.offset) } else { None },
    }
}

pub fn search_matches_client_side_property_key(
    f: &KnowledgeSearchFilterWire,
    row: &KnowledgePageRowDto,
) -> bool {
    let key = f.property_key.trim();
    let val = f.property_value.trim();
    if key.is_empty() || !val.is_empty() {
        return true;
    }
    row.properties.contains_key(key)
}

pub fn parse_property_filter_value(raw: &str) -> Value {
    let trimmed = raw.trim();
    match trimmed.to_ascii_lowercase().as_str() {
        "true" => Value::Bool(true),
        "false" => Value::Bool(false),
        _ => {
            if let Ok(i) = trimmed.parse::<i64>() {
                return Value::Number(Number::from(i));
            }
            if trimmed.contains('.')
                && let Ok(d) = trimmed.parse::<f64>()
                && let Some(n) = Number::from_f64(d)
            {
                return Value::Number(n);
            }
            Value::String(trimmed.to_string())
        }
    }
}

pub fn tags_of(properties: &BTreeMap<String, Value>) -> Vec<String> {
    let Some(raw) = properties.get("tags") else {
        return Vec::new();
    };
    match raw {
        Value::Array(arr) => arr
            .iter()
            .filter_map(|item| {
                let s = item.as_str()?.trim().trim_start_matches('#');
                if s.is_empty() {
                    None
                } else {
                    Some(s.to_string())
                }
            })
            .collect(),
        Value::String(s) => s
            .split(',')
            .filter_map(|part| {
                let clean = part.trim().trim_start_matches('#');
                if clean.is_empty() {
                    None
                } else {
                    Some(clean.to_string())
                }
            })
            .collect(),
        _ => Vec::new(),
    }
}

pub fn extract_tags(rows: &[KnowledgePageRowDto]) -> Vec<TagCountWire> {
    let mut counts: HashMap<String, i64> = HashMap::new();
    for row in rows {
        let unique: HashSet<String> = tags_of(&row.properties).into_iter().collect();
        for tag in unique {
            *counts.entry(tag).or_insert(0) += 1;
        }
    }
    let mut out: Vec<TagCountWire> = counts
        .into_iter()
        .map(|(tag, count)| TagCountWire { tag, count })
        .collect();
    out.sort_by(|lhs, rhs| {
        rhs.count
            .cmp(&lhs.count)
            .then_with(|| natural_standard_cmp(&lhs.tag, &rhs.tag))
    });
    out
}

pub fn extract_property_keys(rows: &[KnowledgePageRowDto]) -> Vec<String> {
    let mut keys = HashSet::new();
    for row in rows {
        for k in row.properties.keys() {
            if !matches!(k.as_str(), "query" | "zettel_id" | "tags") {
                keys.insert(k.clone());
            }
        }
    }
    let mut out: Vec<String> = keys.into_iter().collect();
    out.sort_by(|a, b| natural_standard_cmp(a, b));
    out
}

pub fn visible_properties(properties: &BTreeMap<String, Value>) -> Vec<PropertyEntryWire> {
    let mut out: Vec<PropertyEntryWire> = properties
        .iter()
        .filter(|(k, v)| {
            if matches!(k.as_str(), "query" | "zettel_id") {
                return false;
            }
            match v {
                Value::Null => false,
                Value::String(s) => !s.is_empty(),
                Value::Array(a) => !a.is_empty(),
                _ => true,
            }
        })
        .map(|(k, v)| PropertyEntryWire {
            key: k.clone(),
            value: v.clone(),
        })
        .collect();
    out.sort_by(|a, b| natural_standard_cmp(&a.key, &b.key));
    out
}

pub fn format_property_value(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Bool(b) => {
            if *b {
                "true".to_string()
            } else {
                "false".to_string()
            }
        }
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .map(format_property_value)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", "),
        Value::Object(map) => serde_json::to_string(map).unwrap_or_else(|_| "{}".to_string()),
    }
}

// MARK: - 7. Home, Start, Connect, Capture & Presentation

pub fn greeting(hour: i32) -> &'static str {
    if hour < 12 {
        "Good morning"
    } else if hour < 18 {
        "Good afternoon"
    } else {
        "Good evening"
    }
}

pub fn first_name(full_name: Option<&str>) -> Option<String> {
    full_name?.split_whitespace().next().map(String::from)
}

pub fn iso_day(year: i32, month: i32, day: i32) -> String {
    format!("{year:04}-{month:02}-{day:02}")
}

pub fn is_iso_date(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 10 {
        return false;
    }
    if bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    for (idx, &b) in bytes.iter().enumerate() {
        if idx != 4 && idx != 7 && !b.is_ascii_digit() {
            return false;
        }
    }
    true
}

pub fn relative_ago(
    elapsed_seconds: f64,
    is_same_day: bool,
    is_yesterday: bool,
    fallback_formatted: &str,
) -> String {
    if elapsed_seconds < 60.0 {
        return "just now".to_string();
    }
    if elapsed_seconds < 3600.0 {
        return format!("{} min ago", (elapsed_seconds / 60.0) as i64);
    }
    if elapsed_seconds < 86400.0 && is_same_day {
        return format!("{} h ago", (elapsed_seconds / 3600.0) as i64);
    }
    if is_yesterday {
        return "Yesterday".to_string();
    }
    fallback_formatted.to_string()
}

pub fn is_untitled(title: &str) -> bool {
    let t = title.trim().to_lowercase();
    if t == "untitled" || t == "untitled document" {
        return true;
    }
    let suffix = if let Some(rest) = t.strip_prefix("untitled document ") {
        rest
    } else if let Some(rest) = t.strip_prefix("untitled ") {
        rest
    } else {
        return false;
    };
    let mut chars = suffix.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_numeric()
        && suffix
            .chars()
            .all(|c| c.is_ascii_digit() || c.is_ascii_lowercase())
}

pub fn display_title(row: &KnowledgePageRowDto) -> String {
    if is_untitled(&row.title) && !row.summary.trim().is_empty() {
        return format!("Untitled \u{00B7} \u{201C}{}\u{201D}", row.summary);
    }
    if row.title.is_empty() {
        "Untitled".to_string()
    } else {
        row.title.clone()
    }
}

pub fn folder_display(path: &str) -> String {
    let p = parent_of(path);
    if p.is_empty() {
        "Top level".to_string()
    } else {
        p.split('/').collect::<Vec<_>>().join(" / ")
    }
}

pub fn page_symbol(kind: &str, has_query: bool) -> &'static str {
    match kind {
        "sheet" => "tablecells",
        "deck" => "play.rectangle",
        "design" => "pencil.and.ruler",
        _ => {
            if has_query {
                "rectangle.split.3x1"
            } else {
                "doc.text"
            }
        }
    }
}

pub fn is_default_kind_title(title: &str) -> bool {
    let words: Vec<String> = title
        .to_lowercase()
        .split_whitespace()
        .map(String::from)
        .collect();
    if words.len() < 2 || words[0] != "untitled" {
        return false;
    }
    if !matches!(words[1].as_str(), "sheet" | "deck" | "design") {
        return false;
    }
    words.len() == 2 || (words.len() == 3 && words[2].chars().all(|c| c.is_numeric()))
}

pub fn is_resumable(row: &KnowledgePageRowDto) -> bool {
    if !row.summary.trim().is_empty() {
        return true;
    }
    if row.kind != "document" {
        return !row.title.is_empty()
            && !is_untitled(&row.title)
            && !is_default_kind_title(&row.title);
    }
    let title_words = row.title.split_whitespace().count() as i64;
    row.word_count > title_words
}

pub fn home_summary(
    all_pages: &[KnowledgePageRowDto],
    recent_pages: &[KnowledgePageRowDto],
    inbox_pages: &[KnowledgePageRowDto],
    proposal_pages: &[KnowledgePageRowDto],
    network: Option<&KnowledgeNetworkWire>,
) -> KnowledgeHomeSummaryWire {
    let pages_to_review: Vec<KnowledgePageRowDto> = all_pages
        .iter()
        .filter(|p| p.pending > 0)
        .cloned()
        .collect();
    let latest_page = recent_pages.iter().find(|p| is_resumable(p)).cloned();
    let latest_id = latest_page.as_ref().map(|p| p.id.as_str());
    let other_recent_pages: Vec<KnowledgePageRowDto> = recent_pages
        .iter()
        .filter(|p| Some(p.id.as_str()) != latest_id)
        .cloned()
        .collect();

    let mut kind_counts = BTreeMap::new();
    for k in ["document", "sheet", "deck", "design"] {
        kind_counts.insert(k.to_string(), 0);
    }
    for row in all_pages {
        *kind_counts.entry(row.kind.clone()).or_insert(0) += 1;
    }

    let orphan_count = match network {
        Some(net) => all_pages
            .iter()
            .filter(|row| {
                !net.links.iter().any(|l| {
                    l.target.is_some()
                        && (l.source == row.id || l.target.as_deref() == Some(row.id.as_str()))
                })
            })
            .count() as i64,
        None => 0,
    };
    let unresolved_count = network
        .map(|net| unresolved_targets(net).len() as i64)
        .unwrap_or(0);
    let top_tags = extract_tags(all_pages).into_iter().take(12).collect();

    KnowledgeHomeSummaryWire {
        pages_to_review,
        inbox_captures: inbox_pages.to_vec(),
        agent_proposals: proposal_pages.to_vec(),
        latest_page,
        other_recent_pages,
        kind_counts,
        top_tags,
        unresolved_count,
        orphan_count,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KnowledgeRecentGroupWire {
    pub day: String,
    pub rows: Vec<KnowledgePageRowDto>,
}

pub fn recent_day_groups(
    rows: &[KnowledgePageRowDto],
    buckets: &[String],
) -> Vec<KnowledgeRecentGroupWire> {
    let mut today = Vec::new();
    let mut yesterday = Vec::new();
    let mut earlier = Vec::new();
    for (row, bucket) in rows.iter().zip(buckets.iter()) {
        match bucket.as_str() {
            "TODAY" => today.push(row.clone()),
            "YESTERDAY" => yesterday.push(row.clone()),
            _ => earlier.push(row.clone()),
        }
    }
    let mut out = Vec::new();
    if !today.is_empty() {
        out.push(KnowledgeRecentGroupWire {
            day: "TODAY".to_string(),
            rows: today,
        });
    }
    if !yesterday.is_empty() {
        out.push(KnowledgeRecentGroupWire {
            day: "YESTERDAY".to_string(),
            rows: yesterday,
        });
    }
    if !earlier.is_empty() {
        out.push(KnowledgeRecentGroupWire {
            day: "EARLIER".to_string(),
            rows: earlier,
        });
    }
    out
}

pub fn unresolved_targets(network: &KnowledgeNetworkWire) -> Vec<KnowledgeUnresolvedTargetWire> {
    let mut nodes_by_id: HashMap<&str, (&str, &str)> = HashMap::new();
    for n in &network.nodes {
        nodes_by_id.insert(n.id.as_str(), (n.id.as_str(), n.title.as_str()));
    }
    let mut order: Vec<String> = Vec::new();
    let mut grouped: HashMap<String, (String, Vec<KnowledgeUnresolvedSourceWire>)> = HashMap::new();

    for link in &network.links {
        let Some(unresolved) = link.unresolved.as_deref() else {
            continue;
        };
        if unresolved.is_empty() {
            continue;
        }
        let key = unresolved.to_lowercase();
        let entry = grouped.entry(key.clone()).or_insert_with(|| {
            order.push(key);
            (unresolved.to_string(), Vec::new())
        });
        if let Some(&(src_id, src_title)) = nodes_by_id.get(link.source.as_str())
            && !entry.1.iter().any(|s| s.id == src_id)
        {
            entry.1.push(KnowledgeUnresolvedSourceWire {
                id: src_id.to_string(),
                title: src_title.to_string(),
            });
        }
    }

    let mut out: Vec<KnowledgeUnresolvedTargetWire> = order
        .into_iter()
        .filter_map(|k| grouped.remove(&k))
        .map(|(name, sources)| KnowledgeUnresolvedTargetWire { name, sources })
        .collect();
    out.sort_by(|lhs, rhs| {
        rhs.sources
            .len()
            .cmp(&lhs.sources.len())
            .then_with(|| natural_standard_cmp(&lhs.name, &rhs.name))
    });
    out
}

// MARK: - 8. Start & Capture Helpers

fn ticket_key_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\b[A-Z][A-Z0-9]{1,15}-\d{1,7}\b").expect("valid regex"))
}

fn deck_lead_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^(make|create|draft|build|write|turn|a deck|slides)\b")
            .expect("valid regex")
    })
}

fn design_lead_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^(make|create|draft|design|build|turn|sketch|map|diagram)\b")
            .expect("valid regex")
    })
}

fn bullet_prefix_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^([-*\u{2022}]|\d+[.)])\s+").expect("valid regex"))
}

pub fn is_deck_brief(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() {
        return false;
    }
    if t.split_whitespace().count() > 8 {
        return true;
    }
    deck_lead_regex().is_match(t)
}

pub fn is_design_brief(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() {
        return false;
    }
    if t.split_whitespace().count() > 6 {
        return true;
    }
    if ticket_key_regex().is_match(t) {
        return true;
    }
    design_lead_regex().is_match(t)
}

pub fn design_brief_title(s: &str) -> String {
    let t = s.trim();
    ticket_key_regex()
        .find(t)
        .map(|m| m.as_str().to_string())
        .unwrap_or_default()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SplitOutlineOutput {
    pub title: String,
    pub slides: String,
}

pub fn split_outline(outline: &str, title: &str) -> SplitOutlineOutput {
    let trimmed_title = title.trim();
    if !trimmed_title.is_empty() {
        return SplitOutlineOutput {
            title: trimmed_title.to_string(),
            slides: outline.trim().to_string(),
        };
    }
    let lines: Vec<&str> = outline
        .split('\n')
        .map(|l| l.trim_end_matches('\r'))
        .collect();
    let Some(first_idx) = lines.iter().position(|l| !l.trim().is_empty()) else {
        return SplitOutlineOutput {
            title: String::new(),
            slides: String::new(),
        };
    };
    let first_line = lines[first_idx].trim();
    let stripped = if let Some(m) = bullet_prefix_regex().find(first_line) {
        &first_line[m.end()..]
    } else {
        first_line
    };
    let rest = lines[first_idx + 1..].join("\n").trim().to_string();
    let title_trunc: String = stripped.chars().take(200).collect();
    SplitOutlineOutput {
        title: title_trunc,
        slides: rest,
    }
}

pub fn named_templates(templates: &HashMap<String, String>) -> Vec<String> {
    let mut keys: Vec<String> = templates
        .keys()
        .filter(|k| k.as_str() != "Daily")
        .cloned()
        .collect();
    keys.sort_by(|a, b| natural_standard_cmp(a, b));
    keys
}

pub fn capture_input(raw_text: &str) -> Option<KnowledgePageInputWire> {
    let t = raw_text.trim();
    if t.is_empty() {
        return None;
    }
    let lines: Vec<&str> = t.split('\n').map(|l| l.trim_end_matches('\r')).collect();
    let first = lines[0];
    let rest = lines[1..].join("\n").trim().to_string();
    let body = if !rest.is_empty() {
        rest
    } else if first.chars().count() > 120 {
        t.to_string()
    } else {
        String::new()
    };
    let title_trunc: String = first.chars().take(120).collect();
    Some(KnowledgePageInputWire {
        title: Some(title_trunc),
        path: None,
        body_md: Some(body),
        properties: None,
        audience: None,
        base_version_id: None,
        note: None,
        template: None,
    })
}

// MARK: - 9. Page Editor Seam

#[derive(Debug, Clone, Deserialize)]
pub struct EditorTargetInput {
    pub id: String,
    pub title: String,
    pub kind: String,
    pub canvas_id: Option<String>,
    pub sheet_workbook_id: Option<String>,
    pub body_md: Option<String>,
    #[serde(default)]
    pub embeds: Vec<KnowledgeEmbedWire>,
    #[serde(default)]
    pub query: HashMap<String, String>,
}

pub fn editor_target(input: &EditorTargetInput) -> KnowledgePageContentTargetWire {
    let mut forwarded = Vec::new();
    for key in ["brief", "outline", "review"] {
        if let Some(val) = input.query.get(key)
            && !val.is_empty()
        {
            forwarded.push((key.to_string(), val.clone()));
        }
    }
    let encoded_forward = encode_query_items(&forwarded);

    if input.kind == "sheet"
        && let Some(wid) = input.sheet_workbook_id.as_deref()
        && !wid.is_empty()
    {
        let path = if encoded_forward.is_empty() {
            format!("/sheets/{wid}")
        } else {
            format!("/sheets/{wid}?{encoded_forward}")
        };
        return KnowledgePageContentTargetWire::Sheet {
            workbook_id: wid.to_string(),
            hosted_path: path,
        };
    }
    if input.kind == "deck"
        && let Some(cid) = input.canvas_id.as_deref()
        && !cid.is_empty()
    {
        let path = if encoded_forward.is_empty() {
            format!("/apps/slides/{cid}")
        } else {
            format!("/apps/slides/{cid}?{encoded_forward}")
        };
        return KnowledgePageContentTargetWire::Deck {
            canvas_id: cid.to_string(),
            hosted_path: path,
        };
    }
    if input.kind == "design"
        && let Some(cid) = input.canvas_id.as_deref()
        && !cid.is_empty()
    {
        let path = if encoded_forward.is_empty() {
            format!("/apps/designs/{cid}")
        } else {
            format!("/apps/designs/{cid}?{encoded_forward}")
        };
        return KnowledgePageContentTargetWire::Design {
            canvas_id: cid.to_string(),
            hosted_path: path,
        };
    }

    let pdf_embeds: Vec<&KnowledgeEmbedWire> = input
        .embeds
        .iter()
        .filter(|embed| {
            if !embed.available {
                return false;
            }
            let Some(url) = embed.url.as_deref() else {
                return false;
            };
            if !url.starts_with("/api/v1/") || url.contains("..") {
                return false;
            }
            let ct = embed
                .content_type
                .as_deref()
                .unwrap_or("")
                .to_ascii_lowercase();
            ct.contains("pdf") || url.to_ascii_lowercase().ends_with(".pdf")
        })
        .collect();

    let trimmed_body = input.body_md.as_deref().unwrap_or("").trim();
    if pdf_embeds.len() == 1 {
        let pdf = pdf_embeds[0];
        if let Some(url) = pdf.url.as_deref() {
            let is_only_that_embed = trimmed_body.is_empty()
                || (!trimmed_body.contains('\n')
                    && trimmed_body.starts_with(&format!("![[{}", pdf.ref_val))
                    && trimmed_body.ends_with("]]"));
            if is_only_that_embed {
                let raw_title = pdf.title.as_deref().unwrap_or("").trim();
                let title = if !raw_title.is_empty() {
                    raw_title.to_string()
                } else if !input.title.is_empty() {
                    input.title.clone()
                } else {
                    "PDF".to_string()
                };
                return KnowledgePageContentTargetWire::Pdf {
                    source_path: url.to_string(),
                    title,
                };
            }
        }
    }

    if input.kind == "document"
        && let Some(cid) = input.canvas_id.as_deref()
        && !cid.is_empty()
        && trimmed_body.is_empty()
    {
        return KnowledgePageContentTargetWire::HostedPage {
            hosted_path: format!("/apps/docs/{cid}"),
        };
    }

    let base = format!("/knowledge/{}?embed=1", input.id);
    let full = if encoded_forward.is_empty() {
        base
    } else {
        format!("{base}&{encoded_forward}")
    };
    KnowledgePageContentTargetWire::HostedPage { hosted_path: full }
}

// MARK: - 10. Obsidian Vault Import Helpers

pub fn import_filter_label(filter: &str) -> &'static str {
    match filter {
        "renamed" => "Renamed",
        "conflicts" => "Conflicts",
        "unresolved" => "Unresolved",
        "files" => "Kept as files",
        "skipped" => "Skipped",
        _ => "All",
    }
}

pub fn import_step(state: Option<&str>) -> i64 {
    let Some(state) = state else { return 0 };
    match state {
        "queued" | "scanning" | "preview" => 1,
        _ => 2,
    }
}

pub fn is_import_polling(state: Option<&str>) -> bool {
    matches!(
        state,
        Some("queued" | "scanning" | "queued_commit" | "importing")
    )
}

pub fn classify_import_entry(
    entry: &KnowledgeVaultEntryWire,
) -> KnowledgeImportEntryClassificationWire {
    if let Some(err) = entry.error.as_deref()
        && !err.is_empty()
    {
        return KnowledgeImportEntryClassificationWire {
            filter: "skipped".to_string(),
            note: err.to_string(),
            symbol: "xmark.circle".to_string(),
            tone: "danger".to_string(),
        };
    }
    if entry.conflict == Some(true) {
        return KnowledgeImportEntryClassificationWire {
            filter: "conflicts".to_string(),
            note: "Already in Knowledge, edited since".to_string(),
            symbol: "exclamationmark.triangle".to_string(),
            tone: "warning".to_string(),
        };
    }
    if entry.renamed == Some(true) {
        let from_note = entry
            .original_title
            .as_deref()
            .map(|t| format!(" from \u{201C}{t}\u{201D}"))
            .unwrap_or_default();
        return KnowledgeImportEntryClassificationWire {
            filter: "renamed".to_string(),
            note: format!("Renamed{from_note}; the old name is kept as an alias"),
            symbol: "pencil".to_string(),
            tone: "human".to_string(),
        };
    }
    if entry.unsupported == Some(true) {
        return KnowledgeImportEntryClassificationWire {
            filter: "files".to_string(),
            note: "Not converted; kept as an attachment".to_string(),
            symbol: "doc".to_string(),
            tone: "neutral".to_string(),
        };
    }
    if entry.kind == "attachment" {
        return KnowledgeImportEntryClassificationWire {
            filter: "all".to_string(),
            note: "Attachment".to_string(),
            symbol: "paperclip".to_string(),
            tone: "neutral".to_string(),
        };
    }
    let note = if entry.daily == Some(true) {
        "Daily note".to_string()
    } else {
        entry
            .tags
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .map(|t| format!("#{t}"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    KnowledgeImportEntryClassificationWire {
        filter: "all".to_string(),
        note,
        symbol: "checkmark.circle".to_string(),
        tone: "done".to_string(),
    }
}

pub fn import_filter_counts(plan: Option<&KnowledgeVaultPlanWire>) -> BTreeMap<String, i64> {
    let mut counts = BTreeMap::new();
    counts.insert(
        "all".to_string(),
        plan.map(|p| p.entries.len() as i64).unwrap_or(0),
    );
    counts.insert("renamed".to_string(), 0);
    counts.insert("conflicts".to_string(), 0);
    counts.insert(
        "unresolved".to_string(),
        plan.map(|p| p.unresolved.len() as i64).unwrap_or(0),
    );
    counts.insert("files".to_string(), 0);
    counts.insert("skipped".to_string(), 0);

    if let Some(plan) = plan {
        for entry in &plan.entries {
            let f = classify_import_entry(entry).filter;
            if f != "all" {
                *counts.entry(f).or_insert(0) += 1;
            }
        }
    }
    counts
}

pub fn filtered_import_entries(
    plan: Option<&KnowledgeVaultPlanWire>,
    filter: &str,
) -> Vec<KnowledgeVaultEntryWire> {
    let Some(plan) = plan else {
        return Vec::new();
    };
    if filter == "all" || filter == "unresolved" {
        return plan.entries.clone();
    }
    plan.entries
        .iter()
        .filter(|e| classify_import_entry(e).filter == filter)
        .cloned()
        .collect()
}

pub fn import_report_summary(job: &KnowledgeImportJobWire) -> KnowledgeImportReportSummaryWire {
    let mut created_or_updated = 0;
    let mut unchanged = 0;
    let mut conflicts = 0;
    let mut skipped_or_failed = 0;
    let mut failures = Vec::new();

    if let Some(report) = job.report.as_deref() {
        for item in report {
            match item.status.as_str() {
                "created" | "updated" => created_or_updated += 1,
                "unchanged" => unchanged += 1,
                "conflict" => conflicts += 1,
                "skipped" | "failed" => {
                    skipped_or_failed += 1;
                    failures.push(item.clone());
                }
                _ => {}
            }
        }
    }

    KnowledgeImportReportSummaryWire {
        created_or_updated,
        unchanged,
        conflicts,
        skipped_or_failed,
        failures,
    }
}

pub fn format_byte_count(bytes: i64) -> String {
    if bytes >= 1_000_000_000 {
        return format!("{:.1} GB", bytes as f64 / 1_000_000_000.0);
    }
    let mb = ((bytes as f64 / 1_000_000.0).round() as i64).max(1);
    format!("{mb} MB")
}

// MARK: - Dispatch

#[derive(Debug, Deserialize)]
struct DestinationInput {
    screen: String,
    path: String,
    #[serde(default)]
    params: HashMap<String, String>,
    #[serde(default)]
    query: HashMap<String, String>,
}

#[derive(Debug, Deserialize)]
struct IdInput {
    id: String,
}

#[derive(Debug, Deserialize)]
struct FolderInput {
    folder: String,
}

#[derive(Debug, Deserialize)]
struct RefsInput {
    refs: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct DroppedMarkdownInput {
    item: KnowledgeDragItemSwiftWire,
    #[serde(default)]
    option_held: bool,
}

#[derive(Debug, Deserialize)]
struct DragItemInput {
    item: KnowledgeDragItemSwiftWire,
}

#[derive(Debug, Deserialize)]
struct RawInput {
    raw: String,
}

#[derive(Debug, Deserialize)]
struct SelectionClickInput {
    state: KnowledgeSelectionWire,
    id: String,
    ids: Vec<String>,
    modifier: String,
}

#[derive(Debug, Deserialize)]
struct SelectionIdsInput {
    state: KnowledgeSelectionWire,
    ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct SelectionTargetsInput {
    state: KnowledgeSelectionWire,
    id: String,
    ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct BuildTreeInput {
    rows: Vec<KnowledgePageRowDto>,
    #[serde(default)]
    attachments: Vec<KnowledgeAttachmentWire>,
    #[serde(default = "default_true_val")]
    prioritize_inbox: bool,
    #[serde(default)]
    include_empty_attachments_folder: bool,
}

fn default_true_val() -> bool {
    true
}

#[derive(Debug, Deserialize)]
struct FlattenTreeInput {
    root: KnowledgeTreeFolderWire,
    #[serde(default)]
    expanded: Vec<String>,
    #[serde(default)]
    show_all: Vec<String>,
    #[serde(default)]
    active_attachment_id: Option<String>,
    #[serde(default = "default_att_cap")]
    attachment_cap: i64,
}

fn default_att_cap() -> i64 {
    8
}

#[derive(Debug, Deserialize)]
struct CountInput {
    count: i64,
}

#[derive(Debug, Deserialize)]
struct TitlesInput {
    titles: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct ExplorerTitleInput {
    title: String,
    dropping_prefix: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TreeInput {
    root: KnowledgeTreeFolderWire,
}

#[derive(Debug, Deserialize)]
struct FilterAttachmentsInput {
    attachments: Vec<KnowledgeAttachmentWire>,
    text: String,
}

#[derive(Debug, Deserialize)]
struct FilterRowsInput {
    rows: Vec<KnowledgePageRowDto>,
    text: String,
}

#[derive(Debug, Deserialize)]
struct FindFolderInput {
    path: String,
    root: KnowledgeTreeFolderWire,
}

#[derive(Debug, Deserialize)]
struct TextInput {
    text: String,
}

#[derive(Debug, Deserialize)]
struct PageHrefInput {
    id: String,
    #[serde(default)]
    title: String,
}

#[derive(Debug, Deserialize)]
struct RowInput {
    row: KnowledgePageRowDto,
}

#[derive(Debug, Deserialize)]
struct JoinPathInput {
    folder: String,
    name: String,
}

#[derive(Debug, Deserialize)]
struct OptPathInput {
    path: Option<String>,
}

#[derive(Debug, Deserialize)]
struct MovedPathInput {
    path: String,
    from: String,
    to: String,
}

#[derive(Debug, Deserialize)]
struct MoveTargetsInput {
    folders: Vec<String>,
    path: String,
    is_folder: bool,
    #[serde(default)]
    filter: String,
}

#[derive(Debug, Deserialize)]
struct PlanDropInput {
    item: KnowledgeDragItemSwiftWire,
    destination_folder: String,
    #[serde(default)]
    expanded: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct PlanPageRenameInput {
    page: KnowledgePageRowDto,
    new_name: String,
}

#[derive(Debug, Deserialize)]
struct PlanFolderRenameInput {
    folder_path: String,
    new_name: String,
    #[serde(default)]
    expanded: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct NextUntitledPathInput {
    folder: String,
    existing_paths: Vec<String>,
    #[serde(default = "default_untitled")]
    base_name: String,
}

fn default_untitled() -> String {
    "Untitled".to_string()
}

#[derive(Debug, Deserialize)]
struct MinimalDeletePlanInput {
    selected_row_ids: Vec<String>,
    all_pages: Vec<KnowledgePageRowDto>,
}

#[derive(Debug, Deserialize)]
struct BulkMovePlanInput {
    selected_row_ids: Vec<String>,
    destination_folder: String,
    all_pages: Vec<KnowledgePageRowDto>,
}

#[derive(Debug, Deserialize)]
struct BulkAudienceTargetsInput {
    selected_row_ids: Vec<String>,
    all_pages: Vec<KnowledgePageRowDto>,
    audience: String,
}

#[derive(Debug, Deserialize)]
struct SearchFilterInput {
    filter: KnowledgeSearchFilterWire,
}

#[derive(Debug, Deserialize)]
struct SearchMatchesPropKeyInput {
    filter: KnowledgeSearchFilterWire,
    row: KnowledgePageRowDto,
}

#[derive(Debug, Deserialize)]
struct PropertiesInput {
    properties: BTreeMap<String, Value>,
}

#[derive(Debug, Deserialize)]
struct RowsOnlyInput {
    rows: Vec<KnowledgePageRowDto>,
}

#[derive(Debug, Deserialize)]
struct ValueOnlyInput {
    value: Value,
}

#[derive(Debug, Deserialize)]
struct HourInput {
    hour: i32,
}

#[derive(Debug, Deserialize)]
struct IsoDayInput {
    year: i32,
    month: i32,
    day: i32,
}

#[derive(Debug, Deserialize)]
struct RelativeAgoInput {
    elapsed_seconds: f64,
    is_same_day: bool,
    is_yesterday: bool,
    fallback_formatted: String,
}

#[derive(Debug, Deserialize)]
struct PageSymbolInput {
    kind: String,
    #[serde(default)]
    has_query: bool,
}

#[derive(Debug, Deserialize)]
struct HomeSummaryInput {
    all_pages: Vec<KnowledgePageRowDto>,
    recent_pages: Vec<KnowledgePageRowDto>,
    inbox_pages: Vec<KnowledgePageRowDto>,
    proposal_pages: Vec<KnowledgePageRowDto>,
    network: Option<KnowledgeNetworkWire>,
}

#[derive(Debug, Deserialize)]
struct RecentDayGroupsInput {
    rows: Vec<KnowledgePageRowDto>,
    buckets: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct NetworkInput {
    network: KnowledgeNetworkWire,
}

#[derive(Debug, Deserialize)]
struct SplitOutlineInput {
    outline: String,
    title: String,
}

#[derive(Debug, Deserialize)]
struct TemplatesInput {
    templates: HashMap<String, String>,
}

#[derive(Debug, Deserialize)]
struct OptStateInput {
    state: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ImportEntryInput {
    entry: KnowledgeVaultEntryWire,
}

#[derive(Debug, Deserialize)]
struct OptPlanInput {
    plan: Option<KnowledgeVaultPlanWire>,
}

#[derive(Debug, Deserialize)]
struct FilteredImportEntriesInput {
    plan: Option<KnowledgeVaultPlanWire>,
    filter: String,
}

#[derive(Debug, Deserialize)]
struct ImportJobInput {
    job: KnowledgeImportJobWire,
}

#[derive(Debug, Deserialize)]
struct BytesInput {
    bytes: i64,
}

#[derive(Debug, Serialize)]
struct StringOut {
    value: String,
}

#[derive(Debug, Serialize)]
struct OptStringOut {
    value: Option<String>,
}

#[derive(Debug, Serialize)]
struct BoolOut {
    value: bool,
}

#[derive(Debug, Serialize)]
struct IntOut {
    value: i64,
}

#[derive(Debug, Serialize)]
struct StringsOut {
    values: Vec<String>,
}

#[derive(Debug, Serialize)]
struct ValueOut {
    value: Value,
}

pub fn handle(op: &str, input_json: &str) -> Option<String> {
    match op {
        "shell.destination" => {
            let input: DestinationInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&destination(
                &input.screen,
                &input.path,
                &input.params,
                &input.query,
            ))
            .ok()
        }
        "shell.attachment_route" => {
            let input: IdInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringOut {
                value: attachment_route(&input.id),
            })
            .ok()
        }
        "shell.base_route" => {
            let input: IdInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringOut {
                value: base_route(&input.id),
            })
            .ok()
        }
        "shell.folder_base_route" => {
            let input: FolderInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringOut {
                value: folder_base_route(&input.folder),
            })
            .ok()
        }
        "shell.markdown_embed_block" => {
            let input: RefsInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringOut {
                value: markdown_embed_block(&input.refs),
            })
            .ok()
        }
        "shell.dropped_markdown" => {
            let input: DroppedMarkdownInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&OptStringOut {
                value: dropped_markdown(&input.item, input.option_held),
            })
            .ok()
        }
        "shell.drag_as_embed" => {
            let input: DragItemInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&drag_as_embed(&input.item)).ok()
        }
        "shell.drag_encode" => {
            let input: DragItemInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringOut {
                value: drag_encode(&input.item),
            })
            .ok()
        }
        "shell.drag_decode" => {
            let input: RawInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&drag_decode(&input.raw)).ok()
        }
        "shell.selection_click" => {
            let input: SelectionClickInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&selection_click(
                &input.state,
                &input.id,
                &input.ids,
                &input.modifier,
            ))
            .ok()
        }
        "shell.selection_select_all" => {
            let input: SelectionIdsInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&selection_select_all(&input.state, &input.ids)).ok()
        }
        "shell.selection_prune" => {
            let input: SelectionIdsInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&selection_prune(&input.state, &input.ids)).ok()
        }
        "shell.selection_targets" => {
            let input: SelectionTargetsInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringsOut {
                values: selection_targets(&input.state, &input.id, &input.ids),
            })
            .ok()
        }
        "shell.build_tree" => {
            let input: BuildTreeInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&build_tree(
                &input.rows,
                &input.attachments,
                input.prioritize_inbox,
                input.include_empty_attachments_folder,
            ))
            .ok()
        }
        "shell.flatten_tree" => {
            let input: FlattenTreeInput = serde_json::from_str(input_json).ok()?;
            let expanded: HashSet<String> = input.expanded.into_iter().collect();
            let show_all: HashSet<String> = input.show_all.into_iter().collect();
            serde_json::to_string(&flatten_tree(
                &input.root,
                &expanded,
                &show_all,
                input.active_attachment_id.as_deref(),
                input.attachment_cap,
            ))
            .ok()
        }
        "shell.format_word_count" => {
            let input: CountInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringOut {
                value: format_word_count(input.count),
            })
            .ok()
        }
        "shell.format_word_count_tooltip" => {
            let input: CountInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringOut {
                value: format_word_count_tooltip(input.count),
            })
            .ok()
        }
        "shell.shared_title_prefix" => {
            let input: TitlesInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&OptStringOut {
                value: shared_title_prefix(&input.titles),
            })
            .ok()
        }
        "shell.explorer_title" => {
            let input: ExplorerTitleInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringOut {
                value: explorer_title(&input.title, input.dropping_prefix.as_deref()),
            })
            .ok()
        }
        "shell.explorer_decor" => {
            let input: TreeInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&explorer_decor(&input.root)).ok()
        }
        "shell.filter_attachments" => {
            let input: FilterAttachmentsInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&filter_attachments(&input.attachments, &input.text)).ok()
        }
        "shell.filter_rows" => {
            let input: FilterRowsInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&filter_rows(&input.rows, &input.text)).ok()
        }
        "shell.find_folder" => {
            let input: FindFolderInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&find_folder(&input.path, &input.root)).ok()
        }
        "shell.slug" => {
            let input: TextInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringOut {
                value: slug(&input.text),
            })
            .ok()
        }
        "shell.page_href" => {
            let input: PageHrefInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringOut {
                value: page_href(&input.id, &input.title),
            })
            .ok()
        }
        "shell.page_href_for_row" => {
            let input: RowInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringOut {
                value: page_href_for_row(&input.row),
            })
            .ok()
        }
        "shell.normalize_folder_path" | "shell.normalize_import_folder" => {
            let input: TextInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringOut {
                value: normalize_folder_path(&input.text),
            })
            .ok()
        }
        "shell.parent_of" => {
            let input: TextInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringOut {
                value: parent_of(&input.text),
            })
            .ok()
        }
        "shell.name_of" => {
            let input: TextInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringOut {
                value: name_of(&input.text),
            })
            .ok()
        }
        "shell.join_path" => {
            let input: JoinPathInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringOut {
                value: join_path(&input.folder, &input.name),
            })
            .ok()
        }
        "shell.ancestors" => {
            let input: OptPathInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringsOut {
                values: ancestors(input.path.as_deref()),
            })
            .ok()
        }
        "shell.folder_paths" => {
            let input: TreeInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringsOut {
                values: folder_paths(&input.root),
            })
            .ok()
        }
        "shell.name_error" => {
            let input: TextInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&OptStringOut {
                value: name_error(&input.text),
            })
            .ok()
        }
        "shell.moved_path" => {
            let input: MovedPathInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringOut {
                value: moved_path(&input.path, &input.from, &input.to),
            })
            .ok()
        }
        "shell.move_targets" => {
            let input: MoveTargetsInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringsOut {
                values: move_targets(&input.folders, &input.path, input.is_folder, &input.filter),
            })
            .ok()
        }
        "shell.plan_drop" => {
            let input: PlanDropInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&plan_drop(
                &input.item,
                &input.destination_folder,
                &input.expanded,
            ))
            .ok()
        }
        "shell.plan_page_rename" => {
            let input: PlanPageRenameInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&plan_page_rename(&input.page, &input.new_name)).ok()
        }
        "shell.plan_folder_rename" => {
            let input: PlanFolderRenameInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&plan_folder_rename(
                &input.folder_path,
                &input.new_name,
                &input.expanded,
            ))
            .ok()
        }
        "shell.duplicate_page_input" => {
            let input: DuplicatePageInputArgs = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&duplicate_page_input(&input)).ok()
        }
        "shell.next_untitled_path" => {
            let input: NextUntitledPathInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringOut {
                value: next_untitled_path(&input.folder, &input.existing_paths, &input.base_name),
            })
            .ok()
        }
        "shell.minimal_delete_plan" => {
            let input: MinimalDeletePlanInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&minimal_delete_plan(
                &input.selected_row_ids,
                &input.all_pages,
            ))
            .ok()
        }
        "shell.bulk_move_plan" => {
            let input: BulkMovePlanInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&bulk_move_plan(
                &input.selected_row_ids,
                &input.destination_folder,
                &input.all_pages,
            ))
            .ok()
        }
        "shell.bulk_audience_targets" => {
            let input: BulkAudienceTargetsInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&bulk_audience_targets(
                &input.selected_row_ids,
                &input.all_pages,
                &input.audience,
            ))
            .ok()
        }
        "shell.search_has_active_filters" => {
            let input: SearchFilterInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&BoolOut {
                value: search_has_active_filters(&input.filter),
            })
            .ok()
        }
        "shell.search_requires_post_query" => {
            let input: SearchFilterInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&BoolOut {
                value: search_requires_post_query(&input.filter),
            })
            .ok()
        }
        "shell.search_build_query" => {
            let input: SearchFilterInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&search_build_query(&input.filter)).ok()
        }
        "shell.search_matches_client_side_property_key" => {
            let input: SearchMatchesPropKeyInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&BoolOut {
                value: search_matches_client_side_property_key(&input.filter, &input.row),
            })
            .ok()
        }
        "shell.parse_property_filter_value" => {
            let input: RawInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&ValueOut {
                value: parse_property_filter_value(&input.raw),
            })
            .ok()
        }
        "shell.tags_of" => {
            let input: PropertiesInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringsOut {
                values: tags_of(&input.properties),
            })
            .ok()
        }
        "shell.extract_tags" => {
            let input: RowsOnlyInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&extract_tags(&input.rows)).ok()
        }
        "shell.extract_property_keys" => {
            let input: RowsOnlyInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringsOut {
                values: extract_property_keys(&input.rows),
            })
            .ok()
        }
        "shell.visible_properties" => {
            let input: PropertiesInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&visible_properties(&input.properties)).ok()
        }
        "shell.format_property_value" => {
            let input: ValueOnlyInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringOut {
                value: format_property_value(&input.value),
            })
            .ok()
        }
        "shell.greeting" => {
            let input: HourInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringOut {
                value: greeting(input.hour).to_string(),
            })
            .ok()
        }
        "shell.first_name" => {
            let input: OptPathInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&OptStringOut {
                value: first_name(input.path.as_deref()),
            })
            .ok()
        }
        "shell.iso_day" => {
            let input: IsoDayInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringOut {
                value: iso_day(input.year, input.month, input.day),
            })
            .ok()
        }
        "shell.is_iso_date" => {
            let input: TextInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&BoolOut {
                value: is_iso_date(&input.text),
            })
            .ok()
        }
        "shell.relative_ago" => {
            let input: RelativeAgoInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringOut {
                value: relative_ago(
                    input.elapsed_seconds,
                    input.is_same_day,
                    input.is_yesterday,
                    &input.fallback_formatted,
                ),
            })
            .ok()
        }
        "shell.is_untitled" => {
            let input: TextInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&BoolOut {
                value: is_untitled(&input.text),
            })
            .ok()
        }
        "shell.display_title" => {
            let input: RowInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringOut {
                value: display_title(&input.row),
            })
            .ok()
        }
        "shell.folder_display" => {
            let input: TextInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringOut {
                value: folder_display(&input.text),
            })
            .ok()
        }
        "shell.page_symbol" => {
            let input: PageSymbolInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringOut {
                value: page_symbol(&input.kind, input.has_query).to_string(),
            })
            .ok()
        }
        "shell.is_default_kind_title" => {
            let input: TextInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&BoolOut {
                value: is_default_kind_title(&input.text),
            })
            .ok()
        }
        "shell.is_resumable" => {
            let input: RowInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&BoolOut {
                value: is_resumable(&input.row),
            })
            .ok()
        }
        "shell.home_summary" => {
            let input: HomeSummaryInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&home_summary(
                &input.all_pages,
                &input.recent_pages,
                &input.inbox_pages,
                &input.proposal_pages,
                input.network.as_ref(),
            ))
            .ok()
        }
        "shell.recent_day_groups" => {
            let input: RecentDayGroupsInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&recent_day_groups(&input.rows, &input.buckets)).ok()
        }
        "shell.unresolved_targets" => {
            let input: NetworkInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&unresolved_targets(&input.network)).ok()
        }
        "shell.is_deck_brief" => {
            let input: TextInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&BoolOut {
                value: is_deck_brief(&input.text),
            })
            .ok()
        }
        "shell.is_design_brief" => {
            let input: TextInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&BoolOut {
                value: is_design_brief(&input.text),
            })
            .ok()
        }
        "shell.design_brief_title" => {
            let input: TextInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringOut {
                value: design_brief_title(&input.text),
            })
            .ok()
        }
        "shell.split_outline" => {
            let input: SplitOutlineInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&split_outline(&input.outline, &input.title)).ok()
        }
        "shell.named_templates" => {
            let input: TemplatesInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringsOut {
                values: named_templates(&input.templates),
            })
            .ok()
        }
        "shell.capture_input" => {
            let input: TextInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&capture_input(&input.text)).ok()
        }
        "shell.editor_target" => {
            let input: EditorTargetInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&editor_target(&input)).ok()
        }
        "shell.import_filter_label" => {
            let input: TextInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringOut {
                value: import_filter_label(&input.text).to_string(),
            })
            .ok()
        }
        "shell.import_step" => {
            let input: OptStateInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&IntOut {
                value: import_step(input.state.as_deref()),
            })
            .ok()
        }
        "shell.is_import_polling" => {
            let input: OptStateInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&BoolOut {
                value: is_import_polling(input.state.as_deref()),
            })
            .ok()
        }
        "shell.classify_import_entry" => {
            let input: ImportEntryInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&classify_import_entry(&input.entry)).ok()
        }
        "shell.import_filter_counts" => {
            let input: OptPlanInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&import_filter_counts(input.plan.as_ref())).ok()
        }
        "shell.filtered_import_entries" => {
            let input: FilteredImportEntriesInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&filtered_import_entries(input.plan.as_ref(), &input.filter)).ok()
        }
        "shell.import_report_summary" => {
            let input: ImportJobInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&import_report_summary(&input.job)).ok()
        }
        "shell.format_byte_count" => {
            let input: BytesInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringOut {
                value: format_byte_count(input.bytes),
            })
            .ok()
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domains::knowledge::core::types::{
        KnowledgeNetworkLinkWire, KnowledgeNetworkNodeWire,
    };
    use serde_json::json;

    fn make_row(id: &str, title: Option<&str>, path: &str) -> KnowledgePageRowDto {
        KnowledgePageRowDto {
            id: id.to_string(),
            title: title.map(String::from).unwrap_or_else(|| name_of(path)),
            path: path.to_string(),
            audience: "private".to_string(),
            summary: String::new(),
            properties: BTreeMap::new(),
            updated_at: String::new(),
            version_id: None,
            pending: 0,
            unresolved: 0,
            word_count: 0,
            kind: "document".to_string(),
            canvas_id: None,
            sheet_workbook_id: None,
        }
    }

    #[test]
    fn test_destination_routing() {
        let empty = HashMap::new();
        assert_eq!(
            destination("knowledge", "/knowledge", &empty, &empty),
            KnowledgeDestinationWire::Home
        );
        let q_deck = HashMap::from([("kind".into(), "DECK".into())]);
        assert_eq!(
            destination("knowledge", "/knowledge", &empty, &q_deck),
            KnowledgeDestinationWire::Start {
                kind: "deck".into()
            }
        );
        let q_folder = HashMap::from([("folder".into(), "/Projects//Vesper/".into())]);
        assert_eq!(
            destination("knowledge", "/knowledge/bases", &empty, &q_folder),
            KnowledgeDestinationWire::FolderBase {
                folder: "Projects/Vesper".into()
            }
        );
        let p_id = HashMap::from([("id".into(), "base-42".into())]);
        assert_eq!(
            destination("knowledge", "/knowledge/bases/base-42", &p_id, &empty),
            KnowledgeDestinationWire::Base {
                id: "base-42".into()
            }
        );
        assert_eq!(
            destination("knowledgePage", "/wiki/Arch/ADR", &empty, &empty),
            KnowledgeDestinationWire::LegacyWiki {
                path: "/wiki/Arch/ADR".into()
            }
        );
        assert_eq!(
            destination("knowledgeGraph", "/knowledge/graph", &empty, &empty),
            KnowledgeDestinationWire::Graph
        );
    }

    #[test]
    fn test_build_tree_flatten_and_word_counts() {
        let mut r1 = make_row("1", None, "Book/Part 1/Chapter 1");
        r1.word_count = 1_200;
        let mut r2 = make_row("2", None, "Book/Part 1/Chapter 2");
        r2.word_count = 850;
        let r3 = make_row("3", None, "Inbox/Idea 1");
        let r4 = make_row("4", None, "Daily/2026-11-18");
        let r5 = make_row("5", None, "Daily/2026-11-20");

        let tree = build_tree(&[r1, r2, r3, r4, r5], &[], true, false);
        assert_eq!(tree.count, 5);
        assert_eq!(tree.word_count, 2_050);
        let names: Vec<&str> = tree.folders.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, vec!["Inbox", "Book", "Daily"]);
        let daily = &tree.folders[2];
        assert_eq!(daily.pages[0].title, "2026-11-20");
        assert_eq!(daily.pages[1].title, "2026-11-18");

        let book = find_folder("/Book/", &tree).unwrap();
        assert_eq!(book.word_count, 2_050);
        assert_eq!(
            folder_paths(&tree),
            vec!["Book", "Book/Part 1", "Daily", "Inbox"]
        );
    }

    #[test]
    fn test_format_word_count_and_tooltip() {
        assert_eq!(format_word_count(0), "");
        assert_eq!(format_word_count(-5), "");
        assert_eq!(format_word_count(1), "1");
        assert_eq!(format_word_count(999), "999");
        assert_eq!(format_word_count(1_000), "1k");
        assert_eq!(format_word_count(1_240), "1.2k");
        assert_eq!(format_word_count(12_450), "12.5k");
        assert_eq!(format_word_count(99_960), "100k");
        assert_eq!(format_word_count(125_000), "125k");
        assert_eq!(format_word_count(999_960), "1M");
        assert_eq!(format_word_count(1_250_000), "1.3M");
        assert_eq!(format_word_count_tooltip(1), "1 word");
        assert_eq!(format_word_count_tooltip(1_234), "1,234 words");
    }

    #[test]
    fn test_shared_title_prefix_and_decor() {
        let adrs: Vec<String> = vec![
            "ADR - Project spaces".into(),
            "ADR - Provider routing".into(),
            "ADR - Push gates".into(),
        ];
        assert_eq!(shared_title_prefix(&adrs).as_deref(), Some("ADR - "));
        assert_eq!(
            explorer_title("ADR - Push gates", Some("ADR - ")),
            "Push gates"
        );
        assert_eq!(shared_title_prefix(&adrs[..2]), None);
    }

    #[test]
    fn test_paths_slugs_rename_and_plans() {
        assert_eq!(slug("ADR 1: Storage & Auth!"), "adr-1-storage-auth");
        assert_eq!(page_href("id-1", "ADR 1"), "/knowledge/id-1/adr-1");
        assert_eq!(page_href("id-1", "!!!"), "/knowledge/id-1");
        assert_eq!(moved_path("NPCs/Alice", "NPCs", "People"), "People/Alice");
        assert_eq!(moved_path("NPCs2/Bob", "NPCs", "People"), "NPCs2/Bob");

        assert_eq!(
            next_untitled_path("", &["untitled".into(), "Untitled 2".into()], "Untitled"),
            "Untitled 3"
        );

        let pages = vec![
            make_row("1", None, "Projects/A"),
            make_row("2", None, "Projects/Sub/B"),
            make_row("5", None, "Loose"),
        ];
        let del = minimal_delete_plan(
            &[
                "f:Projects".into(),
                "f:Projects/Sub".into(),
                "p:1".into(),
                "p:5".into(),
            ],
            &pages,
        );
        assert_eq!(del.folders, vec!["Projects"]);
        assert_eq!(del.page_ids, vec!["5"]);
        assert_eq!(del.affected_page_count, 3);
    }

    #[test]
    fn test_selection_lifecycle() {
        let ids: Vec<String> = vec!["f:A".into(), "p:1".into(), "p:2".into(), "p:3".into()];
        let s = KnowledgeSelectionWire::default();
        let s = selection_click(&s, "p:1", &ids, "none");
        assert_eq!(s.selected, vec!["p:1"]);
        let s = selection_click(&s, "p:3", &ids, "extend");
        assert_eq!(s.selected, vec!["p:1", "p:2", "p:3"]);
        let s = selection_click(&s, "p:2", &ids, "toggle");
        assert_eq!(s.selected, vec!["p:1", "p:3"]);
        assert_eq!(selection_targets(&s, "p:1", &ids), vec!["p:1", "p:3"]);
        assert_eq!(selection_targets(&s, "p:2", &ids), vec!["p:2"]);
    }

    #[test]
    fn test_start_capture_editor_target_and_import() {
        assert!(is_deck_brief("make a deck about quarterly planning"));
        assert!(!is_deck_brief("Q4 Roadmap"));
        assert!(is_design_brief("LAZYAGENTS-284 layout"));
        assert_eq!(
            design_brief_title("Wireframes for LAZYAGENTS-284"),
            "LAZYAGENTS-284"
        );

        let split = split_outline("\n1. Intro Deck\nSlide A\nSlide B", "");
        assert_eq!(split.title, "Intro Deck");
        assert_eq!(split.slides, "Slide A\nSlide B");

        let cap = capture_input("Idea title\nLine 2\nLine 3").unwrap();
        assert_eq!(cap.title.as_deref(), Some("Idea title"));
        assert_eq!(cap.body_md.as_deref(), Some("Line 2\nLine 3"));

        let target = editor_target(&EditorTargetInput {
            id: "1".into(),
            title: "Deck".into(),
            kind: "deck".into(),
            canvas_id: Some("c1".into()),
            sheet_workbook_id: None,
            body_md: None,
            embeds: vec![],
            query: HashMap::from([
                ("brief".into(), "hi".into()),
                ("ignored".into(), "x".into()),
                ("review".into(), "1".into()),
            ]),
        });
        assert_eq!(
            target,
            KnowledgePageContentTargetWire::Deck {
                canvas_id: "c1".into(),
                hosted_path: "/apps/slides/c1?brief=hi&review=1".into(),
            }
        );

        let net = KnowledgeNetworkWire {
            nodes: vec![
                KnowledgeNetworkNodeWire {
                    id: "1".into(),
                    title: "P1".into(),
                    path: "P1".into(),
                    audience: "private".into(),
                },
                KnowledgeNetworkNodeWire {
                    id: "2".into(),
                    title: "P2".into(),
                    path: "P2".into(),
                    audience: "private".into(),
                },
            ],
            links: vec![
                KnowledgeNetworkLinkWire {
                    source: "1".into(),
                    target: None,
                    unresolved: Some("Missing Page".into()),
                },
                KnowledgeNetworkLinkWire {
                    source: "2".into(),
                    target: None,
                    unresolved: Some("missing page".into()),
                },
            ],
        };
        let unresolved = unresolved_targets(&net);
        assert_eq!(unresolved.len(), 1);
        assert_eq!(unresolved[0].sources.len(), 2);

        assert_eq!(format_byte_count(500), "1 MB");
        assert_eq!(format_byte_count(5_200_000), "5 MB");
        assert_eq!(format_byte_count(1_500_000_000), "1.5 GB");
        assert_eq!(parse_property_filter_value("42"), json!(42));
    }

    #[test]
    fn test_diacritic_filter_and_flatten_attachment_cap() {
        let mut r1 = make_row("1", Some("Café Menu"), "Food/Cafe");
        r1.summary = "Morning espresso".into();
        let mut r2 = make_row("2", Some("Budget"), "Finance/Budget");
        r2.properties.insert("tags".into(), json!(["#ops-review"]));

        assert_eq!(filter_rows(&[r1.clone(), r2.clone()], "cafe").len(), 1);
        assert_eq!(
            filter_rows(&[r1.clone(), r2.clone()], "ops-review").len(),
            1
        );

        let atts: Vec<KnowledgeAttachmentWire> = (0..10)
            .map(|i| KnowledgeAttachmentWire {
                id: format!("a{i}"),
                filename: format!("file-{i:02}.png"),
                title: format!("file-{i:02}.png"),
                path: format!("attachments/file-{i:02}.png"),
                ref_val: format!("attachment:a{i}/file.png"),
                url: format!("/u/a{i}"),
                content_type: "image/png".into(),
                size_bytes: 100,
                created_at: String::new(),
                usage_count: 1,
                used_in: vec![],
                is_owner: true,
            })
            .collect();
        let tree = build_tree(&[r1], &atts, true, false);
        let expanded = HashSet::from(["attachments".to_string()]);
        let flat = flatten_tree(&tree, &expanded, &HashSet::new(), Some("a9"), 8);
        assert!(flat.iter().any(|r| r.id == "a:a9"));
        assert!(flat.iter().any(|r| matches!(
            &r.kind,
            KnowledgeExplorerRowKindWire::ShowMore {
                hidden_count: 1,
                ..
            }
        )));
    }

    #[test]
    fn test_drag_drop_rename_duplicate_and_bulk_plans() {
        let drag = KnowledgeDragItemSwiftWire {
            kind: "page".into(),
            id: "p1".into(),
            path: "Notes/Spec".into(),
            title: "Spec".into(),
            ref_val: None,
            content_type: None,
            url: None,
        };
        let encoded = drag_encode(&drag);
        assert_eq!(drag_decode(&encoded), Some(drag.clone()));
        assert_eq!(
            dropped_markdown(&drag, false).as_deref(),
            Some("[[Notes/Spec]]")
        );
        assert_eq!(
            dropped_markdown(&drag, true).as_deref(),
            Some("![[Notes/Spec]]")
        );
        assert_eq!(
            plan_drop(&drag, "Archive", &[]),
            Some(KnowledgeMovePlanWire::MovePage {
                id: "p1".into(),
                new_path: "Archive/Spec".into(),
                title: None,
            })
        );
        assert_eq!(plan_drop(&drag, "Notes", &[]), None);

        let page_row = make_row("p1", Some("Old"), "Projects/Old");
        let renamed = plan_page_rename(&page_row, "  New  ").unwrap();
        assert_eq!(renamed.title, "New");
        assert_eq!(renamed.path, "Projects/New");
        assert_eq!(plan_page_rename(&page_row, "a/b"), None);

        let dup = duplicate_page_input(&DuplicatePageInputArgs {
            title: "Spec".into(),
            path: Some("Notes/Spec".into()),
            body_md: Some("Body".into()),
            properties: BTreeMap::new(),
            audience: "agent".into(),
            existing_paths: vec!["Notes/Spec copy".into(), "notes/spec copy 2".into()],
        });
        assert_eq!(dup.title.as_deref(), Some("Spec copy 3"));
        assert_eq!(dup.audience.as_deref(), Some("private"));

        let mut p1 = make_row("1", None, "Projects/A");
        p1.audience = "private".into();
        let mut p4 = make_row("4", None, "Archive/D");
        p4.audience = "agent".into();
        let targets =
            bulk_audience_targets(&["f:Projects".into(), "p:4".into()], &[p1, p4], "shared");
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].id, "1");
    }

    #[test]
    fn test_search_filter_home_summary_and_vault_import() {
        let f = KnowledgeSearchFilterWire {
            text: "  adr  ".into(),
            tag: "##arch".into(),
            folder: "/Projects//Vesper/".into(),
            property_key: "priority".into(),
            property_value: "2".into(),
            audience: Some("agent".into()),
            kind: Some("document".into()),
            orphans_only: true,
            unresolved_only: false,
            include_agent: false,
            limit: 50,
            offset: 25,
        };
        assert!(search_has_active_filters(&f));
        assert!(search_requires_post_query(&f));
        let q = search_build_query(&f);
        assert_eq!(q.text.as_deref(), Some("adr"));
        assert_eq!(q.tag.as_deref(), Some("arch"));
        assert_eq!(q.include_agent, Some(true));
        assert_eq!(q.properties.unwrap().get("priority"), Some(&json!(2)));

        let blank = make_row("blank", Some("Untitled"), "Untitled");
        let mut note = make_row("note", Some("Notes"), "Notes");
        note.summary = "Real text.".into();
        note.word_count = 2;
        assert!(!is_resumable(&blank));
        assert!(is_resumable(&note));

        let summary = home_summary(
            &[blank.clone(), note.clone()],
            &[blank, note],
            &[],
            &[],
            None,
        );
        assert_eq!(
            summary.latest_page.as_ref().map(|p| p.id.as_str()),
            Some("note")
        );

        let err_entry = KnowledgeVaultEntryWire {
            source: "bad.md".into(),
            path: "bad".into(),
            kind: "markdown".into(),
            title: None,
            renamed: None,
            conflict: Some(true),
            duplicate: None,
            original_title: None,
            existing_id: None,
            tags: None,
            daily: None,
            error: Some("Too large".into()),
            unsupported: None,
        };
        let cls = classify_import_entry(&err_entry);
        assert_eq!(cls.filter, "skipped");
        assert_eq!(cls.tone, "danger");

        let plan = KnowledgeVaultPlanWire {
            entries: vec![err_entry],
            notes: 1,
            attachments: 0,
            resolved: 0,
            unresolved: vec!["A".into(), "B".into()],
            folders: vec![],
            tags: vec![],
        };
        let counts = import_filter_counts(Some(&plan));
        assert_eq!(counts.get("all"), Some(&1));
        assert_eq!(counts.get("skipped"), Some(&1));
        assert_eq!(counts.get("unresolved"), Some(&2));
    }
}
