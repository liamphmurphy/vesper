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
mod gallery;
mod media;
#[cfg(target_os = "macos")]
mod player;
mod study;
mod viewer;
pub(super) use study::card_source;
mod files;
mod selection;
pub(super) use files::open_reader;
pub(super) use files::print_pdf;
#[cfg(target_os = "macos")]
pub(in crate::shell) use files::reader_mode;
#[cfg(target_os = "macos")]
pub(super) use files::render_document;
mod fridge;
pub(super) const KINDS: [(&str, &str); 10] = [
    ("recent", "Recents"),
    ("image", "Images"),
    ("video", "Videos"),
    ("audio", "Audio"),
    ("file", "Files"),
    ("document", "Documents"),
    ("diagram", "Diagrams"),
    ("link", "Links"),
    ("export", "Exports"),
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
    list: bool,
    by_name: bool,
    days: Vec<Option<jiff::civil::Date>>,
    inspector: Option<bool>,
    media: media::Media,
    text_size: u8,
    serif: bool,
    hide_notes: bool,
    ink: &'static str,
    removal: Option<Task<()>>,
    pub(super) items: Vec<Value>,
    pub(super) visible: Vec<usize>,
    pub(super) generation: u64,
    pub(super) detail_generation: u64,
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
                if s.hub
                    .confirmation
                    .as_ref()
                    .is_some_and(|c| !s.removal_current(&c.path, c.body.as_ref()))
                {
                    s.hub.confirmation = None;
                }
                cx.notify()
            }
        })
        .detach();
        Self {
            list: false,
            by_name: false,
            days: Vec::new(),
            inspector: None,
            media: Default::default(),
            text_size: 16,
            serif: false,
            hide_notes: false,
            ink: "yellow",
            removal: None,
            items: vec![],
            visible: vec![],
            generation: 0,
            detail_generation: 0,
            filter,
            cues,
            filtered_position: ScrollHandle::new(),
            cards,
            card_query: String::new(),
            card_search: None,
            moment: fridge::Moment::new(w, cx),
            name: input("Title", w, cx),
            kind: "recent",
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
        if self.by_name && !self.projects && self.kind != "moment" {
            self.visible
                .sort_by_cached_key(|&i| title(&self.items[i]).to_lowercase());
        }
        self.days = self
            .visible
            .iter()
            .map(|&i| gallery::day(&self.items[i]))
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
        } else if self.kind == "recent" {
            ("items", format!("library?offset={offset}"))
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
        if self.projects || self.list {
            1
        } else {
            ((width - 46.) / 230.).floor().clamp(1., 7.) as usize
        }
    }
    pub(super) fn thumbnail(&self, id: &str) -> Option<&Photo> {
        self.cache.iter().find(|(key, _)| key == id).map(|(_, p)| p)
    }
    pub(super) fn includes_link(&self) -> bool {
        if let Some(it) = &self.detail {
            return it["kind"] == "link";
        }
        self.selected_items().iter().any(|v| v["kind"] == "link")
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
        l.close_detail();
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
        l.days.clear();
        l.more = false;
        l.offset = 0;
        l.scroll = UniformListScrollHandle::new();
        l.filter.update(cx, |s, cx| s.set_value("", w, cx));
        self.library_after_write(w, cx);
        cx.notify()
    }
    pub(super) fn library_load(&mut self, more: bool, w: &mut Window, cx: &mut Cx) {
        self.library_page(more, None, w, cx)
    }
    fn library_page(&mut self, more: bool, search: Option<String>, w: &mut Window, cx: &mut Cx) {
        if self.client.is_none() {
            return;
        }
        if self
            .hub
            .confirmation
            .as_ref()
            .is_some_and(|c| matches!(c.path.as_str(), "library/bulk-delete" | "moments/selection"))
        {
            self.hub.confirmation = None;
        }
        let l = &mut self.hub.library;
        if !more {
            l.cache.retain(|(_, value)| value.is_ok());
        }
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
            move |s, result, w, cx| {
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
                        let seen_count = l.items.len();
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
                        if l.more
                            && l.visible.is_empty()
                            && search.as_deref() == Some(l.filter.read(cx).value().as_ref())
                            && l.items.len() > seen_count
                        {
                            s.library_page(true, search, w, cx);
                        }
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
                                        if projects { "all" } else { "recent" },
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
                            "recent" => Glyph::Clock,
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
                        stack()
                            .when(k == "image", |s| s.child(sidebar_group("Media")))
                            .when(k == "file", |s| s.child(sidebar_group("Saved")))
                            .child(
                                side_item(k, name, l.kind == k)
                                    .icon(hig::icon(
                                        glyph,
                                        if l.kind == k { BLUE } else { MUTED },
                                        15.,
                                    ))
                                    .on_click(cx.listener(move |s, _, w, cx| {
                                        s.library_choose(k, s.hub.library.projects, w, cx)
                                    })),
                            )
                    }),
                ),
            )
    }
    pub(super) fn removal_current(&self, path: &str, body: Option<&Value>) -> bool {
        if !matches!(path, "moments/selection" | "library/bulk-delete") {
            return true;
        }
        let l = &self.hub.library;
        let ids = l
            .detail
            .as_ref()
            .map(|v| vec![string(v, "id")])
            .unwrap_or_else(|| l.selected.ordered(&l.ids()));
        !l.projects
            && !l.loading
            && !ids.is_empty()
            && (l.kind == "moment") == (path == "moments/selection")
            && body.is_some_and(|b| b["ids"] == json!(ids))
    }
    fn delete_selected(&mut self, cx: &mut Cx) {
        let l = &self.hub.library;
        let selected = if let Some(detail) = &l.detail {
            vec![detail]
        } else {
            l.selected_items()
        };
        if selected.is_empty() || selected.len() > 500 || l.projects {
            return;
        }
        let ids = if let Some(it) = &l.detail {
            vec![string(it, "id")]
        } else {
            l.selected.ordered(&l.ids())
        };
        let names = selected
            .iter()
            .take(3)
            .map(|v| title(v))
            .collect::<Vec<_>>()
            .join(", ");
        if l.kind == "moment" {
            self.ask(
                format!("Delete {} selected moments from memory? {names}", ids.len()),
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
                format!("{} {} {names}", c.title, c.body.unwrap_or_default()),
                Method::POST,
                "library/bulk-delete".into(),
                Some(json!({"ids":ids})),
                cx,
            )
        }
    }
    pub(in crate::shell) fn library_key(&mut self, e: &KeyDownEvent, w: &mut Window, cx: &mut Cx) {
        let width = self.pane_width;
        if self.searching
            || self.account.showing
            || self.standalone_pdf_open
            || self.palette.is_some()
        {
            return;
        }
        let l = &mut self.hub.library;
        let k = e.keystroke.key.as_str();
        let mods = e.keystroke.modifiers;
        if l.media.expanded {
            if k == "escape" {
                self.toggle_media_size(w, cx);
                cx.stop_propagation()
            }
            return;
        }
        if k == "escape" {
            if self.hub.confirmation.take().is_none() {
                l.close_detail();
                l.selecting = false;
                l.selected.clear()
            }
            w.focus(&self.focus, cx);
        } else if l.detail.is_some()
            && self.hub.confirmation.is_none()
            && self.focus.is_focused(w)
            && matches!(k, "left" | "right")
        {
            if let Some(index) = l
                .detail_index()
                .and_then(|i| i.checked_add_signed(if k == "left" { -1 } else { 1 }))
            {
                self.library_step(index, w, cx);
            }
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
                    let rows = l.rows(cols);
                    let ids = l.ids();
                    let position = ids
                        .iter()
                        .position(|id| Some(id) == l.selected.focused.as_ref());
                    let by = match k {
                        "left" => -1,
                        "right" => 1,
                        _ => position.map_or(1, |ix| {
                            let row = rows.partition_point(|(r, _)| r.end <= ix);
                            row.checked_add_signed(if k == "up" { -1 } else { 1 })
                                .and_then(|j| rows.get(j))
                                .map_or(0, |(range, _)| {
                                    (range.start + ix - rows[row].0.start).min(range.end - 1)
                                        as isize
                                        - ix as isize
                                })
                        }),
                    };
                    l.selected.move_by(by, &ids, mods.shift);
                    if let Some(ix) = ids
                        .iter()
                        .position(|id| Some(id) == l.selected.focused.as_ref())
                    {
                        l.scroll.scroll_to_item(
                            rows.partition_point(|(r, _)| r.end <= ix),
                            ScrollStrategy::Center,
                        )
                    }
                }
                "enter" | "space" => {
                    if let Some(it) = l
                        .items
                        .iter()
                        .find(|v| v["id"].as_str() == l.selected.focused.as_deref())
                        .cloned()
                    {
                        self.open_from_gallery(it, w, cx)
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
    pub(super) fn library_screen(&self, width: f32, cx: &mut Cx) -> Div {
        let l = &self.hub.library;
        if let Some(it) = l.detail.as_ref() {
            return self.library_detail(it, cx);
        }
        let cols = l.cols(width);
        let toolbar = row()
            .flex_wrap()
            .child(
                label(l.heading())
                    .text_size(px(23.))
                    .flex_1()
                    .min_w(px(if width < 680. { width - 50. } else { 135. })),
            )
            .child(
                div().w(px((width - 550.).clamp(136., 260.))).child(
                    Input::new(&l.filter)
                        .small()
                        .aria_label("Filter loaded Library items"),
                ),
            )
            .when(!l.projects, |v| v.child(self.library_layout_controls(cx)))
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
                            .primary()
                            .icon(Icon::new(Glyph::CloudUpload))
                            .disabled(self.client.is_none() || self.hub.busy)
                            .on_click(cx.listener(|s, _, w, cx| s.pick_library_file(w, cx))),
                    )
                })
            })
            .child(
                Button::new("reload-library")
                    .small()
                    .ghost()
                    .icon(Icon::new(Glyph::RefreshCw))
                    .tooltip("Refresh")
                    .accessibility_label("Refresh library")
                    .on_click(cx.listener(|s, _, w, cx| s.library_load(false, w, cx))),
            );
        let heading = stack().px_6().gap_3().child(toolbar).when(
            l.list && !l.projects && width >= 650.,
            |d| {
                d.child(
                    row()
                        .gap_3()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .bg(rgb(SURFACE))
                        .child(muted("Name").flex_1())
                        .child(muted("Kind").w(px(72.)))
                        .child(muted("Size").w(px(88.)))
                        .when(width >= 840., |d| d.child(muted("Source").w(px(172.))))
                        .child(muted("Added").w(px(116.))),
                )
            },
        );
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
                        l.kind != "moment" && l.kind != "link" && !l.includes_link(),
                        |v| {
                            v.when(cfg!(target_os = "macos"), |v| {
                                v.child(
                                    button("quick-look", "Quick Look")
                                        .disabled(count == 0)
                                        .on_click(
                                            cx.listener(|s, _, w, cx| s.quick_look_selected(w, cx)),
                                        ),
                                )
                            })
                            .child(
                                button("save-copies", "Save copies…")
                                    .disabled(count == 0 || count > 50)
                                    .on_click(
                                        cx.listener(|s, _, w, cx| s.save_selected_copies(w, cx)),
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
            } else if l.more {
                "No matches in loaded items"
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
                            muted(if l.kind == "recent" {
                                "Upload a file or save something from a chat."
                            } else {
                                logic::empty_text(l.kind)
                            })
                            .max_w(px(420.))
                            .text_center(),
                        )
                    }),
            )
        } else {
            let owner = cx.entity();
            let rows = l.rows(cols);
            main = main.child(
                uniform_list("library-grid", rows.len(), move |range, w, cx| {
                    owner.update(cx, |ws, cx| {
                        range
                            .map(|i| ws.grid_row(rows[i].0.clone(), rows[i].1, cols, width, w, cx))
                            .collect()
                    })
                })
                .track_scroll(&l.scroll)
                .flex_1()
                .min_h_0(),
            );
        }
        if l.more {
            main = main.child(
                button(
                    "library-more",
                    if l.visible.is_empty() {
                        "Search remaining items"
                    } else {
                        "Show more"
                    },
                )
                .disabled(l.loading)
                .on_click(cx.listener(|s, _, w, cx| {
                    let l = &s.hub.library;
                    let search = l
                        .visible
                        .is_empty()
                        .then(|| l.filter.read(cx).value().to_string());
                    s.hub.notice = None;
                    s.library_page(true, search, w, cx)
                })),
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

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn library_recents_detail_retry_navigation_and_filtering(cx: &mut TestAppContext) {
    use gpui::VisualTestContext;
    cx.update(gpui_component::init);
    let mut view = None;
    let window = cx.open_window(size(px(1280.), px(800.)), |w, cx| {
        let mut downloads = 0;
        let client = crate::live::documents_fixture(
            cx,
            |_, path, _| match path {
                "/api/v1/library?offset=0" => json!({"items":[
                    {"id":"a","kind":"image","title":"Zebra","created_at":"2026-12-16T12:00:00Z"},
                    {"id":"b","kind":"link","title":"Bee","created_at":"2026-12-16T12:00:00Z"},
                    {"id":"c","kind":"image","title":"Cat","created_at":"2026-12-12T12:00:00Z"}
                ]}),
                _ => json!({}),
            },
            move |id| {
                downloads += 1;
                if id == "a" && downloads == 1 {
                    return vec![];
                }
                resvg::tiny_skia::Pixmap::new(1440, 80)
                    .unwrap()
                    .encode_png()
                    .unwrap()
            },
        );
        let ws = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.hub.appearance.still = true;
            ws.client = Some(client);
            ws
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let view = view.unwrap();
    let mut ui = VisualTestContext::from_window(window.into(), cx);
    ui.update(|w, cx| view.update(cx, |ws, cx| ws.show_route(Route::Library, w, cx)));
    ui.run_until_parked();
    ui.update(|w, cx| {
        view.update(cx, |ws, cx| {
            let l = &mut ws.hub.library;
            assert_eq!(l.ids(), ["a", "b", "c"]);
            assert_eq!(l.path(50).1, "library?offset=50");
            let rows = l.rows(4);
            assert_eq!(rows[0].0, 0..2);
            assert_eq!(rows[1].0, 2..3);
            l.cache.clear();
            let item = l.items[0].clone();
            ws.open_library_item(item, w, cx);
        })
    });
    ui.run_until_parked();
    let retry = ui
        .debug_bounds("hub-Retry")
        .expect("corrupt file offers retry");
    ui.simulate_click(retry.center(), Default::default());
    ui.run_until_parked();
    ui.update(|w, cx| {
        view.update(cx, |ws, cx| {
            let l = &mut ws.hub.library;
            assert_eq!(l.media.dimensions, Some((1440, 80)));
            assert!(l.media.frame.is_some());
            assert!(l.media.error.is_none());
            l.media.zoom = 150;
            ws.library_step(1, w, cx);
            let l = &mut ws.hub.library;
            assert_eq!(l.detail_index(), Some(1));
            assert_eq!(l.media.zoom, 0);
            assert!(l.media.frame.is_none());
            assert!(l.includes_link());
            l.close_detail();
            l.list = true;
            l.by_name = true;
            l.refilter(cx);
            assert_eq!(l.ids(), ["b", "c", "a"]);
            assert_eq!(l.rows(l.cols(1200.)).len(), 3);
            l.filter
                .update(cx, |input, cx| input.set_value("Cat", w, cx));
            l.refilter(cx);
            assert_eq!(l.ids(), ["c"]);
            // A late response must never populate the next item's viewer.
            ws.library_step(0, w, cx);
            ws.hub.library.close_detail();
        })
    });
    ui.run_until_parked();
    ui.read(|cx| assert!(view.read(cx).hub.library.media.frame.is_none()));
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn filtering_selection_prevents_stale_removal(cx: &mut gpui::TestAppContext) {
    cx.update(gpui_component::init);
    let mut view = None;
    let sent = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let sent2 = sent.clone();
    let handle = cx.open_window(size(px(1100.), px(850.)), |w, cx| {
        let client = crate::live::documents_fixture_result(
            cx,
            move |method, path, body| {
                if method == Method::POST {
                    sent2.borrow_mut().push((path.to_string(), body.clone()));
                }
                Ok(json!({"items":[]}))
            },
            |_| vec![],
        );
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |s, cx| {
            s.show_route(Route::Library, w, cx);
            s.client = Some(client);
            let l = &mut s.hub.library;
            l.selecting = true;
            l.items = vec![
                json!({"id":"A","filename":"alpha","kind":"file"}),
                json!({"id":"B","filename":"beta","kind":"file"}),
            ];
            l.refilter(cx);
            l.selected.select_all(&l.ids());
            s.delete_selected(cx);
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let mut ui = gpui::VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    let view = view.unwrap();
    ui.update(|w, cx| {
        view.update(cx, |s, cx| {
            s.hub
                .library
                .filter
                .update(cx, |input, cx| input.focus(w, cx));
            cx.notify()
        })
    });
    ui.run_until_parked();
    ui.simulate_keystrokes("a l p h a");
    ui.run_until_parked();
    ui.update(|_, cx| {
        let s = view.read(cx);
        assert!(s.hub.confirmation.is_none());
        assert_eq!(s.hub.library.selected.selected, ["A"]);
    });
    if let Some(b) = ui.debug_bounds("hub-Remove selected") {
        ui.simulate_click(b.center(), Default::default());
        ui.run_until_parked();
    }
    assert!(sent.borrow().is_empty());
}
