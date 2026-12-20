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
pub(super) use changes::{gate_inconclusive, push_allowed, push_overridable, secrets_failed};
mod overview;
mod panels;
mod threads;
use gpui_kit_assets::IconName as Glyph;
#[cfg(test)]
mod tests;
mod timeline;

const RAIL_WIDTH: f32 = 45.;

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
enum Panel {
    #[default]
    Live,
    Branch,
    Visual,
    Trace,
    Push,
    WorkLog,
    Goals,
    Outline,
    Threads,
    Usage,
}
use Panel::*;

impl Panel {
    fn title(self) -> &'static str {
        match self {
            WorkLog => "Activity",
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
            Branch => &["code-review"],
            WorkLog | Push => &[],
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
    pub(super) expanded: BTreeSet<String>,
    opened_first_file: bool,
    opened_branch: bool,
    run: Option<String>,
    thread: Option<String>,
    canvas: Option<canvases::Selection>,
    filter: Option<Entity<InputState>>,
    result_filter: Option<Entity<InputState>>,
    thread_filter: Option<Entity<InputState>>,
    message_filter: Option<Entity<InputState>>,
    tag: Option<&'static str>,
    picking: bool,
    capture: Option<String>,
    parked: BTreeMap<&'static str, Target>,
    drafts: BTreeMap<Target, Entity<InputState>>,
    scrolls: std::cell::RefCell<BTreeMap<String, ScrollHandle>>,
    confirm: Option<(String, bool)>,
    prompt: Option<(Target, Entity<InputState>)>,
    sending: bool,
    notice: Option<&'static str>,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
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
    div()
        .flex()
        .flex_col()
        .gap_2()
        .w_full()
        .min_w_0()
        .flex_none()
}
fn card() -> Div {
    stack()
        .rounded_lg()
        .border_1()
        .border_color(rgb(hig::LINE))
        .bg(rgb(SURFACE))
        .p_3()
}
fn muted(s: impl Into<SharedString>) -> Div {
    div()
        .text_color(rgb(MUTED))
        .text_size(rems(0.79))
        .child(s.into())
}
fn title(s: impl Into<SharedString>) -> Div {
    div()
        .text_sm()
        .font_weight(FontWeight::SEMIBOLD)
        .child(s.into())
}
fn row() -> Div {
    div().flex().items_center().gap_1()
}
fn button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    Button::new(id).small().label(label)
}

fn section(s: impl Into<SharedString>) -> Div {
    title(s).mt_3().text_size(rems(0.94))
}
fn heading(s: impl Into<SharedString>) -> Div {
    title(s).text_base()
}
fn entry() -> Div {
    stack()
        .gap_1()
        .py_2()
        .border_b_1()
        .border_color(rgb(hig::LINE))
}
fn pair(key: &str, value: impl Into<SharedString>) -> Div {
    row()
        .w_full()
        .gap_3()
        .items_start()
        .child(muted(key.to_owned()).flex_none())
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_right()
                .font_weight(FontWeight::MEDIUM)
                .child(value.into()),
        )
}
fn when(s: &str) -> String {
    s.parse::<jiff::Timestamp>()
        .map(|t| {
            t.to_zoned(jiff::tz::TimeZone::system())
                .strftime("%b %-d · %-I:%M %p")
                .to_string()
        })
        .unwrap_or_default()
}
fn query(edit: &Option<Entity<InputState>>, cx: &App) -> String {
    edit.as_ref()
        .map(|e| e.read(cx).value().trim().to_lowercase())
        .unwrap_or_default()
}
fn search(edit: &Option<Entity<InputState>>) -> Div {
    row()
        .gap_2()
        .child(hig::icon(Glyph::Search, MUTED, 15.))
        .when_some(edit.as_ref(), |v, e| {
            v.child(div().flex_1().child(Input::new(e)))
        })
}
fn tabs() -> Div {
    row()
        .w_full()
        .flex_wrap()
        .p_1()
        .bg(rgb(hig::SUNKEN))
        .rounded_lg()
}
fn tab(label: impl Into<SharedString>, id: impl Into<ElementId>, active: bool) -> Button {
    button(id, label)
        .ghost()
        .flex_1()
        .when(active, |v| {
            v.bg(rgb(SURFACE)).border_1().border_color(rgb(BORDER))
        })
        .when(!active, |v| v.text_color(rgb(MUTED)))
}
fn editor(label: &'static str, w: &mut Window, cx: &mut Context<Workspace>) -> Entity<InputState> {
    let e = cx.new(|cx| InputState::new(w, cx).placeholder(label));
    cx.observe(&e, |_, _, cx| cx.notify()).detach();
    e
}

impl Review {
    /// Allow a collapsed panel to be reopened from the same position.
    pub(super) fn has_selected_tool(&self) -> bool {
        self.panel != Live
    }

    pub(super) fn update_pins(&mut self, data: &Value) {
        self.data.insert("result-pins", data.clone());
    }
    fn get(&self, key: &str) -> &Value {
        self.data.get(key).unwrap_or(&Value::Null)
    }
    pub(super) fn enlarged_capture(&self) -> bool {
        self.panel == Visual && self.capture.is_some()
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
            .py_2()
            .tab_index(0)
            .role(Role::Button)
            .aria_label(label.clone())
            .hover(|d| d.bg(rgb(BORDER)))
            .flex()
            .items_center()
            .gap_2()
            .when(self.panel == Branch && key.contains("-file-"), |v| {
                v.child(style::icon(gpui_kit_assets::IconName::FileCode, MUTED, 15.))
            })
            .child(div().flex_1().min_w_0().child(label))
            .child(style::icon(
                if open {
                    gpui_kit_assets::IconName::ChevronDown
                } else {
                    gpui_kit_assets::IconName::ChevronRight
                },
                MUTED,
                13.,
            ))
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
        if doc.review.panel == WorkLog {
            return;
        }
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
        if r.panel == Outline {
            r.filter
                .get_or_insert_with(|| editor("Find in messages", w, cx));
            r.result_filter
                .get_or_insert_with(|| editor("Search results", w, cx));
        }
        if r.panel == Threads {
            r.thread_filter
                .get_or_insert_with(|| editor("Search threads", w, cx));
            r.message_filter
                .get_or_insert_with(|| editor("Find a message", w, cx));
        }
        r.confirm = None;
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
        let pushes = matches!(r.panel, Branch | Push);
        for (key, path) in reads {
            self.read_inspector(index, generation.clone(), key, path, w, cx);
        }
        if pushes {
            self.refresh_pushes(index, w, cx);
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
                && !r.errors.contains_key("asides")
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
                    r.park_prompt();
                    r.thread = None;
                    r.data.remove("replies");
                    doc.notice = Some("This thread is no longer available.".into());
                }
            }
            if key == "asides" && r.panel == Threads {
                r.restore_prompt(w, cx);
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
            if key == "visual-captures" {
                let captures = list(r.get(key), "captures");
                let shot = captures
                    .iter()
                    .find(|shot| field(shot, "content_type").starts_with("image/"))
                    .and_then(crate::live::media::attachment_path);
                if r.capture
                    .as_ref()
                    .is_some_and(|id| !captures.iter().any(|shot| field(shot, "id") == id))
                {
                    r.capture = None;
                }
                if let Some(path) = shot
                    && matches!(ws.media.picture(&path), Ok(None))
                {
                    ws.load_preview(path, w, cx);
                }
            }
            cx.notify();
        });
    }

    pub(super) fn inspector_menu(
        &self,
        i: usize,
        cx: &Context<Self>,
    ) -> impl Fn(gpui_component::menu::PopupMenu) -> gpui_component::menu::PopupMenu + use<> {
        let weak = cx.weak_entity();
        let personal = self.personal_chat_view(i);
        let review = &self.pages[i].review;
        let mode = review.last_mode;
        let sending = review.sending;
        let pending = self.pages[i].pushes.iter().any(|p| p["state"] == "pending");
        move |mut menu| {
            if !personal {
                return menu;
            }
            for (panel, label, icon) in [
                (Panel::Usage, "Context and execution", Glyph::Layers),
                (WorkLog, "Activity", Glyph::Activity),
                (mode, "Turn workbench", Glyph::SquareTerminal),
                (Goals, "Goals", Glyph::Target),
                (
                    Push,
                    if pending {
                        "Push review · Needs you"
                    } else {
                        "Push review"
                    },
                    Glyph::GitBranch,
                ),
            ] {
                let view = weak.clone();
                menu = menu.item(
                    gpui_component::menu::PopupMenuItem::new(label)
                        .icon(icon)
                        .disabled(sending)
                        .on_click(move |_, w, cx| {
                            let _ = view.update(cx, |ws, cx| {
                                if ws.nav.current() == i && ws.personal_chat_view(i) {
                                    ws.open_panel(panel, w, cx);
                                }
                            });
                        }),
                );
            }
            menu.separator()
        }
    }

    pub(super) fn review_branch(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.open_panel(Branch, w, cx)
    }
    pub(super) fn inspect_chat(&mut self, push: bool, w: &mut Window, cx: &mut Context<Self>) {
        self.open_panel(if push { Push } else { Outline }, w, cx)
    }
    pub(super) fn show_context(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.open_panel(Panel::Usage, w, cx)
    }
    pub(super) fn reopen_chat_inspector(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let review = &self.pages[self.nav.current()].review;
        let panel = if review.chat.is_empty() && review.panel == Live {
            Outline
        } else {
            review.panel
        };
        self.open_panel(panel, w, cx);
    }
    pub(super) fn show_threads(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.open_panel(Threads, w, cx)
    }
    pub(super) fn activity_visible(&self, i: usize) -> bool {
        self.inspector && self.nav.current() == i && self.pages[i].review.panel == WorkLog
    }

    pub(super) fn show_activity(&mut self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        if self.nav.current() != i {
            return;
        }
        self.open_panel(WorkLog, w, cx);
        self.pages[i]
            .review
            .scrolls
            .borrow_mut()
            .remove(WorkLog.title());
        self.pages[i].activity.expand_current();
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
        doc.inspector_open = true;
        self.inspector = true;
        self.overlay_sidebar = false;
        self.select_panel(p, w, cx);
        cx.notify();
    }

    pub(super) fn close_inspector(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.pages[self.nav.current()].inspector_open = false;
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
        if r.sending {
            return;
        }
        if r.panel != p {
            if let Some((target, _)) = &r.prompt {
                r.parked.insert(r.panel.title(), target.clone());
            }
            r.park_prompt();
            r.panel = p;
            r.confirm = None;
            if let Some(target) = r.parked.remove(p.title()) {
                r.open_prompt(target, w, cx);
            } else {
                r.restore_prompt(w, cx);
            }
        }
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
            .text_size(rems(0.82))
            .border_l_1()
            .border_color(rgb(style::LINE));
        let mut header = row()
            .min_h(px(52.))
            .flex_none()
            .px_2()
            .border_b_1()
            .border_color(rgb(style::LINE));
        header = header.child(
            heading(if p.workbench() {
                "Turn workbench"
            } else {
                p.title()
            })
            .pl_2(),
        );
        header = header.child(div().flex_1());
        if p != WorkLog {
            header = header.child(
                tool(
                    "Refresh inspector",
                    style::icon(Glyph::RefreshCw, MUTED, 15.),
                )
                .disabled(self.client.is_none() || doc.existing.is_none() || r.sending)
                .on_click(cx.listener(move |ws, _, w, cx| ws.refresh_inspector(i, w, cx))),
            );
        }
        header = header.child(
            tool("Close inspector", IconName::Close)
                .debug_selector(|| "inspector-close".into())
                .track_focus(&self.inspector_close)
                .text_color(rgb(MUTED))
                .on_click(cx.listener(|ws, _, w, cx| ws.close_inspector(w, cx))),
        );
        let mut body = stack().py_4().px(px(if width < 340. { 12. } else { 16. }));
        if p == Panel::Usage && self.personal_chat_view(i) {
            body = body.child(self.execution_info(i, false, cx));
        }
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
        if p == WorkLog {
            body = body.child(self.activity_history(i, cx));
        } else if !connected {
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
            if !r.errors.is_empty() {
                body = body.child(
                    row()
                        .flex_wrap()
                        .child(hig::icon(Glyph::CircleAlert, hig::ORANGE, 16.))
                        .child(title("Refresh failed"))
                        .child(
                            button("retry-inspector", "Retry")
                                .disabled(r.pending > 0 || r.sending)
                                .on_click(
                                    cx.listener(move |ws, _, w, cx| ws.refresh_inspector(i, w, cx)),
                                ),
                        ),
                );
            }
            for (source, error) in &r.errors {
                body = body.child(muted(format!("{source} · {error}")));
            }
            body = body.child(match p {
                Live | Branch | Push => {
                    r.changes(doc, self.hub.appearance.still || cx.reduce_motion(), cx)
                }
                WorkLog => unreachable!(),
                Trace => r.trace(doc, cx),
                Visual => r.visual(self, cx),
                Goals => r.goals(cx),
                Outline => r.outline_tabs(self, doc, cx),
                Threads => r.threads(self, doc, cx),
                Panel::Usage => r.context_panel(doc, self, cx),
            });
        }
        let key = match p {
            Threads => format!("thread-{:?}-{}", r.thread, r.picking),
            Outline => format!("outline-{}", doc.results.showing),
            _ => p.title().to_owned(),
        };
        let handle = r
            .scrolls
            .borrow_mut()
            .entry(key.clone())
            .or_default()
            .clone();
        let scroll = div()
            .id((SharedString::from(key), i))
            .track_scroll(&handle)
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
        let mut main = div().flex().flex_col().flex_1().min_w_0().child(header);
        if p.workbench() {
            let mut modes = tabs();
            for mode in [Live, Branch, Visual, Trace] {
                modes = modes.child(
                    tab(mode.title(), mode.title(), p == mode)
                        .disabled(!connected || r.sending)
                        .on_click(cx.listener(move |ws, _, w, cx| ws.select_panel(mode, w, cx))),
                );
            }
            main = main.child(div().px_3().pt_3().flex_none().child(modes));
        }
        main = main.child(scroll);
        if connected && !r.sending && r.pending == 0 {
            let requests = &doc.pushes;
            let actions = match p {
                Push if requests.len() == 1
                    && requests[0]["state"] == "pending"
                    && valid(field(&requests[0], "id")) =>
                {
                    Some(doc.push_buttons(&requests[0], true, cx))
                }
                Outline if doc.results.showing => {
                    doc.space_id.clone().map(|id| {
                        let name = self
                            .spaces
                            .iter()
                            .find(|s| s.id == id)
                            .map_or("Space", |s| s.name.as_str());
                        stack().child(
                            button(
                                "open-results-space",
                                format!("Pinned to {name} · {}", r.pins().len()),
                            )
                            .icon(Glyph::Layers)
                            .ghost()
                            .text_color(rgb(hig::BLUE))
                            .tooltip("Open Space")
                            .on_click(cx.listener(
                                move |ws, _, w, cx| ws.show_spaces(Some(id.clone()), w, cx),
                            )),
                        )
                    })
                }
                Threads
                    if !r.picking
                        && r.thread.is_none()
                        && field(r.get("space"), "coordinator_chat_id") == r.chat =>
                {
                    doc.space_id.clone().map(|space| {
                        let n = list(r.get("proposals"), "proposals").len();
                        let label = if n > 0 {
                            format!("Space budgets and memory · {n} pending")
                        } else {
                            "Space budgets and memory".into()
                        };
                        stack().child(
                            button("coord-space", label)
                                .text_color(rgb(hig::BLUE))
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.show_spaces(Some(space.clone()), w, cx)
                                })),
                        )
                    })
                }
                Branch if !requests.is_empty() => {
                    let count = requests.iter().filter(|q| q["state"] == "pending").count();
                    Some(
                        stack().child(
                            button("branch-push", format!("Push review · {count} pending"))
                                .icon(Glyph::GitBranch)
                                .text_color(rgb(hig::BLUE))
                                .on_click(cx.listener(|ws, _, w, cx| ws.select_panel(Push, w, cx))),
                        ),
                    )
                }
                _ => None,
            };
            if let Some(actions) = actions {
                main = main.child(
                    div()
                        .id("inspector-actions")
                        .max_h(relative(0.5))
                        .overflow_y_scroll()
                        .p_3()
                        .flex_none()
                        .border_t_1()
                        .border_color(rgb(hig::LINE))
                        .child(actions),
                );
            }
        }
        if connected && let Some((target, editor)) = &r.prompt {
            main = main.child(
                div()
                    .flex_none()
                    .p_3()
                    .border_t_1()
                    .border_color(rgb(hig::LINE))
                    .child(r.composer(self, i, target, editor, cx)),
            );
        }
        pane.child(main)
    }

    pub(super) fn inspector_rail_width(&self) -> f32 {
        if self.personal_chat_view(self.nav.current()) {
            72.
        } else {
            RAIL_WIDTH
        }
    }

    pub(super) fn inspector_rail(&self, cx: &mut Context<Self>) -> Div {
        use gpui_kit_assets::IconName as Glyph;
        let personal = self.personal_chat_view(self.nav.current());
        let r = &self.pages[self.nav.current()].review;
        let p = r.panel;
        let mut rail = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .w(px(self.inspector_rail_width()))
            .h_full()
            .bg(rgb(SIDE))
            .items_center()
            .flex_none()
            .pt(px(if personal { 12. } else { 7. }))
            .when(personal, |v| v.bg(rgb(hig::CHROME)))
            .text_color(rgb(MUTED))
            .border_l_1()
            .border_color(rgb(style::LINE));
        let needs_push = self.pages[self.nav.current()]
            .pushes
            .iter()
            .any(|q| q["state"] == "pending");
        for (tab, name, icon) in [
            (WorkLog, "Activity", Glyph::Activity),
            (r.last_mode, "Turn workbench", Glyph::SquareTerminal),
            (Push, "Push review", Glyph::GitBranch),
            (Goals, "Goals", Glyph::Target),
            (Outline, "Outline", Glyph::ListTree),
            (Threads, "Threads", Glyph::MessagesSquare),
            (Panel::Usage, "Context", Glyph::Layers),
        ] {
            if personal && !matches!(tab, Outline | Threads) {
                continue;
            }
            let active = self.inspector && tab.same_rail_tab(p);
            if personal {
                rail = rail.child(
                    Button::new(name)
                        .small()
                        .ghost()
                        .debug_selector(move || format!("inspector-rail-{name}"))
                        .accessibility_label(name)
                        .aria_expanded(active)
                        .tooltip(name)
                        .px_0()
                        .w(px(64.))
                        .h(px(56.))
                        .rounded(px(7.))
                        .when(active, |b| {
                            b.bg(rgb(hig::SELECTED))
                                .border_l_2()
                                .border_color(rgb(hig::BLUE))
                        })
                        .disabled(!active && r.sending)
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .items_center()
                                .gap_1()
                                .child(style::icon(
                                    icon,
                                    if active { hig::BLUE } else { MUTED },
                                    19.,
                                ))
                                .child(div().text_size(px(12.)).child(name)),
                        )
                        .on_click(cx.listener(move |ws, _, w, cx| ws.toggle_panel(tab, w, cx))),
                );
                continue;
            }
            rail = rail.child(
                div()
                    .relative()
                    .rounded_md()
                    .border_l_2()
                    .border_color(rgb(SIDE))
                    .when(active, |d| {
                        d.bg(rgb(hig::SELECTED)).border_color(rgb(hig::BLUE))
                    })
                    .child(
                        tool(
                            name,
                            style::icon(icon, if active { style::BLUE } else { MUTED }, 16.),
                        )
                        .when(tab == Push && needs_push, |b| {
                            b.tooltip("Push review · Needs your decision")
                        })
                        .debug_selector(move || format!("inspector-rail-{name}"))
                        .disabled(!tab.same_rail_tab(p) && r.sending)
                        .on_click(cx.listener(move |ws, _, w, cx| ws.toggle_panel(tab, w, cx))),
                    )
                    .when(tab == Push && needs_push, |d| {
                        d.child(
                            div()
                                .absolute()
                                .right_0()
                                .top_0()
                                .rounded_full()
                                .bg(rgb(hig::ORANGE))
                                .size(px(6.)),
                        )
                    }),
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
            r.select_thread(thread.map(str::to_owned), w, cx);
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

impl Workspace {
    pub(super) fn start_reply_thread(
        &mut self,
        id: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let i = self.nav.current();
        if self.pages[i].review.sending {
            return;
        }
        self.show_threads(w, cx);
        let r = &mut self.pages[i].review;
        r.select_thread(None, w, cx);
        r.picking = true;
        self.start_prompt(Target::Thread(id), w, cx)
    }
}
