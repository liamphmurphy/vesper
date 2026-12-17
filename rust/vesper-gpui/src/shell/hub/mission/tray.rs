use super::*;
use gpui_base::Popover;

impl Workspace {
    pub(in crate::shell) fn needs_button(&self, cx: &Cx) -> Popover {
        let m = &self.hub.mission;
        let trigger = button(
            "needs-you",
            if m.badge > 0 {
                m.badge.to_string()
            } else {
                String::new()
            },
        )
        .icon(Icon::new(Glyph::Inbox))
        .h(px(30.))
        .rounded_full()
        .border_1()
        .border_color(rgb(BORDER))
        .bg(rgb(if m.tray { hig::SELECTED } else { SURFACE }))
        .accessibility_label("Needs you")
        .tooltip("Needs you · Mission Control")
        .when(m.badge > 0, |v| v.text_color(rgb(BLUE)));
        let popup = |tabs: Div, body: Div| {
            bubble::popup(
                "needs-tray",
                false,
                trigger,
                self.hub.appearance.still,
                move |state, w, _| {
                    stack()
                        .w((w.viewport_size().width - px(40.)).min(px(338.)))
                        .gap_1()
                        .child(bubble::header(tabs, state))
                        .child(
                            body.id("inbox-items")
                                .max_h(
                                    (w.viewport_size().height - px(140.)).clamp(px(120.), px(480.)),
                                )
                                .overflow_y_scroll(),
                        )
                },
            )
            .open(m.tray)
            .on_open_change(cx.listener(|s, open: &bool, w, cx| {
                s.hub.mission.tray = *open;
                if *open {
                    s.fetch_hub("Inbox", "inbox".into(), w, cx)
                }
                cx.notify()
            }))
        };
        if !m.tray {
            return popup(div(), div());
        }
        let needs = !m.updates;
        let tabs = row().children([(true, "Needs you"), (false, "Updates")].into_iter().map(
            |(flag, caption)| {
                button(caption, caption)
                    .rounded(px(8.))
                    .when(needs == flag, |b| {
                        b.bg(rgb(hig::SELECTED)).text_color(rgb(BLUE))
                    })
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.hub.mission.updates = !flag;
                        cx.notify()
                    }))
            },
        ));
        let mut body = stack().px_2().gap_2();
        let queue = self.hub.queue(
            "inbox",
            Some(if needs { "unblock" } else { "later" }),
            "all",
            String::new(),
        );
        if queue.items.is_empty() {
            body = body.child(muted(if self.hub.failed.contains(&"Inbox") {
                "Inbox unavailable"
            } else if self.hub.pending.contains_key("Inbox") {
                "Loading…"
            } else {
                "All caught up."
            }))
        }
        for (i, item) in queue.items.into_iter().take(5).enumerate() {
            let mut actions = row().flex_wrap().gap_1();
            for (key, caption, enabled) in [
                ("a", "Approve", item.can_approve),
                ("d", "Deny", item.can_deny),
                ("e", "Done", true),
                ("enter", "Open", item.open_href.is_some()),
            ] {
                if enabled {
                    let it = item.clone();
                    actions = actions.child(button((key, i), caption).on_click(cx.listener(
                        move |s, _, w, cx| {
                            s.hub.mission.tray = false;
                            if matches!(key, "a" | "d") {
                                s.show_route(Route::Mission, w, cx);
                                s.choose_lane(0, Some(needs), w, cx)
                            }
                            s.mission_do(&it, key, w, cx);
                            cx.notify()
                        },
                    )));
                }
            }
            body = body.child(
                row()
                    .items_start()
                    .py_1()
                    .flex_none()
                    .child(hig::tile(Glyph::Inbox, BLUE, 28.))
                    .child(
                        stack()
                            .flex_1()
                            .gap_1()
                            .child(
                                label(item.title)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .truncate(),
                            )
                            .child(muted(item.subtitle).truncate())
                            .child(actions),
                    ),
            );
        }
        popup(
            tabs,
            body.child(
                button("see-queue", "Open Mission Control  →")
                    .text_color(rgb(BLUE))
                    .flex_none()
                    .on_click(cx.listener(move |s, _, w, cx| {
                        s.hub.mission.tray = false;
                        s.show_route(Route::Mission, w, cx);
                        s.choose_lane(0, Some(needs), w, cx)
                    })),
            ),
        )
    }
    pub(super) fn rules_screen(&self, cx: &mut Cx) -> Div {
        let rules = self.hub.rows("Rules", "rules");
        let mut main = stack().gap_3().p_5().child(
            row()
                .child(label("Mail rules").text_size(px(22.)).flex_1())
                .child(button("close-rules", "Back to queue").on_click(cx.listener(
                    |s, _, _, cx| {
                        s.hub.mission.rules = false;
                        cx.notify()
                    },
                ))),
        );
        if rules.is_empty() {
            main = main.child(muted("No saved rules."))
        }
        for (i, r) in rules.iter().enumerate() {
            let id = string(r, "id");
            let name = string(r, "name");
            main = main.child(
                card()
                    .child(
                        row().child(label(name.clone()).flex_1().truncate()).child(
                            button(("remove-rule", i), "Remove…")
                                .disabled(!valid(&id))
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    s.ask(
                                        format!("Remove mail rule “{name}”?"),
                                        Method::DELETE,
                                        format!("mail/rules/{id}"),
                                        None,
                                        cx,
                                    )
                                })),
                        ),
                    )
                    .child(muted(format!(
                        "{} · {} → {}  {}",
                        field(r, "match_field"),
                        field(r, "match_value"),
                        field(r, "action"),
                        field(r, "target_folder")
                    ))),
            );
        }
        let mut seen = std::collections::HashSet::new();
        main = main.child(label("Create a rule from recent triage"));
        for (i, entry) in self.hub.rows("Mail", "entries").iter().enumerate() {
            let email = string(entry, "from_email");
            if !seen.insert(email.clone()) {
                continue;
            }
            let mut line = row()
                .flex_wrap()
                .child(muted(email.clone()).flex_1().truncate());
            for rule in [
                sh_ws_mission_keep_sender_rule(email.clone(), string(entry, "from_name")),
                sh_ws_mission_move_domain_rule(email, string(entry, "target_folder")),
            ]
            .into_iter()
            .flatten()
            {
                let draft = json!({"name":rule.name,"priority":rule.priority,"action":rule.action,"match_field":rule.match_field,"match_value":rule.match_value,"target_folder":rule.target_folder,"enabled":true});
                let title = format!("Create and enable the rule “{}”?", rule.name);
                line = line.child(
                    button(
                        (
                            if rule.action == "move" {
                                "move-domain"
                            } else {
                                "keep-sender"
                            },
                            i,
                        ),
                        if rule.action == "move" {
                            "File domain…"
                        } else {
                            "Keep sender…"
                        },
                    )
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.ask(
                            title.clone(),
                            Method::POST,
                            "mail/rules".into(),
                            Some(draft.clone()),
                            cx,
                        )
                    })),
                )
            }
            main = main.child(line)
        }
        stack().flex_1().child(
            div()
                .id("mail-rules-content")
                .flex_1()
                .overflow_y_scroll()
                .child(main),
        )
    }
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn inbox_bubble_switches_tabs_and_closes(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let mut view = None;
    let handle = cx.open_window(size(px(760.), px(720.)), |w, cx| {
        let ws = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.reference(true, w, cx);
            ws.hub.appearance.still = true;
            ws.client = Some(
                crate::live::review_fixture_with(cx, |path| {
                    assert_eq!(path, "/api/v1/inbox");
                    json!({"items":[]})
                })
                .0,
            );
            ws
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    for target in ["hub-", "hub-Updates", "bubble-close"] {
        let point = ui.debug_bounds(target).expect(target).center();
        ui.simulate_click(point, Default::default());
        ui.run_until_parked();
    }
    ui.read(|cx| {
        let m = &view.unwrap().read(cx).hub.mission;
        assert!(m.updates && !m.tray);
    });
}
