use super::*;
use crate::shell::style as hig;
use forms::Kind;
mod tasks;

impl Spaces {
    fn write_button(
        &self,
        id: String,
        label: &str,
        method: Method,
        path: String,
        body: Option<Value>,
        cx: &mut Cx,
    ) -> Button {
        button(id, label.to_owned(), cx, move |this, w, cx| {
            this.write_space(method.clone(), path.clone(), body.clone(), w, cx)
        })
        .disabled(self.saving)
    }
    pub(super) fn remove_control(
        &self,
        path: String,
        label: &'static str,
        prompt: &'static str,
        cx: &mut Cx,
    ) -> Div {
        if self.confirm.as_ref() == Some(&path) {
            line()
                .px_2()
                .py_1()
                .rounded(px(8.))
                .bg(rgb(hig::NEGATIVE))
                .border_1()
                .border_color(rgb(hig::RED).opacity(0.35))
                .child(div().text_xs().text_color(rgb(TEXT)).child(prompt))
                .child(
                    button(format!("cancel-{path}"), "Cancel", cx, |this, _, cx| {
                        this.space_view.confirm = None;
                        cx.notify()
                    })
                    .disabled(self.saving),
                )
                .child(
                    self.write_button(
                        format!("confirm-{path}"),
                        label,
                        Method::DELETE,
                        path,
                        None,
                        cx,
                    )
                    .danger(),
                )
        } else {
            line().child(
                hig::danger_action(SharedString::from(format!("remove-{path}")), label)
                    .disabled(self.saving)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.space_view.confirm = Some(path.clone());
                        cx.notify()
                    })),
            )
        }
    }
    fn edit(&self, kind: Kind, label: &'static str, item: &Value, cx: &mut Cx) -> Button {
        let value = item.clone();
        button(
            format!("form-{label}-{}", s(item, "id")),
            label,
            cx,
            move |this, w, cx| this.begin_form(kind, value.clone(), w, cx),
        )
        .disabled(self.saving)
    }
    fn flag(
        &self,
        path: &str,
        item: &Value,
        key: &'static str,
        labels: (&str, &str),
        cx: &mut Cx,
    ) -> Button {
        let on = item[key] == true;
        self.write_button(
            format!("{path}-{key}"),
            if on { labels.1 } else { labels.0 },
            Method::PATCH,
            path.into(),
            Some(json!({(key):!on})),
            cx,
        )
    }
    pub(super) fn budget_actions(&self, chat: &str, cx: &mut Cx) -> Div {
        let path = format!("{}/coordinator/threads/{chat}/budget", self.path());
        let mut actions = line();
        for (label, data) in [
            (
                "Continue (+50k tokens)",
                json!({"action":"continue","add_tokens":50000}),
            ),
            ("Uncap", json!({"action":"continue","uncap":true})),
            ("Stop thread", json!({"action":"stop"})),
        ] {
            actions = actions.child(self.write_button(
                format!("{path}-{label}"),
                label,
                Method::POST,
                path.clone(),
                Some(data),
                cx,
            ));
        }
        actions
    }

    fn context_panel(&self, cx: &mut Cx) -> Div {
        let space = self.get("space");
        let persona = s(&space["persona"], "name");
        let mut body = stack()
            .child(heading("Shared by chats in this space"))
            .child(
                panel()
                    .child(heading("Instructions"))
                    .child(hint(match s(space, "instructions") {
                        "" => "No shared instructions.".into(),
                        text => text.to_owned(),
                    }))
                    .child(hint(format!(
                        "{}  ·  Memory {}  ·  {} memories  ·  {} sources",
                        if persona.is_empty() {
                            "Default persona"
                        } else {
                            persona
                        },
                        if space["space_memory"] == true {
                            "on"
                        } else {
                            "off"
                        },
                        num(space, "memory_count"),
                        num(space, "source_count")
                    )))
                    .child(hint(format!(
                        "Execution · {}{}",
                        backend_label(space["default_backend"].as_str().unwrap_or("microvm")),
                        if space["host_locked"] == true {
                            " (locked)"
                        } else {
                            ""
                        }
                    ))),
            );
        let mut connectors = panel().child(heading("Connectors"));
        let ids = list(space, "connector_ids");
        if ids.is_empty() {
            connectors = connectors.child(hint("No connectors assigned."))
        }
        for c in self
            .rows("connectors")
            .iter()
            .filter(|c| ids.contains(&c["id"]))
        {
            connectors = connectors.child(hint(format!("{}  ·  {}", s(c, "name"), s(c, "status"))))
        }
        body = body.child(connectors);
        let mut repos = panel().child(
            line()
                .child(heading("Repositories").flex_1())
                .child(self.edit(Kind::Repo, "Attach repository", &Value::Null, cx)),
        );
        for repo in self.rows("repositories") {
            let path = format!("{}/repositories/{}", self.path(), s(repo, "id"));
            let repo_name = short_repo(s(repo, "repo_url")).to_owned();
            repos = repos.child(
                line()
                    .py_1()
                    .border_t_1()
                    .border_color(rgb(hig::LINE))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .text_color(rgb(TEXT))
                            .child(repo_name.clone()),
                    )
                    .child(button(
                        format!("terminal-{path}"),
                        "Open in Terminal",
                        cx,
                        move |ws, w, cx| ws.terminal_picker(repo_name.clone(), w, cx),
                    ))
                    .child(self.flag(
                        &path,
                        repo,
                        "read_only",
                        ("Make read only", "Allow writes"),
                        cx,
                    ))
                    .child(self.remove_control(path, "Detach", "Detach this repository?", cx)),
            )
        }
        let mut knowledge = panel().child(
            line()
                .child(heading("Knowledge").flex_1())
                .child(self.edit(Kind::Folder, "Link folder", &Value::Null, cx))
                .child(self.edit(Kind::PageLink, "Link page", &Value::Null, cx)),
        );
        for link in self.rows("links") {
            let path = format!("{}/knowledge/{}", self.path(), s(link, "id"));
            let mut row = line()
                .py_1()
                .border_t_1()
                .border_color(rgb(hig::LINE))
                .child(
                    hint(format!(
                        "{} · {} · {} pages",
                        s(link, "path"),
                        state_label(s(link, "kind")),
                        num(link, "page_count")
                    ))
                    .flex_1()
                    .min_w_0()
                    .truncate(),
                )
                .child(self.flag(&path, link, "pinned", ("Pin", "Unpin"), cx));
            if link["kind"] == "folder" {
                row = row.child(self.flag(
                    &path,
                    link,
                    "is_default_target",
                    ("Make default", "Clear default"),
                    cx,
                ))
            }
            knowledge = knowledge.child(row.child(self.remove_control(
                path,
                "Unlink",
                "Remove this link from the space?",
                cx,
            )))
        }
        body.child(repos).child(knowledge)
    }

    fn source_picker(&self, cx: &mut Cx) -> Div {
        let mut controls = line()
            .child(self.edit(Kind::Text, "Paste text", &Value::Null, cx))
            .child(self.edit(Kind::Website, "Add website", &Value::Null, cx));
        for (key, label) in [("items", "Library & links"), ("canvases", "Canvases")] {
            controls = controls.child(
                selected(
                    button(format!("picker-{key}"), label, cx, move |this, w, cx| {
                        let v = &mut this.space_view;
                        v.filter = if v.filter == key { "All" } else { key };
                        if v.filter == key && !v.data.contains_key(key) {
                            this.read_spaces(key, false, w, cx)
                        }
                        cx.notify()
                    }),
                    self.filter == key,
                )
                .disabled(self.saving),
            );
        }
        let mut body = stack().child(controls);
        let key = self.filter;
        if key == "All" {
            return body;
        }
        let query = self.search.read(cx).value();
        let mut n = 0;
        for row in self.rows(key) {
            let id = s(row, "id");
            let kind = s(row, "kind");
            let title = [s(row, "title"), s(row, "filename"), s(row, "url")]
                .into_iter()
                .find(|s| !s.is_empty())
                .unwrap_or("Untitled");
            if !matches_query(&query, &[title, kind]) {
                continue;
            }
            let data = if key == "canvases" {
                json!({"kind":"canvas","canvas_id":id})
            } else if kind == "link" {
                json!({"kind":"link","item_id":id})
            } else if matches!(kind, "image" | "diagram") {
                json!({"kind":"library","item_id":id})
            } else {
                continue;
            };
            body = body.child(
                line()
                    .child(hint(format!("{title} · {kind}")).flex_1())
                    .child(self.write_button(
                        format!("attach-{id}"),
                        "Add to space",
                        Method::POST,
                        format!("{}/sources", self.path()),
                        Some(data),
                        cx,
                    )),
            );
            n += 1
        }
        if n == 0 && self.data.contains_key(key) {
            body = body.child(hint("No matching items."))
        }
        body.child(self.more(key, cx))
    }
}

impl Workspace {
    pub(super) fn space_resources(&self, cx: &mut Cx) -> Div {
        let v = &self.space_view;
        if v.tab == SharedContext {
            return v.context_panel(cx);
        }
        let query = v.search.read(cx).value();
        let mut body = stack().child(Input::new(&v.search).disabled(v.saving));
        let key = match v.tab {
            Sources => {
                let data = v.get("sources");
                if !data.is_null() {
                    body = body.child(hint(format!(
                        "{} / {} inline tokens  ·  Longer sources are searched as needed.",
                        num(data, "inline_tokens"),
                        num(data, "inline_budget")
                    )))
                }
                body = body.child(v.source_picker(cx));
                "sources"
            }
            Memory => {
                if v.get("space")["space_memory"] != true {
                    body = body.child(hint("Space memory is off. Change it in Settings."))
                }
                for p in v
                    .rows("proposals")
                    .iter()
                    .filter(|p| p["state"] == "pending")
                {
                    let mut actions = line();
                    for choice in ["approve", "reject"] {
                        let path = format!("{}/memory-proposals/{}/decide", v.path(), s(p, "id"));
                        actions = actions.child(v.write_button(
                            format!("{path}-{choice}"),
                            if choice == "approve" {
                                "Approve"
                            } else {
                                "Reject"
                            },
                            Method::POST,
                            path,
                            Some(json!({"decision":choice})),
                            cx,
                        ))
                    }
                    body = body.child(
                        panel()
                            .child(hint("Proposed memory"))
                            .child(heading(s(p, "title").to_owned()))
                            .child(s(p, "fact").to_owned())
                            .child(hint(s(p, "why").to_owned()))
                            .child(actions),
                    )
                }
                "memories"
            }
            Tasks => return self.task_list(body, &query, cx),
            Branches => {
                body = body.child(line().child(v.write_button(
                    "branch-sync".into(),
                    "Sync pull requests",
                    Method::POST,
                    format!("{}/branches/sync", v.path()),
                    None,
                    cx,
                )));
                "branches"
            }
            Coordinator => {
                let data = v.get("threads");
                let id = s(v.get("space"), "coordinator_chat_id");
                let mut summary =
                    line().child(self.chat_link("coordinator-chat".into(), id.into(), cx));
                if !data.is_null() {
                    summary = summary.child(hint(format!(
                        "{} / {} active  ·  {} tier",
                        num(data, "active_count"),
                        num(data, "max_parallel"),
                        s(data, "default_tier")
                    )))
                }
                body = body.child(summary);
                "threads"
            }
            _ => return body,
        };
        let mut count = 0;
        for (index, r) in v.rows(key).iter().enumerate() {
            if !matches_query(
                &query,
                &[
                    "title",
                    "kind",
                    "body",
                    "url",
                    "notes",
                    "summary",
                    "branch",
                    "repo_url",
                    "chat_title",
                    "brief",
                    "persona_name",
                    "pr_title",
                    "filename",
                ]
                .map(|k| s(r, k)),
            ) {
                continue;
            }
            let id = s(r, "id");
            let path = format!("{}/{key}/{id}", v.path());
            let mut actions = line();
            let mut row = row_item().hover(|d| d.bg(rgb(hig::HOVER)));
            let mut chat = s(r, "chat_id");
            match v.tab {
                Sources => {
                    let kind = s(r, "kind").to_owned();
                    let name = logic::sh_ws_spaces_source_name(
                        kind.clone(),
                        r["url"].as_str().map(str::to_owned),
                        s(r, "title").into(),
                    );
                    let info = logic::sh_ws_spaces_source_detail(
                        kind,
                        num(r, "tokens"),
                        num(r, "size_bytes"),
                    );
                    let delivery = state_label(s(r, "delivery"));
                    let url = s(r, "url");
                    let meta = if url.is_empty() {
                        format!("{info} · {delivery}")
                    } else {
                        format!("{info} · {delivery} · {url}")
                    };
                    row = row
                        .child(heading(name).truncate())
                        .child(div().text_xs().text_color(rgb(MUTED)).truncate().child(meta));
                    actions = actions.child(v.remove_control(
                        path,
                        "Remove",
                        "Remove this source from the space?",
                        cx,
                    ))
                }
                Memory => {
                    if r["space_id"].as_str() != v.id.as_deref() {
                        continue;
                    }
                    chat = s(r, "source_chat_id");
                    row = row
                        .child(heading(s(r, "title").to_owned()).truncate())
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(hig::SOFT))
                                .truncate()
                                .child(format!(
                                    "{} · {}",
                                    state_label(s(r, "type")),
                                    s(r, "summary")
                                )),
                        )
                        .child(div().text_sm().text_color(rgb(MUTED)).child(s(r, "body").to_owned()));
                    actions =
                        actions
                            .child(v.edit(Kind::Entry, "Edit", r, cx))
                            .child(v.remove_control(
                                format!("/memories/{id}"),
                                "Forget",
                                "Forget this memory and its retired versions?",
                                cx,
                            ))
                }
                Branches => {
                    let status = logic::sh_ws_spaces_branch_status_label(
                        logic::ShWsSpaceBranchStatusInput {
                            active: r["active"] == true,
                            pr_state: r["pr_state"].as_str().map(str::to_owned),
                            push_state: r["push_state"].as_str().map(str::to_owned),
                            has_pr_url: r["pr_url"].is_string(),
                            live: r["live"] == true,
                            dirty: r["dirty"] == true,
                        },
                    );
                    let repo_name = short_repo(s(r, "repo_url"));
                    row = row
                        .child(
                            line()
                                .child(heading(s(r, "branch").to_owned()).flex_1().truncate())
                                .child(hig::status_dot_label(
                                    if r["active"] == true {
                                        hig::GREEN
                                    } else {
                                        hig::BLUE
                                    },
                                    status,
                                )),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .truncate()
                                .child(format!("{repo_name} · {}", s(r, "chat_title"))),
                        );
                    if let Some(url) = r["pr_url"].as_str().filter(|u| u.starts_with("https://")) {
                        let url = url.to_owned();
                        actions = actions.child(button(
                            format!("pr-{index}"),
                            "Open pull request",
                            cx,
                            move |_, _, cx| cx.open_url(&url),
                        ))
                    }
                }
                Coordinator => {
                    let cstate = state_label(s(r, "coordinator_state"));
                    let tone = match s(r, "coordinator_state") {
                        "running" => hig::GREEN,
                        "paused_budget" | "waiting_approval" => hig::ORANGE,
                        "failed" => hig::RED,
                        _ => hig::BLUE,
                    };
                    row = row
                        .child(
                            line()
                                .child(heading(s(r, "title").to_owned()).flex_1().truncate())
                                .child(hig::status_dot_label(tone, cstate)),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(hig::SOFT))
                                .truncate()
                                .child(format!(
                                    "{} tier · {} tokens · {} approvals",
                                    state_label(s(r, "tier")),
                                    num(r, "tokens_used"),
                                    num(r, "pending_approvals")
                                )),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(rgb(MUTED))
                                .child(s(r, "brief").to_owned()),
                        );
                    if r["coordinator_state"] == "paused_budget" {
                        actions = actions.child(v.budget_actions(chat, cx));
                    }
                }
                _ => continue,
            }
            if !chat.is_empty() {
                actions =
                    actions.child(self.chat_link(format!("{key}-chat-{index}"), chat.into(), cx))
            }
            body = body.child(row.child(actions));
            count += 1
        }
        if count == 0 && v.data.contains_key(key) {
            body = body.child(hint(if query.is_empty() {
                format!("No {key} yet.")
            } else {
                format!("No matching {key}.")
            }))
        }
        body.child(v.more(key, cx))
    }
}
