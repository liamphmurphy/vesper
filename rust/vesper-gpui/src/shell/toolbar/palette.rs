//! Global search, scoped search, local Find and the tab switcher share one panel.
use super::super::style::{self, BLUE, GREEN, LINE, ORANGE, RED, SELECTED, SOFT, VIOLET};
use super::*;
use gpui_kit_assets::IconName as Glyph;
use vesper_client_shell::workspace::command_palette::sh_ws_cp_type_of;
use vesper_transport::Method;

#[derive(Clone, Copy, PartialEq)]
pub(in crate::shell) enum Mode {
    All,
    Scoped,
    Current,
    Tabs,
}
#[derive(Clone, Copy, PartialEq)]
enum Scope {
    All,
    Chats,
    Knowledge,
    Spaces,
    Library,
    Commands,
    View,
}
impl Scope {
    fn label(self) -> &'static str {
        match self {
            Self::All => "All apps",
            Self::Chats => "Chats",
            Self::Knowledge => "Knowledge",
            Self::Spaces => "Spaces",
            Self::Library => "Library",
            Self::Commands => "Commands",
            Self::View => "Current view",
        }
    }
    fn kind(self) -> Option<&'static str> {
        match self {
            Self::Chats => Some("chat"),
            Self::Knowledge => Some("page"),
            Self::Spaces => Some("space"),
            Self::Library => Some("library"),
            _ => None,
        }
    }
}
#[derive(Clone, PartialEq)]
enum Target {
    Action(Command),
    Model,
    Branch,
    Retry,
    Tab(usize),
    Page(usize),
    Message(usize),
    Link(String),
    Anchor(String, String),
    Note(usize, usize),
}
#[derive(Clone)]
struct Hit {
    title: String,
    kind: &'static str,
    meta: String,
    preview: String,
    target: Target,
}
impl Hit {
    fn new(title: impl Into<String>, kind: &'static str, target: Target) -> Self {
        Self {
            title: title.into(),
            kind,
            meta: String::new(),
            preview: String::new(),
            target,
        }
    }
    fn icon(&self) -> (Glyph, u32) {
        match self.kind {
            "Knowledge" if self.title.to_lowercase().contains("checklist") => {
                (Glyph::ListChecks, GREEN)
            }
            "Knowledge" => (Glyph::BookOpen, VIOLET),
            "Spaces" => (Glyph::Layers, ORANGE),
            "Library" => (Glyph::FileText, RED),
            "Chats" | "Message" => (Glyph::MessageSquare, BLUE),
            "Commands" => match self.target {
                Target::Model => (Glyph::Sparkles, VIOLET),
                Target::Branch => (Glyph::GitBranch, GREEN),
                Target::Retry => (Glyph::RotateCw, ORANGE),
                Target::Action(Command::New) => (Glyph::SquarePen, BLUE),
                Target::Action(Command::Sidebar) => (Glyph::PanelLeft, BLUE),
                Target::Action(Command::Inspector) => (Glyph::PanelRight, VIOLET),
                _ => (Glyph::CornerDownLeft, BLUE),
            },
            "Workflow" => (Glyph::GitBranch, GREEN),
            "Settings" => (Glyph::Settings, SOFT),
            _ => (Glyph::LayoutGrid, BLUE),
        }
    }
    fn subtitle(&self) -> String {
        if self.meta.is_empty() {
            self.kind.into()
        } else {
            format!("{}   ·   {}", self.kind, self.meta)
        }
    }
}
fn remote(v: &Value) -> Option<Hit> {
    let t = &v["target"];
    let field = |k: &str| t[k].as_str().unwrap_or_default();
    let id = field("id");
    if id.is_empty()
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        return None;
    }
    let ty = sh_ws_cp_type_of(
        field("kind").into(),
        t["artifact_type"].as_str().map(String::from),
    );
    let (kind, link) = match ty.as_str() {
        _ if field("kind") == "recording" => ("Recording", format!("/recorder/{id}")),
        _ if field("kind") == "mail" => ("Mail", format!("/mail?log={id}")),
        _ if field("kind") == "calendar" => ("Calendar", format!("/calendar?event={id}")),
        _ if field("kind") == "annotation" => ("Highlight", format!("/library?annotation={id}")),
        _ if field("kind") == "sheet" => ("Sheet", format!("/sheets/{id}")),
        "page" => ("Knowledge", format!("/knowledge/{id}")),
        "chat" => ("Chats", format!("/chat/{id}")),
        "library" => ("Library", format!("/library/{id}")),
        "space" => ("Spaces", format!("/spaces/{id}")),
        "canvas" => ("Canvas", format!("/canvases/{id}")),
        "workflow" => ("Workflow", format!("/workflows/{id}")),
        "course" => ("Learn", format!("/learn/{id}")),
        "scheduled" => ("Scheduled", format!("/scheduled/{id}")),
        "people" if field("kind") == "persona" => {
            ("Settings", format!("/settings/personas?persona={id}"))
        }
        "people" => ("Settings", "/settings/personas".into()),
        "memory" => ("Settings", format!("/settings/memory?id={id}")),
        _ if field("kind") == "page" || field("href").starts_with("/knowledge/") => {
            ("Knowledge", format!("/knowledge/{id}"))
        }
        _ if field("kind") == "artifact" => ("Artifact", format!("/artifacts/{id}")),
        _ => return None,
    };
    let target = if kind == "Chats" && !field("anchor").is_empty() {
        Target::Anchor(id.into(), field("anchor").into())
    } else {
        Target::Link(link)
    };
    let mut hit = Hit::new(field("title"), kind, target);
    hit.meta = v["detail"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or(field("path"))
        .to_owned();
    hit.preview = v["snippet"]
        .as_str()
        .unwrap_or_default()
        .replace(['«', '»', '\u{e000}', '\u{e001}'], "")
        .chars()
        .take(750)
        .collect();
    Some(hit)
}
pub(in crate::shell) struct Palette {
    pub mode: Mode,
    scope: Scope,
    editor: Entity<InputState>,
    query: String,
    selected: usize,
    page: usize,
    prior: Option<FocusHandle>,
    ticket: u64,
    remote: Vec<Hit>,
    pending: bool,
    error: bool,
    scroll: ScrollHandle,
}
fn search_path(query: &str, kind: Option<&str>) -> String {
    let mut params = url::form_urlencoded::Serializer::new(String::new());
    params.append_pair("q", query);
    if let Some(kind) = kind {
        params.append_pair("kind", kind);
    }
    format!("/api/v1/search?{}", params.finish())
}
impl Workspace {
    pub(in crate::shell) fn show_palette(
        &mut self,
        mode: Mode,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .palette
            .as_ref()
            .is_some_and(|p| p.mode == mode && (mode != Mode::All || p.scope == Scope::All))
        {
            self.dismiss_palette(w, cx);
            return;
        }
        let prior = self
            .palette
            .take()
            .and_then(|p| p.prior)
            .or_else(|| w.focused(cx));
        self.model_picker = None;
        self.searching = false;
        let hint = match mode {
            Mode::All => "Search all of Vesper",
            Mode::Scoped => "Search current view",
            Mode::Current => "Find in current view",
            Mode::Tabs => "Search open tabs",
        };
        let editor = cx.new(|cx| InputState::new(w, cx).placeholder(hint));
        cx.observe_in(&editor, w, |s, e, w, cx| {
            let Some(p) = s.palette.as_mut().filter(|p| p.editor == e) else {
                return;
            };
            let value = e.read(cx).value();
            if p.query != value.as_ref() {
                p.query = value.to_string();
                s.update_palette(w, cx)
            }
        })
        .detach();
        editor.update(cx, |e, cx| e.focus(w, cx));
        self.palette = Some(Palette {
            editor,
            mode,
            scope: if mode == Mode::Scoped {
                Scope::View
            } else {
                Scope::All
            },
            prior,
            query: String::new(),
            page: self.nav.current(),
            selected: 0,
            remote: vec![],
            ticket: 0,
            pending: false,
            error: false,
            scroll: ScrollHandle::new(),
        });
        cx.notify();
    }
    fn dismiss_palette(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(f) = self.palette.take().and_then(|p| p.prior) {
            w.focus(&f, cx)
        }
        cx.notify()
    }
    fn update_palette(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.palette.as_mut() else {
            return;
        };
        p.selected = 0;
        p.scroll.scroll_to_item(0);
        p.remote.clear();
        p.ticket += 1;
        p.error = false;
        p.pending = false;
        cx.notify();
        let q = p.query.trim();
        if q.is_empty()
            || self.client.is_none()
            || matches!(p.mode, Mode::Current | Mode::Tabs)
            || p.scope == Scope::Commands
            || q.starts_with('>')
        {
            return;
        }
        let kind = if p.scope == Scope::View {
            match self.pages[p.page].route {
                None if p.page == NOTE => Some("page"),
                None if p.page == SPACES => Some("space"),
                None => Some("chat"),
                Some(Route::Library) => Some("library"),
                Some(Route::Workflows) => Some("workflow"),
                Some(Route::Page(hub::Destination::Learn)) => Some("course"),
                Some(Route::Page(hub::Destination::Artifacts)) => Some("artifact"),
                Some(Route::Page(hub::Destination::Canvases)) => Some("canvas"),
                Some(Route::Page(hub::Destination::Scheduled)) => Some("scheduled"),
                _ => return,
            }
        } else {
            p.scope.kind()
        };
        if q.chars().count() > 500 {
            p.error = true;
            return;
        }
        let path = search_path(q, kind);
        p.pending = true;
        let key = (p.editor.entity_id(), p.ticket);
        let valid = move |p: &Palette| (p.editor.entity_id(), p.ticket) == key;
        cx.spawn_in(w, async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(140))
                .await;
            let _ = this.update_in(cx, |s, w, cx| {
                if s.palette.as_ref().is_none_or(|p| !valid(p)) {
                    return;
                }
                s.request(Method::GET, path, None, w, cx, move |s, data, _, _| {
                    let Some(p) = s.palette.as_mut().filter(|p| valid(p)) else {
                        return;
                    };
                    p.pending = false;
                    if let Ok(v) = data
                        && let Some(items) = v["hits"].as_array()
                    {
                        p.remote = items.iter().filter_map(remote).collect();
                    } else {
                        p.error = true
                    }
                });
            });
        })
        .detach();
    }
    fn palette_rows(&self, p: &Palette, cx: &App) -> Vec<Hit> {
        let raw = p.query.trim();
        let query = if matches!(p.mode, Mode::Current | Mode::Tabs) {
            raw
        } else {
            raw.trim_start_matches('>').trim()
        }
        .to_lowercase();
        let matches = |text: &str| query.is_empty() || text.to_lowercase().contains(&query);
        let mut rows = vec![];
        if p.mode == Mode::Tabs {
            for i in 0..self.nav.len() {
                let d = &self.pages[self.nav.page(i)];
                if matches(&d.page.title) {
                    rows.push(Hit::new(
                        d.page.title.clone(),
                        if self.nav.active() == i {
                            "Current tab"
                        } else {
                            "Tab"
                        },
                        Target::Tab(i),
                    ))
                }
            }
            return rows;
        }
        if p.mode == Mode::Current {
            if p.page == NOTE && self.client.is_some() {
                let text = self.knowledge.editor.read(cx).value();
                let mut offset = 0;
                for line in text.split_inclusive('\n') {
                    let end = offset + line.trim_end().len();
                    if end > offset && matches(line) {
                        rows.push(Hit::new(
                            line.trim().chars().take(140).collect::<String>(),
                            "Knowledge",
                            Target::Note(offset, end),
                        ))
                    }
                    offset += line.len();
                }
            } else if let Some(d) = self
                .pages
                .get(p.page)
                .filter(|d| d.route.is_none() && p.page != SPACES)
            {
                for (i, m) in d.page.messages.iter().enumerate().rev() {
                    if matches(&m.body) {
                        let mut h = Hit::new(
                            m.body.chars().take(160).collect::<String>(),
                            "Message",
                            Target::Message(i),
                        );
                        h.meta = m.author.clone();
                        h.preview = m.body.chars().take(750).collect();
                        rows.push(h);
                    }
                }
            }
        }
        if matches!(p.mode, Mode::Current | Mode::Scoped) {
            for (title, path) in self.scoped_pages() {
                if matches(&title) {
                    rows.push(Hit::new(title, "Page", Target::Link(path)))
                }
            }
            if p.mode == Mode::Current {
                return rows;
            }
        }
        let commands = raw.starts_with('>') || p.scope == Scope::Commands;
        let scope = if p.scope == Scope::View {
            match self.pages[p.page].route {
                None if p.page == NOTE => Scope::Knowledge,
                None if p.page == SPACES => Scope::Spaces,
                None => Scope::Chats,
                Some(Route::Library) => Scope::Library,
                _ => Scope::View,
            }
        } else {
            p.scope
        };
        if !commands {
            for hit in &p.remote {
                if !rows.iter().any(|h| h.target == hit.target) {
                    rows.push(hit.clone())
                }
            }
            if matches!(
                scope,
                Scope::All | Scope::Chats | Scope::Knowledge | Scope::Spaces
            ) {
                for (i, d) in self.pages.iter().enumerate().rev() {
                    let group = match i {
                        NOTE => Scope::Knowledge,
                        SPACES => Scope::Spaces,
                        _ => Scope::Chats,
                    };
                    if d.deleted
                        || (self.client.is_some()
                            && i != NOTE
                            && i != SPACES
                            && d.session.is_none()
                            && d.existing.is_none())
                        || d.archived
                        || d.route.is_some()
                        || self.is_inline_draft(i)
                        || !(scope == Scope::All || scope == group)
                        || !matches(&d.page.title)
                    {
                        continue;
                    }
                    if d.existing.as_ref().is_some_and(|id| {
                        let path = format!("/chat/{id}");
                        p.remote
                            .iter()
                            .any(|h| matches!(&h.target,Target::Link(link) if link==&path))
                    }) {
                        continue;
                    }
                    let mut hit = Hit::new(d.page.title.clone(), group.label(), Target::Page(i));
                    if d.session.is_some() || d.existing.is_some() {
                        hit.meta = d.speaker(self.account.demo);
                    }
                    if let Some(m) = d.page.messages.last() {
                        hit.preview = m.body.chars().take(750).collect();
                    }
                    rows.push(hit);
                }
            }
            if matches!(scope, Scope::All | Scope::Spaces) {
                for s in &self.spaces {
                    let target = Target::Link(format!("/spaces/{}", s.id));
                    if matches(&s.name) && !rows.iter().any(|h| h.target == target) {
                        rows.push(Hit::new(s.name.clone(), "Spaces", target))
                    }
                }
            }
            if scope == Scope::All {
                for r in routes() {
                    if matches(r.name()) {
                        rows.push(Hit::new(
                            r.name(),
                            "Page",
                            Target::Action(Command::Destination(r)),
                        ))
                    }
                }
            }
        }
        if commands || scope == Scope::All {
            if !query.is_empty() && matches(&self.pages[p.page].page.title) {
                let mut hit = Hit::new(
                    format!("Open {}", self.pages[p.page].page.title),
                    "Commands",
                    Target::Page(p.page),
                );
                hit.meta =
                    if p.page != NOTE && p.page != SPACES && self.pages[p.page].route.is_none() {
                        "Return to the current chat"
                    } else {
                        "Return to the current page"
                    }
                    .into();
                rows.push(hit);
            }
            let doc = &self.pages[p.page];
            let chat = p.page != NOTE && p.page != SPACES && doc.route.is_none();
            for (name, desc, target, available) in [
                (
                    "Choose a model",
                    "Model and reasoning effort",
                    Target::Model,
                    chat && doc.session.as_ref().is_some_and(Session::ready)
                        && self
                            .models
                            .as_array()
                            .is_some_and(|v| v.iter().any(|g| g["available"] == true)),
                ),
                (
                    "Review branch changes",
                    "Turn workbench",
                    Target::Branch,
                    chat && self.client.is_some() && doc.existing.is_some(),
                ),
                (
                    "Retry failed turn",
                    "Review the last turn before retrying",
                    Target::Retry,
                    chat && doc.review.retry_available(doc),
                ),
            ] {
                if available && (matches(name) || matches(desc)) {
                    let mut h = Hit::new(name, "Commands", target);
                    h.meta = desc.into();
                    rows.push(h);
                }
            }
            for action in terminal::Shortcut::ALL {
                if matches(action.label()) {
                    rows.push(Hit::new(
                        action.label(),
                        "Commands",
                        Target::Action(Command::HostTerminal(action)),
                    ));
                }
            }
            for (name, cmd) in [
                ("New chat", Command::New),
                ("New window", Command::NewWindow),
                ("Show all tabs", Command::AllTabs),
                ("Split pane right", Command::Split(false)),
                ("Split pane down", Command::Split(true)),
                ("Swap panes", Command::Swap),
                (
                    if chat {
                        "Toggle workbench"
                    } else {
                        "Toggle inspector"
                    },
                    Command::Inspector,
                ),
                ("Toggle sidebar", Command::Sidebar),
                ("Reopen closed tab", Command::Reopen),
                ("Reload", Command::Reload),
                ("Search messages", Command::SearchMessages),
                ("Settings", Command::Settings),
                ("Human Interface Guidelines", Command::Guidelines),
                ("Mission Control", Command::Mission),
                ("Print…", Command::Print),
            ] {
                if matches(name) || (cmd == Command::Inspector && matches("inspector")) {
                    let mut h = Hit::new(name, "Commands", Target::Action(cmd));
                    h.meta = match cmd {
                        Command::New => "Start a conversation",
                        Command::Guidelines => "Open the offline design guide in your browser",
                        Command::Sidebar => "Show or hide navigation",
                        Command::Inspector if chat => "Show or hide turn details",
                        _ => "",
                    }
                    .into();
                    rows.push(h)
                }
            }
        }
        rows
    }
    fn choose_hit(&mut self, hit: Target, w: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_palette(w, cx);
        match hit {
            Target::Action(command) => self.command(command, w, cx),
            Target::Model => self.model_picker = Some(self.nav.current()),
            Target::Branch => self.review_branch(w, cx),
            Target::Retry => {
                let doc = &mut self.pages[self.nav.current()];
                if doc.review.retry_available(doc) {
                    self.ask_retry(self.nav.current(), w, cx);
                }
            }
            Target::Page(i) => self.navigate(i, w, cx),
            Target::Tab(i) if self.wants_tab(w, cx) => {
                self.navigate_to(self.nav.page(i), true, w, cx)
            }
            Target::Tab(i) => {
                self.nav.select(i);
                self.focus_document(w, cx)
            }
            Target::Link(path) => self.hub_open(&path, w, cx),
            Target::Anchor(id, message) => self.open_palette_message(id, message, w, cx),
            Target::Message(i) => {
                let d = &self.pages[self.nav.current()];
                d.scroll.scroll_to_top_of_item(i + usize::from(d.more));
                cx.notify()
            }
            Target::Note(start, end) => self.knowledge.editor.update(cx, |s, cx| {
                s.focus(w, cx);
                s.set_selected_range(start..end, cx);
            }),
        }
        cx.notify()
    }
    pub(super) fn step_hit(&mut self, next: bool, cx: &mut Context<Self>) {
        let Some(p) = &self.palette else { return };
        let n = self.palette_rows(p, cx).len();
        if n > 0 {
            let p = self.palette.as_mut().unwrap();
            p.selected = (p.selected.min(n - 1) + if next { 1 } else { n - 1 }) % n;
            p.scroll.scroll_to_item(p.selected);
            cx.notify()
        }
    }
    fn palette_key(&mut self, e: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.palette.as_ref() else {
            return;
        };
        match e.keystroke.key.as_str() {
            "escape" => self.dismiss_palette(w, cx),
            "down" | "up" => self.step_hit(e.keystroke.key == "down", cx),
            "enter" => {
                let rows = self.palette_rows(p, cx);
                if let Some(hit) = rows.get(p.selected.min(rows.len().saturating_sub(1))) {
                    let target = hit.target.clone();
                    self.with_tab_modifier(e.keystroke.modifiers.secondary(cx), |s| {
                        s.choose_hit(target, w, cx)
                    })
                }
            }
            _ => return,
        }
        cx.stop_propagation()
    }
}
mod view;

#[cfg(feature = "snapshots")]
impl Workspace {
    pub(in crate::shell) fn mock_palette(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.show_palette(Mode::All, w, cx);
        let p = self.palette.as_mut().unwrap();
        p.query = "roadmap".into();
        p.editor.update(cx, |e, cx| e.set_value("roadmap", w, cx));
        p.remote = [
            (
                "Vesper v1.0 roadmap",
                "Knowledge",
                "Roadmap",
                "/knowledge/mock",
            ),
            ("Roadmap review", "Chats", "Judy · Today", "/chat/fixture"),
            ("Vesper", "Spaces", "Engineering", "/spaces/space"),
            (
                "Roadmap overview.pdf",
                "Library",
                "PDF · 2 pages",
                "/library/mock",
            ),
            (
                "Release checklist",
                "Knowledge",
                "Roadmap",
                "/knowledge/release",
            ),
        ]
        .into_iter()
        .map(|(t, k, m, path)| {
            let mut hit = Hit::new(t, k, Target::Link(path.into()));
            hit.meta = m.into();
            hit
        })
        .collect();
        p.remote[0].preview="The release plan tracks desktop parity, search, and the remaining checks before shipping.\n\n### Release checks\n- [x] Chat streaming\n- [x] Knowledge sync\n- [ ] Global search".into();
    }
}

#[cfg(feature = "snapshots")]
impl Workspace {
    pub(in crate::shell) fn check_global_search(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        assert_eq!(self.nav.current(), NOTE);
        if self.palette.is_none() {
            self.command(Command::Search, w, cx);
            let p = self.palette.as_ref().expect("Command-K from Knowledge");
            assert!(p.mode == Mode::All && p.scope == Scope::All);
            p.editor
                .update(cx, |s, cx| s.set_value("Desktop Lab", w, cx));
            return false;
        }
        let p = self.palette.as_ref().unwrap();
        if p.pending || p.query.is_empty() {
            return false;
        }
        assert!(!p.error, "Search request failed");
        assert!(
            p.remote
                .iter()
                .any(|h| h.kind == "Spaces" && h.title == "Desktop Lab"),
            "Server space missing from global search"
        );
        self.command(Command::Scoped, w, cx);
        let p = self.palette.as_ref().unwrap();
        assert!(p.mode == Mode::Scoped && p.scope == Scope::View);
        self.dismiss_palette(w, cx);
        println!(
            "Global search from Knowledge found the server space, then switched to current view."
        );
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn search_escapes_queries_and_scopes_only_when_requested() {
        assert_eq!(
            search_path("a&b = #1", None),
            "/api/v1/search?q=a%26b+%3D+%231"
        );
        assert_eq!(
            search_path("a", Scope::Knowledge.kind()),
            "/api/v1/search?q=a&kind=page"
        );
    }
    #[test]
    fn global_hits_preserve_anchors_and_ignore_untrusted_paths() {
        let chat=remote(&json!({"target":{"kind":"chat","title":"Demo","id":"c","anchor":"m","href":"https://example.org"},"snippet":"«hit»"})).unwrap();
        assert!(chat.target == Target::Anchor("c".into(), "m".into()));
        assert_eq!(chat.preview, "hit");
        for (kind, path) in [
            ("page", "/knowledge/1"),
            ("memory", "/settings/memory?id=1"),
            ("persona", "/settings/personas?persona=1"),
            ("space", "/spaces/1"),
            ("library", "/library/1"),
            ("chat", "/chat/1"),
        ] {
            assert!(
                remote(&json!({"target":{"id":"1","kind":kind}}))
                    .unwrap()
                    .target
                    == Target::Link(path.into())
            );
        }
        assert!(remote(&json!({"target":{"id":"../a","kind":"chat"}})).is_none());
    }
    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn shortcuts_switch_scope_in_knowledge_and_restore_the_draft(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        cx.update(install_menu);
        let mut view = None;
        let handle = cx.open_window(size(px(950.), px(710.)), |w, cx| {
            let ws = cx.new(|cx| Workspace::new(w, cx));
            view = Some(ws.clone());
            gpui_component::Root::new(ws, w, cx)
        });
        let ws = view.unwrap();
        cx.simulate_keystrokes(handle.into(), "secondary-2 secondary-a a secondary-k");
        cx.read(|cx| {
            let s = ws.read(cx);
            assert_eq!(s.nav.current(), NOTE);
            assert!(s.palette.as_ref().unwrap().mode == Mode::All);
        });
        cx.simulate_keystrokes(handle.into(), "secondary-shift-k");
        cx.read(|cx| assert!(ws.read(cx).palette.as_ref().unwrap().scope == Scope::View));
        cx.simulate_keystrokes(handle.into(), "escape b secondary-f");
        cx.read(|cx| {
            let s = ws.read(cx);
            assert!(s.palette.as_ref().unwrap().mode == Mode::Current);
            assert_eq!(s.pages[NOTE].editor.read(cx).value().as_ref(), "ab");
        });
    }
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn find_keeps_literal_prefixes_and_late_matches(cx: &mut gpui::TestAppContext) {
    use gpui::AppContext;
    cx.update(gpui_component::init);
    cx.open_window(size(px(980.), px(720.)), |w, cx| {
        let client =
            crate::live::documents_fixture(cx, |_, _, _| serde_json::json!({}), |_| vec![]);
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |s, cx| {
            s.client = Some(client);
            let mut body = String::from("> hello\nhello\n");
            for i in 0..180 {
                body.push_str(&format!("occurrence {i}\n"));
            }
            s.knowledge
                .editor
                .update(cx, |e, cx| e.set_value(body, w, cx));
            s.show_palette(Mode::Current, w, cx);
            for (query, num) in [("> hello", 1), ("occurrence", 180)] {
                let p = s.palette.as_mut().unwrap();
                p.page = NOTE;
                p.query = query.into();
                let rows = s.palette_rows(s.palette.as_ref().unwrap(), cx);

                assert_eq!(rows.len(), num);
            }
        });
        gpui_component::Root::new(ws, w, cx)
    });
}
#[core::prelude::v1::test]
fn search_includes_existing_tool_types() {
    for (kind, prefix) in [
        ("recording", "/recorder?id="),
        ("mail", "/mail?log="),
        ("calendar", "/calendar?event="),
        ("annotation", "/library?annotation="),
        ("sheet", "/sheets/"),
        ("chat", "/chat/"),
        ("page", "/knowledge/"),
        ("library", "/library?item="),
    ] {
        let id = "b2954371-e3ce-4fcc-9483-49965c6de96c";
        let hit = remote(
            &serde_json::json!({"target":{"kind":kind,"id":id,"title":"Sample","href":format!("{prefix}{id}")}}),
        );

        assert!(hit.is_some());
    }
}
