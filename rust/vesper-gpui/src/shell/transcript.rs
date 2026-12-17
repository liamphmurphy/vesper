use super::*;
use crate::shell::style as hig;
use gpui_kit_assets::IconName as Glyph;
use vesper_transport::Method;

impl Workspace {
    pub(super) fn chat_info(&self, i: usize, narrow: bool, cx: &mut Context<Self>) -> Div {
        let d = &self.pages[i];
        div()
            .flex()
            .items_center()
            .gap_2()
            .text_xs()
            .text_color(rgb(MUTED))
            .when_some(d.execution["backend"].as_str(), |v, s| {
                v.child(self.execution_menu(i, s, cx))
            })
            .when_some(d.extra["context_tokens"].as_u64(), |v, t| {
                if narrow {
                    let text = format!("{t} context tokens in this conversation. Open details.");
                    return v.child(
                        Button::new("compact-context")
                            .small()
                            .ghost()
                            .label(if t >= 1000 {
                                format!("{}k tokens", t / 1000)
                            } else {
                                format!("{t} tokens")
                            })
                            .accessibility_label(text.clone())
                            .tooltip(text)
                            .on_click(cx.listener(|ws, _, w, cx| ws.inspect_chat(false, w, cx))),
                    );
                }
                let label = |n: u64| {
                    if n >= 1000 {
                        format!("{}k", n / 1000)
                    } else {
                        n.to_string()
                    }
                };
                if let Some(cap) = d.extra["effective_auto_rollover_tokens"]
                    .as_u64()
                    .filter(|n| *n > 0)
                {
                    v.child(
                        div()
                            .w(px(46.))
                            .h(px(5.))
                            .rounded_full()
                            .bg(rgb(BORDER))
                            .child(
                                div()
                                    .h_full()
                                    .rounded_full()
                                    .bg(rgb(hig::BLUE))
                                    .w(relative((t as f32 / cap as f32).min(1.))),
                            ),
                    )
                    .child(format!("{} / {}", label(t), label(cap)))
                } else {
                    v.child(format!("{} tokens", label(t)))
                }
            })
            .when_some(d.pending_card(), |v, item| {
                v.child(
                    Button::new(("pending-card", i))
                        .small()
                        .ghost()
                        .text_color(rgb(style::ORANGE))
                        .icon(Glyph::CircleAlert)
                        .tooltip("Jump to pending review")
                        .when(!narrow, |b| b.label("Review"))
                        .on_click(cx.listener(move |ws, _, _, cx| {
                            ws.pages[i].scroll.scroll_to_top_of_item(item);
                            cx.notify();
                        })),
                )
            })
            .when(!d.results.entries.is_empty(), |v| {
                let label = format!("{} results", d.results.entries.len());
                v.child(
                    Button::new("open-results")
                        .small()
                        .ghost()
                        .text_color(rgb(hig::BLUE))
                        .bg(rgb(hig::SELECTED))
                        .icon(Glyph::LayoutGrid)
                        .tooltip(label.clone())
                        .accessibility_label(label.clone())
                        .when(!narrow, |b| b.label(label))
                        .on_click(cx.listener(|ws, _, w, cx| ws.show_results(w, cx))),
                )
            })
            .when(!d.canvases.is_empty(), |v| {
                v.child(
                    Button::new("canvases")
                        .ghost()
                        .small()
                        .text_color(rgb(hig::BLUE))
                        .icon(Glyph::Layers)
                        .tooltip("Canvases")
                        .when(!narrow, |v| {
                            v.when(d.results.entries.is_empty(), |b| {
                                b.label(format!("Canvases · {}", d.canvases.len()))
                            })
                        })
                        .disabled(d.existing.is_none())
                        .on_click(cx.listener(move |this, _, w, cx| {
                            this.pages[i].results.showing = false;
                            this.inspect_chat(false, w, cx)
                        })),
                )
            })
    }
    pub(super) fn message_row(
        &self,
        i: usize,
        n: usize,
        m: &model::Message,
        cx: &mut Context<Self>,
    ) -> Div {
        let d = &self.pages[i];
        if d.activity.is_note(n) {
            return div();
        }
        let meta = d.meta.get(n).unwrap_or(&Value::Null);
        let live = d.items.get(n).is_some() && d.existing.is_some();
        let editable = live
            && d.outgoing.is_none()
            && !d.archived
            && !d.mutating
            && d.session
                .as_ref()
                .is_some_and(|s| s.ready() && s.proposal.is_none());
        let last_user = editable
            && d.items[n].role == "user"
            && !d.items[n + 1..].iter().any(|it| it.role == "user");
        let mut actions = div()
            .flex()
            .items_center()
            .gap_1()
            .w_full()
            .max_w(px(self.hub.appearance.column()))
            .text_xs()
            .text_color(rgb(MUTED))
            .when(m.author == "You", |v| v.justify_end())
            .when(m.author != "You", |v| {
                v.pl(px(self.hub.appearance.diameter() + 10.))
            });
        let text = m.body.clone();
        let action = |label: &'static str| {
            Button::new((label, n))
                .small()
                .ghost()
                .tooltip(label)
                .accessibility_label(label)
        };
        actions = actions.child(action("Copy message").icon(IconName::Copy).on_click(
            move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(text.clone())),
        ));
        if live {
            actions = actions.child(
                action("Message actions")
                    .icon(Glyph::Ellipsis)
                    .on_click(cx.listener(move |s, _, w, cx| s.message_actions(i, n, w, cx))),
            );
            if meta["role"] == "assistant" {
                actions = actions.child(
                    action("Promote to Eval")
                        .icon(Glyph::Target)
                        .on_click(cx.listener(move |s, _, w, cx| s.capture_eval(i, n, w, cx))),
                );
            }
            let bookmarked = meta["bookmarked"] == true;
            actions = actions
                .child(
                    action(if bookmarked {
                        "Remove bookmark"
                    } else {
                        "Bookmark message"
                    })
                    .icon(Glyph::Bookmark)
                    .when(bookmarked, |v| v.text_color(rgb(hig::BLUE)))
                    .on_click(cx.listener(move |this, _, w, cx| this.toggle_bookmark(i, n, w, cx))),
                )
                .child(
                    action("Save to Knowledge")
                        .icon(Glyph::BookOpen)
                        .on_click(cx.listener(move |s, _, w, cx| s.share_chat(i, Some(n), w, cx))),
                )
                .child(
                    action("Second opinion")
                        .icon(Glyph::MessagesSquare)
                        .disabled(!editable)
                        .on_click(
                            cx.listener(move |s, _, w, cx| s.second_opinion(i, Some(n), w, cx)),
                        ),
                )
                .child(
                    action("Fork conversation here")
                        .icon(Glyph::GitBranch)
                        .disabled(!editable)
                        .on_click(cx.listener(move |this, _, w, cx| this.fork_at(i, n, w, cx))),
                )
                .when(last_user, |v| {
                    v.child(
                        action("Edit last message")
                            .label("Edit")
                            .on_click(cx.listener(move |this, _, w, cx| this.edit_last(i, w, cx))),
                    )
                })
                .when(
                    editable && n + 1 == d.items.len() && d.items[n].role == "assistant",
                    |v| {
                        v.child(
                            action("Retry turn")
                                .icon(Glyph::RotateCcw)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.pages[i].prompt = Some(actions::Prompt::Retry);
                                    cx.notify();
                                })),
                        )
                    },
                );
        }
        let mut row = div()
            .group("chat-message")
            .when(m.author == "You", |v| v.mb(px(-1.)))
            .when(m.author != "You", |v| v.mb_4())
            .flex()
            .flex_col()
            .items_center()
            .w_full()
            .child(row::message(
                n,
                &m.author,
                &m.body,
                None,
                meta,
                self.hub.appearance,
                self.turn_steps(i, n, cx),
            ));
        if self.nav.current() != i {
            return row
                .children(self.message_cards(i, meta["id"].as_str().unwrap_or_default(), cx))
                .child(self.reply_controls(i, n, cx));
        }
        if live {
            let source = d.items[n].id.clone();
            let key = source.clone();
            row = row.on_mouse_up(
                MouseButton::Left,
                cx.listener(move |_, e: &MouseUpEvent, w, cx| {
                    let key = key.clone();
                    let pos = e.position;
                    let view = cx.weak_entity();
                    w.on_next_frame(move |w, cx| {
                        let selection = gpui_base::TextSelection::selected_text(w, cx);
                        let _ = view.update(cx, |s, cx| {
                            s.excerpt = (!selection.trim().is_empty() && s.nav.current() == i)
                                .then_some((i, key, selection, pos));
                            cx.notify()
                        });
                    });
                }),
            );
            if let Some((page, id, excerpt, pos)) = &self.excerpt
                && *page == i
                && id == &source
                && !self.sheet_open()
            {
                let mut bar = div()
                    .id("excerpt-bar")
                    .occlude()
                    .flex()
                    .gap_1()
                    .rounded_lg()
                    .bg(rgb(SURFACE))
                    .p_1()
                    .shadow_lg()
                    .on_mouse_down_out(cx.listener(|s, _, _, cx| {
                        s.excerpt = None;
                        cx.notify()
                    }));
                for (index, name) in ["Quote", "Explain", "Thread", "Clip"]
                    .into_iter()
                    .enumerate()
                {
                    let text = excerpt.clone();
                    let source = source.clone();
                    bar = bar.child(action(name).label(name).on_click(cx.listener(
                        move |s, _, w, cx| {
                            s.excerpt = None;
                            if s.pages[i].items.get(n).is_some_and(|m| m.id == source) {
                                s.selected_message_actions(i, n, Some(text.clone()), w, cx);
                                s.submit_sheet(index, w, cx)
                            }
                        },
                    )))
                }
                row = row.child(
                    deferred(
                        anchored()
                            .position(point(pos.x, pos.y - px(40.)))
                            .child(bar),
                    )
                    .with_priority(3),
                )
            }
        }
        for file in meta["attachments"].as_array().into_iter().flatten() {
            if let Some(client) = &self.client
                && let Some(path) = crate::live::media::assistant_html(
                    file,
                    meta["role"].as_str().unwrap_or_default(),
                )
            {
                row = row.child(
                    div()
                        .id(SharedString::from(format!("html-{i}-{n}-{path}")))
                        .w_full()
                        .max_w(px(self.hub.appearance.column()))
                        .child(inline::Attachment {
                            path,
                            client: client.clone(),
                            hidden: self.hide_preview(),
                        }),
                );
                continue;
            }
            row = row.child(self.attachment(file, false, cx));
        }
        for (k, pr) in d.pushes.iter().enumerate().filter(|(_, p)| {
            p["state"] != "pending" && meta["id"].is_string() && p["message_id"] == meta["id"]
        }) {
            if pr["state"] == "failed" {
                row = row.child(
                    div()
                        .w_full()
                        .max_w(px(self.hub.appearance.column()))
                        .pl(px(self.hub.appearance.diameter() + 10.))
                        .py_2()
                        .child(proposals::push::failure(
                            pr,
                            d.existing.as_deref().unwrap_or_default(),
                            &d.pushes,
                            false,
                            cx,
                        )),
                );
                continue;
            }
            let sum = |key: &str| {
                pr["files"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|f| f[key].as_u64())
                    .sum::<u64>()
            };
            let label = pr["pr_number"]
                .as_u64()
                .map(|n| format!("PR #{n}"))
                .unwrap_or_else(|| "Push request".into());
            row = row.child(
                div()
                    .flex()
                    .w_full()
                    .max_w(px(self.hub.appearance.column()))
                    .pl(px(self.hub.appearance.diameter() + 10.))
                    .py_2()
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .px_3()
                            .py_2()
                            .gap_2()
                            .bg(rgb(SURFACE))
                            .border_1()
                            .border_color(rgb(BORDER))
                            .rounded_lg()
                            .flex_wrap()
                            .text_xs()
                            .child(
                                div()
                                    .when(pr["state"] == "pushed", |v| {
                                        v.text_color(rgb(hig::GREEN))
                                    })
                                    .flex()
                                    .gap_1()
                                    .items_center()
                                    .when(pr["state"] == "pushed", |v| {
                                        v.child(
                                            gpui_component::Icon::new(Glyph::CircleCheck)
                                                .size(px(14.)),
                                        )
                                    })
                                    .child(
                                        match pr["state"].as_str() {
                                            Some("pushed") => "Pushed",
                                            Some(s) => s,
                                            None => "Review",
                                        }
                                        .to_owned(),
                                    ),
                            )
                            .child(div().text_color(rgb(hig::BLUE)).child(label))
                            .when_some(d.proposals.push_receipt(pr), |v, text| {
                                v.child(div().text_color(rgb(MUTED)).child(text))
                            })
                            .when_some(pr["files"].as_array(), |v, f| {
                                v.child(gpui_component::Icon::new(Glyph::FileText).size(px(13.)))
                                    .child(format!(
                                        "{} file{}",
                                        f.len(),
                                        if f.len() == 1 { "" } else { "s" }
                                    ))
                            })
                            .child(
                                div()
                                    .text_color(rgb(hig::GREEN))
                                    .child(format!("+{}", sum("additions"))),
                            )
                            .child(
                                div()
                                    .text_color(rgb(hig::RED))
                                    .child(format!("−{}", sum("deletions"))),
                            )
                            .when(live, |v| {
                                v.child(div().flex_1()).child(
                                    Button::new(("review-pr", k))
                                        .small()
                                        .ghost()
                                        .text_color(rgb(hig::BLUE))
                                        .label("View changes ›")
                                        .on_click(cx.listener(|this, _, w, cx| {
                                            this.inspect_chat(true, w, cx)
                                        })),
                                )
                            }),
                    ),
            );
        }
        let is_assistant = meta["role"] == "assistant";
        let turn_key = meta["id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map_or_else(|| n.to_string(), str::to_owned);
        let details_open = is_assistant && d.open_turn_details.contains(&turn_key);
        let details_label = if details_open {
            "Hide turn details"
        } else {
            "Turn details"
        };
        row.children(self.message_cards(i, meta["id"].as_str().unwrap_or_default(), cx))
            .child(self.research_controls(i, n, cx))
            .children(self.result_action(i, n, cx))
            .child(
                actions
                    .child(self.media_actions(i, n, cx))
                    .when(is_assistant, |v| {
                        v.child(
                            Button::new(("turn-details", n))
                                .small()
                                .ghost()
                                .icon(Glyph::Info)
                                .tooltip(details_label)
                                .accessibility_label(details_label)
                                .when(details_open, |b| b.text_color(rgb(hig::BLUE)))
                                .debug_selector(move || format!("turn-details-btn-{n}"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let open = &mut this.pages[i].open_turn_details;
                                    if !open.remove(&turn_key) {
                                        open.insert(turn_key.clone());
                                    }
                                    cx.notify();
                                })),
                        )
                    })
                    .when(m.author == "You", |v| {
                        v.opacity(0.)
                            .group_hover("chat-message", |v| v.opacity(1.))
                            .in_focus(|v| v.opacity(1.))
                    }),
            )
            .when(details_open, |v| {
                v.child(
                    div()
                        .debug_selector(move || format!("turn-details-panel-{n}"))
                        .w_full()
                        .max_w(px(self.hub.appearance.column()))
                        .pl(px(self.hub.appearance.diameter() + 10.))
                        .pt_1()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_0p5()
                                .px_3()
                                .py_2()
                                .rounded_lg()
                                .bg(rgb(SURFACE))
                                .border_1()
                                .border_color(rgb(BORDER))
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child(row::turn_summary(meta))
                                .child(row::turn_details(meta)),
                        ),
                )
            })
            .child(self.reply_controls(i, n, cx))
    }
    pub(super) fn edit_last(&mut self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        let d = &mut self.pages[i];
        if !d.options.files.is_empty()
            || !d.options.context_refs.is_empty()
            || !d.editor.read(cx).value().is_empty()
        {
            d.notice = Some("Clear the current draft before editing a message.".into());
        } else if let Some(m) = d.items.iter().rev().find(|m| m.role == "user") {
            d.editing = true;
            d.editor.update(cx, |s, cx| {
                s.set_value(m.body_md.clone(), w, cx);
                s.focus(w, cx);
            });
        }
        cx.notify();
    }
    pub(super) fn remove_queued(
        &mut self,
        i: usize,
        id: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(chat) = &self.pages[i].existing else {
            return;
        };
        self.request(
            Method::DELETE,
            format!("/api/v1/chats/{chat}/followups/{id}"),
            None,
            w,
            cx,
            move |this, result, w, cx| {
                if let Err(e) = result {
                    this.pages[i].notice = Some(e.into());
                }
                this.refresh_context(i, w, cx);
            },
        );
    }
    pub(super) fn rail(&self, i: usize, cx: &mut Context<Self>) -> Div {
        let d = &self.pages[i];
        let mut bar = div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .items_center()
            .px_6()
            .gap_1()
            .text_xs();
        if d.deleted {
            return bar;
        }
        if let Some(n) = &d.notice {
            bar = bar.child(
                Button::new("notice")
                    .small()
                    .ghost()
                    .label(n.clone())
                    .icon(IconName::Close)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.pages[i].notice = None;
                        cx.notify();
                    })),
            );
        }
        for (k, q) in d.followups.iter().enumerate() {
            let (Some(id), Some(body)) = (q["id"].as_str(), q["body"].as_str()) else {
                continue;
            };
            let id = id.to_owned();
            bar = bar.child(
                Button::new(("queued", k))
                    .small()
                    .label(format!(
                        "Queued · {}",
                        body.chars().take(60).collect::<String>()
                    ))
                    .icon(IconName::Close)
                    .tooltip("Remove follow-up")
                    .on_click(cx.listener(move |this, _, w, cx| this.remove_queued(i, &id, w, cx))),
            );
        }
        bar
    }
}

#[cfg(test)]
#[path = "transcript_tests.rs"]
mod tests;
