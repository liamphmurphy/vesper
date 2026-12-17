use super::*;
use crate::shell::style as hig;
use gpui_component::input::InputEvent;
use std::{
    collections::{HashSet, VecDeque},
    sync::Arc,
};
use vesper_client_knowledge::panels::{
    library as logic,
    library_selection::{KlLibrarySelectionState, KlSelectionModifier, tap_modifier},
};
mod detail;
mod study;
pub(super) use study::card_source;
mod files;
mod selection;
pub(super) use files::open_reader;
#[cfg(target_os = "macos")]
pub(in crate::shell) use files::reader_mode;
#[cfg(target_os = "macos")]
pub(super) use files::{reader_at, reader_process};
mod fridge;
pub(super) const KINDS: [(&str, &str); 9] = [
    ("image", "Images"),
    ("video", "Videos"),
    ("audio", "Audio"),
    ("file", "Files"),
    ("export", "Exports"),
    ("diagram", "Diagrams"),
    ("link", "Links"),
    ("document", "Documents"),
    ("moment", "Fridge"),
];
pub(super) const PROJECTS: [(&str, &str); 8] = [
    ("all", "All documents"),
    ("prd", "PRDs"),
    ("spec", "Specs"),
    ("adr", "Decisions"),
    ("report", "Reports"),
    ("design", "Designs"),
    ("note", "Notes"),
    ("mockup", "Mockups"),
];
type Photo = Result<Arc<Image>, &'static str>;
pub(super) struct Library {
    text_size: u8,
    serif: bool,
    hide_notes: bool,
    ink: &'static str,
    removal: Option<Task<()>>,
    pub(super) items: Vec<Value>,
    pub(super) visible: Vec<usize>,
    pub(super) generation: u64,
    pub(super) moment: fridge::Moment,
    filter: Entity<InputState>,
    cues: Entity<InputState>,
    filtered_position: ScrollHandle,
    pub(super) cards: Entity<InputState>,
    pub(super) card_query: String,
    card_search: Option<Task<()>>,
    name: Entity<InputState>,
    pub(super) kind: &'static str,
    pub(super) projects: bool,
    pub(super) scroll: UniformListScrollHandle,
    more: bool,
    offset: usize,
    pub(super) loading: bool,
    selecting: bool,
    selected: KlLibrarySelectionState,
    pub(super) detail: Option<Value>,
    pub(super) study_target: Option<Value>,
    pub(super) preview: String,
    archive_folder: String,
    pub(super) scroll_save: Option<gpui::Task<()>>,
    pub(super) positions: HashMap<String, ScrollHandle>,
    structured: Value,
    cache: VecDeque<(String, Photo)>,
    pending: HashSet<String>,
}
impl Library {
    pub(super) fn new(w: &mut Window, cx: &mut Cx) -> Self {
        let cues = input("Search transcript cues", w, cx);
        let cards = input(
            "Search cards by question, answer, deck, tag or source",
            w,
            cx,
        );
        cx.subscribe(&cues, |_, _, _: &InputEvent, cx| cx.notify())
            .detach();
        cx.subscribe_in(&cards, w, |s, input, event: &InputEvent, w, cx| {
            if !matches!(event, InputEvent::Change) {
                return;
            }
            s.hub.library.card_query = input.read(cx).value().trim().to_owned();
            s.hub.pending.remove("Deck cards");
            s.hub.data.remove("Deck cards");
            s.hub.library.card_search = Some(cx.spawn_in(w, async move |this, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(240))
                    .await;
                let _ = this.update_in(cx, |s, w, cx| s.search_deck(w, cx));
            }));
            cx.notify()
        })
        .detach();
        let filter = input("Filter library", w, cx);
        cx.subscribe_in(&filter, w, |s, _, e: &InputEvent, _, cx| {
            if matches!(e, InputEvent::Change) {
                s.hub.library.refilter(cx);
                cx.notify()
            }
        })
        .detach();
        Self {
            text_size: 16,
            serif: false,
            hide_notes: false,
            ink: "yellow",
            removal: None,
            items: vec![],
            visible: vec![],
            generation: 0,
            filter,
            cues,
            filtered_position: ScrollHandle::new(),
            cards,
            card_query: String::new(),
            card_search: None,
            moment: fridge::Moment::new(w, cx),
            name: input("Title", w, cx),
            kind: "image",
            projects: false,
            scroll: UniformListScrollHandle::new(),
            more: false,
            offset: 0,
            loading: false,
            selecting: false,
            selected: Default::default(),
            detail: None,
            study_target: None,
            preview: String::new(),
            archive_folder: String::new(),
            scroll_save: None,
            positions: HashMap::new(),
            structured: Value::Null,
            cache: VecDeque::new(),
            pending: HashSet::new(),
        }
    }
    fn ids(&self) -> Vec<String> {
        self.visible
            .iter()
            .map(|&i| string(&self.items[i], "id"))
            .collect()
    }
    pub(super) fn refilter(&mut self, cx: &App) {
        let q = self.filter.read(cx).value().trim().to_lowercase();
        self.visible = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, it)| {
                q.is_empty()
                    || [
                        "title",
                        "filename",
                        "persona_name",
                        "chat_title",
                        "summary",
                        "url",
                        "detail",
                        "content",
                        "type",
                    ]
                    .iter()
                    .any(|k| field(it, k).to_lowercase().contains(&q))
            })
            .map(|(i, _)| i)
            .collect();
        self.selected.prune(&self.ids());
    }
    fn path(&self, offset: usize) -> (&'static str, String) {
        if self.projects {
            (
                "artifacts",
                if self.kind == "all" {
                    "artifacts".to_string()
                } else {
                    format!("artifacts?type={}", self.kind)
                },
            )
        } else if self.kind == "moment" {
            ("memories", {
                let by = self
                    .moment
                    .author
                    .as_deref()
                    .filter(|id| valid(id))
                    .map_or_else(
                        || "about=persona&scope=all".into(),
                        |id| format!("persona_id={id}"),
                    );
                format!("memories?type=moment&{by}&sort=created&limit=50&offset={offset}")
            })
        } else {
            (
                "items",
                format!("library?kind={}&offset={offset}", self.kind),
            )
        }
    }
    fn cols(&self, width: f32) -> usize {
        if self.projects {
            1
        } else {
            ((width - 46.) / 213.).floor().clamp(1., 7.) as usize
        }
    }
    pub(super) fn thumbnail(&self, id: &str) -> Option<&Photo> {
        self.cache.iter().find(|(key, _)| key == id).map(|(_, p)| p)
    }
    fn selected_items(&self) -> Vec<&Value> {
        self.items
            .iter()
            .filter(|v| self.selected.selected.iter().any(|id| v["id"] == *id))
            .collect()
    }
}
fn title(it: &Value) -> String {
    ["title", "filename", "url", "summary"]
        .iter()
        .map(|k| field(it, k))
        .find(|s| !s.is_empty())
        .unwrap_or("Untitled")
        .chars()
        .take(200)
        .collect()
}
impl Workspace {
    pub(super) fn moment_saved(&mut self, w: &mut Window, cx: &mut Cx) {
        self.hub.library.moment.reset(w, cx)
    }
    pub(super) fn library_after_write(&mut self, w: &mut Window, cx: &mut Cx) {
        let l = &mut self.hub.library;
        l.detail = None;
        l.selecting = false;
        l.selected.clear();
        self.library_load(false, w, cx)
    }
    pub(in crate::shell::hub) fn library_choose(
        &mut self,
        kind: &'static str,
        projects: bool,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        self.hub.notice = None;
        self.hub.confirmation = None;
        let l = &mut self.hub.library;
        l.kind = kind;
        l.projects = projects;
        l.items.clear();
        l.visible.clear();
        l.more = false;
        l.offset = 0;
        l.scroll = UniformListScrollHandle::new();
        l.filter.update(cx, |s, cx| s.set_value("", w, cx));
        self.library_after_write(w, cx);
        cx.notify()
    }
    pub(super) fn library_load(&mut self, more: bool, w: &mut Window, cx: &mut Cx) {
        if self.client.is_none() {
            return;
        }
        let l = &mut self.hub.library;
        if more && (l.loading || !l.more) {
            return;
        }
        l.generation += 1;
        let token = l.generation;
        let offset = if more { l.offset } else { 0 };
        let (key, path) = l.path(offset);
        l.loading = true;
        self.request(
            Method::GET,
            format!("/api/v1/{path}"),
            None,
            w,
            cx,
            move |s, result, _, cx| {
                let l = &mut s.hub.library;
                if token != l.generation {
                    return;
                }
                l.loading = false;
                match result {
                    Ok(v) if v[key].is_array() => {
                        let items = array(&v, key);
                        if !more {
                            l.items.clear()
                        }
                        let mut seen = l
                            .items
                            .iter()
                            .map(|v| string(v, "id"))
                            .collect::<HashSet<_>>();
                        l.items.extend(items.iter().filter_map(|hit| {
                            // The current service returns ranked hits. The OpenAPI
                            // response returns the memory directly with its owner.
                            let v = if key == "memories" {
                                hit.get("memory").unwrap_or(hit)
                            } else {
                                hit
                            };
                            let id = field(v, "id");
                            if !valid(id) || !seen.insert(id.to_owned()) {
                                return None;
                            }
                            let mut item = v.clone();
                            if key == "memories"
                                && item["persona_id"].is_null()
                                && let Some(author) = &l.moment.author
                            {
                                item["persona_id"] = json!(author);
                            }
                            Some(item)
                        }));
                        l.more = !items.is_empty()
                            && v["has_more"]
                                .as_bool()
                                .unwrap_or(key == "memories" && items.len() == 50);
                        l.offset = offset + items.len();
                        l.refilter(cx);
                    }
                    _ => s.hub.notice = Some("Couldn’t load Library. Try refreshing.".into()),
                }
            },
        );
        cx.notify()
    }
    pub(super) fn library_side(&self, cx: &mut Cx) -> Div {
        let l = &self.hub.library;
        stack()
            .child(
                row().gap_0().rounded_md().bg(rgb(SURFACE)).children(
                    [(false, "Yours"), (true, "From spaces")].into_iter().map(
                        |(projects, title)| {
                            button(title, title)
                                .flex_1()
                                .text_size(px(12.))
                                .px_1()
                                .when(l.projects == projects, |b| {
                                    b.bg(rgb(hig::SELECTED))
                                        .text_color(rgb(BLUE))
                                        .font_weight(FontWeight::SEMIBOLD)
                                })
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.library_choose(
                                        if projects { "all" } else { "image" },
                                        projects,
                                        w,
                                        cx,
                                    )
                                }))
                        },
                    ),
                ),
            )
            .child(
                stack().mt_2().children(
                    (if l.projects {
                        &PROJECTS[..]
                    } else {
                        &KINDS[..]
                    })
                    .iter()
                    .map(|&(k, name)| {
                        let glyph = match k {
                            "image" => Glyph::Images,
                            "video" => Glyph::Video,
                            "audio" => Glyph::AudioWaveform,
                            "file" => Glyph::Folder,
                            "export" => Glyph::Download,
                            "diagram" => Glyph::Workflow,
                            "link" => Glyph::Link,
                            "moment" => Glyph::Bookmark,
                            "adr" => Glyph::CircleCheck,
                            "report" => Glyph::Activity,
                            "design" | "mockup" => Glyph::PenTool,
                            "note" => Glyph::SquarePen,
                            _ => Glyph::FileText,
                        };
                        side_item(k, name, l.kind == k)
                            .icon(hig::icon(
                                glyph,
                                if l.kind == k { BLUE } else { MUTED },
                                15.,
                            ))
                            .on_click(cx.listener(move |s, _, w, cx| {
                                s.library_choose(k, s.hub.library.projects, w, cx)
                            }))
                    }),
                ),
            )
    }
    fn delete_selected(&mut self, cx: &mut Cx) {
        let l = &self.hub.library;
        let selected = l.selected_items();
        if selected.is_empty() || selected.len() > 500 || l.projects {
            return;
        }
        let ids = l.selected.ordered(&l.ids());
        if l.kind == "moment" {
            self.ask(
                format!("Delete {} selected moments from memory?", ids.len()),
                Method::DELETE,
                "moments/selection".into(),
                Some(json!({"ids":ids})),
                cx,
            );
            return;
        }
        let choices = selected
            .iter()
            .map(|v| logic::KlLibraryRemoveItem {
                kind: string(v, "kind"),
                source: v["source"].as_str().map(str::to_owned),
            })
            .collect::<Vec<_>>();
        if let Some(c) = logic::remove_confirmation(&choices) {
            self.ask(
                format!("{} {}", c.title, c.body.unwrap_or_default()),
                Method::POST,
                "library/bulk-delete".into(),
                Some(json!({"ids":ids})),
                cx,
            )
        }
    }
    pub(in crate::shell) fn library_key(&mut self, e: &KeyDownEvent, w: &mut Window, cx: &mut Cx) {
        let width = self.pane_width;
        if self.searching || self.account.showing {
            return;
        }
        let l = &mut self.hub.library;
        let k = e.keystroke.key.as_str();
        let mods = e.keystroke.modifiers;
        if k == "escape" {
            if self.hub.confirmation.take().is_none() {
                l.detail = None;
                l.selecting = false;
                l.selected.clear()
            }
            w.focus(&self.focus, cx);
        } else if (l.kind == "moment" && l.moment.adding)
            || l.detail.is_some()
            || l.filter.read(cx).focus_handle(cx).is_focused(w)
            || self.hub.confirmation.is_some()
        {
            return;
        } else {
            let cols = l.cols(width);
            match k {
                "a" if mods.platform || mods.control => {
                    if !l.projects {
                        l.selected.select_all(&l.ids());
                        l.selecting = true
                    }
                }
                "left" | "right" | "up" | "down" => {
                    let by = match k {
                        "left" => -1,
                        "right" => 1,
                        "down" => cols as isize,
                        _ => -(cols as isize),
                    };
                    let ids = l.ids();
                    l.selected.move_by(by, &ids, mods.shift);
                    if let Some(ix) = ids
                        .iter()
                        .position(|id| Some(id) == l.selected.focused.as_ref())
                    {
                        l.scroll.scroll_to_item(ix / cols, ScrollStrategy::Center)
                    }
                }
                "enter" | "space" => {
                    if let Some(it) = l
                        .items
                        .iter()
                        .find(|v| v["id"].as_str() == l.selected.focused.as_deref())
                        .cloned()
                    {
                        self.open_library_item(it, w, cx)
                    }
                }
                "backspace" | "delete" => self.delete_selected(cx),
                "/" => l.filter.update(cx, |s, cx| s.focus(w, cx)),
                _ => return,
            }
        }
        cx.stop_propagation();
        cx.notify()
    }
    fn grid_row(&mut self, row_ix: usize, cols: usize, w: &mut Window, cx: &mut Cx) -> Div {
        let mut line = row()
            .w_full()
            .px_5()
            .py_1()
            .h(px(if self.hub.library.projects { 78. } else { 206. }));
        for col in 0..cols {
            let ix = row_ix * cols + col;
            let l = &self.hub.library;
            let Some(&index) = l.visible.get(ix) else {
                line = line.child(div().flex_1());
                continue;
            };
            let v = &l.items[index];
            let id = string(v, "id");
            let selected = l.selected.selected.contains(&id);
            let kind = field(v, "kind");
            let poster = v["has_poster"] == true;
            let art = kind == "image" || poster;
            let photo = l.thumbnail(&id).cloned();
            let meta = if l.projects {
                format!(
                    "{}  ·  {}",
                    field(v, "type").to_uppercase(),
                    field(v, "summary")
                )
            } else if kind == "link" {
                string(v, "url")
            } else if l.kind == "moment" {
                string(v, "summary")
            } else {
                logic::file_meta(v["detail"].as_str(), n(v, "size_bytes"))
            };
            let mut tile = stack()
                .flex_1()
                .h_full()
                .gap_1()
                .p_2()
                .bg(rgb(SURFACE))
                .rounded_lg()
                .border_1()
                .border_color(rgb(if selected { BLUE } else { BORDER }));
            if !l.projects {
                let mut preview = stack()
                    .flex_1()
                    .rounded_md()
                    .overflow_hidden()
                    .items_center()
                    .justify_center()
                    .bg(rgb(hig::SUNKEN));
                if let Some(Ok(image)) = photo.as_ref() {
                    preview = preview.child(
                        img(image.clone())
                            .size_full()
                            .object_fit(ObjectFit::Contain),
                    )
                } else if l.kind == "moment" || kind == "link" {
                    preview = preview.child(
                        muted(if kind == "link" {
                            string(v, "note")
                        } else {
                            string(v, "summary")
                        })
                        .p_2()
                        .overflow_hidden(),
                    )
                } else {
                    preview = preview
                        .gap_2()
                        .child(hig::tile(
                            if art { Glyph::Images } else { Glyph::FileText },
                            if art { hig::VIOLET } else { BLUE },
                            38.,
                        ))
                        .child(
                            label(if art {
                                if photo.is_some() {
                                    "Preview unavailable".into()
                                } else {
                                    "Image".into()
                                }
                            } else {
                                logic::type_badge(field(v, "filename"))
                            })
                            .text_color(rgb(MUTED))
                            .text_size(px(12.)),
                        )
                }
                tile = tile.child(preview);
            }
            tile = tile
                .child(
                    label(if selected {
                        format!("✓  {}", title(v))
                    } else {
                        title(v)
                    })
                    .truncate(),
                )
                .child(muted(meta).truncate());
            let tile_label = title(v);
            if art && photo.is_none() {
                self.library_preview(&id, poster, w, cx)
            }
            line = line.child(
                tile.id(("library-tile", ix))
                    .aria_label(tile_label)
                    .focus(|v| v.border_color(rgb(BLUE)))
                    .cursor_pointer()
                    .hover(|v| v.bg(rgb(hig::HOVER)))
                    .role(Role::Button)
                    .tab_index(0)
                    .on_click(cx.listener(move |ws, e: &ClickEvent, w, cx| {
                        w.focus(&ws.focus, cx);
                        let l = &mut ws.hub.library;
                        let Some(it) = l.items.iter().find(|v| v["id"] == id) else {
                            return;
                        };
                        let modifier = if l.projects {
                            KlSelectionModifier::None
                        } else {
                            tap_modifier(
                                l.selecting,
                                e.modifiers().platform || e.modifiers().control,
                                e.modifiers().shift,
                            )
                        };
                        l.selected.click(&id, &l.ids(), modifier);
                        if modifier == KlSelectionModifier::None {
                            let item = it.clone();
                            ws.open_library_item(item, w, cx)
                        } else {
                            l.selecting = true
                        }
                        cx.notify()
                    })),
            );
        }
        line
    }
    pub(super) fn library_screen(&self, width: f32, cx: &mut Cx) -> Div {
        let l = &self.hub.library;
        if let Some(it) = l.detail.as_ref() {
            return self.library_detail(it, cx);
        }
        let cols = l.cols(width);
        let toolbar = row()
            .child(label("Library").text_size(px(26.)).flex_1())
            .child(
                div().w(px(144.)).child(
                    Input::new(&l.filter)
                        .small()
                        .aria_label("Filter loaded Library items"),
                ),
            )
            .when(l.projects, |v| {
                v.child(
                    button("project-upload", "Import documents…")
                        .disabled(self.client.is_none() || self.hub.busy)
                        .on_click(cx.listener(|s, _, w, cx| s.project_picker(w, cx))),
                )
            })
            .when(!l.projects, |v| {
                v.child(
                    button(
                        "select-library",
                        if l.selecting { "Cancel" } else { "Select" },
                    )
                    .on_click(cx.listener(|s, _, _, cx| {
                        let l = &mut s.hub.library;
                        l.selecting = !l.selecting;
                        l.selected.clear();
                        cx.notify()
                    })),
                )
                .when(l.kind != "moment", |v| {
                    v.child(
                        button("upload-library", "Upload")
                            .disabled(self.client.is_none() || self.hub.busy)
                            .on_click(cx.listener(|s, _, w, cx| s.pick_library_file(w, cx))),
                    )
                })
            })
            .child(
                button("reload-library", "↻")
                    .tooltip("Refresh")
                    .on_click(cx.listener(|s, _, w, cx| s.library_load(false, w, cx))),
            );
        let description = if l.projects {
            "Documents and other artifacts from your spaces."
        } else {
            "Private keepsakes from your chats, including generated media, files, exports, diagrams, references and links."
        };
        let heading = stack()
            .px_6()
            .gap_1()
            .child(toolbar)
            .child(muted(description).text_size(px(14.)));
        let mut main = stack().flex_1().gap_3().py_5().child(heading);
        if l.projects {
            main=main.child(card().mx_6().child(muted("Drop Markdown, PDFs or images here. Choose a document type in the sidebar or use automatic detection.")).id("project-drop").on_drop(cx.listener(|s,paths:&ExternalPaths,w,cx|s.import_project_docs(paths.paths().to_vec(),w,cx))))
        }
        if l.removal.is_some() {
            main = main.child(
                row()
                    .px_6()
                    .child(label("Removing selection in 8 seconds"))
                    .child(
                        button("undo-library", "Undo").on_click(cx.listener(|s, _, _, cx| {
                            s.hub.library.removal = None;
                            cx.notify()
                        })),
                    ),
            )
        }
        if l.kind == "moment" {
            main = main.child(self.fridge_bar(cx))
        }
        if l.selecting {
            let count = l.selected.selected.len();
            main = main.child(
                row()
                    .flex_wrap()
                    .px_6()
                    .child(label(format!("{count} selected")))
                    .when(
                        cfg!(target_os = "macos") && l.kind != "moment" && l.kind != "link",
                        |v| {
                            v.child(
                                button("quick-look", "Quick Look")
                                    .disabled(count == 0)
                                    .on_click(
                                        cx.listener(|s, _, w, cx| s.quick_look_selected(w, cx)),
                                    ),
                            )
                        },
                    )
                    .child(
                        button("all-loaded", "Toggle all loaded").on_click(cx.listener(
                            |s, _, _, cx| {
                                let l = &mut s.hub.library;
                                l.selected.toggle_all(&l.ids());
                                cx.notify()
                            },
                        )),
                    )
                    .child(
                        button("remove", "Remove…")
                            .disabled(count == 0 || count > 500 || l.removal.is_some())
                            .on_click(cx.listener(|s, _, _, cx| s.delete_selected(cx))),
                    ),
            )
        }
        if l.visible.is_empty() {
            let empty = if l.loading {
                "Loading…"
            } else if !l.items.is_empty() {
                "No matches"
            } else if l.projects {
                "No artifacts yet"
            } else {
                "Nothing here yet"
            };
            main = main.child(
                stack()
                    .pt_12()
                    .gap_2()
                    .items_center()
                    .child(Icon::new(Glyph::Images).size(px(26.)))
                    .child(label(empty).text_size(px(15.)))
                    .when(l.items.is_empty() && !l.loading && !l.projects, |v| {
                        v.child(
                            muted(logic::empty_text(l.kind))
                                .max_w(px(420.))
                                .text_center(),
                        )
                    }),
            )
        } else {
            let owner = cx.entity();
            main = main.child(
                uniform_list(
                    "library-grid",
                    l.visible.len().div_ceil(cols),
                    move |range, w, cx| {
                        owner.update(cx, |ws, cx| {
                            range.map(|i| ws.grid_row(i, cols, w, cx)).collect()
                        })
                    },
                )
                .track_scroll(&l.scroll)
                .flex_1()
                .min_h_0(),
            );
        }
        if l.more {
            main = main.child(
                button("library-more", "Show more")
                    .disabled(l.loading)
                    .on_click(cx.listener(|s, _, w, cx| s.library_load(true, w, cx))),
            )
        }
        main
    }
}

#[cfg(all(test, feature = "snapshots"))]
mod tests {
    use super::*;
    use gpui_component::Root;
    #[gpui::test]
    fn filtering_prunes_selection_and_removal_stops_at_confirmation(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let mut view = None;
        let window = cx.open_window(size(px(760.), px(720.)), |w, cx| {
            let ws = cx.new(|cx| Workspace::new(w, cx));
            view = Some(ws.clone());
            Root::new(ws, w, cx)
        });
        let view = view.unwrap();
        window.update(cx,|_,w,cx|view.update(cx,|s,cx|{
            s.show_route(Route::Library,w,cx);
            let l=&mut s.hub.library;
            l.items=(0..1000).map(|i|json!({"id":format!("file-{i}"),"kind":"file","filename":format!("item-{i}.txt")})).collect();
            l.refilter(cx);
            l.selected.select_all(&l.ids());
            l.filter.update(cx,|input,cx|input.set_value("item-50.txt",w,cx));
            l.refilter(cx);
            assert_eq!(l.selected.selected,["file-50"]);
            s.delete_selected(cx);
            assert_eq!(s.hub.confirmation.as_ref().unwrap().body,Some(json!({"ids":["file-50"]})));
            assert!(!s.hub.busy);
            s.library_choose("all",true,w,cx);
            assert!(s.hub.confirmation.is_none());
            assert_eq!(s.hub.library.path(0).1,"artifacts");
        })).unwrap();
    }
}
