//! Pure helpers for native Spaces: formatting, sorting, branch status, nav commands,
//! knowledge link autocomplete, and connector/memory helpers (`SpacesLogic.swift`).

use crate::nav::api_date::sh_nav_parse_rfc3339;
use crate::nav::nav_node::{ShNavNode, ShNavNodeAvatar};
use std::collections::{BTreeMap, HashSet};

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsSpaceChatSortInput {
    pub id: String,
    pub last_message_at: Option<String>,
    pub created_at: String,
    pub state: String,
    pub unread: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsSpaceActivityInput {
    pub id: String,
    pub name: String,
    pub last_activity_at: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsSpaceSubtitleInput {
    pub description: String,
    pub repo_count: Option<i64>,
    pub knowledge_count: Option<i64>,
    pub open_task_count: Option<i64>,
    pub chat_count: i64,
    pub source_count: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsSpaceBranchStatusInput {
    pub active: bool,
    pub pr_state: Option<String>,
    pub push_state: Option<String>,
    pub has_pr_url: bool,
    pub live: bool,
    pub dirty: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsKnowledgePageInput {
    pub path: String,
    pub title: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsKnowledgeExistingLinkInput {
    pub kind: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsKnowledgeLinkSuggestion {
    pub kind: String,
    pub path: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub page_count: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShWsSpacesNavAction {
    NewSpace,
    OpenSpace { space_id: String, new_tab: bool },
    OpenChat { chat_id: String, new_tab: bool },
}

#[uniffi::export]
pub fn sh_ws_spaces_color_hex(color: String) -> String {
    match color.as_str() {
        "green" => "#34D399",
        "amber" => "#FBBF24",
        "red" => "#F87171",
        "blue" => "#60A5FA",
        "violet" => "#A78BFA",
        "pink" => "#F472B6",
        "teal" => "#2DD4BF",
        "orange" => "#FB923C",
        _ => "#34D399",
    }
    .to_string()
}

#[uniffi::export]
pub fn sh_ws_spaces_color_label(color: String) -> String {
    let mut chars = color.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

#[uniffi::export]
pub fn sh_ws_spaces_initial(name: String) -> String {
    for ch in name.chars() {
        if ch.is_alphanumeric() {
            return ch.to_uppercase().to_string();
        }
    }
    "#".to_string()
}

#[uniffi::export]
pub fn sh_ws_spaces_format_tokens(n: i64, precise: bool) -> String {
    if n < 1000 {
        return n.to_string();
    }
    let k = (n as f64) / 1000.0;
    if precise || k < 10.0 {
        let rounded = (k * 10.0).round() / 10.0;
        if (rounded - rounded.round()).abs() < 1e-9 {
            format!("{}k", rounded.round() as i64)
        } else {
            format!("{rounded:.1}k")
        }
    } else {
        format!("{}k", k.round() as i64)
    }
}

#[uniffi::export]
pub fn sh_ws_spaces_bare_url(raw: String) -> String {
    let Some(scheme_pos) = raw.find("://") else {
        return raw;
    };
    let rest = &raw[scheme_pos + 3..];
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let (host_port, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    if host_port.is_empty() {
        return raw;
    }
    let host = host_port.split(':').next().unwrap_or(host_port);
    let clean_host = host.strip_prefix("www.").unwrap_or(host);
    let combined = format!("{clean_host}{path}");
    combined.strip_suffix('/').unwrap_or(&combined).to_string()
}

#[uniffi::export]
pub fn sh_ws_spaces_source_kind_label(kind: String) -> String {
    match kind.as_str() {
        "file" => "File",
        "text" => "Text",
        "website" => "Website",
        "library" => "Library",
        "link" => "Saved link",
        "canvas" => "Canvas",
        "research" => "Research",
        _ => "Source",
    }
    .to_string()
}

#[uniffi::export]
pub fn sh_ws_spaces_source_name(kind: String, url: Option<String>, title: String) -> String {
    if kind == "website"
        && let Some(u) = url
        && !u.is_empty()
    {
        return sh_ws_spaces_bare_url(u);
    }
    title
}

fn format_bytes(bytes: i64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let kb = (bytes as f64) / 1024.0;
    if kb < 1024.0 {
        return format!("{kb:.1} KB");
    }
    let mb = kb / 1024.0;
    if mb < 1024.0 {
        return format!("{mb:.1} MB");
    }
    let gb = mb / 1024.0;
    format!("{gb:.1} GB")
}

#[uniffi::export]
pub fn sh_ws_spaces_source_detail(kind: String, tokens: i64, size_bytes: i64) -> String {
    let label = sh_ws_spaces_source_kind_label(kind);
    if tokens > 0 {
        format!(
            "{label} \u{00B7} {} tokens",
            sh_ws_spaces_format_tokens(tokens, true)
        )
    } else {
        format!("{label} \u{00B7} {}", format_bytes(size_bytes))
    }
}

#[uniffi::export]
pub fn sh_ws_spaces_sort_chat_ids(chats: Vec<ShWsSpaceChatSortInput>, sort: String) -> Vec<String> {
    let mut keyed: Vec<(String, f64)> = chats
        .into_iter()
        .map(|c| {
            let ts = c.last_message_at.unwrap_or(c.created_at);
            let epoch = sh_nav_parse_rfc3339(ts).unwrap_or(f64::NEG_INFINITY);
            (c.id, epoch)
        })
        .collect();
    let newest = sort == "newest";
    keyed.sort_by(|(_, ta), (_, tb)| {
        if newest {
            tb.total_cmp(ta)
        } else {
            ta.total_cmp(tb)
        }
    });
    keyed.into_iter().map(|(id, _)| id).collect()
}

#[uniffi::export]
pub fn sh_ws_spaces_in_flight_chat_ids(chats: Vec<ShWsSpaceChatSortInput>) -> Vec<String> {
    let filtered: Vec<ShWsSpaceChatSortInput> = chats
        .into_iter()
        .filter(|c| c.state == "running" || c.unread > 0)
        .collect();
    sh_ws_spaces_sort_chat_ids(filtered, "newest".to_string())
}

#[uniffi::export]
pub fn sh_ws_spaces_branch_status_label(branch: ShWsSpaceBranchStatusInput) -> String {
    if let Some(ref pr_state) = branch.pr_state {
        match pr_state.as_str() {
            "merged" => {
                return if branch.active {
                    "New commits"
                } else {
                    "Merged"
                }
                .to_string();
            }
            "closed" => {
                return if branch.active {
                    "New commits"
                } else {
                    "Closed"
                }
                .to_string();
            }
            "draft" => return "Draft PR".to_string(),
            "open" => return "Open PR".to_string(),
            _ => {}
        }
    }
    if let Some(ref push_state) = branch.push_state {
        match push_state.as_str() {
            "staging" | "pending" => return "Pending push".to_string(),
            "pushing" => return "Pushing".to_string(),
            "pushed" => {
                return if branch.has_pr_url {
                    "Open PR"
                } else {
                    "Pushed"
                }
                .to_string();
            }
            "declined" => {
                return if branch.active {
                    "Local edits"
                } else {
                    "Declined"
                }
                .to_string();
            }
            "failed" => return "Push failed".to_string(),
            _ => {}
        }
    }
    if branch.live {
        return "Editing".to_string();
    }
    if branch.dirty {
        return "Uncommitted".to_string();
    }
    "Local branch".to_string()
}

#[uniffi::export]
pub fn sh_ws_spaces_sort_by_activity(spaces: Vec<ShWsSpaceActivityInput>) -> Vec<String> {
    let mut keyed: Vec<(String, String, f64)> = spaces
        .into_iter()
        .map(|sp| {
            let ts = sp.last_activity_at.unwrap_or(sp.updated_at);
            let epoch = sh_nav_parse_rfc3339(ts).unwrap_or(f64::NEG_INFINITY);
            (sp.id, sp.name, epoch)
        })
        .collect();
    keyed.sort_by(|a, b| {
        if a.2 != b.2 {
            return b.2.total_cmp(&a.2);
        }
        let cmp = a.1.to_lowercase().cmp(&b.1.to_lowercase());
        if cmp != std::cmp::Ordering::Equal {
            cmp
        } else {
            a.0.cmp(&b.0)
        }
    });
    keyed.into_iter().map(|(id, _, _)| id).collect()
}

#[uniffi::export]
pub fn sh_ws_spaces_subtitle(input: ShWsSpaceSubtitleInput) -> String {
    let plural = |count: i64, noun: &str| -> String {
        if count == 1 {
            format!("{count} {noun}")
        } else {
            format!("{count} {noun}s")
        }
    };
    let mut parts: Vec<String> = Vec::new();
    let desc = input.description.trim();
    if !desc.is_empty() {
        parts.push(desc.to_string());
    }
    if let Some(rc) = input.repo_count
        && rc > 0
    {
        parts.push(plural(rc, "repo"));
    }
    if let Some(kc) = input.knowledge_count
        && kc > 0
    {
        parts.push(plural(kc, "Knowledge link"));
    }
    if let Some(tc) = input.open_task_count
        && tc > 0
    {
        parts.push(plural(tc, "open task"));
    }
    parts.push(plural(input.chat_count, "chat"));
    if input.source_count > 0 {
        parts.push(plural(input.source_count, "source"));
    }
    parts.join(" \u{00B7} ")
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsSpacesNavSpace {
    pub id: String,
    pub name: String,
    pub color: String,
    pub chat_count: i64,
    /// The assigned non-default persona's avatar; `None` falls back to the space initial.
    pub persona_avatar: Option<ShNavNodeAvatar>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsSpacesNavChat {
    pub sort: ShWsSpaceChatSortInput,
    pub title: String,
    /// The space this chat belongs to; `None` for chats outside any space.
    pub space_id: Option<String>,
    /// Compact cadence of a persistent scheduled thread; `None` for ordinary chats.
    pub persistent_cadence: Option<String>,
    /// Whether the chat is pursuing an active goal: the row gets a target icon and, when it has
    /// nothing unread, a "Goal" badge.
    #[uniffi(default = false)]
    pub has_active_goal: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsSpacesNav {
    pub items: Vec<ShNavNode>,
    pub selected_id: Option<String>,
}

const NAV_CHAT_PREFIX: &str = "chat:";
const NAV_SPACE_PREFIX: &str = "space:";
const NAV_NEW_CHAT_PREFIX: &str = "new-chat:";
const NAV_ACTIVE_CHAT_ROWS: usize = 5;

/// Space rows for the Spaces navigator: the active space expands into its newest chats plus
/// a "New chat" row, and running/unread state rolls up from every space's chats.
#[uniffi::export]
pub fn sh_ws_spaces_nav(
    spaces: Vec<ShWsSpacesNavSpace>,
    active_space_id: Option<String>,
    chats: Vec<ShWsSpacesNavChat>,
    all_space_chats: Vec<ShWsSpacesNavChat>,
    viewed_chat_id: Option<String>,
) -> ShWsSpacesNav {
    let viewed = viewed_chat_id.as_deref();
    let sort_inputs: Vec<ShWsSpaceChatSortInput> = chats.iter().map(|c| c.sort.clone()).collect();
    let by_id: BTreeMap<&str, &ShWsSpacesNavChat> = chats
        .iter()
        .rev()
        .map(|c| (c.sort.id.as_str(), c))
        .collect();
    let sorted: Vec<&ShWsSpacesNavChat> = sh_ws_spaces_sort_chat_ids(sort_inputs, "newest".into())
        .iter()
        .filter_map(|id| by_id.get(id.as_str()).copied())
        .collect();

    let mut running: HashSet<String> = HashSet::new();
    let mut unread: BTreeMap<String, i64> = BTreeMap::new();
    for chat in &all_space_chats {
        let Some(space_id) = &chat.space_id else {
            continue;
        };
        if chat.sort.state == "running" {
            running.insert(space_id.clone());
        }
        if chat.sort.unread > 0 && Some(chat.sort.id.as_str()) != viewed {
            *unread.entry(space_id.clone()).or_insert(0) += chat.sort.unread;
        }
    }
    if let Some(active) = &active_space_id {
        if sorted.iter().any(|c| c.sort.state == "running") {
            running.insert(active.clone());
        }
        if !unread.contains_key(active) {
            let active_unread: i64 = sorted
                .iter()
                .filter(|c| c.sort.unread > 0 && Some(c.sort.id.as_str()) != viewed)
                .map(|c| c.sort.unread)
                .sum();
            if active_unread > 0 {
                unread.insert(active.clone(), active_unread);
            }
        }
    }

    let items = spaces
        .into_iter()
        .map(|sp| {
            let is_active = active_space_id.as_deref() == Some(sp.id.as_str());
            let avatar = sp
                .persona_avatar
                .clone()
                .unwrap_or_else(|| ShNavNodeAvatar {
                    initials: sh_ws_spaces_initial(sp.name.clone()),
                    color: Some(sh_ws_spaces_color_hex(sp.color.clone())),
                    image_url: None,
                });
            let children = is_active.then(|| {
                let mut rows: Vec<ShNavNode> = sorted
                    .iter()
                    .take(NAV_ACTIVE_CHAT_ROWS)
                    .map(|chat| {
                        let is_running = chat.sort.state == "running";
                        let unseen = chat.sort.unread > 0 && Some(chat.sort.id.as_str()) != viewed;
                        ShNavNode {
                            id: format!("{NAV_CHAT_PREFIX}{}", chat.sort.id),
                            title: if chat.title.is_empty() {
                                "New chat".to_string()
                            } else {
                                chat.title.clone()
                            },
                            subtitle: chat.persistent_cadence.clone(),
                            icon: if chat.has_active_goal {
                                Some("target".to_string())
                            } else {
                                (!is_running && chat.persistent_cadence.is_some())
                                    .then(|| "clock".to_string())
                            },
                            badge_text: if unseen {
                                Some(chat.sort.unread.to_string())
                            } else {
                                chat.has_active_goal.then(|| "Goal".to_string())
                            },
                            badge_tone: (unseen || chat.has_active_goal)
                                .then(|| "human".to_string()),
                            status_tone: is_running.then(|| "done".to_string()),
                            href: Some(format!("/chat/{}", chat.sort.id)),
                            open_in_new_tab: true,
                            ..Default::default()
                        }
                    })
                    .collect();
                rows.push(ShNavNode {
                    id: format!("{NAV_NEW_CHAT_PREFIX}{}", sp.id),
                    title: "New chat".to_string(),
                    icon: Some("plus".to_string()),
                    href: Some(format!("/spaces/{}", sp.id)),
                    ..Default::default()
                });
                rows
            });
            let unread_total = unread.get(&sp.id).copied().unwrap_or(0);
            ShNavNode {
                id: format!("{NAV_SPACE_PREFIX}{}", sp.id),
                title: sp.name,
                avatar: Some(avatar),
                badge_text: (unread_total > 0).then(|| unread_total.to_string()),
                badge_tone: (unread_total > 0).then(|| "human".to_string()),
                status_tone: running.contains(&sp.id).then(|| "done".to_string()),
                trailing: (unread_total == 0 && sp.chat_count > 0)
                    .then(|| sp.chat_count.to_string()),
                href: Some(format!("/spaces/{}", sp.id)),
                children,
                expanded: is_active.then_some(true),
                open_in_new_tab: true,
                ..Default::default()
            }
        })
        .collect();

    let selected_id = match (viewed, &active_space_id) {
        (Some(chat), _) => Some(format!("{NAV_CHAT_PREFIX}{chat}")),
        (None, Some(space)) => Some(format!("{NAV_SPACE_PREFIX}{space}")),
        (None, None) => None,
    };
    ShWsSpacesNav { items, selected_id }
}

#[uniffi::export]
pub fn sh_ws_spaces_nav_action(
    command_kind: String,
    navigator_id: String,
    action_or_item_id: String,
    item_id: Option<String>,
    new_tab: bool,
) -> Option<ShWsSpacesNavAction> {
    if navigator_id != "spaces" {
        return None;
    }
    match command_kind.as_str() {
        "navAction" => {
            if action_or_item_id == "new-space" {
                return Some(ShWsSpacesNavAction::NewSpace);
            }
            if action_or_item_id == "open-new-tab" {
                let target = item_id?;
                if let Some(sid) = target.strip_prefix("space:") {
                    return Some(ShWsSpacesNavAction::OpenSpace {
                        space_id: sid.to_string(),
                        new_tab: true,
                    });
                }
                if let Some(cid) = target.strip_prefix("chat:") {
                    return Some(ShWsSpacesNavAction::OpenChat {
                        chat_id: cid.to_string(),
                        new_tab: true,
                    });
                }
            }
            None
        }
        "navActivate" => {
            if let Some(sid) = action_or_item_id.strip_prefix("space:") {
                return Some(ShWsSpacesNavAction::OpenSpace {
                    space_id: sid.to_string(),
                    new_tab,
                });
            }
            if let Some(sid) = action_or_item_id.strip_prefix("new-chat:") {
                return Some(ShWsSpacesNavAction::OpenSpace {
                    space_id: sid.to_string(),
                    new_tab,
                });
            }
            if let Some(cid) = action_or_item_id.strip_prefix("chat:") {
                return Some(ShWsSpacesNavAction::OpenChat {
                    chat_id: cid.to_string(),
                    new_tab,
                });
            }
            None
        }
        _ => None,
    }
}

fn normalize_folder_path(raw: &str) -> String {
    raw.split('/')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("/")
}

fn path_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn path_parent(path: &str) -> &str {
    match path.rfind('/') {
        Some(idx) => &path[..idx],
        None => "",
    }
}

#[uniffi::export]
pub fn sh_ws_spaces_knowledge_link_suggestions(
    query: String,
    kind: String,
    pages: Vec<ShWsKnowledgePageInput>,
    existing_links: Vec<ShWsKnowledgeExistingLinkInput>,
    limit: i64,
) -> Vec<ShWsKnowledgeLinkSuggestion> {
    if limit <= 0 {
        return vec![];
    }
    let lim = limit as usize;
    let trimmed = query.trim();
    let norm_query = normalize_folder_path(trimmed);
    let q_lower = if norm_query.is_empty() {
        trimmed.to_lowercase()
    } else {
        norm_query.to_lowercase()
    };
    let existing_paths: HashSet<String> = existing_links
        .into_iter()
        .filter(|l| l.kind == kind)
        .map(|l| normalize_folder_path(&l.path).to_lowercase())
        .collect();

    if kind == "folder" {
        // Count recursive pages per folder path.
        let mut folder_counts: BTreeMap<String, i64> = BTreeMap::new();
        for p in &pages {
            let norm = normalize_folder_path(&p.path);
            let segs: Vec<&str> = norm.split('/').filter(|s| !s.is_empty()).collect();
            if segs.len() < 2 {
                continue;
            }
            for depth in 1..segs.len() {
                let folder_path = segs[..depth].join("/");
                *folder_counts.entry(folder_path).or_insert(0) += 1;
            }
        }

        let mut scored: Vec<(i32, String, i64)> = Vec::new();
        for (folder_path, count) in folder_counts {
            let path_lower = folder_path.to_lowercase();
            if existing_paths.contains(&path_lower) {
                continue;
            }
            if q_lower.is_empty() {
                scored.push((0, folder_path, count));
                continue;
            }
            let name_lower = path_name(&folder_path).to_lowercase();
            let rank = if path_lower == q_lower || name_lower == q_lower {
                0
            } else if name_lower.starts_with(&q_lower) {
                1
            } else if path_lower.starts_with(&q_lower) {
                2
            } else if name_lower.contains(&q_lower) {
                3
            } else if path_lower.contains(&q_lower) {
                4
            } else {
                continue;
            };
            scored.push((rank, folder_path, count));
        }

        scored.sort_by(|a, b| {
            if a.0 != b.0 {
                return a.0.cmp(&b.0);
            }
            let cmp = a.1.to_lowercase().cmp(&b.1.to_lowercase());
            if cmp != std::cmp::Ordering::Equal {
                cmp
            } else {
                a.1.cmp(&b.1)
            }
        });

        return scored
            .into_iter()
            .take(lim)
            .map(|(_, path, count)| ShWsKnowledgeLinkSuggestion {
                kind: "folder".to_string(),
                title: format!("{path}/"),
                subtitle: Some(if count == 1 {
                    "1 page".to_string()
                } else {
                    format!("{count} pages")
                }),
                page_count: Some(count),
                path,
            })
            .collect();
    }

    // Page suggestions
    let mut seen_paths: HashSet<String> = HashSet::new();
    let mut scored: Vec<(i32, String, String, String, String)> = Vec::new();
    for page in pages {
        let norm_path = normalize_folder_path(&page.path);
        if norm_path.is_empty() {
            continue;
        }
        let path_lower = norm_path.to_lowercase();
        if existing_paths.contains(&path_lower) || !seen_paths.insert(path_lower.clone()) {
            continue;
        }
        let trimmed_title = page.title.trim();
        let display_title = if trimmed_title.is_empty() {
            path_name(&norm_path).to_string()
        } else {
            trimmed_title.to_string()
        };
        let title_lower = display_title.to_lowercase();
        let parent = path_parent(&norm_path).to_string();

        let rank = if q_lower.is_empty() || title_lower == q_lower || path_lower == q_lower {
            0
        } else if title_lower.starts_with(&q_lower) {
            1
        } else if path_lower.starts_with(&q_lower) {
            2
        } else if title_lower.contains(&q_lower) {
            3
        } else if path_lower.contains(&q_lower) {
            4
        } else {
            continue;
        };
        scored.push((rank, page.updated_at, norm_path, display_title, parent));
    }

    scored.sort_by(|a, b| {
        if a.0 != b.0 {
            return a.0.cmp(&b.0);
        }
        if a.1 != b.1 {
            return b.1.cmp(&a.1);
        }
        let cmp = a.2.to_lowercase().cmp(&b.2.to_lowercase());
        if cmp != std::cmp::Ordering::Equal {
            cmp
        } else {
            a.2.cmp(&b.2)
        }
    });

    scored
        .into_iter()
        .take(lim)
        .map(|(_, _, path, title, parent)| ShWsKnowledgeLinkSuggestion {
            kind: "page".to_string(),
            path,
            title,
            subtitle: if parent.is_empty() {
                None
            } else {
                Some(parent)
            },
            page_count: None,
        })
        .collect()
}

#[uniffi::export]
pub fn sh_ws_spaces_toggled_connector_ids(
    current: Vec<String>,
    connector_id: String,
) -> Vec<String> {
    if current.contains(&connector_id) {
        return current
            .into_iter()
            .filter(|id| id != &connector_id)
            .collect();
    }
    let mut next = Vec::new();
    let mut seen = HashSet::new();
    for id in current {
        if seen.insert(id.clone()) {
            next.push(id);
        }
    }
    if seen.insert(connector_id.clone()) {
        next.push(connector_id);
    }
    next
}

#[uniffi::export]
pub fn sh_ws_spaces_memory_count_label(count: i64) -> Option<String> {
    if count <= 0 {
        None
    } else if count == 1 {
        Some("1 saved memory".to_string())
    } else {
        Some(format!("{count} saved memories"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nav_chat(id: &str, space: &str, state: &str, unread: i64, at: &str) -> ShWsSpacesNavChat {
        ShWsSpacesNavChat {
            sort: ShWsSpaceChatSortInput {
                id: id.into(),
                last_message_at: Some(at.into()),
                created_at: at.into(),
                state: state.into(),
                unread,
            },
            title: format!("Chat {id}"),
            space_id: Some(space.into()),
            persistent_cadence: None,
            has_active_goal: false,
        }
    }

    fn nav_space(id: &str, count: i64) -> ShWsSpacesNavSpace {
        ShWsSpacesNavSpace {
            id: id.into(),
            name: format!("space {id}"),
            color: "blue".into(),
            chat_count: count,
            persona_avatar: None,
        }
    }

    #[test]
    fn nav_expands_active_space_and_rolls_up_unread() {
        let active = vec![
            nav_chat("a", "s1", "idle", 2, "2026-11-01T10:00:00Z"),
            nav_chat("b", "s1", "running", 0, "2026-11-02T10:00:00Z"),
        ];
        let all = vec![
            active[0].clone(),
            nav_chat("c", "s2", "running", 3, "2026-11-03T10:00:00Z"),
        ];
        let nav = sh_ws_spaces_nav(
            vec![nav_space("s1", 2), nav_space("s2", 4)],
            Some("s1".into()),
            active,
            all,
            Some("a".into()),
        );
        assert_eq!(nav.selected_id.as_deref(), Some("chat:a"));
        let s1 = &nav.items[0];
        assert_eq!(s1.expanded, Some(true));
        assert_eq!(s1.status_tone.as_deref(), Some("done"));
        assert_eq!(s1.trailing.as_deref(), Some("2"));
        let kids = s1.children.as_ref().unwrap();
        assert_eq!(kids[0].id, "chat:b");
        assert_eq!(kids[0].status_tone.as_deref(), Some("done"));
        assert_eq!(kids[1].badge_text, None);
        assert_eq!(kids.last().unwrap().id, "new-chat:s1");
        let s2 = &nav.items[1];
        assert_eq!(s2.badge_text.as_deref(), Some("3"));
        assert_eq!(s2.trailing, None);
        assert!(s2.children.is_none());
        assert_eq!(s2.avatar.as_ref().unwrap().initials, "S");
    }

    #[test]
    fn nav_marks_active_goal_chats() {
        let mut goal = nav_chat("g", "s1", "running", 0, "2026-11-02T10:00:00Z");
        goal.has_active_goal = true;
        let mut unread_goal = nav_chat("u", "s1", "idle", 4, "2026-11-01T10:00:00Z");
        unread_goal.has_active_goal = true;
        let chats = vec![goal, unread_goal];
        let nav = sh_ws_spaces_nav(
            vec![nav_space("s1", 2)],
            Some("s1".into()),
            chats.clone(),
            chats,
            None,
        );
        let kids = nav.items[0].children.as_ref().unwrap();
        assert_eq!(kids[0].icon.as_deref(), Some("target"));
        assert_eq!(kids[0].badge_text.as_deref(), Some("Goal"));
        assert_eq!(kids[0].badge_tone.as_deref(), Some("human"));
        // Unread wins the badge; the target icon still marks the goal.
        assert_eq!(kids[1].icon.as_deref(), Some("target"));
        assert_eq!(kids[1].badge_text.as_deref(), Some("4"));
    }

    #[test]
    fn nav_selects_space_without_viewed_chat() {
        let nav = sh_ws_spaces_nav(
            vec![nav_space("s1", 0)],
            Some("s1".into()),
            vec![],
            vec![],
            None,
        );
        assert_eq!(nav.selected_id.as_deref(), Some("space:s1"));
        assert_eq!(nav.items[0].trailing, None);
    }

    #[test]
    fn tokens_bare_url_and_initial() {
        assert_eq!(sh_ws_spaces_initial("  health".into()), "H");
        assert_eq!(sh_ws_spaces_initial("!!!".into()), "#");
        assert_eq!(sh_ws_spaces_format_tokens(950, false), "950");
        assert_eq!(sh_ws_spaces_format_tokens(1240, false), "1.2k");
        assert_eq!(sh_ws_spaces_format_tokens(13100, false), "13k");
        assert_eq!(sh_ws_spaces_format_tokens(13100, true), "13.1k");
        assert_eq!(
            sh_ws_spaces_bare_url("https://www.examine.com/creatine/".into()),
            "examine.com/creatine"
        );
    }

    #[test]
    fn knowledge_link_suggestions_folders_and_pages() {
        let pages = vec![
            ShWsKnowledgePageInput {
                path: "Umbra/Campaign Bible".into(),
                title: "Campaign Bible".into(),
                updated_at: "2026-11-20T10:00:00Z".into(),
            },
            ShWsKnowledgePageInput {
                path: "Umbra/NPCs/Kael".into(),
                title: "Kael".into(),
                updated_at: "2026-11-21T10:00:00Z".into(),
            },
            ShWsKnowledgePageInput {
                path: "Engineering/Vesper/Architecture".into(),
                title: "Vesper Architecture".into(),
                updated_at: "2026-11-22T10:00:00Z".into(),
            },
            ShWsKnowledgePageInput {
                path: "Root Note".into(),
                title: "Root Note".into(),
                updated_at: "2026-11-23T10:00:00Z".into(),
            },
        ];
        let existing = vec![ShWsKnowledgeExistingLinkInput {
            kind: "folder".into(),
            path: "Engineering".into(),
        }];
        let all = sh_ws_spaces_knowledge_link_suggestions(
            "".into(),
            "folder".into(),
            pages.clone(),
            existing.clone(),
            8,
        );
        let paths: Vec<&str> = all.iter().map(|s| s.path.as_str()).collect();
        assert_eq!(paths, vec!["Engineering/Vesper", "Umbra", "Umbra/NPCs"]);
        assert_eq!(all[1].page_count, Some(2));
        assert_eq!(all[1].subtitle.as_deref(), Some("2 pages"));

        let umb = sh_ws_spaces_knowledge_link_suggestions(
            "/umb/".into(),
            "folder".into(),
            pages,
            existing,
            8,
        );
        let umb_paths: Vec<&str> = umb.iter().map(|s| s.path.as_str()).collect();
        assert_eq!(umb_paths, vec!["Umbra", "Umbra/NPCs"]);
    }

    #[test]
    fn connectors_and_memory_label() {
        assert_eq!(
            sh_ws_spaces_toggled_connector_ids(vec!["c1".into(), "c1".into()], "c2".into()),
            vec!["c1", "c2"]
        );
        assert_eq!(
            sh_ws_spaces_toggled_connector_ids(vec!["c1".into(), "c2".into()], "c2".into()),
            vec!["c1"]
        );
        assert_eq!(sh_ws_spaces_memory_count_label(0), None);
        assert_eq!(
            sh_ws_spaces_memory_count_label(1).as_deref(),
            Some("1 saved memory")
        );
        assert_eq!(
            sh_ws_spaces_memory_count_label(4).as_deref(),
            Some("4 saved memories")
        );
    }
}
