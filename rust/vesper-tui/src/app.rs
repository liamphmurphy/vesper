//! Deterministic top-level state machine for `vesper-tui`.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use vesper_client::store::chat_stream::stream_store::{
    CsDeltaInput, CsMessageRef, CsRunEventPushInput, CsStreamStore,
};
use vesper_client::store::sse_monitors::sse::SeServerEvent;
use vesper_client::store::turn_activity::{TaRunEvent, TaTurnActivity, ta_fold_turn_activity};

use crate::api::{
    ChatMessageItem, ChatSummary, HARNESS_CHOICES, PersonaSummary, PushRequestSummary,
    RepositorySummary, SpaceSummary,
};
use crate::approvals::{ApprovalAction, ApprovalModal, extract_actionable_modal};
use crate::composer::{Composer, ComposerAction, ComposerMode};
use crate::picker::{PickerAction, PickerItem, PickerKind, PickerState};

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
    CancelRun {
        run_id: String,
    },
    ResolvePush {
        id: String,
        approve: bool,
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
    pub active_chat: Option<ChatSummary>,
    pub messages: Vec<ChatMessageItem>,
    pub run_events: Vec<TaRunEvent>,
    pub stream_store: Arc<CsStreamStore>,
    pub live_text: Option<String>,
    pub active_run_id: Option<String>,
    pub activity_expanded: bool,
    pub drawer_open: bool,
    pub drawer_tab: DrawerTab,
    pub pending_push_requests: Vec<PushRequestSummary>,
    pub approval_modal: Option<ApprovalModal>,
    pub transcript_scroll: usize,
    pub follow_bottom: bool,
    pub composer: Composer,
    pub picker: Option<PickerState>,
    pub status_notice: Option<String>,
    pub last_user_message: Option<String>,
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
            active_chat: None,
            messages: Vec::new(),
            run_events: Vec::new(),
            stream_store: CsStreamStore::new(),
            live_text: None,
            active_run_id: None,
            activity_expanded: true,
            drawer_open: false,
            drawer_tab: DrawerTab::Plan,
            pending_push_requests: Vec::new(),
            approval_modal: None,
            transcript_scroll: 0,
            follow_bottom: true,
            composer: Composer::new(),
            picker: None,
            status_notice: None,
            last_user_message: None,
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

    /// Folds the current run's tool/MCP/thinking events via `vesper_client::store::turn_activity`.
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
                for chat in &self.chats {
                    let space = chat
                        .space_id
                        .as_deref()
                        .and_then(|sid| self.spaces.iter().find(|s| s.id == sid))
                        .map(|s| s.name.as_str())
                        .unwrap_or("General");
                    let persona = chat.persona_name.as_deref().unwrap_or("Assistant");
                    let harness = chat.harness.as_deref().unwrap_or("default");
                    list.push(PickerItem {
                        id: chat.id.clone(),
                        title: chat.title.clone(),
                        subtitle: format!("{space} · {persona} · {harness}"),
                    });
                }
                list
            }
            PickerKind::Persona => self
                .personas
                .iter()
                .map(|p| PickerItem {
                    id: p.id.clone(),
                    title: p.name.clone(),
                    subtitle: p
                        .default_harness
                        .clone()
                        .unwrap_or_else(|| "default harness".to_string()),
                })
                .collect(),
            PickerKind::Harness => HARNESS_CHOICES
                .iter()
                .map(|(id, label)| PickerItem {
                    id: (*id).to_string(),
                    title: (*label).to_string(),
                    subtitle: (*id).to_string(),
                })
                .collect(),
            PickerKind::Repository => self
                .repositories
                .iter()
                .map(|r| PickerItem {
                    id: r.url.clone(),
                    title: r.name.clone(),
                    subtitle: r.url.clone(),
                })
                .collect(),
        };
        self.picker = Some(PickerState::new(kind, items));
        self.focus = Focus::Picker;
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> Vec<AppEffect> {
        // Global shortcuts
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
                KeyCode::Char('p') => {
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
                    if let (Some(chat), Some(body)) =
                        (&self.active_chat, self.last_user_message.clone())
                    {
                        self.status_notice = Some("Retrying last turn…".to_string());
                        return vec![AppEffect::SendMessage {
                            chat_id: chat.id.clone(),
                            body_md: body,
                        }];
                    }
                    return Vec::new();
                }
                _ => {}
            }
        }
        self.ctrl_c_armed = false;

        match self.focus {
            Focus::Picker => self.handle_picker_key(key),
            Focus::Approval => self.handle_approval_key(key),
            Focus::Composer => self.handle_composer_key(key),
            Focus::Transcript => self.handle_transcript_key(key),
        }
    }

    pub fn open_active_approval(&mut self) {
        if let Some(push) = self
            .pending_push_requests
            .iter()
            .find(|p| p.state == "pending" || p.state == "staging" || p.state.is_empty())
            .cloned()
        {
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
        match modal.handle_key(key) {
            ApprovalAction::None => Vec::new(),
            ApprovalAction::Close => {
                self.approval_modal = None;
                self.focus = Focus::Composer;
                Vec::new()
            }
            ApprovalAction::ResolvePush { id, approve } => {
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
            ApprovalAction::SendReply(body_md) => {
                self.approval_modal = None;
                self.focus = Focus::Composer;
                if let Some(chat) = &self.active_chat {
                    self.messages.push(ChatMessageItem {
                        id: format!("local-{}", self.messages.len()),
                        role: "user".to_string(),
                        body_md: body_md.clone(),
                        persona_name: None,
                        run_id: None,
                        created_at: String::new(),
                    });
                    return vec![AppEffect::SendMessage {
                        chat_id: chat.id.clone(),
                        body_md,
                    }];
                }
                Vec::new()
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
                vec![AppEffect::CreateChat {
                    space_id: self.active_space_id.clone(),
                    persona_id: self.active_chat.as_ref().and_then(|c| c.persona_id.clone()),
                    harness: self.active_chat.as_ref().and_then(|c| c.harness.clone()),
                    model: self.active_chat.as_ref().and_then(|c| c.model.clone()),
                    repository_url: self
                        .active_chat
                        .as_ref()
                        .and_then(|c| c.repository_url.clone()),
                }]
            }
            PickerAction::Select(item) => {
                self.picker = None;
                self.focus = Focus::Composer;
                match kind {
                    PickerKind::SpaceAndChat => vec![AppEffect::LoadChat { chat_id: item.id }],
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
        }
    }

    fn handle_composer_key(&mut self, key: KeyEvent) -> Vec<AppEffect> {
        match self.composer.handle_key(key) {
            ComposerAction::None => Vec::new(),
            ComposerAction::OpenExternalEditor => vec![AppEffect::OpenExternalEditor],
            ComposerAction::FocusTranscript => {
                self.focus = Focus::Transcript;
                Vec::new()
            }
            ComposerAction::Submit(body_md) => {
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
                        Some("No active chat — press Ctrl-K to pick or create one".to_string());
                    Vec::new()
                }
            }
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
            KeyCode::Char('i') | KeyCode::Char('a') | KeyCode::Esc => {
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
            KeyCode::Char('y') => {
                if let Some(msg) = self.messages.iter().rev().find(|m| m.role != "user") {
                    self.status_notice = Some("Copied latest reply via OSC 52".to_string());
                    return vec![AppEffect::YankToClipboard(msg.body_md.clone())];
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }
}
