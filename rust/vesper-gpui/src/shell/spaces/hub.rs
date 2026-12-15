use super::*;
mod board;
mod history;

fn now_epoch() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

fn optional(v: &Value, key: &str) -> Option<String> {
    v[key].as_str().map(str::to_owned)
}

pub(super) fn chat_summary(v: &Value) -> Option<ChatSummary> {
    let mut chat: ChatSummary = serde_json::from_value(v.clone()).ok()?;
    if chat.id.is_empty() {
        return None;
    }
    if chat.title.trim().is_empty() {
        chat.title = "Untitled Chat".into()
    }
    chat.space_id = chat.space_id.or_else(|| optional(&v["space"], "id"));
    chat.persona_id = chat.persona_id.or_else(|| optional(&v["persona"], "id"));
    chat.persona_name = chat
        .persona_name
        .or_else(|| optional(&v["persona"], "name"));
    chat.repository_url = chat.repository_url.or_else(|| optional(v, "repo_url"));
    if v["state"] == "running" && chat.active_run_id.is_none() {
        chat.active_run_id = optional(v, "current_run_id")
    }
    Some(chat)
}

fn ordered(rows: &[Value], ids: Vec<String>) -> Vec<&Value> {
    let by_id: BTreeMap<_, _> = rows.iter().map(|r| (s(r, "id"), r)).collect();
    ids.iter()
        .filter_map(|id| by_id.get(id.as_str()).copied())
        .collect()
}

fn status(chat: &Value) -> String {
    let unread = num(chat, "unread");
    let mut parts = Vec::new();
    if unread > 0 {
        parts.push(format!("{unread} unread"))
    }
    for text in [
        s(chat, "state"),
        s(&chat["persona"], "name"),
        s(chat, "model"),
        s(chat, "repo_url"),
        s(chat, "last_message_at")
            .split('T')
            .next()
            .unwrap_or_default(),
    ] {
        if !text.is_empty() {
            parts.push(text.to_owned())
        }
    }
    parts.join("  ·  ")
}

impl Spaces {
    fn filters(&self, options: &[&'static str], cx: &mut Cx) -> Div {
        let mut bar = line().child(
            div()
                .flex_1()
                .min_w(px(160.))
                .child(Input::new(&self.search)),
        );
        for &name in options {
            bar = bar.child(selected(
                button(
                    format!("filter-{name}"),
                    if self.id.is_some() && name == "All" {
                        "Overview"
                    } else {
                        name
                    },
                    cx,
                    move |this, _, cx| {
                        this.space_view.filter = name;
                        cx.notify()
                    },
                ),
                self.filter == name,
            ));
        }
        bar
    }
    pub(super) fn more(&self, key: &'static str, cx: &mut Cx) -> Div {
        div().when(
            self.get(key)["has_more"] == true && !self.failures.contains_key(key),
            |d| {
                d.child(
                    button(
                        format!("more-{key}"),
                        format!("Load more {key}"),
                        cx,
                        move |this, w, cx| this.read_spaces(key, true, w, cx),
                    )
                    .disabled(self.loading.contains(key)),
                )
            },
        )
    }
}

impl Workspace {
    pub(super) fn chat_link(&self, key: String, id: String, cx: &mut Cx) -> Button {
        button(key, "Open chat", cx, move |this, w, cx| {
            if let Some(index) = this
                .pages
                .iter()
                .position(|p| p.existing.as_ref() == Some(&id))
            {
                this.navigate(index, w, cx);
                return;
            }
            if this.client.is_none() {
                return;
            }
            let generation = this.space_view.generation;
            this.request(
                Method::GET,
                format!("{API}/chats/{id}"),
                None,
                w,
                cx,
                move |this, result, w, cx| {
                    if this.space_view.generation != generation
                        || this.client.is_none()
                        || this.nav.current() != super::super::SPACES
                    {
                        return;
                    }
                    match result.and_then(|data| {
                        chat_summary(data.get("chat").unwrap_or(&data)).ok_or("Couldn’t read chat")
                    }) {
                        Ok(chat) => this.open_server_chat(chat, w, cx),
                        Err(e) => {
                            this.space_view.error = Some(e);
                            cx.notify()
                        }
                    }
                },
            )
        })
    }

    pub(super) fn space_directory(&self, cx: &mut Cx) -> Div {
        let v = &self.space_view;
        let query = v.search.read(cx).value();
        let rows = v.rows("spaces");
        let sorted = logic::sh_ws_spaces_sort_by_activity(
            rows.iter()
                .map(|r| logic::ShWsSpaceActivityInput {
                    id: s(r, "id").into(),
                    name: s(r, "name").into(),
                    last_activity_at: optional(r, "last_activity_at"),
                    updated_at: s(r, "updated_at").into(),
                })
                .collect(),
        );
        let mut body = stack().child(v.filters(&["All", "In flight", "Unread", "With tasks"], cx));
        if rows.is_empty() {
            return body.when(v.data.contains_key("spaces"),|d|d.child(panel().child(heading("Create your first space")).child(hint("Group chats around a project with shared instructions, sources and memory."))));
        }
        let mut attention = stack();
        let mut count = 0;
        let mut cards = stack();
        let mut found = false;
        for r in ordered(rows, sorted) {
            let id = s(r, "id");
            let chats: Vec<_> = v
                .rows("chats")
                .iter()
                .filter(|c| c["space"]["id"] == id || c["space_id"] == id)
                .collect();
            let unread: i64 = chats.iter().map(|c| num(c, "unread")).sum();
            let running = chats.iter().filter(|c| c["state"] == "running").count();
            let branches = v
                .rows("branches")
                .iter()
                .filter(|b| b["space_id"] == id && b["active"] == true)
                .count();
            let tasks = num(r, "open_task_count");
            let name = s(r, "name");
            if !matches_query(
                &query,
                &[
                    name,
                    s(r, "description"),
                    s(&r["persona"], "name"),
                    s(r, "instructions"),
                ],
            ) && !chats
                .iter()
                .any(|c| matches_query(&query, &[s(c, "title")]))
            {
                continue;
            }
            if match v.filter {
                "In flight" => running + branches == 0 && unread == 0,
                "Unread" => unread == 0,
                "With tasks" => tasks == 0,
                _ => false,
            } {
                continue;
            }
            for item in v.rows("items").iter().filter(|item| {
                item["space_id"] == id
                    && item["needs_you"] == true
                    && item["resolved"] != true
                    && item["read"] != true
            }) {
                if count == 0 {
                    attention = attention.child(heading("Waiting on you").text_color(rgb(0xfbbf24)))
                }
                count += 1;
                let dest = id.to_owned();
                let mut row = line()
                    .child(button(
                        format!("attention-{}", s(item, "id")),
                        name.to_owned(),
                        cx,
                        move |this, w, cx| this.show_spaces(Some(dest.clone()), w, cx),
                    ))
                    .child(hint(format!("{} · {}", s(item, "title"), s(item, "summary"))).flex_1());
                if let Some(chat) = optional(item, "chat_id") {
                    row = row.child(self.chat_link(format!("attention-chat-{count}"), chat, cx))
                }
                attention = attention.child(row)
            }
            let dest = id.to_owned();
            let mut stats = vec![
                format!("{} chats", num(r, "chat_count")),
                format!("{} sources", num(r, "source_count")),
            ];
            for (n, label) in [
                (tasks, "open tasks"),
                (running as i64, "running"),
                (unread, "unread"),
                (branches as i64, "active branches"),
            ] {
                if n > 0 {
                    stats.push(format!("{n} {label}"))
                }
            }
            let mut card = panel()
                .id(SharedString::from(format!("space-card-{id}")))
                .cursor_pointer()
                .hover(|d| d.bg(rgb(0x313134)))
                .on_click(
                    cx.listener(move |this, _, w, cx| this.show_spaces(Some(dest.clone()), w, cx)),
                )
                .child(
                    line()
                        .child(heading("●").text_color(tint(s(r, "color"))))
                        .child(heading(name.to_owned()).flex_1())
                        .child(hint(stats.join("  ·  "))),
                );
            if !s(r, "description").is_empty() {
                card = card.child(hint(s(r, "description").to_owned()))
            }
            if let Some(chat) = chats.first() {
                card = card.child(hint(format!("Latest  ·  {}", s(chat, "title"))))
            }
            found = true;
            cards = cards.child(card);
        }
        if count > 0 {
            body = body.child(attention)
        }
        if !found {
            body = body.child(hint("No matching spaces"))
        }
        body.child(cards).child(v.more("chats", cx))
    }

    pub(super) fn space_chats(&self, cx: &mut Cx) -> Div {
        let v = &self.space_view;
        let query = v.search.read(cx).value();
        let overview = v.filter == "All";
        let mut controls = v.filters(&["All", "All chats", "Running", "Unread", "Failed"], cx);
        if !overview {
            controls = controls.child(button(
                "chat-order",
                if v.oldest { "Oldest" } else { "Newest" },
                cx,
                |this, _, cx| {
                    this.space_view.oldest = !this.space_view.oldest;
                    cx.notify()
                },
            ));
        }
        let mut body = stack().child(controls);
        let persona = v.get("history_persona").as_str().unwrap_or_default();
        if !overview {
            body = body.child(v.history_people(cx))
        }
        let mut count = 0;
        for (i, p) in self
            .pages
            .iter()
            .enumerate()
            .filter(|(_, p)| p.space_id == v.id && p.existing.is_none())
        {
            let preview = p.page.messages.last().map_or("", |m| m.body.as_str());
            if (overview || (v.filter == "All chats" && persona.is_empty()))
                && matches_query(&query, &[&p.page.title, preview])
            {
                count += 1;
                body = body.child(
                    line()
                        .child(heading(p.page.title.clone()))
                        .child(hint("Draft"))
                        .child(button(
                            format!("draft-{i}"),
                            "Resume",
                            cx,
                            move |this, w, cx| this.navigate(i, w, cx),
                        )),
                )
            }
        }
        if overview {
            return self.overview(body, &query, count, cx);
        }
        let rows = v.rows("chats");
        let ids = logic::sh_ws_spaces_sort_chat_ids(
            rows.iter()
                .map(|r| logic::ShWsSpaceChatSortInput {
                    id: s(r, "id").into(),
                    last_message_at: optional(r, "last_message_at"),
                    created_at: s(r, "created_at").into(),
                    state: s(r, "state").into(),
                    unread: num(r, "unread"),
                })
                .collect(),
            if v.oldest { "oldest" } else { "newest" }.into(),
        );
        let now = now_epoch();
        let mut last_bucket = "";
        let mut seen = BTreeSet::new();
        for r in ordered(rows, ids) {
            let Some(mut chat) = chat_summary(r) else {
                continue;
            };
            chat.space_id = chat.space_id.or_else(|| v.id.clone());
            if chat.space_id != v.id
                || !seen.insert(chat.id.clone())
                || !history::matches(r, persona, &query, &chat.title)
            {
                continue;
            }
            if match v.filter {
                "Running" => r["state"] != "running",
                "Unread" => num(r, "unread") == 0,
                "Failed" => r["state"] != "failed",
                _ => false,
            } {
                continue;
            }
            count += 1;
            let bucket = history::bucket(r, now);
            if last_bucket != bucket {
                body = body.child(heading(bucket));
                last_bucket = bucket;
            }
            let card = panel()
                .id(SharedString::from(format!("space-chat-{}", chat.id)))
                .cursor_pointer()
                .hover(|d| d.bg(rgb(0x313134)))
                .child(
                    line()
                        .child(heading(chat.title.clone()).flex_1())
                        .child(hint(status(r))),
                )
                .when(!s(r, "preview").is_empty(), |d| {
                    d.child(hint(s(r, "preview").to_owned()))
                })
                .on_click(cx.listener(move |this, _, w, cx| {
                    if let Some(i) = this
                        .pages
                        .iter()
                        .position(|p| p.existing.as_ref() == Some(&chat.id))
                    {
                        this.navigate(i, w, cx)
                    } else {
                        this.open_server_chat(chat.clone(), w, cx)
                    }
                }));
            body = body.child(card)
        }
        if count == 0 && v.data.contains_key("chats") {
            body = body.child(hint(if rows.is_empty() {
                "Start a chat in this space."
            } else {
                "No matching chats"
            }))
        }
        body.child(v.more("chats", cx))
    }
}
