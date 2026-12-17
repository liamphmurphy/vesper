use super::*;
use crate::shell::style as hig;
use gpui_component::{
    Icon,
    input::{self, InputEvent},
};
use gpui_kit_assets::IconName as Glyph;
use std::collections::HashSet;
use vesper_client_knowledge::core::{
    shell::{self as kn, KnowledgeExplorerRowKindWire as Kind},
    types::{KnowledgeAttachmentWire as File, KnowledgePageRowDto as Note},
};

mod actions;
mod switcher;
#[cfg(test)]
mod tests;
mod view;

use actions::{Action, Target};
use switcher::Picker;

const API: &str = "/api/v1/knowledge";
const BLUE: u32 = hig::BLUE;
const SOFT: u32 = hig::SELECTED;
const HOVER: u32 = hig::HOVER;
const DIM: u32 = hig::SOFT;
const RED: u32 = hig::RED;

pub(in crate::shell) struct Explorer {
    pub(super) data: Catalog,
    rows: Vec<Row>,
    filter: Entity<InputState>,
    show_filter: bool,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    cursor: Option<usize>,
    agent: bool,
    epoch: u64,
    generation: u64,
    loading: bool,
    error: Option<String>,
    dialog: Option<Action>,
    field: Entity<InputState>,
    capture: Entity<TextareaState>,
    busy: bool,
    restore_panel: bool,
    problem: Option<String>,
    picker: Picker,
}

#[derive(Default)]
pub(super) struct Catalog {
    notes: Vec<Note>,
    files: Vec<File>,
    pub(super) preferences: Preferences,
    show_all: bool,
}

/// The parent can embed these in the account-scoped desktop snapshot without
/// saving the page catalog, filter, transient UI state or pending operations.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct Preferences {
    expanded: HashSet<String>,
    pub(super) pins: Vec<String>,
    #[serde(default)]
    pub(super) compact: bool,
    #[serde(default)]
    pub(super) hide_previews: bool,
    #[serde(default)]
    collapsed: HashSet<String>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            expanded: HashSet::from(["Daily".into()]),
            pins: Vec::new(),
            compact: false,
            hide_previews: false,
            collapsed: HashSet::new(),
        }
    }
}

struct Row {
    depth: usize,
    title: String,
    shared: bool,
    item: Item,
}

#[derive(Clone, PartialEq, Eq)]
enum Item {
    Label,
    Folder(String, i64, bool),
    Page(String, bool),
    File(String),
    More,
}

impl Catalog {
    fn note(&self, id: &str) -> Option<&Note> {
        self.notes.iter().find(|n| n.id == id)
    }

    fn reveal(&mut self, path: &str) {
        self.preferences.expanded.extend(kn::ancestors(Some(path)));
    }

    fn reveal_note(&mut self, id: &str) {
        if let Some(path) = self.note(id).map(|p| p.path.clone()) {
            self.reveal(&path);
        }
    }

    pub(super) fn toggle_pin(&mut self, id: String) {
        if let Some(i) = self.preferences.pins.iter().position(|p| p == &id) {
            self.preferences.pins.remove(i);
        } else {
            self.preferences.collapsed.remove("Pinned");
            self.preferences.pins.push(id);
        }
    }

    fn rows(&self, query: &str, agent: bool) -> Vec<Row> {
        let filtering = !query.trim().is_empty();
        let mut out = Vec::new();
        if !filtering {
            for id in &self.preferences.pins {
                if let Some(note) = self.note(id) {
                    if out.is_empty() {
                        out.push(Row::label("Pinned"));
                    }
                    if self.preferences.collapsed.contains("Pinned") {
                        break;
                    }
                    out.push(Row {
                        depth: 0,
                        title: kn::display_title(note),
                        shared: false,
                        item: Item::Page(id.clone(), true),
                    });
                }
            }
            out.push(Row::label("Folders"));
            if self.preferences.collapsed.contains("Folders") {
                return out;
            }
        }
        let root = kn::build_tree(
            &kn::filter_rows(&self.notes, query),
            &kn::filter_attachments(&self.files, query),
            true,
            !agent && !filtering,
        );
        let decor = if filtering {
            Default::default()
        } else {
            kn::explorer_decor(&root)
        };
        let expanded = if filtering {
            kn::folder_paths(&root).into_iter().collect()
        } else {
            self.preferences.expanded.clone()
        };
        let mut all = HashSet::new();
        if self.show_all || filtering {
            all.insert(kn::ATTACHMENTS_FOLDER_NAME.to_owned());
        }
        for row in kn::flatten_tree(&root, &expanded, &all, None, 20) {
            let (title, shared, item) = match row.kind {
                Kind::Folder { folder } => {
                    let shared = decor.shared_folders.contains(&folder.path);
                    let open = expanded.contains(&folder.path);
                    (
                        folder.name,
                        shared,
                        Item::Folder(folder.path, folder.count, open),
                    )
                }
                Kind::Page { page } => {
                    let parent = kn::parent_of(&page.path);
                    let prefix = decor.title_prefixes.get(&parent).map(String::as_str);
                    let title = kn::explorer_title(&kn::display_title(&page), prefix);
                    let shared =
                        page.audience == "shared" && !decor.shared_folders.contains(&parent);
                    (title, shared, Item::Page(page.id, false))
                }
                Kind::Attachment { attachment } => {
                    (attachment.filename, false, Item::File(attachment.id))
                }
                Kind::ShowMore { hidden_count, .. } => {
                    (format!("Show {hidden_count} more…"), false, Item::More)
                }
            };
            out.push(Row {
                depth: row.depth as usize,
                title,
                shared,
                item,
            });
        }
        out
    }
}

impl Row {
    fn label(title: &str) -> Self {
        Self {
            title: title.into(),
            depth: 0,
            shared: false,
            item: Item::Label,
        }
    }
}

impl Explorer {
    pub(in crate::shell) fn new(w: &mut Window, cx: &mut Context<Workspace>) -> Self {
        // Links, the Home view and session restore can navigate without a row click.
        // Reveal once per navigation so a manual collapse survives autosave.
        let workspace = cx.entity();
        cx.observe_in(&workspace, w, |ws, _, w, cx| {
            let note = &mut ws.knowledge;
            let tree = &mut note.tree;
            if tree.generation == note.generation {
                return;
            }
            tree.generation = note.generation;
            if note.id.is_none() {
                tree.cursor = None;
                return;
            }
            tree.data
                .reveal(note.page["path"].as_str().unwrap_or_default());
            let agent = note.page["audience"].as_str() == Some("agent");
            if tree.agent != agent {
                ws.explorer_mode(agent, w, cx);
            } else {
                tree.rebuild(cx);
            }
        })
        .detach();
        let filter = cx.new(|cx| InputState::new(w, cx).placeholder("Filter pages…"));
        cx.subscribe(&filter, |ws, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let tree = &mut ws.knowledge.tree;
                tree.cursor = None;
                tree.rebuild(cx);
                tree.scroll.scroll_to_item(0, ScrollStrategy::Top);
                cx.notify();
            }
        })
        .detach();
        let field = cx.new(|cx| InputState::new(w, cx));
        cx.subscribe_in(&field, w, |ws, _, event: &InputEvent, w, cx| {
            if matches!(event, InputEvent::Change) {
                ws.knowledge.tree.problem = None;
                ws.knowledge.tree.picker.reset();
                ws.explorer_search_contents(w, cx);
                cx.notify();
            }
        })
        .detach();
        Self {
            data: Catalog::default(),
            rows: vec![],
            filter,
            field,
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            cursor: None,
            agent: false,
            show_filter: false,
            epoch: 0,
            generation: 0,
            loading: false,
            error: None,
            dialog: None,
            busy: false,
            restore_panel: false,
            problem: None,
            picker: Picker::default(),
            capture: cx.new(|cx| {
                TextareaState::new(w, cx)
                    .rows(5)
                    .placeholder("Title on the first line, then your note…")
            }),
        }
    }

    pub(super) fn rebuild(&mut self, cx: &App) {
        let old = self
            .cursor
            .and_then(|i| self.rows.get(i))
            .map(|r| r.item.clone());
        let query = self.filter.read(cx).value();
        self.rows = self.data.rows(&query, self.agent);
        self.cursor = old.and_then(|item| self.rows.iter().position(|r| r.item == item));
        if self.cursor.is_none() && !query.trim().is_empty() {
            self.cursor = self
                .rows
                .iter()
                .position(|r| matches!(r.item, Item::Page(..) | Item::File(_)));
        }
    }

    fn reset_filter(&mut self, w: &mut Window, cx: &mut Context<Workspace>) {
        self.show_filter = false;
        self.filter.update(cx, |s, cx| s.set_value("", w, cx));
        self.cursor = None;
        self.rebuild(cx);
    }
}

#[derive(serde::Deserialize)]
struct PageBatch {
    rows: Vec<Note>,
    #[serde(default)]
    has_more: bool,
}

fn list_path(agent: bool, offset: usize, query: &str) -> String {
    let mut params = url::form_urlencoded::Serializer::new(String::new());
    params
        .append_pair("limit", "200")
        .append_pair("offset", &offset.to_string());
    if agent {
        params
            .append_pair("include_agent", "true")
            .append_pair("audience", "agent");
    }
    if !query.is_empty() {
        params.append_pair("q", query);
    }
    format!("{API}/pages?{}", params.finish())
}

impl Workspace {
    pub(super) fn new_document_dialog(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.explorer_prompt(Action::New(self.note_folder()), w, cx);
    }

    pub(in crate::shell) fn refresh_explorer(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let tree = &mut self.knowledge.tree;
        tree.epoch += 1;
        let epoch = tree.epoch;
        tree.loading = true;
        tree.error = None;
        if !tree.agent {
            self.note_request(
                Method::GET,
                format!("{API}/attachments"),
                None,
                w,
                cx,
                move |ws, res, _, cx| {
                    let tree = &mut ws.knowledge.tree;
                    if tree.epoch != epoch {
                        return;
                    }
                    match res.and_then(|mut v| {
                        serde_json::from_value(
                            v.get_mut("attachments")
                                .ok_or("Missing attachments")?
                                .take(),
                        )
                        .map_err(|_| "Invalid attachment list")
                    }) {
                        Ok(files) => {
                            tree.data.files = files;
                            tree.rebuild(cx);
                        }
                        Err(e) => tree.error = Some(e.into()),
                    }
                },
            );
        }
        self.explorer_batch(epoch, Vec::new(), w, cx);
        cx.notify();
    }

    fn explorer_batch(
        &mut self,
        epoch: u64,
        mut notes: Vec<Note>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = list_path(self.knowledge.tree.agent, notes.len(), "");
        self.note_request(Method::GET, path, None, w, cx, move |ws, res, w, cx| {
            let tree = &mut ws.knowledge.tree;
            if tree.epoch != epoch {
                return;
            }
            match res.and_then(|v| {
                serde_json::from_value::<PageBatch>(v).map_err(|_| "Invalid page list")
            }) {
                Ok(batch) if batch.has_more && !batch.rows.is_empty() => {
                    notes.extend(batch.rows);
                    ws.explorer_batch(epoch, notes, w, cx);
                    return;
                }
                Ok(batch) => {
                    notes.extend(batch.rows);
                    // Updates between requests can put the same page on adjacent slices.
                    let mut seen = HashSet::new();
                    notes.retain(|n| seen.insert(n.id.clone()));
                    tree.data.notes = notes;
                    tree.rebuild(cx);
                }
                Err(e) => tree.error = Some(e.into()),
            }
            tree.loading = false;
        });
    }

    fn explorer_mode(&mut self, agent: bool, w: &mut Window, cx: &mut Context<Self>) {
        let tree = &mut self.knowledge.tree;
        if tree.agent == agent {
            return;
        }
        tree.agent = agent;
        tree.data.notes.clear();
        tree.data.files.clear();
        tree.reset_filter(w, cx);
        self.refresh_explorer(w, cx);
    }
}
