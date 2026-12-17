use super::*;
mod overview;
use crate::shell::style as hig;
use vesper_client_shell::nav::api_date::{sh_nav_parse_rfc3339, sh_nav_waited};
use vesper_client_shell::workspace::space_board as board;

// The Chats tab loads the space and chat history. Once the space is known,
// request the remaining overview data once per tab generation.
#[derive(IntoElement)]
struct LoadOverview {
    workspace: WeakEntity<Workspace>,
    generation: u64,
}

impl RenderOnce for LoadOverview {
    fn render(self, w: &mut Window, _: &mut App) -> impl IntoElement {
        w.on_next_frame(move |w, cx| {
            let _ = self.workspace.update(cx, |this, cx| {
                let v = &this.space_view;
                if v.generation != self.generation || v.form.is_some() || this.client.is_none() {
                    return;
                }
                for key in missing(v) {
                    if key == "items" {
                        this.read_board_inbox(w, cx);
                    } else {
                        this.read_spaces(key, false, w, cx);
                    }
                }
            });
        });
        div()
    }
}

fn missing(v: &Spaces) -> Vec<&'static str> {
    ["branches", "tasks", "items", "threads"]
        .into_iter()
        .filter(|&key| {
            (key != "threads" || !s(v.get("space"), "coordinator_chat_id").is_empty())
                && !v.data.contains_key(key)
                && !v.loading.contains(key)
                && !v.failures.contains_key(key)
        })
        .collect()
}

fn strings(v: &Value, key: &str) -> Vec<String> {
    list(v, key)
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

fn build(
    space: &Value,
    chats: &[Value],
    threads: &[Value],
    branches: &[Value],
    items: &[Value],
    tasks: &[Value],
    now: f64,
) -> board::ShWsSpaceBoardOutput {
    let belongs = |c: &Value| {
        c["space_id"]
            .as_str()
            .or_else(|| c["space"]["id"].as_str())
            .is_none_or(|id| space["id"] == id)
    };
    let chats: Vec<_> = chats
        .iter()
        .filter(|c| belongs(c) && !s(c, "id").is_empty())
        .map(|c| board::ShWsSpaceBoardChatInput {
            id: s(c, "id").into(),
            title: s(c, "title").into(),
            state: s(c, "state").into(),
            unread: num(c, "unread"),
            persona_id: optional(&c["persona"], "id"),
            persona_name: optional(&c["persona"], "name"),
            preview: optional(c, "preview"),
            error: optional(c, "error"),
            work_branches: strings(c, "work_branches"),
            last_message_at: optional(c, "last_message_at"),
            updated_at: s(c, "updated_at").into(),
            created_at: s(c, "created_at").into(),
        })
        .collect();
    let items = items
        .iter()
        .filter(|i| belongs(i))
        .map(|i| board::ShWsSpaceBoardInboxInput {
            id: s(i, "id").into(),
            kind: s(i, "kind").into(),
            chat_id: optional(i, "chat_id"),
            title: s(i, "title").into(),
            summary: s(i, "summary").into(),
            created_at: s(i, "created_at").into(),
            needs_you: i["needs_you"] == true,
            read: i["read"] == true,
            resolved: i["resolved"] == true,
        })
        .collect();
    board::sh_ws_space_board_build(
        chats,
        threads
            .iter()
            .filter(|t| !s(t, "chat_id").is_empty())
            .map(|t| board::ShWsSpaceBoardThreadInput {
                chat_id: s(t, "chat_id").into(),
                title: s(t, "title").into(),
                persona_id: optional(t, "persona_id"),
                persona_name: optional(t, "persona_name"),
                chat_state: s(t, "chat_state").into(),
                coordinator_state: s(t, "coordinator_state").into(),
                branches: strings(t, "branches"),
                pr_number: t["pr_number"].as_i64(),
                pr_state: optional(t, "pr_state"),
                digest_summary: optional(&t["digest"], "summary"),
                resolution_note: optional(t, "resolution_note"),
                brief: optional(t, "brief"),
                files_changed_count: list(&t["digest"], "files_changed").len() as i64,
                pending_approvals: num(t, "pending_approvals"),
                budget_paused_reason: optional(t, "budget_paused_reason"),
                tokens_used: num(t, "tokens_used"),
                token_budget_cap: t["token_budget_cap"].as_i64(),
                updated_at: s(t, "updated_at").into(),
            })
            .collect(),
        branches
            .iter()
            .filter(|b| belongs(b))
            .map(|b| board::ShWsSpaceBoardBranchInput {
                chat_id: s(b, "chat_id").into(),
                branch: s(b, "branch").into(),
                active: b["active"] == true,
                pr_number: b["pr_number"].as_i64(),
                pr_state: optional(b, "pr_state"),
                push_state: optional(b, "push_state"),
                has_pr_url: b["pr_url"].is_string(),
                live: b["live"] == true,
                dirty: b["dirty"] == true,
                updated_at: s(b, "updated_at").into(),
            })
            .collect(),
        items,
        tasks
            .iter()
            .filter(|t| belongs(t))
            .map(|t| board::ShWsSpaceBoardTaskInput {
                id: s(t, "id").into(),
                done: t["done"] == true,
                position: num(t, "position"),
                updated_at: s(t, "updated_at").into(),
            })
            .collect(),
        optional(space, "coordinator_chat_id"),
        now,
    )
}

fn section(title: &str, color: u32, rows: Vec<Div>) -> Div {
    panel()
        .child(heading(format!("{title}  ·  {}", rows.len())).text_color(rgb(color)))
        .children(rows)
}

fn summary_row(title: &str, meta: &str) -> Div {
    line().child(
        stack()
            .gap_1()
            .flex_1()
            .child(heading(title.to_owned()))
            .when(!meta.is_empty(), |d| d.child(hint(meta.to_owned()))),
    )
}

impl Workspace {
    // The directory uses an unfiltered inbox. The board needs the server's
    // space filter so unrelated workspace activity cannot crowd out its rows.
    fn read_board_inbox(&mut self, w: &mut Window, cx: &mut Cx) {
        let v = &mut self.space_view;
        let Some(id) = v.id.as_deref() else { return };
        if !v.loading.insert("items") {
            return;
        }
        v.data.remove("items");
        let generation = v.generation;
        let path = format!("{API}/inbox?space_id={id}");
        self.request(
            Method::GET,
            path,
            None,
            w,
            cx,
            move |this, result, _, cx| {
                let v = &mut this.space_view;
                if generation != v.generation || this.client.is_none() {
                    return;
                }
                v.loading.remove("items");
                let data = match result {
                    Ok(data) if data["items"].is_array() => data,
                    Ok(_) => json!({"error":"Unexpected inbox response"}),
                    Err(e) => json!({"error":e}),
                };
                v.data.insert("items", data);
                cx.notify()
            },
        );
        cx.notify()
    }

    pub(super) fn overview(&self, mut body: Div, query: &str, drafts: usize, cx: &mut Cx) -> Div {
        let v = &self.space_view;
        let space = v.get("space");
        let chats = v.rows("chats");
        let pending = !missing(v).is_empty();
        if pending {
            body = body.child(LoadOverview {
                workspace: cx.weak_entity(),
                generation: v.generation,
            });
        }
        if let Some(error) = optional(v.get("items"), "error") {
            body = body.child(
                line()
                    .child(hint(format!("Couldn’t load inbox · {error}")))
                    .child(button("retry-inbox", "Retry", cx, |this, w, cx| {
                        this.read_board_inbox(w, cx)
                    })),
            );
        }
        let now = now_epoch();
        let b = build(
            space,
            chats,
            v.rows("threads"),
            v.rows("branches"),
            v.rows("items"),
            v.rows("tasks"),
            now,
        );
        let mut count = drafts;
        let mut waiting = Vec::new();
        for i in ordered(v.rows("items"), b.unlinked_attention_ids) {
            if !matches_query(query, &[s(i, "title"), s(i, "summary")]) {
                continue;
            }
            let mut row = summary_row(s(i, "title"), s(i, "summary"));
            if let Some(chat) = optional(i, "chat_id").filter(|id| !id.is_empty()) {
                row = row.child(self.chat_link(format!("attention-{}", s(i, "id")), chat, cx));
            } else if let Some(url) = optional(i, "href").filter(|u| u.starts_with("https://")) {
                row = row.child(button(
                    format!("attention-{}", s(i, "id")),
                    "Open",
                    cx,
                    move |_, _, cx| cx.open_url(&url),
                ));
            }
            waiting.push(row);
        }
        let mut done = None;
        for (title, action, color, rows) in [
            ("Waiting on you", "Answer", hig::ORANGE, b.waiting_on_you),
            ("In progress", "Steer", hig::BLUE, b.working),
            (
                "Ready for review",
                "Review",
                hig::VIOLET,
                b.ready_for_review,
            ),
            ("Done this week", "Open", hig::GREEN, b.done_this_week),
        ] {
            let mut visible = std::mem::take(&mut waiting);
            for r in rows {
                if !matches_query(
                    query,
                    &[&r.title, &r.meta, &r.persona_name, &r.status_label],
                ) {
                    continue;
                }
                let mut row = summary_row(&r.title, &r.meta)
                    .child(hint(r.persona_name))
                    .children(
                        sh_nav_parse_rfc3339(r.timestamp).map(|at| hint(sh_nav_waited(at, now))),
                    )
                    .child(
                        hint(r.status_label).text_color(rgb(if r.status_tone == "failed" {
                            hig::RED
                        } else {
                            color
                        })),
                    );
                if r.budget_paused {
                    row = row.child(v.budget_actions(&r.chat_id, cx));
                }
                let open = self
                    .chat_link(format!("board-{}", r.chat_id), r.chat_id, cx)
                    .label(if r.budget_paused { "Open chat" } else { action });
                row = row.child(
                    if !r.budget_paused && visible.is_empty() && action == "Answer" {
                        open.primary()
                    } else {
                        open
                    },
                );
                visible.push(row);
            }
            if visible.is_empty() {
                continue;
            }
            count += visible.len();
            if title == "Done this week" {
                let expanded = v.get("show_done") == true || !query.trim().is_empty();
                done = Some(
                    panel()
                        .child(
                            line().child(
                                button(
                                    "show-done",
                                    format!(
                                        "{} {title}  ·  {}",
                                        if expanded { "▾" } else { "▸" },
                                        visible.len()
                                    ),
                                    cx,
                                    move |this, _, cx| {
                                        this.space_view.data.insert("show_done", json!(!expanded));
                                        cx.notify()
                                    },
                                )
                                .disabled(!query.trim().is_empty()),
                            ),
                        )
                        .when(expanded, |d| d.children(visible)),
                );
            } else {
                body = body.child(section(title, color, visible));
            }
        }
        let mut recent = Vec::new();
        for c in ordered(chats, b.conversation_chat_ids) {
            let meta = board::sh_ws_space_board_conversation_meta(
                optional(&c["persona"], "name"),
                optional(c, "preview"),
                c["id"] == space["coordinator_chat_id"],
            );
            if !matches_query(query, &[s(c, "title"), &meta, s(c, "preview")]) {
                continue;
            }
            let id = s(c, "id");
            recent.push(summary_row(s(c, "title"), &meta).child(self.chat_link(
                format!("recent-{id}"),
                id.into(),
                cx,
            )));
        }
        if !recent.is_empty() {
            count += recent.len();
            let total = recent.len();
            if query.trim().is_empty() {
                recent.truncate(5)
            }
            body = body.child(
                panel()
                    .child(heading(format!("Recent chats  ·  {total}")))
                    .children(recent)
                    .child(line().child(button(
                        "all-chats",
                        "View all chats",
                        cx,
                        |this, _, cx| {
                            this.space_view.filter = "All chats";
                            this.space_view.data.remove("history_persona");
                            cx.notify()
                        },
                    ))),
            );
        }
        body = body.children(done);
        if chats.is_empty() {
            let tasks: Vec<_> = ordered(v.rows("tasks"), b.backlog_task_ids)
                .into_iter()
                .filter(|t| matches_query(query, &[s(t, "title"), s(t, "notes")]))
                .map(|t| self.space_task_row(t, cx))
                .collect();
            count += tasks.len();
            if !tasks.is_empty() {
                body = body.child(section("Open tasks", TEXT, tasks))
            }
        }
        if count == 0
            && !pending
            && v.loading.is_empty()
            && v.failures.is_empty()
            && v.get("items")["error"].is_null()
        {
            if query.trim().is_empty() && v.rows("tasks").is_empty() {
                let id = v.id.clone();
                let actions = line()
                    .child(
                        button("first-chat", "Start chat", cx, move |this, w, cx| {
                            this.new_in_space(id.clone(), w, cx)
                        })
                        .primary(),
                    )
                    .child(button("first-task", "Add a task", cx, |this, w, cx| {
                        this.begin_form(forms::Kind::Task, Value::Null, w, cx)
                    }))
                    .child(button(
                        "first-context",
                        "Set up context",
                        cx,
                        |this, w, cx| {
                            this.load_space_tab(this.space_view.id.clone(), SharedContext, w, cx)
                        },
                    ));
                body = body.child(
                    panel()
                        .child(heading(format!("Get started in {}", s(space, "name"))))
                        .child(actions),
                );
            } else if !query.trim().is_empty() {
                body = body.child(hint("No matching work."));
            }
        }
        if chats.is_empty() && !v.rows("tasks").is_empty() {
            body = body.child(
                line().child(
                    button("view-tasks", "View all tasks", cx, |this, w, cx| {
                        this.load_space_tab(this.space_view.id.clone(), Tasks, w, cx)
                    })
                    .disabled(v.saving),
                ),
            );
        }
        body.child(v.more("chats", cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overview_scopes_attention_and_excludes_bucketed_chats_from_recent() {
        let b = build(
            &json!({"id":"a"}),
            &[
                json!({"id":"x","state":"running"}),
                json!({"id":"y","state":"idle"}),
                json!({"id":"z","space":{"id":"b"}}),
            ],
            &[],
            &[],
            &[
                json!({"id":"ask","chat_id":"x","kind":"question","needs_you":true}),
                json!({"id":"local","space_id":"a","needs_you":true}),
                json!({"id":"foreign","space_id":"b","needs_you":true}),
            ],
            &[json!({"id":"task","position":2})],
            0.,
        );
        assert_eq!(b.waiting_on_you[0].chat_id, "x");
        assert!(b.working.is_empty());
        assert_eq!(b.unlinked_attention_ids, ["local"]);
        assert_eq!(b.conversation_chat_ids, ["y"]);
        assert_eq!(b.backlog_task_ids, ["task"]);
    }
}
