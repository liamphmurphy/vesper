//! Per-chat execution backends (microVM vs. the person's own machine): transcript marker
//! classification, host machine names, the chat header pill and backend menu
//! (`ChatExecutionDisplay.swift`).

/// The name a host node without one (the `vesper app` loopback node) goes by.
pub const THIS_MAC: &str = "This Mac";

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

/// Parses the API's `ExecutionBackend` ("host" / "contained"; anything else is microVM).
#[uniffi::export]
pub fn cc_chat_exec_backend(raw: String) -> CcChatExecBackend {
    match raw.as_str() {
        "host" => CcChatExecBackend::Host,
        "contained" => CcChatExecBackend::Contained,
        _ => CcChatExecBackend::Microvm,
    }
}

/// How host and contained tool calls are approved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcHostApprovalMode {
    Prompt,
    Auto,
    Yolo,
}

/// Parses the API's `HostApprovalMode` ("auto" / "yolo"; anything else is prompt).
#[uniffi::export]
pub fn cc_host_approval_mode(raw: String) -> CcHostApprovalMode {
    match raw.trim().to_ascii_lowercase().as_str() {
        "auto" => CcHostApprovalMode::Auto,
        "yolo" => CcHostApprovalMode::Yolo,
        _ => CcHostApprovalMode::Prompt,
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
    /// Host tool calls run without asking (approval mode `yolo`).
    pub allow_all: bool,
    /// Explicit host approval mode (`prompt`, `auto`, `yolo`); overrides `allow_all` when set.
    #[uniffi(default = None)]
    pub approval_mode: Option<CcHostApprovalMode>,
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
    let contained = input.backend == CcChatExecBackend::Contained;
    let kind = if contained { "Sandboxed" } else { "Host" };
    let mut label = input.host_node_name.as_deref().map_or_else(
        || kind.to_owned(),
        |n| format!("{kind} · {}", node_name(Some(n))),
    );
    let mode = input.approval_mode.unwrap_or(if input.allow_all {
        CcHostApprovalMode::Yolo
    } else {
        CcHostApprovalMode::Prompt
    });
    match mode {
        CcHostApprovalMode::Yolo => label.push_str(" · Allow all"),
        CcHostApprovalMode::Auto => label.push_str(" · Auto"),
        CcHostApprovalMode::Prompt => {}
    }
    CcChatExecPill {
        label,
        is_host: true,
        is_contained: contained,
        locked: false,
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

/// How a risk flag chip is coloured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcRiskTone {
    /// Green: nothing changes.
    Calm,
    /// Amber: worth a look.
    Caution,
    /// Red: loses data.
    Danger,
}

/// One of Vesper's own risk flags on a host approval card.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcRiskFlag {
    pub label: String,
    pub tone: CcRiskTone,
}

/// The chips for an approval's `risk_flags`, in the server's order;
/// unknown flags are skipped.
#[uniffi::export]
pub fn cc_host_risk_flags(raw: Vec<String>) -> Vec<CcRiskFlag> {
    raw.iter()
        .filter_map(|f| {
            let (label, tone) = match f.as_str() {
                "reads_only" => ("Only reads", CcRiskTone::Calm),
                "needs_admin" => ("Needs admin", CcRiskTone::Caution),
                "deletes_files" => ("Deletes files", CcRiskTone::Danger),
                "outside_project" => ("Outside the project", CcRiskTone::Caution),
                "irreversible" => ("Can\u{2019}t be undone", CcRiskTone::Danger),
                "network" => ("Uses the network", CcRiskTone::Caution),
                _ => return None,
            };
            Some(CcRiskFlag {
                label: label.to_owned(),
                tone,
            })
        })
        .collect()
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
            allow_all: false,
            approval_mode: None,
        }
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
    fn pill_follows_backend_override_and_lock() {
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

        i.locked = true;
        assert!(cc_chat_exec_pill(i.clone()).locked);

        i.locked = false;
        i.backend = CcChatExecBackend::Host;
        i.has_override = true;
        i.host_node_name = Some("This Mac".into());
        let pill = cc_chat_exec_pill(i.clone());
        assert_eq!(pill.label, "Host · This Mac");
        assert!(pill.is_host);

        i.allow_all = true;
        assert_eq!(
            cc_chat_exec_pill(i.clone()).label,
            "Host · This Mac · Allow all"
        );
        i.approval_mode = Some(CcHostApprovalMode::Auto);
        assert_eq!(cc_chat_exec_pill(i.clone()).label, "Host · This Mac · Auto");
        i.approval_mode = None;
        i.host_node_name = None;
        assert_eq!(cc_chat_exec_pill(i.clone()).label, "Host · Allow all");
        i.allow_all = false;
        assert_eq!(cc_chat_exec_pill(i.clone()).label, "Host");
        i.backend = CcChatExecBackend::Microvm;
        i.allow_all = true;
        assert_eq!(
            cc_chat_exec_pill(i).label,
            "microVM",
            "microVM never asks anyway"
        );
    }

    #[test]
    fn contained_pill_and_labels() {
        let mut i = input();
        i.backend = CcChatExecBackend::Contained;
        i.host_node_name = Some("Studio".into());
        let pill = cc_chat_exec_pill(i.clone());
        assert_eq!(pill.label, "Sandboxed · Studio");
        assert!(pill.is_host && pill.is_contained);
        i.host_node_name = None;
        assert_eq!(cc_chat_exec_pill(i.clone()).label, "Sandboxed");
        let l = cc_chat_exec_host_labels(None, None);
        assert_eq!(
            l.contained_proposal_title,
            "Switch this chat to run sandboxed on your Mac?"
        );
        let l = cc_chat_exec_host_labels(Some("Studio".into()), None);
        assert_eq!(l.run_contained_button, "Run sandboxed on Studio");
    }

    #[test]
    fn backend_parses_the_api_value() {
        assert_eq!(cc_chat_exec_backend("host".into()), CcChatExecBackend::Host);
        assert_eq!(
            cc_chat_exec_backend("contained".into()),
            CcChatExecBackend::Contained
        );
        assert_eq!(
            cc_chat_exec_backend("microvm".into()),
            CcChatExecBackend::Microvm
        );
        assert_eq!(
            cc_chat_exec_backend("later".into()),
            CcChatExecBackend::Microvm
        );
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
    fn risk_flags_map_known_flags_only() {
        use CcRiskTone::*;
        let flags = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            cc_host_risk_flags(flags(&["reads_only", "deletes_files", "bogus", "network"])),
            vec![
                CcRiskFlag {
                    label: "Only reads".into(),
                    tone: Calm
                },
                CcRiskFlag {
                    label: "Deletes files".into(),
                    tone: Danger
                },
                CcRiskFlag {
                    label: "Uses the network".into(),
                    tone: Caution
                },
            ]
        );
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
