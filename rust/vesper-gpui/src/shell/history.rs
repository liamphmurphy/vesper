//! Variable-height transcript. Keep the scroll anchor on the document so
//! switching tabs doesn't throw away the reading position or measured heights.
use super::*;
use std::{cell::Cell, rc::Rc};

#[derive(Clone)]
pub(super) struct History {
    pub(super) state: ListState,
    jump: Rc<Cell<Option<ListOffset>>>,
    prepended: Rc<Cell<Option<(usize, bool, bool)>>>,
}

impl History {
    pub(super) fn new() -> Self {
        Self {
            state: ListState::new(0, ListAlignment::Top, px(420.)),
            jump: Rc::default(),
            prepended: Rc::default(),
        }
    }
    pub(super) fn at_end(&self) -> bool {
        let n = self.state.item_count();
        if self.jump.get().is_some() {
            return false;
        }
        n == 0
            || self.state.is_following_tail()
            || self.state.bounds_for_item(n - 1).is_some_and(|last| {
                last.bottom() <= self.state.viewport_bounds().bottom() + px(0.5)
            })
    }
    pub(super) fn scroll_to_bottom(&self) {
        self.jump.set(None);
        self.state.set_follow_mode(FollowMode::Tail);
    }
    pub(super) fn scroll_to_top_of_item(&self, row: usize) {
        // A search hit or a prepended page may not have been laid out yet.
        self.jump.set(Some(ListOffset {
            item_ix: row,
            offset_in_item: px(0.),
        }));
    }

    // Capture the actual reading position when the request completes. A reader
    // may have scrolled away from the load button while the page was in flight.
    pub(super) fn prepend_with_more(&self, inserted: usize, old_more: bool, more: bool) {
        let mut top = self.state.logical_scroll_top();
        self.prepended.set(Some((inserted, old_more, more)));
        let first = inserted + usize::from(more);
        if top.item_ix > 0 && self.state.is_following_tail() {
            return;
        }
        if first == 0 && top.item_ix == 0 {
            top.offset_in_item = px(0.);
        } else if old_more && top.item_ix == 0 {
            // The old load button was visible. Keep the first message at its
            // previous screen y, leaving the new history just above it.
            top.item_ix = first;
            top.offset_in_item -= self
                .state
                .bounds_for_item(0)
                .map_or(px(0.), |b| b.size.height);
        } else {
            top.item_ix += first;
            top.item_ix -= usize::from(old_more); // old load button
        }
        self.jump.set(Some(top));
    }
    pub(super) fn invalidate(&self) {
        self.state.remeasure_items(0..self.state.item_count());
    }
    fn sync(&self, count: usize) {
        let old = self.state.item_count();
        if let Some((inserted, old_more, new_more)) = self.prepended.take()
            && old > 0
            && count == old + inserted + usize::from(new_more) - usize::from(old_more)
        {
            self.state
                .splice(0..usize::from(old_more), inserted + usize::from(new_more));
        } else if old == 0 && count > 0 {
            self.state.reset(count);
        } else if old != count {
            let keep = old.min(count);
            self.state.splice(keep..old, count - keep);
            // The former trailing row may have had reply actions or a streamed body.
            if keep > 0 {
                self.state.remeasure_items(keep - 1..keep)
            }
        }
        if let Some(top) = self.jump.take() {
            self.state.scroll_to(top);
        }
    }
}

impl Workspace {
    pub(super) fn history(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        if self.log_open(index) {
            return self.orbit_panel(index, cx).flex_1().into_any_element();
        }
        self.transcript_list(index, cx).into_any_element()
    }

    pub(super) fn transcript_list(&self, index: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let d = &self.pages[index];
        let messages = d.page.messages.len();
        let first = usize::from(d.more);
        let mut count = first
            + messages
            + d.card_count()
            + usize::from(d.outgoing.as_ref().is_some_and(|o| !o.accepted()));
        if d.deleted {
            count += 1;
        }
        if let Some(session) = &d.session {
            count += usize::from(
                d.stopped()
                    || session.partial.is_some()
                    || d.interruptions.steer.is_some()
                    || d.orbit_visible()
                    || (session.busy && !d.pending_send() && d.activity.has_steps()),
            );
        }
        #[cfg(target_os = "macos")]
        if index == 0 && self.embed.is_some() {
            count += 1;
        }
        d.scroll.sync(count);
        let owner = cx.entity();
        let rows = list(d.scroll.state.clone(), move |ix, w, cx| {
            let tight = w.viewport_size().width <= px(1250.);
            owner.update(cx, |ws, cx| {
                let content = ws.history_item(index, ix, cx);
                let personal = ws.personal_chat_view(index);
                let content = if personal {
                    div()
                        .w_full()
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .max_w(px(ws.chat_column(index)))
                                .child(content),
                        )
                        .into_any_element()
                } else {
                    content
                };
                div()
                    .w_full()
                    .px(px(if personal {
                        24.
                    } else if tight {
                        20.
                    } else {
                        32.
                    }))
                    .when(ix == 0, |row| {
                        row.pt(px(if personal {
                            24.
                        } else if tight {
                            27.
                        } else {
                            46.
                        }))
                    })
                    .when(ix + 1 == count && !personal, |row| row.pb_4())
                    .child(content)
                    .into_any_element()
            })
        })
        .size_full();
        div()
            .id(("transcript", index))
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .relative()
            .overflow_hidden()
            .child(div().flex_1().min_h_0().child(rows))
            .when(
                self.personal_chat_view(index)
                    && d.existing.is_some()
                    && !d.deleted
                    && d.resume_reply.is_some()
                    && d.scroll.at_end()
                    && messages > 0,
                |v| {
                    v.child(
                        div()
                            .flex_none()
                            .flex()
                            .py_1()
                            .justify_center()
                            .items_center()
                            .gap_1()
                            .child(
                                Button::new(("resume", index))
                                    .small()
                                    .debug_selector(|| "chat-resume".into())
                                    .rounded(px(16.))
                                    .icon(IconName::ArrowUp)
                                    .label("Read from start of reply")
                                    .on_click(cx.listener(move |ws, _, _, cx| {
                                        let d = &mut ws.pages[index];
                                        if let Some(id) = d.resume_reply.take()
                                            && let Some(row) =
                                                d.items.iter().position(|m| m.id == id)
                                        {
                                            d.scroll
                                                .scroll_to_top_of_item(row + usize::from(d.more));
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new(("dismiss-resume", index))
                                    .small()
                                    .ghost()
                                    .icon(IconName::Close)
                                    .accessibility_label("Dismiss return to reply")
                                    .tooltip("Dismiss")
                                    .on_click(cx.listener(move |ws, _, _, cx| {
                                        ws.pages[index].resume_reply = None;
                                        cx.notify();
                                    })),
                            ),
                    )
                },
            )
            .when(
                d.existing.is_some() && !d.deleted && count > 0 && !d.scroll.at_end(),
                |v| {
                    v.child(
                        div()
                            .flex_none()
                            .py_1()
                            .w_full()
                            .flex()
                            .justify_center()
                            .child(
                                Button::new(("latest", index))
                                    .debug_selector(|| "chat-latest".into())
                                    .small()
                                    .rounded(px(16.))
                                    .shadow_sm()
                                    .bg(rgb(SURFACE))
                                    .border_1()
                                    .border_color(rgb(BORDER))
                                    .icon(IconName::ArrowDown)
                                    .label("Latest")
                                    .tooltip("Jump to the latest reply")
                                    .on_click(cx.listener(move |ws, _, w, cx| {
                                        ws.pages[index].resume_reply = None;
                                        ws.pages[index].scroll.scroll_to_bottom();
                                        ws.mark_read(index, w, cx);
                                        cx.notify();
                                    })),
                            ),
                    )
                },
            )
    }
    fn history_item(&self, index: usize, mut ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let tab = &self.pages[index];
        if tab.more {
            if ix == 0 {
                return Button::new("older")
                    .ghost()
                    .label("Load earlier messages")
                    .disabled(tab.loading_more)
                    .on_click(cx.listener(move |this, _, w, cx| this.older(index, w, cx)))
                    .into_any_element();
            }
            ix -= 1;
        }
        if tab.deleted {
            if ix == 0 {
                return div()
                    .child("This conversation has been deleted.")
                    .into_any_element();
            }
            ix -= 1;
        }
        if let Some(o) = &tab.outgoing {
            let slot = tab
                .page
                .messages
                .len()
                .saturating_sub(usize::from(o.accepted()));
            if ix == slot {
                return self.outgoing_row(index, o, cx).into_any_element();
            }
            if ix > slot && !o.accepted() {
                ix -= 1;
            }
        }
        if let Some(m) = tab.page.messages.get(ix) {
            return self.message_row(index, ix, m, cx).into_any_element();
        }
        ix -= tab.page.messages.len();
        if let Some(live) = &tab.session
            && (tab.stopped()
                || live.partial.is_some()
                || tab.interruptions.steer.is_some()
                || tab.orbit_visible()
                || (live.busy && !tab.pending_send() && tab.activity.has_steps()))
        {
            if ix == 0 {
                let speaker = tab.speaker(self.account.demo);
                let author = live
                    .proposal
                    .as_ref()
                    .map_or(speaker.as_str(), |p| p.name.as_str());
                let (log, text) = if tab.stopped() {
                    (div(), tab.stopped_text().unwrap_or_default())
                } else {
                    (
                        div()
                            .child(self.draft_chips(index))
                            .child(self.live_cards(index, cx)),
                        live.partial.as_deref().unwrap_or_default(),
                    )
                };
                let active = tab.orbit_visible();
                let body = row::message(
                    tab.page.messages.len(),
                    author,
                    text,
                    Some(rich::Live {
                        timing: live.timing.clone(),
                        cards: live.live_cards.clone(),
                        display: live.display(tab.existing.as_deref(), text),
                        writing: active && !tab.activity.tool_running(),
                        still: self.hub.appearance.still || cx.reduce_motion(),
                        has_header: active,
                    }),
                    &tab.extra,
                    self.hub.appearance,
                    row::MessageChrome {
                        log: log
                            .child(self.reply_status(index, cx))
                            .child(self.recovery(index, cx)),
                        details: None,
                        fade: false,
                        personal: self.personal_chat_view(index),
                        settling: None,
                    },
                );
                let probe = live.live_cards.clone();
                if !active && let Some(cards) = &probe {
                    cards.read(cx).forget_header();
                }
                // Paint the sticky header after the body so it also owns hit testing.
                return div()
                    .w_full()
                    .flex()
                    .flex_col_reverse()
                    .relative()
                    .child(body)
                    .when(active, |v| v.child(self.orbit_header(index, cx)))
                    .children(probe.filter(|_| active).map(|cards| {
                        canvas(
                            move |bounds, _, cx| {
                                cards.read(cx).measure_header(Some(bounds.origin.y), None)
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0()
                    }))
                    .into_any_element();
            }
            ix -= 1;
        }
        if ix < tab.card_count() {
            return self.proposal_card(index, ix, None, cx);
        }
        #[cfg(target_os = "macos")]
        if index == 0
            && let Some(app) = &self.embed
        {
            return div()
                .mb_4()
                .w_full()
                .h(px(280.))
                .when(!self.native_covered(), |d| d.child(app.view.clone()))
                .into_any_element();
        }
        div().into_any_element()
    }
}

#[cfg(all(test, feature = "snapshots"))]
mod tests {
    use super::*;
    use gpui_component::Root;

    #[gpui::test]
    fn long_history_measures_near_the_viewport_and_respects_manual_scroll(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let mut workspace = None;
        let handle = cx.open_window(size(px(960.), px(700.)), |w, cx| {
            let view = cx.new(|cx| {
                let mut ws = Workspace::new(w, cx);
                let d = &mut ws.pages[0];
                d.existing = Some("chat".into());
                d.page.messages.clear();
                for i in 0..500 {
                    d.page.post(&format!(
                        "Row {i}{}",
                        if i % 3 == 0 {
                            "\n\nA second paragraph."
                        } else {
                            ""
                        }
                    ));
                }
                d.scroll.scroll_to_bottom();
                ws
            });
            workspace = Some(view.clone());
            Root::new(view, w, cx)
        });
        let view = workspace.unwrap();
        let mut visual = VisualTestContext::from_window(handle.into(), cx);
        visual.run_until_parked();
        let scroll = cx.read(|cx| view.read(cx).pages[0].scroll.clone());
        assert_eq!(scroll.state.item_count(), 500);
        assert!(visual.debug_bounds("body-499").is_some());
        assert!(visual.debug_bounds("body-0").is_none());
        assert!(scroll.state.bounds_for_item(250).is_none());
        let wheel = |dy: f32| ScrollEvent {
            position: point(px(520.), px(315.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
            ..Default::default()
        };
        for _ in 0..25 {
            visual.simulate_event(wheel(60.));
        }
        assert!(!scroll.at_end());
        let anchor = scroll.state.logical_scroll_top();
        assert!(anchor.item_ix < 490);
        for tab in [1, 0] {
            visual.update(|w, cx| {
                view.update(cx, |ws, cx| {
                    ws.nav.select(tab);
                    ws.focus_document(w, cx);
                })
            });
            visual.run_until_parked();
        }
        assert_eq!(scroll.state.logical_scroll_top(), anchor);
        visual.update(|_, cx| {
            view.update(cx, |ws, cx| {
                ws.pages[0].page.post("An incoming message");
                cx.notify();
            })
        });
        visual.run_until_parked();
        assert_eq!(scroll.state.logical_scroll_top(), anchor);
        let latest = visual.debug_bounds("chat-latest").unwrap();
        assert!(latest.bottom() <= visual.debug_bounds("composer").unwrap().top());
        visual.simulate_click(latest.center(), Modifiers::default());
        visual.run_until_parked();
        assert!(visual.debug_bounds("chat-latest").is_none());
        assert!(scroll.at_end());
        assert!(visual.debug_bounds("body-500").is_some());
        visual.update(|w, _| {
            scroll.scroll_to_top_of_item(250);
            w.refresh()
        });
        visual.run_until_parked();
        assert_eq!(scroll.state.logical_scroll_top().item_ix, 250);
        assert!(visual.debug_bounds("body-250").is_some());
        assert!(!scroll.at_end());
        // Search can target an item that didn't exist until pagination finished.
        visual.update(|_, cx| {
            view.update(cx, |ws, cx| {
                let d = &mut ws.pages[0];
                let mut older = Page::chat("Older messages");
                for _ in 0..50 {
                    older.post("Earlier message");
                }
                older.messages.append(&mut d.page.messages);
                d.page.messages = older.messages;
                d.scroll.invalidate();
                d.scroll.scroll_to_top_of_item(530);
                cx.notify();
            })
        });
        visual.run_until_parked();
        assert_eq!(scroll.state.logical_scroll_top().item_ix, 530);
        assert!(visual.debug_bounds("body-530").is_some());
    }

    #[gpui::test]
    fn older_messages_keep_the_visible_text_at_its_screen_position(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let mut workspace = None;
        let handle = cx.open_window(size(px(980.), px(720.)), |w, cx| {
            let view = cx.new(|cx| {
                let mut ws = Workspace::new(w, cx);
                let d = &mut ws.pages[0];
                d.more = true;
                d.page.messages.clear();
                for _ in 0..40 {
                    d.page.post("Visible message");
                }
                ws
            });
            workspace = Some(view.clone());
            Root::new(view, w, cx)
        });
        let view = workspace.unwrap();
        let mut ui = VisualTestContext::from_window(handle.into(), cx);
        ui.run_until_parked();
        let scroll = ui.read(|cx| view.read(cx).pages[0].scroll.clone());
        for (item_ix, more, old, new) in [
            (0, true, "body-0", "body-10"),
            (14, false, "body-14", "body-24"),
        ] {
            ui.update(|w, _| {
                scroll.state.scroll_to(ListOffset {
                    item_ix,
                    offset_in_item: px(19.),
                });
                w.refresh();
            });
            ui.run_until_parked();
            let before = ui.debug_bounds(old).unwrap();
            ui.update(|_, cx| {
                view.update(cx, |ws, cx| {
                    let d = &mut ws.pages[0];
                    let mut older = Page::chat("history");
                    older.messages.clear();
                    for _ in 0..10 {
                        older.post("Earlier message");
                    }
                    d.scroll
                        .prepend_with_more(older.messages.len(), d.more, more);
                    d.more = more;
                    older.messages.append(&mut d.page.messages);
                    d.page.messages = older.messages;
                    d.scroll.invalidate();
                    cx.notify();
                })
            });
            ui.run_until_parked();
            let after = ui.debug_bounds(new).unwrap();
            assert_eq!(before.top(), after.top());
        }
    }

    #[gpui::test]
    fn scrolling_up_into_large_markdown_message_does_not_jump(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let large = (0..180)
            .map(|i| {
                format!("Paragraph {i}: some detailed explanation about the release plan.\n\n")
            })
            .collect::<String>();
        assert!(large.len() > 4096);
        let mut workspace = None;
        let handle = cx.open_window(size(px(960.), px(700.)), |w, cx| {
            let view = cx.new(|cx| {
                let mut ws = Workspace::new(w, cx);
                let d = &mut ws.pages[0];
                d.existing = Some("chat".into());
                d.page.messages.clear();
                for i in 0..30 {
                    if i == 10 {
                        d.page.post(&large);
                    } else {
                        d.page
                            .post(&format!("Short message {i}\n\nLine two of {i}."));
                    }
                }
                d.scroll.scroll_to_bottom();
                ws
            });
            workspace = Some(view.clone());
            Root::new(view, w, cx)
        });
        let view = workspace.unwrap();
        let mut ui = VisualTestContext::from_window(handle.into(), cx);
        ui.run_until_parked();
        let scroll = ui.read(|cx| view.read(cx).pages[0].scroll.clone());
        let wheel = |dy: f32| ScrollEvent {
            position: point(px(520.), px(315.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
            ..Default::default()
        };
        let mut prev_b11 = scroll.state.bounds_for_item(11).map(|b| b.top());
        let mut jumped = false;
        for step in 0..35 {
            ui.simulate_event(wheel(45.));
            ui.update(|w, cx| {
                w.refresh();
                w.draw(cx).clear(cx);
            });
            let b10 = scroll.state.bounds_for_item(10);
            let b11 = scroll.state.bounds_for_item(11).map(|b| b.top());
            if let (Some(p), Some(n)) = (prev_b11, b11)
                && (n - p - px(45.)).abs() > px(1.)
            {
                jumped = true;
            }
            assert!(
                b10.is_none_or(|b| b.size.height > px(500.)),
                "step {step}: large msg measured as stub height: {b10:?}"
            );
            prev_b11 = b11;
        }
        let b10_after = scroll.state.bounds_for_item(10);
        assert!(!jumped, "unexpected jump while scrolling up");
        assert!(
            b10_after.is_some_and(|b| b.size.height > px(500.)),
            "large msg height after scroll: {b10_after:?}"
        );
    }

    #[gpui::test]
    fn nested_scroll_contains_overflowing_subview_and_bubbles_short_subview(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_component::init);
        struct Harness {
            list: ListState,
            overflow_scroll: ScrollHandle,
            short_scroll: ScrollHandle,
        }
        impl Render for Harness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let list_state = self.list.clone();
                let overflow_scroll = self.overflow_scroll.clone();
                let short_scroll = self.short_scroll.clone();
                div().size_full().child(
                    list(list_state, move |ix, _, _| {
                        if ix == 0 {
                            return div()
                                .w_full()
                                .p_2()
                                .child(style::stop_scroll_bleed(
                                    div()
                                        .id("overflow-child")
                                        .debug_selector(|| "overflow-child".into())
                                        .track_scroll(&overflow_scroll)
                                        .h(px(120.))
                                        .overflow_y_scroll()
                                        .child(div().h(px(600.)).w_full()),
                                    &overflow_scroll,
                                ))
                                .into_any_element();
                        }
                        if ix == 1 {
                            return div()
                                .w_full()
                                .p_2()
                                .child(style::stop_scroll_bleed(
                                    div()
                                        .id("short-child")
                                        .debug_selector(|| "short-child".into())
                                        .track_scroll(&short_scroll)
                                        .max_h(px(120.))
                                        .overflow_y_scroll()
                                        .child(div().h(px(40.)).w_full()),
                                    &short_scroll,
                                ))
                                .into_any_element();
                        }
                        div().w_full().h(px(100.)).into_any_element()
                    })
                    .size_full(),
                )
            }
        }
        let state = ListState::new(20, ListAlignment::Top, px(200.));
        let overflow_scroll = ScrollHandle::new();
        let short_scroll = ScrollHandle::new();
        let handle = cx.open_window(size(px(400.), px(400.)), |w, cx| {
            let view = cx.new(|_| Harness {
                list: state.clone(),
                overflow_scroll: overflow_scroll.clone(),
                short_scroll: short_scroll.clone(),
            });
            Root::new(view, w, cx)
        });
        let mut ui = VisualTestContext::from_window(handle.into(), cx);
        ui.run_until_parked();
        let overflow_box = ui.debug_bounds("overflow-child").unwrap();
        let short_box = ui.debug_bounds("short-child").unwrap();
        let before_list = state.logical_scroll_top();
        ui.simulate_event(ScrollEvent {
            position: overflow_box.center(),
            delta: ScrollDelta::Pixels(point(px(0.), px(-80.))),
            ..Default::default()
        });
        ui.run_until_parked();
        assert_eq!(
            state.logical_scroll_top(),
            before_list,
            "outer chat list must not scroll when scrolling an overflowing subview"
        );
        assert!(
            overflow_scroll.offset().y < px(0.),
            "overflowing subview should scroll itself"
        );
        ui.simulate_event(ScrollEvent {
            position: short_box.center(),
            delta: ScrollDelta::Pixels(point(px(0.), px(-80.))),
            ..Default::default()
        });
        ui.run_until_parked();
        assert_ne!(
            state.logical_scroll_top(),
            before_list,
            "non-overflowing subview should let scroll bubble to the chat list"
        );
    }
}
