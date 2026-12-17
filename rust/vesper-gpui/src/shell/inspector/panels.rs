use super::*;

fn detail(v: &Value) -> Div {
    let text = serde_json::to_string_pretty(v).unwrap_or_default();
    div()
        .font_family("Menlo")
        .text_size(px(11.))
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
        let mut v = stack().child(title("Events · newest first"));
        let mut n = 0;
        for event in list(run, "events").iter().rev() {
            let kind = field(event, "type");
            let payload = &event["payload"];
            let key = format!("event-{}-{}", field(&run["run"], "id"), event["seq"]);
            let label = format!(
                "{}  {}  {}",
                field(event, "at").get(11..19).unwrap_or_default(),
                kind,
                field(payload, "tool")
            );
            v = v.child(self.toggle(key.clone(), label, cx));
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
        if !runs.is_empty() {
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
        let mut info = card()
            .child(title(format!(
                "{}  ·  {}",
                field(run, "state"),
                field(run, "model")
            )))
            .child(muted(field(run, "id").to_owned()));
        for (key, label) in [
            ("tool_calls", "Tool calls"),
            ("input_tokens", "Input tokens"),
            ("output_tokens", "Output tokens"),
            ("cached_input_tokens", "Cached tokens"),
            ("cost_usd", "Cost (USD)"),
            ("harness_ms", "Harness (ms)"),
        ] {
            if !run[key].is_null() {
                info = info.child(format!("{label}  {}", run[key]));
            }
        }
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
        v.child(info).child(self.events(cx))
    }

    pub(super) fn visual(&self, ws: &Workspace, cx: &mut Context<Workspace>) -> Div {
        let captures = list(self.get("visual-captures"), "captures");
        let mut v = stack().child(title(format!("Screenshots ({})", captures.len())));
        for shot in captures {
            v = v.child(
                card()
                    .child(ws.attachment(shot, true, cx))
                    .child(muted(format!(
                        "{}  ·  {}  ·  {}",
                        field(shot, "source"),
                        field(shot, "content_type"),
                        field(shot, "created_at")
                    ))),
            );
        }
        let state = self.get("playground");
        let pg = &state["playground"];
        if !pg.is_null() {
            let mut info = card().child(title(format!("Playground · {}", field(pg, "state"))));
            for key in ["branch", "step", "error", "error_log"] {
                if !field(pg, key).is_empty() {
                    info = info.child(muted(short(field(pg, key), 4000)));
                }
            }
            for process in list(pg, "processes") {
                info = info.child(detail(process));
            }
            v = v.child(info);
        } else if state["saved_spec"] == true {
            v = v.child(muted("Saved playground configuration"));
        }
        v.child(self.canvases("", cx))
    }

    pub(super) fn goals(&self) -> Div {
        let bundle = self.get("goal");
        let goal = &bundle["goal"];
        let mut v = stack();
        if !goal.is_null() {
            v = v.child(
                card()
                    .child(title(field(goal, "title").to_owned()))
                    .child(muted(field(goal, "status").to_owned()))
                    .child(field(goal, "original_prompt").to_owned()),
            );
            for c in list(goal, "criteria") {
                v = v.child(
                    card()
                        .child(title(format!(
                            "{} · {}",
                            field(c, "status"),
                            field(c, "text")
                        )))
                        .child(muted(field(c, "evidence").to_owned())),
                );
            }
            v = v.child(title(format!(
                "Iterations · {} / {}",
                list(bundle, "iterations").len(),
                goal["max_iterations"]
            )));
            for it in list(bundle, "iterations").iter().rev() {
                let mut item = card().child(title(format!(
                    "#{} · {} · {}/{} criteria",
                    it["iteration_num"],
                    field(it, "verdict_status"),
                    it["criteria_met_count"],
                    it["criteria_total_count"]
                )));
                for key in ["completed", "remaining"] {
                    for step in list(&it["progress"], key) {
                        item = item.child(format!("{key} · {}", step.as_str().unwrap_or_default()));
                    }
                }
                v = v.child(item.child(muted(field(it, "next_brief").to_owned())));
            }
        } else if !bundle.is_null() {
            v = v.child(muted("No goal has been started."));
        }
        for proposal in list(bundle, "proposals") {
            let mut item = card().child(title(format!("Proposal · {}", field(proposal, "status"))));
            for reason in list(proposal, "rationale_bullets") {
                item = item.child(reason.as_str().unwrap_or_default().to_owned());
            }
            v = v.child(item);
        }
        v
    }

    pub(super) fn outline(&self, doc: &Document, cx: &mut Context<Workspace>) -> Div {
        let mut v = stack();
        let mut query = String::new();
        if let Some(editor) = &self.filter {
            query = editor.read(cx).value().trim().to_lowercase();
            v = v.child(Input::new(editor));
        }
        let mut count = 0;
        for (i, m) in doc.items.iter().enumerate() {
            let msg = doc
                .meta
                .get(i)
                .filter(|x| x["id"] == m.id)
                .unwrap_or(&Value::Null);
            let label = format!("{}  ·  {}", m.role, tags(&m.body_md, msg).join("  "));
            if !query.is_empty()
                && !label.to_lowercase().contains(&query)
                && !m.body_md.to_lowercase().contains(&query)
            {
                continue;
            }
            count += 1;
            let scroll = doc.scroll.clone();
            let index = i + usize::from(doc.more);
            v = v.child(
                card()
                    .id(("outline", i))
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(BORDER)))
                    .child(muted(label))
                    .child(short(m.body_md.trim(), 150))
                    .on_click(cx.listener(move |ws, _, w, cx| {
                        scroll.scroll_to_top_of_item(index);
                        if w.viewport_size().width < px(800.) {
                            ws.inspector = false;
                        }
                        cx.notify();
                    })),
            );
        }
        if count == 0 {
            v = v.child(muted("No matching messages."));
        }
        v.child(self.canvases(&query, cx))
    }

    pub(super) fn context_panel(&self, doc: &Document, ws: &Workspace) -> Div {
        let chat = self.get("chat");
        let space = self.get("space");
        let mut v = stack().child(title(doc.page.title.clone()));
        let mut info = card();
        for (key, name) in [
            ("harness", "Harness"),
            ("model", "Model"),
            ("effort", "Effort"),
            ("execution_backend", "Backend"),
            ("repo_url", "Repository"),
        ] {
            if !field(chat, key).is_empty() {
                info = info.child(format!("{name}  {}", field(chat, key)));
            }
        }
        for key in ["persona", "speaker"] {
            if !field(&chat[key], "name").is_empty() {
                info = info.child(format!("{key}  {}", field(&chat[key], "name")));
            }
        }
        if let Some(tokens) = chat["context_tokens"].as_u64() {
            info = info.child(title(format!("{tokens} context tokens")));
            if let Some(limit) = chat["effective_auto_rollover_tokens"]
                .as_u64()
                .filter(|n| *n > 0)
            {
                info = info.child(muted(format!(
                    "{}% of {limit} rollover threshold",
                    u128::from(tokens) * 100 / u128::from(limit)
                )));
            }
        }
        v = v.child(info);
        if let Some(id) = &doc.space_id {
            let name = ws
                .spaces
                .iter()
                .find(|s| s.id == *id)
                .map(|s| s.name.as_str())
                .unwrap_or_else(|| field(space, "name"));
            let mut info = card().child(title(format!("Space · {name}")));
            for key in ["description", "instructions"] {
                if !field(space, key).is_empty() {
                    info = info.child(muted(key)).child(field(space, key).to_owned());
                }
            }
            if let Some(local) = space["space_memory"].as_bool() {
                info = info.child(muted(if local {
                    "Memory stays in this space"
                } else {
                    "Space-only memory off"
                }));
            }
            for link in list(space, "knowledge_links") {
                info = info.child(format!(
                    "{} · {} ({} pages)",
                    field(link, "kind"),
                    field(link, "path"),
                    link["page_count"]
                ));
            }
            for repo in list(space, "repositories") {
                info = info.child(format!(
                    "{}  {}",
                    field(repo, "repo_url"),
                    if repo["read_only"] == true {
                        "read only"
                    } else {
                        ""
                    }
                ));
            }
            v = v.child(info);
        }
        for msg in list(self.get("messages?limit=200"), "messages")
            .iter()
            .rev()
        {
            for reference in list(msg, "context_refs") {
                v = v.child(muted(format!(
                    "#{} · {}  {}{}",
                    msg["seq"],
                    field(reference, "kind"),
                    field(reference, "key"),
                    field(reference, "id")
                )));
            }
        }
        v
    }
}

impl Review {
    pub(super) fn threads(&self, doc: &Document, cx: &mut Context<Workspace>) -> Div {
        let mut v = stack();
        let space = self.get("space");
        if field(space, "coordinator_chat_id") == self.chat
            && !self.chat.is_empty()
            && self.thread.is_none()
        {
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
                v = v.child(title(format!("{name} · {}", group.len())));
                for t in group {
                    let id = field(t, "chat_id");
                    if !valid(id) {
                        continue;
                    }
                    let path = format!("/chat/{id}");
                    v = v.child(
                        card()
                            .child(
                                button(format!("coord-{id}"), field(t, "title").to_owned())
                                    .on_click(
                                        cx.listener(move |s, _, w, cx| s.hub_open(&path, w, cx)),
                                    ),
                            )
                            .child(muted(format!(
                                "{} · {} tokens · {} approvals",
                                field(t, "persona_name"),
                                t["tokens_used"].as_i64().unwrap_or(0),
                                t["pending_approvals"].as_i64().unwrap_or(0)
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
                                    actions = actions.child(
                                        button(
                                            key.clone(),
                                            if confirming {
                                                format!("Confirm {label}")
                                            } else {
                                                label.into()
                                            },
                                        )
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
                                card.child(actions)
                            }),
                    );
                }
            }
            let proposals = list(self.get("proposals"), "proposals");
            if let Some(space) = doc.space_id.clone() {
                v = v.child(
                    button(
                        "coord-space",
                        format!("Manage budgets and memory · {} pending", proposals.len()),
                    )
                    .on_click(
                        cx.listener(move |s, _, w, cx| s.show_spaces(Some(space.clone()), w, cx)),
                    ),
                );
            }
            v = v.child(title("Conversation threads"));
        }
        let asides = list(self.get("asides"), "asides");
        let disabled = self.sending || self.prompt.is_some() || self.pending > 0;
        if let Some(id) = &self.thread {
            v = v.child(
                button("threads-back", "All threads")
                    .ghost()
                    .disabled(disabled)
                    .on_click(cx.listener(|ws, _, w, cx| {
                        let i = ws.nav.current();
                        ws.pages[i].review.thread = None;
                        ws.refresh_inspector(i, w, cx);
                    })),
            );
            let Some(thread) = asides.iter().find(|t| t["id"] == id.as_str()) else {
                return v;
            };
            if thread["second_opinion"] == true {
                v = v.child(title("Second opinion")).child(muted(format!(
                    "{} · {}",
                    field(thread, "harness"),
                    field(thread, "model")
                )));
            }
            if let Some(anchor) = doc
                .items
                .iter()
                .find(|m| m.id == field(thread, "anchor_message_id"))
            {
                v = v.child(
                    card()
                        .child(muted("Original message"))
                        .child(short(&anchor.body_md, 600)),
                );
            }
            for reply in list(self.get("replies"), "messages")
                .iter()
                .filter(|m| m["role"] != "system")
            {
                v = v.child(
                    card()
                        .child(muted(field(reply, "role").to_owned()))
                        .child(field(reply, "body_md").to_owned()),
                );
            }
            let replies = list(self.get("replies"), "messages");
            if replies.iter().any(|m| m["role"] == "assistant") && thread["state"] != "running" {
                let replies = replies.to_vec();
                let t = thread.clone();
                v = v.child(
                    button("thread-actions", "Continue…")
                        .disabled(disabled)
                        .on_click(cx.listener(move |s, _, w, cx| {
                            s.thread_actions(t.clone(), replies.clone(), w, cx)
                        })),
                )
            }
            let id = id.clone();
            return v.child(muted(field(thread, "state").to_owned())).child(
                button("reply-thread", "Reply in thread")
                    .disabled(
                        disabled || thread["archived"] == true || thread["state"] == "running",
                    )
                    .on_click(cx.listener(move |ws, _, w, cx| {
                        ws.start_prompt(Target::Reply(id.clone()), w, cx)
                    })),
            );
        }
        for t in asides.iter().rev() {
            let id = field(t, "id").to_owned();
            if !valid(&id) {
                continue;
            }
            let anchor = doc
                .items
                .iter()
                .find(|m| m.id == field(t, "anchor_message_id"));
            let name = anchor.map_or_else(|| field(t, "title"), |m| m.body_md.as_str());
            v = v.child(
                card()
                    .child(short(name, 140))
                    .child(muted(field(t, "state").to_owned()))
                    .child(
                        button(
                            format!("aside-{id}"),
                            if t["second_opinion"] == true {
                                "View second opinion"
                            } else {
                                "View thread"
                            },
                        )
                        .disabled(disabled)
                        .on_click(cx.listener(move |ws, _, w, cx| {
                            let i = ws.nav.current();
                            ws.pages[i].review.thread = Some(id.clone());
                            ws.refresh_inspector(i, w, cx);
                        })),
                    ),
            );
        }
        v = v.child(title("Start a thread on a message"));
        for (i, m) in doc
            .items
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, m)| matches!(m.role.as_str(), "user" | "assistant") && valid(&m.id))
        {
            let id = m.id.clone();
            v = v.child(
                card()
                    .child(muted(m.role.clone()))
                    .child(short(&m.body_md, 120))
                    .child(
                        button(("ask-thread", i), "Ask about this…")
                            .disabled(disabled || !self.data.contains_key("asides"))
                            .on_click(cx.listener(move |ws, _, w, cx| {
                                ws.start_prompt(Target::Thread(id.clone()), w, cx)
                            })),
                    ),
            );
        }
        v
    }

    pub(super) fn composer(
        &self,
        target: &Target,
        editor: &Entity<InputState>,
        cx: &mut Context<Workspace>,
    ) -> Div {
        let (label, action) = match target {
            Target::Thread(_) => (
                "Ask about this message in a separate thread".into(),
                "Start thread",
            ),
            Target::Reply(_) => ("Reply only in this thread".into(), "Send reply"),
            Target::Steer { path, line, .. } => (
                format!("{path} · line {line}\nSteering may interrupt the active reply."),
                "Send steer",
            ),
        };
        let empty = editor.read(cx).value().trim().is_empty();
        card()
            .child(muted(label))
            .child(Input::new(editor).disabled(self.sending))
            .child(
                row()
                    .child(
                        button("cancel-prompt", "Cancel")
                            .disabled(self.sending)
                            .on_click(cx.listener(|ws, _, _, cx| {
                                ws.pages[ws.nav.current()].review.prompt = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        button("send-prompt", action)
                            .disabled(empty || self.sending || self.pending != 0)
                            .on_click(cx.listener(|ws, _, w, cx| {
                                ws.submit_prompt(w, cx);
                            })),
                    ),
            )
    }

    pub(super) fn prompt_request(&self, target: &Target, body: &str) -> Option<(String, Value)> {
        if body.trim().is_empty() || !valid(&self.chat) {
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
                if self.panel == Live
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
        if self.client.is_none() || r.sending || r.prompt.is_some() {
            return;
        }
        let editor = cx.new(|cx| InputState::new(w, cx).placeholder("Write a message…"));
        cx.observe(&editor, |_, _, cx| cx.notify()).detach();
        editor.update(cx, |s, cx| s.focus(w, cx));
        r.prompt = Some((target, editor));
        r.notice = None;
        cx.notify();
    }

    fn submit_prompt(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let doc = &mut self.pages[self.nav.current()];
        let r = &mut doc.review;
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
    fn pins(&self) -> &[Value] {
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
        let mut tabs = row()
            .p(px(3.))
            .rounded_md()
            .bg(rgb(hig::SUNKEN))
            .flex_wrap();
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
            return view.child(self.outline(doc, cx));
        }
        if doc.results.entries.is_empty() {
            view = view.child(muted("No results in the loaded replies."));
        }
        for (n, item) in doc.results.entries.iter().enumerate() {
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
            view = view.child(
                row()
                    .id(("result", n))
                    .debug_selector(move || format!("result-{n}"))
                    .tab_index(0)
                    .role(Role::Button)
                    .aria_label(format!("Go to {}", item.title))
                    .cursor_pointer()
                    .gap_3()
                    .p_2()
                    .rounded_lg()
                    .border_1()
                    .border_color(rgb(if active { hig::BLUE } else { hig::LINE }))
                    .when(active, |d| d.bg(rgb(hig::SELECTED)))
                    .hover(|v| v.bg(rgb(hig::HOVER)))
                    .focus_visible(|v| v.border_color(rgb(TEXT)))
                    .child(item.preview())
                    .child(
                        stack()
                            .gap_1()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(item.title.clone()),
                            )
                            .child(muted(label)),
                    )
                    .when(pin, |v| {
                        v.child(hig::icon(gpui_kit_assets::IconName::Pin, hig::BLUE, 15.))
                    })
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
            );
        }
        if doc.more {
            view = view.child(
                button("older-results", "Load earlier replies")
                    .disabled(doc.loading_more)
                    .on_click(cx.listener(move |ws, _, w, cx| ws.older(i, w, cx))),
            );
        }
        if let Some(id) = doc.space_id.clone() {
            let name = ws
                .spaces
                .iter()
                .find(|s| s.id == id)
                .map_or("Space", |s| s.name.as_str());
            view = view.child(
                stack()
                    .mt_3()
                    .pt_3()
                    .border_t_1()
                    .border_color(rgb(BORDER))
                    .child(
                        row()
                            .gap_2()
                            .child(hig::icon(gpui_kit_assets::IconName::Layers, hig::BLUE, 16.))
                            .child(title(format!("Pinned to {name}")).flex_1())
                            .child(title(self.pins().len().to_string()).text_color(rgb(hig::BLUE))),
                    )
                    .child(
                        button("open-results-space", "Open Space →")
                            .ghost()
                            .text_color(rgb(hig::BLUE))
                            .on_click(cx.listener(move |ws, _, w, cx| {
                                ws.show_spaces(Some(id.clone()), w, cx)
                            })),
                    ),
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
