//! Keyboard shortcuts reference catalog and filtering (`ShortcutsCatalog.swift`).

/// One keyboard shortcut entry.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavShortcutEntry {
    pub section_id: String,
    pub label: String,
    pub keys: Vec<String>,
}

/// One section of keyboard shortcuts.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavShortcutSection {
    pub title: String,
    pub items: Vec<ShNavShortcutEntry>,
}

fn section(title: &str, items: &[(&str, &[&str])]) -> ShNavShortcutSection {
    ShNavShortcutSection {
        title: title.to_string(),
        items: items
            .iter()
            .map(|(label, keys)| ShNavShortcutEntry {
                section_id: title.to_string(),
                label: (*label).to_string(),
                keys: keys.iter().map(|k| (*k).to_string()).collect(),
            })
            .collect(),
    }
}

/// Returns the complete keyboard shortcuts catalog.
#[uniffi::export]
pub fn sh_nav_shortcuts_all_sections() -> Vec<ShNavShortcutSection> {
    vec![
        section(
            "Global",
            &[
                ("Open command palette", &["⌘", "K"]),
                ("Open page-scoped command palette", &["⌘", "⇧", "K"]),
                ("Quick switcher", &["⌘", "O"]),
                ("Open Mission Control", &["⌘", "0"]),
                ("Toolbar search", &["⌘", "⌥", "F"]),
                ("Find in page", &["⌘", "F"]),
                ("Find next / previous", &["⌘", "G", "⇧⌘G"]),
                ("Use selection for find", &["⌘", "E"]),
                ("Quick Look selected item", &["Space"]),
                ("Quick Capture (system-wide default)", &["⌥", "⇧", "Space"]),
                ("Screenshot to Chat (system-wide default)", &["⌥", "⇧", "S"]),
                ("Show / hide Vesper (system-wide default)", &["⌥", "⇧", "V"]),
                ("Show keyboard shortcuts", &["?", "⌘/"]),
            ],
        ),
        section(
            "Window & Tabs",
            &[
                ("New tab (Home)", &["⌘", "T"]),
                ("New tab from current page", &["⌘", "⇧", "T"]),
                ("Reopen closed tab", &["⌘", "⌥", "T"]),
                ("Close tab", &["⌘", "W"]),
                ("Switch to tab 1–8 / last", &["⌘", "1–9"]),
                ("Next / previous tab", &["⌃", "Tab"]),
                ("Split pane right / down", &["⌘", "D", "⇧⌘D"]),
                (
                    "Focus split pane left / down / up / right",
                    &["⌘", "⌃", "H/J/K/L"],
                ),
                ("Close split pane", &["⌘", "⌥", "W"]),
                ("Toggle sidebar", &["⌘", "⌃", "S"]),
                ("Toggle right inspector", &["⌘", "\\"]),
                ("Zoom in / out / actual size", &["⌘", "+", "⌘-", "⌥⌘0"]),
                ("Settings", &["⌘", ","]),
            ],
        ),
        section("Work", &[("New ticket", &["C"])]),
        section(
            "Chat",
            &[
                ("Send message", &["⌘", "↵"]),
                ("Next / previous message", &["J", "K"]),
                ("Reply to the message (quote it)", &["R"]),
                ("Start a thread on the message", &["T"]),
                ("Edit your last message", &["E"]),
                ("Back to the message box", &["Esc"]),
            ],
        ),
        section(
            "Mission Control",
            &[
                ("Open Mission Control", &["⌘", "0"]),
                ("Next / previous queue item", &["J", "K"]),
                ("Open selected item", &["↵"]),
                ("Approve selected item", &["A"]),
                ("Deny selected item", &["D"]),
                ("Undo mail triage move", &["U"]),
                ("Mark inbox item done", &["E"]),
                ("Switch queue filter", &["1–5"]),
            ],
        ),
        section(
            "Mail",
            &[
                ("Next / previous message", &["J", "K"]),
                ("Archive message", &["E"]),
                ("Toggle read / unread", &["U"]),
                ("Toggle flag", &["F"]),
                ("Reply to message", &["R"]),
                ("Snooze thread", &["S"]),
                ("Mark waiting for reply", &["W"]),
            ],
        ),
        section(
            "Palette",
            &[
                ("Move / open / close", &["↑", "↓", "↵", "Esc"]),
                ("Next / previous type", &["Tab", "⇧Tab"]),
                ("Expand / collapse a chat's matching messages", &["→", "←"]),
                ("Attach to a chat", &["⌥", "↵"]),
                ("People · tickets · commands only", &["@", "#", ">"]),
                ("Open in a new tab", &["⌘", "↵"]),
            ],
        ),
        section(
            "Ticket",
            &[
                ("Next / previous ticket", &["J", "K"]),
                ("Edit the ticket", &["E"]),
                ("Save description / comment", &["⌘", "↵"]),
            ],
        ),
        section(
            "Needs you tray",
            &[
                ("Next / previous item", &["J", "K"]),
                ("Open the item's page", &["↵"]),
                ("Switch between Needs you and Updates", &["←", "→"]),
                ("Approve the selected approval", &["A"]),
                ("Deny the selected approval", &["D"]),
                ("Reply to the selected question", &["R"]),
                ("Clear the selected item until it changes", &["X"]),
                ("Close the tray, or leave the reply box", &["Esc"]),
            ],
        ),
        section(
            "PR Workbench",
            &[
                (
                    "Next / previous stop in the review guide",
                    &["⌥", "⌘", "↓", "↑"],
                ),
                ("Mark the current file viewed and go on", &["⌥", "⌘", "V"]),
            ],
        ),
        section(
            "Inbox",
            &[
                ("Next / previous item", &["J", "K"]),
                ("Open the item's page", &["↵"]),
                ("Approve (approvals, mockups)", &["A"]),
                ("Deny (approvals)", &["D"]),
                ("Reply (questions) or focus the note", &["R"]),
                ("Mark done: hide until it changes", &["E"]),
                ("Send the reply or note", &["⌘", "↵"]),
                ("Leave the text box, back to the list", &["Esc"]),
            ],
        ),
        section(
            "Knowledge",
            &[
                ("Go to page", &["⌘", "O"]),
                ("Quick capture", &["⌘", "⌥", "N"]),
                ("Today's daily note", &["⌘", "D"]),
                ("Close active tab", &["⌥", "W"]),
                ("Close all tabs", &["⌥", "⇧", "W"]),
            ],
        ),
        section(
            "Browser",
            &[
                ("Focus address bar", &["⌘", "L"]),
                ("Switch to web tab 1–8 / last", &["⌘", "⌃", "1–9"]),
                ("Next / previous web tab", &["⌘", "⌃", "]", "⌘⌃["]),
                ("New / close / reopen web tab", &["⌘", "T", "⌘W", "⇧⌘T"]),
                ("New private web tab", &["⌘", "⇧", "P"]),
                ("Toggle Split View", &["⌘", "⌃", "\\"]),
                ("New tab group", &["⌘", "⌃", "G"]),
                ("Mute / unmute active tab", &["⌘", "⌥", "M"]),
                ("AutoFill from Keychain", &["⌘", "⇧", "A"]),
                ("Extensions manager", &["⌘", "⌃", "E"]),
                ("Toggle Reader Mode", &["⌘", "⌥", "R"]),
                ("Bookmark current page", &["⌘", "⇧", "B"]),
                ("Open current page in Safari", &["⌘", "⌥", "O"]),
            ],
        ),
    ]
}

/// Filters shortcut sections by case-insensitive substring match on section title, label, or keys.
#[uniffi::export]
pub fn sh_nav_shortcuts_filter(
    sections: Vec<ShNavShortcutSection>,
    query: String,
) -> Vec<ShNavShortcutSection> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return sections;
    }
    let needle = trimmed.to_lowercase();
    sections
        .into_iter()
        .filter_map(|sec| {
            if sec.title.to_lowercase().contains(&needle) {
                return Some(sec);
            }
            let matching: Vec<ShNavShortcutEntry> = sec
                .items
                .into_iter()
                .filter(|entry| {
                    entry.label.to_lowercase().contains(&needle)
                        || entry.keys.join(" ").to_lowercase().contains(&needle)
                })
                .collect();
            if matching.is_empty() {
                None
            } else {
                Some(ShNavShortcutSection {
                    title: sec.title,
                    items: matching,
                })
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_and_filter() {
        let all = sh_nav_shortcuts_all_sections();
        assert_eq!(all.len(), 13);
        let filtered = sh_nav_shortcuts_filter(all.clone(), "safari".into());
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].title, "Browser");
        assert_eq!(filtered[0].items.len(), 1);

        let by_title = sh_nav_shortcuts_filter(all, "PR Workbench".into());
        assert_eq!(by_title.len(), 1);
        assert_eq!(by_title[0].items.len(), 2);
    }
}
