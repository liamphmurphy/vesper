//! Menu bar tray model, menu construction, attention dot, tooltip, and last-window policy
//! (`TrayModel.swift`).

use super::settings_helpers::parse_iso8601_epoch;

/// Action emitted by a tray or dock menu item.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShSetTrayAction {
    Open,
    OpenHref { href: String },
    QuickCapture,
    Screenshot,
    PauseRuns,
    ResumeRuns,
    RestartStack,
    ShowLogs,
    Preferences,
    Quit,
}

/// A tray or dock menu item.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShSetTrayMenuItem {
    Header {
        label: String,
    },
    Item {
        label: String,
        action: ShSetTrayAction,
        enabled: bool,
        accelerator: Option<String>,
    },
    Separator,
}

/// Flattened stack health snapshot for tray/dock decisions.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetStackHealthInput {
    pub phase: String,
    pub title: String,
    pub message: String,
    pub next_step: Option<String>,
    pub downloaded_bytes: Option<i64>,
    pub total_bytes: Option<i64>,
    pub is_verifying_image: bool,
}

/// Flattened inbox item snapshot for tray/dock/notification logic.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetInboxItemInput {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub summary: Option<String>,
    pub href: String,
    pub created_at: String,
    pub resolved: bool,
    pub read: bool,
    pub needs_you: bool,
    pub agent_name: Option<String>,
    pub agent_handle: Option<String>,
    pub run_id: Option<String>,
}

/// Flattened run summary snapshot for tray menu construction.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetRunSummaryInput {
    pub id: String,
    pub state: String,
    pub purpose: String,
    pub work_title: Option<String>,
    pub agent_name: Option<String>,
    pub wait_reason: Option<String>,
}

/// Shortcut setting for tray menu accelerators.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetShortcutInput {
    pub enabled: bool,
    pub shortcut: String,
}

/// Input bundle for `sh_set_tray_build_menu`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetTrayMenuInput {
    pub health: ShSetStackHealthInput,
    pub local_stack: bool,
    pub items: Vec<ShSetInboxItemInput>,
    pub runs: Vec<ShSetRunSummaryInput>,
    pub paused_by_vesper: i64,
    pub quick_capture: Option<ShSetShortcutInput>,
    pub screenshot: Option<ShSetShortcutInput>,
    pub notice: Option<String>,
    pub max_per_section: i64,
}

/// Flattens whitespace and truncates a label to at most `max_chars` Unicode scalar values with `…`.
#[uniffi::export]
pub fn sh_set_tray_clip_label(text: String, max_chars: i64) -> String {
    clip_label_str(&text, max_chars.max(1) as usize)
}

pub(crate) fn clip_label_str(text: &str, max_chars: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max_chars {
        return flat;
    }
    let head: String = flat.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{}…", head.trim_end_matches(' '))
}

/// Parses an ISO-8601 timestamp into Unix epoch seconds, or `None` when unparseable.
#[uniffi::export]
pub fn sh_set_parse_iso_date_epoch(raw: String) -> Option<f64> {
    parse_iso8601_epoch(&raw)
}

/// Returns indices of open, unread Needs-you items sorted newest-first (stable on ties).
#[uniffi::export]
pub fn sh_set_tray_newest_needs_you_indices(items: Vec<ShSetInboxItemInput>) -> Vec<u32> {
    newest_needs_you_indices_ref(&items)
}

pub(crate) fn newest_needs_you_indices_ref(items: &[ShSetInboxItemInput]) -> Vec<u32> {
    let mut indexed: Vec<(usize, f64)> = items
        .iter()
        .enumerate()
        .filter(|(_, item)| item.needs_you && !item.resolved && !item.read)
        .map(|(i, item)| {
            (
                i,
                parse_iso8601_epoch(&item.created_at).unwrap_or(f64::NEG_INFINITY),
            )
        })
        .collect();
    indexed.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.cmp(&b.0))
    });
    indexed.into_iter().map(|(i, _)| i as u32).collect()
}

fn status_line(health: &ShSetStackHealthInput) -> String {
    match health.phase.as_str() {
        "running" => "● Vesper is running".into(),
        "starting" => "○ Starting…".into(),
        "downloading" => {
            if health.is_verifying_image {
                return "○ Verifying run image…".into();
            }
            if let (Some(done), Some(total)) = (health.downloaded_bytes, health.total_bytes)
                && total > 0
            {
                let pct = (100.0 * (done as f64) / (total as f64)) as i64;
                return format!("○ Downloading run image ({pct}%)");
            }
            "○ Downloading run image…".into()
        }
        "stopped" => "○ Stack stopped".into(),
        _ => format!("⚠ {}", health.title),
    }
}

fn is_chat_purpose(purpose: &str) -> bool {
    matches!(purpose, "chat" | "space_coordinator")
}

fn is_pausable_run(r: &ShSetRunSummaryInput) -> bool {
    !is_chat_purpose(&r.purpose)
        && (r.state == "running"
            || (r.state == "waiting" && r.wait_reason.as_deref() != Some("checks")))
}

/// Builds the tray menu item list from the latest inbox, runs, and stack health.
#[uniffi::export]
pub fn sh_set_tray_build_menu(input: ShSetTrayMenuInput) -> Vec<ShSetTrayMenuItem> {
    let max = input.max_per_section.max(0) as usize;
    let mut out = vec![ShSetTrayMenuItem::Header {
        label: status_line(&input.health),
    }];

    if input.health.phase == "error" || input.health.phase == "degraded" {
        let step = input
            .health
            .next_step
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&input.health.message);
        out.push(ShSetTrayMenuItem::Header {
            label: clip_label_str(step, 60),
        });
    }
    if let Some(notice) = input.notice.as_deref().filter(|s| !s.is_empty()) {
        out.push(ShSetTrayMenuItem::Header {
            label: clip_label_str(notice, 60),
        });
    }
    out.push(ShSetTrayMenuItem::Separator);

    let needs_idx = newest_needs_you_indices_ref(&input.items);
    out.push(ShSetTrayMenuItem::Header {
        label: if needs_idx.is_empty() {
            "Nothing needs you".into()
        } else {
            format!("Needs you ({})", needs_idx.len())
        },
    });
    for &idx in needs_idx.iter().take(max) {
        let item = &input.items[idx as usize];
        let href = if item.href.is_empty() {
            "/inbox".to_string()
        } else {
            item.href.clone()
        };
        out.push(ShSetTrayMenuItem::Item {
            label: clip_label_str(&item.title, 48),
            action: ShSetTrayAction::OpenHref { href },
            enabled: true,
            accelerator: None,
        });
    }
    if needs_idx.len() > max {
        out.push(ShSetTrayMenuItem::Item {
            label: format!("Show all {} in Inbox…", needs_idx.len()),
            action: ShSetTrayAction::OpenHref {
                href: "/inbox".into(),
            },
            enabled: true,
            accelerator: None,
        });
    }

    let running: Vec<&ShSetRunSummaryInput> = input
        .runs
        .iter()
        .filter(|r| !is_chat_purpose(&r.purpose))
        .collect();
    if !running.is_empty() {
        out.push(ShSetTrayMenuItem::Separator);
        out.push(ShSetTrayMenuItem::Header {
            label: format!("Running ({})", running.len()),
        });
        for run in running.iter().take(max) {
            let title = run
                .work_title
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or("Run");
            let who = run
                .agent_name
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(|n| format!("{n}: "))
                .unwrap_or_default();
            let paused = if run.state == "paused" {
                " (paused)"
            } else {
                ""
            };
            out.push(ShSetTrayMenuItem::Item {
                label: clip_label_str(&format!("{who}{title}{paused}"), 48),
                action: ShSetTrayAction::OpenHref {
                    href: format!("/runs/{}", run.id),
                },
                enabled: true,
                accelerator: None,
            });
        }
        if running.len() > max {
            out.push(ShSetTrayMenuItem::Item {
                label: format!("Show all {} runs…", running.len()),
                action: ShSetTrayAction::OpenHref {
                    href: "/runs".into(),
                },
                enabled: true,
                accelerator: None,
            });
        }
    }

    out.push(ShSetTrayMenuItem::Separator);
    out.push(ShSetTrayMenuItem::Item {
        label: "Open Vesper".into(),
        action: ShSetTrayAction::Open,
        enabled: true,
        accelerator: None,
    });
    if let Some(qc) = input.quick_capture.as_ref().filter(|q| q.enabled) {
        out.push(ShSetTrayMenuItem::Item {
            label: "Quick Capture…".into(),
            action: ShSetTrayAction::QuickCapture,
            enabled: true,
            accelerator: Some(qc.shortcut.clone()),
        });
    }
    if let Some(shot) = input.screenshot.as_ref().filter(|s| s.enabled) {
        out.push(ShSetTrayMenuItem::Item {
            label: "Screenshot to Chat…".into(),
            action: ShSetTrayAction::Screenshot,
            enabled: true,
            accelerator: Some(shot.shortcut.clone()),
        });
    }

    let pausable = running.iter().filter(|r| is_pausable_run(r)).count();
    if input.paused_by_vesper > 0 {
        out.push(ShSetTrayMenuItem::Item {
            label: format!("Resume Runs ({})", input.paused_by_vesper),
            action: ShSetTrayAction::ResumeRuns,
            enabled: true,
            accelerator: None,
        });
    } else {
        out.push(ShSetTrayMenuItem::Item {
            label: if pausable > 0 {
                format!("Pause Runs ({pausable})")
            } else {
                "Pause Runs".into()
            },
            action: ShSetTrayAction::PauseRuns,
            enabled: pausable > 0,
            accelerator: None,
        });
    }

    if input.local_stack {
        out.push(ShSetTrayMenuItem::Separator);
        out.push(ShSetTrayMenuItem::Item {
            label: "Restart Stack".into(),
            action: ShSetTrayAction::RestartStack,
            enabled: input.health.phase != "starting",
            accelerator: None,
        });
        out.push(ShSetTrayMenuItem::Item {
            label: "Show Logs…".into(),
            action: ShSetTrayAction::ShowLogs,
            enabled: true,
            accelerator: None,
        });
    }

    out.push(ShSetTrayMenuItem::Separator);
    out.push(ShSetTrayMenuItem::Item {
        label: "Settings…".into(),
        action: ShSetTrayAction::Preferences,
        enabled: true,
        accelerator: None,
    });
    out.push(ShSetTrayMenuItem::Item {
        label: "Quit Vesper".into(),
        action: ShSetTrayAction::Quit,
        enabled: true,
        accelerator: None,
    });
    out
}

/// Returns the tray icon state (`"running"`, `"starting"`, `"error"`) for a stack phase.
#[uniffi::export]
pub fn sh_set_tray_icon_state(phase: String) -> String {
    match phase.as_str() {
        "running" => "running",
        "starting" | "downloading" | "stopped" => "starting",
        _ => "error",
    }
    .to_string()
}

/// Whether the menu bar icon should display its attention dot.
#[uniffi::export]
pub fn sh_set_tray_shows_attention_dot(phase: String, count: i64, show_badge: bool) -> bool {
    if sh_set_tray_icon_state(phase) == "error" {
        return true;
    }
    show_badge && count > 0
}

/// Formats the tray icon hover tooltip.
#[uniffi::export]
pub fn sh_set_tray_tooltip(title: String, count: i64) -> String {
    if count > 0 {
        let suffix = if count == 1 { "s" } else { "" };
        format!("Vesper: {title} · {count} need{suffix} you")
    } else {
        format!("Vesper: {title}")
    }
}

/// Returns `"stay"`, `"hideDock"`, or `"quit"` when the last window closes.
#[uniffi::export]
pub fn sh_set_tray_last_window_closed_action(tray_enabled: bool, policy: String) -> String {
    if policy == "quit" {
        return "quit".into();
    }
    if policy == "menuBar" && tray_enabled {
        return "hideDock".into();
    }
    "stay".into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn health(phase: &str, title: &str) -> ShSetStackHealthInput {
        ShSetStackHealthInput {
            phase: phase.into(),
            title: title.into(),
            message: String::new(),
            next_step: None,
            downloaded_bytes: None,
            total_bytes: None,
            is_verifying_image: false,
        }
    }

    fn item(id: &str, created: &str) -> ShSetInboxItemInput {
        ShSetInboxItemInput {
            id: id.into(),
            kind: "approval".into(),
            title: format!("Item {id}"),
            summary: None,
            href: format!("/runs/{id}"),
            created_at: created.into(),
            resolved: false,
            read: false,
            needs_you: true,
            agent_name: None,
            agent_handle: None,
            run_id: None,
        }
    }

    #[test]
    fn newest_needs_you_and_build_menu() {
        let items = vec![
            item("old", "2026-11-16T10:00:00Z"),
            item("new", "2026-11-17T12:00:00Z"),
            ShSetInboxItemInput {
                read: true,
                ..item("read", "2026-11-17T13:00:00Z")
            },
        ];
        assert_eq!(
            sh_set_tray_newest_needs_you_indices(items.clone()),
            vec![1, 0]
        );

        let menu = sh_set_tray_build_menu(ShSetTrayMenuInput {
            health: health("running", "Vesper is running"),
            local_stack: true,
            items: vec![item("1", "2026-11-17T10:00:00Z")],
            runs: vec![
                ShSetRunSummaryInput {
                    id: "r1".into(),
                    state: "running".into(),
                    purpose: "scheduled".into(),
                    work_title: Some("Work r1".into()),
                    agent_name: Some("Pike".into()),
                    wait_reason: None,
                },
                ShSetRunSummaryInput {
                    id: "r2".into(),
                    state: "running".into(),
                    purpose: "chat".into(),
                    work_title: Some("Chat".into()),
                    agent_name: None,
                    wait_reason: None,
                },
                ShSetRunSummaryInput {
                    id: "r3".into(),
                    state: "running".into(),
                    purpose: "space_coordinator".into(),
                    work_title: Some("Coordinator".into()),
                    agent_name: None,
                    wait_reason: None,
                },
            ],
            paused_by_vesper: 0,
            quick_capture: Some(ShSetShortcutInput {
                enabled: true,
                shortcut: "Alt+Shift+Space".into(),
            }),
            screenshot: None,
            notice: None,
            max_per_section: 5,
        });
        assert!(matches!(
            &menu[0],
            ShSetTrayMenuItem::Header { label } if label == "● Vesper is running"
        ));
        assert!(menu.iter().any(|m| matches!(
            m,
            ShSetTrayMenuItem::Item { label, action: ShSetTrayAction::PauseRuns, enabled: true, .. }
            if label == "Pause Runs (1)"
        )));
    }

    #[test]
    fn attention_dot_tooltip_clip_and_last_window() {
        assert!(sh_set_tray_shows_attention_dot("error".into(), 0, false));
        assert!(!sh_set_tray_shows_attention_dot("running".into(), 3, false));
        assert!(sh_set_tray_shows_attention_dot("running".into(), 3, true));
        assert_eq!(
            sh_set_tray_tooltip("Vesper is running".into(), 1),
            "Vesper: Vesper is running · 1 needs you"
        );
        assert_eq!(
            sh_set_tray_tooltip("Vesper is running".into(), 2),
            "Vesper: Vesper is running · 2 need you"
        );
        assert_eq!(sh_set_tray_clip_label("a  b\n c".into(), 48), "a b c");
        assert_eq!(
            sh_set_tray_clip_label("x".repeat(60), 48).chars().count(),
            48
        );
        assert_eq!(
            sh_set_tray_last_window_closed_action(true, "menuBar".into()),
            "hideDock"
        );
        assert_eq!(
            sh_set_tray_last_window_closed_action(false, "menuBar".into()),
            "stay"
        );
    }
}
