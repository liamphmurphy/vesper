use super::*;
use gpui_component::Icon;
use gpui_kit_assets::IconName as Glyph;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Area {
    Home,
    Chats,
    Spaces,
    Knowledge,
    Saved,
}

const SECTIONS: [(Area, &str, Glyph); 5] = [
    (Area::Home, "Home", Glyph::House),
    (Area::Chats, "Chats", Glyph::MessageSquare),
    (Area::Spaces, "Spaces", Glyph::Layers),
    (Area::Knowledge, "Knowledge", Glyph::BookOpen),
    (Area::Saved, "Saved pages", Glyph::Images),
];

impl Workspace {
    pub(super) fn space(&self) -> &'static str {
        if self.client.is_some() {
            "Desktop Lab"
        } else {
            "Vesper"
        }
    }

    fn results(&self, cx: &App) -> Vec<usize> {
        let query = self.search.read(cx).value().trim().to_lowercase();
        let mut results = (0..self.pages.len())
            .filter(|&index| {
                let page = &self.pages[index];
                let relevant = self.searching
                    || match self.area {
                        Area::Chats | Area::Spaces => index != NOTE,
                        Area::Knowledge => index == NOTE,
                        Area::Saved => page.saved,
                        Area::Home => true,
                    };
                relevant
                    && (page.page.title.to_lowercase().contains(&query)
                        || (self.area == Area::Spaces
                            && !self.searching
                            && self.space().to_lowercase().contains(&query)))
            })
            .collect::<Vec<_>>();
        results.reverse();
        results
    }

    pub(super) fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let buttons = SECTIONS.into_iter().map(|(area, label, icon)| {
            let selected = !self.searching && self.area == area;
            Button::new(label)
                .ghost()
                .small()
                .icon(Icon::new(icon).size(px(16.)))
                .accessibility_label(label)
                .tooltip(label)
                .when(selected, |v| v.bg(rgb(0x192d46)).text_color(rgb(0x4197ff)))
                .on_click(cx.listener(move |this, _, w, cx| {
                    this.area = area;
                    this.searching = false;
                    this.search.update(cx, |s, cx| s.set_value("", w, cx));
                    if area == Area::Knowledge {
                        this.navigate(NOTE, w, cx);
                    }
                    cx.notify();
                }))
        });
        let title = if self.searching {
            "Search"
        } else {
            SECTIONS.iter().find(|s| s.0 == self.area).unwrap().1
        };
        let results = self.results(cx);
        let spaces = self.area == Area::Spaces && !self.searching;
        let chats = matches!(self.area, Area::Chats | Area::Spaces) && !self.searching;
        let section = |title| {
            div()
                .mt_4()
                .mb_1()
                .px_1()
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(MUTED))
                .child(title)
        };
        div()
            .flex()
            .flex_col()
            .w(px(toolbar::SIDEBAR))
            .flex_shrink_0()
            .bg(rgb(SIDE))
            .border_r_1()
            .border_color(rgb(0x262626))
            .p_3()
            .gap_1()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .children(buttons),
            )
            .child(
                div()
                    .mt_1()
                    .mb_1()
                    .text_size(px(20.))
                    .font_weight(FontWeight::BOLD)
                    .child(title),
            )
            .child(
                div()
                    .on_key_down(cx.listener(|this, e: &KeyDownEvent, w, cx| {
                        match e.keystroke.key.as_str() {
                            "enter" => {
                                if let Some(index) = this.results(cx).first() {
                                    this.searching = false;
                                    this.navigate(*index, w, cx);
                                }
                            }
                            "escape" => {
                                this.searching = false;
                                this.search.update(cx, |s, cx| s.set_value("", w, cx));
                                this.focus_document(w, cx);
                            }
                            _ => return,
                        }
                        cx.stop_propagation();
                    }))
                    .child(Input::new(&self.search).small().aria_label("Find a page")),
            )
            .child(
                div()
                    .id("sidebar")
                    .tab_group()
                    .flex_1()
                    .overflow_y_scroll()
                    .when(self.history_failed && chats, |v| {
                        v.child(
                            div()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child("Could not load recent chats"),
                        )
                    })
                    .when(spaces, |v| {
                        v.child(section("Your spaces"))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .px_1()
                                    .h(px(30.))
                                    .child(
                                        div()
                                            .size(px(22.))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .rounded_full()
                                            .bg(rgb(0x589efa))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(if self.client.is_some() { "D" } else { "V" }),
                                    )
                                    .child(div().flex_1().child(self.space()))
                                    .child(
                                        div()
                                            .text_color(rgb(MUTED))
                                            .child((self.pages.len() - 1).to_string()),
                                    ),
                            )
                            .child(section("Recent chats"))
                    })
                    .when(results.is_empty(), |v| {
                        v.child(
                            div()
                                .mt_3()
                                .text_color(rgb(MUTED))
                                .child("No matching pages"),
                        )
                    })
                    .children(results.into_iter().map(|i| self.sidebar_item(i, cx)))
                    .when(chats, |v| {
                        v.child(
                            Button::new("new-chat")
                                .icon(IconName::Plus)
                                .small()
                                .ghost()
                                .label("New chat")
                                .on_click(cx.listener(|this, _, w, cx| this.open_chat(w, cx))),
                        )
                    }),
            )
    }
}
