//! The Spaces directory, individual space hubs and their shared context.
use super::*;
use crate::shell::style as hig;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use vesper_app_core::{ChatSummary, SpaceSummary};
use vesper_client_shell::workspace::spaces as logic;
use vesper_transport::Method;

mod forms;
pub(super) use forms::advanced::{policy_for as gate_policy, preset as gate_preset};
mod hub;
mod resources;
#[cfg(test)]
mod tests;

const API: &str = "/api/v1";
type Cx<'a> = Context<'a, Workspace>;

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum Tab {
    Overview,
    Chats,
    Tasks,
    Branches,
    SharedContext,
    Sources,
    Memory,
    Coordinator,
    Settings,
}
use Tab::{
    Branches, Chats, Coordinator, Memory, Overview, Settings, SharedContext, Sources, Tasks,
};

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct Location {
    pub(super) id: Option<String>,
    tab: Tab,
    search: String,
    filter: String,
    oldest: bool,
}
impl Location {
    pub(super) fn overview(id: Option<String>) -> Self {
        Self {
            tab: if id.is_some() { Overview } else { Chats },
            id,
            search: String::new(),
            filter: "All".into(),
            oldest: false,
        }
    }
}
pub(super) struct Spaces {
    owner: Option<u64>,
    parked: BTreeMap<u64, Location>,
    pub(super) pinning: Option<std::rc::Rc<()>>,
    pub(super) drafts: BTreeMap<String, usize>,
    pub(super) id: Option<String>,
    tab: Tab,
    last_update: Option<std::time::Instant>,
    pin_revision: u64,
    edit_on_load: bool,
    generation: u64,
    data: BTreeMap<&'static str, Value>,
    loading: BTreeSet<&'static str>,
    failures: BTreeMap<&'static str, &'static str>,
    saving: bool,
    error: Option<&'static str>,
    confirm: Option<String>,
    search: Entity<InputState>,
    filter: &'static str,
    oldest: bool,
    form: Option<forms::Form>,
}

fn input(label: &'static str, value: &str, w: &mut Window, cx: &mut Cx) -> Entity<InputState> {
    let field = cx.new(|cx| {
        InputState::new(w, cx)
            .placeholder(label)
            .default_value(value.to_owned())
    });
    cx.observe(&field, |_, _, cx| cx.notify()).detach();
    field
}
fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}
fn num(v: &Value, key: &str) -> i64 {
    v[key].as_i64().unwrap_or_default()
}
fn list<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v[key].as_array().map_or(&[], Vec::as_slice)
}
fn matches_query(query: &str, fields: &[&str]) -> bool {
    query.split_whitespace().all(|word| {
        fields
            .iter()
            .any(|f| f.to_lowercase().contains(&word.to_lowercase()))
    })
}
fn summary(v: &Value) -> Option<SpaceSummary> {
    serde_json::from_value::<SpaceSummary>(v.clone())
        .ok()
        .filter(|x| !x.id.is_empty())
}
fn upsert(spaces: &mut Vec<SpaceSummary>, space: SpaceSummary) {
    if let Some(old) = spaces.iter_mut().find(|x| x.id == space.id) {
        *old = space
    } else {
        spaces.push(space)
    }
}

impl Workspace {
    /// Adds a space the server just returned to the cached list, then reloads
    /// the list. Returns its id, or `None` if the response isn't a space.
    pub(super) fn adopt_created_space(
        &mut self,
        data: &Value,
        w: &mut Window,
        cx: &mut Cx,
    ) -> Option<String> {
        let space = summary(data)?;
        let id = space.id.clone();
        upsert(&mut self.spaces, space);
        self.read_spaces("spaces", false, w, cx);
        Some(id)
    }
}

impl Spaces {
    /// Stands in for a load from the server.
    #[cfg(all(test, feature = "snapshots"))]
    pub(in crate::shell) fn seed(&mut self, key: &'static str, data: Value) {
        self.data.insert(key, data);
    }
    pub(super) fn update_pins(&mut self, id: &str, data: &Value) {
        if self.id.as_deref() == Some(id) {
            self.pin_revision += 1;
            self.data.insert("result-pins", data.clone());
        }
    }
    pub(super) fn new(w: &mut Window, cx: &mut Cx) -> Self {
        Self {
            pinning: None,
            last_update: None,
            pin_revision: 0,
            edit_on_load: false,
            drafts: BTreeMap::new(),
            id: None,
            tab: Chats,
            generation: 0,
            data: BTreeMap::new(),
            loading: BTreeSet::new(),
            failures: BTreeMap::new(),
            saving: false,
            error: None,
            confirm: None,
            search: input("Search", "", w, cx),
            owner: None,
            parked: Default::default(),
            filter: "All",
            oldest: false,
            form: None,
        }
    }
    pub(super) fn get(&self, key: &str) -> &Value {
        self.data.get(key).unwrap_or(&Value::Null)
    }
    pub(super) fn has_more(&self, key: &str) -> bool {
        self.get(key)["has_more"] == true && !self.failures.contains_key(key)
    }
    pub(super) fn is_loading(&self, key: &str) -> bool {
        self.loading.contains(key)
    }
    fn rows(&self, key: &str) -> &[Value] {
        list(self.get(key), key)
    }
    fn composer_space(&self) -> Option<&str> {
        let id = self.id.as_deref()?;
        let visible = self.tab == Overview
            || (self.tab == Chats && matches!(self.filter, "All" | "All chats"));
        (visible
            && self.form.is_none()
            && !self.saving
            && self.get("space")["id"].as_str() == Some(id))
        .then_some(id)
    }
    fn path(&self) -> String {
        format!("/chat-spaces/{}", self.id.as_deref().unwrap_or_default())
    }
    fn endpoint(&self, key: &str, offset: usize) -> String {
        let id = self.id.as_deref().unwrap_or("all");
        match key {
            "spaces" => "/chat-spaces".into(),
            "space" => self.path(),
            "items" if self.tab == Sources => format!("/library?offset={offset}"),
            "canvases" => "/canvases".into(),
            "items" if self.id.is_some() => format!("/inbox?space_id={id}"),
            "items" => "/inbox".into(),
            "proposals" if self.tab == Overview => {
                format!("/calendar/proposals?status=pending&space_id={id}")
            }
            "connectors" => "/connectors".into(),
            "chats" => format!("/chats?space={id}&persona_id=all&offset={offset}"),
            "memories" => format!("/memories?space_id={id}&offset={offset}"),
            "proposals" => format!("{}/memory-proposals?state=pending", self.path()),
            "threads" => format!("{}/coordinator/threads", self.path()),
            "branches" if self.id.is_none() => "/chat-spaces/branches".into(),
            "links" => format!("{}/knowledge", self.path()),
            _ => format!("{}/{key}", self.path()),
        }
    }
}

impl Workspace {
    #[cfg(feature = "snapshots")]
    pub(super) fn space_view_ready(&self) -> bool {
        let v = &self.space_view;
        assert!(v.failures.is_empty(), "{:?}", v.failures);
        v.loading.is_empty() && !v.rows("chats").is_empty()
    }
    pub(super) fn create_space(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.show_spaces(None, w, cx);
        self.edit_space(w, cx);
    }
    pub(super) fn refresh_overview(&mut self, w: &mut Window, cx: &mut Cx) {
        if self.space_view.tab != Overview || self.client.is_none() {
            return;
        }
        for key in [
            "items",
            "tasks",
            "branches",
            "chats",
            "proposals",
            "result-pins",
        ] {
            if self.space_view.data.contains_key(key) {
                self.read_spaces(key, false, w, cx);
            }
        }
    }
    pub(super) fn resume_spaces(&mut self, w: &mut Window, cx: &mut Cx) {
        if self.space_view.generation == 0 {
            self.show_spaces(None, w, cx);
        } else {
            self.navigate(SPACES, w, cx);
        }
    }

    pub(super) fn show_spaces(
        &mut self,
        id: Option<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tab = if id.is_some() { Overview } else { Chats };
        self.show_space_tab(id, tab, w, cx);
    }

    pub(super) fn manage_space(&mut self, id: String, w: &mut Window, cx: &mut Cx) {
        self.show_spaces(Some(id), w, cx);
        self.space_view.edit_on_load = true;
    }

    pub(super) fn space_repositories(&mut self, id: String, w: &mut Window, cx: &mut Cx) {
        self.show_space_tab(Some(id), SharedContext, w, cx);
    }

    fn show_space_tab(&mut self, id: Option<String>, tab: Tab, w: &mut Window, cx: &mut Cx) {
        self.area = sidebar::Area::Spaces;
        self.park_space(cx);
        self.space_view.owner = None;
        self.load_space_tab(id, tab, w, cx);
        if !self.wants_tab(w, cx) {
            self.space_view
                .parked
                .remove(&self.nav.note_slot(self.nav.active()));
        }
        self.navigate(super::SPACES, w, cx);
    }

    // A draft uses the normal chat editor and session. Only a send promotes
    // it into history. Browsing a space never creates a chat on the server.
    pub(super) fn ensure_space_draft(&mut self, w: &mut Window, cx: &mut Cx) {
        let v = &self.space_view;
        let Some(id) = v.composer_space() else { return };
        if self.client.is_none() || v.drafts.contains_key(id) {
            return;
        }
        let id = id.to_owned();
        let page = self.pages.len();
        let mut draft = Document::new(Page::chat("New chat"), false, w, cx);
        draft.space_id = Some(id.clone());
        self.pages.push(draft);
        self.space_view.drafts.insert(id, page);
        self.attach_chat(page, w, cx);
    }

    pub(super) fn is_inline_draft(&self, i: usize) -> bool {
        self.pages[i]
            .space_id
            .as_ref()
            .is_some_and(|id| self.space_view.drafts.get(id) == Some(&i))
    }

    pub(super) fn composer_page(&self) -> usize {
        let index = self.nav.current();
        let v = &self.space_view;
        if index == SPACES
            && self.client.is_some()
            && let Some(id) = v.composer_space()
            && let Some(&draft) = v.drafts.get(id)
        {
            return draft;
        }
        index
    }

    pub(super) fn open_space_draft(&mut self, i: usize, w: &mut Window, cx: &mut Cx) {
        self.space_view.drafts.retain(|_, page| *page != i);
        self.archive_view = false;
        self.area = sidebar::Area::Chats;
        self.navigate(i, w, cx);
    }

    pub(super) fn restore_space(&mut self, id: Option<String>, w: &mut Window, cx: &mut Cx) {
        self.load_space_tab(id, Chats, w, cx)
    }
    fn load_space_tab(&mut self, id: Option<String>, tab: Tab, w: &mut Window, cx: &mut Cx) {
        let v = &mut self.space_view;
        v.generation += 1;
        v.id = id;
        v.tab = tab;
        v.edit_on_load = false;
        v.last_update = None;
        v.data.clear();
        v.failures.clear();
        v.loading.clear();
        v.saving = false;
        v.error = None;
        v.confirm = None;
        v.form = None;
        v.filter = if v.id.is_some() && tab == Chats {
            "All chats"
        } else {
            "All"
        };
        v.oldest = false;
        v.search.update(cx, |state, cx| state.set_value("", w, cx));
        if self.client.is_some() {
            let keys: &[&str] = if v.id.is_none() {
                &["spaces", "items", "chats", "branches"]
            } else {
                match tab {
                    Overview => &[
                        "space",
                        "chats",
                        "tasks",
                        "branches",
                        "items",
                        "result-pins",
                        "proposals",
                    ],
                    Chats => &["space", "chats"],
                    Tasks => &["space", "tasks"],
                    Branches => &["space", "branches"],
                    SharedContext => &["space", "repositories", "links", "connectors"],
                    Sources => &["space", "sources"],
                    Memory => &["space", "memories", "proposals"],
                    Coordinator => &["space", "threads"],
                    Settings => &["space", "connectors"],
                }
            };
            for &key in keys {
                self.read_spaces(key, false, w, cx)
            }
        }
        cx.notify()
    }

    pub(super) fn read_spaces(
        &mut self,
        key: &'static str,
        more: bool,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let v = &mut self.space_view;
        if self.client.is_none() || !v.loading.insert(key) {
            return;
        }
        v.failures.remove(key);
        let generation = v.generation;
        let pin_revision = v.pin_revision;
        let offset = if more { v.rows(key).len() } else { 0 };
        let path = v.endpoint(key, offset);
        self.request(
            Method::GET,
            format!("{API}{path}"),
            None,
            w,
            cx,
            move |this, result, w, cx| {
                let v = &mut this.space_view;
                if generation != v.generation || this.client.is_none() {
                    return;
                }
                v.loading.remove(key);
                if key == "result-pins" && pin_revision != v.pin_revision {
                    cx.notify();
                    return;
                }
                let expected = v.id.clone();
                let mut fresh = Vec::new();
                match result {
                    Ok(mut data)
                        if (key == "space"
                            && summary(&data).is_some()
                            && data["id"].as_str() == v.id.as_deref())
                            || (key != "space" && data[key].is_array()) =>
                    {
                        if key == "chats" {
                            fresh = list(&data, key).to_vec();
                        }
                        if more {
                            let mut combined = v.rows(key).to_vec();
                            combined.extend_from_slice(list(&data, key));
                            data[key] = Value::Array(combined);
                        }
                        if key == "spaces" {
                            this.spaces = list(&data, key).iter().filter_map(summary).collect();
                        } else if key == "space"
                            && let Some(space) = summary(&data)
                        {
                            upsert(&mut this.spaces, space)
                        }
                        if matches!(key, "chats" | "branches" | "tasks") {
                            v.last_update = Some(std::time::Instant::now());
                        }
                        v.data.insert(key, data);
                    }
                    Ok(_) => {
                        v.failures.insert(key, "Unexpected response");
                    }
                    Err(message) => {
                        v.failures.insert(key, message);
                    }
                }
                if key == "space" {
                    let edit = !v.get("space").is_null() && std::mem::take(&mut v.edit_on_load);
                    if v.tab == Overview && !s(v.get("space"), "coordinator_chat_id").is_empty() {
                        this.read_spaces("threads", false, w, cx);
                    }
                    if edit && this.nav.current() == SPACES && this.space_view.form.is_none() {
                        this.edit_space(w, cx);
                    }
                    this.ensure_space_draft(w, cx);
                }
                for mut row in fresh.into_iter().rev() {
                    if let Some(id) = &expected
                        && row["space_id"].is_null()
                        && row["space"]["id"].is_null()
                    {
                        row["space_id"] = json!(id);
                    }
                    this.register_row(row, false, w, cx);
                }
                cx.notify()
            },
        );
        cx.notify()
    }

    // Only invoked by explicit submit, toggle, decision or confirmation controls.
    fn write_space(
        &mut self,
        method: Method,
        path: String,
        body: Option<Value>,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let v = &mut self.space_view;
        if self.client.is_none() || v.saving {
            return;
        }
        let generation = v.generation;
        let root = path == "/chat-spaces" || path == v.path();
        let delete = root && method == Method::DELETE;
        let target = v.id.clone();
        v.saving = true;
        v.error = None;
        cx.notify();
        self.request(
            method,
            format!("{API}{path}"),
            body,
            w,
            cx,
            move |this, result, w, cx| {
                if this.client.is_none() {
                    return;
                }
                let v = &mut this.space_view;
                let current = generation == v.generation;
                if current {
                    v.saving = false;
                    cx.notify()
                }
                let data = match result {
                    Err(e) => {
                        if current {
                            v.error = Some(e)
                        }
                        return;
                    }
                    Ok(data) => data,
                };
                let mut next = target.clone();
                if delete {
                    this.spaces.retain(|x| Some(&x.id) != target.as_ref());
                    if let Some(i) = target.as_ref().and_then(|id| v.drafts.remove(id)) {
                        let draft = &mut this.pages[i];
                        if draft.editor.read(cx).value().is_empty()
                            && draft.options.files.is_empty()
                            && draft.options.context_refs.is_empty()
                        {
                            draft.deleted = true;
                            draft.session = None;
                        } else {
                            draft.page.title = "Draft from deleted space".into();
                            draft.notice = Some(
                                "Space deleted. Review the draft and context before sending."
                                    .into(),
                            );
                        }
                    }
                    for page in &mut this.pages {
                        if page.space_id == target {
                            page.space_id = None
                        }
                    }
                    next = None;
                } else if root {
                    let Some(space) = summary(&data) else {
                        if current {
                            v.error =
                                Some("Couldn’t read the saved space. Refresh to check the result.")
                        }
                        return;
                    };
                    next = Some(space.id.clone());
                    upsert(&mut this.spaces, space);
                }
                if current {
                    let tab = if root { Chats } else { v.tab };
                    this.load_space_tab(next, tab, w, cx);
                } else {
                    cx.notify()
                }
            },
        )
    }
}

fn stack() -> Div {
    div().flex().flex_col().gap_3().min_w_0()
}
fn line() -> Div {
    div().flex().flex_wrap().items_center().gap_2()
}
fn panel() -> Div {
    stack()
        .p_4()
        .rounded(px(10.))
        .bg(rgb(SURFACE))
        .border_1()
        .border_color(rgb(hig::LINE))
}
fn row_item() -> Div {
    stack()
        .gap(px(4.))
        .px_3()
        .py(px(10.))
        .rounded(px(8.))
        .border_b_1()
        .border_color(rgb(hig::LINE))
}
fn short_repo(url: &str) -> &str {
    let tail = url.trim_end_matches('/').rsplit('/').next().unwrap_or(url);
    tail.strip_suffix(".git").unwrap_or(tail)
}
fn backend_label(raw: &str) -> &str {
    match raw {
        "microvm" | "" => "MicroVM",
        "host" => "Host",
        "contained" => "Sandboxed",
        other => other,
    }
}
fn state_label(raw: &str) -> String {
    match raw {
        "paused_budget" => "Budget paused".into(),
        "waiting_approval" => "Waiting approval".into(),
        "in_progress" => "In progress".into(),
        other => {
            let mut text = other.replace('_', " ");
            if let Some(first) = text.get_mut(..1) {
                first.make_ascii_uppercase();
            }
            text
        }
    }
}
fn hint(text: impl Into<SharedString>) -> Div {
    div()
        .text_sm()
        .text_color(rgb(MUTED))
        .child(Into::<SharedString>::into(text))
}
fn heading(text: impl Into<SharedString>) -> Div {
    div()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(TEXT))
        .child(Into::<SharedString>::into(text))
}
fn button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    cx: &mut Cx,
    action: impl Fn(&mut Workspace, &mut Window, &mut Cx) + 'static,
) -> Button {
    let id: SharedString = id.into();
    Button::new(id)
        .ghost()
        .small()
        .label(label)
        .on_click(cx.listener(move |this, _, w, cx| action(this, w, cx)))
}
fn selected(b: Button, on: bool) -> Button {
    b.ghost()
        .rounded(px(7.))
        .text_color(rgb(if on { TEXT } else { MUTED }))
        .when(on, |b| {
            b.bg(rgb(hig::SELECTED))
                .border_1()
                .border_color(rgb(BORDER))
                .font_weight(FontWeight::SEMIBOLD)
        })
}
fn tint(color: &str) -> Rgba {
    let hex = logic::sh_ws_spaces_color_hex(color.into());
    rgb(u32::from_str_radix(hex.trim_start_matches('#'), 16).unwrap_or(TEXT))
}

impl Workspace {
    fn upload_source(&mut self, w: &mut Window, cx: &mut Cx) {
        let Some(id) = self.space_view.id.clone() else {
            return;
        };
        let generation = self.space_view.generation;
        let pick = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Upload to space".into()),
        });
        cx.spawn_in(w, async move |this, cx| {
            let Ok(Ok(Some(files))) = pick.await else {
                return;
            };
            let Some(path) = files.into_iter().next() else {
                return;
            };
            let _ = this.update_in(cx, |this, w, cx| {
                if this.space_view.generation == generation && !this.space_view.saving {
                    this.submit_source(id, path, w, cx);
                }
            });
        })
        .detach();
    }
    fn submit_source(&mut self, id: String, path: std::path::PathBuf, w: &mut Window, cx: &mut Cx) {
        let Some(client) = &self.client else {
            return;
        };
        let generation = self.space_view.generation;
        self.space_view.saving = true;
        self.space_view.error = None;
        let rx = client.source(id.clone(), path);
        cx.spawn_in(w, async move |this, cx| {
            let result = rx.recv().await.unwrap_or(Err("Connection closed"));
            let _ = this.update_in(cx, |this, w, cx| {
                if generation != this.space_view.generation {
                    return;
                }
                this.space_view.saving = false;
                match result {
                    Ok(_) => this.load_space_tab(Some(id), Sources, w, cx),
                    Err(err) => this.space_view.error = Some(err),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    pub(super) fn spaces_screen(&self, narrow: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let v = &self.space_view;
        let mut screen = stack().w_full().px_6().pt_5().pb_6();
        let space = v.get("space");
        let mut top = line();
        if v.id.is_some() || v.form.is_some() {
            top = top.child(
                button("all-spaces", "‹ All spaces", cx, |this, w, cx| {
                    this.show_spaces(None, w, cx)
                })
                .ghost()
                .disabled(v.saving),
            );
        }
        let title = if v.id.is_some() {
            s(space, "name")
        } else if v.form.is_some() {
            "New space"
        } else {
            "All spaces"
        };
        if v.id.is_some() {
            top = top.child(hig::tile(gpui_kit_assets::IconName::Layers, hig::BLUE, 40.));
        }
        top = top
            .child(heading(title.to_owned()).text_xl())
            .when(v.id.is_some() && !narrow, |d| {
                d.child(hint("Private space"))
            })
            .child(div().flex_1());
        if self.client.is_none() {
            screen = screen
                .child(heading("Spaces"))
                .child(hint("Connect to Vesper to open your spaces."));
        } else {
            if v.form.is_none() {
                if v.saving || !v.loading.is_empty() {
                    top = top.child(
                        div()
                            .text_xs()
                            .text_color(rgb(hig::SOFT))
                            .child(if v.saving { "Saving…" } else { "Updating…" }),
                    );
                }
                if v.tab == Sources && v.id.is_some() {
                    top = top.child(
                        button("source-upload", "Upload file…", cx, Self::upload_source)
                            .icon(gpui_kit_assets::IconName::Upload)
                            .tooltip("Up to 20 MB")
                            .disabled(v.saving),
                    );
                }
                top = top.child(
                    Button::new("refresh-spaces")
                        .ghost()
                        .small()
                        .icon(hig::icon(
                            gpui_kit_assets::IconName::RefreshCw,
                            MUTED,
                            14.,
                        ))
                        .tooltip("Refresh")
                        .accessibility_label("Refresh")
                        .disabled(v.saving)
                        .on_click(cx.listener(|this, _, w, cx| {
                            let v = &this.space_view;
                            this.load_space_tab(v.id.clone(), v.tab, w, cx)
                        })),
                );
                if let Some(key) = v.id.clone() {
                    top = top
                        .child(
                            button("space-related", "Related", cx, move |s, w, cx| {
                                s.related_items("space", key.clone(), w, cx)
                            })
                            .icon(hig::icon(gpui_kit_assets::IconName::Link2, MUTED, 14.))
                            .tooltip("Related items"),
                        )
                        .child(
                            button("tab-Settings", "Settings", cx, |this, w, cx| {
                                this.edit_space(w, cx)
                            })
                            .icon(hig::icon(
                                gpui_kit_assets::IconName::Settings,
                                MUTED,
                                14.,
                            ))
                            .tooltip("Space settings")
                            .disabled(v.saving),
                        );
                } else {
                    top = top.child(
                        button("create-space", "New space", cx, |this, w, cx| {
                            this.edit_space(w, cx)
                        })
                        .primary(),
                    );
                }
            }
            screen = screen.child(top);
            if !space.is_null() && v.form.is_none() {
                if !s(space, "description").is_empty() {
                    screen = screen.child(hint(s(space, "description").to_owned()))
                }
                let mut tabs = line().gap(px(4.)).border_b_1().border_color(rgb(hig::LINE));
                for (tab, name) in [
                    (Overview, "Overview"),
                    (Chats, "Chats"),
                    (Tasks, "Tasks"),
                    (Branches, "Branches"),
                    (SharedContext, "Context"),
                    (Sources, "Sources"),
                    (Memory, "Memory"),
                    (Coordinator, "Coordinator"),
                ] {
                    if tab == Coordinator && s(space, "coordinator_chat_id").is_empty() {
                        continue;
                    }
                    tabs = tabs.child(
                        hig::hairline_tab(
                            SharedString::from(format!("tab-{name}")),
                            name,
                            tab == v.tab,
                        )
                        .disabled(v.saving)
                        .on_click(cx.listener(move |this, _, w, cx| {
                            this.load_space_tab(this.space_view.id.clone(), tab, w, cx)
                        })),
                    );
                }
                screen = screen.child(tabs);
            }
            if let Some(e) = v.error {
                screen = screen.child(hint(e).text_color(rgb(hig::RED)))
            }
            for (&key, &msg) in &v.failures {
                screen = screen.child(
                    line()
                        .child(hint(format!("Couldn’t load {key} · {msg}")))
                        .child(button(
                            format!("retry-{key}"),
                            "Retry",
                            cx,
                            move |this, w, cx| {
                                this.read_spaces(key, !this.space_view.rows(key).is_empty(), w, cx)
                            },
                        )),
                );
            }
            if let Some(form) = &v.form {
                screen = screen.child(self.space_form(form, cx));
            } else if v.id.is_none() {
                screen = screen.child(self.space_directory(cx));
            } else if !space.is_null() {
                let page = self.composer_page();
                if self.nav.current() == SPACES && page != SPACES {
                    screen = screen.child(self.composer(page, narrow, cx));
                }
                screen = screen.child(if v.tab == Overview {
                    self.space_overview(narrow, cx)
                } else if v.tab == Chats {
                    self.space_chats(cx)
                } else {
                    self.space_resources(cx)
                });
            }
        }
        div()
            .id(("spaces-body", v.generation as usize))
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_y_scroll()
            .text_color(rgb(TEXT))
            .child(screen)
    }
}

impl Workspace {
    fn current_space_location(&self, cx: &App) -> Location {
        let v = &self.space_view;
        Location {
            id: v.id.clone(),
            tab: v.tab,
            filter: v.filter.into(),
            oldest: v.oldest,
            search: v.search.read(cx).value().to_string(),
        }
    }
    fn park_space(&mut self, cx: &App) {
        if let Some(slot) = self.space_view.owner {
            let loc = self.current_space_location(cx);
            self.space_view.parked.insert(slot, loc);
        }
        self.space_view
            .parked
            .retain(|k, _| self.nav.keeps_note(*k));
    }
    pub(super) fn locations(&self, cx: &App) -> BTreeMap<u64, Location> {
        let mut locations = self.space_view.parked.clone();
        if let Some(slot) = self.space_view.owner {
            locations.insert(slot, self.current_space_location(cx));
        }
        locations
    }
    pub(super) fn set_locations(&mut self, locations: BTreeMap<u64, Location>) {
        self.space_view.owner = None;
        self.space_view.parked = locations;
    }
    pub(super) fn remember_space(&mut self, slot: u64, loc: Location) {
        self.space_view.parked.insert(slot, loc);
    }
    pub(super) fn focus_space(&mut self, w: &mut Window, cx: &mut Cx) {
        let slot = self.nav.note_slot(self.nav.active());
        if self.space_view.owner == Some(slot) {
            return;
        }
        self.park_space(cx);
        if let Some(loc) = self.space_view.parked.remove(&slot) {
            self.load_space_tab(loc.id, loc.tab, w, cx);
            let v = &mut self.space_view;
            v.oldest = loc.oldest;
            v.search.update(cx, |e, cx| e.set_value(loc.search, w, cx));
            if let Some(key) = [
                "All",
                "All chats",
                "Unread",
                "Running",
                "In flight",
                "With tasks",
                "Failed",
                "items",
                "canvases",
            ]
            .into_iter()
            .find(|k| *k == loc.filter)
            {
                v.filter = key;
                if matches!(key, "items" | "canvases") {
                    self.read_spaces(key, false, w, cx)
                }
            }
        }
        self.space_view.owner = Some(slot);
    }
    pub(super) fn tab_space(&self, index: usize, cx: &App) -> Location {
        let slot = self.nav.note_slot(index);
        self.locations(cx)
            .remove(&slot)
            .unwrap_or_else(|| self.current_space_location(cx))
    }
    pub(super) fn transfer_space(
        &mut self,
        source: &Self,
        index: usize,
        w: &mut Window,
        cx: &mut Cx,
    ) -> Result<(), &'static str> {
        if source.space_view.saving || source.space_view.form.is_some() {
            return Err("Finish the Space edit before moving this tab.");
        }
        let loc = source.tab_space(index, cx);
        if let Some(id) = &loc.id
            && let Some(&i) = source.space_view.drafts.get(id)
        {
            let d = &source.pages[i];
            if d.pasting != 0
                || d.session.as_ref().is_some_and(|s| s.busy)
                || self.space_view.drafts.contains_key(id)
            {
                return Err(
                    "Finish the draft or close the destination draft before moving this Space.",
                );
            }
            let mut copy = Document::new(Page::chat("New chat"), false, w, cx);
            copy.space_id = Some(id.clone());
            copy.options = d.options.clone();
            copy.persona = d.persona.clone();
            let i = self.pages.len();
            self.pages.push(copy);
            self.space_view.drafts.insert(id.clone(), i);
            self.attach_chat(i, w, cx);
            let text = d.editor.read(cx).value().to_string();
            self.pages[i]
                .editor
                .update(cx, |e, cx| e.set_value(text, w, cx));
        }
        self.nav.open(SPACES);
        self.remember_space(self.nav.note_slot(self.nav.active()), loc);
        Ok(())
    }
}
