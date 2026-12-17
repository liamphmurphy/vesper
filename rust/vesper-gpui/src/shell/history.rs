//! Variable-height transcript. Keep the scroll anchor on the document so
//! switching tabs doesn't throw away the reading position or measured heights.
use super::*;
use std::{cell::Cell, rc::Rc};

#[derive(Clone)]
pub(super) struct History {
    pub(super) state: ListState,
    jump: Rc<Cell<Option<usize>>>,
}

impl History {
    pub(super) fn new() -> Self {
        Self {
            state: ListState::new(0, ListAlignment::Top, px(420.)),
            jump: Rc::default(),
        }
    }
    pub(super) fn at_end(&self) -> bool {
        let n = self.state.item_count();
        n == 0
            || self.state.is_following_tail()
            || self
                .state
                .bounds_for_item(n - 1)
                .is_some_and(|last| last.bottom() <= self.state.viewport_bounds().bottom() + px(4.))
    }
    pub(super) fn scroll_to_bottom(&self) {
        self.jump.set(None);
        self.state.set_follow_mode(FollowMode::Tail);
    }
    pub(super) fn scroll_to_top_of_item(&self, row: usize) {
        // A search hit or a prepended page may not have been laid out yet.
        self.jump.set(Some(row));
    }
    pub(super) fn invalidate(&self) {
        self.state.remeasure_items(0..self.state.item_count());
    }
    fn sync(&self, count: usize) {
        let old = self.state.item_count();
        if old == 0 && count > 0 {
            self.state.reset(count);
        } else if old != count {
            let keep = old.min(count);
            self.state.splice(keep..old, count - keep);
            // The former trailing row may have had reply actions or a streamed body.
            if keep > 0 {
                self.state.remeasure_items(keep - 1..keep)
            }
        }
        if let Some(ix) = self.jump.take() {
            self.state.scroll_to(ListOffset {
                item_ix: ix,
                offset_in_item: px(0.),
            });
        }
    }
}

impl Workspace {
    pub(super) fn history(&self, index: usize, cx: &Context<Self>) -> impl IntoElement + use<> {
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
                session.partial.is_some()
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
                div()
                    .w_full()
                    .px(px(if tight { 20. } else { 32. }))
                    .when(ix == 0, |row| row.pt(px(if tight { 27. } else { 46. })))
                    .when(ix + 1 == count, |row| row.pb_4())
                    .child(content)
                    .into_any_element()
            })
        })
        .size_full();
        div()
            .id(("transcript", index))
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .child(rows)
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
            && (live.partial.is_some()
                || (live.busy && !tab.pending_send() && tab.activity.has_steps()))
        {
            if ix == 0 {
                let speaker = tab.speaker(self.account.demo);
                let author = live
                    .proposal
                    .as_ref()
                    .map_or(speaker.as_str(), |p| p.name.as_str());
                let (log, text) =
                    self.live_log(index, live.partial.as_deref().unwrap_or_default(), cx);
                return row::message(
                    tab.page.messages.len(),
                    author,
                    text,
                    true,
                    &tab.extra,
                    self.hub.appearance,
                    log,
                )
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
                .child(app.view.clone())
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
        for _ in 0..32 {
            visual.simulate_event(wheel(-60.));
        }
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
}
