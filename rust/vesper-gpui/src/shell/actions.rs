use super::*;
use crate::live::{Intent, Transcript};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit_assets::IconName as Glyph;
use serde_json::json;
use vesper_app_core::api::parse_chat_summary;
use vesper_transport::Method;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Prompt {
    Rename,
    Archive,
    Remove,
    Retry,
    Compact,
    Execution(&'static str),
}

impl Workspace {
    pub(super) fn refresh_context(&mut self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        let doc = &mut self.pages[i];
        let Some(id) = doc.existing.clone() else {
            return;
        };
        doc.generation += 1;
        let generation = doc.generation;
        for path in ["", "/execution", "/canvases", "/followups", "/research"] {
            self.request(
                Method::GET,
                format!("/api/v1/chats/{id}{path}"),
                None,
                w,
                cx,
                move |this, result, _, _| {
                    let d = &mut this.pages[i];
                    if d.generation != generation || d.deleted {
                        return;
                    }
                    if let Ok(v) = result {
                        match path {
                            "" => {
                                d.archived = v["archived"] == true;
                                d.extra = v;
                            }
                            "/execution" => d.execution = v,
                            "/canvases" => d.canvases = array(&v, "canvases"),
                            "/research" => d.jobs = array(&v, "jobs"),
                            "/followups" => d.followups = array(&v, "followups"),
                            _ => {}
                        }
                    }
                },
            );
        }
        if self.inspector && self.nav.current() == i {
            self.refresh_inspector(i, w, cx);
        }
    }

    pub(super) fn older(&mut self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        let doc = &mut self.pages[i];
        let (Some(chat), Some(seq)) = (
            &doc.existing,
            doc.meta.first().and_then(|m| m["seq"].as_u64()),
        ) else {
            return;
        };
        if doc.loading_more {
            return;
        }
        doc.loading_more = true;
        let path = format!("/api/v1/chats/{chat}/messages?before={seq}&limit=200");
        self.request(
            Method::GET,
            path,
            None,
            w,
            cx,
            move |this, result, w, cx| {
                let doc = &mut this.pages[i];
                doc.loading_more = false;
                if doc.meta.first().and_then(|m| m["seq"].as_u64()) != Some(seq) {
                    return;
                }
                match result.and_then(|data| Transcript::parse(&data)) {
                    Ok(mut page) => {
                        let count = page.items.len();
                        if page
                            .meta
                            .last()
                            .is_some_and(|m| m["seq"].as_u64().is_none_or(|last| last >= seq))
                        {
                            doc.notice = Some("Could not load a distinct earlier page".into());
                            doc.jump = None;
                            return;
                        }
                        doc.more = page.more && count > 0;
                        page.items.append(&mut doc.items);
                        page.meta.append(&mut doc.meta);
                        doc.items = page.items;
                        doc.meta = page.meta;
                        doc.rebuild();
                        doc.scroll
                            .scroll_to_top_of_item(count + usize::from(doc.more));
                        this.reveal_match(i, w, cx);
                    }
                    Err(error) => doc.notice = Some(error.into()),
                }
            },
        );
    }

    pub(super) fn intervene(
        &mut self,
        i: usize,
        action: &'static str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.intervene_with(i, action, None, w, cx)
    }
    pub(super) fn intervene_with(
        &mut self,
        i: usize,
        action: &'static str,
        body: Option<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let doc = &mut self.pages[i];
        if doc.pending_send() {
            if action == "cancel" {
                doc.cancel_upload();
            } else {
                doc.notice = Some("Wait for delivery before sending a follow-up.".into());
            }
            cx.notify();
            return;
        }
        let Some(chat) = &doc.existing else {
            return;
        };
        if doc.mutating {
            return;
        }
        let text = doc.editor.read(cx).value().to_string();
        let data = if action == "cancel" {
            None
        } else {
            if text.trim().is_empty()
                || !doc.options.files.is_empty()
                || !doc.options.context_refs.is_empty()
            {
                doc.notice = Some("Enter a text-only message".into());
                cx.notify();
                return;
            }
            Some(json!({"body":body.as_deref().unwrap_or(&text)}))
        };
        let path = format!("/api/v1/chats/{chat}/{action}");
        doc.mutating = true;
        self.request(
            Method::POST,
            path,
            data,
            w,
            cx,
            move |this, result, w, cx| {
                let d = &mut this.pages[i];
                d.mutating = false;
                match result {
                    Ok(_) => {
                        if (action != "cancel" || body.is_some())
                            && d.editor.read(cx).value().as_ref() == text
                        {
                            d.editor.update(cx, |s, cx| s.set_value("", w, cx));
                        }
                        d.notice = Some(
                            match action {
                                "cancel" => "Stop requested",
                                "followups" => "Follow-up queued",
                                "asides" => "Aside sent",
                                _ => "Steer sent",
                            }
                            .into(),
                        );
                        this.refresh_context(i, w, cx);
                    }
                    Err(e) => d.notice = Some(e.into()),
                }
            },
        );
    }

    pub(super) fn toggle_bookmark(
        &mut self,
        i: usize,
        n: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let doc = &self.pages[i];
        let (Some(chat), Some(item)) = (&doc.existing, doc.items.get(n)) else {
            return;
        };
        let id = item.id.clone();
        let path = format!("/api/v1/chats/{chat}/messages/{id}/bookmark");
        let desired = doc.meta[n]["bookmarked"] != true;
        self.request(
            Method::PATCH,
            path,
            Some(json!({"bookmarked":desired})),
            w,
            cx,
            move |this, result, _, _| {
                let d = &mut this.pages[i];
                match result {
                    Ok(v) => {
                        if let Some(m) = d.meta.iter_mut().find(|m| m["id"] == id) {
                            m["bookmarked"] = v["bookmarked"].clone();
                        }
                    }
                    Err(e) => d.notice = Some(e.into()),
                }
            },
        );
    }

    pub(super) fn change_chat(
        &mut self,
        i: usize,
        mut patch: Value,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let d = &mut self.pages[i];
        let Some(chat) = &d.existing else {
            return;
        };
        if d.mutating {
            return;
        }
        let Some(revision) = d.extra["revision"].as_i64() else {
            d.notice = Some("Refresh the chat before changing it".into());
            cx.notify();
            return;
        };
        patch["revision"] = json!(revision);
        let path = format!("/api/v1/chats/{chat}");
        d.mutating = true;
        d.generation += 1;
        self.request(
            Method::PATCH,
            path,
            Some(patch),
            w,
            cx,
            move |this, result, w, cx| {
                let d = &mut this.pages[i];
                d.mutating = false;
                match result {
                    Ok(v) => {
                        if let Some(summary) = parse_chat_summary(v.clone()) {
                            d.adopt(summary);
                        }
                        d.archived = v["archived"] == true;
                        d.extra = v;
                        d.prompt = None;
                        d.notice = None;
                        this.refresh_context(i, w, cx);
                    }
                    Err(e) => {
                        d.notice = Some(e.into());
                        this.refresh_context(i, w, cx);
                    }
                }
            },
        );
    }

    pub(super) fn confirm(&mut self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        let doc = &mut self.pages[i];
        let Some(chat) = doc.existing.clone() else {
            return;
        };
        if doc.mutating {
            return;
        }
        match doc.prompt.take() {
            Some(Prompt::Execution(backend)) => {
                doc.mutating = true;
                self.request(
                    Method::PUT,
                    format!("/api/v1/chats/{chat}/execution"),
                    Some(json!({"backend":backend})),
                    w,
                    cx,
                    move |this, result, w, cx| {
                        let d = &mut this.pages[i];
                        d.mutating = false;
                        match result {
                            Ok(v) => {
                                d.execution = v;
                                this.refresh_context(i, w, cx);
                            }
                            Err(e) => d.notice = Some(e.into()),
                        }
                    },
                );
            }
            Some(Prompt::Rename) => {
                let text = doc.name.read(cx).value().trim().to_owned();
                if text.is_empty() {
                    doc.notice = Some("Enter a title".into());
                } else {
                    self.change_chat(i, json!({"title":text}), w, cx);
                }
            }
            Some(Prompt::Archive) => {
                let archive = !doc.archived;
                self.change_chat(i, json!({"archived":archive}), w, cx);
            }
            Some(Prompt::Retry) => {
                if let Some(m) = doc.items.iter().rev().find(|m| m.role == "user")
                    && let Some(s) = &mut doc.session
                {
                    let mut options = doc.options.clone();
                    options.files.clear();
                    s.submit(Intent::Send {
                        delivery: None,
                        text: m.body_md.clone(),
                        options: Box::new(options),
                        edit: true,
                    });
                }
            }
            Some(p @ (Prompt::Remove | Prompt::Compact)) => {
                doc.mutating = true;
                let delete = p == Prompt::Remove;
                let (method, path, body) = if delete {
                    (Method::DELETE, format!("/api/v1/chats/{chat}"), None)
                } else {
                    (
                        Method::POST,
                        format!("/api/v1/chats/{chat}/compact"),
                        Some(json!({})),
                    )
                };
                self.request(method, path, body, w, cx, move |this, r, _, _| {
                    let d = &mut this.pages[i];
                    d.mutating = false;
                    match r {
                        Ok(_) if delete => {
                            d.deleted = true;
                            d.session = None;
                            d.page = Page::chat("Deleted conversation");
                            d.meta.clear();
                            d.items.clear();
                            d.existing = None;
                            d.review = Default::default();
                        }
                        Ok(_) => {
                            d.notice = Some("Compaction requested".into());
                            if let Some(s) = &mut d.session {
                                s.submit(Intent::Refresh);
                            }
                        }
                        Err(e) => d.notice = Some(e.into()),
                    }
                });
            }
            None => {}
        }
        cx.notify();
    }

    pub(super) fn action_menu(&self, i: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let doc = &self.pages[i];
        let ready = doc.existing.is_some()
            && !doc.mutating
            && doc.session.as_ref().is_some_and(Session::ready);
        let archived = doc.archived;
        let spaces = self.spaces.clone();
        let weak = cx.weak_entity();
        let can_retry = ready
            && doc.outgoing.is_none()
            && !archived
            && doc.items.iter().any(|m| m.role == "user");
        tool("Conversation actions", Glyph::Ellipsis).dropdown_menu_with_anchor(
            Anchor::TopRight,
            move |mut menu, _, _| {
                let view = weak.clone();
                menu = menu.item(
                    PopupMenuItem::new("Refresh conversation")
                        .disabled(!ready)
                        .on_click(move |_, _, cx| {
                            let _ = view.update(cx, |this, cx| {
                                if let Some(s) = &mut this.pages[i].session {
                                    s.submit(Intent::Refresh);
                                }
                                cx.notify();
                            });
                        }),
                );
                for name in [
                    "Participants and roundtable…",
                    "Second opinion…",
                    "Related…",
                    "Music…",
                    "Restore checkpoint…",
                    "Export or save to Knowledge…",
                ] {
                    let view = weak.clone();
                    menu = menu.item(PopupMenuItem::new(name).disabled(!ready).on_click(
                        move |_, w, cx| {
                            let _ = view.update(cx, |s, cx| s.chat_workflow(i, name, w, cx));
                        },
                    ));
                }
                for (name, kind, enabled) in [
                    ("Rename", Prompt::Rename, ready),
                    ("Retry last turn", Prompt::Retry, can_retry),
                    ("Compact context", Prompt::Compact, ready && !archived),
                    (
                        if archived {
                            "Restore chat"
                        } else {
                            "Archive chat"
                        },
                        Prompt::Archive,
                        ready,
                    ),
                    ("Delete chat…", Prompt::Remove, ready),
                ] {
                    let view = weak.clone();
                    menu = menu.item(PopupMenuItem::new(name).disabled(!enabled).on_click(
                        move |_, w, cx| {
                            let _ = view.update(cx, |this, cx| {
                                let doc = &mut this.pages[i];
                                if kind == Prompt::Rename {
                                    doc.name.update(cx, |s, cx| {
                                        s.set_value(doc.page.title.clone(), w, cx)
                                    });
                                }
                                doc.prompt = Some(kind);
                                cx.notify();
                            });
                        },
                    ));
                }
                if ready {
                    for (name, id) in
                        std::iter::once(("Move outside spaces".to_string(), String::new())).chain(
                            spaces
                                .iter()
                                .map(|s| (format!("Move to {}", s.name), s.id.clone())),
                        )
                    {
                        let view = weak.clone();
                        menu = menu.item(PopupMenuItem::new(name).on_click(move |_, w, cx| {
                            let _ = view.update(cx, |this, cx| {
                                this.change_chat(i, json!({"space_id":id}), w, cx)
                            });
                        }));
                    }
                }
                menu
            },
        )
    }

    pub(super) fn confirmation(
        &self,
        i: usize,
        prompt: Prompt,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let d = &self.pages[i];
        let question = match prompt {
            Prompt::Execution("host") => {
                "Use the host for future turns in this chat? Tools can access files on the host."
            }
            Prompt::Execution("contained") => "Use contained execution from the next turn?",
            Prompt::Execution("microvm") => "Use a microVM from the next turn?",
            Prompt::Execution(_) => "Follow the space’s execution settings from the next turn?",
            Prompt::Rename => "Rename chat",
            Prompt::Retry => "Replace the last reply and run this turn again?",
            Prompt::Archive if d.archived => "Restore this chat?",
            Prompt::Archive => "Archive this chat and remove its workspace?",
            Prompt::Remove => "Permanently delete this chat and its messages?",
            Prompt::Compact => "Compact this conversation’s context?",
        };
        div()
            .flex()
            .items_center()
            .gap_2()
            .p_2()
            .mx_4()
            .mb_2()
            .bg(rgb(SURFACE))
            .rounded_md()
            .child(div().flex_1().child(question))
            .when(prompt == Prompt::Rename, |v| {
                v.child(Input::new(&d.name).aria_label("New title"))
            })
            .child(
                Button::new("abort")
                    .ghost()
                    .label("Cancel")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.pages[i].prompt = None;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("confirm")
                    .primary()
                    .label("Confirm")
                    .disabled(d.mutating)
                    .on_click(cx.listener(move |this, _, w, cx| this.confirm(i, w, cx))),
            )
    }
}
fn array(value: &Value, key: &str) -> Vec<Value> {
    value[key].as_array().cloned().unwrap_or_default()
}

impl Workspace {
    pub(super) fn execution_menu(
        &self,
        i: usize,
        current: &str,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let doc = &self.pages[i];
        let weak = cx.weak_entity();
        let locked = doc.execution["locked"] == true;
        let title = match current {
            "microvm" => "microVM",
            other => other,
        };
        Button::new("execution")
            .small()
            .rounded(px(12.))
            .label(title.to_owned())
            .tooltip("Execution for the next turn")
            .disabled(doc.mutating || doc.archived || doc.existing.is_none())
            .dropdown_menu_with_anchor(Anchor::TopRight, move |mut menu, _, _| {
                for (label, backend) in [
                    ("Space default", "default"),
                    ("microVM", "microvm"),
                    ("Contained", "contained"),
                    ("Host", "host"),
                ] {
                    let view = weak.clone();
                    menu = menu.item(
                        PopupMenuItem::new(label)
                            .disabled(locked && matches!(backend, "host" | "contained"))
                            .on_click(move |_, _, cx| {
                                let _ = view.update(cx, |this, cx| {
                                    this.pages[i].prompt = Some(Prompt::Execution(backend));
                                    cx.notify();
                                });
                            }),
                    );
                }
                menu
            })
    }
}
