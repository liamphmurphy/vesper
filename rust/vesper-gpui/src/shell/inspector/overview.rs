//! Read-only evidence and provenance in the chat inspector.
use super::*;

pub(super) fn number(n: u64) -> String {
    let digits = n.to_string();
    let mut value = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i != 0 && (digits.len() - i).is_multiple_of(3) {
            value.push(',')
        }
        value.push(ch)
    }
    value
}

impl Review {
    pub(super) fn disclosure(
        &self,
        key: String,
        label: String,
        icon: Glyph,
        color: u32,
        default_open: bool,
        cx: &Context<Workspace>,
    ) -> gpui::Stateful<Div> {
        let open = default_open ^ self.expanded.contains(&key);
        row()
            .id(key.clone())
            .role(Role::Button)
            .tab_index(0)
            .aria_label(format!(
                "{} {label}",
                if open { "Collapse" } else { "Expand" }
            ))
            .gap_2()
            .py_2()
            .cursor_pointer()
            .hover(|v| v.bg(rgb(hig::HOVER)))
            .focus(|v| v.bg(rgb(hig::SELECTED)))
            .child(hig::icon(icon, color, 16.))
            .child(div().flex_1().min_w_0().child(label))
            .child(hig::icon(
                if open {
                    Glyph::ChevronDown
                } else {
                    Glyph::ChevronRight
                },
                MUTED,
                15.,
            ))
            .on_click(cx.listener(move |ws, _, _, cx| {
                let r = &mut ws.pages[ws.nav.current()].review;
                if !r.expanded.remove(&key) {
                    r.expanded.insert(key.clone());
                }
                cx.notify()
            }))
    }
    pub(super) fn goals(&self, cx: &Context<Workspace>) -> Div {
        let bundle = self.get("goal");
        let goal = &bundle["goal"];
        let criteria = list(goal, "criteria");
        let iterations = list(bundle, "iterations");
        let mut v = stack();
        if !goal.is_null() {
            let done = criteria.iter().filter(|c| c["status"] == "met").count();
            let status = field(goal, "status").replace('_', " ");
            let gid = field(goal, "id");
            v = v
                .child(
                    row()
                        .flex_wrap()
                        .justify_between()
                        .child(hig::badge(status, hig::BLUE, Glyph::Target))
                        .child(muted(format!(
                            "Iteration {} of {}",
                            iterations.len(),
                            goal["max_iterations"]
                        ))),
                )
                .child(heading(field(goal, "title").to_owned()))
                .child(
                    div()
                        .text_sm()
                        .text_color(rgb(MUTED))
                        .child(field(goal, "original_prompt").to_owned()),
                );
            if !criteria.is_empty() {
                let mut meter = row().w_full();
                for i in 0..criteria.len() {
                    meter =
                        meter.child(div().flex_1().h(px(6.)).rounded_full().bg(rgb(if i < done {
                            hig::GREEN
                        } else {
                            BORDER
                        })));
                }
                v = v
                    .child(meter.mt_2())
                    .child(
                        row()
                            .justify_between()
                            .child(title(format!("{done} of {} criteria met", criteria.len())))
                            .child(muted(format!("{}%", 100 * done / criteria.len()))),
                    )
                    .child(section("Acceptance criteria"));
            }
            let mut rows = criteria.iter().enumerate().collect::<Vec<_>>();
            rows.sort_by_key(|(_, c)| c["status"] == "met");
            for (n, c) in rows {
                let (icon, color) = match field(c, "status") {
                    "met" => (Glyph::CircleCheck, hig::GREEN),
                    "unmet" => (Glyph::CircleX, hig::RED),
                    _ => (Glyph::Clock, hig::ORANGE),
                };
                let key = format!("criterion-{gid}-{}-{n}", field(c, "id"));
                let pending = c["status"] != "met";
                let mut item = entry().py_0().child(self.disclosure(
                    key.clone(),
                    field(c, "text").to_owned(),
                    icon,
                    color,
                    pending,
                    cx,
                ));
                if pending ^ self.expanded.contains(&key) {
                    let mut evidence = stack()
                        .pl_6()
                        .pb_2()
                        .child(muted(field(c, "status").replace('_', " ")));
                    if !field(c, "evidence").is_empty() {
                        evidence =
                            evidence.child(div().text_sm().child(field(c, "evidence").to_owned()));
                    }
                    if !field(c, "source").is_empty() {
                        evidence = evidence.child(muted(field(c, "source").to_owned()))
                    }
                    item = item.child(evidence);
                }
                v = v.child(item);
            }
            if !iterations.is_empty() {
                v = v.child(
                    row()
                        .justify_between()
                        .flex_wrap()
                        .child(heading("Iterations"))
                        .child(muted("Newest first")),
                )
            }
            for it in iterations.iter().rev() {
                let key = format!("iteration-{gid}-{}", it["iteration_num"]);
                let label = format!(
                    "Iteration {} · {} of {} met",
                    it["iteration_num"], it["criteria_met_count"], it["criteria_total_count"]
                );
                let mut item = entry().py_0().child(self.disclosure(
                    key.clone(),
                    label,
                    Glyph::Clock,
                    MUTED,
                    false,
                    cx,
                ));
                if self.expanded.contains(&key) {
                    item = item.child(muted(field(it, "verdict_status").replace('_', " ")));
                    for k in ["completed", "remaining"] {
                        for step in list(&it["progress"], k) {
                            item =
                                item.child(format!("{k} · {}", step.as_str().unwrap_or_default()));
                        }
                    }
                    item = item.child(muted(field(it, "next_brief").to_owned()));
                }
                v = v.child(item);
            }
        } else if !bundle.is_null() {
            v = v.child(muted("No goal has been started."))
        }
        for proposal in list(bundle, "proposals") {
            let mut item = card().child(title(format!("Proposal · {}", field(proposal, "status"))));
            for reason in list(proposal, "rationale_bullets") {
                item = item.child(reason.as_str().unwrap_or_default().to_owned())
            }
            v = v.child(item)
        }
        v
    }

    pub(super) fn context_panel(
        &self,
        doc: &Document,
        ws: &Workspace,
        cx: &Context<Workspace>,
    ) -> Div {
        let chat = self.get("chat");
        let mut v = stack();
        if let Some(tokens) = chat["context_tokens"].as_u64() {
            let mut head = row().justify_between().child(heading("Context usage"));
            if let Some(limit) = chat["effective_auto_rollover_tokens"]
                .as_u64()
                .filter(|v| *v > 0)
            {
                let pct = u128::from(tokens) * 100 / u128::from(limit);
                let color = if pct >= 90 { hig::ORANGE } else { hig::BLUE };
                head = head.child(title(format!("{pct}%")).text_color(rgb(color)));
                v = v
                    .child(head)
                    .child(hig::meter((tokens as f32 / limit as f32).min(1.), color))
                    .child(title(format!(
                        "{} tokens of {}",
                        number(tokens),
                        number(limit)
                    )))
                    .child(muted(format!(
                        "{} tokens until automatic rollover.",
                        number(limit.saturating_sub(tokens))
                    )));
            } else {
                v = v
                    .child(head)
                    .child(title(format!("{} tokens", number(tokens))))
            }
        }
        v = v.child(section("This conversation"));
        for (k, label) in [("persona", "Persona"), ("speaker", "Speaker")] {
            let name = field(&chat[k], "name");
            if !name.is_empty() {
                v = v.child(
                    row()
                        .gap_2()
                        .child(muted(label))
                        .child(div().flex_1())
                        .child(character::badge(name, &chat[k]))
                        .child(name.to_owned()),
                );
            }
        }
        for (k, label) in [
            ("harness", "Harness"),
            ("model", "Model"),
            ("effort", "Effort"),
            ("execution_backend", "Environment"),
            ("repo_url", "Repository"),
        ] {
            if !field(chat, k).is_empty() {
                v = v.child(pair(label, field(chat, k).to_owned()))
            }
        }
        let space = self.get("space");
        if let Some(id) = &doc.space_id {
            let name = ws
                .spaces
                .iter()
                .find(|s| s.id == *id)
                .map_or_else(|| field(space, "name"), |s| s.name.as_str());
            v = v.child(
                row()
                    .gap_2()
                    .mt_3()
                    .pt_3()
                    .border_t_1()
                    .border_color(rgb(hig::LINE))
                    .child(hig::icon(Glyph::Layers, hig::BLUE, 16.))
                    .child(heading(name.to_owned())),
            );
            if !field(space, "description").is_empty() {
                v = v.child(muted(field(space, "description").to_owned()))
            }
            if let Some(local) = space["space_memory"].as_bool() {
                v = v.child(
                    row()
                        .gap_2()
                        .child(hig::icon(Glyph::LockKeyhole, MUTED, 15.))
                        .child(muted(if local {
                            "Memory stays in this space"
                        } else {
                            "Space-only memory off"
                        })),
                );
            }
            for (key, label, icon) in [
                ("instructions", "Space instructions", Glyph::FileText),
                ("repositories", "Repositories", Glyph::GitBranch),
                ("knowledge_links", "Linked knowledge", Glyph::BookOpen),
            ] {
                let text = field(space, key);
                let rows = list(space, key);
                if text.is_empty() && rows.is_empty() {
                    continue;
                }
                let k = format!("context-{id}-{key}");
                let label = if rows.is_empty() {
                    label.into()
                } else {
                    format!("{label} · {}", rows.len())
                };
                let mut item = entry().py_0().child(self.disclosure(
                    k.clone(),
                    label,
                    icon,
                    MUTED,
                    !text.is_empty(),
                    cx,
                ));
                if !text.is_empty() ^ self.expanded.contains(&k) {
                    if !text.is_empty() {
                        item = item.child(muted(text.to_owned()).pl_6().pb_2())
                    }
                    for r in rows {
                        item = item.child(muted(if key == "repositories" {
                            format!(
                                "{}{}",
                                field(r, "repo_url"),
                                if r["read_only"] == true {
                                    " · Read only"
                                } else {
                                    ""
                                }
                            )
                        } else {
                            format!(
                                "{} · {} ({} pages)",
                                field(r, "kind"),
                                field(r, "path"),
                                r["page_count"]
                            )
                        }));
                    }
                }
                v = v.child(item);
            }
        }
        let mut first = true;
        for msg in list(self.get("messages?limit=200"), "messages")
            .iter()
            .rev()
        {
            for (n, reference) in list(msg, "context_refs").iter().enumerate() {
                if first {
                    v = v.child(section("Referenced in chat"));
                    first = false
                }
                let mut item = entry()
                    .child(title(
                        [field(reference, "key"), field(reference, "id")]
                            .into_iter()
                            .filter(|x| !x.is_empty())
                            .collect::<Vec<_>>()
                            .join(" · "),
                    ))
                    .child(muted(format!(
                        "{} · {} · {}",
                        field(reference, "kind"),
                        Self::speaker(ws, msg, doc),
                        when(field(msg, "created_at"))
                    )));
                if let Some(i) = doc.items.iter().position(|m| m.id == field(msg, "id")) {
                    item = item.child(threads::jump_button(
                        format!("ref-{i}-{n}"),
                        "Original message",
                        i,
                        cx,
                    ));
                }
                v = v.child(item)
            }
        }
        v
    }
}
