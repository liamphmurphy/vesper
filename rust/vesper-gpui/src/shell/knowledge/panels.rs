use super::*;
use crate::shell::style as hig;
use gpui_component::input::InputEvent;
use gpui_kit_assets::IconName as Glyph;
use vesper_client_knowledge::{core::shell as kn, panels::panels_logic as logic};

mod history;
mod links;
mod properties;
mod query;
mod reviews;
#[cfg(all(test, feature = "snapshots"))]
mod tests;

type Cx<'a> = Context<'a, Workspace>;
const ACCENT: u32 = hig::BLUE;
const DIM: u32 = hig::SOFT;
const GREEN: u32 = hig::GREEN;
const RED: u32 = hig::RED;
const LINE: u32 = hig::LINE;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    Links,
    Outline,
    Properties,
    Query,
    History,
    Reviews,
    Chat,
}

pub(in crate::shell) struct Panels {
    tab: Tab,
    epoch: u64,
    generation: u64,
    page_id: String,
    writing: bool,
    error: Option<String>,
    links: links::Links,
    properties: properties::Properties,
    query: query::Query,
    history: history::History,
    reviews: reviews::Reviews,
}

impl Panels {
    pub(in crate::shell) fn new(w: &mut Window, cx: &mut Context<Workspace>) -> Self {
        Self {
            tab: Tab::Links,
            epoch: 0,
            generation: 0,
            page_id: String::new(),
            writing: false,
            error: None,
            links: Default::default(),
            properties: properties::Properties::new(w, cx),
            query: query::Query::new(w, cx),
            history: Default::default(),
            reviews: reviews::Reviews::new(w, cx),
        }
    }
}

fn field<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or_default()
}

fn list<'a>(v: &'a Value, k: &str) -> &'a [Value] {
    v[k].as_array().map_or(&[], Vec::as_slice)
}

pub(in crate::shell) fn when_written(raw: &str) -> String {
    let Ok(at) = raw.parse::<jiff::Timestamp>() else {
        return raw.to_owned();
    };
    let now = jiff::Zoned::now();
    let then = at.to_zoned(now.time_zone().clone());
    kn::relative_ago(
        (now.timestamp().as_second() - at.as_second()) as f64,
        now.date() == then.date(),
        now.date().yesterday().ok() == Some(then.date()),
        &then.strftime("%b %d, %Y").to_string(),
    )
}

fn stack() -> Div {
    div().w_full().flex().flex_col().flex_none().gap_2()
}
fn row() -> Div {
    div().flex().items_center().gap(px(6.)).min_w_0()
}
fn card() -> Div {
    stack()
        .rounded(px(8.))
        .p_2()
        .bg(rgb(SURFACE))
        .border_1()
        .border_color(rgb(LINE))
}
fn caption(text: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .text_size(px(12.))
        .text_color(rgb(DIM))
        .child(text.into())
}
fn label(text: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .font_weight(FontWeight::SEMIBOLD)
        .child(text.into())
}
fn section(title: &str, count: usize) -> Div {
    row()
        .justify_between()
        .font_weight(FontWeight::SEMIBOLD)
        .child(caption(title.to_uppercase()))
        .child(caption(count.to_string()))
}
fn button(
    id: impl Into<SharedString>,
    text: impl Into<SharedString>,
    cx: &mut Cx,
    action: impl Fn(&mut Workspace, &mut Window, &mut Cx) + 'static,
) -> Button {
    let id: SharedString = id.into();
    Button::new(id)
        .ghost()
        .small()
        .label(text)
        .on_click(cx.listener(move |ws, _, w, cx| {
            action(ws, w, cx);
            cx.notify();
        }))
}

fn input(
    placeholder: &'static str,
    w: &mut Window,
    cx: &mut Cx,
    submit: Option<fn(&mut Workspace, &mut Window, &mut Cx)>,
) -> Entity<InputState> {
    let entity = cx.new(|cx| InputState::new(w, cx).placeholder(placeholder));
    cx.observe(&entity, |_, _, cx| cx.notify()).detach();
    if let Some(submit) = submit {
        cx.subscribe_in(&entity, w, move |ws, _, event: &InputEvent, w, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                submit(ws, w, cx);
                cx.notify();
            }
        })
        .detach();
    }
    entity
}

// Navigation and saves can invalidate separate reads of the same page.
#[derive(Clone, Copy, PartialEq)]
struct Stamp {
    generation: u64,
    epoch: u64,
}

struct Write {
    method: Method,
    path: String,
    body: Option<Value>,
}

impl Workspace {
    fn panel_stamp(&self) -> Stamp {
        Stamp {
            generation: self.knowledge.generation,
            epoch: self.knowledge.panels.epoch,
        }
    }

    fn inspected_id(&self) -> Option<&str> {
        self.knowledge
            .id
            .as_deref()
            .filter(|id| valid(id) && *id == field(&self.knowledge.page, "id"))
    }

    fn panel_locked(&self) -> bool {
        self.knowledge.dirty
            || self.knowledge.loading
            || self.knowledge.conflict.is_some()
            || self.knowledge.saving
            || self.knowledge.panels.writing
            || self.inspected_id().is_none()
    }

    pub(in crate::shell) fn refresh_note_panels(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let id = self.inspected_id().unwrap_or_default().to_owned();
        let p = &mut self.knowledge.panels;
        // Background invalidations can arrive between two review decisions.
        // The final write will reload, so keep this batch alive on the same page.
        if p.writing && p.generation == self.knowledge.generation && p.page_id == id {
            return;
        }
        let tab = p.tab;
        let epoch = p.epoch.wrapping_add(1);
        if p.page_id != id {
            *p = Panels::new(w, cx);
            p.page_id = id.clone();
            p.tab = if id.is_empty() { Tab::Chat } else { tab };
        }
        p.epoch = epoch;
        p.generation = self.knowledge.generation;
        p.writing = false;
        p.error = None;
        p.links = Default::default();
        p.history = Default::default();
        p.query.invalidate();
        p.reviews.invalidate();
        let is_chat = p.tab == Tab::Chat;
        let has_page = !p.page_id.is_empty();
        if is_chat {
            self.sync_knowledge_dock_chat(w, cx);
        }
        if has_page {
            self.load_inspector_tab(w, cx);
        }
        cx.notify();
    }

    pub(in crate::shell) fn knowledge_chat_visible(&self) -> bool {
        self.knowledge.panel && self.knowledge.panels.tab == Tab::Chat
    }

    fn load_inspector_tab(&mut self, w: &mut Window, cx: &mut Cx) {
        if self.knowledge.panels.tab == Tab::Chat {
            self.sync_knowledge_dock_chat(w, cx);
            return;
        }
        let Some(id) = self.inspected_id().map(str::to_owned) else {
            return;
        };
        let p = &self.knowledge.panels;
        match p.tab {
            Tab::Links if !p.links.started => self.fetch_panel_links(id, w, cx),
            Tab::Query if p.query.needs_load(&self.knowledge.page) => self.run_panel_query(w, cx),
            _ => {}
        }
    }

    // A review may span several versions. Resolve in order, rechecking the
    // editor between requests and before asking the parent to reload.
    fn write_panel(&mut self, writes: Vec<Write>, w: &mut Window, cx: &mut Cx) {
        self.write_panel_then(writes, |p, _, _| p.reviews.rejecting = None, w, cx);
    }

    fn write_panel_then(
        &mut self,
        writes: Vec<Write>,
        done: fn(&mut Panels, &mut Window, &mut Cx),
        w: &mut Window,
        cx: &mut Cx,
    ) {
        if self.panel_locked()
            || writes.is_empty()
            || self.knowledge.editor.read(cx).value().as_ref() != body(&self.knowledge.page)
        {
            return;
        }
        self.knowledge.panels.writing = true;
        self.knowledge.panels.error = None;
        self.send_panel_write(writes.into_iter(), done, w, cx);
    }

    fn send_panel_write(
        &mut self,
        mut queue: std::vec::IntoIter<Write>,
        done: fn(&mut Panels, &mut Window, &mut Cx),
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(next) = queue.next() else { return };
        let stamp = self.panel_stamp();
        let draft = self.knowledge.editor.read(cx).value();
        self.note_request(
            next.method,
            next.path,
            next.body,
            w,
            cx,
            move |ws, result, w, cx| {
                if ws.panel_stamp() != stamp {
                    return;
                }
                let k = &mut ws.knowledge;
                k.panels.writing = false;
                if k.loading {
                    return;
                }
                if let Err(message) = result {
                    k.panels.error = Some(format!(
                        "{message}. Refresh to check the latest page before retrying."
                    ));
                    return;
                }
                if k.dirty || k.saving || k.conflict.is_some() || k.editor.read(cx).value() != draft
                {
                    k.panels.error = Some(
                        "The server updated while you were editing. Your draft was kept.".into(),
                    );
                    return;
                }
                if queue.len() > 0 {
                    k.panels.writing = true;
                    ws.send_panel_write(queue, done, w, cx);
                } else {
                    k.panels.history = Default::default();
                    done(&mut k.panels, w, cx);
                    ws.reload_note(w, cx);
                    ws.refresh_explorer(w, cx);
                }
            },
        );
    }

    fn toggle_note_panel_tab(&mut self, tab: Tab, w: &mut Window, cx: &mut Context<Self>) {
        if self.knowledge.panel && self.knowledge.panels.tab == tab {
            self.toggle_note_panel(w, cx);
            return;
        }
        let was_open = self.knowledge.panel;
        self.overlay_sidebar = false;
        self.knowledge.panel = true;
        self.knowledge.panels.tab = tab;
        if was_open {
            self.load_inspector_tab(w, cx);
        } else {
            self.refresh_note_panels(w, cx);
        }
        cx.notify();
    }

    pub(in crate::shell) fn knowledge_panels(&self, cx: &mut Context<Self>) -> Div {
        let k = &self.knowledge;
        let p = &k.panels;
        let mut bar = row()
            .flex_none()
            .justify_between()
            .px_2()
            .h(px(42.))
            .border_b_1()
            .border_color(rgb(LINE));
        for (tab, title, icon) in [
            (Tab::Links, "Links", Glyph::Link),
            (Tab::Outline, "Outline", Glyph::List),
            (Tab::Properties, "Properties", Glyph::SlidersHorizontal),
            (Tab::Query, "Query", Glyph::Table),
            (Tab::History, "History", Glyph::Clock),
            (Tab::Reviews, "Reviews", Glyph::Lightbulb),
            (Tab::Chat, "Chat", Glyph::MessagesSquare),
        ] {
            let selected = k.panel && tab == p.tab;
            bar = bar.child(
                div()
                    .relative()
                    .rounded_md()
                    .when(selected, |d| d.bg(rgb(BORDER)))
                    .child(
                        tool(title, gpui_component::Icon::new(icon).size(px(14.)))
                            .w(px(28.))
                            .h(px(28.))
                            .debug_selector(move || format!("knowledge-panel-{title}"))
                            .on_click(cx.listener(move |ws, _, w, cx| {
                                ws.toggle_note_panel_tab(tab, w, cx);
                            })),
                    )
                    .when(tab == Tab::Reviews && reviews::has_pending(&k.page), |d| {
                        d.child(
                            div()
                                .absolute()
                                .top_0()
                                .right_0()
                                .size(px(7.))
                                .rounded_full()
                                .bg(rgb(ACCENT)),
                        )
                    }),
            );
        }
        bar = bar.child(
            tool("Refresh page", Glyph::RefreshCw)
                .disabled(self.panel_locked())
                .on_click(cx.listener(|ws, _, w, cx| {
                    if !ws.panel_locked() {
                        ws.reload_note(w, cx);
                    }
                })),
        );
        if p.tab == Tab::Chat {
            return div()
                .flex()
                .flex_col()
                .size_full()
                .min_h_0()
                .overflow_hidden()
                .text_size(px(12.))
                .line_height(px(17.))
                .text_color(rgb(TEXT))
                .bg(rgb(crate::shell::SURFACE))
                .border_l_1()
                .border_color(rgb(LINE))
                .child(bar)
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .child(self.render_dock_chat(true, cx)),
                );
        }
        let mut content = stack().gap(px(14.)).p(px(14.));
        if self.inspected_id().is_none() {
            content = content.child(caption(if k.id.is_some() {
                "Loading page…"
            } else {
                "Open a page to inspect it, or switch to Chat to talk with a persona."
            }));
        } else {
            if let Some(err) = &p.error {
                content = content.child(caption(err.clone()).text_color(rgb(RED)));
            }
            if p.writing {
                content = content.child(caption("Updating page…"));
            } else if k.dirty || k.saving {
                content = content.child(caption("Save your draft to enable page actions."));
            }
            content = content.child(match p.tab {
                Tab::Links => self.panel_links(cx),
                Tab::Outline => self.panel_outline(cx),
                Tab::Properties => self.panel_properties(cx),
                Tab::Query => self.panel_query(cx),
                Tab::History => self.panel_history(cx),
                Tab::Reviews => self.panel_reviews(cx),
                Tab::Chat => div(),
            });
        }
        div()
            .flex()
            .flex_col()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .text_size(px(12.))
            .line_height(px(17.))
            .text_color(rgb(TEXT))
            .bg(rgb(crate::shell::SURFACE))
            .border_l_1()
            .border_color(rgb(LINE))
            .child(bar)
            .child(
                div()
                    .id(format!("knowledge-panel-{}-{}", p.page_id, p.tab as u8))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(content),
            )
    }

    fn panel_outline(&self, cx: &mut Context<Self>) -> Div {
        use vesper_client_knowledge::panels::doc_editor::outline_of;
        let md = self.knowledge.editor.read(cx).value().to_string();
        let headings = outline_of(&md);
        let mut out = stack().child(section("Outline", headings.len()));
        if headings.is_empty() {
            return out.child(caption(
                "Add Markdown headings (#, ##, ###) to build an outline.",
            ));
        }
        for (i, h) in headings.into_iter().enumerate() {
            let indent = (h.level.saturating_sub(1) as f32 * 10.).min(40.);
            let slug = h.text.clone();
            out = out.child(
                div()
                    .id(("kn-outline-h", i))
                    .pl(px(6. + indent))
                    .pr_2()
                    .py_1()
                    .rounded(px(5.))
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(hig::HOVER)))
                    .truncate()
                    .child(h.text)
                    .on_click(cx.listener(move |ws, _, w, cx| {
                        ws.jump_note_anchor(slug.clone(), w, cx);
                    })),
            );
        }
        out
    }
}
