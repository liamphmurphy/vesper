//! Per-chat execution backends (microVM vs. the person's own machine): transcript marker
//! classification, host machine names, the chat header pill and backend menu
//! (`ChatExecutionDisplay.swift`).

/// The name a host node without one (the `vesper app` loopback node) goes by.
pub const THIS_MAC: &str = "This Mac";

/// How a server-written execution system message is drawn: amber host chip, or neutral.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum CcChatExecMarkerKind {
    Host,
    Contained,
    Microvm,
    Refused,
}

/// The system-message prefixes the server writes as execution markers
/// (`vesper_runner::execution::marker_*`).
const MARKER_PREFIXES: &[(&str, CcChatExecMarkerKind)] = &[
    (
        "Switched to sandboxed host",
        CcChatExecMarkerKind::Contained,
    ),
    ("Switched to host", CcChatExecMarkerKind::Host),
    ("Switched to microVM", CcChatExecMarkerKind::Microvm),
    ("Following the Space default", CcChatExecMarkerKind::Microvm),
    ("Host request refused", CcChatExecMarkerKind::Refused),
    ("Ran in microVM instead", CcChatExecMarkerKind::Microvm),
];

/// The marker a system message is, if it is one.
#[uniffi::export]
pub fn cc_chat_exec_marker(body: String) -> Option<CcChatExecMarkerKind> {
    let text = body.trim();
    MARKER_PREFIXES
        .iter()
        .find(|(prefix, _)| text.starts_with(prefix))
        .map(|(_, kind)| *kind)
}

/// Labels naming a host machine (absent or unnamed: "This Mac").
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatExecHostLabels {
    pub node_name: String,
    pub is_this_mac: bool,
    /// "Run on this Mac" / "Run on Studio".
    pub run_button: String,
    /// The persona's proposal card title.
    pub proposal_title: String,
    /// A live host tool approval's title.
    pub live_approval_title: String,
    /// "Run sandboxed on this Mac" / "Run sandboxed on Studio".
    pub run_contained_button: String,
    /// The proposal card title for a persona proposing the sandboxed host.
    pub contained_proposal_title: String,
}

fn node_name(name: Option<&str>) -> String {
    match name.map(str::trim) {
        Some(n) if !n.is_empty() => n.to_owned(),
        _ => THIS_MAC.to_owned(),
    }
}

#[uniffi::export]
pub fn cc_chat_exec_host_labels(
    node_name: Option<String>,
    persona: Option<String>,
) -> CcChatExecHostLabels {
    let name = self::node_name(node_name.as_deref());
    let is_this_mac = name == THIS_MAC;
    let target = if is_this_mac {
        "your Mac".to_owned()
    } else {
        name.clone()
    };
    let persona = persona.unwrap_or_else(|| "the assistant".to_owned());
    CcChatExecHostLabels {
        run_button: if is_this_mac {
            "Run on this Mac".to_owned()
        } else {
            format!("Run on {name}")
        },
        run_contained_button: if is_this_mac {
            "Run sandboxed on this Mac".to_owned()
        } else {
            format!("Run sandboxed on {name}")
        },
        contained_proposal_title: format!("Switch this chat to run sandboxed on {target}?"),
        proposal_title: format!("Switch this chat to run on {target}?"),
        live_approval_title: format!("Allow {persona} to run this on {target}?"),
        node_name: name,
        is_this_mac,
    }
}

/// Where a chat's turns run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcChatExecBackend {
    Microvm,
    Host,
    /// The host node, inside a kernel sandbox ("Sandboxed host").
    Contained,
}

impl CcChatExecBackend {
    fn is_host_class(self) -> bool {
        self != Self::Microvm
    }
}

/// A chat's execution settings, as the header reads them.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatExecInput {
    /// Where the next person-started turn runs.
    pub backend: CcChatExecBackend,
    /// The chat overrides its Space default.
    pub has_override: bool,
    pub space_default: CcChatExecBackend,
    pub locked: bool,
    /// The chosen host machine's name; absent: any online machine.
    pub host_node_name: Option<String>,
    /// Labels of the chat's "allow in this chat" tool allowances.
    pub host_allow_labels: Vec<String>,
}

/// The header pill for where the next turn runs.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatExecPill {
    pub label: String,
    /// Host-class: host or sandboxed host.
    pub is_host: bool,
    pub is_contained: bool,
    pub locked: bool,
}

/// The header's backend menu.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatExecMenuState {
    pub microvm_subtitle: String,
    pub host_title: String,
    pub host_enabled: bool,
    /// Caption under the disabled host item, e.g. "Work never allows host".
    pub host_disabled_caption: Option<String>,
    pub host_checked: bool,
    /// "Run sandboxed on this Mac" / "Run sandboxed on {name}".
    pub contained_title: String,
    pub contained_enabled: bool,
    pub contained_disabled_caption: Option<String>,
    pub contained_checked: bool,
    pub shows_use_space_default: bool,
    pub use_space_default_title: String,
    pub shows_why_locked: bool,
    /// Show the "Allowed in this chat" section (chat on host, or allowances remain).
    pub shows_allows: bool,
    pub allows_title: String,
    pub allows: Vec<CcChatExecAllowRow>,
    /// Notes under the allowances.
    pub allow_notes: Vec<String>,
    pub shows_remove_all: bool,
    pub remove_all_title: String,
}

/// One allowance row in the header menu.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatExecAllowRow {
    /// The label to send back in `remove_host_tool_allows`.
    pub label: String,
    /// e.g. "Remove “npm test”".
    pub remove_title: String,
}

#[uniffi::export]
pub fn cc_chat_exec_pill(input: CcChatExecInput) -> CcChatExecPill {
    if !input.backend.is_host_class() {
        return CcChatExecPill {
            label: "microVM".to_owned(),
            is_host: false,
            is_contained: false,
            locked: input.locked,
        };
    }
    if input.backend == CcChatExecBackend::Contained {
        return CcChatExecPill {
            label: input.host_node_name.as_deref().map_or_else(
                || "Sandboxed".to_owned(),
                |n| format!("Sandboxed · {}", node_name(Some(n))),
            ),
            is_host: true,
            is_contained: true,
            locked: false,
        };
    }
    CcChatExecPill {
        label: input.host_node_name.as_deref().map_or_else(
            || "Host".to_owned(),
            |n| format!("Host · {}", node_name(Some(n))),
        ),
        is_host: true,
        is_contained: false,
        locked: false,
    }
}

#[uniffi::export]
pub fn cc_chat_exec_menu_state(input: CcChatExecInput, space_name: String) -> CcChatExecMenuState {
    let labels = cc_chat_exec_host_labels(input.host_node_name.clone(), None);
    let follows_default = !input.has_override && !input.space_default.is_host_class();
    CcChatExecMenuState {
        microvm_subtitle: if input.locked {
            "Isolated VM · required here"
        } else if follows_default {
            "Isolated VM · Space default"
        } else {
            "Isolated VM"
        }
        .to_owned(),
        host_title: format!(
            "Host · {}",
            input
                .host_node_name
                .as_deref()
                .map_or_else(|| "any online machine".to_owned(), |n| node_name(Some(n)))
        ),
        host_enabled: !input.locked,
        host_disabled_caption: input
            .locked
            .then(|| format!("{space_name} never allows host")),
        host_checked: input.backend == CcChatExecBackend::Host,
        contained_title: labels.run_contained_button,
        contained_enabled: !input.locked,
        contained_disabled_caption: input
            .locked
            .then(|| format!("{space_name} never allows host")),
        contained_checked: input.backend == CcChatExecBackend::Contained,
        shows_use_space_default: input.has_override && !input.locked,
        use_space_default_title: format!(
            "Use Space default ({})",
            match input.space_default {
                CcChatExecBackend::Host => "Host",
                CcChatExecBackend::Contained => "Sandboxed host",
                CcChatExecBackend::Microvm => "microVM",
            }
        ),
        shows_why_locked: input.locked,
        shows_allows: input.backend.is_host_class() || !input.host_allow_labels.is_empty(),
        allows_title: "Allowed in this chat".to_owned(),
        allows: input
            .host_allow_labels
            .iter()
            .map(|l| CcChatExecAllowRow {
                label: l.clone(),
                remove_title: format!("Remove \u{201c}{l}\u{201d}"),
            })
            .collect(),
        allow_notes: vec![
            "Installs and sudo always ask.".to_owned(),
            "Chained commands (&&, |, ;) always ask.".to_owned(),
        ],
        shows_remove_all: !input.host_allow_labels.is_empty(),
        remove_all_title: "Remove all".to_owned(),
    }
}

/// The kind of a host approval that needs special handling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcHostCommandKind {
    Ordinary,
    Install,
    Sudo,
}

/// Parses the API's `command_kind` ("install" / "sudo"; anything else is ordinary).
#[uniffi::export]
pub fn cc_host_command_kind(raw: Option<String>) -> CcHostCommandKind {
    match raw.as_deref() {
        Some("install") => CcHostCommandKind::Install,
        Some("sudo") => CcHostCommandKind::Sudo,
        _ => CcHostCommandKind::Ordinary,
    }
}

/// Everything a pending host approval card says.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcHostApprovalCard {
    pub kind: CcHostCommandKind,
    pub title: String,
    pub subtitle: Option<String>,
    /// Capsule next to the title, e.g. "INSTALLS SOFTWARE".
    pub badge: Option<String>,
    pub note_title: Option<String>,
    pub note_body: Option<String>,
    pub deny_title: String,
    pub allow_once_title: String,
    /// Sudo only: copies the command and opens Terminal.
    pub open_terminal_title: Option<String>,
    /// Ordinary commands with an allowance label only.
    pub allow_in_chat_title: Option<String>,
    pub allow_in_chat_hint: Option<String>,
    pub footer: Option<String>,
    pub copy_title: String,
}

#[uniffi::export]
pub fn cc_host_approval_card(
    kind: CcHostCommandKind,
    persona: String,
    allow_label: Option<String>,
) -> CcHostApprovalCard {
    let mut c = CcHostApprovalCard {
        kind,
        title: format!("Allow {persona} to run this on your Mac?"),
        subtitle: None,
        badge: None,
        note_title: None,
        note_body: None,
        deny_title: "Deny".to_owned(),
        allow_once_title: "Allow once".to_owned(),
        open_terminal_title: None,
        allow_in_chat_title: None,
        allow_in_chat_hint: None,
        footer: None,
        copy_title: "Copy".to_owned(),
    };
    match kind {
        CcHostCommandKind::Ordinary => {
            if let Some(l) = allow_label.filter(|l| !l.trim().is_empty()) {
                c.allow_in_chat_title = Some(format!("Allow \u{201c}{l}\u{201d} in this chat"));
                c.allow_in_chat_hint = Some(format!(
                    "\u{201c}Allow in this chat\u{201d} covers plain \u{201c}{l} \u{2026}\u{201d} commands only."
                ));
            }
        }
        CcHostCommandKind::Install => {
            c.title = format!("Allow {persona} to install software on your Mac?");
            c.badge = Some("INSTALLS SOFTWARE".to_owned());
            c.note_title = Some("This stays on your Mac after the chat ends.".to_owned());
            c.note_body = Some(
                "Unlike a microVM, nothing is thrown away: every app on this Mac can use it."
                    .to_owned(),
            );
            c.footer = Some(
                "Installs always ask: there\u{2019}s no \u{201c}allow in this chat\u{201d} for them."
                    .to_owned(),
            );
        }
        CcHostCommandKind::Sudo => {
            c.title = "This needs your admin password. Run it yourself?".to_owned();
            c.subtitle = Some(format!("{persona} is paused until you choose"));
            c.badge = Some("NEEDS SUDO".to_owned());
            c.note_body = Some(format!(
                "Vesper never types passwords, so it can\u{2019}t run this. Paste it into Terminal yourself, then tell {persona} you\u{2019}re done."
            ));
            c.footer = Some("Asks even in YOLO mode.".to_owned());
            c.deny_title = "Skip".to_owned();
            c.open_terminal_title = Some("Open Terminal".to_owned());
            c.allow_once_title = "I\u{2019}ve run it".to_owned();
        }
    }
    c
}

/// A resolved install/sudo approval, shown as one compact row.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcHostResolvedRow {
    pub badge: Option<String>,
    pub lead: String,
    pub command: String,
    pub trailing: String,
}

const RESOLVED_COMMAND_MAX: usize = 48;

fn truncate_command(command: &str) -> String {
    let one_line = command.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() <= RESOLVED_COMMAND_MAX {
        return one_line;
    }
    let head: String = one_line.chars().take(RESOLVED_COMMAND_MAX).collect();
    format!("{}\u{2026}", head.trim_end())
}

/// `state` is the approval state ("approved" / "denied" / …). Absent: keep the standard card.
#[uniffi::export]
pub fn cc_host_approval_resolved_row(
    kind: CcHostCommandKind,
    state: String,
    persona: String,
    command: String,
) -> Option<CcHostResolvedRow> {
    match (kind, state.as_str()) {
        (CcHostCommandKind::Install, "approved") => Some(CcHostResolvedRow {
            badge: Some("INSTALL".to_owned()),
            lead: "Installed on your Mac".to_owned(),
            command,
            trailing: "You allowed once".to_owned(),
        }),
        (CcHostCommandKind::Sudo, "approved") => Some(CcHostResolvedRow {
            badge: None,
            lead: "\u{2713} You ran".to_owned(),
            command: truncate_command(&command),
            trailing: format!("{persona} continued"),
        }),
        (CcHostCommandKind::Sudo, "denied") => Some(CcHostResolvedRow {
            badge: None,
            lead: "You skipped".to_owned(),
            command: truncate_command(&command),
            trailing: format!("{persona} was told to work without it"),
        }),
        _ => None,
    }
}

/// The shell command in an approval's `action_detail` JSON, for shell tools only.
#[uniffi::export]
pub fn cc_host_approval_shell_command(action_detail_json: String) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(&action_detail_json).ok()?;
    let tool = v.get("tool_name")?.as_str()?;
    if !matches!(tool, "Bash" | "shell" | "exec_command" | "shell_command") {
        return None;
    }
    let input = v.get("tool_input")?;
    ["command", "cmd"]
        .iter()
        .find_map(|k| input.get(k).and_then(|c| c.as_str()))
        .map(str::to_owned)
        .filter(|c| !c.trim().is_empty())
}

/// Whether a message's run ran on host (gets the HOST badge).
#[uniffi::export]
pub fn cc_chat_exec_is_host_run(run_id: Option<String>, host_run_ids: Vec<String>) -> bool {
    match run_id.as_deref().map(str::trim) {
        Some(id) if !id.is_empty() => host_run_ids.iter().any(|h| h.eq_ignore_ascii_case(id)),
        _ => false,
    }
}

/// Whether a message's run ran in the sandboxed host (gets the SANDBOXED badge).
#[uniffi::export]
pub fn cc_chat_exec_is_contained_run(
    run_id: Option<String>,
    contained_run_ids: Vec<String>,
) -> bool {
    cc_chat_exec_is_host_run(run_id, contained_run_ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input() -> CcChatExecInput {
        CcChatExecInput {
            backend: CcChatExecBackend::Microvm,
            has_override: false,
            space_default: CcChatExecBackend::Microvm,
            locked: false,
            host_node_name: None,
            host_allow_labels: vec![],
        }
    }

    #[test]
    fn markers_match_server_prefixes_only_at_the_start() {
        use CcChatExecMarkerKind::*;
        let m = |s: &str| cc_chat_exec_marker(s.to_owned());
        assert_eq!(m("Switched to host · This Mac"), Some(Host));
        assert_eq!(m("  Switched to microVM"), Some(Microvm));
        assert_eq!(m("Following the Space default (microVM)"), Some(Microvm));
        assert_eq!(m("Host request refused · Space is locked"), Some(Refused));
        assert_eq!(m("Ran in microVM instead · Mac offline"), Some(Microvm));
        assert_eq!(
            m("Switched to sandboxed host · This Mac · approved by you"),
            Some(Contained)
        );
        assert_eq!(m("Run cancelled"), None);
        assert_eq!(m("Handoff: Switched to host"), None);
    }

    #[test]
    fn host_labels_name_this_mac_or_the_machine() {
        let mac = cc_chat_exec_host_labels(None, Some("Ada".into()));
        assert_eq!(mac.node_name, THIS_MAC);
        assert!(mac.is_this_mac);
        assert_eq!(mac.run_button, "Run on this Mac");
        assert_eq!(mac.proposal_title, "Switch this chat to run on your Mac?");
        assert_eq!(
            mac.live_approval_title,
            "Allow Ada to run this on your Mac?"
        );
        let blank = cc_chat_exec_host_labels(Some("  ".into()), None);
        assert_eq!(blank.node_name, THIS_MAC);
        assert_eq!(
            blank.live_approval_title,
            "Allow the assistant to run this on your Mac?"
        );
        let studio = cc_chat_exec_host_labels(Some("Studio".into()), None);
        assert!(!studio.is_this_mac);
        assert_eq!(studio.run_button, "Run on Studio");
        assert_eq!(studio.proposal_title, "Switch this chat to run on Studio?");
    }

    #[test]
    fn pill_and_menu_follow_backend_override_and_lock() {
        let mut i = input();
        assert_eq!(
            cc_chat_exec_pill(i.clone()),
            CcChatExecPill {
                label: "microVM".into(),
                is_host: false,
                is_contained: false,
                locked: false
            }
        );
        let menu = cc_chat_exec_menu_state(i.clone(), "Work".into());
        assert_eq!(menu.microvm_subtitle, "Isolated VM · Space default");
        assert_eq!(menu.host_title, "Host · any online machine");
        assert!(menu.host_enabled && !menu.shows_use_space_default && !menu.host_checked);

        i.locked = true;
        assert!(cc_chat_exec_pill(i.clone()).locked);
        let menu = cc_chat_exec_menu_state(i.clone(), "Work".into());
        assert!(!menu.host_enabled && menu.shows_why_locked);
        assert_eq!(
            menu.host_disabled_caption.as_deref(),
            Some("Work never allows host")
        );
        assert_eq!(menu.microvm_subtitle, "Isolated VM · required here");

        i.locked = false;
        i.backend = CcChatExecBackend::Host;
        i.has_override = true;
        i.host_node_name = Some("This Mac".into());
        let pill = cc_chat_exec_pill(i.clone());
        assert_eq!(pill.label, "Host · This Mac");
        assert!(pill.is_host);
        let menu = cc_chat_exec_menu_state(i.clone(), "Work".into());
        assert!(menu.host_checked && menu.shows_use_space_default);
        assert_eq!(menu.use_space_default_title, "Use Space default (microVM)");
        assert_eq!(menu.microvm_subtitle, "Isolated VM");

        i.host_node_name = None;
        assert_eq!(cc_chat_exec_pill(i).label, "Host");
    }

    #[test]
    fn contained_pill_menu_and_labels() {
        let mut i = input();
        i.backend = CcChatExecBackend::Contained;
        i.host_node_name = Some("Studio".into());
        let pill = cc_chat_exec_pill(i.clone());
        assert_eq!(pill.label, "Sandboxed · Studio");
        assert!(pill.is_host && pill.is_contained);
        i.host_node_name = None;
        assert_eq!(cc_chat_exec_pill(i.clone()).label, "Sandboxed");
        let m = cc_chat_exec_menu_state(i.clone(), "Work".into());
        assert!(m.contained_checked && !m.host_checked && m.shows_allows);
        assert_eq!(m.contained_title, "Run sandboxed on this Mac");
        i.space_default = CcChatExecBackend::Contained;
        i.has_override = true;
        let m = cc_chat_exec_menu_state(i.clone(), "Work".into());
        assert_eq!(
            m.use_space_default_title,
            "Use Space default (Sandboxed host)"
        );
        i.locked = true;
        let m = cc_chat_exec_menu_state(i, "Work".into());
        assert!(!m.contained_enabled);
        assert_eq!(
            m.contained_disabled_caption.as_deref(),
            Some("Work never allows host")
        );
        let l = cc_chat_exec_host_labels(None, None);
        assert_eq!(
            l.contained_proposal_title,
            "Switch this chat to run sandboxed on your Mac?"
        );
        let l = cc_chat_exec_host_labels(Some("Studio".into()), None);
        assert_eq!(l.run_contained_button, "Run sandboxed on Studio");
        assert!(cc_chat_exec_is_contained_run(
            Some("A".into()),
            vec!["a".into()]
        ));
    }

    #[test]
    fn host_runs_match_case_insensitively() {
        assert!(cc_chat_exec_is_host_run(
            Some("ABC".into()),
            vec!["abc".into()]
        ));
        assert!(!cc_chat_exec_is_host_run(None, vec!["abc".into()]));
        assert!(!cc_chat_exec_is_host_run(
            Some(String::new()),
            vec![String::new()]
        ));
    }

    #[test]
    fn menu_lists_allowances_and_notes() {
        let mut i = input();
        assert!(!cc_chat_exec_menu_state(i.clone(), "W".into()).shows_allows);
        i.backend = CcChatExecBackend::Host;
        let m = cc_chat_exec_menu_state(i.clone(), "W".into());
        assert!(m.shows_allows && m.allows.is_empty() && !m.shows_remove_all);
        assert_eq!(m.allow_notes[0], "Installs and sudo always ask.");
        assert_eq!(m.allow_notes[1], "Chained commands (&&, |, ;) always ask.");
        i.backend = CcChatExecBackend::Microvm;
        i.host_allow_labels = vec!["npm test".into()];
        let m = cc_chat_exec_menu_state(i, "W".into());
        assert!(m.shows_allows && m.shows_remove_all);
        assert_eq!(m.allows[0].label, "npm test");
        assert_eq!(m.allows[0].remove_title, "Remove \u{201c}npm test\u{201d}");
        assert_eq!(m.remove_all_title, "Remove all");
    }

    #[test]
    fn command_kind_parses() {
        assert_eq!(
            cc_host_command_kind(Some("install".into())),
            CcHostCommandKind::Install
        );
        assert_eq!(
            cc_host_command_kind(Some("sudo".into())),
            CcHostCommandKind::Sudo
        );
        assert_eq!(cc_host_command_kind(None), CcHostCommandKind::Ordinary);
        assert_eq!(
            cc_host_command_kind(Some("x".into())),
            CcHostCommandKind::Ordinary
        );
    }

    #[test]
    fn ordinary_card_offers_allow_in_chat_only_with_label() {
        let c = cc_host_approval_card(
            CcHostCommandKind::Ordinary,
            "Ada".into(),
            Some("npm test".into()),
        );
        assert_eq!(c.title, "Allow Ada to run this on your Mac?");
        assert_eq!(
            c.allow_in_chat_title.as_deref(),
            Some("Allow \u{201c}npm test\u{201d} in this chat")
        );
        assert_eq!(
            c.allow_in_chat_hint.as_deref(),
            Some(
                "\u{201c}Allow in this chat\u{201d} covers plain \u{201c}npm test \u{2026}\u{201d} commands only."
            )
        );
        assert_eq!(
            (c.deny_title.as_str(), c.allow_once_title.as_str()),
            ("Deny", "Allow once")
        );
        let c = cc_host_approval_card(CcHostCommandKind::Ordinary, "Ada".into(), None);
        assert!(
            c.allow_in_chat_title.is_none() && c.allow_in_chat_hint.is_none() && c.badge.is_none()
        );
        let c = cc_host_approval_card(CcHostCommandKind::Ordinary, "Ada".into(), Some("  ".into()));
        assert!(c.allow_in_chat_title.is_none());
    }

    #[test]
    fn install_card_never_offers_allow_in_chat() {
        let c = cc_host_approval_card(
            CcHostCommandKind::Install,
            "Ada".into(),
            Some("brew".into()),
        );
        assert_eq!(c.title, "Allow Ada to install software on your Mac?");
        assert_eq!(c.badge.as_deref(), Some("INSTALLS SOFTWARE"));
        assert_eq!(
            c.note_title.as_deref(),
            Some("This stays on your Mac after the chat ends.")
        );
        assert_eq!(
            c.note_body.as_deref(),
            Some("Unlike a microVM, nothing is thrown away: every app on this Mac can use it.")
        );
        assert_eq!(
            c.footer.as_deref(),
            Some(
                "Installs always ask: there\u{2019}s no \u{201c}allow in this chat\u{201d} for them."
            )
        );
        assert!(c.allow_in_chat_title.is_none() && c.open_terminal_title.is_none());
        assert_eq!(c.allow_once_title, "Allow once");
    }

    #[test]
    fn sudo_card_hands_off_to_terminal() {
        let c = cc_host_approval_card(CcHostCommandKind::Sudo, "Ada".into(), Some("x".into()));
        assert_eq!(c.title, "This needs your admin password. Run it yourself?");
        assert_eq!(
            c.subtitle.as_deref(),
            Some("Ada is paused until you choose")
        );
        assert_eq!(c.badge.as_deref(), Some("NEEDS SUDO"));
        assert_eq!(
            c.note_body.as_deref(),
            Some(
                "Vesper never types passwords, so it can\u{2019}t run this. Paste it into Terminal yourself, then tell Ada you\u{2019}re done."
            )
        );
        assert_eq!(c.footer.as_deref(), Some("Asks even in YOLO mode."));
        assert_eq!(c.deny_title, "Skip");
        assert_eq!(c.open_terminal_title.as_deref(), Some("Open Terminal"));
        assert_eq!(c.allow_once_title, "I\u{2019}ve run it");
        assert!(c.allow_in_chat_title.is_none());
    }

    #[test]
    fn resolved_rows() {
        use CcHostCommandKind::*;
        let r = |k, s: &str, c: &str| {
            cc_host_approval_resolved_row(k, s.into(), "Ada".into(), c.into())
        };
        let i = r(Install, "approved", "brew install jq").unwrap();
        assert_eq!(i.badge.as_deref(), Some("INSTALL"));
        assert_eq!(i.lead, "Installed on your Mac");
        assert_eq!(i.command, "brew install jq");
        assert_eq!(i.trailing, "You allowed once");
        let s = r(Sudo, "approved", "sudo rm x").unwrap();
        assert_eq!(
            (s.lead.as_str(), s.trailing.as_str()),
            ("\u{2713} You ran", "Ada continued")
        );
        let long = format!("sudo {}", "a".repeat(100));
        let s = r(Sudo, "approved", &long).unwrap();
        assert!(s.command.ends_with('\u{2026}') && s.command.chars().count() <= 49);
        let s = r(Sudo, "denied", "sudo x").unwrap();
        assert_eq!(s.lead, "You skipped");
        assert_eq!(s.trailing, "Ada was told to work without it");
        assert!(r(Install, "denied", "x").is_none());
        assert!(r(Install, "expired", "x").is_none());
        assert!(r(Ordinary, "approved", "x").is_none());
        assert!(r(Sudo, "expired", "x").is_none());
    }

    #[test]
    fn shell_command_comes_from_shell_tools_only() {
        let j = |s: &str| cc_host_approval_shell_command(s.to_owned());
        assert_eq!(
            j(r#"{"tool_name":"Bash","tool_input":{"command":"ls -la"}}"#).as_deref(),
            Some("ls -la")
        );
        assert_eq!(
            j(r#"{"tool_name":"exec_command","tool_input":{"cmd":"pwd"}}"#).as_deref(),
            Some("pwd")
        );
        assert_eq!(
            j(r#"{"tool_name":"Edit","tool_input":{"command":"x"}}"#),
            None
        );
        assert_eq!(j(r#"{"tool_name":"Bash","tool_input":{}}"#), None);
        assert_eq!(j("nope"), None);
    }
}
