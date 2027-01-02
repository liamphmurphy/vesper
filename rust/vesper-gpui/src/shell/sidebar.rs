use super::*;
use crate::shell::style as hig;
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

fn group(
    saved: bool,
    day: Option<jiff::civil::Date>,
    today: jiff::civil::Date,
) -> (u8, &'static str) {
    if saved {
        (0, "Pinned")
    } else if day.is_some_and(|d| d >= today) {
        (1, "Today")
    } else if day.is_some() && day == today.yesterday().ok() {
        (2, "Yesterday")
    } else {
        (3, "Earlier")
    }
}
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

    // Presentation follows the active area and the document's scope. Unlike
    // the Chats shortcut, it also applies to temporary chats and other personas.
    pub(super) fn personal_chat_view(&self, i: usize) -> bool {
        let d = &self.pages[i];
        self.area == Area::Chats
            && !matches!(i, NOTE | SPACES)
            && d.route.is_none()
            && d.space_id.is_none()
            && !d.dock_only
            && d.existing
                .as_deref()
                .is_none_or(|id| !self.is_wisp_chat(id))
    }

    pub(super) fn chat_column(&self, i: usize) -> f32 {
        if self.personal_chat_view(i) && !self.hub.appearance.wide {
            680.
        } else {
            self.hub.appearance.column()
        }
    }

    pub(super) fn personal_destination(&self, i: usize) -> bool {
        let Some(d) = self.pages.get(i) else {
            return false;
        };
        !matches!(i, NOTE | SPACES)
            && d.route.is_none()
            && !d.deleted
            && !d.dock_only
            && !d.archived
            && !d.options.temporary
            && d.extra["temporary"] != true
            && d.space_id.is_none()
            && d.existing
                .as_deref()
                .is_none_or(|id| !self.is_wisp_chat(id))
            && (self.client.is_none() || d.existing.is_some() || d.session.is_some())
            && d.options
                .persona
                .as_ref()
                .is_none_or(|id| Some(id) == self.default_persona.as_ref())
    }

    /// A chat opened but never sent: the server has no record of it and the
    /// composer holds nothing worth keeping.
    pub(super) fn unsent_blank(&self, i: usize, cx: &App) -> bool {
        let d = &self.pages[i];
        i > SPACES
            && d.route.is_none()
            && d.existing.is_none()
            && !d.saved
            && d.outgoing.is_none()
            && d.page.messages.is_empty()
            && d.options.files.is_empty()
            && d.options.context_refs.is_empty()
            && d.session.as_ref().is_none_or(|s| !s.busy)
            && d.editor.read(cx).value().trim().is_empty()
    }

    fn show_personal_chat(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let target = self
            .personal_chat
            .filter(|i| self.personal_destination(*i))
            .or_else(|| {
                (0..self.pages.len())
                    .filter(|&i| self.personal_destination(i))
                    .max_by_key(|&i| (self.pages[i].last_activity, i))
            });
        if let Some(i) = target {
            self.navigate(i, w, cx);
        } else {
            self.new_in_space(None, w, cx);
        }
    }

    pub(super) fn active_space(&self) -> Option<&str> {
        let current = self.nav.current();
        if current == SPACES {
            self.space_view.id.as_deref()
        } else {
            self.pages[current].space_id.as_deref()
        }
    }

    fn results(&self, cx: &App) -> Vec<usize> {
        let query = self.search.read(cx).value().trim().to_lowercase();
        let active_space = self.active_space();
        let mut results = (0..self.pages.len())
            .filter(|&index| {
                let page = &self.pages[index];
                let relevant = self.searching
                    || match self.area {
                        Area::Chats => {
                            !matches!(index, NOTE | SPACES)
                                && (page.space_id.is_none() || self.account.demo)
                        }
                        Area::Spaces => {
                            !matches!(index, NOTE | SPACES)
                                && match active_space {
                                    Some(space) => page.space_id.as_deref() == Some(space),
                                    None => {
                                        page.space_id.is_some()
                                            || (self.client.is_none()
                                                && self.nav.current() != SPACES
                                                && self.spaces.is_empty())
                                    }
                                }
                        }
                        Area::Knowledge => index == NOTE,
                        Area::Saved => page.saved,
                        Area::Home | Area::Library => true,
                    };
                relevant
                    && (self.searching
                        || self.area != Area::Chats
                        || ((self.archive_view || page.extra["is_stream"] != true)
                            && page.existing.as_deref().is_none_or(|id| !self.is_wisp_chat(id))))
                    && (page.route.is_none() || self.searching || self.area == Area::Saved)
                    && !(self.client.is_some()
                        && page.route.is_none()
                        && !matches!(index, NOTE | SPACES)
                        && page.session.is_none()
                        && page.existing.is_none())
                    && !self.is_inline_draft(index)
                    // Leaving an empty new chat discards it from the list.
                    && (self.nav.current() == index || !self.unsent_blank(index, cx))
                    && !page.deleted && !page.dock_only
                    && page.archived
                        == (self.archive_view && self.area == Area::Chats && !self.searching)
                    && (page.page.title.to_lowercase().contains(&query)
                        || (self.area == Area::Spaces
                            && !self.searching
                            && self.space(index).to_lowercase().contains(&query)))
            })
            .collect::<Vec<_>>();
        results.reverse();
        if matches!(self.area, Area::Chats | Area::Spaces) && !self.searching {
            // Spaces lists recent chats without a Pinned group.
            let pinned = self.area == Area::Chats;
            results.sort_by_key(|&i| {
                let d = &self.pages[i];
                std::cmp::Reverse((
                    pinned && d.saved,
                    d.last_activity.is_none() && d.existing.is_none(),
                    d.last_activity,
                ))
            });
        }
        results
    }

    pub(super) fn sidebar(
        &self,
        width: f32,
        floating: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let atm = palette::atmosphere(self.hub.appearance.contrast);
        let buttons = SECTIONS
            .into_iter()
            .map(|(area, label, icon)| {
                let selected = !self.searching && self.area == area;
                let selected = selected
                    && (area != Area::Home
                        || (self.route() == Some(Route::Home) && !self.in_app()));
                Button::new(label)
                    .ghost()
                    .small()
                    .debug_selector(move || format!("section-{label}"))
                    .w(px(32.))
                    .h(px(30.))
                    .rounded(px(7.))
                    .icon(
                        Icon::new(icon)
                            .size(px(17.))
                            .text_color(gpui::rgb(if selected {
                                atm.frame_text
                            } else {
                                atm.frame_secondary
                            })),
                    )
                    .accessibility_label(if selected {
                        format!("{label}, selected")
                    } else {
                        label.to_owned()
                    })
                    .tooltip(label)
                    .when(selected, |v| {
                        v.bg(atm.frosted_pill())
                            .border_1()
                            .border_color(atm.frosted_border())
                            .text_color(gpui::rgb(atm.frame_text))
                    })
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.area = area;
                        this.archive_view = false;
                        this.searching = false;
                        this.search.update(cx, |s, cx| {
                            s.set_value("", w, cx);
                            s.set_placeholder(
                                if area == Area::Spaces {
                                    "Search spaces"
                                } else if area == Area::Chats {
                                    "Search chats"
                                } else {
                                    "Find a page"
                                },
                                w,
                                cx,
                            );
                        });
                        if area == Area::Chats {
                            this.show_personal_chat(w, cx);
                        }
                        if area == Area::Home {
                            this.show_route(Route::Home, w, cx);
                        }
                        if area == Area::Library {
                            this.show_route(Route::Library, w, cx);
                        }
                        if area == Area::Spaces {
                            this.resume_spaces(w, cx);
                        }
                        if area == Area::Knowledge {
                            this.navigate(NOTE, w, cx);
                        }
                        cx.notify();
                    }))
            })
            .collect::<Vec<_>>();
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
        let mut entries = Vec::new();
        let now = jiff::Zoned::now();
        let mut prior = None;
        for &i in &results {
            if history {
                let d = &self.pages[i];
                let day = d
                    .last_activity
                    .map(|ts| ts.to_zoned(now.time_zone().clone()).date())
                    .or_else(|| d.existing.is_none().then(|| now.date()));
                let (_, label) = group(d.saved, day, now.date());
                if prior != Some(label) {
                    entries.push(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .px_2()
                            .mt(px(if prior.is_none() { 10. } else { 16. }))
                            .mb_1()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(style::SOFT))
                            .when(
                                d.saved && !self.personal_chat_view(self.nav.current()),
                                |v| v.child(style::icon(Glyph::Pin, style::SOFT, 12.)),
                            )
                            .child(label)
                            .into_any_element(),
                    );
                    prior = Some(label);
                }
            }
            entries.push(self.sidebar_item(i, cx).into_any_element());
        }
        let section = |title| {
            div()
                .mt_4()
                .mb_1()
                .px_1()
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(gpui::rgb(atm.frame_tertiary))
                .child(title)
        };
        let sidebar = div()
            .debug_selector(|| "area-sidebar".into())
            .h_full()
            .flex()
            .flex_col()
            .w(px(width))
            .flex_shrink_0()
            .when(floating, |v| {
                v.bg(atm.background())
                    .border_r_1()
                    .border_color(atm.frosted_border())
            })
            .text_color(gpui::rgb(atm.frame_text))
            .p_3()
            .gap_1()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .justify_between()
                    .items_center()
                    .pb_2()
                    .border_b_1()
                    .border_color(atm.frosted_divider())
                    .children(buttons),
            );
        if !self.searching && matches!(self.area, Area::Home | Area::Library) {
            return sidebar
                .child(self.hub_sidebar(cx))
                .child(self.account_footer(cx));
        }
        if self.area == Area::Knowledge && self.client.is_some() && !self.searching {
            return sidebar
                .child(self.knowledge_explorer(cx))
                .child(self.account_footer(cx));
        }
        sidebar
            .child(
                div()
                    .debug_selector(|| "sidebar-heading".into())
                    .text_size(px(16.))
                    .mt_2()
                    .mb_1()
                    .font_weight(FontWeight::BOLD)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().flex_1().min_w_0().truncate().child(title))
                    .when(chats, |v| {
                        v.child(
                            tool("Mission Control", hig::icon(Glyph::Inbox, MUTED, 16.))
                                .w(px(28.))
                                .h(px(28.))
                                .on_click(
                                    cx.listener(|s, _, w, cx| s.show_route(Route::Mission, w, cx)),
                                ),
                        )
                        .child(
                            tool("Calendar", hig::icon(Glyph::Calendar, MUTED, 16.))
                                .w(px(28.))
                                .h(px(28.))
                                .on_click(
                                    cx.listener(|s, _, w, cx| s.hub_open("/calendar", w, cx)),
                                ),
                        )
                    })
                    .when(history, |v| {
                        v.child(
                            tool("New chat", Icon::new(Glyph::SquarePen).size(px(16.)))
                                .debug_selector(|| "sidebar-compose".into())
                                .w(px(30.))
                                .h(px(28.))
                                .text_color(rgb(hig::BLUE))
                                .on_click(cx.listener(|this, _, w, cx| this.open_chat(w, cx))),
                        )
                    })
                    .when(spaces, |v| {
                        v.child(
                            tool("New space", hig::icon(Glyph::Plus, hig::BLUE, 17.))
                                .w(px(30.))
                                .h(px(28.))
                                .on_click(cx.listener(|this, _, w, cx| {
                                    if this.client.is_some() {
                                        this.create_space(w, cx);
                                    } else {
                                        this.account.showing = true;
                                        this.account.url.update(cx, |s, cx| s.focus(w, cx));
                                        cx.notify();
                                    }
                                })),
                        )
                    }),
            )
            .child(
                div()
                    .on_key_down(cx.listener(|this, e: &KeyDownEvent, w, cx| {
                        match e.keystroke.key.as_str() {
                            "enter" => {
                                if let Some(index) = this.results(cx).first() {
                                    this.searching = false;
                                    this.navigate_to(
                                        *index,
                                        e.keystroke.modifiers.secondary(cx),
                                        w,
                                        cx,
                                    );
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
                    .child(
                        Input::new(&self.search)
                            .prefix(
                                Icon::new(Glyph::Search)
                                    .size(px(13.))
                                    .text_color(rgb(style::SOFT)),
                            )
                            .h(px(32.))
                            .text_size(px(13.))
                            .aria_label(if history {
                                "Search chats"
                            } else if spaces {
                                "Search spaces"
                            } else {
                                "Find a page"
                            }),
                    ),
            )
            .child(
                div()
                    .id("sidebar")
                    .tab_group()
                    .flex_1()
                    .overflow_y_scroll()
                    .when(
                        history
                            && !self.archive_view
                            && self.client.is_some()
                            && !self.personas.is_empty(),
                        |v| v.children(self.persona_streams_section(cx)),
                    )
                    .when(self.searching || self.area == Area::Chats, |v| {
                        v.child(self.message_search(cx))
                    })
                    .when(self.history_failed && chats, |v| {
                        v.child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_1()
                                .px_1()
                                .text_xs()
                                .text_color(gpui::rgb(atm.frame_secondary))
                                .child("Could not load recent chats")
                                .child(
                                    Button::new("retry-recent-chats")
                                        .ghost()
                                        .small()
                                        .label("Retry")
                                        .on_click(
                                            cx.listener(|this, _, w, cx| {
                                                this.refresh_recent(w, cx)
                                            }),
                                        ),
                                ),
                        )
                    })
                    .when(spaces, |v| {
                        // The heading doubles as the way back to the full list,
                        // so the list needs no separate "All spaces" row.
                        let listing = self.nav.current() == SPACES && self.space_view.id.is_none();
                        v.child(
                            div()
                                .id("your-spaces")
                                .debug_selector(|| "your-spaces".into())
                                .mt_1()
                                .mb_1()
                                .px_1()
                                .h(px(28.))
                                .flex()
                                .items_center()
                                .gap_2()
                                .rounded_md()
                                .cursor_pointer()
                                .tab_index(0)
                                .role(Role::Button)
                                .aria_label(if listing {
                                    "Your spaces, selected"
                                } else {
                                    "Your spaces"
                                })
                                .text_size(px(12.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(gpui::rgb(atm.frame_secondary))
                                .when(listing, |v| {
                                    v.bg(atm.frosted_pill())
                                        .border_1()
                                        .border_color(atm.frosted_border())
                                        .text_color(gpui::rgb(atm.frame_text))
                                })
                                .when(!listing, |v| {
                                    v.hover(|v| {
                                        v.bg(atm.frosted_bg()).text_color(gpui::rgb(atm.frame_text))
                                    })
                                })
                                .child(div().flex_1().child("Your spaces"))
                                .child(
                                    div()
                                        .font_weight(FontWeight::NORMAL)
                                        .text_color(gpui::rgb(atm.frame_tertiary))
                                        .child(self.spaces.len().to_string()),
                                )
                                .child(
                                    Icon::new(Glyph::ChevronRight)
                                        .size(px(13.))
                                        .text_color(gpui::rgb(atm.frame_tertiary)),
                                )
                                .on_click(
                                    cx.listener(|this, _, w, cx| this.show_spaces(None, w, cx)),
                                ),
                        )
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
                                        && !p.dock_only
                                        && !self.is_inline_draft(*index)
                                })
                                .count();
                            let active = self.active_space() == Some(id.as_str());
                            let raw_color = space.color.as_deref().or_else(|| {
                                self.space_view.get("spaces")["spaces"]
                                    .as_array()
                                    .and_then(|rows| rows.iter().find(|r| r["id"] == id))
                                    .and_then(|r| r["color"].as_str())
                            });
                            let dot_color = match raw_color {
                                Some("green" | "emerald" | "teal") => hig::GREEN,
                                Some("orange" | "amber" | "yellow") => hig::ORANGE,
                                Some("red" | "rose") => hig::RED,
                                Some("purple" | "violet") => hig::VIOLET,
                                Some("pink") => hig::PINK,
                                _ => hig::BLUE,
                            };
                            div()
                                .id(("space", i))
                                .flex()
                                .cursor_pointer()
                                .rounded(px(7.))
                                .text_color(gpui::rgb(if active {
                                    atm.frame_text
                                } else {
                                    atm.frame_secondary
                                }))
                                .when(active, |v| {
                                    v.bg(atm.frosted_pill())
                                        .border_l_2()
                                        .border_color(rgb(dot_color))
                                        .font_weight(FontWeight::SEMIBOLD)
                                })
                                .when(!active, |v| {
                                    v.hover(|v| {
                                        v.bg(atm.frosted_bg()).text_color(gpui::rgb(atm.frame_text))
                                    })
                                })
                                .text_size(px(13.))
                                .gap(px(8.))
                                .items_center()
                                .px_2()
                                .h(px(30.))
                                .tab_index(0)
                                .role(Role::Button)
                                .aria_label(space.name.clone())
                                .child(
                                    div()
                                        .size(px(7.))
                                        .flex_none()
                                        .rounded_full()
                                        .bg(rgb(dot_color)),
                                )
                                .child(div().flex_1().truncate().child(space.name.clone()))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(gpui::rgb(atm.frame_tertiary))
                                        .child(count.to_string()),
                                )
                                .on_click(cx.listener(move |this, _, w, cx| {
                                    this.show_spaces(Some(id.clone()), w, cx)
                                }))
                        }))
                        .child(section("Recent chats"))
                    })
                    .when(results.is_empty(), |v| {
                        v.child(
                            div()
                                .mt_3()
                                .text_color(rgb(MUTED))
                                .text_size(px(13.))
                                .child(
                                    if self.searching || !self.search.read(cx).value().is_empty() {
                                        "No matches"
                                    } else if chats {
                                        "No recent chats"
                                    } else {
                                        "No saved pages"
                                    },
                                ),
                        )
                    })
                    .children(entries)
                    .when(history && self.client.is_some(), |v| {
                        v.child(
                            Button::new("toggle-archive")
                                .small()
                                .mt_2()
                                .justify_start()
                                .icon(style::icon(Glyph::Archive, style::SOFT, 15.))
                                .text_color(rgb(MUTED))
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
                    .when(
                        spaces
                            && self.active_space().is_some()
                            && self.space_view.id.as_deref() == self.active_space(),
                        |v| {
                            v.when(self.space_view.has_more("chats"), |v| {
                                v.child(
                                    Button::new("more-chats")
                                        .small()
                                        .ghost()
                                        .label("Older chats")
                                        .disabled(self.space_view.is_loading("chats"))
                                        .on_click(cx.listener(|this, _, w, cx| {
                                            this.read_spaces("chats", true, w, cx)
                                        })),
                                )
                            })
                        },
                    )
                    .when(
                        chats
                            && !self.archive_view
                            && self.offset > 0
                            && !(spaces
                                && self.active_space().is_some()
                                && self.space_view.id.as_deref() == self.active_space()),
                        |v| {
                            v.child(
                                Button::new("more-chats")
                                    .small()
                                    .ghost()
                                    .label("Older chats")
                                    .disabled(self.paging)
                                    .on_click(cx.listener(|this, _, w, cx| this.more_chats(w, cx))),
                            )
                        },
                    ),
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
            .child(self.account_footer(cx))
    }
    fn account_footer(&self, cx: &mut Context<Self>) -> Div {
        let atm = palette::atmosphere(self.hub.appearance.contrast);
        div().flex_none().when(
            self.desktop.login.is_some() || self.client.is_some() || !self.account.name.is_empty(),
            |v| {
                let name = if self.account.name.trim().is_empty() {
                    "Account"
                } else {
                    self.account.name.trim()
                };
                let initial = name.chars().take(1).collect::<String>().to_uppercase();
                v.child(
                    div()
                        .flex()
                        .items_center()
                        .pt_2()
                        .border_t_1()
                        .border_color(atm.frosted_divider())
                        .child(
                            div().flex_1().min_w_0().child(
                                Button::new("server-account")
                                    .ghost()
                                    .w_full()
                                    .justify_start()
                                    .px_1()
                                    .gap_2()
                                    .text_color(gpui::rgb(atm.frame_text))
                                    .accessibility_label(if host::managed() {
                                        "Settings"
                                    } else {
                                        "Sign out…"
                                    })
                                    .tooltip(self.account.server.clone())
                                    .child(
                                        div()
                                            .size(px(24.))
                                            .flex_none()
                                            .rounded_full()
                                            .bg(atm.frosted_pill())
                                            .border_1()
                                            .border_color(atm.frosted_border())
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(gpui::rgb(atm.frame_text))
                                            .child(initial),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .text_size(px(13.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(gpui::rgb(atm.frame_text))
                                            .truncate()
                                            .child(name.to_owned()),
                                    )
                                    .on_click(cx.listener(|ws, _, w, cx| {
                                        if host::managed() {
                                            ws.show_route(Route::Settings, w, cx);
                                        } else {
                                            ws.desktop.sign_out = true;
                                        }
                                        cx.notify()
                                    })),
                            ),
                        )
                        .child(
                            tool(
                                "Settings",
                                Icon::new(Glyph::Settings)
                                    .size(px(16.))
                                    .text_color(gpui::rgb(atm.frame_secondary)),
                            )
                            .on_click(
                                cx.listener(|ws, _, w, cx| ws.show_route(Route::Settings, w, cx)),
                            ),
                        ),
                )
            },
        )
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pinned_chats_precede_day_groups_across_years() {
        let today = jiff::civil::date(2027, 1, 1);
        assert_eq!(
            group(false, Some(jiff::civil::date(2026, 12, 31)), today).1,
            "Yesterday"
        );
        assert_eq!(group(true, None, today).1, "Pinned");
        assert_eq!(group(false, None, today).1, "Earlier");
    }
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn leaving_an_empty_new_chat_drops_it_from_the_sidebar(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    cx.open_window(size(px(1100.), px(720.)), |w, cx| {
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |s, cx| {
            s.open_chat(w, cx);
            let empty = s.nav.current();
            assert!(s.results(cx).contains(&empty));
            s.open_chat(w, cx);
            let drafted = s.nav.current();
            assert!(!s.results(cx).contains(&empty));
            s.pages[drafted]
                .editor
                .update(cx, |e, cx| e.set_value("Half a thought", w, cx));
            s.open_chat(w, cx);
            let results = s.results(cx);
            assert!(results.contains(&drafted));
            assert!(!results.contains(&empty));
        });
        gpui_component::Root::new(ws, w, cx)
    });
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn server_activity_reorders_chats_and_lights_them(cx: &mut TestAppContext) {
    use std::{cell::Cell, rc::Rc};
    cx.update(gpui_component::init);
    let later = Rc::new(Cell::new(false));
    let mut view = None;
    let handle = cx.open_window(size(px(1100.), px(720.)), |w, cx| {
        let rows = later.clone();
        let (client, _) = crate::live::review_fixture_with(cx, move |path| {
            assert_eq!(path, "/api/v1/chats?space=all&persona_id=all&archived=false");
            let (a, b) = if rows.get() {
                (("2026-12-03T00:00:00Z", 2, "idle"), ("2026-12-02T00:00:00Z", 0, "idle"))
            } else {
                (("2026-12-01T00:00:00Z", 0, "idle"), ("2026-12-02T00:00:00Z", 0, "running"))
            };
            let row = |id, (at, unread, state)| {
                serde_json::json!({"id":id,"title":id,"last_message_at":at,"unread":unread,"state":state})
            };
            serde_json::json!({"chats":[row("b", b), row("a", a)]})
        });
        let ws = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.client = Some(client);
            ws.area = Area::Chats;
            ws
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let view = view.unwrap();
    let state = |cx: &mut TestAppContext| {
        handle
            .update(cx, |_, _, cx| {
                view.read_with(cx, |s, cx| {
                    s.results(cx)
                        .into_iter()
                        .map(|i| (s.pages[i].page.title.clone(), s.pages[i].activity(false)))
                        .collect::<Vec<_>>()
                })
            })
            .unwrap()
    };
    let refresh = |cx: &mut TestAppContext| {
        handle
            .update(cx, |_, w, cx| {
                view.update(cx, |s, cx| s.refresh_recent(w, cx))
            })
            .unwrap();
        cx.run_until_parked();
    };
    refresh(cx);
    assert_eq!(
        state(cx),
        [("b".into(), Some("running".into())), ("a".into(), None)]
    );
    later.set(true);
    refresh(cx);
    assert_eq!(
        state(cx),
        [("a".into(), Some("unread".into())), ("b".into(), None)]
    );
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn chats_returns_to_the_users_personal_draft(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    cx.open_window(size(px(1100.),px(720.)), |w,cx| {
        let ws = cx.new(|cx| Workspace::new(w,cx));
        ws.update(cx, |s,cx| {
            let people = serde_json::json!({"default_persona_id":"a","personas":[{"id":"b","name":"Judy"},{"id":"a","name":"Iris"}]});
            s.open_chat(w,cx);
            let personal = s.nav.current();
            s.pages[personal].session = Some(Session::fixture());
            s.update_personas(&people,w,cx);
            assert_eq!(s.pages[personal].speaker(false),"Iris");
            s.pages[personal].editor.update(cx,|state,cx|state.set_value("My draft",w,cx));
            s.focus_document(w,cx);
            s.new_in_space(Some("work".into()),w,cx);
            let work=s.nav.current();
            assert!(s.area == Area::Spaces);
            assert_eq!(s.personal_chat, Some(personal));
            s.pages[work].session = Some(Session::fixture());
            s.pages[work].options.persona = Some("b".into());
            s.update_personas(&people,w,cx);
            assert_eq!(s.pages[work].speaker(false),"Judy");
            s.show_personal_chat(w,cx);
            assert!(s.area == Area::Chats);
            assert_eq!(s.nav.current(),personal);
            assert_eq!(s.pages[personal].editor.read(cx).value().as_ref(),"My draft");
            assert!(!s.results(cx).contains(&work));
            s.update_personas(&serde_json::json!({"personas":[{"id":"b","name":"Judy","is_default":true}]}),w,cx);
            assert_eq!(s.pages[personal].speaker(false),"Judy");
            assert!(s.pages[personal].options.persona.is_none());
        });
        gpui_component::Root::new(ws,w,cx)
    });
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn primary_sections_stay_in_one_row_when_switching_areas(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let handle = cx.open_window(size(px(1280.), px(900.)), |w, cx| {
        let ws = cx.new(|cx| Workspace::new(w, cx));
        gpui_component::Root::new(ws, w, cx)
    });
    let mut ui = gpui::VisualTestContext::from_window(handle.into(), cx);
    let selectors = [
        "section-Home",
        "section-Chats",
        "section-Spaces",
        "section-Knowledge",
        "section-Library",
    ];
    ui.run_until_parked();
    let positions = selectors.map(|id| ui.debug_bounds(id).unwrap());
    for dest in selectors {
        ui.run_until_parked();
        let buttons = selectors.map(|id| ui.debug_bounds(id).unwrap());
        assert_eq!(buttons, positions, "the app row moved before {dest}");
        let sidebar = ui.debug_bounds("area-sidebar").unwrap();
        // Navigation comes first, with only the sidebar padding above it.
        assert!(buttons[0].top() - sidebar.top() <= px(16.));
        for pair in buttons.windows(2) {
            assert_eq!(pair[0].origin.y, pair[1].origin.y);
            assert!(pair[0].right() <= pair[1].left());
        }
        let target = ui.debug_bounds(dest).unwrap();
        ui.simulate_click(target.center(), Default::default());
    }
    ui.run_until_parked();
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn space_sidebar_scopes_chat_list_to_selected_space(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let mut view = None;
    let handle = cx.open_window(size(px(1200.), px(800.)), |w, cx| {
        let (client, _) = crate::live::space_fixture_with(cx, |path| match path {
            "/api/v1/chat-spaces/work" => serde_json::json!({"id":"work","name":"Work"}),
            "/api/v1/chat-spaces/personal" => {
                serde_json::json!({"id":"personal","name":"Personal"})
            }
            "/api/v1/chats?space=work&persona_id=all&offset=0" => serde_json::json!({
                "chats": [
                    {"id":"work-older","title":"Older work chat","space":{"id":"work"},"last_message_at":"2026-12-01T00:00:00Z"},
                    {"id":"work-new","title":"Work chat","space":{"id":"work"},"last_message_at":"2026-12-03T00:00:00Z"}
                ],
                "has_more": false
            }),
            "/api/v1/chats?space=personal&persona_id=all&offset=0" => serde_json::json!({
                "chats": [
                    {"id":"personal-1","title":"Personal chat","space":{"id":"personal"},"last_message_at":"2026-12-02T00:00:00Z"}
                ],
                "has_more": false
            }),
            _ => serde_json::json!({
                "spaces": [
                    {"id":"work","name":"Work"},
                    {"id":"personal","name":"Personal"}
                ],
                "chats": [],
                "items": [],
                "branches": [],
                "tasks": [],
                "proposals": [],
                "result-pins": []
            }),
        });
        let ws = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.client = Some(client);
            ws.spaces = vec![
                vesper_app_core::SpaceSummary {
                    id: "work".into(),
                    name: "Work".into(),
                    color: None,
                },
                vesper_app_core::SpaceSummary {
                    id: "personal".into(),
                    name: "Personal".into(),
                    color: None,
                },
            ];
            ws.register_row(
                serde_json::json!({"id":"main-1","title":"Main chat","last_message_at":"2026-12-04T00:00:00Z"}),
                false,
                w,
                cx,
            );
            ws.register_row(
                serde_json::json!({"id":"work-new","title":"Work chat","space":{"id":"work"},"last_message_at":"2026-12-03T00:00:00Z"}),
                false,
                w,
                cx,
            );
            ws.register_row(
                serde_json::json!({"id":"personal-1","title":"Personal chat","space":{"id":"personal"},"last_message_at":"2026-12-02T00:00:00Z"}),
                false,
                w,
                cx,
            );
            ws
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let view = view.unwrap();
    let ids = |cx: &mut TestAppContext| {
        handle
            .update(cx, |_, _, cx| {
                view.read_with(cx, |s, cx| {
                    s.results(cx)
                        .into_iter()
                        .filter_map(|i| s.pages[i].existing.clone())
                        .collect::<Vec<_>>()
                })
            })
            .unwrap()
    };

    // Entering the "work" Space scopes the sidebar chat list to "work" only,
    // including older chats loaded by the Space's scoped request.
    handle
        .update(cx, |_, w, cx| {
            view.update(cx, |s, cx| s.show_spaces(Some("work".into()), w, cx))
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(ids(cx), vec!["work-new", "work-older"]);

    // Switching to "personal" drops "work" and main chats from the sidebar list.
    handle
        .update(cx, |_, w, cx| {
            view.update(cx, |s, cx| s.show_spaces(Some("personal".into()), w, cx))
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(ids(cx), vec!["personal-1"]);

    // Opening a chat belonging to "work" directly still scopes the sidebar to "work",
    // even though space_view was last on "personal".
    handle
        .update(cx, |_, w, cx| {
            view.update(cx, |s, cx| {
                let work_idx = s
                    .pages
                    .iter()
                    .position(|p| p.existing.as_deref() == Some("work-new"))
                    .unwrap();
                s.navigate(work_idx, w, cx);
            })
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(ids(cx), vec!["work-new", "work-older"]);

    // "All spaces" lists only Space chats, never main-window chats.
    handle
        .update(cx, |_, w, cx| {
            view.update(cx, |s, cx| s.show_spaces(None, w, cx))
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(ids(cx), vec!["work-new", "personal-1", "work-older"]);

    // Main Chats area still shows only main-window chats.
    handle
        .update(cx, |_, _, cx| {
            view.update(cx, |s, cx| {
                s.area = Area::Chats;
                cx.notify();
            })
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(ids(cx), vec!["main-1"]);
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn your_spaces_heading_opens_the_full_list(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let mut view = None;
    let handle = cx.open_window(size(px(1200.), px(800.)), |w, cx| {
        let (client, _) = crate::live::space_fixture_with(cx, |path| match path {
            "/api/v1/chat-spaces/work" => serde_json::json!({"id":"work","name":"Work"}),
            _ => serde_json::json!({
                "spaces": [{"id":"work","name":"Work"}],
                "chats": [],
                "items": [],
                "branches": [],
                "tasks": [],
                "proposals": [],
                "result-pins": []
            }),
        });
        let ws = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.client = Some(client);
            ws.spaces = vec![vesper_app_core::SpaceSummary {
                id: "work".into(),
                name: "Work".into(),
                color: None,
            }];
            ws
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let view = view.unwrap();
    handle
        .update(cx, |_, w, cx| {
            view.update(cx, |s, cx| s.show_spaces(Some("work".into()), w, cx))
        })
        .unwrap();
    let mut ui = gpui::VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    assert!(
        ui.debug_bounds("all-spaces").is_none(),
        "the separate row is gone"
    );
    let heading = ui.debug_bounds("your-spaces").expect("heading renders");
    ui.simulate_click(heading.center(), Default::default());
    ui.run_until_parked();
    handle
        .update(&mut ui, |_, _, cx| {
            view.read_with(cx, |s, _| {
                assert!(s.area == Area::Spaces);
                assert_eq!(s.nav.current(), SPACES);
                assert!(s.space_view.id.is_none());
            })
        })
        .unwrap();
}
