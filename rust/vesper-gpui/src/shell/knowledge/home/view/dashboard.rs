use super::super::recent::Kind;
use super::*;
use crate::shell::knowledge::Destination;
use gpui_component::button::DropdownButton;
use gpui_component::menu::{DropdownMenu, PopupMenu};
use gpui_component::tooltip::Tooltip;
use std::sync::{Arc, LazyLock};

impl Kind {
    fn glyph(self) -> Glyph {
        match self {
            Self::Document => Glyph::FileText,
            Self::Deck => Glyph::Presentation,
            Self::Design => Glyph::PenTool,
            Self::Canvas => Glyph::LayoutGrid,
            Self::Sheet => Glyph::Table,
        }
    }
    fn icon(self) -> Icon {
        let color = match self {
            Self::Document => hig::BLUE,
            Self::Deck => hig::ORANGE,
            Self::Design => hig::VIOLET,
            Self::Canvas => hig::PINK,
            Self::Sheet => hig::GREEN,
        };
        Icon::new(self.glyph())
            .size(rems(1.))
            .text_color(rgb(color))
    }

    // Use local vector covers. No requests for page bodies or external media
    // just to open Home. Only the visible cards need images.
    fn cover(self) -> Arc<Image> {
        macro_rules! cover {
            ($file:literal) => {{
                static IMAGE: LazyLock<Arc<Image>> = LazyLock::new(|| {
                    Arc::new(Image::from_bytes(
                        ImageFormat::Svg,
                        include_bytes!(concat!("../covers/", $file, ".svg")).to_vec(),
                    ))
                });
                IMAGE.clone()
            }};
        }
        match self {
            Self::Document => cover!("document"),
            Self::Deck => cover!("deck"),
            Self::Design => cover!("design"),
            Self::Canvas => cover!("canvas"),
            Self::Sheet => cover!("sheet"),
        }
    }
}

impl Workspace {
    fn start_document(&mut self, w: &mut Window, cx: &mut Cx) {
        let h = &mut self.knowledge.home;
        h.creating = true;
        h.capturing = false;
        h.title.update(cx, |input, cx| input.focus(w, cx));
        cx.notify();
    }
    pub(super) fn dashboard_header(&self, now: &Zoned, cx: &mut Cx) -> Div {
        let h = &self.knowledge.home;
        let greeting = kn::greeting(i32::from(now.hour()));
        let title = h
            .vault
            .name
            .as_ref()
            .map_or_else(|| greeting.to_owned(), |n| format!("{greeting}, {n}"));
        let owner = cx.weak_entity();
        let menu = DropdownButton::new("knowledge-new-menu")
            .with_size(gpui_component::Size::Medium)
            .primary()
            .disabled(h.writing)
            .button(
                action("kn-create", "New", cx, Self::start_document)
                    .icon(Glyph::Plus)
                    .accessibility_label("New document")
                    .debug_selector(|| "kn-create".into()),
            )
            .menu_accessibility_label("Choose page type")
            .dropdown_menu_with_anchor(Anchor::TopRight, move |mut menu, _, _| {
                for kind in Kind::ALL {
                    let owner = owner.clone();
                    menu = menu.item(
                        PopupMenuItem::new(kind.label())
                            .icon(kind.glyph())
                            .on_click(move |_, w, cx| {
                                let _ = owner.update(cx, |s, cx| {
                                    if kind == Kind::Document {
                                        s.start_document(w, cx)
                                    } else {
                                        s.select_home_pane(kind.pane(), w, cx)
                                    }
                                });
                            }),
                    );
                }
                menu
            });
        let capture = if self.pane_width / self.interface_scale.max(1.) < 720. {
            Button::new("home-capture")
                .icon(Glyph::Inbox)
                .tooltip("Quick capture")
                .accessibility_label("Quick capture")
                .debug_selector(|| "kn-quick-capture".into())
                .on_click(cx.listener(|s, _, w, cx| s.quick_capture(w, cx)))
        } else {
            capture_button(cx)
        };
        let buttons = row()
            .child(
                capture
                    .with_size(gpui_component::Size::Medium)
                    .disabled(h.writing),
            )
            .child(menu);
        row()
            .flex_wrap()
            .justify_between()
            .child(
                stack()
                    .gap_1()
                    .child(heading(title).text_size(rems(1.625)))
                    .child(
                        row()
                            .flex_wrap()
                            .gap_1()
                            .child(
                                muted(now.strftime("%A, %B %-d").to_string())
                                    .text_size(rems(0.8125)),
                            )
                            .child(muted("·"))
                            .child(
                                action("home-today", "Today’s note", cx, Self::home_today)
                                    .ghost()
                                    .icon(Glyph::CalendarDays)
                                    .text_color(rgb(ACCENT))
                                    .disabled(h.writing),
                            ),
                    ),
            )
            .child(buttons)
    }

    pub(super) fn dashboard_pages(&self, mut page: Div, now: &Zoned, cx: &mut Cx) -> Div {
        let home = &self.knowledge.home;
        let prefs = &self.knowledge.tree.data.preferences;
        let recent = &home.recent;
        let width = self.pane_width / self.interface_scale.max(1.);
        let (cards, rows) = recent.pages(&home.vault.pages, width, prefs.hide_previews);
        if !home.vault.pages.is_empty() && !recent.filtered() {
            let mut shelf = stack().gap(px(10.)).child(
                row()
                    .justify_between()
                    .child(
                        row()
                            .id("kn-continue")
                            .aria_label(if prefs.hide_previews {
                                "Show Continue previews"
                            } else {
                                "Hide Continue previews"
                            })
                            .debug_selector(|| "kn-continue".into())
                            .cursor_pointer()
                            .child(label("Continue"))
                            .child(
                                Icon::new(if prefs.hide_previews {
                                    Glyph::ChevronRight
                                } else {
                                    Glyph::ChevronDown
                                })
                                .size(px(14.))
                                .text_color(rgb(DIM)),
                            )
                            .on_click(cx.listener(|s, _, _, cx| {
                                let prefs = &mut s.knowledge.tree.data.preferences;
                                prefs.hide_previews = !prefs.hide_previews;
                                cx.notify()
                            })),
                    )
                    .child(
                        action("kn-all-pages", "All pages", cx, |s, w, cx| {
                            s.go_note(Destination::AllNotes, w, cx)
                        })
                        .ghost()
                        .icon(Glyph::ArrowUpRight),
                    ),
            );
            if !cards.is_empty() {
                shelf = shelf.child(row().gap(px(if width < 840. { 9. } else { 14. })).children(
                    cards.iter().enumerate().map(|(i, note)| {
                        let repeated = cards[..i]
                            .iter()
                            .any(|prior| Kind::of(prior) == Kind::of(note));
                        self.continue_card(note, now, repeated, cx)
                    }),
                ));
            }
            page = page.child(shelf)
        }
        let locations = width >= 690.;
        let mut list = stack().gap_0().child(
            row()
                .flex_wrap()
                .justify_between()
                .mb_2()
                .child(label(if recent.filtered() { "Pages" } else { "Recent" }))
                .when_some(recent.folder.as_ref(), |r, folder| {
                    let label = if folder.is_empty() {
                        "Root".to_owned()
                    } else {
                        let leaf = folder.rsplit('/').next().unwrap_or(folder);
                        if leaf.chars().count() > 24 {
                            format!("{}…", leaf.chars().take(23).collect::<String>())
                        } else {
                            leaf.to_owned()
                        }
                    };
                    r.child(
                        action("kn-clear-folder", label, cx, |s, _, _| {
                            let recent = &mut s.knowledge.home.recent;
                            recent.folder = None;
                            recent.more = 0;
                        })
                        .icon(Glyph::X)
                        .tooltip(format!("Clear folder filter · {folder}"))
                        .debug_selector(|| "kn-clear-folder".into()),
                    )
                })
                .child(self.recent_controls(cx)),
        );
        let sort = if recent.oldest_first {
            Glyph::ArrowUp
        } else {
            Glyph::ArrowDown
        };
        list = list.child(
            table_line()
                .min_h(rems(1.875))
                .child(muted("Name").flex_1())
                .when(locations, |r| r.child(muted("Location").w(relative(0.23))))
                .child(
                    row().w(rems(6.)).justify_end().child(
                        action("kn-sort", "Edited", cx, |s, _, _| {
                            let state = &mut s.knowledge.home.recent;
                            state.oldest_first = !state.oldest_first;
                        })
                        .ghost()
                        .icon(sort)
                        .text_color(rgb(DIM))
                        .debug_selector(|| "kn-sort".into()),
                    ),
                )
                .child(div().w(px(24.))),
        );
        let limit = 16 + recent.more;
        for (i, note) in rows.iter().take(limit).enumerate() {
            list = list.child(self.recent_row(i, note, now, locations, cx));
        }
        if rows.len() > limit {
            list = list.child(
                row().mt_2().child(
                    action("kn-more-recent", "Show more", cx, |s, _, _| {
                        s.knowledge.home.recent.more += 32
                    })
                    .ghost(),
                ),
            );
        } else if rows.is_empty() && cards.is_empty() {
            list = list.child(
                muted(if home.loading > 0 {
                    "Loading pages…"
                } else if recent.filtered() {
                    "No matching pages."
                } else if home.failed.is_empty() {
                    "No pages yet. Create a document or capture a thought."
                } else {
                    "No recent pages available."
                })
                .py_3(),
            );
        }
        page.child(list)
    }

    fn recent_controls(&self, cx: &mut Cx) -> Div {
        let h = &self.knowledge.home;
        let current = h.recent.filter;
        let owner = cx.weak_entity();
        let mut counts = [0usize; Kind::ALL.len()];
        for note in &h.vault.pages {
            if h.recent
                .folder
                .as_ref()
                .is_none_or(|folder| kn::parent_of(&note.path) == *folder)
            {
                counts[Kind::of(note) as usize] += 1
            }
        }
        let filter = Button::new("kn-filter")
            .small()
            .ghost()
            .icon(Glyph::ListFilter)
            .label(current.map_or("All types", Kind::plural))
            .when(current.is_some(), |b| b.text_color(rgb(ACCENT)))
            .debug_selector(|| "kn-filter".into())
            .dropdown_menu(move |mut menu, _, _| {
                for value in std::iter::once(None).chain(Kind::ALL.into_iter().map(Some)) {
                    let owner = owner.clone();
                    let (label, count) = value.map_or(("All types", counts.iter().sum()), |k| {
                        (k.plural(), counts[k as usize])
                    });
                    menu = menu.item(
                        PopupMenuItem::new(format!("{label}   {count}"))
                            .checked(current == value)
                            .on_click(move |_, _, cx| {
                                let _ = owner.update(cx, |s, cx| {
                                    let recent = &mut s.knowledge.home.recent;
                                    recent.filter = value;
                                    recent.more = 0;
                                    cx.notify();
                                });
                            }),
                    );
                }
                menu
            });
        let compact = self.knowledge.tree.data.preferences.compact;
        row().child(filter).child(
            row()
                .bg(rgb(SURFACE))
                .border_1()
                .border_color(rgb(LINE))
                .rounded(px(6.))
                .p(px(2.))
                .gap_0()
                .children(
                    [
                        (false, "Comfortable rows", Glyph::List),
                        (true, "Compact rows", Glyph::Menu),
                    ]
                    .map(|(dense, name, icon)| {
                        tool(name, Icon::new(icon).size(px(15.)))
                            .w(px(29.))
                            .h(px(22.))
                            .rounded(px(4.))
                            .when(dense == compact, |b| {
                                b.bg(rgb(BORDER)).text_color(rgb(TEXT))
                            })
                            .accessibility_label(if dense == compact {
                                format!("{name}, selected")
                            } else {
                                name.to_owned()
                            })
                            .debug_selector(move || name.into())
                            .on_click(cx.listener(move |s, _, _, cx| {
                                s.knowledge.tree.data.preferences.compact = dense;
                                cx.notify();
                            }))
                    }),
                ),
        )
    }

    fn continue_card(
        &self,
        note: &Note,
        now: &Zoned,
        repeated: bool,
        cx: &mut Cx,
    ) -> impl IntoElement + use<> {
        let id = note.id.clone();
        let kind = Kind::of(note);
        let title = kn::display_title(note);
        let time = data::edited(&note.updated_at, now, false).1;
        let detail = if time.is_empty() {
            kind.label().into()
        } else {
            format!("{} · {time}", kind.label())
        };
        let compact = self.knowledge.tree.data.preferences.compact;
        let height = if compact {
            84.
        } else {
            (self.pane_width * 0.113).clamp(96., 140.)
        };
        let menu = self.page_menu(note, cx);
        let tip = note_tip(note);
        card()
            .id(format!("continue-{id}"))
            .aria_label(format!("Open {} · {title}", kind.label()))
            .debug_selector({
                let id = id.clone();
                move || format!("continue-{id}")
            })
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .cursor_pointer()
            .hover(|v| v.bg(rgb(HOVER)).border_color(rgb(MUTED)))
            .child(
                div()
                    .h(px(height))
                    .w_full()
                    .overflow_hidden()
                    .when(!repeated, |v| {
                        v.child(
                            img(kind.cover())
                                .size_full()
                                .rounded_t(px(9.))
                                .object_fit(ObjectFit::Cover),
                        )
                    })
                    .when(repeated, |v| {
                        // Two pages of the same type should still be distinguishable.
                        let preview = if note.summary.trim().is_empty() {
                            note.path.clone()
                        } else {
                            note.summary.chars().take(250).collect()
                        };
                        v.bg(rgb(hig::SUNKEN)).p_3().child(
                            stack()
                                .gap_1()
                                .child(
                                    row()
                                        .child(kind.icon())
                                        .child(muted(kn::folder_display(&note.path)).truncate()),
                                )
                                .child(
                                    div()
                                        .text_color(rgb(MUTED))
                                        .text_size(rems(0.875))
                                        .child(preview),
                                ),
                        )
                    }),
            )
            .child(
                row()
                    .items_start()
                    .p(px(if compact { 8. } else { 12. }))
                    .child(kind.icon())
                    .child(
                        stack()
                            .flex_1()
                            .gap_0()
                            .child(name(title))
                            .child(muted(detail).truncate()),
                    )
                    .child(badges(note)),
            )
            .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
            .on_click(cx.listener(move |s, _, w, cx| s.open_note(id.clone(), w, cx)))
            .context_menu(move |m, _, _| menu(m))
    }

    fn recent_row(
        &self,
        i: usize,
        note: &Note,
        now: &Zoned,
        locations: bool,
        cx: &mut Cx,
    ) -> impl IntoElement + use<> {
        let id = note.id.clone();
        let menu = self.page_menu(note, cx);
        let popup = menu.clone();
        let tip = note_tip(note);
        let height = if self.knowledge.tree.data.preferences.compact {
            2.
        } else {
            2.8125
        };
        let folder = kn::folder_display(&note.path);
        let path = kn::parent_of(&note.path);
        table_line()
            .id(format!("recent-{id}"))
            .aria_label(format!("Open {}", kn::display_title(note)))
            .debug_selector({
                let id = id.clone();
                move || format!("recent-{id}")
            })
            .min_h(rems(height))
            .cursor_pointer()
            .hover(|r| r.bg(rgb(HOVER)))
            .child(
                row()
                    .flex_1()
                    .child(Kind::of(note).icon())
                    .child(name(kn::display_title(note)).flex_1())
                    .child(badges(note)),
            )
            .when(locations, |r| {
                r.child(
                    row()
                        .id(("kn-location", i))
                        .debug_selector(move || format!("kn-location-{i}"))
                        .gap_1()
                        .w(relative(0.23))
                        .hover(|r| r.bg(rgb(hig::RAISED)))
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.browse_recent_folder(path.clone(), cx);
                            cx.stop_propagation()
                        }))
                        .child(Icon::new(Glyph::Folder).size(px(14.)).text_color(rgb(DIM)))
                        .child(muted(folder).truncate()),
                )
            })
            .child(
                muted(data::edited(&note.updated_at, now, false).1)
                    .w(rems(6.))
                    .text_right()
                    .truncate(),
            )
            .child(
                div()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        Button::new(("recent-menu", i))
                            .ghost()
                            .small()
                            .icon(Glyph::Ellipsis)
                            .w(px(24.))
                            .h(px(24.))
                            .accessibility_label("Page actions")
                            .debug_selector(move || format!("kn-more-{i}"))
                            .dropdown_menu(move |m, _, _| popup(m)),
                    ),
            )
            .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
            .on_click(cx.listener(move |s, _, w, cx| s.open_note(id.clone(), w, cx)))
            .context_menu(move |m, _, _| menu(m))
    }

    fn browse_recent_folder(&mut self, folder: String, cx: &mut Cx) {
        let recent = &mut self.knowledge.home.recent;
        recent.folder = Some(folder);
        recent.filter = None;
        recent.more = 0;
        cx.notify();
    }

    fn page_menu(&self, note: &Note, cx: &Cx) -> impl Fn(PopupMenu) -> PopupMenu + Clone + use<> {
        let owner = cx.weak_entity();
        let id = note.id.clone();
        let pinned = self.knowledge.tree.data.preferences.pins.contains(&id);
        let folder = kn::parent_of(&note.path);
        let target = if note.path.is_empty() {
            &note.title
        } else {
            &note.path
        };
        let wiki = format!("[[{target}]]");
        let link = format!(
            "{}{}",
            self.account.server.trim_end_matches('/'),
            kn::page_href(&id, &note.title)
        );
        move |menu| {
            let (open, pin) = (id.clone(), id.clone());
            let (viewer, editor) = (owner.clone(), owner.clone());
            let browser = owner.clone();
            let folder = folder.clone();
            let (wiki, link) = (wiki.clone(), link.clone());
            menu.item(PopupMenuItem::new("Open page").on_click(move |_, w, cx| {
                let _ = viewer.update(cx, |s, cx| s.open_note(open.clone(), w, cx));
            }))
            .item(
                PopupMenuItem::new(if pinned { "Unpin" } else { "Pin to sidebar" }).on_click(
                    move |_, _, cx| {
                        let _ = editor.update(cx, |s, cx| {
                            let tree = &mut s.knowledge.tree;
                            tree.data.toggle_pin(pin.clone());
                            tree.rebuild(cx);
                            cx.notify();
                        });
                    },
                ),
            )
            .item(
                PopupMenuItem::new("Browse folder").on_click(move |_, _, cx| {
                    let _ = browser.update(cx, |s, cx| s.browse_recent_folder(folder.clone(), cx));
                }),
            )
            .separator()
            .item(
                PopupMenuItem::new("Copy [[wikilink]]").on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(wiki.clone()))
                }),
            )
            .item(PopupMenuItem::new("Copy Link").on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(link.clone()))
            }))
        }
    }
}

fn note_tip(note: &Note) -> String {
    let mut tip = note.path.clone();
    if !note.summary.is_empty() {
        tip.push('\n');
        tip.extend(note.summary.chars().take(220));
    }
    tip
}
fn table_line() -> Div {
    row()
        .gap(px(12.))
        .px_1()
        .border_b_1()
        .border_color(rgb(LINE))
}
fn label(s: &'static str) -> Div {
    div()
        .text_size(rems(1.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(s)
}
fn name(s: String) -> Div {
    div()
        .min_w_0()
        .truncate()
        .text_size(rems(0.875))
        .font_weight(FontWeight::MEDIUM)
        .child(s)
}
fn badges(note: &Note) -> Div {
    row()
        .gap_1()
        .when(note.pending > 0, |r| {
            r.child(muted(format!("{} to review", note.pending)).text_color(rgb(ACCENT)))
        })
        .when(note.audience != "private", |r| {
            r.child(
                Icon::new(if note.audience == "agent" {
                    Glyph::Cpu
                } else {
                    Glyph::Users
                })
                .size(px(13.))
                .text_color(rgb(DIM)),
            )
        })
}
