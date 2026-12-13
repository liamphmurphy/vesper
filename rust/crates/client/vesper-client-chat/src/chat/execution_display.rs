//! Per-chat execution backends (microVM vs. the person's own machine): transcript marker
//! classification, host machine names, the chat header pill and backend menu
//! (`ChatExecutionDisplay.swift`).

/// The name a host node without one (the `vesper app` loopback node) goes by.
pub const THIS_MAC: &str = "This Mac";

/// How a server-written execution system message is drawn: amber host chip, or neutral.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum CcChatExecMarkerKind {
    Host,
    Microvm,
    Refused,
}

/// The system-message prefixes the server writes as execution markers
/// (`vesper_runner::execution::marker_*`).
const MARKER_PREFIXES: &[(&str, CcChatExecMarkerKind)] = &[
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
        proposal_title: format!("Switch this chat to run on {target}?"),
        live_approval_title: format!("Allow {persona} to run this on {target}?"),
        node_name: name,
        is_this_mac,
    }
}

/// A chat's execution settings, as the header reads them.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatExecInput {
    /// The next person-started turn runs on host.
    pub backend_host: bool,
    /// The chat overrides its Space default.
    pub has_override: bool,
    pub space_default_host: bool,
    pub locked: bool,
    /// The chosen host machine's name; absent: any online machine.
    pub host_node_name: Option<String>,
}

/// The header pill for where the next turn runs.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatExecPill {
    pub label: String,
    pub is_host: bool,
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
    pub shows_use_space_default: bool,
    pub use_space_default_title: String,
    pub shows_why_locked: bool,
}

#[uniffi::export]
pub fn cc_chat_exec_pill(input: CcChatExecInput) -> CcChatExecPill {
    if !input.backend_host {
        return CcChatExecPill {
            label: "microVM".to_owned(),
            is_host: false,
            locked: input.locked,
        };
    }
    CcChatExecPill {
        label: input.host_node_name.as_deref().map_or_else(
            || "Host".to_owned(),
            |n| format!("Host · {}", node_name(Some(n))),
        ),
        is_host: true,
        locked: false,
    }
}

#[uniffi::export]
pub fn cc_chat_exec_menu_state(input: CcChatExecInput, space_name: String) -> CcChatExecMenuState {
    let follows_default = !input.has_override && !input.space_default_host;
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
        host_checked: input.backend_host,
        shows_use_space_default: input.has_override && !input.locked,
        use_space_default_title: format!(
            "Use Space default ({})",
            if input.space_default_host {
                "Host"
            } else {
                "microVM"
            }
        ),
        shows_why_locked: input.locked,
    }
}

/// Whether a message's run ran on host (gets the HOST badge).
#[uniffi::export]
pub fn cc_chat_exec_is_host_run(run_id: Option<String>, host_run_ids: Vec<String>) -> bool {
    match run_id.as_deref().map(str::trim) {
        Some(id) if !id.is_empty() => host_run_ids.iter().any(|h| h.eq_ignore_ascii_case(id)),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input() -> CcChatExecInput {
        CcChatExecInput {
            backend_host: false,
            has_override: false,
            space_default_host: false,
            locked: false,
            host_node_name: None,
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
        i.backend_host = true;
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
}
