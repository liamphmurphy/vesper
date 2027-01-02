use super::*;
use crate::live::media::Preview;
use std::sync::Arc;
use vesper_client_api::generated::domain_schemas::{
    DomainInt, KnowledgeAttachment, KnowledgeHeadingRow, KnowledgeOutlineHeading, KnowledgePageKind,
};
use vesper_client_knowledge::{
    editor::{syntax, utf16},
    panels::quick_switcher::{self as qs, KlQsTargetKind as Hit, KlQuickSwitcherScope as Scope},
};

const SCOPES: [Scope; 4] = [
    Scope::All,
    Scope::Pages,
    Scope::Headings,
    Scope::Attachments,
];

#[derive(Default)]
pub(super) struct Picker {
    epoch: u64,
    scope: usize,
    index: usize,
    scroll: ScrollHandle,
    headings: Vec<KnowledgeHeadingRow>,
    search: Option<Vec<Note>>,
    waiting: bool,
    preview: Option<Result<Preview, &'static str>>,
    jump: Option<Subscription>,
}

impl Picker {
    pub(super) fn reset(&mut self) {
        self.index = 0;
        self.scroll.scroll_to_item(0);
    }

    pub(super) fn clear(&mut self) {
        *self = Self {
            epoch: self.epoch + 1,
            ..Default::default()
        };
    }

    fn choose(&mut self, scope: usize) {
        self.scope = scope;
        self.reset();
    }
}

#[derive(Clone)]
enum Destination {
    Note(String),
    Heading(String, String, usize),
    File(String),
}

struct Match {
    title: String,
    detail: String,
    badge: Option<String>,
    dest: Destination,
}

pub(super) fn headings(text: &str) -> Vec<KnowledgeOutlineHeading> {
    syntax::scan_headings(text)
        .into_iter()
        .enumerate()
        .filter_map(|(i, t)| {
            let syntax::SyntaxKind::Heading { level } = t.kind else {
                return None;
            };
            Some(KnowledgeOutlineHeading {
                text: utf16::utf16_slice(text, t.content_range).to_string(),
                level: DomainInt(level as i64),
                index: DomainInt(i as i64),
                utf16_location: DomainInt(t.content_range.location as i64),
                utf16_length: DomainInt(t.content_range.length as i64),
                ..Default::default()
            })
        })
        .collect()
}

fn jump(
    editor: &Entity<EditorState>,
    title: &str,
    index: usize,
    w: &mut Window,
    cx: &mut Context<Workspace>,
) {
    editor.update(cx, |s, cx| {
        let text = s.value();
        let list = headings(&text);
        let Some(h) = list
            .get(index)
            .filter(|h| h.text == title)
            .or_else(|| list.iter().find(|h| h.text == title))
            .or_else(|| list.get(index))
        else {
            return;
        };
        let (start, end) = utf16::utf16_range_to_byte_range(
            &text,
            utf16::Utf16Range::new(h.utf16_location.0 as usize, h.utf16_length.0 as usize),
        );
        s.set_selected_range(start..end, cx);
        s.focus(w, cx);
    });
}

impl Workspace {
    pub(in crate::shell) fn quick_switch(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let tree = &mut self.knowledge.tree;
        if tree.busy {
            return;
        }
        // The compact shell normally hides this sidebar behind the inspector.
        if self.knowledge.panel && w.viewport_size().width < px(950.) {
            tree.restore_panel = true;
            self.knowledge.panel = false;
        }
        self.sidebar_open = true;
        self.searching = false;
        self.area = sidebar::Area::Knowledge;
        tree.picker.clear();
        let epoch = tree.picker.epoch;
        let path = format!("{API}/headings?include_agent={}", tree.agent);
        self.explorer_prompt(Action::Switch, w, cx);
        self.note_request(Method::GET, path, None, w, cx, move |ws, res, _, _| {
            let tree = &mut ws.knowledge.tree;
            if tree.picker.epoch != epoch {
                return;
            }
            match res.and_then(|mut v| {
                serde_json::from_value::<Vec<KnowledgeHeadingRow>>(
                    v.get_mut("headings").ok_or("Missing headings")?.take(),
                )
                .map_err(|_| "Invalid headings")
            }) {
                Ok(list) => tree.picker.headings = list,
                Err(e) => tree.problem = Some(e.into()),
            }
        });
    }

    pub(super) fn explorer_search(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.knowledge.tree.picker.clear();
        self.knowledge.tree.picker.search = Some(vec![]);
        self.explorer_prompt(Action::Switch, w, cx);
        self.knowledge.tree.field.update(cx, |s, cx| {
            s.set_placeholder("Search page contents…", w, cx)
        });
    }

    pub(super) fn explorer_search_contents(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let tree = &mut self.knowledge.tree;
        let picker = &mut tree.picker;
        if picker.search.is_none() {
            return;
        }
        picker.epoch += 1;
        let epoch = picker.epoch;
        picker.search = Some(vec![]);
        let query = tree.field.read(cx).value();
        picker.waiting = !query.trim().is_empty();
        if !picker.waiting {
            return;
        }
        let path = list_path(tree.agent, 0, query.trim());
        cx.spawn_in(w, async move |ws, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(180))
                .await;
            let _ = ws.update_in(cx, |ws, w, cx| {
                if ws.knowledge.tree.picker.epoch != epoch {
                    return;
                }
                ws.note_request(Method::GET, path, None, w, cx, move |ws, res, _, _| {
                    let tree = &mut ws.knowledge.tree;
                    if tree.picker.epoch != epoch {
                        return;
                    }
                    tree.picker.waiting = false;
                    let batch = res.and_then(|v| {
                        serde_json::from_value::<PageBatch>(v).map_err(|_| "Invalid search results")
                    });
                    match batch {
                        Ok(batch) => {
                            if batch.has_more {
                                tree.problem = Some(
                                    "Showing 200 matches. Refine your search for more.".into(),
                                );
                            }
                            tree.picker.search = Some(batch.rows);
                        }
                        Err(e) => tree.problem = Some(e.into()),
                    }
                });
            });
        })
        .detach();
    }

    fn explorer_matches(&self, cx: &App) -> Vec<Match> {
        let note = &self.knowledge;
        let tree = &note.tree;
        let picker = &tree.picker;
        if let Some(notes) = &picker.search {
            return notes
                .iter()
                .map(|n| Match {
                    title: kn::display_title(n),
                    detail: format!("{} · {}", kn::folder_display(&n.path), n.summary),
                    badge: None,
                    dest: Destination::Note(n.id.clone()),
                })
                .collect();
        }
        let current = note.id.as_ref().filter(|id| {
            tree.data.note(id).is_some() && note.page["id"].as_str() == Some(id.as_str())
        });
        let pages = tree
            .data
            .notes
            .iter()
            .map(|n| qs::KlQsPageInput {
                id: n.id.clone(),
                display_title: kn::display_title(n),
                path: n.path.clone(),
                folder_display: kn::folder_display(&n.path),
                tags: kn::tags_of(&n.properties),
                summary: n.summary.clone(),
                kind: match n.kind.as_str() {
                    "design" => KnowledgePageKind::Design,
                    _ => KnowledgePageKind::Document,
                },
            })
            .collect();
        let visible = tree
            .data
            .notes
            .iter()
            .map(|n| n.id.as_str())
            .collect::<HashSet<_>>();
        let input = qs::KlQsSearchInput {
            scope: SCOPES[picker.scope],
            query: tree.field.read(cx).value().to_string(),
            pages,
            attachments: tree
                .data
                .files
                .iter()
                .map(|file| KnowledgeAttachment {
                    id: file.id.clone(),
                    filename: file.filename.clone(),
                    path: file.path.clone(),
                    content_type: file.content_type.clone(),
                    usage_count: DomainInt(file.usage_count),
                    ..Default::default()
                })
                .collect(),
            vault_headings: picker
                .headings
                .iter()
                .filter(|h| visible.contains(h.page_id.as_str()))
                .cloned()
                .collect(),
            current_page_id: current.cloned(),
            current_page_title: note.page["title"].as_str().map(str::to_owned),
            current_headings: if current.is_some() {
                headings(&note.editor.read(cx).value())
            } else {
                vec![]
            },
            limit: 40,
        };
        qs::search(&input)
            .into_iter()
            .filter_map(|r| {
                let i = r.target_index as usize;
                let dest = match r.target_kind {
                    Hit::Page => Destination::Note(input.pages.get(i)?.id.clone()),
                    Hit::Attachment => Destination::File(input.attachments.get(i)?.id.clone()),
                    Hit::CurrentHeading => {
                        Destination::Heading(current?.clone(), r.title.clone(), i)
                    }
                    Hit::VaultHeading => {
                        let h = input.vault_headings.get(i)?;
                        let index = input.vault_headings[..i]
                            .iter()
                            .filter(|prev| prev.page_id == h.page_id)
                            .count();
                        Destination::Heading(h.page_id.clone(), r.title.clone(), index)
                    }
                };
                Some(Match {
                    title: r.title,
                    detail: r.subtitle,
                    badge: r.badge,
                    dest,
                })
            })
            .collect()
    }

    fn explorer_pick(&mut self, dest: Destination, w: &mut Window, cx: &mut Context<Self>) {
        let (id, heading) = match dest {
            Destination::Note(id) => (id, None),
            Destination::Heading(id, title, i) => (id, Some((title, i))),
            Destination::File(id) => return self.explorer_preview(id, w, cx),
        };
        self.explorer_dismiss(w, cx);
        let tree = &mut self.knowledge.tree;
        tree.data.reveal_note(&id);
        tree.reset_filter(w, cx);
        if let Some(i) = tree
            .rows
            .iter()
            .position(|r| matches!(&r.item, Item::Page(p,_) if p==&id))
        {
            tree.scroll.scroll_to_item(i, ScrollStrategy::Nearest);
        }
        if self.knowledge.page["id"].as_str() != Some(&id)
            || self.knowledge.graph_open
            || self.nav.current() != NOTE
        {
            self.open_note(id.clone(), w, cx);
        }
        let Some((title, index)) = heading else {
            if self.knowledge.page["id"].as_str() == Some(&id) {
                self.knowledge.editor.update(cx, |s, cx| s.focus(w, cx));
            }
            return;
        };
        let note = &mut self.knowledge;
        if note.page["id"].as_str() == Some(&id) {
            jump(&note.editor, &title, index, w, cx);
        } else {
            // The parent replaces the editor entity when navigation completes.
            // Wait for that page, and cancel on intervening navigation.
            let generation = note.generation;
            let workspace = cx.entity();
            note.tree.picker.jump = Some(cx.observe_in(&workspace, w, move |ws, _, w, cx| {
                let note = &mut ws.knowledge;
                if note.error.is_some()
                    || note.generation > generation + 1
                    || (generation != note.generation && note.id.as_ref() != Some(&id))
                {
                    note.tree.picker.jump = None;
                    return;
                }
                if note.page["id"].as_str() == Some(&id) {
                    note.tree.picker.jump = None;
                    jump(&note.editor, &title, index, w, cx);
                }
            }));
        }
    }

    fn explorer_step(&mut self, forward: bool, cx: &mut Context<Self>) {
        let count = self.explorer_matches(cx).len();
        if count == 0 {
            return;
        }
        let picker = &mut self.knowledge.tree.picker;
        picker.index = (picker.index + if forward { 1 } else { count - 1 }) % count;
        picker.scroll.scroll_to_item(picker.index);
        cx.notify();
    }

    fn explorer_confirm(&mut self, create: bool, w: &mut Window, cx: &mut Context<Self>) {
        let tree = &self.knowledge.tree;
        let picker = &tree.picker;
        if picker.waiting || (tree.loading && !create && tree.data.notes.is_empty()) {
            return;
        }
        if !create {
            let mut hits = self.explorer_matches(cx);
            if !hits.is_empty() {
                let hit = hits.swap_remove(picker.index.min(hits.len() - 1));
                return self.explorer_pick(hit.dest, w, cx);
            }
            if tree.loading || tree.error.is_some() || tree.problem.is_some() {
                return;
            }
        }
        if picker.search.is_none() {
            let query = tree.field.read(cx).value();
            let title = query.trim().trim_matches(['#', '!']).trim();
            if title.is_empty() && !create {
                return;
            }
            let title = if title.is_empty() { "Untitled" } else { title };
            if let Some(error) = kn::name_error(title) {
                self.knowledge.tree.problem = Some(error);
                cx.notify();
                return;
            }
            self.explorer_create(title.into(), "Inbox".into(), w, cx);
        }
    }

    pub(super) fn explorer_picker(&self, cx: &mut Context<Self>) -> Div {
        let tree = &self.knowledge.tree;
        let picker = &tree.picker;
        let search = picker.search.is_some();
        let hits = self.explorer_matches(cx);
        let selected = picker.index.min(hits.len().saturating_sub(1));
        let query = tree.field.read(cx).value();
        let mut pane = div()
            .flex()
            .flex_col()
            .min_h_0()
            .capture_action(cx.listener(|ws, e: &input::Enter, w, cx| {
                ws.with_tab_modifier(e.secondary, |s| s.explorer_confirm(e.shift, w, cx));
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|ws, _: &input::MoveDown, _, cx| {
                ws.explorer_step(true, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|ws, _: &input::MoveUp, _, cx| {
                ws.explorer_step(false, cx);
                cx.stop_propagation();
            }))
            .on_key_down(cx.listener(|ws, e: &KeyDownEvent, _, cx| {
                if e.keystroke.modifiers.control && matches!(e.keystroke.key.as_str(), "p" | "n") {
                    ws.explorer_step(e.keystroke.key == "n", cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .flex()
                    .h(px(44.))
                    .px_3()
                    .items_center()
                    .border_b_1()
                    .border_color(rgb(BORDER))
                    .child(
                        Input::new(&tree.field)
                            .aria_label(if search {
                                "Search contents"
                            } else {
                                "Quick switcher"
                            })
                            .appearance(false)
                            .cleanable(true)
                            .prefix(Icon::new(Glyph::Search).text_color(rgb(BLUE))),
                    ),
            );
        if !search {
            pane = pane
                .capture_action(cx.listener(|ws, _: &input::IndentInline, _, cx| {
                    let p = &mut ws.knowledge.tree.picker;
                    p.choose((p.scope + 1) % 4);
                    cx.stop_propagation();
                    cx.notify();
                }))
                .capture_action(cx.listener(|ws, _: &input::OutdentInline, _, cx| {
                    let p = &mut ws.knowledge.tree.picker;
                    p.choose((p.scope + 3) % 4);
                    cx.stop_propagation();
                    cx.notify();
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .px_3()
                        .py_1()
                        .gap_1()
                        .bg(rgb(BG))
                        .text_color(rgb(MUTED))
                        .text_size(px(12.))
                        .children(
                            ["All", "Docs", "# Headings", "! Attachments"]
                                .into_iter()
                                .enumerate()
                                .map(|(i, label)| {
                                    div()
                                        .id(("kn-scope", i))
                                        .tab_index(0)
                                        .role(Role::Button)
                                        .aria_label(label)
                                        .px_2()
                                        .py_1()
                                        .cursor_pointer()
                                        .rounded_full()
                                        .when(i == picker.scope, |s| {
                                            s.bg(rgb(SOFT)).text_color(rgb(TEXT))
                                        })
                                        .focus(|s| s.border_2().border_color(rgb(BLUE)))
                                        .hover(|s| s.bg(rgb(HOVER)))
                                        .child(label)
                                        .on_click(cx.listener(move |ws, _, w, cx| {
                                            ws.knowledge.tree.picker.choose(i);
                                            ws.knowledge
                                                .tree
                                                .field
                                                .update(cx, |s, cx| s.focus(w, cx));
                                            cx.notify();
                                        }))
                                }),
                        )
                        .child(div().flex_1())
                        .child("Tab to switch"),
                );
        }
        if hits.is_empty() {
            pane =
                pane.child(
                    div()
                        .p_4()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_2()
                        .text_color(rgb(MUTED))
                        .child(if picker.waiting {
                            "Searching…"
                        } else if query.trim().is_empty() {
                            "Start typing to search Knowledge."
                        } else {
                            "No matches"
                        })
                        .when(
                            !search && !query.trim().trim_matches(['#', '!']).trim().is_empty(),
                            |v| {
                                v.child(
                                    Button::new("kn-create-result")
                                        .small()
                                        .primary()
                                        .label("Create document")
                                        .on_click(cx.listener(|ws, _, w, cx| {
                                            ws.explorer_confirm(true, w, cx)
                                        })),
                                )
                            },
                        ),
                );
        } else {
            pane = pane.child(
                div()
                    .id("kn-results")
                    .overflow_y_scroll()
                    .min_h_0()
                    .max_h(px(340.))
                    .track_scroll(&picker.scroll)
                    .p_1()
                    .children(hits.into_iter().enumerate().map(|(i, hit)| {
                        let icon = match hit.dest {
                            Destination::Note(_) => Glyph::FileText,
                            Destination::File(_) => Glyph::Paperclip,
                            Destination::Heading(..) => Glyph::Hash,
                        };
                        div()
                            .id(("kn-hit", i))
                            .flex()
                            .items_center()
                            .gap_2()
                            .h(px(46.))
                            .px_2()
                            .rounded(px(7.))
                            .cursor_pointer()
                            .when(i == selected, |v| v.bg(rgb(SOFT)))
                            .child(
                                Icon::new(icon)
                                    .size(px(14.))
                                    .text_color(rgb(if i == selected { BLUE } else { MUTED })),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(div().truncate().child(hit.title))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(12.))
                                            .text_color(rgb(DIM))
                                            .child(hit.detail),
                                    ),
                            )
                            .when_some(hit.badge, |v, b| {
                                v.child(div().text_xs().text_color(rgb(MUTED)).child(b))
                            })
                            .on_hover(cx.listener(move |ws, hovered: &bool, _, cx| {
                                if *hovered {
                                    ws.knowledge.tree.picker.index = i;
                                    cx.notify();
                                }
                            }))
                            .on_click(cx.listener(move |ws, _, w, cx| {
                                ws.explorer_pick(hit.dest.clone(), w, cx)
                            }))
                    })),
            );
        }
        pane.when_some(tree.problem.clone(), |v, e| {
            v.child(div().p_2().text_color(rgb(RED)).child(e))
        })
        .child(
            div()
                .bg(rgb(BG))
                .px_3()
                .py_2()
                .text_size(px(12.))
                .text_color(rgb(MUTED))
                .child(if search {
                    "↑ ↓  Select     ↵  Open     Esc  Close"
                } else {
                    "↑ ↓  Select     ↵  Open     ⇧ ↵  New doc in Inbox     Esc  Close"
                }),
        )
    }

    pub(in crate::shell::knowledge) fn explorer_preview(
        &mut self,
        id: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !valid(&id) {
            return;
        }
        self.knowledge.tree.picker.clear();
        self.explorer_prompt(Action::Preview(id.clone()), w, cx);
        let picker = &mut self.knowledge.tree.picker;
        let epoch = picker.epoch;
        let Some(client) = &self.client else {
            picker.preview = Some(Err("Not connected"));
            return;
        };
        let rx = client.preview(format!("{API}/assets/{id}"));
        cx.spawn_in(w, async move |ws, cx| {
            let preview = rx.recv().await.unwrap_or(Err("Session closed"));
            let _ = ws.update_in(cx, |ws, _, cx| {
                let picker = &mut ws.knowledge.tree.picker;
                if epoch == picker.epoch {
                    picker.preview = Some(preview);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn explorer_file_view(&self, id: &str, cx: &mut Context<Self>) -> Div {
        let tree = &self.knowledge.tree;
        let mut view = div().flex().flex_col().gap_2().min_h_0().p_3();
        if let Some(file) = tree.data.files.iter().find(|f| f.id == id) {
            view = view
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .truncate()
                        .child(file.filename.clone()),
                )
                .child(div().text_color(rgb(MUTED)).child(format!(
                    "{} · {} · {} uses",
                    file.content_type,
                    kn::format_byte_count(file.size_bytes),
                    file.usage_count
                )));
        }
        let preview = div().id("kn-preview").overflow_y_scroll().max_h(px(310.));
        view.child(match &tree.picker.preview {
            None => preview.child("Loading…"),
            Some(Err(e)) => preview.child(*e),
            Some(Ok(Preview::Text(text))) => preview.child(text.clone()),
            Some(Ok(Preview::Png(bytes))) => preview.child(crate::shell::style::preview(
                Arc::new(Image::from_bytes(ImageFormat::Png, bytes.clone())),
                300.,
            )),
        })
        .child(
            Button::new("kn-close-preview")
                .small()
                .label("Close")
                .on_click(cx.listener(|ws, _, w, cx| ws.explorer_dismiss(w, cx))),
        )
    }
}
