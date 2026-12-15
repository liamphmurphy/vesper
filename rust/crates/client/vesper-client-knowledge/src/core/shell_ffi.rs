//! Typed UniFFI exports for Knowledge Shell domain logic.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::Value;
use vesper_client_api::generated::domain_schemas::{
    DomainInt, KnowledgeAttachment, KnowledgeAttachmentUsage, KnowledgeAudience,
    KnowledgeImportReportSummary, KnowledgeImportResult, KnowledgeNetwork, KnowledgePageKind,
    KnowledgeVaultEntry, KnowledgeVaultPlan,
};

use crate::core::shell::{
    self, DuplicatePageInputArgs, EditorTargetInput, KnowledgeDestinationWire,
    KnowledgeDragItemSwiftWire, KnowledgeExplorerRowKindWire, KnowledgeMovePlanWire,
    KnowledgePageContentTargetWire, KnowledgeSearchFilterWire, KnowledgeSelectionWire,
    KnowledgeTreeFolderWire,
};
use crate::core::types::{
    KnowledgeAttachmentUsageDto, KnowledgeAttachmentWire, KnowledgeEmbedWire,
    KnowledgeImportJobWire, KnowledgeImportResultWire, KnowledgeNetworkLinkWire,
    KnowledgeNetworkNodeWire, KnowledgeNetworkWire, KnowledgePageRowDto, KnowledgeVaultEntryWire,
    KnowledgeVaultPlanWire, normalize_folder_path,
};

// MARK: - Helper Conversions for Dynamic JSON Properties

fn parse_props_json(json: &str) -> BTreeMap<String, Value> {
    if json.is_empty() || json == "{}" {
        return BTreeMap::new();
    }
    serde_json::from_str(json).unwrap_or_default()
}

fn encode_props_json(props: &BTreeMap<String, Value>) -> String {
    if props.is_empty() {
        return "{}".to_string();
    }
    serde_json::to_string(props).unwrap_or_else(|_| "{}".to_string())
}

// MARK: - Domain Enum Wire Names (the shell logic matches on the API strings)

pub(crate) fn audience_wire(audience: &KnowledgeAudience) -> &'static str {
    match audience {
        KnowledgeAudience::Private => "private",
        KnowledgeAudience::Shared => "shared",
        KnowledgeAudience::Agent => "agent",
    }
}

pub(crate) fn page_kind_wire(kind: &KnowledgePageKind) -> &'static str {
    match kind {
        KnowledgePageKind::Document => "document",
        KnowledgePageKind::Sheet => "sheet",
        KnowledgePageKind::Deck => "deck",
        KnowledgePageKind::Design => "design",
    }
}

/// Unknown kinds fall back to a document, as the page decoder does.
fn page_kind_from_wire(raw: &str) -> KnowledgePageKind {
    match raw {
        "sheet" => KnowledgePageKind::Sheet,
        "deck" => KnowledgePageKind::Deck,
        "design" => KnowledgePageKind::Design,
        _ => KnowledgePageKind::Document,
    }
}

// MARK: - Core Enums & Records (aliased directly in Swift)

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum KnViewMode {
    Yours,
    Agent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum KnDragItemKind {
    Page,
    Folder,
    Attachment,
}

impl KnDragItemKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Page => "page",
            Self::Folder => "folder",
            Self::Attachment => "attachment",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "page" => Some(Self::Page),
            "folder" => Some(Self::Folder),
            "attachment" => Some(Self::Attachment),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct KnDragItem {
    pub kind: KnDragItemKind,
    pub id: String,
    pub path: String,
    pub title: String,
    #[uniffi(default = None)]
    pub r#ref: Option<String>,
    #[uniffi(default = None)]
    pub content_type: Option<String>,
    #[uniffi(default = None)]
    pub url: Option<String>,
}

impl KnDragItem {
    fn to_wire(&self) -> KnowledgeDragItemSwiftWire {
        KnowledgeDragItemSwiftWire {
            kind: self.kind.as_str().to_string(),
            id: self.id.clone(),
            path: self.path.clone(),
            title: self.title.clone(),
            ref_val: self.r#ref.clone(),
            content_type: self.content_type.clone(),
            url: self.url.clone(),
        }
    }

    fn from_wire(w: KnowledgeDragItemSwiftWire) -> Option<Self> {
        Some(Self {
            kind: KnDragItemKind::parse(&w.kind)?,
            id: w.id,
            path: w.path,
            title: w.title,
            r#ref: w.ref_val,
            content_type: w.content_type,
            url: w.url,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum KnSelectionModifier {
    None,
    Toggle,
    Extend,
}

impl KnSelectionModifier {
    fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Toggle => "toggle",
            Self::Extend => "extend",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KnSelectionState {
    pub selected: Vec<String>,
    pub focused: Option<String>,
    pub anchor: Option<String>,
}

impl From<KnSelectionState> for KnowledgeSelectionWire {
    fn from(s: KnSelectionState) -> Self {
        Self {
            selected: s.selected,
            focused: s.focused,
            anchor: s.anchor,
        }
    }
}

impl From<KnowledgeSelectionWire> for KnSelectionState {
    fn from(w: KnowledgeSelectionWire) -> Self {
        Self {
            selected: w.selected,
            focused: w.focused,
            anchor: w.anchor,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum KnDestination {
    Home,
    Start { kind: KnowledgePageKind },
    Search { initial_query: Option<String> },
    Connect,
    Graph,
    Base { id: String },
    FolderBase { folder: String },
    Page { id: String },
    Attachment { id: String },
    LegacyWiki { path: String },
}

impl From<KnowledgeDestinationWire> for KnDestination {
    fn from(w: KnowledgeDestinationWire) -> Self {
        match w {
            KnowledgeDestinationWire::Home => Self::Home,
            KnowledgeDestinationWire::Start { kind } => Self::Start {
                kind: page_kind_from_wire(&kind),
            },
            KnowledgeDestinationWire::Search { initial_query } => Self::Search { initial_query },
            KnowledgeDestinationWire::Connect => Self::Connect,
            KnowledgeDestinationWire::Graph => Self::Graph,
            KnowledgeDestinationWire::Base { id } => Self::Base { id },
            KnowledgeDestinationWire::FolderBase { folder } => Self::FolderBase { folder },
            KnowledgeDestinationWire::Page { id } => Self::Page { id },
            KnowledgeDestinationWire::Attachment { id } => Self::Attachment { id },
            KnowledgeDestinationWire::LegacyWiki { path } => Self::LegacyWiki { path },
        }
    }
}

#[uniffi::export]
impl KnDestination {
    /// The page the destination shows, so the explorer can highlight its row.
    pub fn active_page_id(&self) -> Option<String> {
        match self {
            Self::Page { id } => Some(id.clone()),
            _ => None,
        }
    }

    pub fn active_attachment_id(&self) -> Option<String> {
        match self {
            Self::Attachment { id } => Some(id.clone()),
            _ => None,
        }
    }

    pub fn active_base_id(&self) -> Option<String> {
        match self {
            Self::Base { id } => Some(id.clone()),
            _ => None,
        }
    }

    pub fn active_folder_base(&self) -> Option<String> {
        match self {
            Self::FolderBase { folder } => Some(folder.clone()),
            _ => None,
        }
    }

    /// Human-readable screen label passed to `knowledge.chat` when not viewing a specific page.
    pub fn screen_label(&self) -> String {
        let (kind, start_kind, folder) = match self {
            Self::Home => ("home", None, None),
            Self::Graph => ("graph", None, None),
            Self::Connect => ("connect", None, None),
            Self::Search { .. } => ("search", None, None),
            Self::Start { kind } => ("start", Some(page_kind_wire(kind)), None),
            Self::Page { .. } => ("page", None, None),
            Self::Base { .. } => ("base", None, None),
            Self::FolderBase { folder } => ("folderBase", None, Some(folder.as_str())),
            Self::LegacyWiki { .. } => ("legacyWiki", None, None),
            Self::Attachment { .. } => ("attachment", None, None),
        };
        crate::panels::inspector::screen_label(kind, start_kind, folder)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum KnMovePlan {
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

impl From<KnowledgeMovePlanWire> for KnMovePlan {
    fn from(w: KnowledgeMovePlanWire) -> Self {
        match w {
            KnowledgeMovePlanWire::MovePage {
                id,
                new_path,
                title,
            } => Self::MovePage {
                id,
                new_path,
                title,
            },
            KnowledgeMovePlanWire::MoveFolder {
                from,
                to,
                updated_expanded,
            } => Self::MoveFolder {
                from,
                to,
                updated_expanded,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct KnUnresolvedSource {
    pub id: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct KnUnresolvedTarget {
    pub name: String,
    pub sources: Vec<KnUnresolvedSource>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum KnPageContentTarget {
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

impl From<KnowledgePageContentTargetWire> for KnPageContentTarget {
    fn from(w: KnowledgePageContentTargetWire) -> Self {
        match w {
            KnowledgePageContentTargetWire::Sheet {
                workbook_id,
                hosted_path,
            } => Self::Sheet {
                workbook_id,
                hosted_path,
            },
            KnowledgePageContentTargetWire::Deck {
                canvas_id,
                hosted_path,
            } => Self::Deck {
                canvas_id,
                hosted_path,
            },
            KnowledgePageContentTargetWire::Design {
                canvas_id,
                hosted_path,
            } => Self::Design {
                canvas_id,
                hosted_path,
            },
            KnowledgePageContentTargetWire::Pdf { source_path, title } => {
                Self::Pdf { source_path, title }
            }
            KnowledgePageContentTargetWire::HostedPage { hosted_path } => {
                Self::HostedPage { hosted_path }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum KnImportFilter {
    All,
    Renamed,
    Conflicts,
    Unresolved,
    Files,
    Skipped,
}

impl KnImportFilter {
    fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Renamed => "renamed",
            Self::Conflicts => "conflicts",
            Self::Unresolved => "unresolved",
            Self::Files => "files",
            Self::Skipped => "skipped",
        }
    }

    fn parse(raw: &str) -> Self {
        match raw {
            "renamed" => Self::Renamed,
            "conflicts" => Self::Conflicts,
            "unresolved" => Self::Unresolved,
            "files" => Self::Files,
            "skipped" => Self::Skipped,
            _ => Self::All,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum KnImportStep {
    Upload,
    Review,
    Importing,
}

// MARK: - Domain Transport Records

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KnPageRow {
    pub id: String,
    pub title: String,
    pub path: String,
    pub audience: String,
    pub summary: String,
    pub properties_json: String,
    pub updated_at: String,
    pub version_id: Option<String>,
    pub pending: i64,
    pub unresolved: i64,
    pub word_count: i64,
    pub kind: String,
    pub canvas_id: Option<String>,
    pub sheet_workbook_id: Option<String>,
}

impl KnPageRow {
    fn to_dto(&self) -> KnowledgePageRowDto {
        KnowledgePageRowDto {
            id: self.id.clone(),
            title: self.title.clone(),
            path: self.path.clone(),
            audience: self.audience.clone(),
            summary: self.summary.clone(),
            properties: parse_props_json(&self.properties_json),
            updated_at: self.updated_at.clone(),
            version_id: self.version_id.clone(),
            pending: self.pending,
            unresolved: self.unresolved,
            word_count: self.word_count,
            kind: self.kind.clone(),
            canvas_id: self.canvas_id.clone(),
            sheet_workbook_id: self.sheet_workbook_id.clone(),
        }
    }

    fn from_dto(d: KnowledgePageRowDto) -> Self {
        Self {
            id: d.id,
            title: d.title,
            path: d.path,
            audience: d.audience,
            summary: d.summary,
            properties_json: encode_props_json(&d.properties),
            updated_at: d.updated_at,
            version_id: d.version_id,
            pending: d.pending,
            unresolved: d.unresolved,
            word_count: d.word_count,
            kind: d.kind,
            canvas_id: d.canvas_id,
            sheet_workbook_id: d.sheet_workbook_id,
        }
    }
}

fn attachment_to_wire(a: &KnowledgeAttachment) -> KnowledgeAttachmentWire {
    KnowledgeAttachmentWire {
        id: a.id.clone(),
        filename: a.filename.clone(),
        title: a.title.clone(),
        path: a.path.clone(),
        ref_val: a.r#ref.clone(),
        url: a.url.clone(),
        content_type: a.content_type.clone(),
        size_bytes: a.size_bytes,
        created_at: a.created_at.clone(),
        usage_count: a.usage_count.0,
        used_in: a
            .used_in
            .iter()
            .map(|u| KnowledgeAttachmentUsageDto {
                id: u.id.clone(),
                title: u.title.clone(),
                path: u.path.clone(),
            })
            .collect(),
        is_owner: a.is_owner,
    }
}

fn attachment_from_wire(w: KnowledgeAttachmentWire) -> KnowledgeAttachment {
    KnowledgeAttachment {
        id: w.id,
        filename: w.filename,
        title: w.title,
        path: w.path,
        r#ref: w.ref_val,
        url: w.url,
        content_type: w.content_type,
        size_bytes: w.size_bytes,
        created_at: w.created_at,
        usage_count: DomainInt(w.usage_count),
        used_in: w
            .used_in
            .into_iter()
            .map(|u| KnowledgeAttachmentUsage {
                id: u.id,
                title: u.title,
                path: u.path,
            })
            .collect(),
        is_owner: w.is_owner,
    }
}

/// Flattened pre-order tree node (index 0 is root; `parent_index` references an earlier node).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct KnTreeFolderNode {
    pub name: String,
    pub path: String,
    pub parent_index: Option<u32>,
    pub pages: Vec<KnPageRow>,
    pub attachments: Vec<KnowledgeAttachment>,
    pub count: i64,
    pub word_count: i64,
}

fn flatten_folder_to_nodes(root: &KnowledgeTreeFolderWire) -> Vec<KnTreeFolderNode> {
    fn walk(
        folder: &KnowledgeTreeFolderWire,
        parent: Option<u32>,
        out: &mut Vec<KnTreeFolderNode>,
    ) {
        let idx = out.len() as u32;
        out.push(KnTreeFolderNode {
            name: folder.name.clone(),
            path: folder.path.clone(),
            parent_index: parent,
            pages: folder
                .pages
                .iter()
                .cloned()
                .map(KnPageRow::from_dto)
                .collect(),
            attachments: folder
                .attachments
                .iter()
                .cloned()
                .map(attachment_from_wire)
                .collect(),
            count: folder.count,
            word_count: folder.word_count,
        });
        for child in &folder.folders {
            walk(child, Some(idx), out);
        }
    }
    let mut out = Vec::new();
    walk(root, None, &mut out);
    out
}

fn unflatten_nodes_to_folder(nodes: &[KnTreeFolderNode]) -> KnowledgeTreeFolderWire {
    if nodes.is_empty() {
        return KnowledgeTreeFolderWire {
            name: String::new(),
            path: String::new(),
            folders: Vec::new(),
            pages: Vec::new(),
            attachments: Vec::new(),
            count: 0,
            word_count: 0,
        };
    }
    let mut children_map: Vec<Vec<usize>> = vec![Vec::new(); nodes.len()];
    for (i, node) in nodes.iter().enumerate().skip(1) {
        if let Some(p) = node.parent_index {
            let pi = p as usize;
            if pi < nodes.len() && pi < i {
                children_map[pi].push(i);
            }
        }
    }
    fn build(
        idx: usize,
        nodes: &[KnTreeFolderNode],
        children_map: &[Vec<usize>],
    ) -> KnowledgeTreeFolderWire {
        let node = &nodes[idx];
        let folders = children_map[idx]
            .iter()
            .map(|&child_idx| build(child_idx, nodes, children_map))
            .collect();
        KnowledgeTreeFolderWire {
            name: node.name.clone(),
            path: node.path.clone(),
            folders,
            pages: node.pages.iter().map(KnPageRow::to_dto).collect(),
            attachments: node.attachments.iter().map(attachment_to_wire).collect(),
            count: node.count,
            word_count: node.word_count,
        }
    }
    build(0, nodes, &children_map)
}

#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum KnExplorerRowKind {
    Folder {
        folder_nodes: Vec<KnTreeFolderNode>,
    },
    Page {
        page: KnPageRow,
    },
    Attachment {
        attachment: KnowledgeAttachment,
    },
    ShowMore {
        folder_path: String,
        hidden_count: i64,
    },
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct KnExplorerRow {
    pub id: String,
    pub depth: i64,
    pub kind: KnExplorerRowKind,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KnExplorerDecor {
    pub title_prefixes: HashMap<String, String>,
    pub shared_folders: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KnEmbed {
    pub ref_val: String,
    pub kind: String,
    pub title: Option<String>,
    pub markdown: Option<String>,
    pub url: Option<String>,
    pub content_type: Option<String>,
    pub available: bool,
    pub data_json: Option<String>,
}

impl KnEmbed {
    fn to_wire(&self) -> KnowledgeEmbedWire {
        KnowledgeEmbedWire {
            ref_val: self.ref_val.clone(),
            kind: self.kind.clone(),
            title: self.title.clone(),
            markdown: self.markdown.clone(),
            url: self.url.clone(),
            content_type: self.content_type.clone(),
            available: self.available,
            data: self
                .data_json
                .as_deref()
                .and_then(|s| serde_json::from_str(s).ok()),
        }
    }

    fn from_wire(w: KnowledgeEmbedWire) -> Self {
        Self {
            ref_val: w.ref_val,
            kind: w.kind,
            title: w.title,
            markdown: w.markdown,
            url: w.url,
            content_type: w.content_type,
            available: w.available,
            data_json: w.data.map(|d| encode_props_json(&d)),
        }
    }
}

/// The Knowledge search screen's filter bar, edited in place by the view.
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct KnSearchFilter {
    #[uniffi(default = "")]
    pub text: String,
    #[uniffi(default = "")]
    pub tag: String,
    #[uniffi(default = "")]
    pub folder: String,
    #[uniffi(default = "")]
    pub property_key: String,
    #[uniffi(default = "")]
    pub property_value: String,
    #[uniffi(default = None)]
    pub audience: Option<KnowledgeAudience>,
    #[uniffi(default = None)]
    pub kind: Option<KnowledgePageKind>,
    #[uniffi(default = false)]
    pub orphans_only: bool,
    #[uniffi(default = false)]
    pub unresolved_only: bool,
    #[uniffi(default = false)]
    pub include_agent: bool,
    #[uniffi(default = 100)]
    pub limit: DomainInt,
    #[uniffi(default = 0)]
    pub offset: DomainInt,
}

impl KnSearchFilter {
    fn to_wire(&self) -> KnowledgeSearchFilterWire {
        KnowledgeSearchFilterWire {
            text: self.text.clone(),
            tag: self.tag.clone(),
            folder: self.folder.clone(),
            property_key: self.property_key.clone(),
            property_value: self.property_value.clone(),
            audience: self.audience.as_ref().map(|a| audience_wire(a).to_string()),
            kind: self.kind.as_ref().map(|k| page_kind_wire(k).to_string()),
            orphans_only: self.orphans_only,
            unresolved_only: self.unresolved_only,
            include_agent: self.include_agent,
            limit: self.limit.0,
            offset: self.offset.0,
        }
    }
}

#[uniffi::export]
impl KnSearchFilter {
    pub fn has_active_filters(&self) -> bool {
        shell::search_has_active_filters(&self.to_wire())
    }

    /// The `POST /api/v1/knowledge/query` endpoint is required when filtering by `properties` key=value.
    pub fn requires_post_query(&self) -> bool {
        shell::search_requires_post_query(&self.to_wire())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KnPageQuery {
    pub text: Option<String>,
    pub folder: Option<String>,
    pub tag: Option<String>,
    pub audience: Option<String>,
    pub properties_json: Option<String>,
    pub orphans: Option<bool>,
    pub unresolved: Option<bool>,
    pub include_agent: Option<bool>,
    pub kind: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KnPageInput {
    pub title: Option<String>,
    pub path: Option<String>,
    pub body_md: Option<String>,
    pub properties_json: Option<String>,
    pub audience: Option<String>,
    pub base_version_id: Option<String>,
    pub note: Option<String>,
    pub template: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KnPageRenamePlan {
    pub title: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KnFolderRenamePlan {
    pub from: String,
    pub to: String,
    pub updated_expanded: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KnMinimalDeletePlan {
    pub folders: Vec<String>,
    pub page_ids: Vec<String>,
    pub affected_page_count: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KnFolderMove {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KnPageMove {
    pub id: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KnBulkMovePlan {
    pub folders: Vec<KnFolderMove>,
    pub pages: Vec<KnPageMove>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KnTagCount {
    pub tag: String,
    pub count: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KnPropertyEntry {
    pub key: String,
    pub value_json: String,
}

fn network_to_wire(n: &KnowledgeNetwork) -> KnowledgeNetworkWire {
    KnowledgeNetworkWire {
        nodes: n
            .nodes
            .iter()
            .map(|n| KnowledgeNetworkNodeWire {
                id: n.id.clone(),
                title: n.title.clone(),
                path: n.path.clone(),
                audience: audience_wire(&n.audience).to_string(),
            })
            .collect(),
        links: n
            .links
            .iter()
            .map(|l| KnowledgeNetworkLinkWire {
                source: l.source.clone(),
                target: l.target.clone(),
                unresolved: l.unresolved.clone(),
            })
            .collect(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KnHomeSummary {
    pub pages_to_review: Vec<KnPageRow>,
    pub inbox_captures: Vec<KnPageRow>,
    pub agent_proposals: Vec<KnPageRow>,
    pub latest_page: Option<KnPageRow>,
    pub other_recent_pages: Vec<KnPageRow>,
    pub kind_counts: HashMap<String, i64>,
    pub top_tags: Vec<KnTagCount>,
    pub unresolved_count: i64,
    pub orphan_count: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KnRecentGroup {
    pub day: String,
    pub rows: Vec<KnPageRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KnSplitOutline {
    pub title: String,
    pub slides: String,
}

fn vault_entry_to_wire(e: &KnowledgeVaultEntry) -> KnowledgeVaultEntryWire {
    KnowledgeVaultEntryWire {
        source: e.source.clone(),
        path: e.path.clone(),
        kind: e.kind.clone(),
        title: e.title.clone(),
        renamed: e.renamed,
        conflict: e.conflict,
        duplicate: e.duplicate,
        original_title: e.original_title.clone(),
        existing_id: e.existing_id.clone(),
        tags: e.tags.clone(),
        daily: e.daily,
        error: e.error.clone(),
        unsupported: e.unsupported,
    }
}

fn vault_entry_from_wire(w: KnowledgeVaultEntryWire) -> KnowledgeVaultEntry {
    KnowledgeVaultEntry {
        source: w.source,
        path: w.path,
        kind: w.kind,
        title: w.title,
        renamed: w.renamed,
        conflict: w.conflict,
        duplicate: w.duplicate,
        original_title: w.original_title,
        existing_id: w.existing_id,
        tags: w.tags,
        daily: w.daily,
        error: w.error,
        unsupported: w.unsupported,
    }
}

fn vault_plan_to_wire(p: &KnowledgeVaultPlan) -> KnowledgeVaultPlanWire {
    KnowledgeVaultPlanWire {
        entries: p.entries.iter().map(vault_entry_to_wire).collect(),
        notes: p.notes.0,
        attachments: p.attachments.0,
        resolved: p.resolved.0,
        unresolved: p.unresolved.clone(),
        folders: p.folders.clone(),
        tags: p.tags.clone(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KnImportEntryClassification {
    pub filter: KnImportFilter,
    pub note: String,
    pub symbol: String,
    pub tone: String,
}

// MARK: - UniFFI Exported Functions

#[uniffi::export]
pub fn kn_shell_drag_as_embed(item: KnDragItem) -> Option<KnEmbed> {
    shell::drag_as_embed(&item.to_wire()).map(KnEmbed::from_wire)
}

#[uniffi::export]
pub fn kn_shell_drag_encode(item: KnDragItem) -> String {
    shell::drag_encode(&item.to_wire())
}

#[uniffi::export]
pub fn kn_shell_drag_decode(raw: String) -> Option<KnDragItem> {
    shell::drag_decode(&raw).and_then(KnDragItem::from_wire)
}

#[uniffi::export]
pub fn kn_shell_selection_click(
    state: KnSelectionState,
    id: String,
    ids: Vec<String>,
    modifier: KnSelectionModifier,
) -> KnSelectionState {
    shell::selection_click(&state.into(), &id, &ids, modifier.as_str()).into()
}

#[uniffi::export]
pub fn kn_shell_selection_select_all(
    state: KnSelectionState,
    ids: Vec<String>,
) -> KnSelectionState {
    shell::selection_select_all(&state.into(), &ids).into()
}

#[uniffi::export]
pub fn kn_shell_selection_prune(state: KnSelectionState, ids: Vec<String>) -> KnSelectionState {
    shell::selection_prune(&state.into(), &ids).into()
}

#[uniffi::export]
pub fn kn_shell_selection_targets(
    state: KnSelectionState,
    id: String,
    ids: Vec<String>,
) -> Vec<String> {
    shell::selection_targets(&state.into(), &id, &ids)
}

#[uniffi::export]
pub fn kn_shell_search_build_query(filter: KnSearchFilter) -> KnPageQuery {
    let q = shell::search_build_query(&filter.to_wire());
    KnPageQuery {
        text: q.text,
        folder: q.folder,
        tag: q.tag,
        audience: q.audience,
        properties_json: q.properties.map(|p| encode_props_json(&p)),
        orphans: q.orphans,
        unresolved: q.unresolved,
        include_agent: q.include_agent,
        kind: q.kind,
        limit: q.limit,
        offset: q.offset,
    }
}

#[uniffi::export]
pub fn kn_shell_search_matches_client_side_property_key(
    filter: KnSearchFilter,
    row: KnPageRow,
) -> bool {
    shell::search_matches_client_side_property_key(&filter.to_wire(), &row.to_dto())
}

#[uniffi::export]
pub fn kn_shell_import_filter_label(filter: KnImportFilter) -> String {
    shell::import_filter_label(filter.as_str()).to_string()
}

#[uniffi::export]
pub fn kn_shell_destination(
    screen: String,
    path: String,
    params: HashMap<String, String>,
    query: HashMap<String, String>,
) -> KnDestination {
    shell::destination(&screen, &path, &params, &query).into()
}

#[uniffi::export]
pub fn kn_shell_attachment_route(id: String) -> String {
    shell::attachment_route(&id)
}

#[uniffi::export]
pub fn kn_shell_base_route(id: String) -> String {
    shell::base_route(&id)
}

#[uniffi::export]
pub fn kn_shell_folder_base_route(folder: String) -> String {
    shell::folder_base_route(&folder)
}

#[uniffi::export]
pub fn kn_shell_markdown_embed_block(refs: Vec<String>) -> String {
    shell::markdown_embed_block(&refs)
}

#[uniffi::export(default(option_held = false))]
pub fn kn_shell_dropped_markdown(item: KnDragItem, option_held: bool) -> Option<String> {
    shell::dropped_markdown(&item.to_wire(), option_held)
}

#[uniffi::export]
pub fn kn_shell_format_word_count(count: i64) -> String {
    shell::format_word_count(count)
}

#[uniffi::export]
pub fn kn_shell_format_word_count_tooltip(count: i64) -> String {
    shell::format_word_count_tooltip(count)
}

#[uniffi::export]
pub fn kn_shell_build_tree(
    rows: Vec<KnPageRow>,
    attachments: Vec<KnowledgeAttachment>,
    prioritize_inbox: bool,
    include_empty_attachments_folder: bool,
) -> Vec<KnTreeFolderNode> {
    let row_dtos: Vec<_> = rows.iter().map(KnPageRow::to_dto).collect();
    let att_wires: Vec<_> = attachments.iter().map(attachment_to_wire).collect();
    let tree = shell::build_tree(
        &row_dtos,
        &att_wires,
        prioritize_inbox,
        include_empty_attachments_folder,
    );
    flatten_folder_to_nodes(&tree)
}

#[uniffi::export]
pub fn kn_shell_flatten_tree(
    root_nodes: Vec<KnTreeFolderNode>,
    expanded: Vec<String>,
    show_all: Vec<String>,
    active_attachment_id: Option<String>,
    attachment_cap: i64,
) -> Vec<KnExplorerRow> {
    let root = unflatten_nodes_to_folder(&root_nodes);
    let expanded_set: HashSet<String> = expanded.into_iter().collect();
    let show_all_set: HashSet<String> = show_all.into_iter().collect();
    shell::flatten_tree(
        &root,
        &expanded_set,
        &show_all_set,
        active_attachment_id.as_deref(),
        attachment_cap,
    )
    .into_iter()
    .map(|r| KnExplorerRow {
        id: r.id,
        depth: r.depth,
        kind: match r.kind {
            KnowledgeExplorerRowKindWire::Folder { folder } => KnExplorerRowKind::Folder {
                folder_nodes: flatten_folder_to_nodes(&folder),
            },
            KnowledgeExplorerRowKindWire::Page { page } => KnExplorerRowKind::Page {
                page: KnPageRow::from_dto(page),
            },
            KnowledgeExplorerRowKindWire::Attachment { attachment } => {
                KnExplorerRowKind::Attachment {
                    attachment: attachment_from_wire(attachment),
                }
            }
            KnowledgeExplorerRowKindWire::ShowMore {
                folder_path,
                hidden_count,
            } => KnExplorerRowKind::ShowMore {
                folder_path,
                hidden_count,
            },
        },
    })
    .collect()
}

#[uniffi::export]
pub fn kn_shell_shared_title_prefix(titles: Vec<String>) -> Option<String> {
    shell::shared_title_prefix(&titles)
}

#[uniffi::export]
pub fn kn_shell_explorer_title(title: String, dropping_prefix: Option<String>) -> String {
    shell::explorer_title(&title, dropping_prefix.as_deref())
}

#[uniffi::export]
pub fn kn_shell_explorer_decor(root_nodes: Vec<KnTreeFolderNode>) -> KnExplorerDecor {
    let root = unflatten_nodes_to_folder(&root_nodes);
    let decor = shell::explorer_decor(&root);
    KnExplorerDecor {
        title_prefixes: decor.title_prefixes.into_iter().collect(),
        shared_folders: decor.shared_folders,
    }
}

#[uniffi::export]
pub fn kn_shell_filter_attachments(
    attachments: Vec<KnowledgeAttachment>,
    text: String,
) -> Vec<KnowledgeAttachment> {
    let wires: Vec<_> = attachments.iter().map(attachment_to_wire).collect();
    shell::filter_attachments(&wires, &text)
        .into_iter()
        .map(attachment_from_wire)
        .collect()
}

#[uniffi::export]
pub fn kn_shell_filter_rows(rows: Vec<KnPageRow>, text: String) -> Vec<KnPageRow> {
    let dtos: Vec<_> = rows.iter().map(KnPageRow::to_dto).collect();
    shell::filter_rows(&dtos, &text)
        .into_iter()
        .map(KnPageRow::from_dto)
        .collect()
}

#[uniffi::export]
pub fn kn_shell_find_folder(
    path: String,
    root_nodes: Vec<KnTreeFolderNode>,
) -> Option<Vec<KnTreeFolderNode>> {
    let root = unflatten_nodes_to_folder(&root_nodes);
    shell::find_folder(&path, &root).map(|f| flatten_folder_to_nodes(&f))
}

#[uniffi::export]
pub fn kn_shell_slug(title: String) -> String {
    shell::slug(&title)
}

#[uniffi::export(default(title = ""))]
pub fn kn_shell_page_href(id: String, title: String) -> String {
    shell::page_href(&id, &title)
}

#[uniffi::export]
pub fn kn_shell_page_href_for_row(row: KnPageRow) -> String {
    shell::page_href_for_row(&row.to_dto())
}

#[uniffi::export]
pub fn kn_shell_normalize_folder_path(path: String) -> String {
    normalize_folder_path(&path)
}

#[uniffi::export]
pub fn kn_shell_parent_of(path: String) -> String {
    shell::parent_of(&path)
}

#[uniffi::export]
pub fn kn_shell_name_of(path: String) -> String {
    shell::name_of(&path)
}

#[uniffi::export]
pub fn kn_shell_join_path(folder: String, name: String) -> String {
    shell::join_path(&folder, &name)
}

#[uniffi::export]
pub fn kn_shell_ancestors(path: Option<String>) -> Vec<String> {
    shell::ancestors(path.as_deref())
}

#[uniffi::export]
pub fn kn_shell_folder_paths(root_nodes: Vec<KnTreeFolderNode>) -> Vec<String> {
    let root = unflatten_nodes_to_folder(&root_nodes);
    shell::folder_paths(&root)
}

#[uniffi::export]
pub fn kn_shell_name_error(name: String) -> Option<String> {
    shell::name_error(&name)
}

#[uniffi::export]
pub fn kn_shell_moved_path(path: String, from: String, to: String) -> String {
    shell::moved_path(&path, &from, &to)
}

#[uniffi::export(default(filter = ""))]
pub fn kn_shell_move_targets(
    folders: Vec<String>,
    path: String,
    is_folder: bool,
    filter: String,
) -> Vec<String> {
    shell::move_targets(&folders, &path, is_folder, &filter)
}

#[uniffi::export]
pub fn kn_shell_plan_drop(
    item: KnDragItem,
    destination_folder: String,
    expanded: Vec<String>,
) -> Option<KnMovePlan> {
    shell::plan_drop(&item.to_wire(), &destination_folder, &expanded).map(KnMovePlan::from)
}

#[uniffi::export]
pub fn kn_shell_plan_page_rename(page: KnPageRow, new_name: String) -> Option<KnPageRenamePlan> {
    shell::plan_page_rename(&page.to_dto(), &new_name).map(|p| KnPageRenamePlan {
        title: p.title,
        path: p.path,
    })
}

#[uniffi::export]
pub fn kn_shell_plan_folder_rename(
    folder_path: String,
    new_name: String,
    expanded: Vec<String>,
) -> Option<KnFolderRenamePlan> {
    shell::plan_folder_rename(&folder_path, &new_name, &expanded).map(|p| KnFolderRenamePlan {
        from: p.from,
        to: p.to,
        updated_expanded: p.updated_expanded,
    })
}

#[uniffi::export]
pub fn kn_shell_duplicate_page_input(
    title: String,
    path: Option<String>,
    body_md: Option<String>,
    properties_json: String,
    audience: String,
    existing_paths: Vec<String>,
) -> KnPageInput {
    let w = shell::duplicate_page_input(&DuplicatePageInputArgs {
        title,
        path,
        body_md,
        properties: parse_props_json(&properties_json),
        audience,
        existing_paths,
    });
    KnPageInput {
        title: w.title,
        path: w.path,
        body_md: w.body_md,
        properties_json: w.properties.map(|p| encode_props_json(&p)),
        audience: w.audience,
        base_version_id: w.base_version_id,
        note: w.note,
        template: w.template,
    }
}

#[uniffi::export]
pub fn kn_shell_next_untitled_path(
    folder: String,
    existing_paths: Vec<String>,
    base_name: String,
) -> String {
    shell::next_untitled_path(&folder, &existing_paths, &base_name)
}

#[uniffi::export]
pub fn kn_shell_minimal_delete_plan(
    selected_row_ids: Vec<String>,
    all_pages: Vec<KnPageRow>,
) -> KnMinimalDeletePlan {
    let dtos: Vec<_> = all_pages.iter().map(KnPageRow::to_dto).collect();
    let p = shell::minimal_delete_plan(&selected_row_ids, &dtos);
    KnMinimalDeletePlan {
        folders: p.folders,
        page_ids: p.page_ids,
        affected_page_count: p.affected_page_count,
    }
}

#[uniffi::export]
pub fn kn_shell_bulk_move_plan(
    selected_row_ids: Vec<String>,
    destination_folder: String,
    all_pages: Vec<KnPageRow>,
) -> KnBulkMovePlan {
    let dtos: Vec<_> = all_pages.iter().map(KnPageRow::to_dto).collect();
    let p = shell::bulk_move_plan(&selected_row_ids, &destination_folder, &dtos);
    KnBulkMovePlan {
        folders: p
            .folders
            .into_iter()
            .map(|f| KnFolderMove {
                from: f.from,
                to: f.to,
            })
            .collect(),
        pages: p
            .pages
            .into_iter()
            .map(|pg| KnPageMove {
                id: pg.id,
                path: pg.path,
            })
            .collect(),
    }
}

#[uniffi::export]
pub fn kn_shell_bulk_audience_targets(
    selected_row_ids: Vec<String>,
    all_pages: Vec<KnPageRow>,
    audience: String,
) -> Vec<KnPageRow> {
    let dtos: Vec<_> = all_pages.iter().map(KnPageRow::to_dto).collect();
    shell::bulk_audience_targets(&selected_row_ids, &dtos, &audience)
        .into_iter()
        .map(KnPageRow::from_dto)
        .collect()
}

#[uniffi::export]
pub fn kn_shell_parse_property_filter_value(raw: String) -> String {
    let val = shell::parse_property_filter_value(&raw);
    serde_json::to_string(&val).unwrap_or_else(|_| "null".to_string())
}

#[uniffi::export]
pub fn kn_shell_tags_of(properties_json: String) -> Vec<String> {
    shell::tags_of(&parse_props_json(&properties_json))
}

#[uniffi::export]
pub fn kn_shell_extract_tags(rows: Vec<KnPageRow>) -> Vec<KnTagCount> {
    let dtos: Vec<_> = rows.iter().map(KnPageRow::to_dto).collect();
    shell::extract_tags(&dtos)
        .into_iter()
        .map(|t| KnTagCount {
            tag: t.tag,
            count: t.count,
        })
        .collect()
}

#[uniffi::export]
pub fn kn_shell_extract_property_keys(rows: Vec<KnPageRow>) -> Vec<String> {
    let dtos: Vec<_> = rows.iter().map(KnPageRow::to_dto).collect();
    shell::extract_property_keys(&dtos)
}

#[uniffi::export]
pub fn kn_shell_visible_properties(properties_json: String) -> Vec<KnPropertyEntry> {
    shell::visible_properties(&parse_props_json(&properties_json))
        .into_iter()
        .map(|e| KnPropertyEntry {
            key: e.key,
            value_json: serde_json::to_string(&e.value).unwrap_or_else(|_| "null".to_string()),
        })
        .collect()
}

#[uniffi::export]
pub fn kn_shell_format_property_value(value_json: String) -> String {
    let val: Value = serde_json::from_str(&value_json).unwrap_or(Value::Null);
    shell::format_property_value(&val)
}

#[uniffi::export]
pub fn kn_shell_greeting(hour: i32) -> String {
    shell::greeting(hour).to_string()
}

#[uniffi::export]
pub fn kn_shell_first_name(full_name: Option<String>) -> Option<String> {
    shell::first_name(full_name.as_deref())
}

#[uniffi::export]
pub fn kn_shell_iso_day(year: i32, month: i32, day: i32) -> String {
    shell::iso_day(year, month, day)
}

#[uniffi::export]
pub fn kn_shell_is_iso_date(value: String) -> bool {
    shell::is_iso_date(&value)
}

#[uniffi::export]
pub fn kn_shell_relative_ago(
    elapsed_seconds: f64,
    is_same_day: bool,
    is_yesterday: bool,
    fallback_formatted: String,
) -> String {
    shell::relative_ago(
        elapsed_seconds,
        is_same_day,
        is_yesterday,
        &fallback_formatted,
    )
}

#[uniffi::export]
pub fn kn_shell_is_untitled(title: String) -> bool {
    shell::is_untitled(&title)
}

#[uniffi::export]
pub fn kn_shell_display_title(row: KnPageRow) -> String {
    shell::display_title(&row.to_dto())
}

#[uniffi::export]
pub fn kn_shell_folder_display(path: String) -> String {
    shell::folder_display(&path)
}

#[uniffi::export]
pub fn kn_shell_page_symbol(kind: KnowledgePageKind, has_query: bool) -> String {
    shell::page_symbol(page_kind_wire(&kind), has_query).to_string()
}

#[uniffi::export]
pub fn kn_shell_home_summary(
    all_pages: Vec<KnPageRow>,
    recent_pages: Vec<KnPageRow>,
    inbox_pages: Vec<KnPageRow>,
    proposal_pages: Vec<KnPageRow>,
    network: Option<KnowledgeNetwork>,
) -> KnHomeSummary {
    let all_dtos: Vec<_> = all_pages.iter().map(KnPageRow::to_dto).collect();
    let recent_dtos: Vec<_> = recent_pages.iter().map(KnPageRow::to_dto).collect();
    let inbox_dtos: Vec<_> = inbox_pages.iter().map(KnPageRow::to_dto).collect();
    let prop_dtos: Vec<_> = proposal_pages.iter().map(KnPageRow::to_dto).collect();
    let net_wire = network.as_ref().map(network_to_wire);
    let s = shell::home_summary(
        &all_dtos,
        &recent_dtos,
        &inbox_dtos,
        &prop_dtos,
        net_wire.as_ref(),
    );
    KnHomeSummary {
        pages_to_review: s
            .pages_to_review
            .into_iter()
            .map(KnPageRow::from_dto)
            .collect(),
        inbox_captures: s
            .inbox_captures
            .into_iter()
            .map(KnPageRow::from_dto)
            .collect(),
        agent_proposals: s
            .agent_proposals
            .into_iter()
            .map(KnPageRow::from_dto)
            .collect(),
        latest_page: s.latest_page.map(KnPageRow::from_dto),
        other_recent_pages: s
            .other_recent_pages
            .into_iter()
            .map(KnPageRow::from_dto)
            .collect(),
        kind_counts: s.kind_counts.into_iter().collect(),
        top_tags: s
            .top_tags
            .into_iter()
            .map(|t| KnTagCount {
                tag: t.tag,
                count: t.count,
            })
            .collect(),
        unresolved_count: s.unresolved_count,
        orphan_count: s.orphan_count,
    }
}

#[uniffi::export]
pub fn kn_shell_is_default_kind_title(title: String) -> bool {
    shell::is_default_kind_title(&title)
}

#[uniffi::export]
pub fn kn_shell_is_resumable(row: KnPageRow) -> bool {
    shell::is_resumable(&row.to_dto())
}

#[uniffi::export]
pub fn kn_shell_recent_day_groups(
    rows: Vec<KnPageRow>,
    buckets: Vec<String>,
) -> Vec<KnRecentGroup> {
    let dtos: Vec<_> = rows.iter().map(KnPageRow::to_dto).collect();
    shell::recent_day_groups(&dtos, &buckets)
        .into_iter()
        .map(|g| KnRecentGroup {
            day: g.day,
            rows: g.rows.into_iter().map(KnPageRow::from_dto).collect(),
        })
        .collect()
}

#[uniffi::export]
pub fn kn_shell_unresolved_targets(network: KnowledgeNetwork) -> Vec<KnUnresolvedTarget> {
    shell::unresolved_targets(&network_to_wire(&network))
        .into_iter()
        .map(|t| KnUnresolvedTarget {
            name: t.name,
            sources: t
                .sources
                .into_iter()
                .map(|s| KnUnresolvedSource {
                    id: s.id,
                    title: s.title,
                })
                .collect(),
        })
        .collect()
}

#[uniffi::export]
pub fn kn_shell_is_deck_brief(s: String) -> bool {
    shell::is_deck_brief(&s)
}

#[uniffi::export]
pub fn kn_shell_is_design_brief(s: String) -> bool {
    shell::is_design_brief(&s)
}

#[uniffi::export]
pub fn kn_shell_design_brief_title(s: String) -> String {
    shell::design_brief_title(&s)
}

#[uniffi::export]
pub fn kn_shell_split_outline(outline: String, title: String) -> KnSplitOutline {
    let out = shell::split_outline(&outline, &title);
    KnSplitOutline {
        title: out.title,
        slides: out.slides,
    }
}

#[uniffi::export]
pub fn kn_shell_named_templates(templates: HashMap<String, String>) -> Vec<String> {
    shell::named_templates(&templates)
}

#[uniffi::export]
pub fn kn_shell_capture_input(raw_text: String) -> Option<KnPageInput> {
    shell::capture_input(&raw_text).map(|w| KnPageInput {
        title: w.title,
        path: w.path,
        body_md: w.body_md,
        properties_json: w.properties.map(|p| encode_props_json(&p)),
        audience: w.audience,
        base_version_id: w.base_version_id,
        note: w.note,
        template: w.template,
    })
}

#[allow(clippy::too_many_arguments)]
#[uniffi::export]
pub fn kn_shell_editor_target(
    id: String,
    title: String,
    kind: String,
    canvas_id: Option<String>,
    sheet_workbook_id: Option<String>,
    body_md: Option<String>,
    embeds: Vec<KnEmbed>,
    query: HashMap<String, String>,
) -> KnPageContentTarget {
    shell::editor_target(&EditorTargetInput {
        id,
        title,
        kind,
        canvas_id,
        sheet_workbook_id,
        body_md,
        embeds: embeds.iter().map(KnEmbed::to_wire).collect(),
        query,
    })
    .into()
}

#[uniffi::export]
pub fn kn_shell_normalize_import_folder(raw: String) -> String {
    normalize_folder_path(&raw)
}

#[uniffi::export]
pub fn kn_shell_import_step(state: Option<String>) -> KnImportStep {
    match shell::import_step(state.as_deref()) {
        1 => KnImportStep::Review,
        2 => KnImportStep::Importing,
        _ => KnImportStep::Upload,
    }
}

#[uniffi::export]
pub fn kn_shell_is_import_polling(state: Option<String>) -> bool {
    shell::is_import_polling(state.as_deref())
}

#[uniffi::export]
pub fn kn_shell_classify_import_entry(entry: KnowledgeVaultEntry) -> KnImportEntryClassification {
    let c = shell::classify_import_entry(&vault_entry_to_wire(&entry));
    KnImportEntryClassification {
        filter: KnImportFilter::parse(&c.filter),
        note: c.note,
        symbol: c.symbol,
        tone: c.tone,
    }
}

/// Entry counts per review filter; every filter is present (zero without a plan).
#[uniffi::export]
pub fn kn_shell_import_filter_counts(
    plan: Option<KnowledgeVaultPlan>,
) -> HashMap<KnImportFilter, i64> {
    let plan = plan.as_ref().map(vault_plan_to_wire);
    shell::import_filter_counts(plan.as_ref())
        .into_iter()
        .map(|(filter, count)| (KnImportFilter::parse(&filter), count))
        .collect()
}

#[uniffi::export]
pub fn kn_shell_filtered_import_entries(
    plan: Option<KnowledgeVaultPlan>,
    filter: KnImportFilter,
) -> Vec<KnowledgeVaultEntry> {
    let plan = plan.as_ref().map(vault_plan_to_wire);
    shell::filtered_import_entries(plan.as_ref(), filter.as_str())
        .into_iter()
        .map(vault_entry_from_wire)
        .collect()
}

#[uniffi::export]
pub fn kn_shell_import_report_summary(
    report: Option<Vec<KnowledgeImportResult>>,
) -> KnowledgeImportReportSummary {
    let job = KnowledgeImportJobWire {
        id: String::new(),
        state: String::new(),
        folder: String::new(),
        policy: None,
        plan: None,
        report: report.map(|items| {
            items
                .into_iter()
                .map(|r| KnowledgeImportResultWire {
                    source: r.source,
                    status: r.status,
                    reason: r.reason,
                })
                .collect()
        }),
        files_done: 0,
        error: None,
        created_at: String::new(),
        updated_at: String::new(),
    };
    let s = shell::import_report_summary(&job);
    KnowledgeImportReportSummary {
        created_or_updated: DomainInt(s.created_or_updated),
        unchanged: DomainInt(s.unchanged),
        conflicts: DomainInt(s.conflicts),
        skipped_or_failed: DomainInt(s.skipped_or_failed),
        failures: s
            .failures
            .into_iter()
            .map(|r| KnowledgeImportResult {
                source: r.source,
                status: r.status,
                reason: r.reason,
            })
            .collect(),
    }
}

#[uniffi::export]
pub fn kn_shell_format_byte_count(bytes: i64) -> String {
    shell::format_byte_count(bytes)
}

#[cfg(test)]
mod tests {
    use vesper_client_api::generated::domain_schemas::{
        KnowledgeNetworkLink, KnowledgeNetworkNode,
    };

    use super::*;

    #[test]
    fn destination_exposes_active_ids_and_screen_labels() {
        let page = KnDestination::Page { id: "p1".into() };
        assert_eq!(page.active_page_id().as_deref(), Some("p1"));
        assert_eq!(page.active_attachment_id(), None);
        let folder = KnDestination::FolderBase {
            folder: "Work".into(),
        };
        assert_eq!(folder.active_folder_base().as_deref(), Some("Work"));
        assert_eq!(folder.screen_label(), "Work Base");
        let start = KnDestination::Start {
            kind: KnowledgePageKind::Deck,
        };
        assert_eq!(start.screen_label(), "Decks");
        assert_eq!(
            KnDestination::from(KnowledgeDestinationWire::Start {
                kind: "unknown".into()
            }),
            KnDestination::Start {
                kind: KnowledgePageKind::Document
            }
        );
    }

    #[test]
    fn search_filter_sends_audience_and_kind_wire_names() {
        let filter = KnSearchFilter {
            text: String::new(),
            tag: String::new(),
            folder: String::new(),
            property_key: String::new(),
            property_value: String::new(),
            audience: Some(KnowledgeAudience::Shared),
            kind: Some(KnowledgePageKind::Sheet),
            orphans_only: false,
            unresolved_only: false,
            include_agent: false,
            limit: DomainInt(100),
            offset: DomainInt(0),
        };
        assert!(filter.has_active_filters());
        assert!(!filter.requires_post_query());
        let query = kn_shell_search_build_query(filter);
        assert_eq!(query.audience.as_deref(), Some("shared"));
        assert_eq!(query.kind.as_deref(), Some("sheet"));
    }

    #[test]
    fn attachments_survive_the_tree_round_trip() {
        let attachment = KnowledgeAttachment {
            id: "a1".into(),
            filename: "map.png".into(),
            title: "map.png".into(),
            path: "attachments/map.png".into(),
            r#ref: "asset:a1".into(),
            usage_count: DomainInt(2),
            used_in: vec![KnowledgeAttachmentUsage {
                id: "p1".into(),
                title: "Notes".into(),
                path: "Notes".into(),
            }],
            is_owner: true,
            ..Default::default()
        };
        let nodes = kn_shell_build_tree(Vec::new(), vec![attachment.clone()], true, false);
        let found = nodes
            .iter()
            .flat_map(|n| n.attachments.iter())
            .find(|a| a.id == "a1");
        assert_eq!(found, Some(&attachment));
    }

    #[test]
    fn import_counts_are_keyed_by_filter_and_report_summarizes() {
        let plan = KnowledgeVaultPlan {
            entries: vec![KnowledgeVaultEntry {
                source: "a.md".into(),
                path: "a".into(),
                kind: "note".into(),
                error: Some("bad".into()),
                ..Default::default()
            }],
            unresolved: vec!["x".into(), "y".into()],
            ..Default::default()
        };
        let counts = kn_shell_import_filter_counts(Some(plan.clone()));
        assert_eq!(counts.get(&KnImportFilter::All), Some(&1));
        assert_eq!(counts.get(&KnImportFilter::Unresolved), Some(&2));
        assert_eq!(counts.get(&KnImportFilter::Skipped), Some(&1));
        assert_eq!(
            kn_shell_import_filter_counts(None).get(&KnImportFilter::All),
            Some(&0)
        );
        let skipped = kn_shell_filtered_import_entries(Some(plan), KnImportFilter::Skipped);
        assert_eq!(skipped.len(), 1);

        let summary = kn_shell_import_report_summary(Some(vec![
            KnowledgeImportResult {
                source: "a.md".into(),
                status: "created".into(),
                reason: String::new(),
            },
            KnowledgeImportResult {
                source: "b.md".into(),
                status: "failed".into(),
                reason: "nope".into(),
            },
        ]));
        assert_eq!(summary.created_or_updated, DomainInt(1));
        assert_eq!(summary.skipped_or_failed, DomainInt(1));
        assert_eq!(summary.failures.len(), 1);
    }

    #[test]
    fn unresolved_targets_read_the_domain_network() {
        let network = KnowledgeNetwork {
            nodes: vec![KnowledgeNetworkNode {
                id: "p1".into(),
                title: "Notes".into(),
                path: "Notes".into(),
                audience: KnowledgeAudience::Private,
            }],
            links: vec![KnowledgeNetworkLink {
                source: "p1".into(),
                target: None,
                unresolved: Some("Missing".into()),
            }],
        };
        let targets = kn_shell_unresolved_targets(network);
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].name, "Missing");
        assert_eq!(targets[0].sources[0].id, "p1");
    }
}
