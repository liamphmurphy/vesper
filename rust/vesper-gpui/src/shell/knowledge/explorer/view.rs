use super::super::{Destination, home::Pane};
use super::*;
use crate::shell::style as hig;
use gpui_component::{
    menu::{ContextMenuExt, DropdownMenu, PopupMenu, PopupMenuItem},
    tooltip::Tooltip,
};

fn bar() -> Div {
    div().flex().items_center().gap(px(4.)).flex_shrink_0()
}

fn icon_button(title: &'static str, icon: Glyph) -> Button {
    tool(title, Icon::new(icon).size(px(13.)))
        .small()
        .w(px(26.))
        .h(px(24.))
        .text_color(rgb(MUTED))
}

fn link(title: &'static str, icon: Glyph) -> Stateful<Div> {
    bar()
        .id(title)
        .w_full()
        .px(px(6.))
        .gap(px(6.))
        .min_h(rems(1.75))
        .rounded(px(5.))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(HOVER)))
        .child(Icon::new(icon).size(px(15.)))
        .child(title)
}

#[derive(Clone)]
struct Drag(Target);

impl Render for Drag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .p_1()
            .bg(rgb(SURFACE))
            .rounded_md()
            .text_color(rgb(TEXT))
            .text_xs()
            .child(self.0.path().to_owned())
    }
}

fn menu(
    mut menu: PopupMenu,
    owner: &WeakEntity<Workspace>,
    target: &Target,
    pinned: bool,
) -> PopupMenu {
    if let Target::Page(page) = target {
        let owner = owner.clone();
        let id = page.id.clone();
        menu = menu
            .item(
                PopupMenuItem::new(if pinned { "Unpin" } else { "Pin" }).on_click(
                    move |_, _, cx| {
                        let _ = owner.update(cx, |ws, cx| {
                            let tree = &mut ws.knowledge.tree;
                            tree.data.toggle_pin(id.clone());
                            tree.rebuild(cx);
                            cx.notify();
                        });
                    },
                ),
            )
            .separator();
    }
    let mut items = vec![];
    if let Target::Folder(path) = target {
        items.push(("New Document…", Action::New(path.clone())));
        items.push(("New Folder…", Action::Folder(path.clone())));
    }
    items.extend([
        ("Rename…", Action::Rename(target.clone())),
        ("Move to…", Action::Move(target.clone(), String::new())),
        ("Delete…", Action::Delete(target.clone())),
    ]);
    for (title, action) in items {
        let owner = owner.clone();
        menu = menu.item(PopupMenuItem::new(title).on_click(move |_, w, cx| {
            let _ = owner.update(cx, |ws, cx| ws.explorer_prompt(action.clone(), w, cx));
        }));
    }
    menu
}

impl Explorer {
    fn target(&self, i: usize) -> Option<Target> {
        match &self.rows.get(i)?.item {
            Item::Page(id, _) => self
                .data
                .note(id)
                .cloned()
                .map(|p| Target::Page(Box::new(p))),
            Item::Folder(path, ..) if path != kn::ATTACHMENTS_FOLDER_NAME => {
                Some(Target::Folder(path.clone()))
            }
            _ => None,
        }
    }

    fn select_row(&mut self, i: usize) {
        if i < self.rows.len() {
            self.cursor = Some(i);
            self.scroll.scroll_to_item(i, ScrollStrategy::Nearest);
        }
    }

    fn step(&mut self, down: bool) {
        let next = if down {
            (self.cursor.map_or(0, |i| i + 1)..self.rows.len())
                .find(|&i| self.rows[i].item != Item::Label)
        } else {
            (0..self.cursor.unwrap_or(self.rows.len()))
                .rev()
                .find(|&i| self.rows[i].item != Item::Label)
        };
        if let Some(i) = next {
            self.select_row(i);
        }
    }

    fn fold(&mut self, path: String, open: bool, cx: &App) {
        let index = self.cursor;
        if open {
            self.data.preferences.expanded.insert(path);
        } else {
            self.data.preferences.expanded.remove(&path);
        }
        self.rebuild(cx);
        self.cursor = index.filter(|i| *i < self.rows.len());
    }
}

impl Workspace {
    pub(in crate::shell) fn knowledge_explorer(&self, cx: &mut Context<Self>) -> Div {
        let tree = &self.knowledge.tree;
        let filtering = !tree.filter.read(cx).value().trim().is_empty();
        let modes =
            bar()
                .rounded(px(6.))
                .mt_2()
                .p(px(3.))
                .bg(rgb(hig::SUNKEN))
                .mb(px(6.))
                .children([(false, "Yours"), (true, "Personas")].into_iter().map(
                    |(agent, title)| {
                        bar()
                            .id(title)
                            .justify_center()
                            .min_h(rems(1.5))
                            .flex_1()
                            .rounded(px(4.))
                            .cursor_pointer()
                            .when(tree.agent == agent, |s| {
                                s.bg(rgb(BORDER)).text_color(rgb(TEXT))
                            })
                            .child(title)
                            .on_click(
                                cx.listener(move |ws, _, w, cx| ws.explorer_mode(agent, w, cx)),
                            )
                    },
                ));
        let filter = div()
            .mb(px(6.))
            .flex_shrink_0()
            .rounded(px(6.))
            .border_1()
            .border_color(rgb(BORDER))
            .bg(rgb(crate::shell::SIDE))
            .capture_action(cx.listener(|ws, _: &input::MoveDown, _, cx| {
                ws.knowledge.tree.step(true);
                cx.notify();
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|ws, _: &input::MoveUp, _, cx| {
                ws.knowledge.tree.step(false);
                cx.notify();
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|ws, _: &input::Enter, w, cx| {
                ws.explorer_activate(w, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|ws, _: &input::Escape, w, cx| {
                ws.knowledge.tree.reset_filter(w, cx);
                w.focus(&ws.knowledge.tree.focus, cx);
                cx.notify();
                cx.stop_propagation();
            }))
            .child(
                Input::new(&tree.filter)
                    .aria_label("Filter pages")
                    .appearance(false)
                    .prefix(Icon::new(Glyph::ListFilter).size(px(12.)))
                    .small()
                    .cleanable(true),
            );
        let k = &self.knowledge;
        let home = k.id.is_none() && !k.graph_open;
        let nav = |name, icon, active: bool| {
            link(name, icon).when(active, |v| {
                v.bg(rgb(SOFT))
                    .text_color(rgb(BLUE))
                    .border_l_2()
                    .border_color(rgb(BLUE))
                    .font_weight(FontWeight::SEMIBOLD)
            })
        };
        let inbox = k.home.inbox_count();
        let today = jiff::Zoned::now().date().to_string();
        let shortcuts = div()
            .id("kn-shortcuts")
            .overflow_y_scroll()
            .max_h(relative(0.38))
            .min_h(rems(1.75))
            .child(
                bar()
                    .child(
                        nav("Home", Glyph::House, home && k.home.showing(Pane::Home))
                            .flex_1()
                            .on_click(
                                cx.listener(|ws, _, w, cx| ws.go_note(Destination::Home, w, cx)),
                            ),
                    )
                    .child(self.explorer_tools(cx)),
            )
            .when(!filtering && !tree.agent, |v| {
                v.child(
                    nav(
                        "Today",
                        Glyph::CalendarDays,
                        k.page["path"] == format!("Daily/{today}") && !k.graph_open,
                    )
                    .on_click(cx.listener(|ws, _, w, cx| ws.explorer_prompt(Action::Today, w, cx))),
                )
                .child(
                    nav("Inbox", Glyph::Inbox, home && k.home.showing(Pane::Inbox))
                        .when(inbox > 0, |v| {
                            v.child(div().flex_1())
                                .child(div().text_xs().child(inbox.to_string()))
                        })
                        .on_click(cx.listener(|ws, _, w, cx| {
                            ws.go_note(Destination::Browse(Pane::Inbox), w, cx)
                        })),
                )
                .child(
                    nav("Graph", Glyph::Network, k.graph_open)
                        .on_click(cx.listener(|ws, _, w, cx| ws.show_graph(w, cx))),
                )
            });
        let list = uniform_list(
            "kn-tree",
            tree.rows.len(),
            cx.processor(|ws, range: std::ops::Range<usize>, _, cx| {
                range.map(|i| ws.explorer_row(i, cx)).collect::<Vec<_>>()
            }),
        )
        .flex_1()
        .min_h_0()
        .when(!tree.rows.is_empty(), |list| list.min_h(rems(2.)))
        .w_full()
        .track_scroll(&tree.scroll);

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .text_size(rems(0.8125))
            .text_color(rgb(MUTED))
            .track_focus(&tree.focus)
            .on_key_down(cx.listener(Self::explorer_key))
            .on_drop(cx.listener(|ws, drag: &Drag, w, cx| {
                if actions::destination(&drag.0, "").is_ok() {
                    ws.explorer_prompt(Action::Move(drag.0.clone(), String::new()), w, cx);
                    cx.stop_propagation();
                }
            }))
            .child(modes)
            .child(shortcuts)
            .when(tree.show_filter || filtering, |d| {
                d.child(bar().mt_1().child(filter.flex_1().min_w_0()).child(
                    icon_button("Close filter", Glyph::X).on_click(cx.listener(|s, _, w, cx| {
                        s.knowledge.tree.reset_filter(w, cx);
                        w.focus(&s.knowledge.tree.focus, cx);
                        cx.notify()
                    })),
                ))
            })
            .when_some(tree.error.clone(), |v, e| {
                v.child(div().text_color(rgb(RED)).py_1().child(e)).child(
                    Button::new("kn-retry")
                        .ghost()
                        .small()
                        .label("Retry")
                        .on_click(cx.listener(|ws, _, w, cx| ws.refresh_explorer(w, cx))),
                )
            })
            .when(tree.loading, |v| {
                v.child(
                    div()
                        .px_1()
                        .py_1()
                        .text_color(rgb(DIM))
                        .child("Loading pages…"),
                )
            })
            .when(
                !tree.loading
                    && tree.error.is_none()
                    && (tree.rows.is_empty() || (!filtering && tree.data.notes.is_empty())),
                |v| {
                    v.child(div().p_2().text_color(rgb(DIM)).child(if filtering {
                        "No matches"
                    } else {
                        "No pages yet"
                    }))
                },
            )
            .child(list)
            .when(!tree.agent && !filtering, |v| {
                v.child(
                    bar()
                        .mt_1()
                        .child(self.explorer_heading("Bases", cx))
                        .child(icon_button("Open Bases", Glyph::Plus).on_click(
                            cx.listener(|ws, _, w, cx| ws.go_note(Destination::Bases, w, cx)),
                        )),
                )
                .when(!tree.data.preferences.collapsed.contains("Bases"), |v| {
                    v.child(
                        nav(
                            "All notes",
                            Glyph::Table,
                            home && k.home.showing(Pane::Table),
                        )
                        .on_click(
                            cx.listener(|ws, _, w, cx| ws.go_note(Destination::AllNotes, w, cx)),
                        ),
                    )
                })
            })
            .when_some(tree.dialog.as_ref(), |v, action| {
                v.child(self.explorer_overlay(action, cx))
            })
    }

    fn focus_tree_filter(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let tree = &mut self.knowledge.tree;
        tree.show_filter = true;
        tree.filter.update(cx, |s, cx| s.focus(w, cx));
        cx.notify()
    }

    fn explorer_heading(&self, title: &'static str, cx: &mut Context<Self>) -> Stateful<Div> {
        let folded = self
            .knowledge
            .tree
            .data
            .preferences
            .collapsed
            .contains(title);
        bar()
            .id(title)
            .aria_label(format!(
                "{} {title}",
                if folded { "Expand" } else { "Collapse" }
            ))
            .flex_1()
            .pl_1()
            .min_h(rems(1.625))
            .cursor_pointer()
            .text_color(rgb(DIM))
            .font_weight(FontWeight::SEMIBOLD)
            .text_xs()
            .child(title)
            .child(
                Icon::new(if folded {
                    Glyph::ChevronRight
                } else {
                    Glyph::ChevronDown
                })
                .size(px(12.)),
            )
            .on_click(cx.listener(move |ws, _, _, cx| {
                let tree = &mut ws.knowledge.tree;
                let collapsed = &mut tree.data.preferences.collapsed;
                if !collapsed.remove(title) {
                    collapsed.insert(title.into());
                }
                tree.rebuild(cx);
                cx.notify()
            }))
    }

    fn explorer_tools(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let owner = cx.weak_entity();
        icon_button("Knowledge shortcuts", Glyph::Ellipsis).dropdown_menu(move |mut m, _, _| {
            for (title, action) in [
                ("New document…", Action::New(String::new())),
                ("Quick capture…", Action::Capture),
                ("New folder…", Action::Folder(String::new())),
            ] {
                let owner = owner.clone();
                m = m.item(PopupMenuItem::new(title).on_click(move |_, w, cx| {
                    let _ = owner.update(cx, |s, cx| s.explorer_prompt(action.clone(), w, cx));
                }));
            }
            m = m.separator();
            for (title, pane) in [
                ("Documents", Pane::Documents),
                ("Decks", Pane::Decks),
                ("Designs", Pane::Designs),
                ("Canvases", Pane::Canvases),
                ("Sheets", Pane::Sheets),
            ] {
                let owner = owner.clone();
                m = m.item(PopupMenuItem::new(title).on_click(move |_, w, cx| {
                    let _ = owner.update(cx, |s, cx| {
                        s.go_note(Destination::Browse(pane.clone()), w, cx)
                    });
                }));
            }
            m = m.separator();
            for (title, handler) in [
                (
                    "Search contents…",
                    Self::explorer_search as fn(&mut Self, &mut Window, &mut Context<Self>),
                ),
                ("Filter pages", Self::focus_tree_filter),
                ("Expand all folders", Self::expand_folders),
                ("Collapse all folders", Self::collapse_folders),
                ("Refresh pages", Self::refresh_explorer),
            ] {
                let owner = owner.clone();
                m = m.item(PopupMenuItem::new(title).on_click(move |_, w, cx| {
                    let _ = owner.update(cx, |s, cx| {
                        handler(s, w, cx);
                        cx.notify()
                    });
                }));
            }
            m
        })
    }
    fn expand_folders(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let tree = &mut self.knowledge.tree;
        let root = kn::build_tree(&tree.data.notes, &tree.data.files, true, !tree.agent);
        tree.data.preferences.collapsed.remove("Folders");
        tree.data.preferences.expanded = kn::folder_paths(&root).into_iter().collect();
        tree.rebuild(cx)
    }
    fn collapse_folders(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let tree = &mut self.knowledge.tree;
        tree.data.preferences.expanded.clear();
        tree.data.show_all = false;
        tree.reset_filter(w, cx)
    }
    fn explorer_row(&self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let tree = &self.knowledge.tree;
        let Some(row) = tree.rows.get(i) else {
            return div().into_any_element();
        };
        let base = bar().w_full().min_h(rems(1.75)).rounded(px(5.)).pr(px(4.));
        if row.item == Item::Label {
            let folders = row.title == "Folders";
            return base
                .child(self.explorer_heading(if folders { "Folders" } else { "Pinned" }, cx))
                .when(folders, |v| {
                    v.child(
                        icon_button("Filter pages", Glyph::Search)
                            .debug_selector(|| "kn-filter-pages".into())
                            .on_click(cx.listener(|ws, _, w, cx| ws.focus_tree_filter(w, cx))),
                    )
                    .child(
                        icon_button("New folder", Glyph::FolderPlus).on_click(cx.listener(
                            |ws, _, w, cx| ws.explorer_prompt(Action::Folder(String::new()), w, cx),
                        )),
                    )
                })
                .into_any_element();
        }
        let mut left = 6.;
        let mut tip = row.title.clone();
        let mut active = false;
        let mut pinned = false;
        let mut content = base;
        let mut tail = bar();
        match &row.item {
            Item::Page(id, pin) => {
                active = self.knowledge.id.as_ref() == Some(id);
                pinned = tree.data.preferences.pins.contains(id);
                if *pin {
                    content =
                        content.child(Icon::new(Glyph::Pin).size(px(12.)).text_color(rgb(BLUE)));
                } else {
                    left = 28.;
                }
                if let Some(n) = tree.data.note(id) {
                    tip = kn::display_title(n);
                    if n.word_count > 0 {
                        tip.push_str(&format!(
                            " · {}",
                            kn::format_word_count_tooltip(n.word_count)
                        ));
                    }
                    if n.pending > 0 {
                        tail = tail.child(div().size(px(6.)).rounded_full().bg(rgb(hig::ORANGE)));
                    }
                    let icon = match n.kind.as_str() {
                        "sheet" => Some(Glyph::Table),
                        "deck" => Some(Glyph::Presentation),
                        "design" => Some(Glyph::PenTool),
                        _ => None,
                    };
                    if let Some(icon) = icon {
                        tail = tail.child(Icon::new(icon).size(px(11.)));
                    }
                }
            }
            Item::Folder(path, count, open) => {
                tip = path.clone();
                let inbox = path == "Inbox";
                let assets = path == kn::ATTACHMENTS_FOLDER_NAME;
                content = content
                    .text_color(rgb(TEXT))
                    .font_weight(FontWeight::MEDIUM)
                    .child(
                        Icon::new(if *open {
                            Glyph::ChevronDown
                        } else {
                            Glyph::ChevronRight
                        })
                        .size(px(10.))
                        .text_color(rgb(DIM)),
                    )
                    .child(
                        Icon::new(if inbox {
                            Glyph::Inbox
                        } else if assets {
                            Glyph::Paperclip
                        } else {
                            Glyph::Folder
                        })
                        .size(px(13.))
                        .text_color(rgb(if inbox || assets { BLUE } else { MUTED })),
                    );
                if *count > 0 {
                    tail = tail.child(
                        div()
                            .text_xs()
                            .text_color(rgb(DIM))
                            .when(inbox || row.title == "Proposed", |v| {
                                v.px_1().rounded_full().bg(rgb(SOFT)).text_color(rgb(BLUE))
                            })
                            .child(count.to_string()),
                    );
                }
            }
            Item::File(_) => content = content.child(Icon::new(Glyph::Paperclip).size(px(12.))),
            Item::More => content = content.text_color(rgb(BLUE)),
            Item::Label => unreachable!(),
        }
        if row.shared {
            tail = tail.child(Icon::new(Glyph::Users).size(px(11.)));
        }
        let mut element = content
            .id(("kn-row", i))
            .debug_selector({
                let title = row.title.clone();
                move || format!("tree-item-{title}")
            })
            .group("kn-row")
            .cursor_pointer()
            .aria_label(tip.clone())
            .pl(px((left + row.depth as f32 * 12.).min(76.)))
            .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
            .when(active, |s| {
                s.bg(rgb(SOFT))
                    .text_color(rgb(TEXT))
                    .font_weight(FontWeight::SEMIBOLD)
            })
            .when(tree.cursor == Some(i), |s| {
                s.bg(rgb(SOFT)).text_color(rgb(TEXT))
            })
            .hover(|s| s.bg(rgb(HOVER)))
            .child(div().flex_1().min_w_0().truncate().child(row.title.clone()))
            .child(tail)
            .on_click(cx.listener(move |ws, _, w, cx| {
                ws.knowledge.tree.cursor = Some(i);
                w.focus(&ws.knowledge.tree.focus, cx);
                ws.explorer_activate(w, cx);
            }));
        let Some(target) = tree.target(i) else {
            return element.into_any_element();
        };
        let owner = cx.weak_entity();
        let popup = target.clone();
        let more = Button::new(("kn-more", i))
            .ghost()
            .small()
            .icon(Icon::new(Glyph::Ellipsis).size(px(13.)))
            .w(px(16.))
            .h(px(18.))
            .accessibility_label("More actions")
            .dropdown_menu(move |m, _, _| menu(m, &owner, &popup, pinned));
        element = element
            .child(
                div()
                    .opacity(0.)
                    .group_hover("kn-row", |s| s.opacity(1.))
                    .child(more)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
            )
            .on_drag(Drag(target.clone()), |drag, _, _, cx| {
                cx.new(|_| drag.clone())
            });
        let folder = match &target {
            Target::Page(_) => kn::parent_of(target.path()),
            Target::Folder(path) => path.clone(),
        };
        let owner = cx.weak_entity();
        element
            .drag_over::<Drag>(|s, _, _, _| s.bg(rgb(SOFT)))
            .on_drop(cx.listener(move |ws, d: &Drag, w, cx| {
                if actions::destination(&d.0, &folder).is_ok() {
                    ws.explorer_prompt(Action::Move(d.0.clone(), folder.clone()), w, cx);
                }
                cx.stop_propagation();
            }))
            .context_menu(move |m, _, _| menu(m, &owner, &target, pinned))
            .into_any_element()
    }

    fn explorer_activate(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let tree = &mut self.knowledge.tree;
        if tree.cursor.is_none() {
            tree.step(true);
        }
        let Some(item) = tree
            .cursor
            .and_then(|i| tree.rows.get(i))
            .map(|r| r.item.clone())
        else {
            return;
        };
        match item {
            Item::Page(id, _) => {
                tree.data.reveal_note(&id);
                tree.rebuild(cx);
                self.open_note(id, w, cx);
            }
            Item::Folder(path, _, open) => {
                if tree.filter.read(cx).value().trim().is_empty() {
                    tree.fold(path, !open, cx);
                } else {
                    tree.data.preferences.expanded.insert(path.clone());
                    tree.data.reveal(&path);
                    tree.reset_filter(w, cx);
                    if let Some(i) = tree
                        .rows
                        .iter()
                        .position(|r| matches!(&r.item,Item::Folder(p,..) if p==&path))
                    {
                        tree.select_row(i);
                    }
                }
            }
            Item::More => {
                tree.data.show_all = true;
                tree.rebuild(cx);
            }
            Item::File(id) => self.explorer_preview(id, w, cx),
            Item::Label => {}
        }
        cx.notify();
    }

    fn explorer_key(&mut self, e: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        let tree = &mut self.knowledge.tree;
        if !tree.focus.is_focused(w) {
            return;
        }
        let key = e.keystroke.key.as_str();
        if key == "escape" {
            if tree.dialog.is_some() {
                self.explorer_dismiss(w, cx);
            } else {
                tree.reset_filter(w, cx);
            }
        } else if tree.dialog.is_some() {
            return;
        } else {
            let row = tree.cursor.and_then(|i| tree.rows.get(i));
            match key {
                "up" | "down" => tree.step(key == "down"),
                "enter" | "space" => self
                    .with_tab_modifier(e.keystroke.modifiers.secondary(cx), |s| {
                        s.explorer_activate(w, cx)
                    }),
                "left" | "right" => {
                    let Some(row) = row else {
                        return;
                    };
                    if let Item::Folder(path, _, open) = &row.item
                        && *open == (key == "left")
                    {
                        tree.fold(path.clone(), !*open, cx);
                    } else if key == "right" {
                        if matches!(row.item, Item::Folder(..)) {
                            tree.step(true);
                        }
                    } else if let Some(i) = tree.cursor
                        && let Some(j) = tree.rows[..i].iter().rposition(|r| {
                            r.depth < row.depth && matches!(r.item, Item::Folder(..))
                        })
                    {
                        tree.select_row(j);
                    }
                }
                "p" if e.keystroke.modifiers.secondary(cx) => {
                    if let Some(Item::Page(id, _)) = row.map(|r| &r.item) {
                        tree.data.toggle_pin(id.clone());
                        tree.rebuild(cx);
                    }
                }
                "f2" | "delete" | "backspace" => {
                    let Some(target) = tree.cursor.and_then(|i| tree.target(i)) else {
                        return;
                    };
                    let action = if key == "f2" {
                        Action::Rename(target)
                    } else {
                        Action::Delete(target)
                    };
                    self.explorer_prompt(action, w, cx);
                }
                "/" => self.focus_tree_filter(w, cx),
                _ => return,
            }
        }
        cx.notify();
        cx.stop_propagation();
    }
}
