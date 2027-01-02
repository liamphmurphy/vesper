use super::*;
use crate::shell::character;
use vesper_client_shell::workspace::mission_control::ShWsMissionQueueRow;

fn copy(text: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .text_size(rems(14. / 16.))
        .child(text.into())
}

fn meta(text: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .text_size(rems(13. / 16.))
        .text_color(rgb(MUTED))
        .child(text.into())
}

fn heading(text: &'static str) -> Div {
    label(text).text_size(rems(1.))
}

fn check_line(title: &str, summary: &str, outcome: Option<&str>, at: &str) -> Div {
    stack()
        .gap_1()
        .py_2()
        .border_b_1()
        .border_color(rgb(BORDER))
        .child(label(title.to_owned()).text_size(rems(14. / 16.)))
        .when(!summary.is_empty(), |v| v.child(copy(summary.to_owned())))
        .child(
            row()
                .flex_wrap()
                .children(outcome.map(|v| meta(v.to_owned())))
                .children(local_time(at).map(meta)),
        )
}

impl Workspace {
    fn wisp_owner(&self, wisp: &Value) -> Option<&str> {
        let id = wisp["worker_persona_id"].as_str()?;
        self.personas
            .iter()
            .find(|p| p.id == id)
            .map(|p| p.name.as_str())
    }

    pub(in crate::shell) fn persona_streams_section(&self, cx: &Cx) -> Option<Div> {
        let visible: Vec<_> = self
            .personas
            .iter()
            .filter(|p| {
                !self.hidden_personas.contains(&p.id)
                    && self.stream_enabled_personas.contains(&p.id)
            })
            .collect();
        if visible.is_empty() {
            return None;
        }
        let current = &self.pages[self.nav.current()];
        let mut section = stack()
            .debug_selector(|| "persona-streams-section".into())
            .gap(px(2.))
            .mb_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_1()
                    .px_2()
                    .mt(px(8.))
                    .mb_1()
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(hig::SOFT))
                            .child("Persona Streams"),
                    )
                    .child(
                        Button::new("persona-streams-manage")
                            .debug_selector(|| "persona-streams-manage".into())
                            .ghost()
                            .xsmall()
                            .icon(gpui_kit_assets::IconName::Plus)
                            .tooltip("Enable or disable Persona Streams in Settings")
                            .accessibility_label("Manage Persona Streams")
                            .on_click(cx.listener(|s, _, w, cx| {
                                s.hub_open("/settings/personas", w, cx);
                            })),
                    ),
            );
        for (i, persona) in visible.into_iter().enumerate() {
            let mut active = 0usize;
            let mut attention = false;
            for task in self.wisp_rows() {
                if task["worker_persona_id"].as_str() == Some(persona.id.as_str())
                    && !finished(task)
                {
                    active += 1;
                    attention |= needs_you(task);
                }
            }
            let selected = current.extra["is_stream"] == true
                && current.options.persona.as_deref() == Some(persona.id.as_str());
            let portrait = self.portraits.get(&persona.name).unwrap_or(&Value::Null);
            let id = persona.id.clone();
            let selector = format!("persona-stream-{id}");
            let a11y = if active == 0 {
                format!("{} stream", persona.name)
            } else if attention {
                format!("{} stream, {active} active tasks, needs you", persona.name)
            } else {
                format!("{} stream, {active} active tasks", persona.name)
            };
            section = section.child(
                Button::new(("persona-stream", i))
                    .ghost()
                    .small()
                    .debug_selector(move || selector.clone())
                    .w_full()
                    .h(px(30.))
                    .px_2()
                    .justify_start()
                    .rounded(px(7.))
                    .accessibility_label(a11y)
                    .tooltip(format!("Open {} stream", persona.name))
                    .when(selected, |b| {
                        b.bg(rgb(hig::SELECTED))
                            .text_color(rgb(hig::BLUE))
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap_2()
                            .child(character::badge(&persona.name, portrait))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(13.))
                                    .child(persona.name.clone()),
                            )
                            .when(active > 0, |r| {
                                r.child(
                                    div()
                                        .flex_none()
                                        .px(px(6.))
                                        .py(px(1.))
                                        .rounded_full()
                                        .bg(rgb(if attention {
                                            hig::SELECTED
                                        } else {
                                            hig::SUNKEN
                                        }))
                                        .text_size(px(12.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(if attention {
                                            hig::ORANGE
                                        } else {
                                            MUTED
                                        }))
                                        .child(if attention {
                                            format!("{active} · needs you")
                                        } else {
                                            active.to_string()
                                        }),
                                )
                            }),
                    )
                    .on_click(cx.listener(move |s, _, w, cx| {
                        s.open_persona_stream(id.clone(), w, cx);
                    })),
            );
        }
        Some(section)
    }

    pub(in crate::shell::hub) fn wisp_list_message(&self, empty: &str, cx: &Cx) -> Option<Div> {
        if self.hub.pending.contains_key(LIST) && self.hub.data(LIST).is_null() {
            return Some(meta("Loading background tasks…"));
        }
        if self.hub.failed.contains(&LIST) || !self.hub.data(LIST)["tasks"].is_array() {
            return Some(
                row()
                    .flex_wrap()
                    .child(meta("Couldn’t load background tasks.").flex_1())
                    .child(
                        button("retry-wisps", "Retry")
                            .on_click(cx.listener(|s, _, w, cx| s.refresh_wisps(w, cx))),
                    ),
            );
        }
        (!empty.is_empty()).then(|| meta(empty.to_owned()))
    }

    pub(in crate::shell::hub) fn wisp_row(
        &self,
        wisp: &Value,
        chat: bool,
        tray: bool,
        cx: &Cx,
    ) -> Button {
        let id = string(wisp, "id");
        let thread = string(wisp, "chat_id");
        let selected = if tray {
            false
        } else if chat {
            self.pages[self.nav.current()].existing.as_ref() == Some(&thread)
        } else {
            self.hub.wisps.feed && self.hub.wisps.selected.as_ref() == Some(&id)
        };
        let detail = if self.hub.wisps.selected.as_ref() == Some(&id) {
            &self.hub.wisps.detail
        } else {
            &Value::Null
        };
        let info = row()
            .flex_wrap()
            .children(self.wisp_owner(wisp).map(|name| meta(name.to_owned())))
            .when(wisp["lifetime"] == "bounded", |v| v.child(meta("One-shot")))
            .when(wisp["waiting_for_runner"] == true, |v| {
                v.child(meta(placement::waiting(wisp)))
            })
            .children(next_wake(wisp, detail).map(|time| meta(format!("Next check {time}"))));
        let selector = format!("wisp-row-{id}");
        button((ElementId::from("wisp"), id.clone()), "")
            .debug_selector(move || selector.clone())
            .w_full()
            .h_auto()
            .min_h(rems(2.75))
            .px_2()
            .py_2()
            .accessibility_label(format!(
                "{}, {}{}",
                title(wisp),
                status(wisp),
                if selected { ", selected" } else { "" }
            ))
            .when(selected, |b| b.bg(rgb(hig::SELECTED)))
            .when(selected && !chat && !tray, |b| {
                b.track_focus(&self.hub.wisps.row_focus)
            })
            .child(
                row()
                    .w_full()
                    .child(character::wisp(
                        0,
                        wisp["character_svg"].as_str(),
                        if status(wisp) == "Blocked" {
                            "blocked"
                        } else {
                            field(wisp, "status")
                        },
                        30.,
                    ))
                    .child(
                        stack()
                            .flex_1()
                            .items_start()
                            .child(
                                label(title(wisp).to_owned())
                                    .text_size(rems(14. / 16.))
                                    .whitespace_normal(),
                            )
                            .child(info)
                            .child(
                                meta(status(wisp))
                                    .when(needs_you(wisp), |v| v.text_color(rgb(hig::ORANGE))),
                            ),
                    ),
            )
            .on_click(cx.listener(move |s, _, w, cx| {
                if chat {
                    s.hub_open(&format!("/chat/{thread}"), w, cx);
                } else if !tray {
                    s.hub.wisps.compact_detail = true;
                    s.select_wisp(&id, w, cx);
                    if s.pane_width < 660. * s.interface_scale {
                        w.focus(&s.hub.wisps.detail_focus, cx);
                    }
                } else {
                    s.close_needs_tray();
                    s.hub.wisps.compact_detail = true;
                    s.open_wisp_feed(Some(&id), w, cx);
                }
            }))
    }

    pub(in crate::shell::hub) fn new_wisp_button(&self, cx: &Cx) -> Button {
        button("draft-new-wisp", "New background task")
            .text_color(rgb(BLUE))
            .on_click(cx.listener(|s, _, w, cx| {
                s.close_needs_tray();
                s.hub_open("/tasks/new", w, cx);
            }))
    }

    fn request_chat<'a>(&'a self, item: &'a ShWsMissionQueueRow) -> Option<&'a str> {
        let chat = field(self.hub.payload(item), "chat_id");
        if valid(chat) {
            return Some(chat);
        }
        item.open_href
            .as_deref()
            .and_then(|href| href.split(['?', '#']).next())
            .and_then(|path| {
                path.strip_prefix("/chat/")
                    .or_else(|| path.strip_prefix("/chats/"))
            })
            .filter(|id| valid(id))
    }

    pub(in crate::shell::hub) fn wisp_queue_item(&self, item: &ShWsMissionQueueRow) -> bool {
        self.request_chat(item)
            .is_some_and(|chat| self.wisp_rows().any(|wisp| wisp["chat_id"] == chat))
    }

    pub(in crate::shell::hub) fn wisp_decisions<'a>(
        &'a self,
        inbox: &'a [ShWsMissionQueueRow],
    ) -> impl Iterator<Item = &'a Value> + 'a {
        self.wisp_rows().filter(|wisp| {
            needs_you(wisp)
                && !inbox.iter().any(|item| {
                    self.request_chat(item)
                        .is_some_and(|chat| wisp["chat_id"] == chat)
                })
        })
    }

    pub(in crate::shell::hub) fn wisp_decision_row(&self, wisp: &Value, cx: &Cx) -> Div {
        let chat = string(wisp, "chat_id");
        stack()
            .gap_1()
            .pb_2()
            .border_b_1()
            .border_color(rgb(BORDER))
            .child(label(title(wisp).to_owned()))
            .children(
                ["pause_summary", "last_summary"]
                    .into_iter()
                    .map(|key| field(wisp, key))
                    .find(|summary| !summary.is_empty())
                    .map(|summary| copy(summary.to_owned())),
            )
            .child(
                button(
                    (ElementId::from("review-wisp-decision"), string(wisp, "id")),
                    "Review in chat",
                )
                .disabled(!valid(&chat))
                .on_click(cx.listener(move |s, _, w, cx| {
                    s.close_needs_tray();
                    s.hub_open(&format!("/chat/{chat}"), w, cx);
                })),
            )
    }

    pub(in crate::shell::hub) fn wisp_updates<'a>(
        &'a self,
        inbox: &'a [ShWsMissionQueueRow],
    ) -> impl Iterator<Item = Div> + 'a {
        let mut rows: Vec<_> = self
            .wisp_rows()
            .filter(|v| {
                !field(v, "last_summary").is_empty()
                    || !field(v, "last_wake_at").is_empty()
                    || verdict(field(v, "last_verdict")).is_some()
            })
            .filter(|v| !matches!(field(v, "last_verdict"), "quiet" | "needs_you" | "blocked"))
            .filter(|v| {
                !inbox.iter().any(|item| {
                    let payload = self.hub.payload(item);
                    payload["chat_id"] == v["chat_id"] && payload["summary"] == v["last_summary"]
                })
            })
            .collect();
        rows.sort_by_cached_key(|v| {
            std::cmp::Reverse(field(v, "last_wake_at").parse::<jiff::Timestamp>().ok())
        });
        rows.into_iter().map(|v| {
            check_line(
                title(v),
                field(v, "last_summary"),
                verdict(field(v, "last_verdict"))
                    .as_deref()
                    .or_else(|| (n(v, "quiet_wakes") > 0).then_some("Quiet")),
                field(v, "last_wake_at"),
            )
        })
    }

    pub(in crate::shell::hub) fn wisp_feed(&self, width: f32, cx: &Cx) -> Div {
        let wisps = &self.hub.wisps;
        let selected = wisps.selected.as_deref().and_then(|id| self.wisp(id));
        let compact = width < 660. * self.interface_scale;
        let show_list = !compact || !wisps.compact_detail || selected.is_none();
        let show_detail = !compact || !show_list;
        let needs = self
            .hub
            .queue("inbox", Some("unblock"), "all", String::new());
        let updates = self.hub.queue("inbox", Some("later"), "all", String::new());
        let decisions: Vec<_> = needs
            .items
            .iter()
            .filter(|item| self.wisp_queue_item(item))
            .collect();
        let paused: Vec<_> = self.wisp_decisions(&needs.items).collect();
        let update_items: Vec<_> = updates
            .items
            .iter()
            .filter(|item| self.wisp_queue_item(item))
            .collect();
        let rows = self.wisp_rows();
        let mut body = stack()
            .gap_3()
            .p_3()
            .when(!decisions.is_empty() || !paused.is_empty(), |v| {
                v.child(heading("Needs you").text_color(rgb(hig::ORANGE)))
                    .children(
                        decisions
                            .into_iter()
                            .map(|item| self.tray_queue_row(item, true, cx)),
                    )
                    .children(
                        paused
                            .into_iter()
                            .map(|item| self.wisp_decision_row(item, cx)),
                    )
            })
            .child(heading("Your background tasks"))
            .children(self.wisp_list_message(
                if self.wisp_rows().next().is_none() {
                    "No background tasks yet."
                } else {
                    ""
                },
                cx,
            ))
            .children(rows.map(|v| self.wisp_row(v, false, false, cx)));

        let summaries: Vec<_> = self.wisp_updates(&updates.items).take(10).collect();
        body = body
            .child(
                row()
                    .justify_between()
                    .flex_wrap()
                    .child(heading("Updates"))
                    .child(
                        button("all-wisp-updates", "Open updates queue").on_click(cx.listener(
                            |s, _, w, cx| {
                                s.choose_lane(0, Some(false), w, cx);
                            },
                        )),
                    ),
            )
            .when(update_items.is_empty() && summaries.is_empty(), |v| {
                v.child(meta("No background task updates yet."))
            })
            .children(
                update_items
                    .into_iter()
                    .map(|item| self.tray_queue_row(item, false, cx)),
            )
            .children(summaries);

        stack()
            .flex_1()
            .child(
                row()
                    .px_3()
                    .py_2()
                    .flex_wrap()
                    .border_b_1()
                    .border_color(rgb(BORDER))
                    .child(
                        label("Mission Control / Tasks")
                            .text_size(rems(1.125))
                            .flex_1(),
                    )
                    .when(!show_list, |v| {
                        v.child(button("wisp-back", "Back to tasks").on_click(cx.listener(
                            |s, _, w, cx| {
                                s.hub.wisps.compact_detail = false;
                                w.focus(&s.hub.wisps.row_focus, cx);
                                cx.notify();
                            },
                        )))
                    })
                    .when(self.wisp_enabled(), |v| v.child(self.new_wisp_button(cx)))
                    .child(
                        button("wisp-settings", "Background task settings").on_click(cx.listener(
                            |s, _, w, cx| {
                                s.hub_open("/settings/tasks", w, cx);
                            },
                        )),
                    ),
            )
            .child(
                row()
                    .items_stretch()
                    .gap_0()
                    .min_h_0()
                    .flex_1()
                    .when(show_list, |v| {
                        v.child(
                            div()
                                .id("wisp-feed")
                                .min_w_0()
                                .flex_1()
                                .overflow_y_scroll()
                                .track_scroll(&wisps.scroll)
                                .child(body),
                        )
                    })
                    .when_some(selected.filter(|_| show_detail), |v, item| {
                        v.child(self.wisp_detail(item, compact, cx))
                    }),
            )
    }

    fn wisp_detail(&self, item: &Value, compact: bool, cx: &Cx) -> Div {
        let wisps = &self.hub.wisps;
        let detail = &wisps.detail;
        let id = string(item, "id");
        let thread = string(item, "chat_id");
        let enabled = self.wisp_enabled();
        let budget = item["max_spend_usd"].as_f64();
        let (budget_label, spend) = match field(item, "budget_period") {
            "day" => ("Daily budget", item["period_spend_usd"].as_f64()),
            "week" => ("Weekly budget", item["period_spend_usd"].as_f64()),
            "month" => ("Monthly budget", item["period_spend_usd"].as_f64()),
            _ => (
                "Total budget",
                item["spend_usd_worker"]
                    .as_f64()
                    .zip(item["spend_usd_verifier"].as_f64())
                    .map(|(w, v)| w + v),
            ),
        };
        let recent = array(detail, "iterations")
            .iter()
            .rev()
            .filter(|entry| entry["completed_at"].is_string() && entry["rewound_at"].is_null())
            .take(5);
        let steering = wisps.steering.as_ref() == Some(&id);
        let busy = wisps.writing.is_some();
        let mut actions = row().flex_wrap().child(
            button("wisp-open-thread", "Open chat")
                .disabled(!valid(&thread))
                .on_click(
                    cx.listener(move |s, _, w, cx| s.hub_open(&format!("/chat/{thread}"), w, cx)),
                ),
        );
        if enabled
            && item["lifetime"] == "standing"
            && matches!(
                field(item, "status"),
                "waiting_wake" | "paused_user" | "paused_needs_you"
            )
            && item["placement"].is_object()
        {
            let previous = item["placement"].clone();
            let host = item["allow_host"] == true;
            let goal = id.clone();
            let edit = button("wisp-placement", "Edit placement…")
                .disabled(busy)
                .on_click(cx.listener(move |s, _, w, cx| {
                    let target = goal.clone();
                    let base = previous.clone();
                    let sheet = Sheet::new(
                        "Background task placement",
                        "Direct host access permits files outside the sandbox on every check.",
                    );
                    let sheet = placement::controls(sheet, &previous, Some(host), w, cx).action(
                        "Save placement",
                        move |s, fields, w, cx| {
                            let direct = fields[2] == "host";
                            let policy = placement::policy(&fields[0], &fields[1], direct)?;
                            let body = json!({
                                "previous":base, "previous_host":host,
                                "placement":policy, "allow_host":direct
                            });
                            let path = format!("/api/v1/persona-tasks/{target}/placement");
                            s.sheet_request(Method::PUT, path, Some(body), w, cx, |s, _, w, cx| {
                                s.close_sheet(cx);
                                s.refresh_wisps(w, cx);
                            });
                            Ok(())
                        },
                    );
                    s.show_sheet(sheet, w, cx);
                }));
            actions = actions.child(edit);
        }
        for (action, caption) in [(WispAction::Sleep, "Sleep"), (WispAction::Wake, "Wake")] {
            if action.request(item, enabled, "").is_some() {
                let id = id.clone();
                actions =
                    actions.child(button(caption, caption).disabled(busy).on_click(
                        cx.listener(move |s, _, w, cx| s.wisp_write(&id, action, w, cx)),
                    ));
            }
        }
        if !steering && WispAction::Steer.request(item, enabled, "draft").is_some() {
            let id = id.clone();
            actions = actions.child(button("wisp-steer", "Steer…").disabled(busy).on_click(
                cx.listener(move |s, _, w, cx| {
                    let draft = s
                        .hub
                        .wisps
                        .drafts
                        .entry(id.clone())
                        .or_insert_with(|| input("Instructions for the next check…", w, cx))
                        .clone();
                    s.hub.wisps.steering = Some(id.clone());
                    draft.update(cx, |state, cx| state.focus(w, cx));
                    cx.notify();
                }),
            ));
        }

        let checks = stack()
            .gap_1()
            .child(heading("Recent checks"))
            .when(wisps.detail_failed, |v| {
                v.child(
                    row()
                        .flex_wrap()
                        .child(meta("Couldn’t load check history."))
                        .child(
                            button("retry-wisp-detail", "Retry")
                                .on_click(cx.listener(|s, _, w, cx| s.load_wisp_detail(w, cx))),
                        ),
                )
            })
            .when(wisps.detail_loading && detail.is_null(), |v| {
                v.child(meta("Loading recent checks…"))
            });
        let checks = if recent.clone().next().is_some() {
            checks.children(recent.map(|entry| {
                check_line(
                    "Check",
                    field(&entry["verdict"], "summary"),
                    verdict(field(entry, "wake_verdict")).as_deref(),
                    field(entry, "completed_at"),
                )
            }))
        } else if !field(item, "last_summary").is_empty()
            || verdict(field(item, "last_verdict")).is_some()
        {
            checks.child(check_line(
                "Latest check",
                field(item, "last_summary"),
                verdict(field(item, "last_verdict")).as_deref(),
                field(item, "last_wake_at"),
            ))
        } else {
            checks.when(!wisps.detail_loading && !wisps.detail_failed, |v| {
                v.child(meta("No completed checks yet."))
            })
        };

        let contract = stack()
            .gap_2()
            .child(heading("Execution"))
            .child(copy(placement::execution(item)))
            .when(item["waiting_for_runner"] == true, |v| {
                v.child(meta(placement::waiting(item)))
            })
            .when(item["last_runner"].is_object(), |v| {
                v.child(meta(format!(
                    "Last runner · {}",
                    placement::runner(&item["last_runner"])
                )))
            })
            .child(heading("Contract"))
            .child(copy(string(item, "original_prompt")))
            .child(meta(if item["lifetime"] == "bounded" {
                "Lifetime · One-shot"
            } else {
                "Lifetime · Until stopped"
            }))
            .children(
                self.wisp_owner(item)
                    .map(|owner| meta(format!("Owner · {owner}"))),
            )
            .children(
                [
                    ("Worker", "worker_model", "worker_speed"),
                    ("Verifier", "verifier_model", "verifier_effort"),
                ]
                .into_iter()
                .filter_map(|(label, model, setting)| {
                    let model = field(item, model);
                    let setting = field(item, setting);
                    (!model.is_empty()).then(|| {
                        if setting.is_empty() {
                            meta(format!("{label} · {model}"))
                        } else {
                            meta(format!("{label} · {model} · {setting}"))
                        }
                    })
                }),
            )
            .children(
                item["notify_policy"]["text"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(|policy| copy(format!("Notify · {policy}"))),
            )
            .children(next_wake(item, detail).map(|at| meta(format!("Next check · {at}"))))
            .children(array(detail, "wake_sources").iter().map(|source| {
                let description = source["label"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| match field(source, "kind") {
                        "schedule" => "Scheduled check",
                        "interval" => "Recurring check",
                        _ => "Event trigger",
                    });
                meta(description.to_owned())
            }))
            .children(
                array(item, "criteria")
                    .iter()
                    .filter_map(|criterion| criterion["text"].as_str())
                    .map(|criterion| copy(format!("• {criterion}"))),
            )
            .when(!field(item, "pause_summary").is_empty(), |v| {
                v.child(copy(string(item, "pause_summary")))
            })
            .when(!field(item, "pending_steer_note").is_empty(), |v| {
                v.child(meta(format!(
                    "For the next check · {}",
                    field(item, "pending_steer_note")
                )))
            });

        stack()
            .min_h_0()
            .bg(rgb(SURFACE))
            .border_color(rgb(BORDER))
            .when(compact, |v| v.flex_1())
            .when(!compact, |v| {
                v.w(rems(20.))
                    .max_w(relative(0.54))
                    .flex_none()
                    .border_l_1()
            })
            .child(
                div()
                    .id("wisp-detail")
                    .track_focus(&wisps.detail_focus)
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&wisps.detail_scroll)
                    .child(
                        stack()
                            .gap_3()
                            .p_3()
                            .child(
                                row()
                                    .flex_wrap()
                                    .child(
                                        label(title(item).to_owned())
                                            .text_size(rems(1.125))
                                            .flex_1(),
                                    )
                                    .child(
                                        meta(status(item)).when(needs_you(item), |v| {
                                            v.text_color(rgb(hig::ORANGE))
                                        }),
                                    ),
                            )
                            .child(
                                row()
                                    .h(px(108.))
                                    .justify_center()
                                    .rounded_md()
                                    .bg(rgb(BG))
                                    .child(character::wisp(
                                        1,
                                        item["character_svg"].as_str(),
                                        if status(item) == "Blocked" {
                                            "blocked"
                                        } else {
                                            field(item, "status")
                                        },
                                        76.,
                                    )),
                            )
                            .child(contract)
                            .when(!enabled && !finished(item), |v| {
                                v.child(meta(
                                    "Enable Background tasks in Settings to wake or steer this task.",
                                ))
                            })
                            .when_some(spend.zip(budget), |v, (spend, limit)| {
                                v.child(
                                    stack()
                                        .gap_1()
                                        .child(heading(budget_label))
                                        .child(meta(if item["unlimited"] == true {
                                            "Unlimited · Plan limits apply".to_string()
                                        } else {
                                            format!("${spend:.2} of ${limit:.2}")
                                        }))
                                        .when(limit > 0., |v| {
                                            v.child(
                                                div()
                                                    .rounded_full()
                                                    .h(px(4.))
                                                    .bg(rgb(BORDER))
                                                    .child(
                                                        div()
                                                            .h_full()
                                                            .bg(rgb(BLUE))
                                                            .rounded_full()
                                                            .w(relative(
                                                                (spend / limit).clamp(0., 1.)
                                                                    as f32,
                                                            )),
                                                    ),
                                            )
                                        }),
                                )
                            })
                            .child(checks),
                    ),
            )
            .child(
                stack()
                    .p_3()
                    .gap_2()
                    .flex_none()
                    .border_t_1()
                    .border_color(rgb(BORDER))
                    .children(
                        wisps
                            .error
                            .as_ref()
                            .filter(|(target, _)| target == &id)
                            .map(|(_, reason)| copy(*reason).text_color(rgb(hig::ORANGE))),
                    )
                    .child(actions)
                    .when_some(wisps.drafts.get(&id).filter(|_| steering), |v, draft| {
                        let target = id.clone();
                        v.child(
                            Input::new(draft)
                                .aria_label("Instructions for the next check")
                                .text_size(rems(14. / 16.)),
                        )
                        .child(
                            row()
                                .flex_wrap()
                                .child(button("wisp-cancel-steer", "Close editor").on_click(
                                    cx.listener(|s, _, w, cx| {
                                        s.hub.wisps.steering = None;
                                        w.focus(&s.focus, cx);
                                        cx.notify();
                                    }),
                                ))
                                .child(
                                    button("wisp-send-steer", "Send instructions")
                                        .disabled(!enabled || busy)
                                        .on_click(cx.listener(move |s, _, w, cx| {
                                            s.wisp_write(&target, WispAction::Steer, w, cx)
                                        })),
                                ),
                        )
                    }),
            )
    }
}
