//! Follow-ups belong to the chat that made the request, even after a tab switch.
use super::*;
use gpui_component::Icon;
use gpui_kit_assets::IconName as Glyph;
use serde_json::json;
use vesper_transport::Method;

#[derive(Default)]
pub(super) struct Interruptions {
    pub(super) steer: Option<String>,
    stop: Option<Stop>,
}

struct Stop {
    confirmed: bool,
    settled: bool,
    partial: Option<String>,
    last_user: Option<String>,
}

impl Interruptions {
    pub(super) fn stopping(&self) -> bool {
        self.stop.as_ref().is_some_and(|s| s.confirmed)
    }

    // Stop and the ordinary transcript fetch can complete in either order.
    // Keep the last text until the server has its own copy or a new turn starts.
    pub(super) fn settle(
        &mut self,
        partial: Option<&str>,
        items: &[vesper_app_core::ChatMessageItem],
    ) {
        self.steer = None;
        let Some(stop) = &mut self.stop else { return };
        stop.settled = true;
        let user = items.iter().rposition(|m| m.role == "user");
        if stop.last_user.is_none() {
            stop.last_user = user.map(|i| items[i].id.clone());
        }
        if stop
            .last_user
            .as_ref()
            .is_some_and(|id| user.is_some_and(|i| &items[i].id != id))
        {
            self.stop = None;
            return;
        }
        if let Some(text) = partial {
            stop.partial = Some(text.to_owned());
        }
        if let Some(text) = &stop.partial
            && items[user.map_or(0, |i| i + 1)..]
                .iter()
                .any(|m| m.role == "assistant" && m.body_md.trim().starts_with(text.trim()))
        {
            stop.partial = None;
        }
    }
}

impl Document {
    pub(super) fn stopped(&self) -> bool {
        self.interruptions
            .stop
            .as_ref()
            .is_some_and(|s| s.confirmed && s.settled)
            && self
                .session
                .as_ref()
                .is_some_and(|s| !s.busy && s.partial.is_none())
    }
    pub(super) fn stopped_text(&self) -> Option<&str> {
        self.interruptions.stop.as_ref()?.partial.as_deref()
    }
    fn restore_queued_text(&mut self, body: &str, w: &mut Window, cx: &mut Context<Workspace>) {
        self.editor.update(cx, |e, cx| {
            let current = e.value();
            let mut prefix = body.to_owned();
            if !current.is_empty() {
                prefix.push('\n');
            }
            let offset = prefix.len();
            let selections = e
                .selections()
                .into_iter()
                .map(|(r, reversed)| ((r.start + offset)..(r.end + offset), reversed))
                .collect();
            prefix.push_str(&current);
            e.set_value(prefix, w, cx);
            e.set_selections(selections, cx);
        });
    }
}

impl Workspace {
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
                doc.notice = Some("Your message is still sending. Your draft is kept.".into());
            }
            cx.notify();
            return;
        }
        let Some(chat) = doc.existing.clone() else {
            return;
        };
        if doc.mutating
            || doc.deleted
            || doc.archived
            || doc.editing
            || doc.interruptions.stopping() && !doc.stopped()
        {
            return;
        }
        let text = doc.editor.read(cx).value().to_string();
        let content = body.as_deref().unwrap_or(&text).trim();
        let data = if action == "cancel" {
            doc.interruptions.stop = Some(Stop {
                confirmed: false,
                settled: false,
                partial: doc.session.as_ref().and_then(|s| s.partial.clone()),
                last_user: if doc.items.len() == doc.page.messages.len() {
                    doc.items
                        .iter()
                        .rev()
                        .find(|m| m.role == "user")
                        .map(|m| m.id.clone())
                } else {
                    None
                },
            });
            None
        } else {
            if action == "followups" && !doc.followups.is_empty() {
                doc.notice = Some("A follow-up is already queued. Your draft is kept.".into());
                cx.notify();
                return;
            }
            if doc.editor.read(cx).is_composing()
                || content.is_empty()
                || doc.pasting > 0
                || !doc.options.files.is_empty()
                || !doc.options.context_refs.is_empty()
            {
                doc.notice = Some(
                    "This action accepts text only. Your draft and attachments are kept.".into(),
                );
                cx.notify();
                return;
            }
            Some(json!({"body":content}))
        };
        let path = format!("/api/v1/chats/{chat}/{action}");
        let editor = doc.editor.entity_id();
        doc.mutating = true;
        doc.notice = None;
        cx.notify();
        self.request(Method::POST, path, data, w, cx, move |ws, result, w, cx| {
            let Some(d) = ws
                .pages
                .get_mut(i)
                .filter(|d| d.existing.as_ref() == Some(&chat) && d.editor.entity_id() == editor)
            else {
                return;
            };
            d.mutating = false;
            match result {
                Ok(value) => {
                    if (action != "cancel" || body.is_some())
                        && d.editor.read(cx).value().as_ref() == text
                        && !d.editor.read(cx).is_composing()
                    {
                        d.editor.update(cx, |s, cx| s.set_value("", w, cx));
                    }
                    match action {
                        "cancel" => {
                            if let Some(stop) = &mut d.interruptions.stop {
                                stop.confirmed = true;
                            }
                        }
                        "followups" => {
                            if value["id"].is_string()
                                && !d.followups.iter().any(|q| q["id"] == value["id"])
                            {
                                d.followups.push(value);
                            }
                        }
                        "steer" if d.session.as_ref().is_some_and(|s| s.busy) => {
                            d.interruptions.steer = Some(body.unwrap_or(text))
                        }
                        "steer" => d.notice = Some("Steer received".into()),
                        _ => d.notice = Some("Aside sent".into()),
                    }
                    ws.refresh_context(i, w, cx);
                }
                Err(e) => {
                    if action == "cancel" {
                        d.interruptions.stop = None;
                    }
                    d.notice = Some(format!("{e} · Draft kept"));
                }
            }
        });
    }

    pub(super) fn remove_queued(
        &mut self,
        i: usize,
        id: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let d = &mut self.pages[i];
        let Some(chat) = d.existing.clone() else {
            return;
        };
        if d.mutating || d.editing || d.editing_unsent() || d.editor.read(cx).is_composing() {
            return;
        }
        let Some(body) = d
            .followups
            .iter()
            .find(|q| q["id"] == id)
            .and_then(|q| q["body"].as_str())
            .map(str::to_owned)
        else {
            return;
        };
        let id = id.to_owned();
        let editor = d.editor.entity_id();
        d.mutating = true;
        d.notice = None;
        cx.notify();
        self.request(
            Method::DELETE,
            format!("/api/v1/chats/{chat}/followups/{id}"),
            None,
            w,
            cx,
            move |ws, result, w, cx| {
                let Some(d) = ws.pages.get_mut(i).filter(|d| {
                    d.existing.as_ref() == Some(&chat) && d.editor.entity_id() == editor
                }) else {
                    return;
                };
                d.mutating = false;
                match result {
                    Ok(_) => {
                        d.followups.retain(|q| q["id"] != id);
                        d.restore_queued_text(&body, w, cx);
                        if ws.composer_page() == i {
                            ws.pages[i].editor.update(cx, |s, cx| s.focus(w, cx));
                        }
                    }
                    Err(e) => d.notice = Some(format!("Couldn’t return the follow-up. {e}")),
                }
                ws.refresh_context(i, w, cx);
            },
        );
    }
}

impl Workspace {
    pub(super) fn queue_shelf(&self, i: usize, cx: &mut Context<Self>) -> Div {
        let d = &self.pages[i];
        let mut shelf = div().flex().flex_col().gap_1().w_full().min_w_0().text_sm();
        for (n, q) in d.followups.iter().enumerate() {
            let (Some(id), Some(text)) = (q["id"].as_str(), q["body"].as_str()) else {
                continue;
            };
            let id = id.to_owned();
            shelf = shelf.child(
                div()
                    .flex()
                    .items_center()
                    .w_full()
                    .gap_2()
                    .min_w_0()
                    .child(
                        Icon::new(Glyph::Clock)
                            .size(px(15.))
                            .text_color(rgb(style::VIOLET)),
                    )
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("Queued"))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_color(rgb(MUTED))
                            .child(text.lines().next().unwrap_or_default().to_owned()),
                    )
                    .child(
                        Button::new(("restore-queued", n))
                            .ghost()
                            .small()
                            .icon(Glyph::RotateCcw)
                            .debug_selector(move || format!("restore-queued-{n}"))
                            .accessibility_label("Return to composer")
                            .tooltip("Return to composer")
                            .disabled(
                                d.mutating
                                    || d.editing
                                    || d.editing_unsent()
                                    || d.editor.read(cx).is_composing(),
                            )
                            .on_click(
                                cx.listener(move |ws, _, w, cx| ws.remove_queued(i, &id, w, cx)),
                            ),
                    ),
            );
        }
        shelf
    }

    pub(super) fn reply_status(&self, i: usize, cx: &mut Context<Self>) -> Div {
        let d = &self.pages[i];
        let row = div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap_2()
            .text_sm()
            .text_color(rgb(MUTED));
        if d.stopped() {
            return row
                .child(if d.stopped_text().is_some() {
                    "Stopped · Partial reply kept"
                } else {
                    "Stopped"
                })
                .child(
                    Button::new(("continue-reply", i))
                        .small()
                        .label("Continue")
                        .accessibility_label("Continue the stopped reply")
                        .tooltip("Send a new request to continue without sending your draft")
                        .debug_selector(|| "continue-reply".into())
                        .disabled(!d.can_continue())
                        .on_click(cx.listener(move |ws, _, w, cx| {
                            let d = &mut ws.pages[i];
                            if d.can_continue() {
                                d.continue_reply();
                                d.editor.update(cx, |s, cx| s.focus(w, cx));
                                cx.notify();
                            }
                        })),
                );
        }
        if d.interruptions.stopping() && !d.session.as_ref().is_some_and(|s| s.interrupted()) {
            return row.child("Stopping…");
        }
        if let Some(text) = &d.interruptions.steer {
            return row
                .debug_selector(|| "steer-receipt".into())
                .text_color(rgb(style::GREEN))
                .child(Icon::new(Glyph::Check).size(px(14.)))
                .child("Steer received")
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .child(text.lines().next().unwrap_or_default().to_owned()),
                );
        }
        div()
    }
}

impl Document {
    fn can_continue(&self) -> bool {
        self.stopped()
            && !self.mutating
            && !self.deleted
            && !self.archived
            && !self.editing
            && self.outgoing.is_none()
            && self
                .session
                .as_ref()
                .is_some_and(|s| s.ready() && s.proposal.is_none())
    }
}
