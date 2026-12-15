use super::*;
use gpui_component::Icon;
use gpui_kit_assets::IconName as Glyph;

#[derive(Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) enum Area {
    Home,
    Chats,
    Spaces,
    Knowledge,
    Saved,
    Library,
}

const SECTIONS: [(Area, &str, Glyph); 5] = [
    (Area::Home, "Home", Glyph::House),
    (Area::Chats, "Chats", Glyph::MessageSquare),
    (Area::Spaces, "Spaces", Glyph::Layers),
    (Area::Knowledge, "Knowledge", Glyph::BookOpen),
    (Area::Library, "Library", Glyph::Images),
];

impl Workspace {
    pub(super) fn space(&self, index: usize) -> String {
        let doc = &self.pages[index];
        if let Some(id) = &doc.space_id {
            return self
                .spaces
                .iter()
                .find(|s| &s.id == id)
                .map(|s| s.name.clone())
                .unwrap_or_else(|| "Space".into());
        }
        if index == 0 && doc.session.is_none() {
            "Vesper".into()
        } else {
            "Chats".into()
        }
    }

    fn results(&self, cx: &App) -> Vec<usize> {
        let query = self.search.read(cx).value().trim().to_lowercase();
        let mut results = (0..self.pages.len())
            .filter(|&index| {
                let page = &self.pages[index];
                let relevant = self.searching
                    || match self.area {
                        Area::Chats | Area::Spaces => !matches!(index, NOTE | SPACES),
                        Area::Knowledge => index == NOTE,
                        Area::Saved => page.saved,
                        Area::Home | Area::Library => true,
                    };
                relevant
                    && (page.route.is_none() || self.searching || self.area == Area::Saved)
                    && !(self.client.is_some()
                        && page.route.is_none()
                        && !matches!(index, NOTE | SPACES)
                        && page.session.is_none()
                        && page.existing.is_none())
                    && !self.is_inline_draft(index)
                    && !page.deleted
                    && page.archived
                        == (self.archive_view && self.area == Area::Chats && !self.searching)
                    && (page.page.title.to_lowercase().contains(&query)
                        || (self.area == Area::Spaces
                            && !self.searching
                            && self.space(index).to_lowercase().contains(&query)))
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
                    this.archive_view = false;
                    this.searching = false;
                    this.search.update(cx, |s, cx| {
                        s.set_value("", w, cx);
                        s.set_placeholder(
                            if area == Area::Spaces {
                                "Search spaces"
                            } else {
                                "Find a page"
                            },
                            w,
                            cx,
                        );
                    });
                    if area == Area::Home {
                        this.show_route(Route::Home, w, cx);
                    }
                    if area == Area::Library {
                        this.show_route(Route::Library, w, cx);
                    }
                    if area == Area::Spaces {
                        this.show_spaces(None, w, cx);
                    }
                    if area == Area::Knowledge {
                        this.navigate(NOTE, w, cx);
                    }
                    cx.notify();
                }))
        });
        let title = if self.searching {
            "Search"
        } else {
            SECTIONS
                .iter()
                .find(|s| s.0 == self.area)
                .map_or("Saved pages", |s| s.1)
        };
        let results = self.results(cx);
        let spaces = self.area == Area::Spaces && !self.searching;
        let history = self.area == Area::Chats && !self.searching;
        let chats = history || spaces;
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
        let sidebar = div()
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
            );
        if !self.searching && matches!(self.area, Area::Home | Area::Library) {
            return sidebar.child(self.hub_sidebar(cx));
        }
        if self.area == Area::Knowledge && self.client.is_some() && !self.searching {
            return sidebar.child(self.knowledge_explorer(cx));
        }
        sidebar
            .child(
                div()
                    .debug_selector(|| "sidebar-heading".into())
                    .mt_1()
                    .mb_1()
                    .text_size(px(20.))
                    .font_weight(FontWeight::BOLD)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(title)
                    .when(history, |v| {
                        v.child(
                            tool("New chat", Icon::new(Glyph::SquarePen).size(px(16.)))
                                .debug_selector(|| "sidebar-compose".into())
                                .w(px(30.))
                                .h(px(28.))
                                .text_color(rgb(0x4197ff))
                                .on_click(cx.listener(|this, _, w, cx| this.open_chat(w, cx))),
                        )
                    })
                    .when(spaces, |v| {
                        v.child(tool("New space", IconName::Plus).on_click(cx.listener(
                            |this, _, w, cx| {
                                if this.client.is_some() {
                                    this.create_space(w, cx);
                                } else {
                                    this.account.showing = true;
                                    this.account.url.update(cx, |s, cx| s.focus(w, cx));
                                    cx.notify();
                                }
                            },
                        )))
                    }),
            )
            .child(
                div()
                    .on_key_down(cx.listener(|this, e: &KeyDownEvent, w, cx| {
                        match e.keystroke.key.as_str() {
                            "enter" => {
                                if let Some(index) = this.results(cx).first() {
                                    this.searching = false;
                                    this.navigate(*index, w, cx);
                                } else if this.searching || this.area == Area::Chats {
                                    this.search_messages(w, cx);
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
                    .when(self.searching || self.area == Area::Chats, |v| {
                        v.child(self.message_search(cx))
                    })
                    .when(self.history_failed && chats, |v| {
                        v.child(
                            div()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child("Could not load recent chats"),
                        )
                    })
                    .when(spaces, |v| {
                        v.child(
                            Button::new("all-spaces")
                                .justify_start()
                                .small()
                                .ghost()
                                .icon(gpui_component::Icon::new(Glyph::LayoutGrid))
                                .label("All spaces")
                                .on_click(
                                    cx.listener(|this, _, w, cx| this.show_spaces(None, w, cx)),
                                ),
                        )
                        .child(section("Your spaces"))
                        .children(self.spaces.iter().enumerate().map(|(i, space)| {
                            let id = space.id.clone();
                            let count = self
                                .pages
                                .iter()
                                .enumerate()
                                .filter(|(index, p)| {
                                    p.space_id.as_ref() == Some(&id)
                                        && !p.archived
                                        && !p.deleted
                                        && !self.is_inline_draft(*index)
                                })
                                .count();
                            div()
                                .id(("space", i))
                                .flex()
                                .cursor_pointer()
                                .rounded_md()
                                .hover(|v| v.bg(rgb(BORDER)))
                                .gap_2()
                                .items_center()
                                .px_1()
                                .h(px(30.))
                                .tab_index(0)
                                .role(Role::Button)
                                .aria_label(space.name.clone())
                                .child(
                                    div()
                                        .size(px(22.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded_full()
                                        .bg(rgb(0x589efa))
                                        .child(space.name.chars().take(1).collect::<String>()),
                                )
                                .child(div().flex_1().truncate().child(space.name.clone()))
                                .child(div().text_color(rgb(MUTED)).child(count.to_string()))
                                .on_click(cx.listener(move |this, _, w, cx| {
                                    this.show_spaces(Some(id.clone()), w, cx)
                                }))
                        }))
                        .child(section("Recent chats"))
                    })
                    .when(history && self.client.is_some(), |v| {
                        v.child(
                            Button::new("toggle-archive")
                                .small()
                                .ghost()
                                .label(if self.archive_view {
                                    "‹ Recent chats"
                                } else {
                                    "Archived chats"
                                })
                                .on_click(cx.listener(|this, _, w, cx| {
                                    this.archive_view = !this.archive_view;
                                    if this.archive_view {
                                        this.load_archived(0, w, cx);
                                    }
                                    cx.notify();
                                })),
                        )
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
                    .when(
                        self.archive_view && self.area == Area::Chats && self.archive_offset > 0,
                        |v| {
                            v.child(
                                Button::new("older-archive")
                                    .small()
                                    .ghost()
                                    .label("Older archived chats")
                                    .disabled(self.paging)
                                    .on_click(cx.listener(|this, _, w, cx| {
                                        this.load_archived(this.archive_offset, w, cx)
                                    })),
                            )
                        },
                    )
                    .when(chats && !self.archive_view && self.offset > 0, |v| {
                        v.child(
                            Button::new("more-chats")
                                .small()
                                .ghost()
                                .label("Older chats")
                                .disabled(self.paging)
                                .on_click(cx.listener(|this, _, w, cx| this.more_chats(w, cx))),
                        )
                    }),
            )
            .when(
                self.client.is_none()
                    && self.desktop.login.is_none()
                    && self.pages[0].session.is_none(),
                |v| {
                    v.child(
                        Button::new("connect")
                            .small()
                            .ghost()
                            .label("Connect to Vesper")
                            .on_click(cx.listener(|this, _, w, cx| {
                                this.account.showing = true;
                                this.account.url.update(cx, |s, cx| s.focus(w, cx));
                                cx.notify();
                            })),
                    )
                },
            )
            .when(self.desktop.login.is_some(), |v| {
                v.child(
                    Button::new("server-account")
                        .small()
                        .ghost()
                        .w_full()
                        .label("Sign out…")
                        .tooltip(self.account.server.clone())
                        .on_click(cx.listener(|ws, _, _, cx| {
                            ws.desktop.sign_out = true;
                            cx.notify()
                        })),
                )
            })
            .when(self.client.is_some(), |v| {
                v.child(div().text_xs().text_color(rgb(MUTED)).truncate().child(
                    if self.account.demo {
                        "Local test server".to_owned()
                    } else {
                        self.account.server.clone()
                    },
                ))
            })
    }
}
