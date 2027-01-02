//! Keep live documents in the existing tab strip. Moving focus never clones
//! a draft, creates another stream, or rewrites either tab's Back history.
use super::*;
#[derive(Clone, Copy)]
pub(super) struct Split {
    pub active: usize,
    pub other: usize,
    pub vertical: bool,
    pub reversed: bool,
    pub zoom: bool,
}
impl Workspace {
    pub(super) fn split_pane(&mut self, vertical: bool, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(split) = &mut self.split {
            split.vertical = vertical;
            split.zoom = false;
        } else {
            let active = self.nav.current();
            let other = (1..self.nav.len())
                .map(|d| self.nav.page((self.nav.active() + d) % self.nav.len()))
                .find(|&i| i != active && !self.pages[i].deleted);
            let other = other.unwrap_or_else(|| {
                let first = self.nav.active();
                self.open_chat(w, cx);
                let page = self.nav.current();
                self.nav.select(first);
                page
            });
            self.split = Some(Split {
                active,
                other,
                vertical,
                reversed: false,
                zoom: false,
            });
            self.focus_document(w, cx);
        }
        cx.notify()
    }
    pub(super) fn sync_split(&mut self) {
        let Some(split) = &mut self.split else { return };
        let current = self.nav.current();
        if current == split.other {
            split.other = split.active;
            split.reversed ^= true;
        }
        split.active = current;
        if current == split.other
            || !(0..self.nav.len()).any(|i| self.nav.page(i) == split.other)
            || self.pages.get(split.other).is_none_or(|p| p.deleted)
        {
            self.split = None
        }
    }
    pub(super) fn switch_pane(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(split) = self.split
            && let Some(i) = (0..self.nav.len()).find(|&i| self.nav.page(i) == split.other)
        {
            self.nav.select(i);
            self.focus_document(w, cx);
        }
    }
    pub(super) fn secondary_pane(&self, split: Split, cx: &mut Context<Self>) -> Div {
        let i = split.other;
        let doc = &self.pages[i];
        let title = doc.page.title.clone();
        let contents = if let Some(r) = doc.route {
            self.hub_screen(r, cx).into_any_element()
        } else if i == SPACES {
            self.spaces_screen(true, cx).into_any_element()
        } else if i == NOTE && self.client.is_some() {
            self.knowledge_screen(cx).into_any_element()
        } else if i == NOTE {
            div()
                .p_4()
                .child(doc.editor.read(cx).value().to_string())
                .into_any_element()
        } else {
            self.history(i, cx).into_any_element()
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .when(!split.vertical, |e| e.border_l_1().border_r_1())
            .when(split.vertical, |e| e.border_t_1().border_b_1())
            .border_color(rgb(style::LINE))
            .child(
                div()
                    .h(px(38.))
                    .px_3()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_2()
                    .bg(rgb(SURFACE))
                    .child(div().flex_1().min_w_0().truncate().child(title))
                    .child(
                        Button::new("pane-focus")
                            .ghost()
                            .small()
                            .label("Focus")
                            .on_click(cx.listener(|s, _, w, cx| s.switch_pane(w, cx))),
                    )
                    .child(
                        Button::new("pane-close")
                            .ghost()
                            .small()
                            .icon(gpui_component::Icon::new(IconName::Close).size(px(13.)))
                            .tooltip("Close split pane")
                            .accessibility_label("Close split pane")
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.split = None;
                                cx.notify()
                            })),
                    ),
            )
            .child(
                div()
                    .id("other-pane")
                    .relative()
                    .flex()
                    .flex_col()
                    .min_h_0()
                    .flex_1()
                    .overflow_hidden()
                    .child(contents)
                    // First click establishes the correct tab before any command can run.
                    .child(
                        div()
                            .id("pane-activate")
                            .absolute()
                            .inset_0()
                            .occlude()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|s, _, w, cx| {
                                    cx.stop_propagation();
                                    s.switch_pane(w, cx)
                                }),
                            ),
                    ),
            )
    }
}
