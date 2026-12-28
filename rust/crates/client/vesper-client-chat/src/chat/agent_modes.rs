//! The composer's agent mode: what the agent may do without asking, as one
//! ladder (Plan, Ask, Auto, Allow all). Plan only reads, wherever the chat
//! runs; Ask, Auto and Allow all are the chat's host tool approvals, which
//! apply only to turns on the person's machine (host or sandboxed host).

use super::execution_display::CcHostApprovalMode;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcAgentMode {
    Plan,
    Ask,
    Auto,
    AllowAll,
}

/// Every mode, in ladder order: the order the composer's menu lists them.
#[uniffi::export]
pub fn cc_agent_modes() -> Vec<CcAgentMode> {
    vec![
        CcAgentMode::Plan,
        CcAgentMode::Ask,
        CcAgentMode::Auto,
        CcAgentMode::AllowAll,
    ]
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcAgentModeMeta {
    /// The menu's name for it.
    pub label: String,
    /// The composer pill's name for it.
    pub short: String,
    pub hint: String,
    /// The banner above the draft while it's on; empty for none.
    pub banner: String,
    /// Why it can't be chosen where this chat runs; `None` when it can.
    pub unavailable: Option<String>,
    /// A lasting grant for the whole chat: the person confirms it first, and
    /// the keyboard shortcut never lands on it.
    pub confirm: bool,
}

/// The mode a chat's execution settings amount to. Plan wins over the
/// approval mode it leaves in place; a microVM chat's turns run without
/// asking, so they show as Ask (labelled Build) whatever the saved approval.
#[uniffi::export]
pub fn cc_agent_mode(
    plan_mode: bool,
    approval: CcHostApprovalMode,
    host_class: bool,
) -> CcAgentMode {
    if plan_mode {
        return CcAgentMode::Plan;
    }
    if !host_class {
        return CcAgentMode::Ask;
    }
    match approval {
        CcHostApprovalMode::Prompt => CcAgentMode::Ask,
        CcHostApprovalMode::Auto => CcAgentMode::Auto,
        CcHostApprovalMode::Yolo => CcAgentMode::AllowAll,
    }
}

const HOST_ONLY: &str = "Only for Host and Sandboxed chats. A microVM is already isolated.";

#[uniffi::export]
pub fn cc_agent_mode_meta(mode: CcAgentMode, host_class: bool) -> CcAgentModeMeta {
    let host_only = (!host_class).then(|| HOST_ONLY.to_owned());
    match mode {
        CcAgentMode::Plan => CcAgentModeMeta {
            label: "Plan".into(),
            short: "Plan".into(),
            hint: "Reads only. Nothing changes until you execute the plan.".into(),
            banner: "Plan mode: reads only. The repository, Knowledge and outside services stay untouched until you execute the plan.".into(),
            unavailable: None,
            confirm: false,
        },
        CcAgentMode::Ask if host_class => CcAgentModeMeta {
            label: "Ask before changes".into(),
            short: "Ask".into(),
            hint: "Asks before edits and commands on this machine.".into(),
            banner: String::new(),
            unavailable: None,
            confirm: false,
        },
        CcAgentMode::Ask => CcAgentModeMeta {
            label: "Build".into(),
            short: "Build".into(),
            hint: "Runs freely inside the isolated microVM.".into(),
            banner: String::new(),
            unavailable: None,
            confirm: false,
        },
        CcAgentMode::Auto => CcAgentModeMeta {
            label: "Auto".into(),
            short: "Auto".into(),
            hint: "An AI reviewer approves routine calls; risky ones still ask.".into(),
            banner: "Auto: an AI reviewer approves routine tool calls on this machine.".into(),
            unavailable: host_only,
            confirm: false,
        },
        CcAgentMode::AllowAll => CcAgentModeMeta {
            label: "Allow all".into(),
            short: "Allow all".into(),
            hint: "Every command runs without asking, for this whole chat.".into(),
            banner: "Allow all: commands run on this machine without asking, for this chat.".into(),
            unavailable: host_only,
            confirm: true,
        },
    }
}

/// The mode ⇧⇥ moves to: Plan → Ask → Auto → Plan (Plan ↔ Build in a
/// microVM). It never lands on Allow all, and leaves it for Plan.
#[uniffi::export]
pub fn cc_agent_mode_next(mode: CcAgentMode, host_class: bool) -> CcAgentMode {
    match mode {
        CcAgentMode::Plan => CcAgentMode::Ask,
        CcAgentMode::Ask if host_class => CcAgentMode::Auto,
        CcAgentMode::Ask | CcAgentMode::Auto | CcAgentMode::AllowAll => CcAgentMode::Plan,
    }
}

/// The chat execution update (`PUT /chats/{id}/execution`) that selects a mode.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcAgentModeUpdate {
    pub plan_mode: bool,
    /// `None` keeps the saved approval mode: Plan sits on top of it, and a
    /// microVM chat's Build leaves it for when the chat runs on host again.
    pub approval_mode: Option<String>,
}

#[uniffi::export]
pub fn cc_agent_mode_update(mode: CcAgentMode, host_class: bool) -> CcAgentModeUpdate {
    let approval = |m: &str| host_class.then(|| m.to_owned());
    match mode {
        CcAgentMode::Plan => CcAgentModeUpdate {
            plan_mode: true,
            approval_mode: None,
        },
        CcAgentMode::Ask => CcAgentModeUpdate {
            plan_mode: false,
            approval_mode: approval("prompt"),
        },
        CcAgentMode::Auto => CcAgentModeUpdate {
            plan_mode: false,
            approval_mode: approval("auto"),
        },
        CcAgentMode::AllowAll => CcAgentModeUpdate {
            plan_mode: false,
            approval_mode: approval("yolo"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use CcAgentMode::{AllowAll, Ask, Auto, Plan};
    use CcHostApprovalMode::{Prompt, Yolo};

    #[test]
    fn plan_wins_and_a_microvm_chat_shows_build() {
        assert_eq!(cc_agent_mode(true, Yolo, true), Plan);
        assert_eq!(cc_agent_mode(false, Yolo, true), AllowAll);
        assert_eq!(cc_agent_mode(false, CcHostApprovalMode::Auto, true), Auto);
        assert_eq!(cc_agent_mode(false, Prompt, true), Ask);
        assert_eq!(cc_agent_mode(false, Yolo, false), Ask);
        assert_eq!(cc_agent_mode_meta(Ask, false).short, "Build");
        assert_eq!(cc_agent_mode_meta(Ask, true).short, "Ask");
    }

    #[test]
    fn the_shortcut_never_lands_on_allow_all() {
        for host in [true, false] {
            let mut mode = Plan;
            for _ in 0..8 {
                mode = cc_agent_mode_next(mode, host);
                assert_ne!(mode, AllowAll);
                assert!(cc_agent_mode_meta(mode, host).unavailable.is_none());
            }
        }
        assert_eq!(cc_agent_mode_next(Ask, true), Auto);
        assert_eq!(cc_agent_mode_next(Ask, false), Plan);
        assert_eq!(cc_agent_mode_next(AllowAll, true), Plan);
    }

    #[test]
    fn approval_tiers_need_the_persons_machine_and_allow_all_a_confirmation() {
        for mode in cc_agent_modes() {
            let vm = cc_agent_mode_meta(mode, false);
            assert_eq!(
                vm.unavailable.is_some(),
                matches!(mode, Auto | AllowAll),
                "{mode:?}"
            );
            assert_eq!(cc_agent_mode_meta(mode, true).confirm, mode == AllowAll);
        }
    }

    #[test]
    fn updates_keep_the_saved_approval_under_plan_and_build() {
        assert_eq!(
            cc_agent_mode_update(Plan, true),
            CcAgentModeUpdate {
                plan_mode: true,
                approval_mode: None
            }
        );
        assert_eq!(cc_agent_mode_update(Ask, false).approval_mode, None);
        assert_eq!(
            cc_agent_mode_update(AllowAll, true)
                .approval_mode
                .as_deref(),
            Some("yolo")
        );
        assert!(!cc_agent_mode_update(Auto, true).plan_mode);
    }
}
