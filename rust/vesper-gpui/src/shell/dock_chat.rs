//! Reusable Docked Companion Chat (`KnowledgeChatInspectorView`, `EditorChatPanelView`,
//! `DesignsChatPanelView`, and `SheetsChatPanelView` parity) built on GPUI's live
//! `Client::conversation` stream and `/api/v1/dock-chats`.
use super::*;
use crate::live::{Choices, Intent, Update};
use crate::shell::style as hig;
use gpui_component::{
    Icon,
    input::InputEvent,
    menu::{DropdownMenu, PopupMenuItem},
};
use gpui_kit_assets::IconName as Glyph;
use serde_json::json;
use vesper_client_chat::chat::work_companion::{
    CcChatDockedStarter, CcChatDockedWelcome, cc_chat_work_companion_knowledge_context_body,
    cc_chat_work_companion_knowledge_welcome,
};
use vesper_transport::Method;

#[derive(Clone, PartialEq, Eq)]
pub(in crate::shell) enum DockHost {
    Knowledge {
        page_id: Option<String>,
        page_title: Option<String>,
        page_path: Option<String>,
        screen_label: String,
    },
    Document {
        kind: hub::Destination,
        doc_id: String,
        title: String,
        linked_chat_id: Option<String>,
    },
}

pub(in crate::shell) struct DockChatState {
    pub scope: String,
    pub active_chat_id: Option<String>,
    pub general_chat_id: Option<String>,
    pub preferred_persona_id: Option<String>,
    pub primary_chats: Vec<Value>,
    pub secondary_chats: Vec<Value>,
    drafts: std::collections::HashMap<(String, Option<String>), String>,
    sending: Option<(String, String)>,
    pub creating: bool,
    pub updating_settings: bool,
    pub error: Option<String>,
    pub attach_error: Option<String>,
    pub mode: composer::Mode,
    pub composer: Entity<InputState>,
    generation: u64,
}

impl DockChatState {
    pub(super) fn stamp(&self) -> (EntityId, u64) {
        (self.composer.entity_id(), self.generation)
    }

    pub(super) fn invalidate(&mut self) {
        self.mode = composer::Mode::Queue;
        self.generation += 1;
        self.creating = false;
        self.sending = None;
        self.updating_settings = false;
    }

    fn switch(
        &mut self,
        scope: String,
        chat: Option<String>,
        w: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        if self.scope == scope && self.active_chat_id == chat {
            return;
        }
        let draft = self.composer.read(cx).value().to_string();
        if !draft.is_empty() {
            self.drafts
                .insert((self.scope.clone(), self.active_chat_id.clone()), draft);
        }
        let next = self
            .drafts
            .remove(&(scope.clone(), chat.clone()))
            .unwrap_or_default();
        self.composer.update(cx, |s, cx| s.set_value(next, w, cx));
        if self.scope != scope {
            self.primary_chats.clear();
            self.secondary_chats.clear();
        }
        self.scope = scope;
        self.active_chat_id = chat;
        self.invalidate();
        self.error = None;
        self.attach_error = None;
    }

    pub(in crate::shell) fn new(w: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let composer = cx.new(|cx| InputState::new(w, cx).placeholder("Ask a persona…"));
        cx.subscribe_in(&composer, w, |ws, entity, ev: &InputEvent, w, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                if entity == &ws.knowledge.dock_chat.composer {
                    ws.submit_knowledge_dock_chat(None, w, cx);
                } else if entity == &ws.doc_chat.composer {
                    ws.submit_document_dock_chat(None, w, cx);
                }
            }
        })
        .detach();
        Self {
            scope: String::new(),
            active_chat_id: None,
            general_chat_id: None,
            preferred_persona_id: None,
            primary_chats: Vec::new(),
            secondary_chats: Vec::new(),
            drafts: Default::default(),
            sending: None,
            creating: false,
            updating_settings: false,
            error: None,
            attach_error: None,
            mode: composer::Mode::Queue,
            composer,
            generation: 0,
        }
    }
}

fn chat_title(v: &Value) -> String {
    let t = v["title"].as_str().unwrap_or("").trim();
    if t.is_empty() {
        "Conversation".into()
    } else {
        t.to_owned()
    }
}

impl Workspace {
    pub(in crate::shell) fn knowledge_dock_host(&self) -> DockHost {
        let k = &self.knowledge;
        let page_id = k.id.clone().filter(|s| !s.is_empty());
        let page_title = page_id
            .as_ref()
            .and_then(|_| k.page["title"].as_str().map(str::to_owned));
        let page_path = page_id
            .as_ref()
            .and_then(|_| k.page["path"].as_str().map(str::to_owned));
        let screen_label = if k.graph_open {
            "Graph".into()
        } else {
            k.home.screen_label()
        };
        DockHost::Knowledge {
            page_id,
            page_title,
            page_path,
            screen_label,
        }
    }

    pub(in crate::shell) fn document_dock_host(&self) -> Option<DockHost> {
        let Some(Route::Page(
            kind @ (hub::Destination::Slides
            | hub::Destination::Designs
            | hub::Destination::Canvases
            | hub::Destination::Sheets),
        )) = self.route()
        else {
            return None;
        };
        let id = self.selected(kind).to_owned();
        if id.is_empty() {
            return None;
        }
        // The route changes before its request returns. Never pair the new
        // document ID with a cached title or conversation from another document.
        let metadata = match kind {
            hub::Destination::Designs => self.hub.data("Design"),
            hub::Destination::Sheets => &self.hub.data("Workbook")["workbook"],
            _ => self.hub.data("Canvas"),
        };
        if metadata["id"] != id {
            return None;
        }
        let (title, linked_chat_id) = match kind {
            hub::Destination::Designs => {
                let meta = self.hub.data("Design");
                (
                    meta["title"].as_str().unwrap_or("Design").to_owned(),
                    meta["chat_id"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned),
                )
            }
            hub::Destination::Sheets => {
                let wb = &self.hub.data("Workbook")["workbook"];
                (wb["title"].as_str().unwrap_or("Workbook").to_owned(), None)
            }
            _ => {
                let meta = self.hub.data("Canvas");
                (
                    meta["title"].as_str().unwrap_or(kind.name()).to_owned(),
                    meta["chat_id"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned),
                )
            }
        };
        Some(DockHost::Document {
            kind,
            doc_id: id,
            title,
            linked_chat_id,
        })
    }

    pub(in crate::shell) fn sync_knowledge_dock_chat(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let page_id = self.knowledge.id.clone().filter(|s| !s.is_empty());
        let scope = page_id
            .as_ref()
            .map_or_else(|| "app:knowledge".to_owned(), |id| format!("page:{id}"));
        let linked = if page_id.is_some() {
            self.knowledge.page["chat_id"]
                .as_str()
                .or_else(|| self.knowledge.page["chat_session_id"].as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        } else {
            self.knowledge.dock_chat.general_chat_id.clone()
        };

        let dc = &mut self.knowledge.dock_chat;
        if dc.scope != scope || (!dc.creating && dc.active_chat_id.is_none() && linked.is_some()) {
            dc.switch(scope.clone(), linked, w, cx);
        }
        let target_chat = dc.active_chat_id.clone();
        self.fetch_dock_scope_chats(true, scope.clone(), w, cx);
        if page_id.is_some() {
            self.fetch_dock_scope_chats(true, "app:knowledge".into(), w, cx);
        }
        if let Some(chat_id) = target_chat {
            self.connect_dock_stream(true, chat_id, w, cx);
        }
    }

    pub(in crate::shell) fn sync_document_dock_chat(
        &mut self,
        prefill_brief: Option<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(DockHost::Document {
            kind,
            doc_id,
            linked_chat_id,
            ..
        }) = self.document_dock_host()
        else {
            return;
        };
        let scope = if kind == hub::Destination::Sheets {
            format!("sheet:{doc_id}")
        } else {
            format!("canvas:{doc_id}")
        };
        let dc = &mut self.doc_chat;
        if dc.scope != scope
            || (!dc.creating && dc.active_chat_id.is_none() && linked_chat_id.is_some())
        {
            dc.switch(scope.clone(), linked_chat_id, w, cx);
        }
        if let Some(brief) = prefill_brief.filter(|b| !b.trim().is_empty()) {
            dc.composer.update(cx, |s, cx| {
                let prior = s.value();
                s.set_value(
                    if prior.is_empty() {
                        brief
                    } else {
                        format!("{prior}\n{brief}")
                    },
                    w,
                    cx,
                );
                s.focus(w, cx);
            });
        }
        let target_chat = self.doc_chat.active_chat_id.clone();
        self.fetch_dock_scope_chats(false, scope, w, cx);
        if let Some(chat_id) = target_chat {
            self.connect_dock_stream(false, chat_id, w, cx);
        }
    }

    fn fetch_dock_scope_chats(
        &self,
        for_knowledge: bool,
        scope: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.client.is_none() {
            return;
        }
        let stamp = self.dock(for_knowledge).stamp();
        let qs = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("scope", &scope)
            .finish();
        self.request(
            Method::GET,
            format!("/api/v1/dock-chats?{qs}"),
            None,
            w,
            cx,
            move |ws, res, w, cx| {
                let Ok(val) = res else { return };
                let chats = val["chats"].as_array().cloned().unwrap_or_default();
                let dc = if for_knowledge {
                    &mut ws.knowledge.dock_chat
                } else {
                    &mut ws.doc_chat
                };
                if dc.stamp() != stamp {
                    return;
                }
                if dc.scope == scope {
                    dc.primary_chats = chats;
                    if !dc.creating
                        && dc.active_chat_id.is_none()
                        && dc.composer.read(cx).value().is_empty()
                        && let Some(first_id) = dc
                            .primary_chats
                            .first()
                            .and_then(|c| c["id"].as_str())
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                    {
                        dc.switch(scope, Some(first_id.clone()), w, cx);
                        ws.connect_dock_stream(for_knowledge, first_id, w, cx);
                        return;
                    }
                } else if for_knowledge && scope == "app:knowledge" {
                    dc.secondary_chats = chats;
                }
                cx.notify();
            },
        );
    }

    fn connect_dock_stream(
        &mut self,
        for_knowledge: bool,
        chat_id: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.client.is_none() || !self.dock_matches(for_knowledge) {
            return;
        }
        let i = self
            .pages
            .iter()
            .position(|p| p.existing.as_ref() == Some(&chat_id))
            .unwrap_or_else(|| {
                let mut d = Document::new(Page::chat("Companion chat"), false, w, cx);
                d.dock_only = true;
                d.existing = Some(chat_id);
                self.pages.push(d);
                self.pages.len() - 1
            });
        if self.pages[i].deleted {
            return;
        }
        if self.pages[i].session.is_none() {
            self.attach_chat(i, w, cx);
        }
        self.sync_permissions(i, w, cx);
        self.sync_cards(i, w, cx);
        self.sync_activity(i, w, cx);
    }

    pub(super) fn dock(&self, knowledge: bool) -> &DockChatState {
        if knowledge {
            &self.knowledge.dock_chat
        } else {
            &self.doc_chat
        }
    }

    pub(super) fn dock_mut(&mut self, knowledge: bool) -> &mut DockChatState {
        if knowledge {
            &mut self.knowledge.dock_chat
        } else {
            &mut self.doc_chat
        }
    }

    fn dock_matches(&self, knowledge: bool) -> bool {
        if knowledge {
            self.nav.current() == NOTE
                && self.knowledge.dock_chat.scope
                    == self
                        .knowledge
                        .id
                        .as_ref()
                        .filter(|id| !id.is_empty())
                        .map_or_else(|| "app:knowledge".into(), |id| format!("page:{id}"))
        } else if let Some(DockHost::Document { kind, doc_id, .. }) = self.document_dock_host() {
            let prefix = if kind == hub::Destination::Sheets {
                "sheet"
            } else {
                "canvas"
            };
            self.doc_chat.scope == format!("{prefix}:{doc_id}")
        } else {
            false
        }
    }

    pub(super) fn dock_page(&self, knowledge: bool) -> Option<usize> {
        let id = self.dock(knowledge).active_chat_id.as_ref()?;
        self.pages
            .iter()
            .position(|p| !p.deleted && p.existing.as_ref() == Some(id))
    }

    pub(super) fn visible_chat(&self) -> usize {
        let current = self.nav.current();
        let k = current == NOTE;
        if (if k {
            self.knowledge_chat_visible()
        } else {
            self.doc_inspector_open
        }) && self.dock_matches(k)
            && let Some(i) = self.dock_page(k)
        {
            i
        } else {
            current
        }
    }

    pub(super) fn receive_dock(
        &mut self,
        i: usize,
        update: &Update,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for k in [true, false] {
            if self.dock_page(k) != Some(i) {
                continue;
            }
            let dc = self.dock_mut(k);
            if matches!(
                update,
                Update::Accepted(..) | Update::Settled(..) | Update::Failed(..)
            ) {
                dc.mode = composer::Mode::Queue;
                dc.composer.update(cx, |input, cx| {
                    input.set_placeholder("Ask a persona…", w, cx)
                });
            }
            match update {
                Update::Accepted(text, _)
                    if dc.sending.as_ref().is_some_and(|(sent, _)| sent == text) =>
                {
                    if let Some((_, raw)) = dc.sending.take()
                        && raw == dc.composer.read(cx).value().as_ref()
                    {
                        dc.composer.update(cx, |s, cx| s.set_value("", w, cx));
                    }
                }
                Update::Failed(_) => dc.sending = None,
                Update::Settled(..)
                    if self.pages[i].dock_send.is_none()
                        && self.pages[i].session.as_ref().is_some_and(|s| s.busy)
                        && self.dock_matches(k) =>
                {
                    if k {
                        self.sync_knowledge(w, cx)
                    } else {
                        self.refresh_hub(w, cx)
                    }
                }
                _ => {}
            }
        }
    }

    pub(super) fn dock_reply(
        &mut self,
        text: &str,
        send: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let k = self.nav.current() == NOTE;
        let dc = self.dock_mut(k);
        if !dc.composer.read(cx).value().is_empty() {
            dc.error = Some("Finish your draft before adding a reply.".into());
            cx.notify();
            return;
        }
        dc.composer.update(cx, |s, cx| {
            s.set_value(text.to_owned(), w, cx);
            s.focus(w, cx)
        });
        if send {
            if k {
                self.submit_knowledge_dock_chat(None, w, cx)
            } else {
                self.submit_document_dock_chat(None, w, cx)
            }
        }
    }

    pub(in crate::shell) fn select_dock_chat(
        &mut self,
        for_knowledge: bool,
        chat_id: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.dock_matches(for_knowledge) {
            return;
        }
        let dc = self.dock_mut(for_knowledge);
        dc.switch(dc.scope.clone(), Some(chat_id.clone()), w, cx);
        if for_knowledge {
            self.knowledge.dock_chat.attach_error = None;
            if let Some(page_id) = self.knowledge.id.clone().filter(|s| !s.is_empty()) {
                self.attach_chat_to_knowledge_page(page_id, chat_id.clone(), w, cx);
            } else {
                self.knowledge.dock_chat.general_chat_id = Some(chat_id.clone());
                self.pin_dock_chat(true, "app:knowledge".into(), chat_id.clone(), w, cx);
            }
        } else {
            let scope = self.doc_chat.scope.clone();

            if !scope.is_empty() {
                self.pin_dock_chat(false, scope, chat_id.clone(), w, cx);
            }
        }
        self.connect_dock_stream(for_knowledge, chat_id, w, cx);
        cx.notify();
    }

    fn attach_chat_to_knowledge_page(
        &self,
        page_id: String,
        chat_id: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let stamp = self.knowledge.dock_chat.stamp();
        self.note_request(
            Method::PUT,
            format!("/api/v1/knowledge/pages/{page_id}/chat"),
            Some(json!({ "chat_id": chat_id })),
            w,
            cx,
            move |ws, res, w, cx| {
                if ws.knowledge.dock_chat.stamp() != stamp || !ws.dock_matches(true) {
                    return;
                }
                match res {
                    Ok(updated) => {
                        if ws.knowledge.id.as_deref() == Some(page_id.as_str())
                            && updated["id"].as_str() == Some(page_id.as_str())
                        {
                            ws.knowledge.page["chat_id"] = updated["chat_id"].clone();
                            ws.knowledge.dock_chat.attach_error = None;
                            ws.fetch_dock_scope_chats(true, format!("page:{page_id}"), w, cx);
                        }
                    }
                    Err(_) => {
                        ws.knowledge.dock_chat.attach_error =
                            Some("Couldn’t link this chat to the page.".into());
                    }
                }
                cx.notify();
            },
        );
    }

    fn pin_dock_chat(
        &self,
        for_knowledge: bool,
        scope: String,
        chat_id: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let scope_clone = scope.clone();
        self.request(
            Method::POST,
            "/api/v1/dock-chats".into(),
            Some(json!({ "scope": scope, "chat_id": chat_id })),
            w,
            cx,
            move |ws, res, w, cx| {
                if res.is_ok() {
                    ws.fetch_dock_scope_chats(for_knowledge, scope_clone, w, cx);
                }
            },
        );
    }

    pub(in crate::shell) fn start_new_dock_chat(
        &mut self,
        for_knowledge: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.create_dock_chat(for_knowledge, None, w, cx)
    }

    fn create_dock_chat(
        &mut self,
        for_knowledge: bool,
        pending: Option<(String, Vec<Value>, Option<String>)>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.dock_matches(for_knowledge) {
            return;
        }
        let stamp = self.dock(for_knowledge).stamp();
        let (creating, persona_id, title) = if for_knowledge {
            let dc = &self.knowledge.dock_chat;
            let pid = dc
                .preferred_persona_id
                .clone()
                .or_else(|| self.default_persona());
            let title = self.knowledge.page["title"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or("Knowledge")
                .to_owned();
            (dc.creating, pid, title)
        } else {
            let dc = &self.doc_chat;
            let pid = dc
                .preferred_persona_id
                .clone()
                .or_else(|| self.default_persona());
            let title = self
                .document_dock_host()
                .and_then(|h| match h {
                    DockHost::Document { title, .. } => Some(title),
                    _ => None,
                })
                .unwrap_or_else(|| "Document".into());
            (dc.creating, pid, title)
        };
        if creating || self.client.is_none() {
            return;
        }
        if for_knowledge {
            self.knowledge.dock_chat.creating = true;
            self.knowledge.dock_chat.error = None;
        } else {
            self.doc_chat.creating = true;
            self.doc_chat.error = None;
        }
        let mut payload = json!({
            "hidden": true,
            "title": title,
        });
        if let Some(pid) = persona_id {
            payload["persona_id"] = json!(pid);
        }
        self.request(
            Method::POST,
            "/api/v1/chats".into(),
            Some(payload),
            w,
            cx,
            move |ws, res, w, cx| {
                if ws.dock(for_knowledge).stamp() != stamp {
                    return;
                }
                if !ws.dock_matches(for_knowledge) {
                    ws.dock_mut(for_knowledge).creating = false;
                    return;
                }
                if for_knowledge {
                    ws.knowledge.dock_chat.creating = false;
                } else {
                    ws.doc_chat.creating = false;
                }
                match res {
                    Ok(val) => {
                        let chat = val.get("chat").unwrap_or(&val);
                        if let Some(id) = chat["id"].as_str().filter(|s| !s.is_empty()) {
                            let draft =
                                ws.dock(for_knowledge).composer.read(cx).value().to_string();
                            let old_key = (ws.dock(for_knowledge).scope.clone(), None);
                            ws.select_dock_chat(for_knowledge, id.to_owned(), w, cx);
                            if let Some((text, refs, raw)) = pending {
                                let dc = ws.dock_mut(for_knowledge);
                                dc.drafts.remove(&old_key);
                                dc.composer.update(cx, |s, cx| s.set_value(draft, w, cx));
                                ws.dispatch_dock_message(for_knowledge, text, refs, raw, cx);
                            }
                        } else {
                            let dc = if for_knowledge {
                                &mut ws.knowledge.dock_chat
                            } else {
                                &mut ws.doc_chat
                            };
                            dc.error = Some("Server returned an invalid chat ID.".into());
                        }
                    }
                    Err(e) => {
                        let dc = if for_knowledge {
                            &mut ws.knowledge.dock_chat
                        } else {
                            &mut ws.doc_chat
                        };
                        dc.error = Some(e.into());
                    }
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    pub(in crate::shell) fn submit_knowledge_dock_chat(
        &mut self,
        override_prompt: Option<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.dock_matches(true)
            || self.knowledge.dock_chat.creating
            || self.knowledge.dock_chat.sending.is_some()
        {
            return;
        }
        let from_editor = override_prompt.is_none();
        let raw = override_prompt.unwrap_or_else(|| {
            self.knowledge
                .dock_chat
                .composer
                .read(cx)
                .value()
                .to_string()
        });
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }
        if from_editor && self.dock_intervention(true, &raw, w, cx) {
            return;
        }
        let k = &self.knowledge;
        let page_id = k.id.clone().filter(|s| !s.is_empty());
        let page_title = page_id
            .as_ref()
            .and_then(|_| k.page["title"].as_str().map(str::to_owned));
        let page_path = page_id
            .as_ref()
            .and_then(|_| k.page["path"].as_str().map(str::to_owned));
        let saved_body = page_id
            .as_ref()
            .and_then(|_| k.page["body_md"].as_str().map(str::to_owned));
        let unsaved_draft = if page_id.is_some() && k.editable() && k.dirty {
            Some(k.editor.read(cx).value().to_string())
        } else {
            None
        };
        let screen = if page_id.is_none() {
            Some(if k.graph_open {
                "Graph".into()
            } else {
                k.home.screen_label()
            })
        } else {
            None
        };
        let prepared = cc_chat_work_companion_knowledge_context_body(
            trimmed.to_owned(),
            page_path,
            page_title,
            screen,
            unsaved_draft,
            saved_body,
        );
        let mut refs = Vec::new();
        if let Some(pid) = page_id {
            refs.push(json!({ "id": pid, "kind": "page" }));
        }
        let draft = from_editor.then_some(raw);
        if self.knowledge.dock_chat.active_chat_id.is_none() {
            self.create_dock_chat(true, Some((prepared, refs, draft)), w, cx);
        } else {
            self.dispatch_dock_message(true, prepared, refs, draft, cx);
        }
    }

    pub(in crate::shell) fn submit_document_dock_chat(
        &mut self,
        override_prompt: Option<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.dock_matches(false) || self.doc_chat.creating || self.doc_chat.sending.is_some() {
            return;
        }
        let from_editor = override_prompt.is_none();
        let raw =
            override_prompt.unwrap_or_else(|| self.doc_chat.composer.read(cx).value().to_string());
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }
        if from_editor && self.dock_intervention(false, &raw, w, cx) {
            return;
        }
        let Some(DockHost::Document {
            kind,
            doc_id,
            title,
            ..
        }) = self.document_dock_host()
        else {
            return;
        };

        let mut prepared = trimmed.to_owned();
        let mut refs = Vec::new();
        match kind {
            hub::Destination::Designs => {
                let mut selection = Value::Null;
                if let Some(doc) = self
                    .hub
                    .tools
                    .pages
                    .document
                    .as_ref()
                    .filter(|d| d.kind == hub::Destination::Designs && d.id == doc_id)
                {
                    let pages = doc.json["pages"].as_array();
                    let page = pages.and_then(|p| p.get(doc.index));
                    let page_id = page.and_then(|p| p["id"].as_str()).unwrap_or("").to_owned();
                    let mut selected_ids = doc.canvas.selected_ids.clone();
                    if selected_ids.is_empty()
                        && let Some(sel_idx) = doc.canvas.selected
                        && let Some(node_id) = page
                            .and_then(|p| p["children"].as_array())
                            .and_then(|c| c.get(sel_idx))
                            .and_then(|n| n["id"].as_str())
                    {
                        selected_ids.push(node_id.to_owned());
                    }
                    let (vx, vy, vw, vh) = doc.canvas.bounds.unwrap_or((0., 0., 1200., 800.));
                    let zoom = doc.canvas.zoom.unwrap_or(1.);
                    if !page_id.is_empty() {
                        selection = json!({
                            "page": page_id,
                            "nodes": selected_ids,
                            "viewport": {
                                "x": vx,
                                "y": vy,
                                "w": vw,
                                "h": vh,
                                "zoom": zoom,
                            }
                        });
                    }
                }
                let mut ctx = json!({ "id": doc_id, "kind": "canvas" });
                if !selection.is_null() {
                    ctx["selection"] = selection;
                }
                refs.push(ctx);
            }
            hub::Destination::Slides | hub::Destination::Canvases => {
                refs.push(json!({ "id": doc_id, "kind": "canvas" }));
                if kind == hub::Destination::Slides
                    && let Some(doc) = self
                        .hub
                        .tools
                        .pages
                        .document
                        .as_ref()
                        .filter(|d| d.kind == hub::Destination::Slides && d.id == doc_id)
                {
                    prepared.push_str(&format!(
                        "\n\n<!-- vesper:slides-context -->\nViewing deck \"{}\" (slide {}).",
                        title,
                        doc.index + 1
                    ));
                }
            }
            hub::Destination::Sheets => {
                let sheet_ctx = self.sheets_companion_context(&doc_id, &title);
                prepared.push_str(&sheet_ctx);
            }
            _ => {}
        }

        let draft = from_editor.then_some(raw);
        if self.doc_chat.active_chat_id.is_none() {
            self.create_dock_chat(false, Some((prepared, refs, draft)), w, cx);
        } else {
            self.dispatch_dock_message(false, prepared, refs, draft, cx);
        }
    }

    pub(super) fn choose_dock_mode(
        &mut self,
        i: usize,
        k: bool,
        mode: composer::Mode,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dock_page(k) != Some(i) {
            return;
        }
        let label = vesper_client_chat::chat::composer_modes::cc_chat_send_mode_placeholder(
            mode,
            self.pages[i].speaker(self.account.demo),
        );
        let dc = self.dock_mut(k);
        dc.mode = mode;
        dc.error = None;
        dc.composer.update(cx, |input, cx| {
            input.set_placeholder(label, w, cx);
            input.focus(w, cx)
        });
        cx.notify()
    }
    fn dock_intervention(
        &mut self,
        k: bool,
        raw: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(i) = self.dock_page(k) else {
            return false;
        };
        if !self.pages[i].session.as_ref().is_some_and(|s| s.busy) {
            return false;
        }
        let dc = self.dock(k);
        if dc.mode == composer::Mode::Interrupt {
            return false;
        }
        if dc.mode == composer::Mode::Steer && !self.steer_available(i) {
            self.dock_mut(k).error =
                Some("Live steering unavailable. Choose Queue or Interrupt.".into());
            cx.notify();
            return true;
        }
        let action = match dc.mode {
            composer::Mode::Steer => "steer",
            composer::Mode::Aside => "asides",
            _ => "followups",
        };
        let stamp = dc.stamp();
        let Some(chat) = self.pages[i].existing.clone() else {
            return true;
        };
        if self.pages[i].archived || self.pages[i].mutating || self.pages[i].pending_send() {
            return true;
        }
        let raw = raw.to_owned();
        self.pages[i].mutating = true;
        self.request(
            Method::POST,
            format!("/api/v1/chats/{chat}/{action}"),
            Some(json!({"body":raw.trim()})),
            w,
            cx,
            move |ws, result, w, cx| {
                if ws.pages.get(i).and_then(|p| p.existing.as_ref()) != Some(&chat) {
                    return;
                }
                ws.pages[i].mutating = false;
                if ws.dock(k).stamp() != stamp {
                    cx.notify();
                    return;
                }
                let dc = ws.dock_mut(k);
                match result {
                    Ok(_) => {
                        dc.error = None;
                        dc.mode = composer::Mode::Queue;
                        dc.composer.update(cx, |input, cx| {
                            if input.value().as_ref() == raw {
                                input.set_value("", w, cx)
                            }
                            input.set_placeholder("Ask a persona…", w, cx)
                        });
                        ws.refresh_context(i, w, cx)
                    }
                    Err(err) => dc.error = Some(format!("{err} · Draft kept")),
                }
                cx.notify()
            },
        );
        true
    }

    fn dispatch_dock_message(
        &mut self,
        k: bool,
        text: String,
        context_refs: Vec<Value>,
        draft: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(i) = self.dock_page(k) else { return };
        let interrupt = draft.is_some() && self.dock(k).mode == composer::Mode::Interrupt;
        let persona = self.dock(k).preferred_persona_id.clone();
        let d = &mut self.pages[i];
        if d.pending_send() || d.deleted {
            return;
        }
        let Some(s) = d.session.as_mut() else { return };
        if d.archived
            || d.mutating
            || d.dock_send.is_some()
            || (s.busy && !interrupt)
            || s.proposal.is_some()
        {
            return;
        }
        s.enqueue(Intent::Send {
            delivery: None,
            text: text.clone(),
            options: Box::new(Choices {
                persona,
                context_refs,
                ..Default::default()
            }),
            edit: false,
        });
        if s.busy {
            d.dock_send = Some(text.clone());
            let dc = self.dock_mut(k);
            dc.error = None;
            dc.sending = draft.map(|raw| (text, raw));
        }
        cx.notify();
    }

    fn toggle_design_direct_edit(
        &mut self,
        design_id: String,
        next_direct: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.doc_chat.updating_settings {
            return;
        }
        self.doc_chat.updating_settings = true;
        self.request(
            Method::PATCH,
            format!("/api/v1/designs/{design_id}/settings"),
            Some(json!({ "direct_edit": next_direct })),
            w,
            cx,
            move |ws, res, w, cx| {
                ws.doc_chat.updating_settings = false;
                match res {
                    Ok(_) => ws.refresh_hub(w, cx),
                    Err(e) => ws.doc_chat.error = Some(e.into()),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn default_persona(&self) -> Option<String> {
        self.personas.first().map(|p| p.id.clone())
    }

    pub(in crate::shell) fn render_dock_chat(
        &self,
        for_knowledge: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let dc = if for_knowledge {
            &self.knowledge.dock_chat
        } else {
            &self.doc_chat
        };
        let host = if for_knowledge {
            Some(self.knowledge_dock_host())
        } else {
            self.document_dock_host()
        };

        if !for_knowledge && !self.dock_matches(false) {
            return div()
                .p_3()
                .child("Waiting for the selected document. Refresh if loading failed.");
        }
        let welcome: CcChatDockedWelcome = match &host {
            Some(DockHost::Knowledge {
                page_title,
                screen_label,
                ..
            }) => cc_chat_work_companion_knowledge_welcome(
                page_title.clone(),
                page_title.is_none().then(|| screen_label.clone()),
            ),
            Some(DockHost::Document { kind, title, .. }) => match kind {
                hub::Destination::Designs => CcChatDockedWelcome {
                    where_text: format!("on \u{201C}{title}\u{201D}"),
                    intro: "Select nodes on the canvas or describe what to iterate on.".into(),
                    starters: vec![
                        CcChatDockedStarter {
                            id: "critique".into(),
                            icon: "eye".into(),
                            title: "Critique layout & hierarchy".into(),
                            prompt: "Review this design's visual hierarchy, spacing, and contrast and propose concrete improvements.".into(),
                        },
                        CcChatDockedStarter {
                            id: "wire".into(),
                            icon: "link".into(),
                            title: "Add prototype flow".into(),
                            prompt: "Wire interactive prototype transitions between the frames on this page.".into(),
                        },
                    ],
                },
                hub::Destination::Slides => CcChatDockedWelcome {
                    where_text: format!("on \u{201C}{title}\u{201D}"),
                    intro: "Ask for slide edits, speaker notes, tighter copy, or new layouts.".into(),
                    starters: vec![
                        CcChatDockedStarter {
                            id: "notes".into(),
                            icon: "doc".into(),
                            title: "Draft speaker notes".into(),
                            prompt: "Write concise, natural speaker notes for each slide in this deck.".into(),
                        },
                        CcChatDockedStarter {
                            id: "tighten".into(),
                            icon: "sparkles".into(),
                            title: "Tighten slide copy".into(),
                            prompt: "Tighten the headlines and bullets on this slide so every point lands clearly.".into(),
                        },
                    ],
                },
                hub::Destination::Sheets => CcChatDockedWelcome {
                    where_text: format!("on \u{201C}{title}\u{201D}"),
                    intro: "Ask a persona to write formulas, propose cell edits, or add charts.".into(),
                    starters: vec![
                        CcChatDockedStarter {
                            id: "formulas".into(),
                            icon: "table".into(),
                            title: "Add summary formulas".into(),
                            prompt: "Propose summary totals and key ratios for the active sheet.".into(),
                        },
                    ],
                },
                _ => CcChatDockedWelcome {
                    where_text: format!("on \u{201C}{title}\u{201D}"),
                    intro: "Ask for edits, suggestions, or a structural review.".into(),
                    starters: vec![
                        CcChatDockedStarter {
                            id: "polish".into(),
                            icon: "pencil".into(),
                            title: "Review & tighten draft".into(),
                            prompt: "Review this document for clarity and structure and suggest targeted improvements.".into(),
                        },
                    ],
                },
            },
            None => CcChatDockedWelcome {
                where_text: "Companion Chat".into(),
                intro: "Open a document to collaborate with a persona.".into(),
                starters: vec![],
            },
        };

        let active_id = dc.active_chat_id.clone();
        let active_label = active_id
            .as_deref()
            .and_then(|id| {
                dc.primary_chats
                    .iter()
                    .chain(dc.secondary_chats.iter())
                    .find(|c| c["id"].as_str() == Some(id))
                    .map(chat_title)
            })
            .unwrap_or_else(|| {
                if active_id.is_some() {
                    "Linked chat".into()
                } else {
                    "No chat selected".into()
                }
            });

        let owner = cx.weak_entity();
        let primary_list = dc.primary_chats.clone();
        let secondary_list = dc.secondary_chats.clone();
        let primary_section_label = if for_knowledge && self.knowledge.id.is_some() {
            "This page"
        } else if for_knowledge {
            "Knowledge"
        } else {
            "Document chats"
        };

        let switcher_btn = Button::new(if for_knowledge {
            "kn-dock-switcher"
        } else {
            "doc-dock-switcher"
        })
        .ghost()
        .small()
        .label(active_label)
        .dropdown_menu_with_anchor(Anchor::TopLeft, move |mut menu, _, _| {
            if !primary_list.is_empty() {
                menu = menu.label(primary_section_label);
                for c in &primary_list {
                    if let Some(cid) = c["id"].as_str().filter(|s| !s.is_empty()) {
                        let cid = cid.to_owned();
                        let label = chat_title(c);
                        let owner = owner.clone();
                        menu = menu.item(PopupMenuItem::new(label).on_click(move |_, w, cx| {
                            let _ = owner.update(cx, |ws, cx| {
                                ws.select_dock_chat(for_knowledge, cid.clone(), w, cx);
                            });
                        }));
                    }
                }
            }
            if for_knowledge && !secondary_list.is_empty() {
                let primary_ids: std::collections::HashSet<&str> = primary_list
                    .iter()
                    .filter_map(|c| c["id"].as_str())
                    .collect();
                let filtered: Vec<&Value> = secondary_list
                    .iter()
                    .filter(|c| c["id"].as_str().is_some_and(|id| !primary_ids.contains(id)))
                    .collect();
                if !filtered.is_empty() {
                    menu = menu.separator().label("Elsewhere in Knowledge");
                    for c in filtered {
                        if let Some(cid) = c["id"].as_str().filter(|s| !s.is_empty()) {
                            let cid = cid.to_owned();
                            let label = chat_title(c);
                            let owner = owner.clone();
                            menu =
                                menu.item(PopupMenuItem::new(label).on_click(move |_, w, cx| {
                                    let _ = owner.update(cx, |ws, cx| {
                                        ws.select_dock_chat(for_knowledge, cid.clone(), w, cx);
                                    });
                                }));
                        }
                    }
                }
            }
            let owner_new = owner.clone();
            menu.separator()
                .item(PopupMenuItem::new("New chat").on_click(move |_, w, cx| {
                    let _ = owner_new.update(cx, |ws, cx| {
                        ws.start_new_dock_chat(for_knowledge, w, cx);
                    });
                }))
        });

        let persona_name = dc
            .preferred_persona_id
            .as_deref()
            .and_then(|id| self.personas.iter().find(|p| p.id == id))
            .or_else(|| self.personas.first())
            .map_or_else(|| "Persona".to_owned(), |p| p.name.clone());
        let personas = self
            .personas
            .iter()
            .filter(|p| !self.hidden_personas.contains(&p.id))
            .map(|p| (p.id.clone(), p.name.clone()))
            .collect::<Vec<_>>();
        let persona_owner = cx.weak_entity();

        let top_bar = div()
            .flex()
            .items_center()
            .gap_1()
            .px_3()
            .py(px(6.))
            .border_b_1()
            .border_color(rgb(hig::LINE))
            .child(div().flex_1().min_w_0().child(switcher_btn))
            .when(!personas.is_empty(), |bar| {
                bar.child(
                    Button::new(if for_knowledge {
                        "kn-dock-persona"
                    } else {
                        "doc-dock-persona"
                    })
                    .ghost()
                    .small()
                    .label(persona_name)
                    .dropdown_menu_with_anchor(
                        Anchor::TopRight,
                        move |mut menu, _, _| {
                            for (pid, pname) in &personas {
                                let pid = pid.clone();
                                let owner = persona_owner.clone();
                                menu = menu.item(PopupMenuItem::new(pname.clone()).on_click(
                                    move |_, _, cx| {
                                        let _ = owner.update(cx, |ws, cx| {
                                            if for_knowledge {
                                                ws.knowledge.dock_chat.preferred_persona_id =
                                                    Some(pid.clone());
                                            } else {
                                                ws.doc_chat.preferred_persona_id =
                                                    Some(pid.clone());
                                            }
                                            cx.notify();
                                        });
                                    },
                                ));
                            }
                            menu
                        },
                    ),
                )
            })
            .child(
                tool("New companion chat", Icon::new(Glyph::Plus).size(px(13.)))
                    .w(px(24.))
                    .h(px(24.))
                    .disabled(dc.creating)
                    .debug_selector(move || {
                        if for_knowledge {
                            "kn-dock-new-chat".into()
                        } else {
                            "doc-dock-new-chat".into()
                        }
                    })
                    .on_click(cx.listener(move |ws, _, w, cx| {
                        ws.start_new_dock_chat(for_knowledge, w, cx);
                    })),
            )
            .when_some(active_id.clone(), |bar, cid| {
                bar.child(
                    tool(
                        "Open full chat",
                        Icon::new(Glyph::ExternalLink).size(px(13.)),
                    )
                    .w(px(24.))
                    .h(px(24.))
                    .on_click(cx.listener(move |ws, _, w, cx| {
                        ws.hub_open(&format!("/chat/{cid}"), w, cx);
                    })),
                )
            });

        // Context chips bar
        let mut chips = div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap_1()
            .px_3()
            .py(px(5.))
            .border_b_1()
            .border_color(rgb(hig::LINE))
            .text_size(px(12.))
            .text_color(rgb(MUTED));

        match &host {
            Some(DockHost::Knowledge {
                page_title: Some(title),
                ..
            }) => {
                let dirty = self.knowledge.editable() && self.knowledge.dirty;
                chips = chips.child(
                    div()
                        .px_2()
                        .py(px(2.))
                        .rounded_full()
                        .bg(rgb(BG))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .truncate()
                        .child(if dirty {
                            format!("Page: {title} · unsaved draft")
                        } else {
                            format!("Page: {title}")
                        }),
                );
            }
            Some(DockHost::Knowledge { screen_label, .. }) => {
                chips = chips.child(
                    div()
                        .px_2()
                        .py(px(2.))
                        .rounded_full()
                        .bg(rgb(BG))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .child(format!("On: {screen_label}")),
                );
            }
            Some(DockHost::Document {
                kind: hub::Destination::Designs,
                doc_id,
                ..
            }) => {
                let direct = self.hub.data("Design")["settings"]["direct_edit"] == true;
                let design_id = doc_id.clone();
                chips = chips.child(
                    Button::new("design-direct-toggle")
                        .small()
                        .debug_selector(|| "design-direct-toggle".into())
                        .label(if direct { "Mode: Direct" } else { "Mode: Suggests" })
                        .disabled(dc.updating_settings)
                        .tooltip(
                            "Suggests: persona edits wait as reviewable proposals. Direct: edits apply at once.",
                        )
                        .on_click(cx.listener(move |ws, _, w, cx| {
                            ws.toggle_design_direct_edit(design_id.clone(), !direct, w, cx);
                        })),
                );
                if let Some(doc) = self
                    .hub
                    .tools
                    .pages
                    .document
                    .as_ref()
                    .filter(|d| d.kind == hub::Destination::Designs)
                {
                    let count = if !doc.canvas.selected_ids.is_empty() {
                        doc.canvas.selected_ids.len()
                    } else if doc.canvas.selected.is_some() {
                        1
                    } else {
                        0
                    };
                    if count > 0 {
                        chips = chips.child(div().child(if count == 1 {
                            "1 layer selected".to_owned()
                        } else {
                            format!("{count} layers selected")
                        }));
                    }
                }
            }
            Some(DockHost::Document { kind, title, .. }) => {
                chips = chips.child(
                    div()
                        .px_2()
                        .py(px(2.))
                        .rounded_full()
                        .bg(rgb(BG))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .truncate()
                        .child(format!("{}: {title}", kind.name())),
                );
            }
            None => {}
        }

        // Messages or Welcome
        let mut body = div()
            .id(if for_knowledge {
                "kn-dock-messages"
            } else {
                "doc-dock-messages"
            })
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_3()
            .flex()
            .flex_col()
            .gap_2();

        if let Some(attach_err) = &dc.attach_error {
            body = body.child(
                div()
                    .p_2()
                    .rounded(px(6.))
                    .bg(rgb(hig::NEGATIVE))
                    .text_xs()
                    .child(attach_err.clone()),
            );
        }
        if let Some(err) = &dc.error {
            body = body.child(
                div()
                    .p_2()
                    .rounded(px(6.))
                    .bg(rgb(hig::NEGATIVE))
                    .text_xs()
                    .child(err.clone()),
            );
        }

        let page = self
            .dock_page(for_knowledge)
            .filter(|_| self.dock_matches(for_knowledge));
        let session = page.and_then(|i| self.pages[i].session.as_ref());
        let running = session.is_some_and(|s| s.busy);
        if let Some(error) = session.and_then(|s| s.error) {
            body = body.child(div().text_color(rgb(hig::BLUE)).child(error));
        }
        if page.is_none_or(|i| {
            self.pages[i].page.messages.is_empty() && self.pages[i].card_count() == 0
        }) && !running
            && session.is_none_or(|s| s.proposal.is_none())
        {
            let mut card = div()
                .p_3()
                .rounded(px(8.))
                .bg(rgb(BG))
                .border_1()
                .border_color(rgb(hig::LINE))
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(13.))
                        .child(format!("Companion Chat {}", welcome.where_text)),
                )
                .child(div().text_xs().text_color(rgb(MUTED)).child(welcome.intro));

            for (idx, starter) in welcome.starters.into_iter().enumerate() {
                let prompt = starter.prompt;
                card = card.child(
                    Button::new(("dock-starter", idx))
                        .small()
                        .label(starter.title)
                        .on_click(cx.listener(move |ws, _, w, cx| {
                            if for_knowledge {
                                ws.submit_knowledge_dock_chat(Some(prompt.clone()), w, cx);
                            } else {
                                ws.submit_document_dock_chat(Some(prompt.clone()), w, cx);
                            }
                        })),
                );
            }
            if active_id.is_none() {
                card = card.child(
                    Button::new(if for_knowledge {
                        "kn-dock-start-btn"
                    } else {
                        "doc-dock-start-btn"
                    })
                    .small()
                    .primary()
                    .disabled(dc.creating)
                    .label(if dc.creating {
                        "Starting chat…"
                    } else {
                        "Start a chat"
                    })
                    .on_click(cx.listener(move |ws, _, w, cx| {
                        ws.start_new_dock_chat(for_knowledge, w, cx);
                    })),
                );
            }
            body = body.child(card);
        }
        if let Some(i) = page {
            body = body
                .child(self.activity_strip(i, cx))
                .child(self.permission_cards(i, cx))
                .child(self.rail(i, cx));
            if let Some(s) = session
                && let Some(p) = &s.proposal
            {
                body = body.child(self.approval(s, p, cx));
            }
            if let Some(prompt) = self.pages[i].prompt {
                body = body.child(self.confirmation(i, prompt, cx));
            }
            if !self.pages[i].followups.is_empty() {
                body = body.child(self.queue_shelf(i, cx));
            }
        }

        let composer_bar = div()
            .when_some(page.filter(|_| running), |v, i| {
                v.capture_key_down(
                    cx.listener(move |ws, e, w, cx| ws.mode_key(i, Some(for_knowledge), e, w, cx)),
                )
            })
            .flex()
            .flex_col()
            .rounded(px(16.))
            .when_some(page.filter(|_| running), |v, i| {
                v.child(
                    div()
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap_1()
                        .child(self.pages[i].speaker(self.account.demo))
                        .child(self.running_model(i)),
                )
            })
            .child(Input::new(&dc.composer).small().disabled(dc.creating))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_end()
                    .gap_1()
                    .when_some(page.filter(|_| running), |v, i| {
                        v.child(self.mode_buttons(i, Some(for_knowledge), cx))
                            .child(self.stop_button(i, cx))
                    })
                    .child(
                        Button::new(if for_knowledge {
                            "kn-dock-send"
                        } else {
                            "doc-dock-send"
                        })
                        .small()
                        .primary()
                        .debug_selector(move || {
                            if for_knowledge {
                                "kn-dock-send".into()
                            } else {
                                "doc-dock-send".into()
                            }
                        })
                        .rounded_full()
                        .size(px(31.))
                        .icon(Icon::new(Glyph::ArrowUp).size(px(14.)))
                        .accessibility_label("Send message")
                        .tooltip("Send message")
                        .disabled(dc.creating || dc.sending.is_some())
                        .on_click(cx.listener(move |ws, _, w, cx| {
                            if for_knowledge {
                                ws.submit_knowledge_dock_chat(None, w, cx);
                            } else {
                                ws.submit_document_dock_chat(None, w, cx);
                            }
                        })),
                    ),
            )
            .p_2()
            .gap_1()
            .border_1()
            .border_color(rgb(hig::LINE))
            .bg(rgb(SURFACE));

        div()
            .debug_selector(move || {
                if for_knowledge {
                    "knowledge-docked-chat".into()
                } else {
                    "document-docked-chat".into()
                }
            })
            .flex()
            .flex_col()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .bg(rgb(SURFACE))
            .child(top_bar)
            .child(chips)
            .when_some(page, |v, i| v.child(self.history(i, cx)))
            .child(body.when(page.is_some(), |v| v.flex_initial().max_h(px(218.))))
            .child(composer_bar)
    }
}
