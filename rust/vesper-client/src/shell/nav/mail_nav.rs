//! Mail & Drafts sidebar navigator folder aggregation, icons, and command routing (`MailNav.swift`).

use std::collections::HashMap;

use super::command_input::ShNavCommandInput;

const NAV_ID: &str = "mail";
const COMPOSE_ACTION_ID: &str = "mail.compose";
const REFRESH_ACTION_ID: &str = "mail.refresh";
const SYNC_ACTION_ID: &str = "mail.sync";
const SETTINGS_ACTION_ID: &str = "mail.settings";
const MANAGE_ACCOUNTS_ACTION_ID: &str = "mail.accounts.manage";
const MAILBOX_PREFIX: &str = "mailbox:";
const ALL_DRAFTS_ITEM_ID: &str = "drafts:all";
const DRAFT_STATUS_PREFIX: &str = "drafts:";
const ACCOUNT_ITEM_ID: &str = "mail.account";
const ALL_ACCOUNTS_ITEM_ID: &str = "account:all";
const ACCOUNT_PREFIX: &str = "account:";
const RADAR_ITEM_ID: &str = "triage:radar";
const NEWSLETTERS_ITEM_ID: &str = "triage:newsletters";
const SCREENER_ITEM_ID: &str = "triage:screener";

/// Folder name + unseen count entry for aggregation.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavMailFolderAgg {
    pub name: String,
    pub unseen: i64,
}

/// Routed action for `MailNav.action(for:)`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShNavMailAction {
    Compose,
    Refresh,
    SyncNow,
    OpenSettings,
    SelectAccount { id: Option<String> },
    ManageAccounts,
    SelectMailbox { folder: String },
    SelectRadar,
    SelectNewsletters,
    SelectScreener,
    SelectDrafts { status: Option<String> },
}

/// Aggregates unseen counts case-insensitively by folder name, falling back to default folders when empty.
#[uniffi::export]
pub fn sh_nav_mail_aggregate_folders(folders: Vec<ShNavMailFolderAgg>) -> Vec<ShNavMailFolderAgg> {
    let mut agg_list: Vec<ShNavMailFolderAgg> = Vec::new();
    let mut agg_index: HashMap<String, usize> = HashMap::new();
    for folder in folders {
        let trimmed = folder.name.trim();
        if trimmed.is_empty() {
            continue;
        }
        let key = trimmed.to_lowercase();
        if let Some(&idx) = agg_index.get(&key) {
            agg_list[idx].unseen += folder.unseen;
        } else {
            agg_index.insert(key, agg_list.len());
            agg_list.push(ShNavMailFolderAgg {
                name: trimmed.to_string(),
                unseen: folder.unseen,
            });
        }
    }
    if agg_list.is_empty() {
        return vec![
            ShNavMailFolderAgg {
                name: "INBOX".into(),
                unseen: 0,
            },
            ShNavMailFolderAgg {
                name: "Sent".into(),
                unseen: 0,
            },
            ShNavMailFolderAgg {
                name: "Drafts".into(),
                unseen: 0,
            },
            ShNavMailFolderAgg {
                name: "Archive".into(),
                unseen: 0,
            },
        ];
    }
    agg_list
}

/// Icon name for a mail folder.
#[uniffi::export]
pub fn sh_nav_mail_mailbox_icon(folder: String) -> String {
    match folder.to_lowercase().as_str() {
        "inbox" => "inbox",
        "drafts" => "doc",
        "sent" | "sent messages" | "sent mail" => "send",
        "trash" | "deleted" | "deleted messages" => "trash",
        "newsletters" => "bookmark",
        _ => "folder",
    }
    .to_string()
}

/// Icon name for a `MailDraftStatus` raw value.
#[uniffi::export]
pub fn sh_nav_mail_draft_status_icon(status: String) -> String {
    match status.as_str() {
        "pending_approval" => "clock",
        "saved_to_imap" => "doc",
        "sent" => "send",
        "rejected" => "x",
        _ => "doc",
    }
    .to_string()
}

/// Routes a `NativeCommand` for `MailNav`.
#[uniffi::export]
pub fn sh_nav_mail_route_command(cmd: ShNavCommandInput) -> Option<ShNavMailAction> {
    if cmd.nav_id != NAV_ID {
        return None;
    }
    match cmd.kind.as_str() {
        "navAction" => match cmd.target_id.as_str() {
            COMPOSE_ACTION_ID => Some(ShNavMailAction::Compose),
            REFRESH_ACTION_ID => Some(ShNavMailAction::Refresh),
            SYNC_ACTION_ID => Some(ShNavMailAction::SyncNow),
            SETTINGS_ACTION_ID => Some(ShNavMailAction::OpenSettings),
            MANAGE_ACCOUNTS_ACTION_ID => Some(ShNavMailAction::ManageAccounts),
            _ => None,
        },
        "navActivate" => {
            let item = cmd.target_id;
            if item == ACCOUNT_ITEM_ID {
                return Some(ShNavMailAction::OpenSettings);
            }
            if item == ALL_ACCOUNTS_ITEM_ID {
                return Some(ShNavMailAction::SelectAccount { id: None });
            }
            if let Some(id) = item.strip_prefix(ACCOUNT_PREFIX) {
                return Some(ShNavMailAction::SelectAccount {
                    id: Some(id.to_string()),
                });
            }
            if item == RADAR_ITEM_ID {
                return Some(ShNavMailAction::SelectRadar);
            }
            if item == NEWSLETTERS_ITEM_ID {
                return Some(ShNavMailAction::SelectNewsletters);
            }
            if item == SCREENER_ITEM_ID {
                return Some(ShNavMailAction::SelectScreener);
            }
            if item == ALL_DRAFTS_ITEM_ID {
                return Some(ShNavMailAction::SelectDrafts { status: None });
            }
            if let Some(folder) = item.strip_prefix(MAILBOX_PREFIX) {
                return Some(ShNavMailAction::SelectMailbox {
                    folder: folder.to_string(),
                });
            }
            if let Some(raw) = item.strip_prefix(DRAFT_STATUS_PREFIX) {
                return Some(ShNavMailAction::SelectDrafts {
                    status: Some(raw.to_string()),
                });
            }
            None
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mail_folders_icons_and_routing() {
        let agg = sh_nav_mail_aggregate_folders(vec![
            ShNavMailFolderAgg {
                name: "INBOX".into(),
                unseen: 2,
            },
            ShNavMailFolderAgg {
                name: "inbox".into(),
                unseen: 3,
            },
        ]);
        assert_eq!(agg.len(), 1);
        assert_eq!(agg[0].unseen, 5);
        assert_eq!(sh_nav_mail_mailbox_icon("Sent Mail".into()), "send");
        assert_eq!(
            sh_nav_mail_route_command(ShNavCommandInput {
                kind: "navActivate".into(),
                nav_id: "mail".into(),
                target_id: "mailbox:INBOX".into(),
                value: None,
                menu_item_id: None,
                new_tab: false,
            }),
            Some(ShNavMailAction::SelectMailbox {
                folder: "INBOX".into()
            })
        );
    }
}
