use super::*;
use gpui_base::Popover;

impl Workspace {
    pub(in crate::shell::hub) fn close_needs_tray(&mut self) {
        self.hub.mission.tray = false;
    }

    pub(in crate::shell) fn needs_button(&self, cx: &Cx) -> Popover {
        let m = &self.hub.mission;
        let enabled = self.wisp_enabled();
        let decisions = if enabled && !self.hub.appearance.hide_badge {
            let queue = self
                .hub
                .queue("inbox", Some("unblock"), "all", String::new());
            queue.items.len() + self.wisp_decisions(&queue.items).count()
        } else {
            m.badge
        };
        let atm = crate::shell::palette::atmosphere(self.hub.appearance.contrast);
        let trigger = button(
            "needs-you",
            if decisions > 0 {
                decisions.to_string()
            } else {
                String::new()
            },
        )
        .icon(Icon::new(Glyph::Inbox))
        .h(px(28.))
        .rounded(px(8.))
        .when(m.tray || decisions > 0, |v| {
            v.border_1()
                .border_color(if decisions > 0 {
                    rgb(hig::ORANGE).opacity(0.4)
                } else {
                    atm.frosted_border()
                })
                .bg(if m.tray {
                    atm.frosted_pill()
                } else {
                    rgb(hig::ORANGE).opacity(0.14)
                })
        })
        .accessibility_label(if decisions == 0 {
            "Needs you".into()
        } else {
            format!("Needs you, {decisions} decisions")
        })
        .tooltip("Needs you · Mission Control")
        .text_color(if decisions > 0 {
            rgb(hig::ORANGE)
        } else {
            gpui::rgb(atm.frame_secondary)
        });
        let popup = |tabs: Div, body: Div| {
            bubble::popup(
                "needs-tray",
                false,
                trigger,
                self.hub.appearance.still,
                move |state, w, _| {
                    stack()
                        .w((w.viewport_size().width - px(40.))
                            .max(px(100.))
                            .min(px(420.)))
                        .gap_1()
                        .child(bubble::header(tabs, state))
                        .child(
                            body.id("inbox-items")
                                .max_h(
                                    (w.viewport_size().height - px(150.)).clamp(px(40.), px(510.)),
                                )
                                .overflow_y_scroll(),
                        )
                },
            )
            .open(m.tray)
            .on_open_change(cx.listener(|s, open: &bool, w, cx| {
                s.hub.mission.tray = *open;
                if *open {
                    s.fetch_hub("Inbox", "inbox".into(), w, cx);
                    s.refresh_wisp_settings(w, cx);
                    s.refresh_visible_wisps(w, cx);
                }
                cx.notify()
            }))
        };
        if !m.tray {
            return popup(div(), div());
        }
        let tab = if enabled && m.tray_wisps {
            1
        } else if m.updates {
            2
        } else {
            0
        };
        let tabs = row().flex_wrap().gap_1().children(
            ["Needs you", "Tasks", "Updates"]
                .into_iter()
                .enumerate()
                .filter(|(i, _)| *i != 1 || enabled)
                .map(|(i, caption)| {
                    button(caption, caption)
                        .rounded(px(8.))
                        .when(i == tab, |b| b.bg(rgb(hig::SELECTED)).text_color(rgb(BLUE)))
                        .accessibility_label(if i == tab {
                            format!("{caption}, selected")
                        } else {
                            caption.into()
                        })
                        .on_click(cx.listener(move |s, _, w, cx| {
                            s.hub.mission.tray_wisps = i == 1;
                            s.hub.mission.updates = i == 2;
                            if i == 1 {
                                s.refresh_wisps(w, cx);
                            }
                            cx.notify()
                        }))
                }),
        );
        let mut body = stack().px_2().gap_2();
        if tab == 1 {
            let mut rows = self.wisp_rows().peekable();
            body = body
                .children(self.wisp_list_message(
                    if rows.peek().is_none() {
                        "No background tasks yet."
                    } else {
                        ""
                    },
                    cx,
                ))
                .children(rows.take(8).map(|v| self.wisp_row(v, false, true, cx)));
        } else {
            let needs = tab == 0;
            let queue = self.hub.queue(
                "inbox",
                Some(if needs { "unblock" } else { "later" }),
                "all",
                String::new(),
            );
            let (related, ordinary): (Vec<_>, Vec<_>) = queue
                .items
                .iter()
                .partition(|item| enabled && self.wisp_queue_item(item));
            let updates: Vec<_> = if enabled && !needs {
                self.wisp_updates(&queue.items).take(5).collect()
            } else {
                Vec::new()
            };
            let paused: Vec<_> = if enabled && needs {
                self.wisp_decisions(&queue.items).take(5).collect()
            } else {
                Vec::new()
            };
            if queue.items.is_empty() && updates.is_empty() && paused.is_empty() {
                body = body.child(if self.hub.failed.contains(&"Inbox") {
                    row().child(muted("Inbox unavailable").flex_1()).child(
                        button("retry-inbox", "Retry").on_click(cx.listener(|s, _, w, cx| {
                            s.fetch_hub("Inbox", "inbox".into(), w, cx);
                        })),
                    )
                } else {
                    row().child(muted(if self.hub.pending.contains_key("Inbox") {
                        "Loading…"
                    } else {
                        "All caught up."
                    }))
                });
            }
            if !related.is_empty() || !paused.is_empty() {
                body = body
                    .child(label("Background task requests"))
                    .children(
                        related
                            .into_iter()
                            .take(5)
                            .map(|item| self.tray_queue_row(item, needs, cx)),
                    )
                    .children(
                        paused
                            .into_iter()
                            .map(|item| self.wisp_decision_row(item, cx)),
                    );
                if !ordinary.is_empty() {
                    body = body.child(label("Everything else"));
                }
            }
            body = body
                .children(
                    ordinary
                        .into_iter()
                        .take(5)
                        .map(|item| self.tray_queue_row(item, needs, cx)),
                )
                .children(updates);
        }
        let footer = row()
            .flex_wrap()
            .when(enabled, |v| v.child(self.new_wisp_button(cx)))
            .child(
                button(
                    "see-queue",
                    if tab == 1 {
                        "Open tasks feed"
                    } else {
                        "Open Mission Control →"
                    },
                )
                .text_color(rgb(BLUE))
                .on_click(cx.listener(move |s, _, w, cx| {
                    s.close_needs_tray();
                    if tab == 1 {
                        s.hub_open("/tasks", w, cx);
                    } else {
                        s.hub_open("/mission", w, cx);
                        s.choose_lane(0, Some(tab == 0), w, cx);
                    }
                })),
            );
        popup(tabs, body.child(footer))
    }

    pub(in crate::shell::hub) fn tray_queue_row(&self, item: &Item, needs: bool, cx: &Cx) -> Div {
        let mut actions = row().flex_wrap().gap_1();
        for (key, caption, enabled) in [
            ("a", "Approve", item.can_approve),
            ("d", "Deny", item.can_deny),
            ("e", "Done", true),
            ("enter", "Open", item.open_href.is_some()),
        ] {
            if enabled {
                let it = item.clone();
                actions = actions.child(
                    button((ElementId::from(key), it.id.clone()), caption).on_click(cx.listener(
                        move |s, _, w, cx| {
                            s.close_needs_tray();
                            if matches!(key, "a" | "d") {
                                s.hub_open("/mission", w, cx);
                                s.choose_lane(0, Some(needs), w, cx);
                            }
                            s.mission_do(&it, key, w, cx);
                            cx.notify()
                        },
                    )),
                );
            }
        }
        let related = self.wisp_enabled() && self.wisp_queue_item(item);
        row()
            .items_start()
            .py_1()
            .flex_none()
            .child(if related {
                crate::shell::character::wisp(
                    0,
                    None,
                    if needs { "paused_needs_you" } else { "idle" },
                    28.,
                )
            } else {
                hig::tile(Glyph::Inbox, BLUE, 28.).into_any_element()
            })
            .child(
                stack()
                    .flex_1()
                    .gap_1()
                    .child(label(item.title.clone()).text_size(rems(14. / 16.)))
                    .child(muted(item.subtitle.clone()))
                    .child(actions),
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
                crate::live::review_fixture_with(cx, |path| match path {
                    "/api/v1/inbox" => json!({"items":[]}),
                    "/api/v1/persona-tasks/settings" => json!({"enabled":false}),
                    _ => panic!("Unexpected fixture request {path}"),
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
