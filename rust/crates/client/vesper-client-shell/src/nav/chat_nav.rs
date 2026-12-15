//! Chat sidebar navigator filtering, day-bucket grouping, and command routing (`ChatNav.swift`).

use super::api_date::sh_nav_parse_rfc3339;
use super::command_input::ShNavCommandInput;

const NAV_ID: &str = "chats";
const NEW_CHAT_ACTION: &str = "new-chat";
const NEW_SPACE_ACTION: &str = "new-space";
const NEW_SCHEDULED_ACTION: &str = "new-scheduled";
const ALL_SCHEDULES_ITEM_ID: &str = "all-schedules";
const PERSONA_PICKER: &str = "persona";
const VIEW_ACTION: &str = "chats-view";
const VIEW_ACTIVE: &str = "view-active";
const VIEW_ARCHIVED: &str = "view-archived";
const VIEW_ALL_SCHEDULES: &str = "view-all-schedules";
const SEARCH_ID: &str = "chat-search";
const SPACE_FILTER: &str = "chat-space";
const PERSONA_FILTER: &str = "chat-persona";
const START_WITH_PREFIX: &str = "start-with:";
const HIT_PREFIX: &str = "hit:";
const SPACE_PREFIX: &str = "space:";

/// Chat list view: recent conversations or the archive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum ShNavChatViewMode {
    Active,
    Archived,
}

/// The recurring schedule behind a chat row, with its locale-formatted labels precomputed.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavChatSchedule {
    pub enabled: bool,
    pub is_persistent_thread: bool,
    /// `"running"`, `"failed"`, `"waiting"`, … of the latest run.
    pub last_run_state: Option<String>,
    pub last_run_error: Option<String>,
    /// `APIDate.shortAgo(lastRunAt)`, which needs the person's calendar and locale.
    pub last_run_ago: Option<String>,
    /// `ScheduledLogic.runDurationLabel` of the run in flight, if it has a start time.
    pub last_run_duration: Option<String>,
    /// `ScheduledLogic.compactCadence`, e.g. `"Daily 8:00 AM"`.
    pub cadence: String,
}

/// One chat in the sidebar list.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavChatRow {
    pub id: String,
    pub title: String,
    pub state: String,
    pub unread: i64,
    pub pinned: bool,
    pub temporary: bool,
    pub last_message_at: Option<String>,
    pub created_at: String,
    /// `APIDate.shortAgo(lastMessageAt ?? createdAt)`, which needs the calendar and locale.
    pub ago: String,
    pub space_id: Option<String>,
    pub space_name: Option<String>,
    pub persona_id: Option<String>,
    pub persona_name: Option<String>,
    pub participant_names: Vec<String>,
    pub schedule: Option<ShNavChatSchedule>,
    pub runs_on_host: bool,
    /// The chat is pursuing an active goal: its day-grouped row gets a target icon and, when
    /// nothing is unread, a "Goal" badge.
    #[uniffi(default = false)]
    pub has_active_goal: bool,
}

/// A message hit from `GET /chats/search`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavChatSearchHit {
    pub message_id: String,
    pub chat_id: String,
    pub chat_title: String,
    pub role: String,
    pub archived: bool,
    pub persona_name: Option<String>,
    pub snippet: String,
}

/// Message search progress for the current query.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShNavChatSearchState {
    Short,
    Pending,
    Error { message: String },
    Ready { hits: Vec<ShNavChatSearchHit> },
}

/// Everything `sh_nav_chat_model` needs. Day boundaries come from the person's calendar so a
/// daylight-saving change inside the last week doesn't shift a bucket.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ShNavChatInput {
    pub chats: Vec<ShNavChatRow>,
    /// Persistent recurring scheduled chats (all spaces/personas), merged and deduped into `Scheduled`.
    pub scheduled_chats: Vec<ShNavChatRow>,
    /// Enabled scheduled tasks (including workflows/apps), shown on the `All Schedules` item.
    pub active_scheduled_task_count: i64,
    pub viewed_chat_id: Option<String>,
    pub selected_space_id: String,
    pub selected_persona_id: String,
    pub view: ShNavChatViewMode,
    pub query: String,
    pub search_state: Option<ShNavChatSearchState>,
    /// The persona the list is filtered to, for the "New chat with …" row.
    pub filtered_to_persona_id: Option<String>,
    pub filtered_to_persona_name: Option<String>,
    pub error: Option<String>,
    pub new_chat_disabled: bool,
    pub start_today_epoch: f64,
    pub start_yesterday_epoch: f64,
    pub start_7_days_epoch: f64,
}

/// A context-menu or view-menu entry.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavChatMenuItem {
    pub id: String,
    pub label: Option<String>,
    pub icon: Option<String>,
    pub separator: bool,
    pub destructive: bool,
    pub checked: Option<bool>,
}

/// A row badge; `tone` is a `Tone` raw value (`"done"`, `"human"`, `"danger"`, `"accent"`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavChatBadge {
    pub text: String,
    pub tone: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavChatItem {
    pub id: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub icon: Option<String>,
    pub badge: Option<ShNavChatBadge>,
    /// A `Tone` raw value.
    pub status: Option<String>,
    pub trailing: Option<String>,
    pub href: Option<String>,
    pub context_menu: Vec<ShNavChatMenuItem>,
    pub host_execution: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavChatSectionAction {
    pub id: String,
    pub label: String,
    pub icon: String,
    pub shows_label: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavChatSection {
    pub id: String,
    pub title: String,
    pub items: Vec<ShNavChatItem>,
    pub actions: Vec<ShNavChatSectionAction>,
    pub collapsible: bool,
    pub badge: Option<ShNavChatBadge>,
    pub empty_text: Option<String>,
}

/// The chat sidebar `NavModel`, minus the Swift-only wrapper types.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavChatModel {
    pub id: String,
    pub title: String,
    pub view_action_id: String,
    pub view_menu: Vec<ShNavChatMenuItem>,
    pub search_id: String,
    pub search_placeholder: String,
    pub search_value: String,
    pub sections: Vec<ShNavChatSection>,
    pub selected_id: Option<String>,
}

/// Routed action for `ChatNav.action(for:)`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShNavChatAction {
    NewChat { persona_id: Option<String> },
    NewSpace,
    NewScheduledChat,
    OpenAllSchedules { new_tab: bool },
    SelectChat { id: String, new_tab: bool },
    SelectSearchHit { message_id: String, new_tab: bool },
    SelectSpace { id: String, new_tab: bool },
    SelectView { view: ShNavChatViewMode },
    FilterSpace { value: String },
    FilterPersona { value: String },
    PickPersona { value: String },
    Search { value: String },
    RenameChat { id: String },
    PinChat { id: String, pinned: bool },
    ArchiveChat { id: String },
    RestoreChat { id: String },
    DeleteChat { id: String },
    RunScheduledNow { chat_id: String },
    ToggleScheduledEnabled { chat_id: String },
    EditSchedule { chat_id: String },
}

/// Maps `selected_persona_id` (`""` -> `"all"`).
#[uniffi::export]
pub fn sh_nav_chat_list_persona_query(selected_persona_id: String) -> String {
    if selected_persona_id.is_empty() {
        "all".to_string()
    } else {
        selected_persona_id
    }
}

/// Trims a chat title, falling back to `"New conversation"`.
#[uniffi::export]
pub fn sh_nav_chat_title(raw: String) -> String {
    let t = raw.trim();
    if t.is_empty() {
        "New conversation".to_string()
    } else {
        t.to_string()
    }
}

/// Running wins over unread; the currently open chat never shows an unread dot.
#[uniffi::export]
pub fn sh_nav_chat_row_mark(state: String, unread: i64, is_open: bool) -> Option<String> {
    if state == "running" {
        return Some("running".to_string());
    }
    if !is_open && unread > 0 {
        Some("unread".to_string())
    } else {
        None
    }
}

/// Computes 1–2 uppercase initials from a display name, or `"?"` if empty.
#[uniffi::export]
pub fn sh_nav_chat_initials(name: String) -> String {
    let words: Vec<&str> = name.split_whitespace().collect();
    if words.is_empty() {
        return "?".to_string();
    }
    let picked: Vec<&str> = if words.len() > 1 {
        vec![words[0], words[words.len() - 1]]
    } else {
        words
    };
    let out: String = picked
        .into_iter()
        .filter_map(|w| w.chars().next())
        .flat_map(|c| c.to_uppercase())
        .collect();
    if out.is_empty() { "?".to_string() } else { out }
}

/// Accepts CSS literal color strings (`#...`, `rgb...`, `hsl...`).
#[uniffi::export]
pub fn sh_nav_chat_avatar_color(color: Option<String>) -> Option<String> {
    let c = color?;
    let low = c.to_ascii_lowercase();
    if low.starts_with('#') || low.starts_with("rgb") || low.starts_with("hsl") {
        Some(c)
    } else {
        None
    }
}

/// Strips private-use search highlight markers (`\u{E000}`, `\u{E001}`).
#[uniffi::export]
pub fn sh_nav_chat_clean_snippet(snippet: String) -> String {
    snippet.replace(['\u{E000}', '\u{E001}'], "")
}

const SCHEDULED_SECTION_ID: &str = "chats-scheduled";

fn menu(id: &str, label: &str, icon: &str) -> ShNavChatMenuItem {
    ShNavChatMenuItem {
        id: id.to_string(),
        label: Some(label.to_string()),
        icon: Some(icon.to_string()),
        separator: false,
        destructive: false,
        checked: None,
    }
}

fn menu_sep(id: &str) -> ShNavChatMenuItem {
    ShNavChatMenuItem {
        id: id.to_string(),
        label: None,
        icon: None,
        separator: true,
        destructive: false,
        checked: None,
    }
}

fn menu_delete() -> ShNavChatMenuItem {
    ShNavChatMenuItem {
        destructive: true,
        ..menu("delete", "Delete…", "trash")
    }
}

fn badge(text: String, tone: Option<&str>) -> ShNavChatBadge {
    ShNavChatBadge {
        text,
        tone: tone.map(str::to_string),
    }
}

fn chat_menu(archived: bool, pinned: bool) -> Vec<ShNavChatMenuItem> {
    let mut items = vec![
        menu("open-new-tab", "Open in New Tab", "external"),
        menu_sep("sep-open"),
    ];
    if archived {
        items.push(menu("restore", "Restore", "refresh"));
    } else {
        items.push(if pinned {
            menu("unpin", "Unpin", "pin")
        } else {
            menu("pin", "Pin", "pin")
        });
        items.push(menu("rename", "Rename…", "edit"));
        items.push(menu("archive", "Archive", "folder"));
    }
    items.push(menu_sep("sep"));
    items.push(menu_delete());
    items
}

fn scheduled_chat_menu(enabled: bool) -> Vec<ShNavChatMenuItem> {
    vec![
        menu("open-new-tab", "Open in New Tab", "external"),
        menu_sep("sep-open"),
        menu("run-scheduled-now", "Run now", "play"),
        menu(
            "toggle-scheduled-enabled",
            if enabled {
                "Pause schedule"
            } else {
                "Resume schedule"
            },
            "clock",
        ),
        menu("edit-schedule", "Edit schedule…", "edit"),
        menu_sep("sep-manage"),
        menu("rename", "Rename…", "edit"),
        menu("archive", "Archive", "folder"),
        menu_delete(),
    ]
}

fn row_epoch(row: &ShNavChatRow) -> Option<f64> {
    sh_nav_parse_rfc3339(
        row.last_message_at
            .clone()
            .unwrap_or_else(|| row.created_at.clone()),
    )
}

fn matches_filters(row: &ShNavChatRow, q: &str, space_id: &str, persona_id: &str) -> bool {
    if !space_id.is_empty() && row.space_id.as_deref() != Some(space_id) {
        return false;
    }
    if !persona_id.is_empty() && row.persona_id.as_deref() != Some(persona_id) {
        return false;
    }
    if q.is_empty() {
        return true;
    }
    row.title.to_lowercase().contains(q)
        || row
            .persona_name
            .as_ref()
            .is_some_and(|p| p.to_lowercase().contains(q))
        || row
            .participant_names
            .iter()
            .any(|p| p.to_lowercase().contains(q))
}

fn filter_rows<'a>(
    rows: &'a [ShNavChatRow],
    query: &str,
    space_id: &str,
    persona_id: &str,
) -> Vec<&'a ShNavChatRow> {
    let q = query.trim().to_lowercase();
    rows.iter()
        .filter(|r| matches_filters(r, &q, space_id, persona_id))
        .collect()
}

fn is_persistent(row: &ShNavChatRow) -> bool {
    row.schedule
        .as_ref()
        .is_some_and(|s| s.is_persistent_thread)
}

fn chat_item(row: &ShNavChatRow, viewed: Option<&str>, archived: bool) -> ShNavChatItem {
    let is_open = viewed == Some(row.id.as_str());
    let mark = sh_nav_chat_row_mark(row.state.clone(), row.unread, is_open);
    let unread = mark.as_deref() == Some("unread");
    let goal = row.has_active_goal && !archived;
    let mut sub: Vec<String> = Vec::new();
    if row.pinned {
        sub.push("Pinned".into());
    }
    if row.state == "failed" {
        sub.push("Failed".into());
    }
    if row.temporary {
        sub.push("Temporary".into());
    }
    if row.participant_names.len() > 1 {
        sub.push(row.participant_names.join(", "));
    }
    ShNavChatItem {
        id: row.id.clone(),
        title: sh_nav_chat_title(row.title.clone()),
        subtitle: (!sub.is_empty()).then(|| sub.join(" · ")),
        icon: goal.then(|| "target".to_string()),
        badge: if unread {
            Some(badge(row.unread.to_string(), Some("human")))
        } else {
            goal.then(|| badge("Goal".into(), Some("human")))
        },
        status: (mark.as_deref() == Some("running")).then(|| "done".to_string()),
        trailing: (!unread).then(|| row.ago.clone()),
        href: Some(if archived {
            format!("/chat/{}?view=archived", row.id)
        } else {
            format!("/chat/{}", row.id)
        }),
        context_menu: chat_menu(archived, row.pinned),
        host_execution: row.runs_on_host,
    }
}

fn scheduled_chat_item(row: &ShNavChatRow, viewed: Option<&str>) -> ShNavChatItem {
    let is_open = viewed == Some(row.id.as_str());
    let task = row.schedule.as_ref();
    let run_state = task.and_then(|t| t.last_run_state.as_deref());
    let running = row.state == "running" || run_state == Some("running");
    let failed = !running && (row.state == "failed" || run_state == Some("failed"));
    let waiting = !running && !failed && run_state == Some("waiting");

    let mut item = ShNavChatItem {
        id: row.id.clone(),
        title: sh_nav_chat_title(row.title.clone()),
        subtitle: None,
        icon: None,
        badge: None,
        status: None,
        trailing: None,
        href: Some(format!("/chat/{}", row.id)),
        context_menu: scheduled_chat_menu(task.map(|t| t.enabled).unwrap_or(true)),
        host_execution: false,
    };
    let subtitle = if running {
        item.status = Some("done".into());
        item.badge = Some(badge("Live".into(), Some("done")));
        match task.and_then(|t| t.last_run_duration.as_ref()) {
            Some(elapsed) => format!("Running now · {elapsed}"),
            None => "Running now".to_string(),
        }
    } else if failed {
        item.status = Some("danger".into());
        item.badge = Some(badge("!".into(), Some("danger")));
        let mut parts = vec![match task.and_then(|t| t.last_run_ago.as_ref()) {
            Some(ago) => format!("Failed {ago}"),
            None => "Failed".to_string(),
        }];
        let err = task
            .and_then(|t| t.last_run_error.as_deref())
            .map(str::trim)
            .unwrap_or("");
        if !err.is_empty() {
            parts.push(err.to_string());
        }
        parts.join(" · ")
    } else if waiting {
        item.status = Some("human".into());
        item.badge = Some(badge("Needs you".into(), Some("human")));
        "Waiting for approval".to_string()
    } else {
        item.icon = Some("clock".into());
        let has_unread = !is_open && row.unread > 0;
        if has_unread {
            item.badge = Some(badge(row.unread.to_string(), Some("human")));
        } else {
            item.trailing = Some(row.ago.clone());
        }
        let mut parts: Vec<String> = Vec::new();
        if task.is_some_and(|t| !t.enabled) {
            parts.push("Paused".into());
        }
        if let Some(t) = task {
            parts.push(t.cadence.clone());
        }
        if let Some(space) = row.space_name.as_ref().filter(|s| !s.is_empty()) {
            parts.push(space.clone());
        }
        parts.join(" · ")
    };
    item.subtitle = (!subtitle.is_empty()).then_some(subtitle);
    item
}

fn hit_item(hit: &ShNavChatSearchHit) -> ShNavChatItem {
    ShNavChatItem {
        id: format!("{HIT_PREFIX}{}", hit.message_id),
        title: sh_nav_chat_title(hit.chat_title.clone()),
        subtitle: Some(sh_nav_chat_clean_snippet(hit.snippet.clone())),
        icon: None,
        badge: hit.archived.then(|| badge("Archived".into(), None)),
        status: None,
        trailing: Some(if hit.role == "user" {
            "You".to_string()
        } else {
            hit.persona_name
                .clone()
                .unwrap_or_else(|| "Assistant".to_string())
        }),
        href: Some(format!("/chat/{}?message={}", hit.chat_id, hit.message_id)),
        context_menu: vec![menu("open-new-tab", "Open in New Tab", "external")],
        host_execution: false,
    }
}

fn section(id: &str, title: &str, items: Vec<ShNavChatItem>) -> ShNavChatSection {
    ShNavChatSection {
        id: id.to_string(),
        title: title.to_string(),
        items,
        actions: Vec::new(),
        collapsible: false,
        badge: None,
        empty_text: None,
    }
}

/// Day buckets in display order: `(section id, title)`.
const DAY_BUCKETS: [(&str, &str); 5] = [
    ("chats-pinned", "Pinned"),
    ("chats-today", "Today"),
    ("chats-yesterday", "Yesterday"),
    ("chats-previous-7-days", "Previous 7 days"),
    ("chats-older", "Older"),
];

fn day_sections(rows: &[&ShNavChatRow], input: &ShNavChatInput) -> Vec<ShNavChatSection> {
    let mut buckets: [Vec<&ShNavChatRow>; 5] = Default::default();
    for row in rows {
        let slot = if row.pinned {
            0
        } else {
            let ts = row_epoch(row).unwrap_or(f64::NEG_INFINITY);
            if ts >= input.start_today_epoch {
                1
            } else if ts >= input.start_yesterday_epoch {
                2
            } else if ts >= input.start_7_days_epoch {
                3
            } else {
                4
            }
        };
        buckets[slot].push(row);
    }
    let viewed = input.viewed_chat_id.as_deref();
    DAY_BUCKETS
        .iter()
        .zip(buckets)
        .filter(|(_, rows)| !rows.is_empty())
        .map(|((id, title), rows)| {
            section(
                id,
                title,
                rows.iter().map(|r| chat_item(r, viewed, false)).collect(),
            )
        })
        .collect()
}

/// Builds the chat sidebar model: search results, the archive, or day-grouped chats with a
/// merged `Scheduled` section, plus the `New Chat` action and `View` menu.
#[uniffi::export]
pub fn sh_nav_chat_model(input: ShNavChatInput) -> ShNavChatModel {
    let archived = input.view == ShNavChatViewMode::Archived;
    let query = input.query.as_str();
    let viewed = input.viewed_chat_id.as_deref();
    let filter_query = if input.search_state.is_none() {
        query
    } else {
        ""
    };
    let filtered = filter_rows(
        &input.chats,
        filter_query,
        &input.selected_space_id,
        &input.selected_persona_id,
    );

    let mut sections: Vec<ShNavChatSection>;
    match (&input.search_state, query.is_empty()) {
        (Some(state), false) => {
            let (items, empty) = match state {
                ShNavChatSearchState::Ready { hits } => (
                    hits.iter().map(hit_item).collect(),
                    "No messages match.".to_string(),
                ),
                ShNavChatSearchState::Error { message } => (Vec::new(), message.clone()),
                ShNavChatSearchState::Pending => (Vec::new(), "Searching…".to_string()),
                ShNavChatSearchState::Short => (Vec::new(), "Keep typing…".to_string()),
            };
            let mut s = section("chat-search-results", "Search results", items);
            s.empty_text = Some(empty);
            sections = vec![s];
        }
        _ if archived => {
            let items = filtered
                .iter()
                .map(|r| chat_item(r, viewed, true))
                .collect();
            let mut s = section("chats-archived", "Archived", items);
            s.empty_text = Some(
                input
                    .error
                    .clone()
                    .unwrap_or_else(|| "No archived conversations.".to_string()),
            );
            sections = vec![s];
        }
        _ => {
            // Persistent recurring scheduled chats (deduped) get their own collapsible section
            // so `Today` and `Yesterday` stay uncluttered.
            let extra = filter_rows(
                &input.scheduled_chats,
                filter_query,
                &input.selected_space_id,
                &input.selected_persona_id,
            );
            let inline = filtered.iter().copied().filter(|r| is_persistent(r));
            let mut seen = std::collections::HashSet::new();
            let mut scheduled: Vec<&ShNavChatRow> = Vec::new();
            for row in extra.into_iter().chain(inline) {
                if seen.insert(row.id.as_str()) {
                    scheduled.push(row);
                }
            }
            scheduled.sort_by(|a, b| {
                let ta = row_epoch(a).unwrap_or(f64::NEG_INFINITY);
                let tb = row_epoch(b).unwrap_or(f64::NEG_INFINITY);
                tb.total_cmp(&ta)
                    .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
            });

            let regular: Vec<&ShNavChatRow> = filtered
                .iter()
                .copied()
                .filter(|r| !is_persistent(r) && !seen.contains(r.id.as_str()))
                .collect();
            sections = day_sections(&regular, &input);

            let show_scheduled = if query.is_empty() {
                !scheduled.is_empty() || input.active_scheduled_task_count > 0
            } else {
                !scheduled.is_empty()
            };
            if show_scheduled {
                let needs_attention = scheduled
                    .iter()
                    .filter(|r| {
                        let is_open = viewed == Some(r.id.as_str());
                        let failed = r.state == "failed"
                            || r.schedule
                                .as_ref()
                                .is_some_and(|s| s.last_run_state.as_deref() == Some("failed"));
                        failed || (!is_open && r.unread > 0)
                    })
                    .count();
                let mut items: Vec<ShNavChatItem> = scheduled
                    .iter()
                    .map(|r| scheduled_chat_item(r, viewed))
                    .collect();
                items.push(ShNavChatItem {
                    id: ALL_SCHEDULES_ITEM_ID.to_string(),
                    title: "All Schedules".to_string(),
                    subtitle: None,
                    icon: Some("clock".into()),
                    badge: None,
                    status: None,
                    trailing: (input.active_scheduled_task_count > 0)
                        .then(|| format!("{} active", input.active_scheduled_task_count)),
                    href: Some("/scheduled".into()),
                    context_menu: Vec::new(),
                    host_execution: false,
                });
                let mut s = section(SCHEDULED_SECTION_ID, "Scheduled", items);
                s.actions = vec![ShNavChatSectionAction {
                    id: NEW_SCHEDULED_ACTION.into(),
                    label: "New scheduled chat".into(),
                    icon: "plus".into(),
                    shows_label: false,
                }];
                s.collapsible = true;
                s.badge = (needs_attention > 0)
                    .then(|| badge(format!("{needs_attention} new"), Some("accent")));
                let at = usize::from(sections.first().is_some_and(|s| s.id == "chats-pinned"));
                sections.insert(at, s);
            }

            if sections.is_empty() {
                let empty = input.error.clone().unwrap_or_else(|| {
                    if query.is_empty() {
                        "No conversations yet".to_string()
                    } else {
                        "No chats match.".to_string()
                    }
                });
                let mut s = section("chats", "Chats", Vec::new());
                s.empty_text = Some(empty);
                sections = vec![s];
            }
            if let (Some(pid), Some(name), None) = (
                &input.filtered_to_persona_id,
                &input.filtered_to_persona_name,
                &input.error,
            ) && let Some(last) = sections.last_mut()
            {
                last.items.push(ShNavChatItem {
                    id: format!("{START_WITH_PREFIX}{pid}"),
                    title: format!("New chat with {name}"),
                    subtitle: None,
                    icon: Some("plus".into()),
                    badge: None,
                    status: None,
                    trailing: None,
                    href: None,
                    context_menu: Vec::new(),
                    host_execution: false,
                });
            }
        }
    }

    if !input.new_chat_disabled {
        let target = sections
            .iter()
            .position(|s| s.id != SCHEDULED_SECTION_ID)
            .unwrap_or(0);
        if let Some(s) = sections.get_mut(target) {
            s.actions.push(ShNavChatSectionAction {
                id: NEW_CHAT_ACTION.into(),
                label: "New Chat".into(),
                icon: "compose".into(),
                shows_label: true,
            });
        }
    }

    let checked = |on: bool| Some(on);
    let view_menu = vec![
        ShNavChatMenuItem {
            checked: checked(!archived),
            icon: None,
            ..menu(VIEW_ACTIVE, "Recent", "")
        },
        ShNavChatMenuItem {
            checked: checked(archived),
            ..menu(VIEW_ARCHIVED, "Archived", "folder")
        },
        menu_sep("sep-sched"),
        menu(NEW_SCHEDULED_ACTION, "New Scheduled Chat…", "plus"),
        menu(VIEW_ALL_SCHEDULES, "All Schedules…", "clock"),
    ];

    ShNavChatModel {
        id: NAV_ID.to_string(),
        title: "Chat".to_string(),
        view_action_id: VIEW_ACTION.to_string(),
        view_menu,
        search_id: SEARCH_ID.to_string(),
        search_placeholder: "Find in chats".to_string(),
        search_value: input.query.clone(),
        sections,
        selected_id: input.viewed_chat_id.clone(),
    }
}

/// Routes a `NativeCommand` for `ChatNav`.
#[uniffi::export]
pub fn sh_nav_chat_route_command(cmd: ShNavCommandInput) -> Option<ShNavChatAction> {
    if cmd.nav_id != NAV_ID {
        return None;
    }
    match cmd.kind.as_str() {
        "navAction" => match cmd.target_id.as_str() {
            NEW_CHAT_ACTION => Some(ShNavChatAction::NewChat { persona_id: None }),
            NEW_SPACE_ACTION => Some(ShNavChatAction::NewSpace),
            NEW_SCHEDULED_ACTION => Some(ShNavChatAction::NewScheduledChat),
            VIEW_ACTION => match cmd.menu_item_id.as_deref() {
                Some(VIEW_ACTIVE) => Some(ShNavChatAction::SelectView {
                    view: ShNavChatViewMode::Active,
                }),
                Some(VIEW_ARCHIVED) => Some(ShNavChatAction::SelectView {
                    view: ShNavChatViewMode::Archived,
                }),
                Some(NEW_SPACE_ACTION) => Some(ShNavChatAction::NewSpace),
                Some(NEW_SCHEDULED_ACTION) => Some(ShNavChatAction::NewScheduledChat),
                Some(VIEW_ALL_SCHEDULES) => {
                    Some(ShNavChatAction::OpenAllSchedules { new_tab: false })
                }
                _ => None,
            },
            other => {
                let item_id = cmd.value?;
                match other {
                    "open-new-tab" => {
                        if item_id == ALL_SCHEDULES_ITEM_ID {
                            Some(ShNavChatAction::OpenAllSchedules { new_tab: true })
                        } else if let Some(msg) = item_id.strip_prefix(HIT_PREFIX) {
                            Some(ShNavChatAction::SelectSearchHit {
                                message_id: msg.to_string(),
                                new_tab: true,
                            })
                        } else if let Some(sp) = item_id.strip_prefix(SPACE_PREFIX) {
                            Some(ShNavChatAction::SelectSpace {
                                id: sp.to_string(),
                                new_tab: true,
                            })
                        } else {
                            Some(ShNavChatAction::SelectChat {
                                id: item_id,
                                new_tab: true,
                            })
                        }
                    }
                    "rename" => Some(ShNavChatAction::RenameChat { id: item_id }),
                    "pin" => Some(ShNavChatAction::PinChat {
                        id: item_id,
                        pinned: true,
                    }),
                    "unpin" => Some(ShNavChatAction::PinChat {
                        id: item_id,
                        pinned: false,
                    }),
                    "archive" => Some(ShNavChatAction::ArchiveChat { id: item_id }),
                    "restore" => Some(ShNavChatAction::RestoreChat { id: item_id }),
                    "delete" => Some(ShNavChatAction::DeleteChat { id: item_id }),
                    "run-scheduled-now" => {
                        Some(ShNavChatAction::RunScheduledNow { chat_id: item_id })
                    }
                    "toggle-scheduled-enabled" => {
                        Some(ShNavChatAction::ToggleScheduledEnabled { chat_id: item_id })
                    }
                    "edit-schedule" => Some(ShNavChatAction::EditSchedule { chat_id: item_id }),
                    _ => None,
                }
            }
        },
        "navPicker" if cmd.target_id == PERSONA_PICKER => Some(ShNavChatAction::PickPersona {
            value: cmd.value.unwrap_or_default(),
        }),
        "navFilter" if cmd.target_id == SPACE_FILTER => Some(ShNavChatAction::FilterSpace {
            value: cmd.value.unwrap_or_default(),
        }),
        "navFilter" if cmd.target_id == PERSONA_FILTER => Some(ShNavChatAction::FilterPersona {
            value: cmd.value.unwrap_or_default(),
        }),
        "navSearch" if cmd.target_id == SEARCH_ID => Some(ShNavChatAction::Search {
            value: cmd.value.unwrap_or_default(),
        }),
        "navActivate" => {
            let item = cmd.target_id;
            if item == ALL_SCHEDULES_ITEM_ID {
                Some(ShNavChatAction::OpenAllSchedules {
                    new_tab: cmd.new_tab,
                })
            } else if let Some(pid) = item.strip_prefix(START_WITH_PREFIX) {
                Some(ShNavChatAction::NewChat {
                    persona_id: Some(pid.to_string()),
                })
            } else if let Some(msg) = item.strip_prefix(HIT_PREFIX) {
                Some(ShNavChatAction::SelectSearchHit {
                    message_id: msg.to_string(),
                    new_tab: cmd.new_tab,
                })
            } else if let Some(sp) = item.strip_prefix(SPACE_PREFIX) {
                Some(ShNavChatAction::SelectSpace {
                    id: sp.to_string(),
                    new_tab: cmd.new_tab,
                })
            } else {
                Some(ShNavChatAction::SelectChat {
                    id: item,
                    new_tab: cmd.new_tab,
                })
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_helpers_and_routing() {
        assert_eq!(sh_nav_chat_list_persona_query("".into()), "all");
        assert_eq!(sh_nav_chat_title("  ".into()), "New conversation");
        assert_eq!(sh_nav_chat_initials("Ada Lovelace".into()), "AL");
        assert_eq!(
            sh_nav_chat_row_mark("running".into(), 5, false),
            Some("running".into())
        );
        assert_eq!(sh_nav_chat_row_mark("idle".into(), 2, true), None);
        assert_eq!(sh_nav_chat_clean_snippet("\u{E000}hi\u{E001}".into()), "hi");

        let act = sh_nav_chat_route_command(ShNavCommandInput {
            kind: "navActivate".into(),
            nav_id: "chats".into(),
            target_id: "hit:m-42".into(),
            value: None,
            menu_item_id: None,
            new_tab: true,
        });
        assert_eq!(
            act,
            Some(ShNavChatAction::SelectSearchHit {
                message_id: "m-42".into(),
                new_tab: true
            })
        );
    }

    fn row(id: &str, created: &str) -> ShNavChatRow {
        ShNavChatRow {
            id: id.into(),
            title: format!("Chat {id}"),
            state: "idle".into(),
            unread: 0,
            pinned: false,
            temporary: false,
            last_message_at: None,
            created_at: created.into(),
            ago: "1h".into(),
            space_id: None,
            space_name: None,
            persona_id: None,
            persona_name: None,
            participant_names: vec![],
            schedule: None,
            runs_on_host: false,
            has_active_goal: false,
        }
    }

    fn input(chats: Vec<ShNavChatRow>) -> ShNavChatInput {
        // 2026-01-10T00:00:00Z = 1_768_003_200
        ShNavChatInput {
            chats,
            scheduled_chats: vec![],
            active_scheduled_task_count: 0,
            viewed_chat_id: None,
            selected_space_id: String::new(),
            selected_persona_id: String::new(),
            view: ShNavChatViewMode::Active,
            query: String::new(),
            search_state: None,
            filtered_to_persona_id: None,
            filtered_to_persona_name: None,
            error: None,
            new_chat_disabled: false,
            start_today_epoch: 1_768_003_200.0,
            start_yesterday_epoch: 1_767_916_800.0,
            start_7_days_epoch: 1_767_398_400.0,
        }
    }

    #[test]
    fn active_goal_rows_get_target_icon_and_goal_badge_unless_archived() {
        let mut goal = row("g", "2026-01-10T05:00:00Z");
        goal.has_active_goal = true;
        let mut unread_goal = row("u", "2026-01-10T04:00:00Z");
        unread_goal.has_active_goal = true;
        unread_goal.unread = 2;
        let m = sh_nav_chat_model(input(vec![goal.clone(), unread_goal]));
        let today = &m.sections[0].items;
        assert_eq!(today[0].icon.as_deref(), Some("target"));
        assert_eq!(
            today[0].badge.as_ref().map(|b| b.text.as_str()),
            Some("Goal")
        );
        // Unread wins the badge; the target icon still marks the goal.
        assert_eq!(today[1].icon.as_deref(), Some("target"));
        assert_eq!(today[1].badge.as_ref().map(|b| b.text.as_str()), Some("2"));

        let mut archived = input(vec![goal]);
        archived.view = ShNavChatViewMode::Archived;
        let m = sh_nav_chat_model(archived);
        let row = &m.sections[0].items[0];
        assert_eq!(row.icon, None);
        assert_eq!(row.badge, None);
    }

    #[test]
    fn groups_by_day_with_pinned_first_and_new_chat_action() {
        let mut pinned = row("p", "2020-01-01T00:00:00Z");
        pinned.pinned = true;
        let m = sh_nav_chat_model(input(vec![
            row("old", "2025-12-01T00:00:00Z"),
            row("today", "2026-01-10T05:00:00Z"),
            row("yday", "2026-01-09T05:00:00Z"),
            pinned,
        ]));
        let ids: Vec<_> = m.sections.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "chats-pinned",
                "chats-today",
                "chats-yesterday",
                "chats-older"
            ]
        );
        assert_eq!(m.sections[0].actions[0].id, "new-chat");
        assert_eq!(m.sections[0].items[0].subtitle.as_deref(), Some("Pinned"));
    }

    #[test]
    fn filters_by_query_and_dedupes_scheduled_into_own_section() {
        let mut sched = row("s", "2026-01-10T05:00:00Z");
        sched.schedule = Some(ShNavChatSchedule {
            enabled: true,
            is_persistent_thread: true,
            last_run_state: Some("failed".into()),
            last_run_error: Some(" boom ".into()),
            last_run_ago: Some("2h".into()),
            last_run_duration: None,
            cadence: "Daily".into(),
        });
        let mut i = input(vec![sched.clone(), row("a", "2026-01-10T05:00:00Z")]);
        i.scheduled_chats = vec![sched];
        let m = sh_nav_chat_model(i);
        assert_eq!(m.sections[0].id, "chats-scheduled");
        let items = &m.sections[0].items;
        assert_eq!(items.len(), 2, "scheduled chat once, plus All Schedules");
        assert_eq!(items[0].subtitle.as_deref(), Some("Failed 2h · boom"));
        assert_eq!(m.sections[0].badge.as_ref().unwrap().text, "1 new");
        // New Chat goes on the first non-scheduled section.
        assert_eq!(m.sections[1].actions.last().unwrap().id, "new-chat");

        let mut q = input(vec![
            row("a", "2026-01-10T05:00:00Z"),
            row("b", "2026-01-10T05:00:00Z"),
        ]);
        q.query = "chat b".into();
        let m = sh_nav_chat_model(q);
        assert_eq!(m.sections.len(), 1);
        assert_eq!(m.sections[0].items[0].id, "b");
    }

    #[test]
    fn search_state_and_empty_states() {
        let mut i = input(vec![]);
        i.query = "x".into();
        i.search_state = Some(ShNavChatSearchState::Short);
        let m = sh_nav_chat_model(i);
        assert_eq!(m.sections[0].empty_text.as_deref(), Some("Keep typing…"));

        let m = sh_nav_chat_model(input(vec![]));
        assert_eq!(
            m.sections[0].empty_text.as_deref(),
            Some("No conversations yet")
        );

        let mut a = input(vec![row("a", "2026-01-10T05:00:00Z")]);
        a.view = ShNavChatViewMode::Archived;
        let m = sh_nav_chat_model(a);
        assert_eq!(
            m.sections[0].items[0].href.as_deref(),
            Some("/chat/a?view=archived")
        );
        assert_eq!(m.view_menu[1].checked, Some(true));
    }
}
