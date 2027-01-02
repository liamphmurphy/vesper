use super::*;
use vesper_client_shell::nav::api_date::sh_nav_parse_rfc3339;

fn groups<'a>(tasks: &'a [Value], query: &str) -> [Vec<&'a Value>; 3] {
    let mut rows: [Vec<_>; 3] = Default::default();
    for task in tasks {
        if !matches_query(
            query,
            &[s(task, "title"), s(task, "notes"), s(task, "chat_title")],
        ) {
            continue;
        }
        let group = if task["done"] == true {
            2
        } else if s(task, "chat_id").is_empty() {
            1
        } else {
            0
        };
        rows[group].push(task);
    }
    for group in &mut rows[..2] {
        group.sort_by_key(|t| num(t, "position"));
    }
    rows[2].sort_by_cached_key(|t| {
        std::cmp::Reverse(
            sh_nav_parse_rfc3339(s(t, "updated_at").into()).map(|stamp| (stamp * 1000.) as i64),
        )
    });
    rows
}

impl Workspace {
    pub(super) fn task_list(&self, mut body: Div, query: &str, cx: &mut Cx) -> Div {
        let v = &self.space_view;
        body = body.child(line().child(v.edit(Kind::Task, "New task", &Value::Null, cx)));
        let groups = groups(v.rows("tasks"), query);
        if groups.iter().all(Vec::is_empty) && v.data.contains_key("tasks") {
            return body.child(hint(if query.trim().is_empty() {
                "No tasks yet."
            } else {
                "No matching tasks."
            }));
        }
        for (name, tasks) in ["With chats", "To do", "Completed"].into_iter().zip(groups) {
            if tasks.is_empty() {
                continue;
            }
            let title = format!("{name} · {}", tasks.len());
            let mut group = stack().gap_1().pt_2();
            if name == "Completed" && query.trim().is_empty() {
                let expanded = v.get("show_completed") == true;
                group = group.child(
                    line().child(
                        button("show-completed", title, cx, move |this, _, cx| {
                            this.space_view
                                .data
                                .insert("show_completed", json!(!expanded));
                            cx.notify()
                        })
                        .icon(hig::icon(
                            if expanded {
                                gpui_kit_assets::IconName::ChevronDown
                            } else {
                                gpui_kit_assets::IconName::ChevronRight
                            },
                            hig::SOFT,
                            13.,
                        )),
                    ),
                );
                if !expanded {
                    body = body.child(group);
                    continue;
                }
            } else {
                group = group.child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(hig::SOFT))
                        .child(title),
                );
            }
            body =
                body.child(group.children(tasks.into_iter().map(|t| self.space_task_row(t, cx))));
        }
        body.child(v.more("tasks", cx))
    }

    pub(in crate::shell::spaces) fn space_task_row(&self, t: &Value, cx: &mut Cx) -> Div {
        let v = &self.space_view;
        let id = s(t, "id");
        let path = format!("{}/tasks/{id}", v.path());
        let mut actions = line().child(v.flag(&path, t, "done", ("Complete", "Reopen"), cx));
        let chat = s(t, "chat_id");
        if !chat.is_empty() {
            actions = actions.child(
                self.chat_link(format!("task-chat-{id}"), chat.into(), cx)
                    .disabled(v.saving),
            );
        } else if t["done"] != true {
            let task = t.clone();
            actions = actions.child(
                button(
                    format!("start-task-{id}"),
                    "Start chat",
                    cx,
                    move |this, w, cx| this.start_task_chat(&task, w, cx),
                )
                .disabled(v.saving)
                .tooltip("Create a linked chat and send the task title"),
            );
        }
        let details = stack()
            .flex_1()
            .gap_1()
            .child(heading(s(t, "title").to_owned()))
            .when(!s(t, "notes").is_empty(), |d| {
                d.child(hint(s(t, "notes").to_owned()))
            })
            .when(!s(t, "chat_title").is_empty(), |d| {
                d.child(hint(s(t, "chat_title").to_owned()))
            });
        line()
            .px_3()
            .py(px(10.))
            .rounded(px(8.))
            .border_b_1()
            .border_color(rgb(hig::LINE))
            .child(details)
            .child(
                actions
                    .child(v.edit(Kind::Task, "Edit", t, cx))
                    .child(v.remove_control(path, "Delete task", "Delete this task?", cx)),
            )
    }

    pub(in crate::shell::spaces) fn start_task_chat(
        &mut self,
        task: &Value,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let v = &mut self.space_view;
        if v.saving || self.client.is_none() {
            return;
        }
        let generation = v.generation;
        let body = json!({"space_id":v.id,"task_id":task["id"]});
        let message = json!({"body":s(task,"title").trim()});
        v.saving = true;
        v.error = None;
        cx.notify();
        self.request(
            Method::POST,
            format!("{API}/chats"),
            Some(body),
            w,
            cx,
            move |this, result, w, cx| {
                let v = &mut this.space_view;
                if v.generation != generation || this.client.is_none() {
                    return;
                }
                let chat = result.and_then(|data| {
                    hub::chat_summary(data.get("chat").unwrap_or(&data))
                        .filter(|c| c.space_id == v.id)
                        .ok_or("Couldn’t verify the new chat. Refresh to check the task.")
                });
                let chat = match chat {
                    Ok(chat) => chat,
                    Err(e) => {
                        v.saving = false;
                        v.error = Some(e);
                        return;
                    }
                };
                this.request(
                    Method::POST,
                    format!("{API}/chats/{}/messages", chat.id),
                    Some(message),
                    w,
                    cx,
                    move |this, result, w, cx| {
                        let v = &mut this.space_view;
                        if v.generation != generation || this.client.is_none() {
                            return;
                        }
                        v.saving = false;
                        // Refresh the link even if sending failed so retrying cannot create a duplicate chat.
                        let (space, tab) = (v.id.clone(), v.tab);
                        this.load_space_tab(space, tab, w, cx);
                        if result.is_err() {
                            this.space_view.error = Some(
                                "Chat linked. Open it to check whether the task title was sent.",
                            );
                        } else if this.nav.current() == crate::shell::SPACES {
                            this.open_server_chat(chat, w, cx);
                        }
                    },
                );
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn linked_tasks_lead_and_completed_history_includes_older_weeks() {
        let data = json!({"tasks":[{"title":"A","done":true,"updated_at":"2020-01-01T00:00:00Z"},
            {"title":"B","chat_id":"c","chat_title":"Design review"},{"title":"C","chat_id":""},
            {"title":"D","done":true,"updated_at":"2022-01-01T00:00:00Z"}]});
        let tasks = list(&data, "tasks");
        let [linked, pending, done] = groups(tasks, "");
        assert_eq!(linked, [&tasks[1]]);
        assert_eq!(pending, [&tasks[2]]);
        assert_eq!(done, [&tasks[3], &tasks[0]]);
        assert_eq!(groups(tasks, "review")[0], linked);
    }
}
