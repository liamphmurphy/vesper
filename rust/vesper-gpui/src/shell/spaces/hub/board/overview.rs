use super::*;
use gpui_kit_assets::IconName as Glyph;

fn decision(glyph: Glyph, color: u32, title: String, detail: String, action: Button) -> Div {
    panel()
        .min_w_0()
        .flex_1()
        .gap_2()
        .child(
            line()
                .child(hig::tile(glyph, color, 32.))
                .child(summary_row(&title, &detail).flex_1().min_w_0()),
        )
        .child(
            line()
                .pl_9()
                .justify_between()
                .child(action.ghost().text_color(rgb(hig::BLUE)))
                .child(hig::icon(Glyph::ArrowUpRight, hig::BLUE, 16.)),
        )
}

impl Workspace {
    pub(in crate::shell::spaces) fn space_overview(&self, narrow: bool, cx: &mut Cx) -> Div {
        let v = &self.space_view;
        let space = v.get("space");
        let now = now_epoch();
        let b = build(
            space,
            v.rows("chats"),
            v.rows("threads"),
            v.rows("branches"),
            v.rows("items"),
            v.rows("tasks"),
            now,
        );
        let mut cards = Vec::new();
        for p in v.rows("proposals").iter().filter(|p| {
            p["status"] == "pending" && p["space_id"] == space["id"] && p["space_id"].is_string()
        }) {
            let proposal = p.clone();
            let summary = crate::shell::proposals::calendar_summary(p);
            let action = summary.split(" · ").next().unwrap_or(&summary);
            let name = optional(&p["target"], "title")
                .or_else(|| optional(&p["payload_json"], "title"))
                .unwrap_or_default();
            let title = if p["kind"] == "update_event" && p["payload_json"]["start_at"].is_string()
            {
                format!("Move {name}")
            } else {
                format!("{action} · {name}")
            };
            let detail = [s(p, "persona_name"), s(p, "reason")]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" · ");
            cards.push(decision(
                Glyph::Calendar,
                hig::ORANGE,
                title,
                detail,
                button(
                    format!("proposal-{}", s(p, "id")),
                    "Review on calendar",
                    cx,
                    move |ws, w, cx| ws.review_calendar_proposal(&proposal, w, cx),
                ),
            ));
        }
        for item in ordered(v.rows("items"), b.unlinked_attention_ids) {
            let id = s(item, "id").to_owned();
            cards.push(decision(
                Glyph::Inbox,
                hig::ORANGE,
                s(item, "title").into(),
                s(item, "summary").into(),
                button(format!("overview-{id}"), "Review", cx, move |ws, w, cx| {
                    ws.open_waiting_item(&id, w, cx)
                }),
            ));
        }
        for r in b.waiting_on_you {
            cards.push(decision(
                Glyph::FileText,
                0x96cfff,
                r.title,
                format!("{} · {}", r.persona_name, r.meta),
                self.chat_link(format!("waiting-{}", r.chat_id), r.chat_id, cx)
                    .label("Review in chat"),
            ));
        }
        let mut body = stack().gap_4();
        if !cards.is_empty() {
            body = body.child(
                line()
                    .child(heading("Needs you").text_lg())
                    .child(hig::badge(
                        cards.len().to_string(),
                        hig::ORANGE,
                        Glyph::Inbox,
                    )),
            );
            let mut cards = cards.into_iter();
            while let Some(first) = cards.next() {
                let mut pair = line().items_start().child(first);
                if !narrow {
                    pair = pair.children(cards.next())
                }
                body = body.child(pair)
            }
        }
        if let Some((name, detail)) = self.recent_meeting(s(space, "id")) {
            body = body
                .child(heading("Recently resolved").text_lg())
                .child(decision(
                    Glyph::Calendar,
                    hig::GREEN,
                    name,
                    detail,
                    button("show-move", "View schedule", cx, Self::show_moved_meeting),
                ));
        }
        let mut rows: Vec<AnyElement> = Vec::new();
        for (group, color, glyph) in [
            (b.working, hig::GREEN, Glyph::ChartLine),
            (b.ready_for_review, hig::VIOLET, Glyph::FileText),
        ] {
            for r in group {
                let open = r.chat_id.clone();
                if narrow {
                    rows.push(
                        line()
                            .py_2()
                            .border_b_1()
                            .border_color(rgb(hig::LINE))
                            .child(hig::icon(glyph, hig::SOFT, 18.))
                            .child(summary_row(&r.title, &r.meta).flex_1())
                            .child(hig::badge(r.status_label, color, glyph))
                            .child(
                                self.chat_link(format!("progress-{}", r.chat_id), open, cx)
                                    .ghost()
                                    .label("")
                                    .icon(Glyph::ChevronRight)
                                    .accessibility_label("Open chat")
                                    .tooltip("Open chat"),
                            )
                            .into_any_element(),
                    );
                    continue;
                }
                // Two fixed lines with fixed right-hand columns, so long
                // previews truncate instead of wrapping the row, and status,
                // age and chevron line up from row to row.
                let byline = [r.persona_name.as_str(), r.meta.as_str()]
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · ");
                let initial = r.persona_name.chars().next().unwrap_or('•').to_string();
                let age = sh_nav_parse_rfc3339(r.timestamp)
                    .map(|at| sh_nav_waited(at, now))
                    .unwrap_or_default();
                let key = r.chat_id.clone();
                rows.push(
                    div()
                        .id(SharedString::from(format!("progress-row-{key}")))
                        .debug_selector(move || format!("progress-row-{key}"))
                        .flex()
                        .items_center()
                        .gap_3()
                        .py_2()
                        .px_1()
                        .border_b_1()
                        .border_color(rgb(hig::LINE))
                        .cursor_pointer()
                        .hover(|v| v.bg(rgb(hig::HOVER)))
                        .tab_index(0)
                        .role(Role::Button)
                        .aria_label(format!("Open {}", r.title))
                        .on_click(cx.listener({
                            let open = open.clone();
                            move |ws, _, w, cx| ws.open_space_chat(open.clone(), w, cx)
                        }))
                        .child(hig::icon(glyph, hig::SOFT, 18.))
                        .child(
                            stack()
                                .flex_1()
                                .min_w_0()
                                .gap(px(3.))
                                .child(heading(r.title).truncate())
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .flex_none()
                                                .size(px(18.))
                                                .rounded_full()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .text_size(px(12.))
                                                .bg(rgb(hig::SELECTED))
                                                .text_color(rgb(hig::BLUE))
                                                .child(initial),
                                        )
                                        .child(hint(byline).flex_1().min_w_0().truncate()),
                                ),
                        )
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .w(px(120.))
                                .child(hig::badge(r.status_label, color, glyph)),
                        )
                        .child(hint(age).flex_none().w(px(64.)).text_right())
                        .child(hig::icon(Glyph::ChevronRight, MUTED, 15.))
                        .into_any_element(),
                );
            }
        }
        let chats = rows.len();
        let tasks = v.rows("tasks");
        let done = tasks.iter().filter(|t| t["done"] == true).count();
        if done < tasks.len() {
            rows.push(
                line()
                    .py_2()
                    .border_b_1()
                    .border_color(rgb(hig::LINE))
                    .child(hig::icon(Glyph::ListChecks, hig::SOFT, 18.))
                    .child(heading("Space tasks").flex_1())
                    .child(hint(format!("{done} of {} complete", tasks.len())).flex_1())
                    .child(button("overview-tasks", "Tasks  ›", cx, |ws, w, cx| {
                        ws.load_space_tab(ws.space_view.id.clone(), Tasks, w, cx)
                    }))
                    .into_any_element(),
            );
        }
        if !rows.is_empty() {
            body = body.child(
                stack()
                    .gap_1()
                    .child(
                        line()
                            .justify_between()
                            .child(
                                line()
                                    .child(heading("In progress").text_lg())
                                    .when(chats > 0, |v| {
                                        v.child(
                                            div()
                                                .px(px(7.))
                                                .rounded_full()
                                                .text_xs()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .bg(rgb(hig::SELECTED))
                                                .text_color(rgb(hig::BLUE))
                                                .child(chats.to_string()),
                                        )
                                    }),
                            )
                            .children(v.last_update.map(|at| {
                                let minutes = at.elapsed().as_secs() / 60;
                                hint(if minutes == 0 {
                                    "Updated just now".to_owned()
                                } else {
                                    format!("Updated {minutes} min ago")
                                })
                            })),
                    )
                    .children(rows),
            )
        } else if v.loading.is_empty() {
            body = body.child(hint(
                "Nothing in progress. Start a chat or add a task in this space.",
            ))
        }
        let pins = v.rows("result-pins");
        let mut grid = line().flex_wrap();
        for (i, pin) in pins.iter().enumerate() {
            let out = results::Output::from_pin(pin);
            let mut hit = pin.clone();
            let id = s(space, "id").to_owned();
            hit["space_id"] = space["id"].clone();
            grid = grid.child(
                line()
                    .rounded_lg()
                    .bg(rgb(hig::CHROME))
                    .border_1()
                    .border_color(rgb(hig::LINE))
                    .px_2()
                    .py_1()
                    .max_w_full()
                    .child(
                        line()
                            .min_w_0()
                            .id(("go-pin", i))
                            .tab_index(0)
                            .role(Role::Button)
                            .aria_label(format!("Open pinned result {}", out.title))
                            .focus_visible(|v| v.bg(rgb(hig::SELECTED)))
                            .cursor_pointer()
                            .hover(|d| d.bg(rgb(hig::SELECTED)))
                            .child(out.preview())
                            .child(heading(out.title.clone()).truncate().max_w(px(170.)))
                            .on_click(cx.listener(move |ws, _, w, cx| ws.open_hit(&hit, w, cx))),
                    )
                    .child(
                        button(format!("unpin-{i}"), "", cx, move |ws, w, cx| {
                            ws.set_result_pin(id.clone(), out.clone(), false, w, cx)
                        })
                        .icon(Glyph::Pin)
                        .ghost()
                        .accessibility_label("Unpin from this space")
                        .tooltip("Unpin from this space")
                        .disabled(v.pinning.is_some()),
                    ),
            );
        }
        body.child(
            line()
                .child(heading("Pinned").text_lg())
                .child(hint(pins.len().to_string())),
        )
        .child(if pins.is_empty() {
            hint("Pin a result from a chat to keep it here.")
        } else {
            grid
        })
    }
}
