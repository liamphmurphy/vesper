//! Deterministic top-level state machine for `vesper-tui` (Atelier edition).

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use vesper_client_store::chat_stream::stream_store::{
    CsDeltaInput, CsMessageRef, CsRunEventPushInput, CsStreamStore,
};
use vesper_client_store::sse_monitors::sse::SeServerEvent;
use vesper_client_store::turn_activity::{TaRunEvent, TaTurnActivity, ta_fold_turn_activity};

use crate::api::{
    ChatMessageItem, ChatSummary, HARNESS_CHOICES, PersonaSummary, PushRequestSummary,
    RepositorySummary, SpaceSummary,
};
use crate::approvals::{ApprovalAction, ApprovalModal, extract_actionable_modal};
pub use vesper_client_chat::chat::composer_modes::CcChatSendMode as SendMode;
pub const RUNNING_MODES: [SendMode; 4] = [
    SendMode::Queue,
    SendMode::Steer,
    SendMode::Aside,
    SendMode::Interrupt,
];

use crate::composer::{Composer, ComposerAction, ComposerMode};
use crate::mouse::{ClickTarget, HitMap, ScrollZone};
use crate::picker::{PaletteCommand, PickerAction, PickerItem, PickerKind, PickerState};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionState {
    Connecting,
    Connected,
    Reconnecting,
    Disconnected,
}

impl ConnectionState {
    pub fn label(self) -> &'static str {
        match self {
            ConnectionState::Connecting => "connecting",
            ConnectionState::Connected => "online",
            ConnectionState::Reconnecting => "reconnecting",
            ConnectionState::Disconnected => "offline",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Composer,
    Transcript,
    Picker,
    Approval,
    Shortcuts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawerTab {
    Plan,
    Trace,
}

/// Side effects emitted by [`App`] so the state machine stays 100% deterministic and testable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppEffect {
    LoadChat {
        chat_id: String,
    },
    CreateChat {
        space_id: Option<String>,
        persona_id: Option<String>,
        harness: Option<String>,
        model: Option<String>,
        repository_url: Option<String>,
    },
    UpdateChatSettings {
        chat_id: String,
        persona_id: Option<String>,
        harness: Option<String>,
        model: Option<String>,
        repository_url: Option<String>,
    },
    SendMessage {
        chat_id: String,
        body_md: String,
    },
    MidTurn {
        chat_id: String,
        harness: Option<String>,
        mode: SendMode,
        text: String,
    },
    CancelRun {
        run_id: String,
    },
    ResolvePush {
        id: String,
        approve: bool,
    },
    ResolveLocalTool {
        request_id: String,
        decision: vesper_proto::runner_node::RunnerPolicyDecision,
    },
    StartWorkflow {
        chat_id: String,
        workflow_id: String,
        input: String,
    },
    YankToClipboard(String),
    NotifyBell(String),
    OpenExternalEditor,
    Quit,
}

pub struct App {
    pub profile_name: String,
    pub server_url: String,
    pub connection: ConnectionState,
    pub focus: Focus,
    pub spaces: Vec<SpaceSummary>,
    pub chats: Vec<ChatSummary>,
    pub personas: Vec<PersonaSummary>,
    pub repositories: Vec<RepositorySummary>,
    pub active_space_id: Option<String>,
    pub space_filter_id: Option<String>,
    pub active_chat: Option<ChatSummary>,
    pub messages: Vec<ChatMessageItem>,
    pub run_events: Vec<TaRunEvent>,
    pub stream_store: Arc<CsStreamStore>,
    pub live_text: Option<String>,
    pub active_run_id: Option<String>,
    pub activity_expanded: bool,
    pub sidebar_open: bool,
    pub sidebar_scroll: usize,
    pub drawer_open: bool,
    pub drawer_tab: DrawerTab,
    pub drawer_scroll: usize,
    pub pending_push_requests: Vec<PushRequestSummary>,
    pub approval_modal: Option<ApprovalModal>,
    pub transcript_scroll: usize,
    pub follow_bottom: bool,
    pub composer: Composer,
    pub send_mode: SendMode,
    pub picker: Option<PickerState>,
    pub status_notice: Option<String>,
    pub last_user_message: Option<String>,
    pub hit_map: HitMap,
    pub hover_pos: Option<(u16, u16)>,
    ctrl_c_armed: bool,
    next_ephemeral_seq: i64,
}

impl App {
    pub fn new(profile_name: impl Into<String>, server_url: impl Into<String>) -> Self {
        Self {
            profile_name: profile_name.into(),
            server_url: server_url.into(),
            connection: ConnectionState::Connecting,
            focus: Focus::Composer,
            spaces: Vec::new(),
            chats: Vec::new(),
            personas: Vec::new(),
            repositories: Vec::new(),
            active_space_id: None,
            space_filter_id: None,
            active_chat: None,
            messages: Vec::new(),
            run_events: Vec::new(),
            stream_store: CsStreamStore::new(),
            live_text: None,
            active_run_id: None,
            activity_expanded: true,
            sidebar_open: true,
            sidebar_scroll: 0,
            drawer_open: false,
            drawer_tab: DrawerTab::Plan,
            drawer_scroll: 0,
            pending_push_requests: Vec::new(),
            approval_modal: None,
            transcript_scroll: 0,
            follow_bottom: true,
            composer: Composer::new(),
            send_mode: SendMode::Queue,
            picker: None,
            status_notice: None,
            last_user_message: None,
            hit_map: HitMap::default(),
            hover_pos: None,
            ctrl_c_armed: false,
            next_ephemeral_seq: 1_000_000,
        }
    }

    pub fn is_streaming(&self) -> bool {
        self.active_run_id.is_some() || self.live_text.is_some()
    }

    pub fn active_space_name(&self) -> &str {
        if let Some(sid) = self
            .active_chat
            .as_ref()
            .and_then(|c| c.space_id.as_deref())
            .or(self.active_space_id.as_deref())
            && let Some(s) = self.spaces.iter().find(|s| s.id == sid)
        {
            return &s.name;
        }
        "All Spaces"
    }

    /// Returns sidebar chats filtered by the active Space pill (`space_filter_id`).
    pub fn visible_sidebar_chats(&self) -> Vec<&ChatSummary> {
        match &self.space_filter_id {
            None => self.chats.iter().collect(),
            Some(sid) => self
                .chats
                .iter()
                .filter(|c| c.space_id.as_deref() == Some(sid.as_str()))
                .collect(),
        }
    }

    /// Returns the first actionable pending push request for the active chat, if any.
    pub fn active_pending_push(&self) -> Option<&PushRequestSummary> {
        self.pending_push_requests
            .iter()
            .find(|p| p.state == "pending" || p.state == "staging" || p.state.is_empty())
    }

    /// Returns an actionable card from the latest message (or pending push) for inline rendering.
    pub fn inline_actionable_modal(&self) -> Option<ApprovalModal> {
        if let Some(push) = self.active_pending_push().cloned() {
            return Some(ApprovalModal::Push(push));
        }
        for msg in self.messages.iter().rev() {
            if let Some(modal) = extract_actionable_modal(&msg.body_md) {
                return Some(modal);
            }
        }
        None
    }

    pub fn pending_approval_count(&self) -> usize {
        let pushes = self
            .pending_push_requests
            .iter()
            .filter(|p| p.state == "pending" || p.state == "staging" || p.state.is_empty())
            .count();
        if pushes > 0 {
            pushes
        } else if self
            .messages
            .iter()
            .rev()
            .any(|m| extract_actionable_modal(&m.body_md).is_some())
        {
            1
        } else {
            0
        }
    }

    /// Folds the current run's tool/MCP/thinking events via `vesper_client_store::turn_activity`.
    pub fn folded_activity(&self) -> Option<TaTurnActivity> {
        if self.run_events.is_empty() {
            return None;
        }
        let now_epoch = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        Some(ta_fold_turn_activity(
            self.run_events.clone(),
            None,
            None,
            now_epoch,
        ))
    }

    pub fn set_active_chat(&mut self, chat: ChatSummary, messages: Vec<ChatMessageItem>) {
        if self.active_run_id != chat.active_run_id
            || self.active_chat.as_ref().map(|c| &c.id) != Some(&chat.id)
        {
            self.send_mode = SendMode::Queue;
        }
        self.active_run_id = chat.active_run_id.clone();
        self.active_space_id = chat
            .space_id
            .clone()
            .or_else(|| self.active_space_id.clone());
        self.active_chat = Some(chat);
        self.messages = messages;
        self.run_events.clear();
        self.live_text = None;
        self.follow_bottom = true;
        self.reconcile_stream();
    }

    pub fn apply_server_event(&mut self, event: SeServerEvent) -> Vec<AppEffect> {
        let mut effects = Vec::new();
        let active_chat_id = self.active_chat.as_ref().map(|c| c.id.clone());

        if let Some(delta) = event.chat_delta {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs_f64())
                .unwrap_or(0.0);
            let res = self.stream_store.apply_delta(
                CsDeltaInput {
                    chat_id: delta.chat_id.clone(),
                    run_id: delta.run_id.clone(),
                    turn_id: delta.turn_id,
                    seq: delta.seq,
                    delta: delta.delta,
                    reset: delta.reset,
                    done: delta.done,
                },
                now,
                true,
            );
            if active_chat_id.as_deref() == Some(delta.chat_id.as_str()) {
                self.active_run_id = if delta.done { None } else { Some(delta.run_id) };
                if let Some(turn) = res.turn {
                    self.live_text = Some(turn.raw_text);
                }
                if delta.done {
                    self.send_mode = SendMode::Queue;
                    effects.push(AppEffect::NotifyBell("Vesper turn complete".to_string()));
                    effects.push(AppEffect::LoadChat {
                        chat_id: delta.chat_id,
                    });
                }
            }
            return effects;
        }

        if let Some(push) = event.run_event {
            let _ = self.stream_store.apply_run_event(CsRunEventPushInput {
                run_id: push.run_id.clone(),
                chat_id: push.chat_id.clone(),
                event_type: push.event_type.clone(),
                at: push.at.clone(),
                payload_json: push.payload_json.clone(),
            });
            let matches_chat = push.chat_id.as_deref() == active_chat_id.as_deref()
                || self.active_run_id.as_deref() == Some(push.run_id.as_str());
            if matches_chat {
                self.active_run_id = Some(push.run_id);
                let seq = self.next_ephemeral_seq;
                self.next_ephemeral_seq += 1;
                self.run_events.push(TaRunEvent {
                    seq,
                    event_type: push.event_type,
                    at: push.at,
                    payload_json: push.payload_json,
                });
            }
            return effects;
        }

        if matches!(
            event.event_type.as_str(),
            "chat.updated" | "message.created" | "run.updated"
        ) && let Some(cid) = active_chat_id
            && (event.ids.is_empty()
                || event.ids.iter().any(|id| id == &cid)
                || self
                    .active_run_id
                    .as_deref()
                    .is_some_and(|rid| event.ids.iter().any(|id| id == rid)))
        {
            effects.push(AppEffect::LoadChat { chat_id: cid });
        }

        effects
    }

    pub fn reconcile_stream(&mut self) {
        let Some(chat) = &self.active_chat else {
            return;
        };
        let refs: Vec<CsMessageRef> = self
            .messages
            .iter()
            .map(|m| CsMessageRef {
                role: m.role.clone(),
                run_id: m.run_id.clone(),
                body_md: m.body_md.clone(),
            })
            .collect();
        let res = self.stream_store.reconcile(
            chat.id.clone(),
            self.active_run_id.clone(),
            self.active_run_id.is_some(),
            refs,
            true,
            true,
        );
        if res.cleared_stream {
            self.live_text = None;
            self.active_run_id = None;
        }
    }

    pub fn open_picker(&mut self, kind: PickerKind) {
        let items = match kind {
            PickerKind::SpaceAndChat => {
                let mut list = Vec::new();
                for (idx, chat) in self.chats.iter().enumerate() {
                    let space = chat
                        .space_id
                        .as_deref()
                        .and_then(|sid| self.spaces.iter().find(|s| s.id == sid))
                        .map(|s| s.name.as_str())
                        .unwrap_or("General");
                    let persona = chat.persona_name.as_deref().unwrap_or("Assistant");
                    let harness = chat.harness.as_deref().unwrap_or("default");
                    let mut item = PickerItem::simple(
                        chat.id.clone(),
                        chat.title.clone(),
                        format!("{space} · {persona} · {harness}"),
                    );
                    if idx < 9 {
                        item.shortcut = Some(format!("Alt+{}", idx + 1));
                    }
                    list.push(item);
                }
                list
            }
            PickerKind::Commands => self.command_palette_items(),
            PickerKind::Persona => self
                .personas
                .iter()
                .map(|p| {
                    PickerItem::simple(
                        p.id.clone(),
                        p.name.clone(),
                        p.default_harness
                            .clone()
                            .unwrap_or_else(|| "default harness".to_string()),
                    )
                })
                .collect(),
            PickerKind::Harness => HARNESS_CHOICES
                .iter()
                .map(|(id, label)| PickerItem::simple(*id, *label, *id))
                .collect(),
            PickerKind::Repository => self
                .repositories
                .iter()
                .map(|r| PickerItem::simple(r.url.clone(), r.name.clone(), r.url.clone()))
                .collect(),
        };
        self.picker = Some(PickerState::new(kind, items));
        self.focus = Focus::Picker;
    }

    fn command_palette_items(&self) -> Vec<PickerItem> {
        let approval_sub = if let Some(push) = self.active_pending_push() {
            format!("Pending push: {}", push.branch)
        } else if self.pending_approval_count() > 0 {
            "Actionable prompt ready".to_string()
        } else {
            "No pending approval".to_string()
        };
        let cur_persona = self
            .active_chat
            .as_ref()
            .and_then(|c| c.persona_name.as_deref())
            .unwrap_or("Assistant");
        let cur_harness = self
            .active_chat
            .as_ref()
            .and_then(|c| c.harness.as_deref())
            .unwrap_or("default");
        let input_label = self.composer.input_style().label();

        vec![
            PickerItem::action(
                "cmd:new-chat",
                "New Chat",
                format!("Create chat in {}", self.active_space_name()),
                Some("^N"),
                PaletteCommand::NewChat,
            ),
            PickerItem::action(
                "cmd:approval",
                "Open Pending Approval",
                approval_sub,
                Some("^A"),
                PaletteCommand::OpenApproval,
            ),
            PickerItem::action(
                "cmd:persona",
                "Switch Persona",
                format!("Current: {cur_persona}"),
                Some("^P"),
                PaletteCommand::SwitchPersona,
            ),
            PickerItem::action(
                "cmd:harness",
                "Switch Harness",
                format!("Current: {cur_harness}"),
                Some("^H"),
                PaletteCommand::SwitchHarness,
            ),
            PickerItem::action(
                "cmd:repo",
                "Attach Repository",
                "Select active repository for this chat",
                Some("^O"),
                PaletteCommand::SwitchRepository,
            ),
            PickerItem::action(
                "cmd:sidebar",
                if self.sidebar_open {
                    "Hide Chats Sidebar"
                } else {
                    "Show Chats Sidebar"
                },
                "Toggle left Spaces & Chats rail",
                Some("^L"),
                PaletteCommand::ToggleSidebar,
            ),
            PickerItem::action(
                "cmd:drawer",
                if self.drawer_open {
                    "Hide Plan / Trace Drawer"
                } else {
                    "Show Plan / Trace Drawer"
                },
                "Toggle right side inspector",
                Some("^B"),
                PaletteCommand::ToggleDrawer,
            ),
            PickerItem::action(
                "cmd:activity",
                if self.activity_expanded {
                    "Collapse Tool Activity"
                } else {
                    "Expand Tool Activity"
                },
                "Fold or expand inline tool calls",
                Some("^T"),
                PaletteCommand::ToggleActivity,
            ),
            PickerItem::action(
                "cmd:input-style",
                "Toggle Composer Input Mode",
                format!("Current: {input_label} (Standard / Vim)"),
                None,
                PaletteCommand::ToggleInputStyle,
            ),
            PickerItem::action(
                "cmd:editor",
                "Edit Draft in $EDITOR",
                "Suspend TUI and edit prompt externally",
                Some("^G"),
                PaletteCommand::OpenExternalEditor,
            ),
            PickerItem::action(
                "cmd:copy",
                "Copy Latest Assistant Reply",
                "Copy markdown reply to clipboard via OSC 52",
                Some("y"),
                PaletteCommand::CopyLastReply,
            ),
            PickerItem::action(
                "cmd:retry",
                "Retry Last Turn",
                "Resend the most recent user message",
                Some("^R"),
                PaletteCommand::RetryLastTurn,
            ),
            PickerItem::action(
                "cmd:shortcuts",
                "Show All Keyboard & Mouse Shortcuts",
                "Open interactive cheat sheet",
                Some("F1 / ?"),
                PaletteCommand::ShowShortcuts,
            ),
        ]
    }

    pub fn create_new_chat_effect(&self) -> AppEffect {
        let target_space = self
            .space_filter_id
            .clone()
            .or_else(|| self.active_space_id.clone());
        AppEffect::CreateChat {
            space_id: target_space,
            persona_id: self.active_chat.as_ref().and_then(|c| c.persona_id.clone()),
            harness: self.active_chat.as_ref().and_then(|c| c.harness.clone()),
            model: self.active_chat.as_ref().and_then(|c| c.model.clone()),
            repository_url: self
                .active_chat
                .as_ref()
                .and_then(|c| c.repository_url.clone()),
        }
    }

    fn execute_palette_command(&mut self, cmd: PaletteCommand) -> Vec<AppEffect> {
        match cmd {
            PaletteCommand::NewChat => vec![self.create_new_chat_effect()],
            PaletteCommand::SwitchPersona => {
                self.open_picker(PickerKind::Persona);
                Vec::new()
            }
            PaletteCommand::SwitchHarness => {
                self.open_picker(PickerKind::Harness);
                Vec::new()
            }
            PaletteCommand::SwitchRepository => {
                self.open_picker(PickerKind::Repository);
                Vec::new()
            }
            PaletteCommand::ToggleSidebar => {
                self.sidebar_open = !self.sidebar_open;
                Vec::new()
            }
            PaletteCommand::ToggleDrawer => {
                self.drawer_open = !self.drawer_open;
                Vec::new()
            }
            PaletteCommand::ToggleActivity => {
                self.activity_expanded = !self.activity_expanded;
                Vec::new()
            }
            PaletteCommand::OpenApproval => {
                self.open_active_approval();
                Vec::new()
            }
            PaletteCommand::ToggleInputStyle => {
                let next = self.composer.toggle_input_style();
                self.status_notice = Some(format!("Composer mode: {}", next.label()));
                Vec::new()
            }
            PaletteCommand::OpenExternalEditor => vec![AppEffect::OpenExternalEditor],
            PaletteCommand::CopyLastReply => self.yank_latest_assistant_reply(),
            PaletteCommand::RetryLastTurn => self.retry_last_turn(),
            PaletteCommand::ShowShortcuts => {
                self.focus = Focus::Shortcuts;
                Vec::new()
            }
        }
    }

    fn yank_latest_assistant_reply(&mut self) -> Vec<AppEffect> {
        if let Some(msg) = self.messages.iter().rev().find(|m| m.role != "user") {
            self.status_notice = Some("Copied latest reply via OSC 52".to_string());
            return vec![AppEffect::YankToClipboard(msg.body_md.clone())];
        }
        self.status_notice = Some("No assistant reply to copy yet".to_string());
        Vec::new()
    }

    fn retry_last_turn(&mut self) -> Vec<AppEffect> {
        if let (Some(chat), Some(body)) = (&self.active_chat, self.last_user_message.clone()) {
            self.status_notice = Some("Retrying last turn…".to_string());
            return vec![AppEffect::SendMessage {
                chat_id: chat.id.clone(),
                body_md: body,
            }];
        }
        self.status_notice = Some("No previous message to retry".to_string());
        Vec::new()
    }

    fn send_user_message(&mut self, body_md: String) -> Vec<AppEffect> {
        if self.active_run_id.is_some()
            && let Some(chat) = &self.active_chat
        {
            let mode = std::mem::replace(&mut self.send_mode, SendMode::Queue);
            if mode != SendMode::Interrupt {
                return vec![AppEffect::MidTurn {
                    chat_id: chat.id.clone(),
                    harness: chat.harness.clone(),
                    mode,
                    text: body_md,
                }];
            }
        }
        self.last_user_message = Some(body_md.clone());
        self.follow_bottom = true;
        if let Some(chat) = &self.active_chat {
            self.messages.push(ChatMessageItem {
                id: format!("local-{}", self.messages.len()),
                role: "user".to_string(),
                body_md: body_md.clone(),
                persona_name: None,
                run_id: None,
                created_at: String::new(),
            });
            self.stream_store.begin_new_turn(chat.id.clone());
            self.run_events.clear();
            self.status_notice = Some("Sending message…".to_string());
            vec![AppEffect::SendMessage {
                chat_id: chat.id.clone(),
                body_md,
            }]
        } else {
            self.status_notice =
                Some("No active chat — click + New or press Ctrl-K to pick one".to_string());
            Vec::new()
        }
    }

    fn resolve_push(&mut self, id: String, approve: bool) -> Vec<AppEffect> {
        self.approval_modal = None;
        self.focus = Focus::Composer;
        self.pending_push_requests.retain(|p| p.id != id);
        self.status_notice = Some(if approve {
            "Approved push request".to_string()
        } else {
            "Declined push request".to_string()
        });
        vec![AppEffect::ResolvePush { id, approve }]
    }

    pub fn handle_mouse(&mut self, mouse: MouseEvent) -> Vec<AppEffect> {
        let col = mouse.column;
        let row = mouse.row;
        match mouse.kind {
            MouseEventKind::Moved => {
                self.hover_pos = Some((col, row));
                Vec::new()
            }
            MouseEventKind::ScrollUp => {
                self.hover_pos = Some((col, row));
                self.handle_scroll(col, row, -3);
                Vec::new()
            }
            MouseEventKind::ScrollDown => {
                self.hover_pos = Some((col, row));
                self.handle_scroll(col, row, 3);
                Vec::new()
            }
            MouseEventKind::Down(MouseButton::Left) => {
                self.hover_pos = Some((col, row));
                self.ctrl_c_armed = false;
                let Some(target) = self.hit_map.hit_test(col, row) else {
                    return Vec::new();
                };
                self.dispatch_click(target)
            }
            _ => Vec::new(),
        }
    }

    fn handle_scroll(&mut self, col: u16, row: u16, delta: isize) {
        let zone = self
            .hit_map
            .scroll_zone(col, row)
            .unwrap_or(ScrollZone::Transcript);
        match zone {
            ScrollZone::Picker => {
                if let Some(picker) = self.picker.as_mut() {
                    if delta < 0 {
                        picker.move_up();
                    } else {
                        picker.move_down();
                    }
                }
            }
            ScrollZone::Sidebar => {
                let step = delta.unsigned_abs().min(2);
                if delta < 0 {
                    self.sidebar_scroll = self.sidebar_scroll.saturating_sub(step);
                } else {
                    let max_idx = self.visible_sidebar_chats().len().saturating_sub(1);
                    self.sidebar_scroll = (self.sidebar_scroll + step).min(max_idx);
                }
            }
            ScrollZone::Drawer => {
                let step = delta.unsigned_abs();
                if delta < 0 {
                    self.drawer_scroll = self.drawer_scroll.saturating_sub(step);
                } else {
                    self.drawer_scroll = self.drawer_scroll.saturating_add(step);
                }
            }
            ScrollZone::Transcript => {
                let step = delta.unsigned_abs();
                if delta < 0 {
                    self.follow_bottom = false;
                    self.transcript_scroll = self.transcript_scroll.saturating_sub(step);
                } else {
                    self.follow_bottom = false;
                    self.transcript_scroll = self.transcript_scroll.saturating_add(step);
                }
            }
        }
    }

    fn dispatch_click(&mut self, target: ClickTarget) -> Vec<AppEffect> {
        match target {
            ClickTarget::ModalBackdrop => {
                self.picker = None;
                self.approval_modal = None;
                self.focus = Focus::Composer;
                Vec::new()
            }
            ClickTarget::ModalBody => Vec::new(),
            ClickTarget::NewChat => {
                self.picker = None;
                self.approval_modal = None;
                self.focus = Focus::Composer;
                vec![self.create_new_chat_effect()]
            }
            ClickTarget::SpaceFilter(space_id) => {
                self.space_filter_id = space_id;
                self.sidebar_scroll = 0;
                Vec::new()
            }
            ClickTarget::SelectChat(chat_id) => {
                self.picker = None;
                self.approval_modal = None;
                self.focus = Focus::Composer;
                vec![AppEffect::LoadChat { chat_id }]
            }
            ClickTarget::ToggleSidebar => {
                self.sidebar_open = !self.sidebar_open;
                Vec::new()
            }
            ClickTarget::SidebarApprovalCard => {
                self.open_active_approval();
                Vec::new()
            }
            ClickTarget::OpenPalette => {
                self.open_picker(PickerKind::SpaceAndChat);
                Vec::new()
            }
            ClickTarget::OpenShortcuts => {
                if self.focus == Focus::Shortcuts {
                    self.focus = Focus::Composer;
                } else {
                    self.picker = None;
                    self.approval_modal = None;
                    self.focus = Focus::Shortcuts;
                }
                Vec::new()
            }
            ClickTarget::OpenPersonaPicker => {
                self.open_picker(PickerKind::Persona);
                Vec::new()
            }
            ClickTarget::OpenHarnessPicker => {
                self.open_picker(PickerKind::Harness);
                Vec::new()
            }
            ClickTarget::OpenRepoPicker => {
                self.open_picker(PickerKind::Repository);
                Vec::new()
            }
            ClickTarget::ToggleDrawer => {
                self.drawer_open = !self.drawer_open;
                Vec::new()
            }
            ClickTarget::DrawerTab(tab) => {
                self.drawer_tab = tab;
                self.drawer_scroll = 0;
                Vec::new()
            }
            ClickTarget::FocusTranscript => {
                self.focus = Focus::Transcript;
                Vec::new()
            }
            ClickTarget::ToggleActivity => {
                self.activity_expanded = !self.activity_expanded;
                Vec::new()
            }
            ClickTarget::CopyMessage(idx) => {
                if let Some(msg) = self.messages.get(idx) {
                    self.status_notice = Some("Copied message via OSC 52".to_string());
                    return vec![AppEffect::YankToClipboard(msg.body_md.clone())];
                }
                Vec::new()
            }
            ClickTarget::RetryLastTurn => self.retry_last_turn(),
            ClickTarget::InlineApprovePush(id) => self.resolve_push(id, true),
            ClickTarget::InlineDeclinePush(id) => self.resolve_push(id, false),
            ClickTarget::InlineInspectPush(id) => {
                if let Some(push) = self
                    .pending_push_requests
                    .iter()
                    .find(|p| p.id == id)
                    .cloned()
                {
                    self.approval_modal = Some(ApprovalModal::Push(push));
                    self.focus = Focus::Approval;
                } else {
                    self.open_active_approval();
                }
                Vec::new()
            }
            ClickTarget::InlinePickChoice(label) => self.send_user_message(label),
            ClickTarget::InlineOpenAsk => {
                self.open_active_approval();
                Vec::new()
            }
            ClickTarget::InlineStartWorkflow { workflow_id, input } => {
                if let Some(chat) = &self.active_chat {
                    self.status_notice = Some(format!("Starting workflow {workflow_id}…"));
                    return vec![AppEffect::StartWorkflow {
                        chat_id: chat.id.clone(),
                        workflow_id,
                        input,
                    }];
                }
                Vec::new()
            }
            ClickTarget::FocusComposer { rel_row, rel_col } => {
                self.focus = Focus::Composer;
                self.composer.set_mode(ComposerMode::Insert);
                self.composer
                    .set_cursor_approx(rel_row as usize, rel_col as usize);
                Vec::new()
            }
            ClickTarget::ComposerMention => {
                self.focus = Focus::Composer;
                self.composer.set_mode(ComposerMode::Insert);
                let needs_space = !self.composer.is_empty()
                    && !self
                        .composer
                        .text()
                        .chars()
                        .last()
                        .is_some_and(char::is_whitespace);
                if needs_space {
                    self.composer.insert_str(" @");
                } else {
                    self.composer.insert_str("@");
                }
                Vec::new()
            }
            ClickTarget::ComposerSlashCommands => {
                self.open_picker(PickerKind::Commands);
                Vec::new()
            }
            ClickTarget::ComposerExternalEditor => vec![AppEffect::OpenExternalEditor],
            ClickTarget::ComposerToggleInputStyle => {
                let next = self.composer.toggle_input_style();
                self.status_notice = Some(format!("Composer mode: {}", next.label()));
                self.focus = Focus::Composer;
                Vec::new()
            }
            ClickTarget::ComposerMode(mode) => {
                if self.active_run_id.is_some() {
                    self.send_mode = mode;
                    self.focus = Focus::Composer;
                }
                Vec::new()
            }
            ClickTarget::ComposerStop => self
                .active_run_id
                .clone()
                .map_or_else(Vec::new, |run_id| vec![AppEffect::CancelRun { run_id }]),
            ClickTarget::ComposerSend => match self.composer.submit_now() {
                ComposerAction::Submit(body) => self.send_user_message(body),
                _ => {
                    self.status_notice = Some("Type a message first".to_string());
                    Vec::new()
                }
            },
            ClickTarget::PickerTab(kind) => {
                self.open_picker(kind);
                Vec::new()
            }
            ClickTarget::PickerItem(visible_idx) => {
                let Some(picker) = self.picker.as_mut() else {
                    return Vec::new();
                };
                let kind = picker.kind;
                let Some(item) = picker.select_visible(visible_idx) else {
                    return Vec::new();
                };
                self.apply_picker_selection(kind, item)
            }
            ClickTarget::ApprovalApprovePush(id) => self.resolve_push(id, true),
            ClickTarget::ApprovalDeclinePush(id) => self.resolve_push(id, false),
            ClickTarget::ApprovalSelectChoice(idx) => {
                let action = self
                    .approval_modal
                    .as_mut()
                    .map(|m| m.pick_choice(idx))
                    .unwrap_or(ApprovalAction::None);
                self.apply_approval_action(action)
            }
            ClickTarget::ApprovalStartWorkflow => {
                let action = self
                    .approval_modal
                    .as_ref()
                    .map(ApprovalModal::confirm_workflow)
                    .unwrap_or(ApprovalAction::None);
                self.apply_approval_action(action)
            }
            ClickTarget::ApprovalSubmitAsk => {
                let action = self
                    .approval_modal
                    .as_ref()
                    .map(ApprovalModal::submit_ask)
                    .unwrap_or(ApprovalAction::None);
                self.apply_approval_action(action)
            }
            ClickTarget::ApprovalSelectAskField(idx) => {
                if let Some(m) = self.approval_modal.as_mut() {
                    m.select_ask_field(idx);
                }
                Vec::new()
            }
            ClickTarget::ApprovalClose => {
                self.approval_modal = None;
                self.focus = Focus::Composer;
                Vec::new()
            }
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> Vec<AppEffect> {
        // F1 toggles shortcuts help from anywhere.
        if key.code == KeyCode::F(1) {
            self.ctrl_c_armed = false;
            if self.focus == Focus::Shortcuts {
                self.focus = Focus::Composer;
            } else {
                self.picker = None;
                self.approval_modal = None;
                self.focus = Focus::Shortcuts;
            }
            return Vec::new();
        }

        if self.focus == Focus::Composer
            && self.active_run_id.is_some()
            && key.modifiers.is_empty()
            && let KeyCode::F(n @ 5..=8) = key.code
        {
            self.send_mode = RUNNING_MODES[(n - 5) as usize];
            return Vec::new();
        }

        // Alt+1..Alt+9 jumps directly to visible sidebar chats.
        if key.modifiers.contains(KeyModifiers::ALT)
            && !key.modifiers.contains(KeyModifiers::CONTROL)
            && let KeyCode::Char(c) = key.code
            && ('1'..='9').contains(&c)
        {
            self.ctrl_c_armed = false;
            let idx = (c as usize) - ('1' as usize);
            let target_id = self
                .visible_sidebar_chats()
                .get(idx)
                .map(|chat| chat.id.clone());
            if let Some(chat_id) = target_id {
                self.picker = None;
                self.approval_modal = None;
                self.focus = Focus::Composer;
                return vec![AppEffect::LoadChat { chat_id }];
            }
            return Vec::new();
        }

        // Global Ctrl shortcuts
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('c') => {
                    if let Some(run_id) = self.active_run_id.clone() {
                        self.ctrl_c_armed = false;
                        self.status_notice = Some("Cancelling active turn…".to_string());
                        return vec![AppEffect::CancelRun { run_id }];
                    }
                    if self.ctrl_c_armed {
                        return vec![AppEffect::Quit];
                    }
                    self.ctrl_c_armed = true;
                    self.status_notice = Some("Press Ctrl-C again to quit".to_string());
                    return Vec::new();
                }
                KeyCode::Char('k') => {
                    self.ctrl_c_armed = false;
                    self.open_picker(PickerKind::SpaceAndChat);
                    return Vec::new();
                }
                KeyCode::Char('n') if self.focus != Focus::Picker => {
                    self.ctrl_c_armed = false;
                    return vec![self.create_new_chat_effect()];
                }
                KeyCode::Char('p') if self.focus != Focus::Picker => {
                    self.ctrl_c_armed = false;
                    self.open_picker(PickerKind::Persona);
                    return Vec::new();
                }
                KeyCode::Char('h') => {
                    self.ctrl_c_armed = false;
                    self.open_picker(PickerKind::Harness);
                    return Vec::new();
                }
                KeyCode::Char('o') => {
                    self.ctrl_c_armed = false;
                    self.open_picker(PickerKind::Repository);
                    return Vec::new();
                }
                KeyCode::Char('t') => {
                    self.ctrl_c_armed = false;
                    self.activity_expanded = !self.activity_expanded;
                    return Vec::new();
                }
                KeyCode::Char('l') => {
                    self.ctrl_c_armed = false;
                    self.sidebar_open = !self.sidebar_open;
                    return Vec::new();
                }
                KeyCode::Char('b') => {
                    self.ctrl_c_armed = false;
                    self.drawer_open = !self.drawer_open;
                    return Vec::new();
                }
                KeyCode::Char('a') => {
                    self.ctrl_c_armed = false;
                    self.open_active_approval();
                    return Vec::new();
                }
                KeyCode::Char('r') if self.focus == Focus::Transcript => {
                    self.ctrl_c_armed = false;
                    return self.retry_last_turn();
                }
                _ => {}
            }
        }
        self.ctrl_c_armed = false;

        match self.focus {
            Focus::Shortcuts => {
                if matches!(
                    key.code,
                    KeyCode::Esc | KeyCode::Char('?') | KeyCode::Char('q') | KeyCode::Enter
                ) {
                    self.focus = Focus::Composer;
                }
                Vec::new()
            }
            Focus::Picker => self.handle_picker_key(key),
            Focus::Approval => self.handle_approval_key(key),
            Focus::Composer => self.handle_composer_key(key),
            Focus::Transcript => self.handle_transcript_key(key),
        }
    }

    pub fn open_active_approval(&mut self) {
        if let Some(push) = self.active_pending_push().cloned() {
            self.approval_modal = Some(ApprovalModal::Push(push));
            self.focus = Focus::Approval;
            return;
        }
        for msg in self.messages.iter().rev() {
            if let Some(modal) = extract_actionable_modal(&msg.body_md) {
                self.approval_modal = Some(modal);
                self.focus = Focus::Approval;
                return;
            }
        }
        self.status_notice = Some("No pending approval or interactive prompt".to_string());
    }

    fn handle_approval_key(&mut self, key: KeyEvent) -> Vec<AppEffect> {
        let Some(modal) = self.approval_modal.as_mut() else {
            self.focus = Focus::Composer;
            return Vec::new();
        };
        let action = modal.handle_key(key);
        self.apply_approval_action(action)
    }

    fn apply_approval_action(&mut self, action: ApprovalAction) -> Vec<AppEffect> {
        match action {
            ApprovalAction::None => Vec::new(),
            ApprovalAction::Close => {
                self.approval_modal = None;
                self.focus = Focus::Composer;
                Vec::new()
            }
            ApprovalAction::ResolvePush { id, approve } => self.resolve_push(id, approve),
            ApprovalAction::SendReply(body_md) => {
                self.approval_modal = None;
                self.focus = Focus::Composer;
                self.send_user_message(body_md)
            }
            ApprovalAction::StartWorkflow { workflow_id, input } => {
                self.approval_modal = None;
                self.focus = Focus::Composer;
                if let Some(chat) = &self.active_chat {
                    self.status_notice = Some(format!("Starting workflow {workflow_id}…"));
                    return vec![AppEffect::StartWorkflow {
                        chat_id: chat.id.clone(),
                        workflow_id,
                        input,
                    }];
                }
                Vec::new()
            }
            ApprovalAction::ResolveLocalTool {
                request_id,
                decision,
            } => {
                self.approval_modal = None;
                self.focus = Focus::Composer;
                vec![AppEffect::ResolveLocalTool {
                    request_id,
                    decision,
                }]
            }
        }
    }

    fn handle_picker_key(&mut self, key: KeyEvent) -> Vec<AppEffect> {
        let Some(picker) = self.picker.as_mut() else {
            self.focus = Focus::Composer;
            return Vec::new();
        };
        let kind = picker.kind;
        match picker.handle_key(key) {
            PickerAction::None => Vec::new(),
            PickerAction::Close => {
                self.picker = None;
                self.focus = Focus::Composer;
                Vec::new()
            }
            PickerAction::CreateNewChat => {
                self.picker = None;
                self.focus = Focus::Composer;
                vec![self.create_new_chat_effect()]
            }
            PickerAction::SwitchTab(next_kind) => {
                self.open_picker(next_kind);
                Vec::new()
            }
            PickerAction::Select(item) => self.apply_picker_selection(kind, item),
        }
    }

    fn apply_picker_selection(&mut self, kind: PickerKind, item: PickerItem) -> Vec<AppEffect> {
        self.picker = None;
        self.focus = Focus::Composer;
        if let Some(cmd) = item.command {
            return self.execute_palette_command(cmd);
        }
        match kind {
            PickerKind::SpaceAndChat => vec![AppEffect::LoadChat { chat_id: item.id }],
            PickerKind::Commands => Vec::new(),
            PickerKind::Persona => {
                if let Some(chat) = self.active_chat.as_mut() {
                    chat.persona_id = Some(item.id.clone());
                    chat.persona_name = Some(item.title.clone());
                    return vec![AppEffect::UpdateChatSettings {
                        chat_id: chat.id.clone(),
                        persona_id: Some(item.id),
                        harness: None,
                        model: None,
                        repository_url: None,
                    }];
                }
                Vec::new()
            }
            PickerKind::Harness => {
                if let Some(chat) = self.active_chat.as_mut() {
                    chat.harness = Some(item.id.clone());
                    return vec![AppEffect::UpdateChatSettings {
                        chat_id: chat.id.clone(),
                        persona_id: None,
                        harness: Some(item.id),
                        model: None,
                        repository_url: None,
                    }];
                }
                Vec::new()
            }
            PickerKind::Repository => {
                if let Some(chat) = self.active_chat.as_mut() {
                    chat.repository_url = Some(item.id.clone());
                    return vec![AppEffect::UpdateChatSettings {
                        chat_id: chat.id.clone(),
                        persona_id: None,
                        harness: None,
                        model: None,
                        repository_url: Some(item.id),
                    }];
                }
                Vec::new()
            }
        }
    }

    fn handle_composer_key(&mut self, key: KeyEvent) -> Vec<AppEffect> {
        match self.composer.handle_key(key) {
            ComposerAction::None => Vec::new(),
            ComposerAction::OpenExternalEditor => vec![AppEffect::OpenExternalEditor],
            ComposerAction::OpenCommandPalette => {
                self.open_picker(PickerKind::Commands);
                Vec::new()
            }
            ComposerAction::FocusTranscript => {
                self.focus = Focus::Transcript;
                Vec::new()
            }
            ComposerAction::Submit(body_md) => self.send_user_message(body_md),
        }
    }

    fn handle_transcript_key(&mut self, key: KeyEvent) -> Vec<AppEffect> {
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('d') => {
                    self.follow_bottom = false;
                    self.transcript_scroll = self.transcript_scroll.saturating_add(12);
                    return Vec::new();
                }
                KeyCode::Char('u') => {
                    self.follow_bottom = false;
                    self.transcript_scroll = self.transcript_scroll.saturating_sub(12);
                    return Vec::new();
                }
                _ => {}
            }
        }

        match key.code {
            KeyCode::Char('?') => {
                self.focus = Focus::Shortcuts;
                Vec::new()
            }
            KeyCode::Char('/') => {
                self.open_picker(PickerKind::Commands);
                Vec::new()
            }
            // Direct inline push approval shortcuts when reading transcript
            KeyCode::Char('a') if self.active_pending_push().is_some() => {
                if let Some(id) = self.active_pending_push().map(|p| p.id.clone()) {
                    self.resolve_push(id, true)
                } else {
                    Vec::new()
                }
            }
            KeyCode::Char('r') if self.active_pending_push().is_some() => {
                if let Some(id) = self.active_pending_push().map(|p| p.id.clone()) {
                    self.resolve_push(id, false)
                } else {
                    Vec::new()
                }
            }
            KeyCode::Char('d') if self.active_pending_push().is_some() => {
                self.open_active_approval();
                Vec::new()
            }
            KeyCode::Char('i') | KeyCode::Char('a') | KeyCode::Char('c') | KeyCode::Esc => {
                self.focus = Focus::Composer;
                self.composer.set_mode(ComposerMode::Insert);
                Vec::new()
            }
            KeyCode::Char('q') => vec![AppEffect::Quit],
            KeyCode::Char('j') | KeyCode::Down => {
                self.follow_bottom = false;
                self.transcript_scroll = self.transcript_scroll.saturating_add(1);
                Vec::new()
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.follow_bottom = false;
                self.transcript_scroll = self.transcript_scroll.saturating_sub(1);
                Vec::new()
            }
            KeyCode::PageDown => {
                self.follow_bottom = false;
                self.transcript_scroll = self.transcript_scroll.saturating_add(12);
                Vec::new()
            }
            KeyCode::PageUp => {
                self.follow_bottom = false;
                self.transcript_scroll = self.transcript_scroll.saturating_sub(12);
                Vec::new()
            }
            KeyCode::Char('g') => {
                self.follow_bottom = false;
                self.transcript_scroll = 0;
                Vec::new()
            }
            KeyCode::Char('G') => {
                self.follow_bottom = true;
                Vec::new()
            }
            KeyCode::Enter => {
                self.activity_expanded = !self.activity_expanded;
                Vec::new()
            }
            KeyCode::Tab if self.drawer_open => {
                self.drawer_tab = match self.drawer_tab {
                    DrawerTab::Plan => DrawerTab::Trace,
                    DrawerTab::Trace => DrawerTab::Plan,
                };
                Vec::new()
            }
            KeyCode::Char('y') => self.yank_latest_assistant_reply(),
            _ => Vec::new(),
        }
    }
}
