use super::*;
use crate::shell::style as hig;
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
    vesper_app_core::api::parse_chat_summary(v.clone()).filter(|chat| !chat.id.is_empty())
}

fn ordered(rows: &[Value], ids: Vec<String>) -> Vec<&Value> {
    let by_id: BTreeMap<_, _> = rows.iter().map(|r| (s(r, "id"), r)).collect();
    ids.iter()
        .filter_map(|id| by_id.get(id.as_str()).copied())
        .collect()
}

fn status(chat: &Value) -> String {
    let mut parts = Vec::new();
    let repo = s(chat, "repo_url")
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .strip_suffix(".git")
        .unwrap_or_else(|| s(chat, "repo_url").rsplit('/').next().unwrap_or_default());
    for text in [
        s(&chat["persona"], "name"),
        s(chat, "model"),
        repo,
        s(chat, "last_message_at")
            .split('T')
            .next()
            .unwrap_or_default(),
    ] {
        if !text.is_empty() {
            parts.push(text.to_owned())
        }
    }
    parts.join(" · ")
}

impl Spaces {
    fn filters(&self, options: &[&'static str], cx: &mut Cx) -> Div {
        let mut seg = hig::segmented_bar().flex_wrap();
        for &name in options {
            let active = self.filter == name;
            seg = seg.child(
                hig::segmented_item(SharedString::from(format!("filter-{name}")), name, active)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.space_view.filter = name;
                        cx.notify()
                    })),
            );
        }
        line()
            .child(
                div()
                    .flex_1()
                    .min_w(px(180.))
                    .child(Input::new(&self.search)),
            )
            .child(seg)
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
            this.open_space_chat(id.clone(), w, cx)
        })
    }

    /// Opens a Space chat, loading it from the server when it isn't open yet.
    pub(super) fn open_space_chat(&mut self, id: String, w: &mut Window, cx: &mut Cx) {
        if let Some(index) = self
            .pages
            .iter()
            .position(|p| p.existing.as_ref() == Some(&id))
        {
            self.navigate(index, w, cx);
            return;
        }
        if self.client.is_none() {
            return;
        }
        let generation = self.space_view.generation;
        self.request(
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
                    attention =
                        attention.child(heading("Waiting on you").text_color(rgb(hig::ORANGE)))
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
                crate::shell::style::count(num(r, "chat_count"), "chat", "chats"),
                crate::shell::style::count(num(r, "source_count"), "source", "sources"),
            ];
            for (n, one, many) in [
                (tasks, "open task", "open tasks"),
                (running as i64, "running", "running"),
                (unread, "unread", "unread"),
                (branches as i64, "active branch", "active branches"),
            ] {
                if n > 0 {
                    stats.push(crate::shell::style::count(n, one, many))
                }
            }
            let mut card = row_item()
                .id(SharedString::from(format!("space-card-{id}")))
                .cursor_pointer()
                .hover(|d| d.bg(rgb(hig::HOVER)))
                .on_click(
                    cx.listener(move |this, _, w, cx| this.show_spaces(Some(dest.clone()), w, cx)),
                )
                .child(
                    line()
                        .child(
                            div()
                                .size(px(8.))
                                .flex_none()
                                .rounded_full()
                                .bg(tint(s(r, "color"))),
                        )
                        .child(heading(name.to_owned()).flex_1().truncate())
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(hig::SOFT))
                                .child(stats.join(" · ")),
                        ),
                );
            if !s(r, "description").is_empty() {
                card = card.child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .truncate()
                        .child(s(r, "description").to_owned()),
                )
            }
            if let Some(chat) = chats.first() {
                card = card.child(
                    div()
                        .text_xs()
                        .text_color(rgb(hig::SOFT))
                        .truncate()
                        .child(format!("Latest · {}", s(chat, "title"))),
                )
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
        let mut controls = v.filters(&["All chats", "Running", "Unread", "Failed"], cx);
        if !overview {
            controls = controls.child(
                button(
                    "chat-order",
                    if v.oldest { "Oldest" } else { "Newest" },
                    cx,
                    |this, _, cx| {
                        this.space_view.oldest = !this.space_view.oldest;
                        cx.notify()
                    },
                )
                .icon(hig::icon(
                    gpui_kit_assets::IconName::ArrowUpDown,
                    MUTED,
                    13.,
                ))
                .tooltip("Toggle sort order"),
            );
        }
        let mut body = stack().child(controls);
        let persona = v.get("history_persona").as_str().unwrap_or_default();
        if !overview {
            body = body.child(v.history_people(self.default_name(), cx))
        }
        let mut count = 0;
        for (i, p) in self.pages.iter().enumerate().filter(|(i, p)| {
            !self.is_inline_draft(*i) && p.space_id == v.id && p.existing.is_none() && !p.deleted
        }) {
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
                body = body.child(
                    div()
                        .pt_2()
                        .pb_1()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(hig::SOFT))
                        .child(bucket),
                );
                last_bucket = bucket;
            }
            let unread = num(r, "unread");
            let state = s(r, "state");
            let signal = if state == "running" {
                Some(hig::status_dot_label(hig::GREEN, "Running"))
            } else if state == "failed" {
                Some(hig::status_dot_label(hig::RED, "Failed"))
            } else if unread > 0 {
                Some(hig::status_dot_label(hig::BLUE, format!("{unread} unread")))
            } else {
                None
            };
            let meta_line = status(r);
            let card = div()
                .id(SharedString::from(format!("space-chat-{}", chat.id)))
                .flex()
                .flex_col()
                .gap(px(3.))
                .px_3()
                .py(px(10.))
                .rounded(px(8.))
                .border_b_1()
                .border_color(rgb(hig::LINE))
                .cursor_pointer()
                .hover(|d| d.bg(rgb(hig::HOVER)))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .min_w_0()
                        .child(heading(chat.title.clone()).flex_1().min_w_0().truncate())
                        .when_some(signal, |d, pill| d.child(pill))
                        .when(!meta_line.is_empty(), |d| {
                            d.child(
                                div()
                                    .flex_none()
                                    .text_xs()
                                    .text_color(rgb(hig::SOFT))
                                    .child(meta_line),
                            )
                        }),
                )
                .when(!s(r, "preview").is_empty(), |d| {
                    d.child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .truncate()
                            .child(s(r, "preview").to_owned()),
                    )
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
