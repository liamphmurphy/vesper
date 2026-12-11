//! Chat outline category metadata, markdown code-fence/link extraction, filtering, and counting
//! (`ChatOutlineLogic.swift`).

use std::collections::HashSet;
use std::sync::OnceLock;

use regex::Regex;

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

const BASE_RICH_NON_CODE_FENCES: &[&str] = &[
    "recommend",
    "gallery",
    "product",
    "choices",
    "dispatch",
    "workflow-run",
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
}
