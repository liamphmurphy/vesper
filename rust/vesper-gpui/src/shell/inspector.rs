//! ChatTurnInspectorView and the ChatScreen+HeaderAndChrome inspector rail.
//! All remote content, including logs, patches and playground URLs, is literal text.
use super::*;
use crate::shell::style as hig;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use vesper_transport::Method;
mod canvases;
mod changes;
pub(super) use changes::push_allowed;
mod panels;
#[cfg(test)]
mod tests;
mod timeline;

pub(super) const RAIL_WIDTH: f32 = 45.;

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
enum Panel {
    #[default]
    Live,
    Branch,
    Visual,
    Trace,
    Push,
    Goals,
    Outline,
    Threads,
    Usage,
}
use Panel::*;

impl Panel {
    fn title(self) -> &'static str {
        match self {
            Live => "Live",
            Branch => "Branch",
            Visual => "Visual",
            Trace => "Trace",
            Push => "Push review",
            Goals => "Goals",
            Outline => "Outline",
            Threads => "Threads",
            Usage => "Context",
        }
    }
    fn workbench(self) -> bool {
        matches!(self, Live | Branch | Visual | Trace)
    }
    fn same_rail_tab(self, other: Panel) -> bool {
        self == other || (self.workbench() && other.workbench())
    }
    fn sources(self) -> &'static [&'static str] {
        match self {
            Live => &["code-review", "messages?limit=200", "steers"],
            Branch => &["code-review", "push-requests"],
            Push => &["push-requests"],
            Visual => &["visual-captures", "playground", "canvases"],
            Trace => &[],
            Goals => &["goal"],
            Outline => &["canvases"],
            Threads => &["asides"],
            Usage => &["messages?limit=200"],
        }
    }
}

#[derive(Default)]
pub(super) struct Review {
    chat: String,
    panel: Panel,
    last_mode: Panel,
    generation: Rc<()>,
    pending: usize,
    data: BTreeMap<&'static str, Value>,
    errors: BTreeMap<&'static str, &'static str>,
    expanded: BTreeSet<String>,
    opened_first_file: bool,
    opened_branch: bool,
    run: Option<String>,
    thread: Option<String>,
    canvas: Option<canvases::Selection>,
    filter: Option<Entity<InputState>>,
    confirm: Option<(String, bool)>,
    push_confirm: Option<(Value, &'static str)>,
    prompt: Option<(Target, Entity<InputState>)>,
    sending: bool,
    notice: Option<&'static str>,
}

#[derive(Clone, PartialEq, Eq)]
enum Target {
    Thread(String),
    Reply(String),
    Steer {
        run: String,
        path: String,
        line: usize,
    },
}

fn field<'a>(obj: &'a Value, key: &str) -> &'a str {
    obj[key].as_str().unwrap_or_default()
}
fn list<'a>(obj: &'a Value, key: &str) -> &'a [Value] {
    obj[key].as_array().map_or(&[], Vec::as_slice)
}
fn valid(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}
fn short(s: &str, n: usize) -> String {
    match s.char_indices().nth(n) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_owned(),
    }
}
fn stack() -> Div {
    div().flex().flex_col().gap_2().w_full()
}
fn card() -> Div {
    stack().rounded_md().bg(rgb(SURFACE)).p_2()
}
fn muted(s: impl Into<SharedString>) -> Div {
    div()
        .text_color(rgb(MUTED))
        .text_size(px(12.))
        .child(s.into())
}
fn title(s: impl Into<SharedString>) -> Div {
    div().font_weight(FontWeight::SEMIBOLD).child(s.into())
}
fn row() -> Div {
    div().flex().items_center().gap_1()
}
fn button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    Button::new(id).small().label(label)
}

impl Review {
    pub(super) fn update_pins(&mut self, data: &Value) {
        self.data.insert("result-pins", data.clone());
    }
    fn get(&self, key: &str) -> &Value {
        self.data.get(key).unwrap_or(&Value::Null)
    }
    fn running(&self) -> bool {
        field(self.get("chat"), "state") == "running"
    }
    fn needs_poll(&self) -> bool {
        if self.panel == Threads {
            return list(self.get("asides"), "asides").iter().any(|t| {
                t["state"] == "running"
                    && self.thread.as_deref().is_none_or(|id| field(t, "id") == id)
            });
        }
        self.running() && matches!(self.panel, Live | Trace | Visual)
    }
    fn current_run<'a>(&'a self, doc: &'a Document) -> Option<&'a str> {
        self.run
            .as_deref()
            .filter(|_| self.panel == Trace)
            .or_else(|| {
                self.get("chat")["current_run_id"]
                    .as_str()
                    .filter(|s| valid(s))
            })
            .or_else(|| {
                doc.items
                    .iter()
                    .rev()
                    .filter_map(|m| m.run_id.as_deref())
                    .find(|s| valid(s))
            })
    }
    fn toggle(&self, key: String, label: String, cx: &mut Context<Workspace>) -> impl IntoElement {
        let open = self.expanded.contains(&key);
        div()
            .id(key.clone())
            .w_full()
            .cursor_pointer()
            .rounded_sm()
            .p_1()
            .hover(|d| d.bg(rgb(BORDER)))
            .flex()
            .items_center()
            .gap_2()
            .child(style::icon(
                if open {
                    gpui_kit_assets::IconName::ChevronDown
                } else {
                    gpui_kit_assets::IconName::ChevronRight
                },
                MUTED,
                13.,
            ))
            .when(self.panel == Branch && key.contains("-file-"), |v| {
                v.child(style::icon(gpui_kit_assets::IconName::FileCode, MUTED, 15.))
            })
            .child(div().flex_1().min_w_0().child(label))
            .on_click(cx.listener(move |ws, _, _, cx| {
                let r = &mut ws.pages[ws.nav.current()].review;
                if !r.expanded.remove(&key) {
                    r.expanded.insert(key.clone());
                }
                cx.notify();
            }))
    }
}

impl Workspace {
    pub(super) fn refresh_inspector(
        &mut self,
        index: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(doc) = self.pages.get_mut(index) else {
            return;
        };
        let Some(chat) = doc
            .existing
            .clone()
            .filter(|s| valid(s) && self.client.is_some())
        else {
            doc.review = Review {
                panel: doc.review.panel,
                last_mode: doc.review.last_mode,
                ..Default::default()
            };
            return;
        };
        let r = &mut doc.review;
        if r.chat != chat {
            *r = Review {
                chat: chat.clone(),
                ..Default::default()
            };
        }
        if r.sending {
            return;
        }
        if r.panel == Outline && r.filter.is_none() {
            let editor = cx.new(|cx| {
                InputState::new(w, cx).placeholder("Filter messages, canvases, pins, links, diffs…")
            });
            cx.observe(&editor, |_, _, cx| cx.notify()).detach();
            r.filter = Some(editor);
        }
        r.confirm = None;
        r.push_confirm = None;
        let generation = Rc::new(());
        r.generation = generation.clone();
        let root = format!("/api/v1/chats/{chat}");
        let mut reads = vec![("chat", root.clone())];
        for &key in r.panel.sources() {
            reads.push((key, format!("{root}/{key}")));
        }
        if r.panel == Outline
            && let Some(id) = doc.space_id.as_deref().filter(|s| valid(s))
        {
            reads.push((
                "result-pins",
                format!("/api/v1/chat-spaces/{id}/result-pins"),
            ));
        }
        if matches!(r.panel, Panel::Usage | Threads)
            && let Some(id) = doc.space_id.as_deref().filter(|s| valid(s))
        {
            reads.push(("space", format!("/api/v1/chat-spaces/{id}")));
        }
        if r.panel == Threads
            && let Some(id) = r.thread.as_deref().filter(|s| valid(s))
        {
            reads.push(("replies", format!("/api/v1/chats/{id}/messages?limit=100")));
        }
        r.pending = reads.len();
        r.errors.clear();
        r.data.retain(|k, _| {
            reads.iter().any(|(key, _)| key == k)
                || (*k == "run" && matches!(r.panel, Live | Trace))
        });
        for (key, path) in reads {
            self.read_inspector(index, generation.clone(), key, path, w, cx);
        }
        cx.notify();
    }

    fn read_inspector(
        &self,
        index: usize,
        generation: Rc<()>,
        key: &'static str,
        path: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.request(Method::GET, path, None, w, cx, move |ws, result, w, cx| {
            let Some(doc) = ws.pages.get_mut(index) else {
                return;
            };
            if ws.client.is_none()
                || !Rc::ptr_eq(&generation, &doc.review.generation)
                || doc.existing.as_ref() != Some(&doc.review.chat)
            {
                return;
            }
            let r = &mut doc.review;
            r.pending -= 1;
            match result {
                Ok(v) => {
                    r.data.insert(key, v);
                }
                Err(e) => {
                    r.data.remove(key);
                    r.errors.insert(key, e);
                }
            }
            if key == "space"
                && r.panel == Threads
                && r.get("space")["coordinator_chat_id"] == r.chat
                && let Some(id) = doc.space_id.clone().filter(|v| valid(v))
            {
                r.pending += 2;
                ws.read_inspector(
                    index,
                    generation.clone(),
                    "coordinator",
                    format!("/api/v1/chat-spaces/{id}/coordinator/threads"),
                    w,
                    cx,
                );
                ws.read_inspector(
                    index,
                    generation,
                    "proposals",
                    format!("/api/v1/chat-spaces/{id}/memory-proposals?state=pending"),
                    w,
                    cx,
                );
                cx.notify();
                return;
            }
            if key == "asides"
                && let Some(anchor) = r.thread.as_deref()
            {
                let rows = list(r.get("asides"), "asides");
                if !rows.iter().any(|t| field(t, "id") == anchor) {
                    if let Some(target) = rows
                        .iter()
                        .find(|t| field(t, "anchor_message_id") == anchor)
                        .map(|t| field(t, "id").to_owned())
                        .filter(|id| valid(id))
                    {
                        r.thread = Some(target);
                        ws.refresh_inspector(index, w, cx);
                        return;
                    }
                    r.thread = None;
                    doc.notice = Some("This thread is no longer available.".into());
                }
            }
            if key == "canvases"
                && let Some(path) = r.canvas_path()
            {
                r.pending += 1;
                ws.read_inspector(index, generation, "canvas", path, w, cx);
                cx.notify();
                return;
            }
            if key == "canvas" {
                r.finish_canvas();
            }
            if key == "chat" && matches!(r.panel, Live | Branch | Trace) {
                let run = doc.review.current_run(doc).map(str::to_owned);
                let r = &mut doc.review;
                if run.as_deref() != r.get("run")["run"]["id"].as_str() {
                    r.data.remove("run");
                }
                if let Some(id) = run.filter(|s| valid(s)) {
                    r.pending += 1;
                    ws.read_inspector(
                        index,
                        generation,
                        "run",
                        format!("/api/v1/runs/{id}"),
                        w,
                        cx,
                    );
                    cx.notify();
                    return;
                }
            }
            let r = &mut doc.review;
            if r.pending == 0
                && r.panel == Branch
                && !r.opened_branch
                && list(r.get("code-review"), "repositories")
                    .first()
                    .is_some_and(|repo| !list(repo, "files").is_empty())
            {
                r.expanded.insert("repo-0-file-0".into());
                r.opened_branch = true;
            }
            if r.pending == 0 && r.panel == Live && !r.opened_first_file {
                let files = changes::live_files(
                    list(r.get("messages?limit=200"), "messages"),
                    list(r.get("code-review"), "repositories"),
                );
                if let Some((repo, file)) = files.first() {
                    let key = format!("live-{repo}/{}", field(file, "path"));
                    r.expanded.insert(key);
                    r.opened_first_file = true;
                }
            }
            if r.pending == 0 && r.errors.is_empty() && r.needs_poll() {
                cx.spawn_in(w, async move |this, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(5))
                        .await;
                    let _ = this.update_in(cx, |ws, w, cx| {
                        if ws.inspector
                            && ws.nav.current() == index
                            && ws.pages.get(index).is_some_and(|d| {
                                Rc::ptr_eq(&generation, &d.review.generation) && !d.review.sending
                            })
                        {
                            ws.refresh_inspector(index, w, cx);
                        }
                    });
                })
                .detach();
            }
            cx.notify();
        });
    }

    pub(super) fn review_branch(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.open_panel(Branch, w, cx)
    }
    pub(super) fn inspect_chat(&mut self, push: bool, w: &mut Window, cx: &mut Context<Self>) {
        self.open_panel(if push { Push } else { Outline }, w, cx)
    }
    pub(super) fn show_threads(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.open_panel(Threads, w, cx)
    }
    fn open_panel(&mut self, p: Panel, w: &mut Window, cx: &mut Context<Self>) {
        let i = self.nav.current();
        let doc = &mut self.pages[i];
        if let Some(id) = &doc.existing
            && doc.review.chat != *id
        {
            doc.review = Review {
                chat: id.clone(),
                ..Default::default()
            };
        }
        self.inspector = true;
        self.overlay_sidebar = false;
        self.select_panel(p, w, cx);
        cx.notify();
    }

    pub(super) fn close_inspector(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.inspector = false;
        if let Some(origin) = self.inspector_origin.take() {
            w.focus(
                if origin.is_rendered(w) {
                    &origin
                } else {
                    &self.focus
                },
                cx,
            );
        }
        self.overlay_sidebar = false;
        self.pages[self.nav.current()].review.confirm = None;
        self.pages[self.nav.current()].review.push_confirm = None;
        cx.notify();
    }

    fn toggle_panel(&mut self, p: Panel, w: &mut Window, cx: &mut Context<Self>) {
        let i = self.nav.current();
        if self.inspector && self.pages[i].review.panel.same_rail_tab(p) {
            self.close_inspector(w, cx);
        } else {
            self.open_panel(p, w, cx);
        }
    }

    fn select_panel(&mut self, p: Panel, w: &mut Window, cx: &mut Context<Self>) {
        let i = self.nav.current();
        let r = &mut self.pages[i].review;
        if r.sending || r.prompt.is_some() {
            return;
        }
        r.panel = p;
        if p.workbench() {
            r.last_mode = p;
        }
        r.notice = None;
        self.refresh_inspector(i, w, cx);
    }

    pub(super) fn inspector_pane(&self, width: f32, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit_assets::IconName as Glyph;
        let i = self.nav.current();
        let doc = &self.pages[i];
        let r = &doc.review;
        let p = r.panel;
        let connected =
            self.client.is_some() && valid(&r.chat) && doc.existing.as_ref() == Some(&r.chat);
        #[cfg(feature = "snapshots")]
        let connected = connected || r.chat == "mock-review";
        let pane = div()
            .flex()
            .h_full()
            .w(px(width))
            .flex_none()
            .bg(rgb(crate::shell::SIDE))
            .text_color(rgb(TEXT))
            .text_size(px(13.))
            .border_l_1()
            .border_color(rgb(style::LINE));
        let mut header = row()
            .h(px(46.))
            .flex_none()
            .px_2()
            .border_b_1()
            .border_color(rgb(style::LINE));
        if p.workbench() {
            for mode in [Live, Branch, Visual, Trace] {
                let b = button(mode.title(), mode.title())
                    .disabled(!connected || r.sending || r.prompt.is_some())
                    .on_click(cx.listener(move |ws, _, w, cx| ws.select_panel(mode, w, cx)));
                header = header.child(
                    b.ghost()
                        .h(px(29.))
                        .when(p == mode, |b| {
                            b.bg(rgb(crate::shell::SURFACE))
                                .border_1()
                                .border_color(rgb(crate::shell::BORDER))
                        })
                        .when(p != mode, |b| b.text_color(rgb(MUTED))),
                );
            }
        } else {
            header = header.child(title(p.title()));
        }
        header = header.child(div().flex_1()).child(
            tool(
                "Refresh inspector",
                style::icon(Glyph::RefreshCw, MUTED, 15.),
            )
            .disabled(self.client.is_none() || doc.existing.is_none() || r.sending)
            .on_click(cx.listener(move |ws, _, w, cx| ws.refresh_inspector(i, w, cx))),
        );
        header = header.child(
            tool("Close inspector", IconName::Close)
                .debug_selector(|| "inspector-close".into())
                .track_focus(&self.inspector_close)
                .text_color(rgb(MUTED))
                .on_click(cx.listener(|ws, _, w, cx| ws.close_inspector(w, cx))),
        );
        let mut body = stack().py_4().px(px(if width < 400. { 12. } else { 16. }));
        if p == Goals && doc.proposals.has_hidden_goals() {
            body = body.child(
                button("restore-goals", "Show hidden goals in chat")
                    .debug_selector(|| "restore-goals".into())
                    .on_click(cx.listener(move |ws, _, _, cx| {
                        let doc = &mut ws.pages[i];
                        doc.proposals.show_goals();
                        doc.scroll.invalidate();
                        cx.notify();
                    })),
            );
        }
        if !connected {
            body = body.child(muted(if self.client.is_none() {
                "Inspector unavailable offline."
            } else if doc.existing.is_none() {
                "Send a message to start this chat."
            } else {
                "Refresh to load this chat."
            }));
        } else {
            if r.pending > 0 && !r.data.contains_key("chat") {
                body = body.child(muted("Refreshing…"));
            }
            if r.sending {
                body = body.child(muted("Sending…"));
            }
            if let Some(note) = r.notice {
                body = body.child(title(note));
            }
            for (source, error) in &r.errors {
                body = body.child(muted(format!("{source} · {error}")));
            }
            body = body.child(match p {
                Live | Branch | Push => {
                    r.changes(doc, self.hub.appearance.still || cx.reduce_motion(), cx)
                }
                Trace => r.trace(doc, cx),
                Visual => r.visual(self, cx),
                Goals => r.goals(),
                Outline => r.outline_tabs(self, doc, cx),
                Threads => r.threads(doc, cx),
                Panel::Usage => r.context_panel(doc, self),
            });
        }
        let scroll = div()
            .id((SharedString::from(format!("inspector-{p:?}")), i))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(style::enter(
                format!("panel-{p:?}"),
                body,
                160,
                4.,
                self.hub.appearance.still || cx.reduce_motion(),
            ));
        let mut main = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .child(header)
            .child(scroll);
        if connected && let Some((target, editor)) = &r.prompt {
            main = main.child(r.composer(target, editor, cx));
        }
        pane.child(main)
    }

    pub(super) fn inspector_rail(&self, cx: &mut Context<Self>) -> Div {
        use gpui_kit_assets::IconName as Glyph;
        let r = &self.pages[self.nav.current()].review;
        let p = r.panel;
        let mut rail = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .w(px(RAIL_WIDTH))
            .h_full()
            .bg(rgb(SIDE))
            .items_center()
            .flex_none()
            .pt(px(7.))
            .text_color(rgb(MUTED))
            .border_l_1()
            .border_color(rgb(style::LINE));
        for (tab, name, icon) in [
            (r.last_mode, "Turn workbench", Glyph::Activity),
            (Push, "Push review", Glyph::GitBranch),
            (Goals, "Goals", Glyph::Target),
            (Outline, "Outline", Glyph::ListTree),
            (Threads, "Threads", Glyph::MessagesSquare),
            (Panel::Usage, "Context", Glyph::Layers),
        ] {
            let active = self.inspector && tab.same_rail_tab(p);
            rail = rail.child(
                div()
                    .rounded_md()
                    .when(active, |d| d.bg(rgb(hig::SELECTED)))
                    .child(
                        tool(
                            name,
                            style::icon(icon, if active { style::BLUE } else { MUTED }, 16.),
                        )
                        .debug_selector(move || format!("inspector-rail-{name}"))
                        .disabled(!tab.same_rail_tab(p) && (r.sending || r.prompt.is_some()))
                        .on_click(cx.listener(move |ws, _, w, cx| ws.toggle_panel(tab, w, cx))),
                    ),
            );
        }
        rail
    }
}

#[cfg(feature = "snapshots")]
impl Workspace {
    pub(super) fn check_panels(
        &mut self,
        step: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let i = self.nav.current();
        let r = &self.pages[i].review;
        if r.pending > 0 {
            return false;
        }
        if step > 0 {
            assert!(r.errors.is_empty(), "{} {:?}", r.panel.title(), r.errors);
            assert!(r.get("chat")["id"].is_string());
            w.render_to_image()
                .unwrap()
                .save(format!("target/panel-{}.png", r.panel.title()))
                .unwrap();
        }
        if step == 0 {
            self.inspector = true;
            self.refresh_inspector(i, w, cx);
        } else if let Some(&panel) =
            [Trace, Branch, Visual, Push, Goals, Outline, Threads, Usage].get(step - 1)
        {
            self.select_panel(panel, w, cx);
        } else {
            self.inspector = false;
        }
        cx.notify();
        true
    }
}

impl Workspace {
    pub(super) fn chat_link_target(
        &mut self,
        i: usize,
        query: std::collections::HashMap<String, String>,
        loaded: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let arg = |key: &str| query.get(key).map(String::as_str).filter(|s| valid(s));
        if let Some(message) = arg("message") {
            self.pages[i].jump = Some(message.into());
            if loaded {
                self.reveal_match(i, w, cx);
            }
        }
        let canvas = arg("canvas").filter(|v| *v != "none");
        let thread = arg("thread");
        let panel = if thread.is_some() {
            Threads
        } else if canvas.is_some() {
            Outline
        } else if matches!(arg("code"), Some("open" | "full")) {
            Branch
        } else if matches!(arg("playground"), Some("open" | "full")) {
            Visual
        } else {
            match arg("panel") {
                Some("outline" | "canvas" | "design" | "related") => Outline,
                Some("goal" | "goals") => Goals,
                Some("runs" | "trace") => Trace,
                Some("thread" | "threads") => Threads,
                Some("code" | "branch") => Branch,
                Some("playground" | "visual") => Visual,
                Some("turn" | "live") => Live,
                Some("usage" | "context") => Usage,
                Some("push") => Push,
                Some("results") => {
                    self.show_results(w, cx);
                    return;
                }
                _ => return,
            }
        };
        self.open_panel(panel, w, cx);
        let r = &mut self.pages[i].review;
        if r.panel != panel {
            return;
        }
        if panel == Threads {
            r.thread = thread.map(str::to_owned);
            self.refresh_inspector(i, w, cx);
        } else if panel == Outline {
            self.pages[i].results.showing = false;
            self.pages[i].review.canvas = None;
            if let Some(id) = canvas {
                self.pages[i].review.target_canvas(id);
            }
        }
        cx.notify();
    }
}
