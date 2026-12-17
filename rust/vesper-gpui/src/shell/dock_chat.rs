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
    pub messages: Vec<vesper_app_core::ChatMessageItem>,
    pub live_partial: Option<String>,
    pub running: bool,
    pub creating: bool,
    pub updating_settings: bool,
    pub error: Option<String>,
    pub attach_error: Option<String>,
    pub composer: Entity<InputState>,
    pub commands: Option<async_channel::Sender<Intent>>,
    pub connected_chat_id: Option<String>,
    pub generation: u64,
    pub pending_send: Option<(String, Vec<Value>)>,
}

impl DockChatState {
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
            messages: Vec::new(),
            live_partial: None,
            running: false,
            creating: false,
            updating_settings: false,
            error: None,
            attach_error: None,
            composer,
            commands: None,
            connected_chat_id: None,
            generation: 0,
            pending_send: None,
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
        if dc.scope != scope {
            dc.scope = scope.clone();
            dc.active_chat_id = linked;
            dc.primary_chats.clear();
            dc.messages.clear();
            dc.live_partial = None;
            dc.running = false;
            dc.error = None;
            dc.attach_error = None;
        } else if dc.active_chat_id.is_none() && linked.is_some() {
            dc.active_chat_id = linked;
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
        if dc.scope != scope {
            dc.scope = scope.clone();
            dc.active_chat_id = linked_chat_id.clone();
            dc.primary_chats.clear();
            dc.secondary_chats.clear();
            dc.messages.clear();
            dc.live_partial = None;
            dc.running = false;
            dc.error = None;
            dc.attach_error = None;
        } else if dc.active_chat_id.is_none() && linked_chat_id.is_some() {
            dc.active_chat_id = linked_chat_id;
        }
        if let Some(brief) = prefill_brief.filter(|b| !b.trim().is_empty()) {
            dc.composer.update(cx, |s, cx| {
                s.set_value(brief, w, cx);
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
                if dc.scope == scope {
                    dc.primary_chats = chats;
                    if dc.active_chat_id.is_none()
                        && let Some(first_id) = dc
                            .primary_chats
                            .first()
                            .and_then(|c| c["id"].as_str())
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                    {
                        dc.active_chat_id = Some(first_id.clone());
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
        let dc = if for_knowledge {
            &mut self.knowledge.dock_chat
        } else {
            &mut self.doc_chat
        };
        if dc.connected_chat_id.as_deref() == Some(chat_id.as_str()) && dc.commands.is_some() {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        dc.generation += 1;
        let stamp = dc.generation;
        dc.connected_chat_id = Some(chat_id.clone());
        dc.messages.clear();
        dc.live_partial = None;
        dc.error = None;

        // Also issue a direct GET /api/v1/chats/{id}/messages so lightweight test fixtures
        // that mock `Work::Request` populate messages immediately alongside live SSE streams.
        let msg_chat_id = chat_id.clone();
        self.request(
            Method::GET,
            format!("/api/v1/chats/{msg_chat_id}/messages?limit=100"),
            None,
            w,
            cx,
            move |ws, res, _, cx| {
                let dc = if for_knowledge {
                    &mut ws.knowledge.dock_chat
                } else {
                    &mut ws.doc_chat
                };
                if dc.generation != stamp {
                    return;
                }
                if let Ok(val) = res
                    && dc.messages.is_empty()
                    && let Ok(parsed) = crate::live::Transcript::parse(&val)
                {
                    dc.messages = parsed.items;
                    cx.notify();
                }
            },
        );

        let (tx, rx) = client.conversation(Some(chat_id));
        let dc = if for_knowledge {
            &mut self.knowledge.dock_chat
        } else {
            &mut self.doc_chat
        };
        dc.commands = Some(tx.clone());
        if let Some((text, refs)) = dc.pending_send.take() {
            self.dispatch_dock_message(for_knowledge, text, refs, w, cx);
        }

        let epoch = self.account.epoch;
        cx.spawn_in(w, async move |this, cx| {
            while let Ok(update) = rx.recv().await {
                let keep = this
                    .update_in(cx, |ws, w, cx| {
                        if ws.account.epoch != epoch {
                            return false;
                        }
                        let dc = if for_knowledge {
                            &mut ws.knowledge.dock_chat
                        } else {
                            &mut ws.doc_chat
                        };
                        if dc.generation != stamp {
                            return false;
                        }
                        match update {
                            Update::Opened(summary) => {
                                dc.running = summary.active_run_id.is_some();
                                if let Some(pid) = summary.persona_id {
                                    dc.preferred_persona_id = Some(pid);
                                }
                            }
                            Update::Accepted(text, _) => {
                                dc.running = true;
                                dc.error = None;
                                dc.messages.push(vesper_app_core::ChatMessageItem {
                                    id: format!("local-{}", dc.messages.len()),
                                    role: "user".into(),
                                    body_md: text,
                                    persona_name: None,
                                    run_id: None,
                                    created_at: String::new(),
                                });
                            }
                            Update::Partial(text) => {
                                dc.running = true;
                                dc.live_partial = Some(text);
                            }
                            Update::Running => {
                                dc.running = true;
                            }
                            Update::Settled(transcript, _) => {
                                let was_running = dc.running || dc.live_partial.is_some();
                                dc.running = false;
                                dc.live_partial = None;
                                dc.messages = transcript.items;
                                if was_running {
                                    if for_knowledge {
                                        ws.sync_knowledge(w, cx);
                                    } else {
                                        ws.refresh_hub(w, cx);
                                    }
                                }
                            }
                            Update::Invalidated => {
                                if let Some(cmd) = &dc.commands {
                                    let _ = cmd.try_send(Intent::Refresh);
                                }
                            }
                            Update::Failed(err) => {
                                dc.running = false;
                                dc.error = Some(err.into());
                            }
                            _ => {}
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        })
        .detach();
    }

    pub(in crate::shell) fn select_dock_chat(
        &mut self,
        for_knowledge: bool,
        chat_id: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if for_knowledge {
            self.knowledge.dock_chat.active_chat_id = Some(chat_id.clone());
            self.knowledge.dock_chat.attach_error = None;
            if let Some(page_id) = self.knowledge.id.clone().filter(|s| !s.is_empty()) {
                self.attach_chat_to_knowledge_page(page_id, chat_id.clone(), w, cx);
            } else {
                self.knowledge.dock_chat.general_chat_id = Some(chat_id.clone());
                self.pin_dock_chat(true, "app:knowledge".into(), chat_id.clone(), w, cx);
            }
        } else {
            let scope = self.doc_chat.scope.clone();
            self.doc_chat.active_chat_id = Some(chat_id.clone());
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
        self.note_request(
            Method::PUT,
            format!("/api/v1/knowledge/pages/{page_id}/chat"),
            Some(json!({ "chat_id": chat_id })),
            w,
            cx,
            move |ws, res, w, cx| {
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
                if for_knowledge {
                    ws.knowledge.dock_chat.creating = false;
                } else {
                    ws.doc_chat.creating = false;
                }
                match res {
                    Ok(val) => {
                        let chat = val.get("chat").unwrap_or(&val);
                        if let Some(id) = chat["id"].as_str().filter(|s| !s.is_empty()) {
                            ws.select_dock_chat(for_knowledge, id.to_owned(), w, cx);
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
        self.knowledge
            .dock_chat
            .composer
            .update(cx, |s, cx| s.set_value("", w, cx));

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
        if self.knowledge.dock_chat.active_chat_id.is_none() {
            self.knowledge.dock_chat.pending_send = Some((prepared, refs));
            self.start_new_dock_chat(true, w, cx);
        } else {
            self.dispatch_dock_message(true, prepared, refs, w, cx);
        }
    }

    pub(in crate::shell) fn submit_document_dock_chat(
        &mut self,
        override_prompt: Option<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let raw =
            override_prompt.unwrap_or_else(|| self.doc_chat.composer.read(cx).value().to_string());
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }
        self.doc_chat
            .composer
            .update(cx, |s, cx| s.set_value("", w, cx));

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

        if self.doc_chat.active_chat_id.is_none() {
            self.doc_chat.pending_send = Some((prepared, refs));
            self.start_new_dock_chat(false, w, cx);
        } else {
            self.dispatch_dock_message(false, prepared, refs, w, cx);
        }
    }

    fn dispatch_dock_message(
        &mut self,
        for_knowledge: bool,
        text: String,
        context_refs: Vec<Value>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (chat_id, persona, commands) = {
            let dc = if for_knowledge {
                &mut self.knowledge.dock_chat
            } else {
                &mut self.doc_chat
            };
            (
                dc.active_chat_id.clone(),
                dc.preferred_persona_id.clone(),
                dc.commands.clone(),
            )
        };
        let Some(chat_id) = chat_id else {
            return;
        };
        let mut opts = Choices {
            persona,
            context_refs: context_refs.clone(),
            ..Default::default()
        };
        if let Some(cmd) = commands
            && cmd
                .try_send(Intent::Send {
                    text: text.clone(),
                    options: Box::new(opts.clone()),
                    edit: false,
                })
                .is_ok()
        {
            return;
        }
        // Fallback direct POST for test fixtures where background `Work::Open` isn't active.
        opts.files.clear();
        let mut payload = json!({ "body": text });
        if !context_refs.is_empty() {
            payload["context_refs"] = json!(context_refs);
        }
        let dc = if for_knowledge {
            &mut self.knowledge.dock_chat
        } else {
            &mut self.doc_chat
        };
        dc.messages.push(vesper_app_core::ChatMessageItem {
            id: format!("local-{}", dc.messages.len()),
            role: "user".into(),
            body_md: text.clone(),
            persona_name: None,
            run_id: None,
            created_at: String::new(),
        });
        self.request(
            Method::POST,
            format!("/api/v1/chats/{chat_id}/messages"),
            Some(payload),
            w,
            cx,
            move |ws, res, _, cx| {
                if let Err(e) = res {
                    let dc = if for_knowledge {
                        &mut ws.knowledge.dock_chat
                    } else {
                        &mut ws.doc_chat
                    };
                    dc.error = Some(e.into());
                    cx.notify();
                }
            },
        );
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
        cx: &Context<Self>,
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
            .text_size(px(11.))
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

        let visible_msgs: Vec<&vesper_app_core::ChatMessageItem> =
            dc.messages.iter().filter(|m| m.role != "system").collect();

        if visible_msgs.is_empty() && dc.live_partial.is_none() && !dc.running {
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
        } else {
            for (idx, msg) in visible_msgs.into_iter().enumerate() {
                let is_user = msg.role == "user";
                body = body.child(
                    div()
                        .p_2()
                        .rounded(px(8.))
                        .bg(rgb(if is_user { hig::SELECTED } else { BG }))
                        .border_1()
                        .border_color(rgb(hig::LINE))
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_size(px(10.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(if is_user { hig::BLUE } else { MUTED }))
                                .child(if is_user {
                                    "You".to_owned()
                                } else {
                                    msg.persona_name
                                        .as_deref()
                                        .filter(|s| !s.is_empty())
                                        .unwrap_or("Persona")
                                        .to_owned()
                                }),
                        )
                        .child(
                            TextView::markdown(
                                (
                                    "dock-msg-md",
                                    idx + if for_knowledge { 10_000 } else { 20_000 },
                                ),
                                msg.body_md.clone(),
                            )
                            .selectable(true),
                        ),
                );
            }
            if let Some(partial) = &dc.live_partial {
                body = body.child(
                    div()
                        .p_2()
                        .rounded(px(8.))
                        .bg(rgb(BG))
                        .border_1()
                        .border_color(rgb(hig::BLUE))
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_size(px(10.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(hig::BLUE))
                                .child("Responding…"),
                        )
                        .child(
                            TextView::markdown("dock-msg-partial", partial.clone())
                                .selectable(true),
                        ),
                );
            } else if dc.running {
                body = body.child(
                    div()
                        .text_xs()
                        .text_color(rgb(hig::BLUE))
                        .px_2()
                        .child("Working…"),
                );
            }
        }

        let composer_bar = div()
            .flex()
            .items_center()
            .gap_1()
            .p_2()
            .border_t_1()
            .border_color(rgb(hig::LINE))
            .bg(rgb(SURFACE))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&dc.composer).small().disabled(dc.creating)),
            )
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
                .icon(Icon::new(Glyph::ArrowUp).size(px(13.)))
                .disabled(dc.creating || dc.running)
                .on_click(cx.listener(move |ws, _, w, cx| {
                    if for_knowledge {
                        ws.submit_knowledge_dock_chat(None, w, cx);
                    } else {
                        ws.submit_document_dock_chat(None, w, cx);
                    }
                })),
            );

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
            .child(body)
            .child(composer_bar)
    }
}
