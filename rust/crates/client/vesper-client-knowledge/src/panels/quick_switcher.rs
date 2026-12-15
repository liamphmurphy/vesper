//! Fuzzy search & ranking engine for Knowledge Quick Switcher (⌘O)
//! across docs, live current-doc headings, cross-doc headings, and attachments.

use vesper_client_api::generated::domain_schemas::{
    KnowledgeAttachment, KnowledgeHeadingRow, KnowledgeOutlineHeading, KnowledgePageKind,
};

use crate::core::api_helpers::attachment_usage_summary;
use crate::core::shell::name_of;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum KlQuickSwitcherScope {
    All,
    Pages,
    Headings,
    Attachments,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KlQsParsedQuery {
    pub scope: KlQuickSwitcherScope,
    pub text: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct KlQsPageInput {
    pub id: String,
    pub display_title: String,
    pub path: String,
    pub folder_display: String,
    pub tags: Vec<String>,
    pub summary: String,
    pub kind: KnowledgePageKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum KlQsTargetKind {
    Page,
    CurrentHeading,
    VaultHeading,
    Attachment,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KlQsResultItem {
    pub id: String,
    pub scope: KlQuickSwitcherScope,
    pub title: String,
    pub subtitle: String,
    pub badge: Option<String>,
    pub target_kind: KlQsTargetKind,
    pub target_index: u32,
    pub page_label: Option<String>,
}

pub fn parse_query(raw: &str, selected_scope: KlQuickSwitcherScope) -> KlQsParsedQuery {
    let trimmed = raw.trim();
    if selected_scope == KlQuickSwitcherScope::All {
        if let Some(rest) = trimmed.strip_prefix('#') {
            return KlQsParsedQuery {
                scope: KlQuickSwitcherScope::Headings,
                text: rest.trim().to_string(),
            };
        }
        if let Some(rest) = trimmed.strip_prefix('!') {
            return KlQsParsedQuery {
                scope: KlQuickSwitcherScope::Attachments,
                text: rest.trim().to_string(),
            };
        }
    }
    KlQsParsedQuery {
        scope: selected_scope,
        text: trimmed.to_string(),
    }
}

fn has_word_prefix(haystack: &str, query: &str) -> bool {
    haystack
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| !w.is_empty() && w.starts_with(query))
}

fn subsequence_score(needle: &str, haystack: &str) -> Option<i64> {
    if needle.is_empty() {
        return None;
    }
    let needle_chars: Vec<char> = needle.chars().collect();
    let mut n_idx = 0usize;
    let mut consecutive = 0i64;
    let mut max_consecutive = 0i64;
    let mut prev_matched = false;
    for ch in haystack.chars() {
        if n_idx >= needle_chars.len() {
            break;
        }
        if ch == needle_chars[n_idx] {
            n_idx += 1;
            consecutive = if prev_matched { consecutive + 1 } else { 1 };
            max_consecutive = max_consecutive.max(consecutive);
            prev_matched = true;
        } else {
            prev_matched = false;
        }
    }
    if n_idx != needle_chars.len() {
        return None;
    }
    Some((max_consecutive * 10).min(80))
}

fn best_score(query: &str, primary: &str, secondary: &str, extra: &str) -> Option<i64> {
    let p = primary.to_lowercase();
    let s = secondary.to_lowercase();
    let e = extra.to_lowercase();

    if p == query {
        return Some(1000);
    }
    if p.starts_with(query) {
        return Some(880);
    }
    if has_word_prefix(&p, query) {
        return Some(760);
    }
    if p.contains(query) {
        return Some(660);
    }
    if s.starts_with(query) || has_word_prefix(&s, query) {
        return Some(560);
    }
    if s.contains(query) {
        return Some(480);
    }
    if let Some(sub) = subsequence_score(query, &p) {
        return Some(340 + sub);
    }
    if let Some(sub) = subsequence_score(query, &s) {
        return Some(240 + sub);
    }
    if !e.is_empty() && e.contains(query) {
        return Some(180);
    }

    let words: Vec<&str> = query.split_whitespace().collect();
    if words.len() > 1 {
        let combined = format!("{p} {s} {e}");
        if words.iter().all(|w| combined.contains(w)) {
            return Some(520);
        }
    }
    None
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct KlQsSearchInput {
    pub query: String,
    pub scope: KlQuickSwitcherScope,
    pub pages: Vec<KlQsPageInput>,
    pub attachments: Vec<KnowledgeAttachment>,
    pub vault_headings: Vec<KnowledgeHeadingRow>,
    pub current_page_id: Option<String>,
    pub current_page_title: Option<String>,
    pub current_headings: Vec<KnowledgeOutlineHeading>,
    pub limit: u32,
}

pub fn search(input: &KlQsSearchInput) -> Vec<KlQsResultItem> {
    let parsed = parse_query(&input.query, input.scope);
    let effective_scope = parsed.scope;
    let q = parsed.text.to_lowercase();

    let mut scored: Vec<(KlQsResultItem, i64, usize)> = Vec::new();
    let mut order = 0usize;

    // 1. Docs / Pages
    if effective_scope == KlQuickSwitcherScope::All
        || effective_scope == KlQuickSwitcherScope::Pages
    {
        for (idx, page) in input.pages.iter().enumerate() {
            let hash_tags: Vec<String> = page.tags.iter().map(|t| format!("#{t}")).collect();
            let mut subtitle_parts = vec![page.folder_display.clone()];
            subtitle_parts.extend(hash_tags.iter().take(3).cloned());
            let subtitle = subtitle_parts.join(" \u{00B7} ");
            let badge = match page.kind {
                KnowledgePageKind::Sheet => Some("Sheet".to_string()),
                KnowledgePageKind::Deck => Some("Deck".to_string()),
                KnowledgePageKind::Design => Some("Design".to_string()),
                KnowledgePageKind::Document => {
                    if input.current_page_id.as_deref() == Some(page.id.as_str()) {
                        Some("Open".to_string())
                    } else {
                        None
                    }
                }
            };
            let score = if q.is_empty() {
                Some(
                    if input.current_page_id.as_deref() == Some(page.id.as_str()) {
                        450
                    } else {
                        500
                    },
                )
            } else {
                let extra = format!("{} {}", hash_tags.join(" "), page.summary);
                best_score(&q, &page.display_title, &page.path, &extra)
            };
            if let Some(s) = score {
                scored.push((
                    KlQsResultItem {
                        id: format!("page:{}", page.id),
                        scope: KlQuickSwitcherScope::Pages,
                        title: page.display_title.clone(),
                        subtitle,
                        badge,
                        target_kind: KlQsTargetKind::Page,
                        target_index: idx as u32,
                        page_label: None,
                    },
                    s,
                    order,
                ));
                order += 1;
            }
        }
    }

    // 2. Headings
    if effective_scope == KlQuickSwitcherScope::All
        || effective_scope == KlQuickSwitcherScope::Headings
    {
        if let Some(cur_page_id) = input.current_page_id.as_deref() {
            let page_label = input
                .current_page_title
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or("Current doc");
            for (idx, heading) in input.current_headings.iter().enumerate() {
                let score = if q.is_empty() {
                    Some(if effective_scope == KlQuickSwitcherScope::Headings {
                        700
                    } else {
                        320
                    })
                } else {
                    let extra = format!("h{}", heading.level.0);
                    best_score(&q, &heading.text, page_label, &extra).map(|s| s + 60)
                };
                if let Some(s) = score {
                    scored.push((
                        KlQsResultItem {
                            id: format!(
                                "cur-heading:{cur_page_id}:{}:{}",
                                heading.index.0, heading.text
                            ),
                            scope: KlQuickSwitcherScope::Headings,
                            title: heading.text.clone(),
                            subtitle: format!("{page_label} \u{00B7} Current doc"),
                            badge: Some(format!("H{}", heading.level.0)),
                            target_kind: KlQsTargetKind::CurrentHeading,
                            target_index: idx as u32,
                            page_label: Some(page_label.to_string()),
                        },
                        s,
                        order,
                    ));
                    order += 1;
                }
            }
        }

        for (idx, h) in input.vault_headings.iter().enumerate() {
            if input.current_page_id.as_deref() == Some(h.page_id.as_str()) {
                continue;
            }
            let page_name_fallback = name_of(&h.page_path);
            let page_name = if h.page_title.is_empty() {
                page_name_fallback.as_str()
            } else {
                h.page_title.as_str()
            };
            let subtitle = if h.page_path.is_empty() {
                page_name.to_string()
            } else {
                h.page_path.clone()
            };
            let score = if q.is_empty() {
                if effective_scope == KlQuickSwitcherScope::Headings {
                    Some(450)
                } else {
                    None
                }
            } else {
                best_score(&q, &h.heading, page_name, &h.page_path)
            };
            if let Some(s) = score {
                scored.push((
                    KlQsResultItem {
                        id: format!("heading:{}:{}:{}", h.page_id, h.position.0, h.anchor),
                        scope: KlQuickSwitcherScope::Headings,
                        title: h.heading.clone(),
                        subtitle,
                        badge: Some(format!("H{}", h.level.0)),
                        target_kind: KlQsTargetKind::VaultHeading,
                        target_index: idx as u32,
                        page_label: None,
                    },
                    s,
                    order,
                ));
                order += 1;
            }
        }
    }

    // 3. Attachments
    if effective_scope == KlQuickSwitcherScope::All
        || effective_scope == KlQuickSwitcherScope::Attachments
    {
        for (idx, att) in input.attachments.iter().enumerate() {
            let usage_summary = attachment_usage_summary(att.usage_count.0);
            let subtitle = format!("{} \u{00B7} {}", att.path, usage_summary);
            let score = if q.is_empty() {
                Some(if effective_scope == KlQuickSwitcherScope::Attachments {
                    600
                } else {
                    360
                })
            } else {
                let extra = format!("{} {}", att.content_type, usage_summary);
                best_score(&q, &att.filename, &att.path, &extra)
            };
            if let Some(s) = score {
                scored.push((
                    KlQsResultItem {
                        id: format!("att:{}", att.id),
                        scope: KlQuickSwitcherScope::Attachments,
                        title: att.filename.clone(),
                        subtitle,
                        badge: if att.usage_count.0 == 0 {
                            Some("Unused".to_string())
                        } else {
                            None
                        },
                        target_kind: KlQsTargetKind::Attachment,
                        target_index: idx as u32,
                        page_label: None,
                    },
                    s,
                    order,
                ));
                order += 1;
            }
        }
    }

    scored.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| a.0.title.chars().count().cmp(&b.0.title.chars().count()))
            .then_with(|| a.2.cmp(&b.2))
    });

    scored
        .into_iter()
        .take(input.limit as usize)
        .map(|(item, _, _)| item)
        .collect()
}

#[uniffi::export]
pub fn kl_quick_switcher_parse_query(
    raw: String,
    selected_scope: KlQuickSwitcherScope,
) -> KlQsParsedQuery {
    parse_query(&raw, selected_scope)
}

#[uniffi::export]
pub fn kl_quick_switcher_search(input: KlQsSearchInput) -> Vec<KlQsResultItem> {
    search(&input)
}

#[cfg(test)]
mod tests {
    use vesper_client_api::generated::domain_schemas::DomainInt;

    use super::*;

    #[test]
    fn vault_headings_and_attachments_derive_ids_names_and_badges() {
        let mut input = KlQsSearchInput {
            query: String::new(),
            scope: KlQuickSwitcherScope::Headings,
            pages: Vec::new(),
            attachments: vec![KnowledgeAttachment {
                id: "a1".into(),
                filename: "unused.png".into(),
                path: "attachments/unused.png".into(),
                ..Default::default()
            }],
            vault_headings: vec![KnowledgeHeadingRow {
                page_id: "p2".into(),
                page_path: "Work/Release Checklist".into(),
                level: DomainInt(3),
                anchor: "rollback".into(),
                heading: "Rollback".into(),
                position: DomainInt(4),
                ..Default::default()
            }],
            current_page_id: None,
            current_page_title: None,
            current_headings: Vec::new(),
            limit: 40,
        };

        let hits = search(&input);
        let heading = hits
            .iter()
            .find(|h| h.target_kind == KlQsTargetKind::VaultHeading)
            .expect("vault heading hit");
        assert_eq!(heading.id, "heading:p2:4:rollback");
        assert_eq!(heading.badge.as_deref(), Some("H3"));
        assert!(heading.subtitle.contains("Release Checklist"));

        input.scope = KlQuickSwitcherScope::Attachments;
        let hits = search(&input);
        let attachment = hits
            .iter()
            .find(|h| h.target_kind == KlQsTargetKind::Attachment)
            .expect("attachment hit");
        assert_eq!(attachment.badge.as_deref(), Some("Unused"));
        assert!(attachment.subtitle.ends_with("Orphaned"));
    }

    #[test]
    fn quick_switcher_prefix_shortcuts_and_fuzzy_ranking() {
        assert_eq!(
            parse_query("#roll", KlQuickSwitcherScope::All),
            KlQsParsedQuery {
                scope: KlQuickSwitcherScope::Headings,
                text: "roll".into(),
            }
        );
        assert_eq!(
            parse_query("!audio", KlQuickSwitcherScope::All),
            KlQsParsedQuery {
                scope: KlQuickSwitcherScope::Attachments,
                text: "audio".into(),
            }
        );

        let input = KlQsSearchInput {
            query: "tavern".into(),
            scope: KlQuickSwitcherScope::All,
            pages: vec![KlQsPageInput {
                id: "p1".into(),
                display_title: "Campaign Notes".into(),
                path: "DnD/Campaign Notes".into(),
                folder_display: "DnD".into(),
                tags: vec!["dnd".into()],
                summary: "".into(),
                kind: KnowledgePageKind::Document,
            }],
            attachments: vec![KnowledgeAttachment {
                id: "a1".into(),
                filename: "tavern-map.png".into(),
                path: "attachments/tavern-map.png".into(),
                content_type: "image/png".into(),
                usage_count: DomainInt(1),
                ..Default::default()
            }],
            vault_headings: vec![
                KnowledgeHeadingRow {
                    page_id: "p1".into(),
                    page_title: "Campaign Notes".into(),
                    page_path: "DnD/Campaign Notes".into(),
                    level: DomainInt(2),
                    heading: "Tavern Ambush".into(),
                    ..Default::default()
                },
                KnowledgeHeadingRow {
                    page_id: "p2".into(),
                    page_title: "Release Checklist".into(),
                    page_path: "Work/Release Checklist".into(),
                    level: DomainInt(2),
                    heading: "Rollback Plan".into(),
                    ..Default::default()
                },
            ],
            current_page_id: Some("p1".into()),
            current_page_title: Some("Campaign Notes".into()),
            current_headings: vec![KnowledgeOutlineHeading {
                index: DomainInt(0),
                level: DomainInt(2),
                text: "Tavern Ambush".into(),
                ..Default::default()
            }],
            limit: 40,
        };

        let hits = search(&input);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].target_kind, KlQsTargetKind::CurrentHeading);
        assert_eq!(hits[1].target_kind, KlQsTargetKind::Attachment);
    }
}
