use super::*;

fn detail(v: &Value) -> Div {
    let text = serde_json::to_string_pretty(v).unwrap_or_default();
    div()
        .font_family("Menlo")
        .text_size(rems(0.76))
        .child(style::json_text(short(&text, 20000)))
}

pub(super) fn tags(text: &str, msg: &Value) -> Vec<&'static str> {
    let mut tags = Vec::new();
    if msg["bookmarked"] == true {
        tags.push("Pin");
    }
    if text.contains("https://") || text.contains("http://") {
        tags.push("Link");
    }
    if text.contains("- [ ]") || text.contains("- [x]") || text.contains("- [X]") {
        tags.push("Checklist");
    }
    if text.contains("```") {
        tags.push("Code");
    }
    if !list(msg, "code_changes").is_empty() || text.contains("```diff") {
        tags.push("Diff");
    }
    if !list(msg, "attachments").is_empty() {
        tags.push("Files");
    }
    tags
}

impl Review {
    fn events(&self, cx: &mut Context<Workspace>) -> Div {
        let run = self.get("run");
        let mut v = stack().child(
            row()
                .justify_between()
                .flex_wrap()
                .child(heading("Events"))
                .child(muted("Newest first")),
        );
        let mut n = 0;
        for event in list(run, "events").iter().rev() {
            let kind = field(event, "type");
            let payload = &event["payload"];
            let key = format!("event-{}-{}", field(&run["run"], "id"), event["seq"]);
            let label = format!("{}  {}", kind, field(payload, "tool"));
            let time = field(event, "at").parse::<jiff::Timestamp>().ok().map(|t| {
                t.to_zoned(jiff::tz::TimeZone::system())
                    .strftime("%H:%M:%S")
                    .to_string()
            });
            v = v.child(
                self.disclosure(key.clone(), label, Glyph::Activity, MUTED, false, cx)
                    .when_some(time, |v, t| v.child(muted(t))),
            );
            if self.expanded.contains(&key) {
                v = v.child(card().child(detail(payload)));
            }
            n += 1;
        }
        if n == 0 && self.pending == 0 {
            v = v.child(muted("No recorded activity."));
        }
        v
    }

    pub(super) fn trace(&self, doc: &Document, cx: &mut Context<Workspace>) -> Div {
        let mut v = stack();
        let mut seen = BTreeSet::new();
        let runs = doc
            .items
            .iter()
            .rev()
            .filter_map(|m| m.run_id.as_deref())
            .filter(|id| valid(id) && seen.insert(*id))
            .collect::<Vec<_>>();
        let picker = "pick-trace".to_owned();
        v = v.child(
            row()
                .flex_wrap()
                .justify_between()
                .child(heading("Run details"))
                .when(!runs.is_empty(), |v| {
                    v.child(
                        self.toggle(
                            picker.clone(),
                            self.run
                                .as_deref()
                                .map_or("Latest".to_owned(), |id| short(id, 8)),
                            cx,
                        ),
                    )
                }),
        );
        if self.expanded.contains(&picker) {
            let mut choices = row().flex_wrap();
            for (i, id) in std::iter::once(None)
                .chain(runs.into_iter().map(Some))
                .enumerate()
            {
                let pick = id.map(str::to_owned);
                choices = choices.child(
                    button(
                        ("pick-run", i),
                        id.map_or_else(|| "Latest".to_owned(), |s| short(s, 8)),
                    )
                    .disabled(self.run == pick || self.sending)
                    .on_click(cx.listener(move |ws, _, w, cx| {
                        let i = ws.nav.current();
                        let r = &mut ws.pages[i].review;
                        r.expanded.remove("pick-trace");
                        r.run = pick.clone();
                        r.data.remove("run");
                        ws.refresh_inspector(i, w, cx);
                    })),
                );
            }
            v = v.child(choices);
        }
        let data = self.get("run");
        let run = &data["run"];
        if run.is_null() {
            return if self.pending == 0 {
                v.child(muted("No run details available."))
            } else {
                v
            };
        }
        let mut info = stack().child(
            row()
                .flex_wrap()
                .child(hig::badge(
                    field(run, "state").to_owned(),
                    hig::BLUE,
                    Glyph::Activity,
                ))
                .child(muted(short(field(run, "id"), 8)))
                .when_some(run["duration_ms"].as_u64(), |v, n| {
                    v.child(muted(format!("{:.1} s", n as f64 / 1000.)))
                }),
        );
        for (k, label) in [("harness", "Harness"), ("model", "Model")] {
            if !field(run, k).is_empty() {
                info = info.child(pair(label, field(run, k).to_owned()))
            }
        }
        for (key, label) in [
            ("tool_calls", "Tool calls"),
            ("harness_ms", "Harness time"),
            ("cost_usd", "Estimated cost"),
            ("input_tokens", "Input"),
            ("cached_input_tokens", "Cached input"),
            ("output_tokens", "Output"),
        ] {
            if key == "input_tokens"
                && ["input_tokens", "cached_input_tokens", "output_tokens"]
                    .iter()
                    .any(|k| !run[*k].is_null())
            {
                info = info.child(section("Tokens"))
            }
            if !run[key].is_null() {
                let value = match key {
                    "cost_usd" => run[key].as_f64().map(|n| format!("${n:.2} USD")),
                    "harness_ms" => run[key].as_f64().map(|n| format!("{:.1} s", n / 1000.)),
                    _ => run[key].as_u64().map(overview::number),
                };
                if let Some(value) = value {
                    info = info.child(pair(label, value));
                }
            }
        }
        if !list(data, "turns").is_empty() || !list(data, "subagent_jobs").is_empty() {
            info = info.child(self.disclosure(
                "helpers".into(),
                "Turns and helpers".into(),
                Glyph::Users,
                MUTED,
                false,
                cx,
            ));
        }
        if self.expanded.contains("helpers") {
            for t in list(data, "turns") {
                info = info.child(muted(format!(
                    "Turn {}  ·  {}  {}",
                    t["seq"],
                    field(t, "status"),
                    field(t, "started_at")
                )));
            }
            for job in list(data, "subagent_jobs") {
                info = info.child(muted(format!(
                    "↳ {} · {}  {}",
                    field(job, "role"),
                    field(job, "status"),
                    field(job, "reason")
                )));
            }
        }
        v.child(info).child(self.events(cx))
    }

    pub(super) fn visual(&self, ws: &Workspace, cx: &mut Context<Workspace>) -> Div {
        let captures = list(self.get("visual-captures"), "captures");
        let mut v = stack();
        if !captures.is_empty() {
            v = v.child(
                row()
                    .justify_between()
                    .child(heading("Screenshots"))
                    .child(muted(format!(
                        "{} capture{}",
                        captures.len(),
                        if captures.len() == 1 { "" } else { "s" }
                    ))),
            );
        }
        for shot in captures {
            let id = field(shot, "id").to_owned();
            let large = self.capture.as_ref() == Some(&id);
            if self.capture.is_some() && !large {
                continue;
            }
            let mut item = entry();
            if let Some(path) = crate::live::media::attachment_path(shot)
                && let Ok(Some(image)) = ws.media.picture(&path)
            {
                item = item
                    .child(hig::preview(image, if large { 490. } else { 184. }))
                    .child(
                        row()
                            .child(title(field(shot, "filename").to_owned()).flex_1())
                            .child(
                                button(
                                    format!("expand-{id}"),
                                    if large { "Collapse" } else { "Expand" },
                                )
                                .on_click(cx.listener(
                                    move |ws, _, _, cx| {
                                        ws.pages[ws.nav.current()].review.capture =
                                            (!large).then(|| id.clone());
                                        cx.notify();
                                    },
                                )),
                            ),
                    );
            } else {
                item = item.child(ws.attachment(shot, true, cx));
                if large {
                    item = item.child(button("close-capture", "Collapse").on_click(cx.listener(
                        |ws, _, _, cx| {
                            ws.pages[ws.nav.current()].review.capture = None;
                            cx.notify()
                        },
                    )))
                }
            }
            v = v.child(item.child(muted(format!(
                "{} · {} · {}",
                field(shot, "source"),
                field(shot, "content_type"),
                when(field(shot, "created_at"))
            ))));
        }
        let state = self.get("playground");
        let pg = &state["playground"];
        if !pg.is_null() {
            let status = field(pg, "state");
            let mut info = stack().mt_3().child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .child(heading("Playground"))
                    .child(hig::badge(
                        status.to_owned(),
                        if status == "running" {
                            hig::GREEN
                        } else {
                            MUTED
                        },
                        Glyph::Terminal,
                    )),
            );
            for key in ["branch", "step", "error"] {
                if !field(pg, key).is_empty() {
                    info = info.child(muted(short(field(pg, key), 4000)))
                }
            }
            if !list(pg, "processes").is_empty() || !field(pg, "error_log").is_empty() {
                info = info.child(self.disclosure(
                    "processes".into(),
                    "Processes and logs".into(),
                    Glyph::Terminal,
                    MUTED,
                    false,
                    cx,
                ));
                if self.expanded.contains("processes") {
                    for process in list(pg, "processes") {
                        info = info.child(detail(process))
                    }
                    info = info.child(muted(short(field(pg, "error_log"), 4000)));
                }
            }
            v = v.child(info);
        } else if state["saved_spec"] == true {
            v = v.child(muted("Saved playground configuration"));
        }
        v.child(self.canvases("", cx))
    }

    fn outline(&self, ws: &Workspace, doc: &Document, cx: &mut Context<Workspace>) -> Div {
        let q = query(&self.filter, cx);
        let mut chips = row().gap_1().flex_wrap();
        for (tag, label) in [
            ("", "All"),
            ("Pin", "Pinned"),
            ("Files", "Files"),
            ("Link", "Links"),
            ("Code", "Code"),
            ("Diff", "Diff"),
            ("Checklist", "Checklist"),
        ] {
            let tag = (!tag.is_empty()).then_some(tag);
            if tag.is_some()
                && tag != self.tag
                && matches!(label, "Code" | "Diff" | "Checklist")
                && !doc
                    .items
                    .iter()
                    .zip(&doc.meta)
                    .any(|(m, v)| tags(&m.body_md, v).contains(&label))
            {
                continue;
            }
            chips = chips.child(
                button(format!("outline-{label}"), label)
                    .when(self.tag == tag, |v| {
                        v.bg(rgb(hig::SELECTED)).text_color(rgb(hig::BLUE))
                    })
                    .on_click(cx.listener(move |ws, _, _, cx| {
                        ws.pages[ws.nav.current()].review.tag = tag;
                        cx.notify()
                    })),
            );
        }
        let mut v = stack().child(search(&self.filter)).child(chips);
        let mut count = 0;
        let current = doc
            .scroll
            .state
            .logical_scroll_top()
            .item_ix
            .saturating_sub(usize::from(doc.more));
        for (i, m) in doc.items.iter().enumerate() {
            let msg = doc
                .meta
                .get(i)
                .filter(|x| x["id"] == m.id)
                .unwrap_or(&Value::Null);
            let tags = tags(&m.body_md, msg);
            let name = Self::speaker(ws, msg, doc);
            if self.tag.is_some_and(|tag| !tags.contains(&tag))
                || (!q.is_empty()
                    && !format!("{name} {} {} {}", m.role, tags.join(" "), m.body_md)
                        .to_lowercase()
                        .contains(&q))
            {
                continue;
            }
            count += 1;
            let scroll = doc.scroll.clone();
            let index = i + usize::from(doc.more);
            v = v.child(
                threads::message_row(ws, i, msg, &name, &m.body_md, i == current)
                    .when(!tags.is_empty(), |v| {
                        v.child(muted(tags.join(" · ")).pl_8())
                    })
                    .on_click(cx.listener(move |ws, _, w, cx| {
                        scroll.scroll_to_top_of_item(index);
                        if w.viewport_size().width < px(800.) {
                            ws.close_inspector(w, cx)
                        }
                        cx.notify()
                    })),
            );
        }
        if count == 0 {
            v = v.child(muted("No matching messages."))
        }
        if self.tag.is_none() && (!self.summaries().is_empty() || self.canvas.is_some()) {
            v = v.child(self.canvases(&q, cx))
        }
        v
    }
}

impl Review {
    pub(super) fn prompt_request(&self, target: &Target, body: &str) -> Option<(String, Value)> {
        if body.trim().is_empty()
            || !valid(&self.chat)
            || (self.panel == Threads && self.errors.contains_key("asides"))
        {
            return None;
        }
        let root = format!("/api/v1/chats/{}", self.chat);
        match target {
            Target::Thread(id) if self.panel == Threads && valid(id) => Some((
                format!("{root}/asides"),
                json!({"body":body,"anchor_message_id":id}),
            )),
            Target::Reply(id)
                if self.panel == Threads
                    && valid(id)
                    && self.thread.as_ref() == Some(id)
                    && list(self.get("asides"), "asides").iter().any(|t| {
                        t["id"] == id.as_str() && t["archived"] != true && t["state"] != "running"
                    }) =>
            {
                Some((format!("/api/v1/chats/{id}/messages"), json!({"body":body})))
            }
            Target::Steer { run, path, line }
                if matches!(self.panel, Live | Branch)
                    && self.running()
                    && valid(run)
                    && field(self.get("chat"), "current_run_id") == run
                    && *line > 0
                    && !path.is_empty() =>
            {
                Some((
                    format!("{root}/steer"),
                    json!({"body":body,"file_path":path,"line_number":line}),
                ))
            }
            _ => None,
        }
    }
}

impl Workspace {
    pub(super) fn start_prompt(&mut self, target: Target, w: &mut Window, cx: &mut Context<Self>) {
        let r = &mut self.pages[self.nav.current()].review;
        if self.client.is_none() || r.sending {
            return;
        }
        r.park_prompt();
        r.open_prompt(target, w, cx);
        if let Some((_, editor)) = &r.prompt {
            editor.update(cx, |s, cx| s.focus(w, cx));
        }
        r.notice = None;
        cx.notify();
    }

    pub(super) fn submit_prompt(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let doc = &mut self.pages[self.nav.current()];
        let r = &mut doc.review;
        if r.sending || r.pending != 0 {
            return;
        }
        let Some((target, editor)) = &r.prompt else {
            return;
        };
        if let Target::Thread(id) = target
            && !doc.items.iter().any(|m| m.id == *id)
        {
            return;
        }
        let body = editor.read(cx).value();
        let Some((path, payload)) = r.prompt_request(target, body.as_ref()) else {
            r.notice = Some("This target is no longer active. Cancel the draft and refresh.");
            cx.notify();
            return;
        };
        let target = target.clone();
        self.inspector_post(path, payload, Some(target), w, cx);
    }

    pub(super) fn inspector_post(
        &mut self,
        path: String,
        body: Value,
        target: Option<Target>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let i = self.nav.current();
        let doc = &mut self.pages[i];
        let r = &mut doc.review;
        if self.client.is_none()
            || r.sending
            || r.pending != 0
            || doc.existing.as_ref() != Some(&r.chat)
        {
            return;
        }
        let budget = path.ends_with("/budget");
        r.sending = true;
        r.notice = None;
        let generation = r.generation.clone();
        self.request(
            Method::POST,
            path,
            Some(body),
            w,
            cx,
            move |ws, result, w, cx| {
                let Some(doc) = ws.pages.get_mut(i) else {
                    return;
                };
                let r = &mut doc.review;
                if !Rc::ptr_eq(&generation, &r.generation) || doc.existing.as_ref() != Some(&r.chat)
                {
                    return;
                }
                r.sending = false;
                match result {
                    Ok(value) => {
                        if matches!(target, Some(Target::Thread(_))) {
                            r.picking = false;
                            r.data.remove("replies");
                            r.thread = value["id"]
                                .as_str()
                                .filter(|id| valid(id))
                                .map(str::to_owned);
                        }
                        if target.is_some() {
                            r.prompt = None;
                        }
                        r.notice = Some(if target.is_some() {
                            "Message sent."
                        } else if budget {
                            "Thread budget updated."
                        } else {
                            "Push decision submitted."
                        });
                        if target.is_none() && !budget {
                            // Keep the transcript's inline push card in sync with this decision.
                            if let Some(push) = doc
                                .pushes
                                .iter_mut()
                                .find(|p| p["id"] == value["id"] && valid(field(&value, "id")))
                            {
                                *push = value;
                            }
                            r.data.remove("push-requests");
                        }
                        if target.is_none() && !budget {
                            ws.sync_cards(i, w, cx)
                        }
                        if ws.inspector && ws.nav.current() == i {
                            ws.refresh_inspector(i, w, cx);
                        }
                    }
                    Err(error) => {
                        r.notice = Some(error);
                    }
                }
                cx.notify();
            },
        );
        cx.notify();
    }
}

impl Review {
    pub(super) fn pins(&self) -> &[Value] {
        list(self.get("result-pins"), "result-pins")
    }
    pub(super) fn outline_tabs(
        &self,
        ws: &Workspace,
        doc: &Document,
        cx: &mut Context<Workspace>,
    ) -> Div {
        let selected = doc.results.showing;
        let i = ws.nav.current();
        let mut tabs = tabs();
        for (on, label) in [
            (false, "Messages".into()),
            (true, format!("Results  {}", doc.results.entries.len())),
        ] {
            tabs = tabs.child(
                button(
                    if on {
                        "outline-results"
                    } else {
                        "outline-messages"
                    },
                    label,
                )
                .ghost()
                .flex_1()
                .when(on == selected, |b| {
                    b.bg(rgb(hig::SELECTED)).text_color(rgb(hig::BLUE))
                })
                .on_click(cx.listener(move |ws, _, _, cx| {
                    ws.pages[i].results.showing = on;
                    ws.pages[i].scroll.invalidate();
                    cx.notify();
                })),
            );
        }
        let mut view = stack().child(tabs);
        if !selected {
            return view.child(self.outline(ws, doc, cx));
        }
        let q = query(&self.result_filter, cx);
        view = view.child(search(&self.result_filter)).child(
            row()
                .justify_between()
                .flex_wrap()
                .child(heading("From this chat"))
                .child(muted(doc.results.entries.len().to_string())),
        );
        let mut found = 0;
        if doc.results.entries.is_empty() {
            view = view.child(muted("No results in the loaded replies."));
        }
        for (n, item) in doc.results.entries.iter().enumerate() {
            if !q.is_empty()
                && !format!("{} {}", item.title, item.kind)
                    .to_lowercase()
                    .contains(&q)
            {
                continue;
            }
            found += 1;
            let active = doc
                .results
                .selected
                .as_ref()
                .map_or(n == 0, |(m, k)| m == &item.message && k == &item.key);
            let selected_key = (item.message.clone(), item.key.clone());
            let mut kind = item.kind.replace('-', " ");
            if let Some(initial) = kind.get_mut(..1) {
                initial.make_ascii_uppercase()
            }
            let label = if item.date.is_empty() {
                kind
            } else {
                format!("{kind} · {}", item.date)
            };
            let pin = self.pins().iter().any(|p| item.matches(p));
            let mut description = row().gap_2().child(
                stack()
                    .flex_1()
                    .gap_1()
                    .child(title(item.title.clone()))
                    .child(muted(label)),
            );
            if let Some(space) = doc.space_id.clone() {
                let output = item.clone();
                let action = if pin {
                    "Unpin from Space"
                } else {
                    "Pin to Space"
                };
                description = description.child(
                    Button::new(("result-pin", n))
                        .small()
                        .ghost()
                        .icon(if pin { Glyph::PinOff } else { Glyph::Pin })
                        .tooltip(action)
                        .accessibility_label(action)
                        .debug_selector(move || format!("inspector-pin-{n}"))
                        .when(pin, |v| v.bg(rgb(hig::SELECTED)).text_color(rgb(hig::BLUE)))
                        .disabled(
                            ws.space_view.pinning.is_some()
                                || !self.get("result-pins")["result-pins"].is_array(),
                        )
                        .on_click(cx.listener(move |ws, _, w, cx| {
                            ws.set_result_pin(space.clone(), output.clone(), !pin, w, cx)
                        })),
                );
            }
            view = view.child(
                stack()
                    .mb_2()
                    .child(
                        stack()
                            .id(("result", n))
                            .debug_selector(move || format!("result-{n}"))
                            .tab_index(0)
                            .role(Role::Button)
                            .aria_label(format!("Go to {}", item.title))
                            .cursor_pointer()
                            .rounded_lg()
                            .border_1()
                            .border_color(rgb(if active { hig::BLUE } else { hig::LINE }))
                            .hover(|v| v.bg(rgb(hig::HOVER)))
                            .focus_visible(|v| v.border_color(rgb(TEXT)))
                            .child(item.inspector_preview())
                            .on_click(cx.listener(move |ws, _, w, cx| {
                                let d = &mut ws.pages[i];
                                d.results.selected = Some(selected_key.clone());
                                d.jump = Some(selected_key.0.clone());
                                d.scroll.invalidate();
                                ws.reveal_match(i, w, cx);
                                if w.viewport_size().width < px(800.) {
                                    ws.inspector = false;
                                }
                                cx.notify();
                            })),
                    )
                    .child(description),
            );
        }
        if found == 0 && !q.is_empty() {
            view = view.child(muted("No matching results."))
        }
        if doc.more {
            view = view.child(
                button("older-results", "Load earlier replies")
                    .disabled(doc.loading_more)
                    .on_click(cx.listener(move |ws, _, w, cx| ws.older(i, w, cx))),
            );
        }
        view
    }
}
impl Workspace {
    pub(in crate::shell) fn result_action(
        &self,
        i: usize,
        n: usize,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let d = self.pages.get(i)?;
        if !d.results.showing || d.review.panel != Outline {
            return None;
        }
        let id = d.space_id.clone()?;
        let item = match &d.results.selected {
            Some((msg, key)) => d
                .results
                .entries
                .iter()
                .find(|o| o.message == *msg && o.key == *key),
            None => d.results.entries.first(),
        }?
        .clone();
        if d.items.get(n)?.id != item.message {
            return None;
        }
        let pinned = d.review.pins().iter().any(|p| item.matches(p));
        let name = self
            .spaces
            .iter()
            .find(|s| s.id == id)
            .map_or("Space", |s| s.name.as_str());
        let label = if pinned {
            format!("Unpin from {name}")
        } else {
            format!("Pin to {name}")
        };
        Some(
            row()
                .w_full()
                .max_w(px(self.hub.appearance.column()))
                .flex_wrap()
                .justify_between()
                .child(muted(format!(
                    "Original reply · {} of {} · {}",
                    n + 1,
                    d.items.len(),
                    item.title
                )))
                .child(
                    button(("pin-result", n), label)
                        .icon(gpui_kit_assets::IconName::Pin)
                        .debug_selector(|| "pin-result".into())
                        .when(!pinned, |b| b.primary())
                        .disabled(
                            self.space_view.pinning.is_some()
                                || !d.review.get("result-pins")["result-pins"].is_array(),
                        )
                        .on_click(cx.listener(move |ws, _, w, cx| {
                            ws.set_result_pin(id.clone(), item.clone(), !pinned, w, cx)
                        })),
                ),
        )
    }
}
