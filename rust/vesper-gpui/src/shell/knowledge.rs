//! Knowledge uses the authenticated transport and the same versioned writes
//! as the Mac client. Never turn an incoming edit into a blind overwrite.
use super::*;
use serde_json::json;
use vesper_client_knowledge::core::shell::join_path;
use vesper_transport::Method;

mod assets;
mod tabs;
pub(super) use assets::download::{suggested_name, write_copy};
mod documents;
mod editor;
pub(super) use editor::pdf::render_scaled as render_pdf_page;
mod explorer;
mod graph;
mod highlight;
mod home;
mod panels;
mod pdf_viewer;
pub(super) use panels::when_written;
mod view;
use gpui_component::input::EditorState;
use std::collections::HashMap;
use vesper_client_knowledge::core::{
    folder_sync_three_way::{KnMarkdownMergeOutcome, kn_folder_sync_merge_markdown_three_way},
    shell::{EditorTargetInput, KnowledgePageContentTargetWire, editor_target},
    types::KnowledgeEmbedWire,
};
#[cfg(feature = "snapshots")]
mod check;

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Recovery {
    id: Option<String>,
    page: Value,
    draft: Option<String>,
    panel: bool,
    #[serde(default)]
    preferences: explorer::Preferences,
}

pub(super) struct Knowledge {
    pub(in crate::shell) id: Option<String>,
    restoring: Option<String>,
    pub(in crate::shell) page: Value,
    pub(super) editor: Entity<EditorState>,
    pub(super) saving: bool,
    pub(in crate::shell) dirty: bool,
    error: Option<String>,
    generation: u64,
    tree: explorer::Explorer,
    panels: panels::Panels,
    edit: editor::Edit,
    pub(in crate::shell) home: home::Home,
    graph: graph::Graph,
    assets: assets::Assets,
    pub(super) graph_open: bool,
    loading: bool,
    pending: Option<Destination>,
    reading: u64,
    changes: u64,
    conflict: Option<Value>,
    pub(super) base_body: String,
    pub(super) last_snapshot: String,
    pub(super) undo_stack: Vec<String>,
    pub(super) redo_stack: Vec<String>,
    pub(super) applying_history: bool,
    pub(super) notice: Option<String>,
    pub(super) pdf_target: Option<(String, String)>,
    pub(super) route_query: HashMap<String, String>,
    pub(super) pdf: pdf_viewer::InlinePdfViewer,
    pub(super) dock_chat: crate::shell::dock_chat::DockChatState,
    pub(super) panel: bool,
    loaded: bool,
}
#[derive(Clone)]
enum Destination {
    Import(String, String, String),
    Page(String, Option<String>),
    Create(String, String),
    Home,
    Browse(home::Pane),
    Bases,
    AllNotes,
    SavedBase(String),
    Copy(String, String),
}
impl Knowledge {
    pub(super) fn new(w: &mut Window, cx: &mut Context<Workspace>) -> Self {
        Self {
            id: None,
            restoring: None,
            page: Value::Null,
            editor: cx.new(|cx| highlight::state(String::new(), w, cx)),
            saving: false,
            dirty: false,
            error: None,
            generation: 0,
            tree: explorer::Explorer::new(w, cx),
            panels: panels::Panels::new(w, cx),
            edit: editor::Edit::new(w, cx),
            home: home::Home::new(w, cx),
            graph: graph::Graph::new(w, cx),
            assets: assets::Assets::new(w, cx),
            graph_open: false,
            loading: false,
            pending: None,
            reading: 0,
            changes: 0,
            conflict: None,
            base_body: String::new(),
            last_snapshot: String::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            applying_history: false,
            notice: None,
            pdf_target: None,
            route_query: HashMap::new(),
            pdf: pdf_viewer::InlinePdfViewer::new(w, cx),
            dock_chat: crate::shell::dock_chat::DockChatState::new(w, cx),
            panel: false,
            loaded: false,
        }
    }
    pub(in crate::shell) fn editable(&self) -> bool {
        self.id.is_some() && self.pdf_target.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ResolvedKnowledgeTarget {
    Markdown,
    Redirect(String),
    Pdf { source_path: String, title: String },
}

pub(super) fn resolve_knowledge_target(
    page: &Value,
    query: &HashMap<String, String>,
) -> ResolvedKnowledgeTarget {
    let id = page["id"].as_str().unwrap_or("").to_owned();
    let kind = page["kind"].as_str().unwrap_or("document").to_owned();
    let title = page["title"].as_str().unwrap_or("").to_owned();
    let canvas_id = page["canvas_id"]
        .as_str()
        .filter(|s| valid(s))
        .map(str::to_owned);
    let sheet_workbook_id = page["sheet_workbook_id"]
        .as_str()
        .filter(|s| valid(s))
        .map(str::to_owned);
    let body_md = page["body_md"].as_str().map(str::to_owned);
    let embeds: Vec<KnowledgeEmbedWire> = page
        .get("embeds")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();

    let input = EditorTargetInput {
        id: id.clone(),
        kind: kind.clone(),
        title: title.clone(),
        canvas_id: canvas_id.clone(),
        sheet_workbook_id: sheet_workbook_id.clone(),
        body_md,
        embeds,
        query: query.clone(),
    };
    match editor_target(&input) {
        KnowledgePageContentTargetWire::Deck { hosted_path, .. }
        | KnowledgePageContentTargetWire::Design { hosted_path, .. }
        | KnowledgePageContentTargetWire::Sheet { hosted_path, .. } => {
            return ResolvedKnowledgeTarget::Redirect(hosted_path);
        }
        KnowledgePageContentTargetWire::Pdf { source_path, title } => {
            return ResolvedKnowledgeTarget::Pdf { source_path, title };
        }
        KnowledgePageContentTargetWire::HostedPage { hosted_path } => {
            if let Some(cid) = hosted_path.strip_prefix("/apps/docs/") {
                let cid_clean = cid.split('?').next().unwrap_or(cid);
                if valid(cid_clean) {
                    return ResolvedKnowledgeTarget::Redirect(format!("/canvases/{cid_clean}"));
                }
            }
        }
    }

    if kind == "canvas"
        && let Some(cid) = canvas_id
    {
        return ResolvedKnowledgeTarget::Redirect(format!("/canvases/{cid}"));
    }
    if kind == "deck" {
        return ResolvedKnowledgeTarget::Redirect(match canvas_id {
            Some(cid) => format!("/apps/slides/{cid}"),
            None => "/knowledge?kind=deck".into(),
        });
    }
    if kind == "design" {
        return ResolvedKnowledgeTarget::Redirect(match canvas_id {
            Some(cid) => format!("/apps/designs/{cid}"),
            None => "/knowledge?kind=design".into(),
        });
    }
    if kind == "sheet" || sheet_workbook_id.is_some() {
        return ResolvedKnowledgeTarget::Redirect(match sheet_workbook_id {
            Some(wid) => format!("/sheets/{wid}"),
            None => "/sheets".into(),
        });
    }
    if kind == "pdf" && valid(&id) {
        let src = page["embeds"]
            .as_array()
            .and_then(|arr| arr.iter().find_map(|e| e["url"].as_str()))
            .filter(|u| crate::live::media::document_resource(u).is_some())
            .map_or_else(|| format!("/api/v1/knowledge/assets/{id}"), str::to_owned);
        return ResolvedKnowledgeTarget::Pdf {
            source_path: src,
            title: if title.is_empty() {
                "PDF".into()
            } else {
                title
            },
        };
    }
    ResolvedKnowledgeTarget::Markdown
}
fn valid(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}
fn body(page: &Value) -> &str {
    page["body_md"].as_str().unwrap_or("")
}
fn check_page(page: Value, id: Option<&str>) -> Result<Value, &'static str> {
    if page["id"]
        .as_str()
        .is_some_and(|s| valid(s) && id.is_none_or(|i| s == i))
        && page["version_id"].as_str().is_some_and(valid)
    {
        Ok(page)
    } else {
        Err("The server returned an invalid page or version.")
    }
}
fn write_body(page: &Value, text: &str) -> Option<Value> {
    let version = page["version_id"].as_str().filter(|s| valid(s))?;
    Some(json!({"body_md":text,"base_version_id":version}))
}

impl Workspace {
    pub(super) fn note_recovery(&self, cx: &App) -> Recovery {
        Self::recover_editor(&self.knowledge, cx)
    }
    pub(super) fn recover_editor(k: &Knowledge, cx: &App) -> Recovery {
        let text = k.editor.read(cx).value();
        let dirty = k.editable() && (k.saving || text.as_ref() != body(&k.page));
        Recovery {
            preferences: k.tree.data.preferences.clone(),
            id: k.id.clone().or_else(|| k.restoring.clone()),
            page: if dirty { k.page.clone() } else { Value::Null },
            draft: dirty.then(|| text.to_string()),
            panel: k.panel,
        }
    }
    pub(super) fn restore_note(&mut self, saved: Recovery, w: &mut Window, cx: &mut Context<Self>) {
        if self.client.is_none() {
            return;
        }
        self.knowledge.panel = saved.panel;
        self.knowledge.tree.data.preferences = saved.preferences;
        if let Some(id) = saved.id.filter(|s| valid(s)) {
            if let Some(draft) = saved.draft
                && let Ok(page) = check_page(saved.page, Some(&id))
            {
                self.present_note(page, Some(draft), w, cx);
            }
            self.knowledge.restoring = Some(id.clone());
            self.load_page(id, w, cx);
        }
    }
    pub(super) fn enter_knowledge(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.client.is_none() {
            return;
        }
        self.area = sidebar::Area::Knowledge;
        if !self.knowledge.loaded {
            self.knowledge.loaded = true;
            self.refresh_explorer(w, cx);
            if self.knowledge.id.is_none() {
                self.refresh_home(w, cx);
            }
        }
        if self.knowledge.editable() && !self.knowledge.graph_open {
            self.knowledge.editor.update(cx, |s, cx| s.focus(w, cx));
        } else {
            w.focus(&self.focus, cx)
        }
        cx.notify();
    }
    pub(super) fn sync_knowledge(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.client.is_none() || self.desktop.offline {
            return;
        }
        if self.knowledge.loaded {
            self.refresh_explorer(w, cx);
            if self.knowledge.graph_open {
                self.refresh_graph(w, cx)
            }
            if self.knowledge.id.is_none() {
                self.refresh_home(w, cx)
            }
        }
        if (self.knowledge.id.is_some() || self.knowledge.restoring.is_some())
            && !self.knowledge.saving
            && !self.knowledge.loading
        {
            self.reload_note(w, cx);
        }
    }
    pub(super) fn open_note(&mut self, id: String, w: &mut Window, cx: &mut Context<Self>) {
        self.open_note_with_query(id, HashMap::new(), w, cx);
    }
    pub(super) fn open_note_with_query(
        &mut self,
        id: String,
        query: HashMap<String, String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !valid(&id) {
            return;
        }
        self.knowledge.route_query = query;
        self.open_linked_note(id, None, self.wants_tab(w, cx), w, cx);
    }
    pub(super) fn new_note(
        &mut self,
        title: String,
        folder: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if title.trim().is_empty() {
            self.knowledge.error = Some("Enter a title.".into());
            cx.notify();
            return;
        }
        self.go_note(Destination::Create(title.trim().into(), folder), w, cx);
    }
    pub(super) fn forget_note(&mut self, id: String, w: &mut Window, cx: &mut Context<Self>) {
        if self.knowledge.id.as_ref() == Some(&id) {
            self.go_note(Destination::Home, w, cx)
        }
    }
    fn go_note(&mut self, dest: Destination, w: &mut Window, cx: &mut Context<Self>) {
        if self.client.is_none() {
            return;
        }
        let k = &mut self.knowledge;
        k.graph_open = false;
        if !matches!(dest, Destination::Copy(..))
            && k.editable()
            && (k.saving || k.editor.read(cx).value().as_ref() != body(&k.page))
        {
            if k.conflict.is_none() {
                k.pending = Some(dest);
                self.save_note(w, cx);
            }
            return;
        }
        self.knowledge.restoring = None;
        if self.nav.current() != NOTE {
            self.navigate_to(NOTE, false, w, cx)
        }
        self.area = sidebar::Area::Knowledge;
        self.knowledge.error = None;
        match dest {
            Destination::Home
            | Destination::Browse(_)
            | Destination::Bases
            | Destination::AllNotes
            | Destination::SavedBase(_) => {
                let k = &mut self.knowledge;
                k.id = None;
                k.page = Value::Null;
                k.pdf_target = None;
                k.base_body.clear();
                k.last_snapshot.clear();
                k.undo_stack.clear();
                k.redo_stack.clear();
                k.notice = None;
                k.generation += 1;
                k.reading += 1;
                k.loading = false;
                k.dirty = false;
                k.conflict = None;
                k.pending = None;
                self.pages[NOTE].page.title = "Knowledge".into();
                self.refresh_home(w, cx);
                if let Destination::Browse(pane) = dest {
                    self.select_home_pane(pane, w, cx);
                } else if let Destination::SavedBase(id) = dest {
                    self.open_saved_base(id, w, cx)
                } else if !matches!(dest, Destination::Home) {
                    self.open_bases(matches!(dest, Destination::AllNotes), w, cx)
                }
            }
            Destination::Import(title, folder, text) => {
                self.create_note(title, folder, Some(text), w, cx)
            }
            Destination::Page(id, anchor) => self.fetch_page(id, anchor, w, cx),
            Destination::Create(title, folder) => self.create_note(title, folder, None, w, cx),
            Destination::Copy(title, folder) => self.create_note(
                title,
                folder,
                Some(self.knowledge.editor.read(cx).value().to_string()),
                w,
                cx,
            ),
        }
        cx.notify();
    }
    fn create_note(
        &mut self,
        title: String,
        folder: String,
        copy: Option<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.knowledge.saving {
            return;
        }
        self.knowledge.reading += 1;
        let ticket = self.knowledge.reading;
        self.knowledge.loading = true;
        let mut data = json!({"title":title,"path":join_path(&folder,&title)});
        if let Some(text) = copy {
            data["body_md"] = json!(text);
        }
        self.note_request(
            Method::POST,
            "/api/v1/wiki/pages".into(),
            Some(data),
            w,
            cx,
            move |ws, res, w, cx| {
                if ticket != ws.knowledge.reading {
                    return;
                }
                ws.knowledge.loading = false;
                match res.and_then(|page| check_page(page, None)) {
                    Ok(page) => {
                        ws.present_note(page, None, w, cx);
                        ws.refresh_explorer(w, cx)
                    }
                    Err(e) => ws.knowledge.error = Some(e.into()),
                }
            },
        )
    }
    pub(super) fn reload_note(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self
            .knowledge
            .id
            .clone()
            .or_else(|| self.knowledge.restoring.clone())
        {
            self.load_page(id, w, cx)
        }
    }
    fn load_page(&mut self, id: String, w: &mut Window, cx: &mut Context<Self>) {
        self.fetch_page(id, None, w, cx);
    }
    fn fetch_page(
        &mut self,
        id: String,
        anchor: Option<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let k = &mut self.knowledge;
        k.reading += 1;
        let ticket = k.reading;
        k.loading = k.id.as_ref() != Some(&id);
        self.note_request(
            Method::GET,
            format!("/api/v1/knowledge/pages/{id}"),
            None,
            w,
            cx,
            move |ws, res, w, cx| {
                let k = &mut ws.knowledge;
                if ticket != k.reading {
                    return;
                }
                k.loading = false;
                let page = match res.and_then(|page| check_page(page, Some(&id))) {
                    Ok(page) => page,
                    Err(e) => {
                        k.error = Some(e.into());
                        return;
                    }
                };
                k.restoring = None;
                let query = std::mem::take(&mut k.route_query);
                match resolve_knowledge_target(&page, &query) {
                    ResolvedKnowledgeTarget::Redirect(hosted_path) => {
                        k.id = None;
                        k.page = Value::Null;
                        k.pdf_target = None;
                        k.dirty = false;
                        k.conflict = None;
                        ws.hub_open(&hosted_path, w, cx);
                        return;
                    }
                    ResolvedKnowledgeTarget::Pdf { source_path, title } => {
                        k.generation += 1;
                        k.id = page["id"].as_str().map(str::to_owned);
                        k.page = page;
                        k.pdf_target = Some((source_path.clone(), title.clone()));
                        k.dirty = false;
                        k.conflict = None;
                        k.error = None;
                        ws.update_note_chrome(w, cx);
                        ws.ensure_knowledge_pdf(source_path, title, None, w, cx);
                        return;
                    }
                    ResolvedKnowledgeTarget::Markdown => {}
                }
                if k.id.as_ref() == Some(&id) && k.pdf_target.is_none() {
                    if k.saving {
                        return;
                    }
                    let text = k.editor.read(cx).value().to_string();
                    if text != body(&k.page) && text != body(&page) {
                        k.dirty = true;
                        if page["version_id"] != k.page["version_id"] {
                            let base = if k.base_body.is_empty() {
                                body(&k.page).to_owned()
                            } else {
                                k.base_body.clone()
                            };
                            match kn_folder_sync_merge_markdown_three_way(
                                Some(base),
                                text.clone(),
                                body(&page).to_owned(),
                            ) {
                                KnMarkdownMergeOutcome::Clean { mut merged_content } => {
                                    if !text.ends_with('\n')
                                        && !body(&page).ends_with('\n')
                                        && merged_content.ends_with('\n')
                                    {
                                        merged_content.pop();
                                    }
                                    if k.undo_stack.last() != Some(&text) {
                                        k.undo_stack.push(text);
                                        if k.undo_stack.len() > 200 {
                                            k.undo_stack.remove(0);
                                        }
                                    }
                                    k.redo_stack.clear();
                                    k.page = page;
                                    k.base_body = body(&k.page).to_owned();
                                    k.last_snapshot = merged_content.clone();
                                    k.conflict = None;
                                    k.pending = None;
                                    k.error = None;
                                    k.notice = Some("Merged non-overlapping server update.".into());
                                    k.applying_history = true;
                                    k.editor.update(cx, |s, cx| {
                                        s.set_value(merged_content.clone(), w, cx)
                                    });
                                    k.applying_history = false;
                                    let is_dirty = merged_content != body(&k.page);
                                    k.dirty = is_dirty;
                                    ws.update_note_chrome(w, cx);
                                    if is_dirty {
                                        ws.schedule_note_save(w, cx);
                                    }
                                }
                                KnMarkdownMergeOutcome::Conflict { .. } => {
                                    k.conflict = Some(page);
                                    k.pending = None;
                                    k.error = None;
                                }
                            }
                        } else if k.conflict.is_none() && k.error.is_none() {
                            ws.schedule_note_save(w, cx);
                        }
                        return;
                    }
                    if text == body(&page) {
                        k.page = page;
                        k.base_body = body(&k.page).to_owned();
                        k.last_snapshot = text;
                        k.dirty = false;
                        k.conflict = None;
                        k.error = None;
                        ws.update_note_chrome(w, cx);
                        if let Some(anchor) = anchor {
                            ws.jump_note_anchor(anchor, w, cx)
                        }
                        return;
                    }
                }
                ws.present_note(page, None, w, cx);
                if let Some(anchor) = anchor {
                    ws.jump_note_anchor(anchor, w, cx)
                }
            },
        );
        cx.notify()
    }
    fn update_note_chrome(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.pages[NOTE].page.title = self.knowledge.page["title"]
            .as_str()
            .unwrap_or("Knowledge")
            .to_owned();
        if self.knowledge.panel {
            self.refresh_note_panels(w, cx)
        }
        self.sync_note_media(cx);
        self.sync_note_links(cx);
        self.refresh_note_preview(cx);
        self.refresh_assets(w, cx);
        cx.notify()
    }
    fn present_note(
        &mut self,
        page: Value,
        draft: Option<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let k = &mut self.knowledge;
        k.generation += 1;
        k.changes += 1;
        k.id = page["id"].as_str().map(str::to_owned);
        k.page = page;
        k.pdf_target = None;
        k.conflict = None;
        k.error = None;
        k.notice = None;
        k.saving = false;
        k.loading = false;
        k.pending = None;
        k.base_body = body(&k.page).to_owned();
        let text = draft.unwrap_or_else(|| k.base_body.clone());
        k.last_snapshot = text.clone();
        k.undo_stack.clear();
        k.redo_stack.clear();
        k.applying_history = false;
        k.dirty = text != body(&k.page);
        // New editor identity resets undo, IME and outstanding input completions.
        k.editor = cx.new(|cx| highlight::state(text, w, cx));
        cx.subscribe_in(
            &k.editor,
            w,
            |ws, editor, event: &gpui_component::input::InputEvent, w, cx| {
                if matches!(event, gpui_component::input::InputEvent::Change)
                    && editor == &ws.knowledge.editor
                {
                    ws.note_changed(w, cx);
                }
            },
        )
        .detach();
        self.reset_note_editor(w, cx);
        self.update_note_chrome(w, cx);
        if self.nav.current() == NOTE
            && self.nav.note_slot(self.nav.active()) == self.note_slot
            && !self.knowledge.graph_open
            && self.knowledge.editable()
        {
            self.knowledge.editor.update(cx, |s, cx| s.focus(w, cx));
        }
    }
    fn note_changed(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let k = &mut self.knowledge;
        let current = k.editor.read(cx).value().to_string();
        if !k.applying_history && current != k.last_snapshot {
            let prev = std::mem::replace(&mut k.last_snapshot, current.clone());
            if k.undo_stack.last() != Some(&prev) {
                k.undo_stack.push(prev);
                if k.undo_stack.len() > 200 {
                    k.undo_stack.remove(0);
                }
            }
            k.redo_stack.clear();
        }
        k.dirty = current != body(&k.page);
        k.error = None;
        self.note_text_changed(w, cx);
        self.schedule_note_save(w, cx);
    }
    pub(super) fn step_note_history(
        &mut self,
        redo: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let k = &mut self.knowledge;
        let target = if redo {
            k.redo_stack.pop()
        } else {
            k.undo_stack.pop()
        };
        let Some(next_text) = target else {
            return false;
        };
        let current = k.editor.read(cx).value().to_string();
        if redo {
            k.undo_stack.push(current);
        } else {
            k.redo_stack.push(current);
        }
        k.last_snapshot = next_text.clone();
        k.applying_history = true;
        k.editor
            .update(cx, |s, cx| s.set_value(next_text.clone(), w, cx));
        k.applying_history = false;
        k.dirty = next_text != body(&k.page);
        self.note_text_changed(w, cx);
        self.schedule_note_save(w, cx);
        true
    }
    fn schedule_note_save(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let k = &mut self.knowledge;
        k.changes += 1;
        let epoch = k.changes;
        let slot = self.note_slot;
        if !k.dirty || k.conflict.is_some() || k.saving || self.desktop.offline {
            return;
        }
        cx.spawn_in(w, async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(850))
                .await;
            let _ = this.update_in(cx, |ws, w, cx| {
                if ws.note_slot == slot && ws.knowledge.changes == epoch {
                    use gpui::EntityInputHandler;
                    if ws
                        .knowledge
                        .editor
                        .update(cx, |s, cx| s.marked_text_range(w, cx).is_some())
                    {
                        ws.schedule_note_save(w, cx);
                    } else {
                        ws.save_note(w, cx)
                    }
                }
            });
        })
        .detach()
    }
    pub(super) fn set_note_markdown(
        &mut self,
        text: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.knowledge
            .editor
            .update(cx, |s, cx| s.set_value(text, w, cx));
        self.note_changed(w, cx);
    }
    pub(super) fn save_note(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let k = &mut self.knowledge;
        if k.saving || !k.editable() || k.conflict.is_some() {
            return;
        }
        let Some(id) = k.id.clone() else { return };
        let text = k.editor.read(cx).value().to_string();
        if text == body(&k.page) {
            k.dirty = false;
            if let Some(dest) = k.pending.take() {
                self.go_note(dest, w, cx)
            }
            return;
        }
        if self.desktop.offline || self.desktop.expired {
            k.error = Some("Reconnect before leaving this draft.".into());
            cx.notify();
            return;
        }
        let Some(payload) = write_body(&k.page, &text) else {
            k.error = Some("Missing base version. Reload this page.".into());
            cx.notify();
            return;
        };
        k.saving = true;
        k.dirty = true;
        k.reading += 1;
        k.error = None;
        let generation = k.generation;
        self.note_request(
            Method::PUT,
            format!("/api/v1/wiki/pages/{id}"),
            Some(payload),
            w,
            cx,
            move |ws, res, w, cx| {
                let k = &mut ws.knowledge;
                if k.generation != generation {
                    return;
                }
                k.saving = false;
                match res.and_then(|p| check_page(p, Some(&id))) {
                    Ok(page) => {
                        k.page = page;
                        k.base_body = body(&k.page).to_owned();
                        k.dirty = k.editor.read(cx).value().as_ref() != text;
                        let dirty = k.dirty;
                        let pending = k.pending.take();
                        ws.update_note_chrome(w, cx);
                        ws.refresh_explorer(w, cx);
                        if let Some(dest) = pending {
                            ws.go_note(dest, w, cx)
                        } else if dirty {
                            ws.schedule_note_save(w, cx)
                        }
                    }
                    Err(e) => {
                        k.error = Some(e.into());
                        k.pending = None;
                        // A timeout may mean the save succeeded. Re-read before a retry.
                        ws.reload_note(w, cx);
                    }
                }
            },
        );
        cx.notify()
    }
    fn follow_wiki(&mut self, target: String, w: &mut Window, cx: &mut Context<Self>) {
        self.resolve_wiki(target, self.wants_tab(w, cx), w, cx)
    }
    pub(super) fn resolve_wiki(
        &mut self,
        target: String,
        new_tab: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let epoch = (self.knowledge.generation, self.knowledge.reading);
        let parsed =
            vesper_client_knowledge::editor::syntax::parse_wiki_target(&format!("[[{target}]]"));
        let anchor = parsed.as_ref().and_then(|p| p.anchor.clone());
        let path = parsed
            .as_ref()
            .map_or(target.as_str(), |p| p.target.as_str());
        if path.is_empty()
            && anchor.is_some()
            && let Some(id) = self.knowledge.id.clone()
        {
            self.open_linked_note(id, anchor, new_tab, w, cx);
            return;
        }
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("ref", path)
            .finish();
        self.note_request(
            Method::GET,
            format!("/api/v1/knowledge/resolve?{query}"),
            None,
            w,
            cx,
            move |ws, res, w, cx| {
                if epoch != (ws.knowledge.generation, ws.knowledge.reading)
                    || ws.nav.current() != NOTE
                    || ws.nav.note_slot(ws.nav.active()) != ws.note_slot
                {
                    return;
                }
                match res {
                    Ok(v) => {
                        let link = &v["links"][0]["target"];
                        if matches!(link["kind"].as_str(), Some("artifact" | "section"))
                            && let Some(id) = link["id"].as_str()
                        {
                            if valid(id) {
                                ws.open_linked_note(id.to_string(), anchor, new_tab, w, cx)
                            }
                        } else {
                            ws.knowledge.error =
                                Some(format!("No Knowledge page found for {target}"))
                        }
                    }
                    Err(e) => ws.knowledge.error = Some(e.into()),
                }
            },
        )
    }
    /// Resolve a `[[wikilink]]` clicked inside a chat reply without assuming
    /// the active tab is already a Knowledge note.
    pub(in crate::shell) fn open_chat_wiki_link(
        &mut self,
        target: String,
        new_tab: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.client.is_none() {
            return;
        }
        let epoch = self.account.epoch;
        let chat_page = self.visible_chat();
        let parsed =
            vesper_client_knowledge::editor::syntax::parse_wiki_target(&format!("[[{target}]]"));
        let anchor = parsed.as_ref().and_then(|p| p.anchor.clone());
        let path = parsed
            .as_ref()
            .map_or(target.as_str(), |p| p.target.as_str());
        if path.is_empty() {
            return;
        }
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("ref", path)
            .finish();
        self.request(
            Method::GET,
            format!("/api/v1/knowledge/resolve?{query}"),
            None,
            w,
            cx,
            move |ws, res, w, cx| {
                if ws.account.epoch != epoch {
                    return;
                }
                match res {
                    Ok(v) => {
                        let link = &v["links"][0]["target"];
                        if matches!(link["kind"].as_str(), Some("artifact" | "section"))
                            && let Some(id) = link["id"].as_str()
                            && valid(id)
                        {
                            ws.open_linked_note(id.to_string(), anchor, new_tab, w, cx);
                        } else if let Some(d) = ws.pages.get_mut(chat_page) {
                            d.notice = Some(format!("No Knowledge page found for {target}"));
                        }
                    }
                    Err(e) => {
                        if let Some(d) = ws.pages.get_mut(chat_page) {
                            d.notice = Some(e.into());
                        }
                    }
                }
            },
        );
    }
    pub(super) fn knowledge_link(
        &mut self,
        area: &str,
        id: Option<&str>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match (area, id) {
            ("graph" | "connect", _) => {
                self.navigate(NOTE, w, cx);
                self.show_graph(w, cx);
                if area == "connect" {
                    self.show_connections(None, w, cx)
                }
            }
            ("bases", Some(id)) => self.go_note(Destination::SavedBase(id.to_owned()), w, cx),
            ("bases", None) => self.go_note(Destination::Bases, w, cx),
            ("attachments", Some(id)) => {
                self.navigate(NOTE, w, cx);
                self.knowledge.graph_open = false;
                self.explorer_preview(id.to_owned(), w, cx)
            }
            _ => self.go_note(Destination::Home, w, cx),
        }
    }
    fn show_graph(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.knowledge.graph_open = true;
        self.refresh_graph(w, cx);
        cx.notify()
    }
    fn leave_graph(&mut self, _w: &mut Window, cx: &mut Context<Self>) {
        self.knowledge.graph_open = false;
        cx.notify()
    }
}

#[cfg(all(test, feature = "snapshots"))]
mod parity_tests;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_versionless_writes_or_mismatched_page_responses() {
        let page = json!({"id":"one","version_id":"base","body_md":"old"});
        assert_eq!(
            write_body(&page, "edit").unwrap(),
            json!({"base_version_id":"base","body_md":"edit"})
        );
        assert!(write_body(&json!({"id":"one"}), "draft").is_none());
        assert!(check_page(page, Some("other")).is_err());
        assert!(!valid("../other"));
    }

    #[test]
    fn knowledge_targets_route_decks_designs_canvases_sheets_and_pdfs_without_readonly_stub() {
        let mut q = HashMap::new();
        q.insert("brief".into(), "Launch plan".into());
        assert_eq!(
            resolve_knowledge_target(&json!({"id":"p1","kind":"deck","canvas_id":"deck-9"}), &q),
            ResolvedKnowledgeTarget::Redirect("/apps/slides/deck-9?brief=Launch%20plan".into())
        );
        assert_eq!(
            resolve_knowledge_target(
                &json!({"id":"p2","kind":"design","canvas_id":"des-3"}),
                &HashMap::new()
            ),
            ResolvedKnowledgeTarget::Redirect("/apps/designs/des-3".into())
        );
        assert_eq!(
            resolve_knowledge_target(
                &json!({"id":"p3","kind":"sheet","sheet_workbook_id":"wb-7"}),
                &HashMap::new()
            ),
            ResolvedKnowledgeTarget::Redirect("/sheets/wb-7".into())
        );
        assert_eq!(
            resolve_knowledge_target(
                &json!({"id":"p4","kind":"document","canvas_id":"cv-2","body_md":""}),
                &HashMap::new()
            ),
            ResolvedKnowledgeTarget::Redirect("/canvases/cv-2".into())
        );
        // Promoted wiki document with canvas_id provenance AND body_md stays editable Markdown.
        assert_eq!(
            resolve_knowledge_target(
                &json!({"id":"p5","kind":"document","canvas_id":"cv-2","body_md":"# Promoted"}),
                &HashMap::new()
            ),
            ResolvedKnowledgeTarget::Markdown
        );
        assert_eq!(
            resolve_knowledge_target(
                &json!({
                    "id":"p6",
                    "kind":"document",
                    "title":"Spec",
                    "body_md":"![[attachment:a1/Spec.pdf]]",
                    "embeds":[{"ref":"attachment:a1/Spec.pdf","available":true,"content_type":"application/pdf","url":"/api/v1/knowledge/assets/a1","title":"Spec.pdf"}]
                }),
                &HashMap::new()
            ),
            ResolvedKnowledgeTarget::Pdf {
                source_path: "/api/v1/knowledge/assets/a1".into(),
                title: "Spec.pdf".into()
            }
        );
    }
}
