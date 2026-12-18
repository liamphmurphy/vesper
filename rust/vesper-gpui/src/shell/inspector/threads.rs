use super::*;
use gpui_component::input::InputEvent;
impl Review {
    pub(super) fn threads(
        &self,
        ws: &Workspace,
        doc: &Document,
        cx: &mut Context<Workspace>,
    ) -> Div {
        let mut v = stack();
        let space = self.get("space");
        if field(space, "coordinator_chat_id") == self.chat
            && !self.chat.is_empty()
            && self.thread.is_none()
            && !self.picking
        {
            v = v.child(hig::badge("Space coordinator", hig::BLUE, Glyph::Layers));
            let threads = list(self.get("coordinator"), "threads");
            let classify = |t: &Value| match field(t, "coordinator_state") {
                "paused_budget" | "waiting_on_you" => 0,
                "ready_for_review" => 2,
                "resolved" => 3,
                _ => 1,
            };
            for (index, name) in ["Waiting on you", "Working", "Ready for review", "Resolved"]
                .into_iter()
                .enumerate()
            {
                let group = threads
                    .iter()
                    .filter(|t| classify(t) == index)
                    .collect::<Vec<_>>();
                if group.is_empty() {
                    continue;
                }
                v = v.child(section(format!("{name} · {}", group.len())));
                for t in group {
                    let id = field(t, "chat_id");
                    if !valid(id) {
                        continue;
                    }
                    let path = format!("/chat/{id}");
                    v = v.child(
                        (if t["coordinator_state"]=="paused_budget"{card()}else{entry()})
                            .child(
                                button(format!("coord-{id}"), short(field(t, "title"), 38))
                                    .ghost()
                                    .icon(Glyph::MessagesSquare)
                                    .tooltip(field(t, "title").to_owned())
                                    .on_click(
                                        cx.listener(move |s, _, w, cx| s.hub_open(&path, w, cx)),
                                    ),
                            )
                            .child(muted(format!(
                                "{} · {} tokens · {} approval{}",
                                field(t, "persona_name"),
                                overview::number(t["tokens_used"].as_u64().unwrap_or(0)),
                                t["pending_approvals"].as_i64().unwrap_or(0),if t["pending_approvals"]==1 {""}else{"s"}
                            )))
                            .child(muted(field(t, "brief").to_owned()))
                            .when(t["coordinator_state"] == "paused_budget", |card| {
                                let Some(space) = doc.space_id.as_ref().filter(|s| valid(s)) else {
                                    return card;
                                };
                                let path = format!(
                                    "/api/v1/chat-spaces/{space}/coordinator/threads/{id}/budget"
                                );
                                let mut actions = row().flex_wrap();
                                let mut explanation = None;
                                for (label, body) in [
                                    (
                                        "Continue +50k",
                                        json!({"action":"continue","add_tokens":50000}),
                                    ),
                                    ("Uncap", json!({"action":"continue","uncap":true})),
                                    ("Stop thread", json!({"action":"stop"})),
                                ] {
                                    let key = format!("budget-{id}-{label}");
                                    let path = path.clone();
                                    let confirming =
                                        self.confirm.as_ref().is_some_and(|(k, _)| *k == key);
                                    if confirming {
                                        explanation = Some(match label {
                                            "Stop thread" => "Stop work on this thread? Its existing replies will remain.",
                                            "Uncap" => "Resume this thread without a token limit?",
                                            _ => "Resume this thread with 50,000 additional tokens?",
                                        });
                                    } else if self.confirm.as_ref().is_some_and(|(k, _)| k.starts_with(&format!("budget-{id}-"))) {
                                        continue;
                                    }
                                    actions = actions.child(
                                        button(
                                            key.clone(),
                                            if confirming {
                                                format!("Confirm {label}")
                                            } else {
                                                label.into()
                                            },
                                        )
                                        .when(label == "Stop thread", |b| b.text_color(rgb(hig::RED)))
                                        .disabled(self.pending > 0 || self.sending)
                                        .on_click(
                                            cx.listener(move |s, _, w, cx| {
                                                let r = &mut s.pages[s.nav.current()].review;
                                                if confirming
                                                    && r.confirm.take() == Some((key.clone(), true))
                                                {
                                                    s.inspector_post(
                                                        path.clone(),
                                                        body.clone(),
                                                        None,
                                                        w,
                                                        cx,
                                                    )
                                                } else {
                                                    r.confirm = Some((key.clone(), true));
                                                    cx.notify()
                                                }
                                            }),
                                        ),
                                    );
                                }
                                if explanation.is_some() {
                                    actions = actions.child(button(format!("cancel-budget-{id}"),"Cancel").ghost().on_click(cx.listener(|s,_,_,cx|{
                                        s.pages[s.nav.current()].review.confirm=None;
                                        cx.notify()
                                    })));
                                }
                                card.child(hig::badge("Budget reached", hig::ORANGE, Glyph::Clock))
                                    .when_some(explanation,|c,question| c.child(title(question)))
                                    .child(actions)
                            }),
                    );
                }
            }
        }
        let asides = list(self.get("asides"), "asides");
        if self.thread.is_some() || self.picking {
            v = v.child(
                button("threads-back", "All threads")
                    .debug_selector(|| "threads-back".into())
                    .ghost()
                    .icon(Glyph::ArrowLeft)
                    .text_color(rgb(hig::BLUE))
                    .disabled(self.sending)
                    .on_click(cx.listener(|ws, _, w, cx| {
                        let i = ws.nav.current();
                        ws.pages[i].review.select_thread(None, w, cx);
                        ws.refresh_inspector(i, w, cx);
                    })),
            );
        }
        if let Some(id) = &self.thread {
            let Some(t) = asides.iter().find(|t| t["id"] == id.as_str()) else {
                return v;
            };
            v = v.child(heading(field(t, "title").to_owned()));
            if t["second_opinion"] == true {
                v = v
                    .child(hig::badge(
                        "Second opinion",
                        hig::BLUE,
                        Glyph::MessagesSquare,
                    ))
                    .child(muted(format!(
                        "{} · {}",
                        field(t, "harness"),
                        field(t, "model")
                    )));
            }
            if let Some((i, m)) = doc
                .items
                .iter()
                .enumerate()
                .find(|(_, m)| m.id == field(t, "anchor_message_id"))
            {
                v = v.child(
                    stack()
                        .border_l_2()
                        .border_color(rgb(hig::BLUE))
                        .pl_3()
                        .child(
                            row()
                                .flex_wrap()
                                .child(byline(
                                    ws,
                                    &Self::speaker(
                                        ws,
                                        doc.meta.get(i).unwrap_or(&Value::Null),
                                        doc,
                                    ),
                                    doc.meta.get(i).unwrap_or(&Value::Null),
                                ))
                                .child(div().flex_1())
                                .child(jump_button("original", "Original", i, cx)),
                        )
                        .child(div().text_sm().child(short(&m.body_md, 600))),
                );
            }
            let replies = list(self.get("replies"), "messages");
            for msg in replies.iter().filter(|m| m["role"] != "system") {
                let name = if msg["role"] == "assistant"
                    && field(&msg["persona"], "name").is_empty()
                    && !field(&t["persona"], "name").is_empty()
                {
                    field(&t["persona"], "name").to_owned()
                } else {
                    Self::speaker(ws, msg, doc)
                };
                v = v.child(
                    stack().mt_2().child(byline(ws, &name, msg)).child(
                        div()
                            .pl_8()
                            .text_sm()
                            .child(field(msg, "body_md").to_owned()),
                    ),
                );
            }
            if replies.iter().any(|m| m["role"] == "assistant") && t["state"] != "running" {
                let replies = replies.to_vec();
                let thread = t.clone();
                v = v.child(
                    button("thread-actions", "Continue in main chat…")
                        .ghost()
                        .icon(Glyph::CornerUpLeft)
                        .text_color(rgb(hig::BLUE))
                        .disabled(self.sending || self.pending > 0)
                        .on_click(cx.listener(move |ws, _, w, cx| {
                            ws.thread_actions(thread.clone(), replies.clone(), w, cx)
                        })),
                );
            }
            if t["archived"] == true {
                return v.child(muted("Archived"));
            }
            if t["state"] == "running" {
                return v.child(muted("Replying…"));
            }
            return v;
        }
        let first = asides.is_empty();
        if !self.picking && !first {
            v = v
                .child(
                    row()
                        .flex_wrap()
                        .child(heading("Conversations"))
                        .child(div().flex_1())
                        .child(
                            button("new-thread", "New thread")
                                .icon(Glyph::Plus)
                                .debug_selector(|| "new-thread".into())
                                .on_click(cx.listener(|ws, _, w, cx| {
                                    let r = &mut ws.pages[ws.nav.current()].review;
                                    r.picking = true;
                                    if let Some(e) = &r.message_filter {
                                        e.update(cx, |s, cx| s.focus(w, cx))
                                    }
                                    cx.notify()
                                })),
                        ),
                )
                .child(search(&self.thread_filter));
            let filter = query(&self.thread_filter, cx);
            let mut rows = asides
                .iter()
                .filter(|t| valid(field(t, "id")))
                .collect::<Vec<_>>();
            rows.reverse();
            rows.sort_by_key(|t| {
                std::cmp::Reverse(field(t, "last_message_at").parse::<jiff::Timestamp>().ok())
            });
            let mut hits = 0;
            let today = jiff::Zoned::now().date();
            let mut previous = None;
            for t in rows {
                let id = field(t, "id").to_owned();
                let anchor = doc
                    .items
                    .iter()
                    .find(|m| m.id == field(t, "anchor_message_id"));
                let name = field(t, "title");
                let preview = if field(t, "preview").is_empty() {
                    anchor.map_or("", |m| m.body_md.as_str())
                } else {
                    field(t, "preview")
                };
                let who = field(&t["persona"], "name");
                if !filter.is_empty()
                    && !format!("{name} {preview} {who}")
                        .to_lowercase()
                        .contains(&filter)
                {
                    continue;
                }
                let at = field(t, "last_message_at")
                    .parse::<jiff::Timestamp>()
                    .ok()
                    .map(|t| t.to_zoned(jiff::tz::TimeZone::system()));
                if let Some(timestamp) = &at
                    && previous != Some(timestamp.date())
                {
                    previous = Some(timestamp.date());
                    let date = if timestamp.date() == today {
                        "Today".to_owned()
                    } else {
                        timestamp.strftime("%b %-d, %Y").to_string()
                    };
                    v = v.child(
                        row()
                            .justify_between()
                            .child(heading(date))
                            .when(filter.is_empty() && hits == 0, |v| {
                                v.child(muted(format!("{} total", asides.len())))
                            }),
                    );
                }
                hits += 1;
                let meta = t["message_count"]
                    .as_u64()
                    .map(|n| format!("{n} {}", if n == 1 { "reply" } else { "replies" }))
                    .unwrap_or_else(|| field(t, "state").to_owned());
                let mut info = row()
                    .gap_2()
                    .flex_wrap()
                    .when(!who.is_empty(), |v| {
                        v.child(character::badge(who, &t["persona"]))
                            .child(muted(who.to_owned()))
                    })
                    .child(muted(meta));
                if t["second_opinion"] == true {
                    info = info.child(hig::badge(
                        "Second opinion",
                        hig::BLUE,
                        Glyph::MessagesSquare,
                    ))
                }
                if t["state"] == "running" {
                    info = info.child(muted("Replying…"))
                }
                let label = if name.is_empty() {
                    "Conversation"
                } else {
                    name
                };
                v = v.child(
                    entry()
                        .id(format!("aside-{id}"))
                        .debug_selector({
                            let id = id.clone();
                            move || format!("aside-{id}")
                        })
                        .cursor_pointer()
                        .tab_index(0)
                        .role(Role::Button)
                        .aria_label(label.to_owned())
                        .hover(|v| v.bg(rgb(hig::HOVER)))
                        .focus(|v| v.bg(rgb(hig::SELECTED)))
                        .child(
                            row()
                                .child(title(short(label, 76)).flex_1().min_w_0())
                                .child(muted(
                                    at.map(|t| t.strftime("%-I:%M %p").to_string())
                                        .unwrap_or_default(),
                                )),
                        )
                        .when(!preview.is_empty(), |v| {
                            v.child(muted(short(preview, 145)).text_size(rems(0.85)))
                        })
                        .child(info)
                        .on_click(cx.listener(move |ws, _, w, cx| {
                            let i = ws.nav.current();
                            let r = &mut ws.pages[i].review;
                            if r.sending {
                                return;
                            }
                            r.select_thread(Some(id.clone()), w, cx);
                            ws.refresh_inspector(i, w, cx);
                        })),
                );
            }
            if hits == 0 {
                v = v.child(muted("No matching threads."))
            }
            v = v.child(section("Start from a message"));
        } else {
            v = v
                .child(heading(if first {
                    "Start a thread"
                } else {
                    "Choose a message"
                }))
                .child(muted("Ask a follow-up without interrupting the main chat."))
                .child(search(&self.message_filter));
        }
        let filter = if first || self.picking {
            query(&self.message_filter, cx)
        } else {
            String::new()
        };
        let mut hits = 0;
        for (i, m) in doc
            .items
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, m)| matches!(m.role.as_str(), "user" | "assistant") && valid(&m.id))
        {
            let Some(meta) = doc.meta.get(i) else {
                continue;
            };
            let name = Self::speaker(ws, meta, doc);
            if !format!("{name} {}", m.body_md)
                .to_lowercase()
                .contains(&filter)
            {
                continue;
            }
            hits += 1;
            let id = m.id.clone();
            v = v.child(
                message_row(
                    ws,
                    i,
                    meta,
                    &name,
                    &m.body_md,
                    matches!(&self.prompt,Some((Target::Thread(a),_)) if a==&id),
                )
                .on_click(cx.listener(move |ws, _, w, cx| {
                    ws.start_prompt(Target::Thread(id.clone()), w, cx)
                })),
            );
            if !first && !self.picking {
                break;
            }
        }
        if hits == 0 {
            v = v.child(muted(if filter.is_empty() {
                "Start a conversation in chat to ask a follow-up."
            } else {
                "No matching messages."
            }))
        }
        if !first && !self.picking {
            v = v.child(
                button("browse-messages", "Browse messages")
                    .ghost()
                    .icon(Glyph::ListTree)
                    .text_color(rgb(hig::BLUE))
                    .on_click(cx.listener(|ws, _, _, cx| {
                        ws.pages[ws.nav.current()].review.picking = true;
                        cx.notify()
                    })),
            );
        }
        v
    }
    pub(super) fn speaker(ws: &Workspace, meta: &Value, doc: &Document) -> String {
        if meta["role"] == "user" {
            let name = ws.account.name.trim();
            return if name.is_empty() { "You" } else { name }.into();
        }
        meta["persona"]["name"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map_or_else(|| doc.speaker(false), str::to_owned)
    }
    pub(super) fn park_prompt(&mut self) {
        if let Some((target, editor)) = self.prompt.take() {
            self.drafts.insert(target, editor);
        }
    }
    pub(super) fn select_thread(
        &mut self,
        id: Option<String>,
        w: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        self.park_prompt();
        self.data.remove("replies");
        self.thread = id;
        self.picking = false;
        self.notice = None;
        self.restore_prompt(w, cx);
    }
    pub(super) fn restore_prompt(&mut self, w: &mut Window, cx: &mut Context<Workspace>) {
        if self.prompt.is_some() || self.panel != Threads {
            return;
        }
        if let Some(id) = &self.thread
            && valid(id)
            && list(self.get("asides"), "asides")
                .iter()
                .any(|t| t["id"] == id.as_str() && t["archived"] != true)
        {
            self.open_prompt(Target::Reply(id.clone()), w, cx);
        }
    }
    pub(super) fn open_prompt(
        &mut self,
        target: Target,
        w: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let e = self.drafts.remove(&target).unwrap_or_else(|| {
            let e = editor(
                match target {
                    Target::Reply(_) => "Reply in thread…",
                    Target::Thread(_) => "Ask about this message…",
                    Target::Steer { .. } => "Steer this turn…",
                },
                w,
                cx,
            );
            cx.subscribe_in(&e, w, |ws, e, ev: &InputEvent, w, cx| {
                if matches!(ev, InputEvent::PressEnter { .. })
                    && ws.inspector
                    && ws.pages[ws.nav.current()]
                        .review
                        .prompt
                        .as_ref()
                        .is_some_and(|(_, active)| active == e)
                {
                    ws.submit_prompt(w, cx)
                }
            })
            .detach();
            e
        });
        self.prompt = Some((target, e));
    }
    pub(super) fn composer(
        &self,
        ws: &Workspace,
        i: usize,
        target: &Target,
        edit: &Entity<InputState>,
        cx: &mut Context<Workspace>,
    ) -> Div {
        let doc = &ws.pages[i];
        let (label, action) = match target {
            Target::Thread(id) => (
                doc.items
                    .iter()
                    .find(|m| m.id == *id)
                    .map(|m| format!("Replying to “{}”", short(m.body_md.trim(), 50)))
                    .unwrap_or_else(|| "New thread".into()),
                "Start thread",
            ),
            Target::Reply(_) => ("Only in this thread".into(), "Send reply"),
            Target::Steer { path, line, .. } => (
                format!("{path} · line {line} · May interrupt this reply"),
                "Send steer",
            ),
        };
        let disabled = self.sending
            || self.pending > 0
            || self
                .prompt_request(target, &edit.read(cx).value())
                .is_none();
        card()
            .rounded(px(16.))
            .child(
                row()
                    .flex_wrap()
                    .gap_2()
                    .child(title(doc.speaker(ws.account.demo)))
                    .child(ws.running_model(i)),
            )
            .child(Input::new(edit).disabled(self.sending))
            .child(
                row()
                    .flex_wrap()
                    .child(muted(label).flex_1().min_w_0())
                    .when(!matches!(target, Target::Reply(_)), |v| {
                        v.child(
                            button("cancel-prompt", "Cancel")
                                .ghost()
                                .disabled(self.sending)
                                .on_click(cx.listener(|ws, _, _, cx| {
                                    ws.pages[ws.nav.current()].review.prompt = None;
                                    cx.notify()
                                })),
                        )
                    })
                    .child(
                        Button::new("send-prompt")
                            .primary()
                            .label(action)
                            .rounded(px(12.))
                            .accessibility_label(action)
                            .tooltip(action)
                            .debug_selector(|| "send-prompt".into())
                            .disabled(disabled)
                            .on_click(cx.listener(|ws, _, w, cx| ws.submit_prompt(w, cx))),
                    ),
            )
    }
}
pub(super) fn byline(ws: &Workspace, name: &str, meta: &Value) -> Div {
    row()
        .gap_2()
        .flex_wrap()
        .child(if meta["role"] == "user" {
            if let Some(image) = ws.account.photo.clone() {
                div()
                    .size(px(19.))
                    .flex_none()
                    .rounded_full()
                    .overflow_hidden()
                    .child(img(image).size_full().object_fit(ObjectFit::Cover))
                    .into_any_element()
            } else {
                character::badge(name, &Value::Null)
            }
        } else {
            character::badge(name, &meta["persona"])
        })
        .child(title(name.to_owned()))
        .child(muted(when(field(meta, "created_at"))))
}
pub(super) fn message_row(
    ws: &Workspace,
    i: usize,
    meta: &Value,
    name: &str,
    body: &str,
    selected: bool,
) -> gpui::Stateful<Div> {
    stack()
        .id(("inspector-message", i))
        .debug_selector(move || format!("inspector-message-{i}"))
        .cursor_pointer()
        .tab_index(0)
        .role(Role::Button)
        .aria_label(format!("{name} · {}", short(body, 90)))
        .rounded_lg()
        .p_2()
        .gap_1()
        .when(selected, |v| {
            v.bg(rgb(hig::SELECTED))
                .border_l_2()
                .border_color(rgb(hig::BLUE))
        })
        .hover(|v| v.bg(rgb(hig::HOVER)))
        .focus(|v| v.bg(rgb(hig::SELECTED)))
        .child(byline(ws, name, meta))
        .child(div().pl_8().text_sm().child(short(body.trim(), 150)))
}
pub(super) fn jump_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    i: usize,
    cx: &Context<Workspace>,
) -> Button {
    button(id, label)
        .ghost()
        .icon(Glyph::ArrowUpRight)
        .text_color(rgb(hig::BLUE))
        .on_click(cx.listener(move |ws, _, w, cx| {
            let d = &ws.pages[ws.nav.current()];
            d.scroll.scroll_to_top_of_item(i + usize::from(d.more));
            if w.viewport_size().width < px(800.) {
                ws.close_inspector(w, cx)
            }
            cx.notify()
        }))
}
