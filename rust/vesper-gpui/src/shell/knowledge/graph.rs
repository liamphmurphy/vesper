use super::*;
use crate::shell::style as hig;
use gpui_component::Icon;
use gpui_kit_assets::IconName as Glyph;
use std::{cell::Cell, rc::Rc, sync::Arc};
use vesper_client_api::generated::domain_schemas::{
    DomainInt, KnowledgeAudience as Audience, KnowledgeNetwork,
};
use vesper_client_knowledge::{
    core::{
        shell as kn,
        shell_ffi::{KnUnresolvedTarget, kn_shell_unresolved_targets},
    },
    panels::graph::{
        self as layout, KlGraphFilterInput as Filter, KlGraphScope as Scope,
        KlGraphSnapshot as Snapshot, KlGraphViewport as Viewport,
    },
};

mod canvas;
mod connect;
mod controls;
mod paint;
#[cfg(test)]
mod tests;

type Cx<'a> = Context<'a, Workspace>;
const ACCENT: u32 = hig::BLUE;
const DIM: u32 = hig::SOFT;
const SUNKEN: u32 = hig::SUNKEN;
const RED: u32 = hig::RED;

pub(in crate::shell) struct Graph {
    network: Option<Result<Arc<KnowledgeNetwork>, &'static str>>,
    request_id: u64,
    layout_task: Option<Task<()>>,
    snapshot: Rc<Snapshot>,
    filter: Filter,
    search: Entity<InputState>,
    show_filters: bool,
    viewport: Viewport,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    hover: Option<String>,
    drag: Option<canvas::Drag>,
    animation: u64,
    connections: Option<connect::Connections>,
    librarian: connect::Librarian,
    connection_id: u64,
}

fn default_filter() -> Filter {
    Filter {
        search: String::new(),
        show_orphans: true,
        show_unresolved: false,
        include_agent: false,
        audience: None,
        scope: Scope::Global,
        focus_page_id: None,
        hops: DomainInt(1),
    }
}

fn decode_network(value: Value) -> Result<KnowledgeNetwork, &'static str> {
    // The generated DTO defaults absent fields, including both top-level arrays.
    if !value["nodes"].is_array() || !value["links"].is_array() {
        return Err("Missing pages or links in the network response.");
    }
    let net: KnowledgeNetwork =
        serde_json::from_value(value).map_err(|_| "Invalid knowledge network.")?;
    if net.nodes.iter().any(|n| !valid(&n.id)) {
        return Err("Invalid page identifier in the network.");
    }
    Ok(net)
}

fn layout_network(network: &KnowledgeNetwork, filter: Filter) -> Snapshot {
    layout::kl_graph_build_snapshot(
        network.clone(),
        filter,
        None,
        None,
        Viewport::default(),
        220,
    )
}

impl Graph {
    pub(in crate::shell) fn new(w: &mut Window, cx: &mut Cx) -> Self {
        let search = cx.new(|cx| InputState::new(w, cx).placeholder("Find a page…"));
        cx.observe(&search, |_, _, cx| cx.notify()).detach();
        Self {
            network: None,
            request_id: 0,
            layout_task: None,
            snapshot: Rc::new(layout::kl_graph_empty_snapshot()),
            filter: default_filter(),
            search,
            show_filters: true,
            viewport: Viewport::default(),
            bounds: Default::default(),
            hover: None,
            drag: None,
            animation: 0,
            connections: None,
            librarian: Default::default(),
            connection_id: 0,
        }
    }

    fn clear_motion(&mut self) {
        self.drag = None;
        self.hover = None;
        self.animation += 1;
    }

    fn rebuild(&mut self, cx: &mut Cx) {
        self.clear_motion();
        self.viewport = Viewport::default();
        self.snapshot = Rc::new(layout::kl_graph_empty_snapshot());
        self.layout_task = None;
        cx.notify();
        let Some(Ok(net)) = &self.network else { return };
        let net = Arc::clone(net);
        let filter = self.filter.clone();
        // Dropping the previous task also discards any stale result. Search and
        // hover only change painting, never restart the force simulation.
        let work = cx
            .background_executor()
            .spawn(async move { layout_network(&net, filter) });
        self.layout_task = Some(cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |ws, cx| {
                let g = &mut ws.knowledge.graph;
                g.snapshot = Rc::new(result);
                g.layout_task = None;
                cx.notify();
            });
        }));
    }

    fn focus_title(&self) -> Option<&str> {
        let id = self.filter.focus_page_id.as_ref()?;
        let net = self.network.as_ref()?.as_ref().ok()?;
        net.nodes
            .iter()
            .find(|n| n.id == *id)
            .map(|n| n.title.as_str())
    }

    fn focus(&mut self, id: String, cx: &mut Cx) {
        self.connections = None;
        self.filter.scope = Scope::Local;
        self.filter.focus_page_id = Some(id);
        self.filter.show_orphans = true;
        self.rebuild(cx);
    }
}

impl Workspace {
    pub(in crate::shell) fn refresh_graph(&mut self, w: &mut Window, cx: &mut Cx) {
        let g = &mut self.knowledge.graph;
        g.connections = None;
        g.filter.focus_page_id = self.knowledge.id.clone();
        if self.knowledge.page["audience"] == "agent" {
            g.filter.include_agent = true;
        }
        self.load_graph_network(w, cx);
    }

    fn load_graph_network(&mut self, w: &mut Window, cx: &mut Cx) {
        let g = &mut self.knowledge.graph;
        g.request_id += 1;
        let request_id = g.request_id;
        let agent = g.filter.include_agent;
        g.network = None;
        g.rebuild(cx);
        self.note_request(
            Method::GET,
            format!("/api/v1/knowledge/network?include_agent={agent}"),
            None,
            w,
            cx,
            move |ws, result, _, cx| {
                let g = &mut ws.knowledge.graph;
                if request_id != g.request_id {
                    return;
                }
                g.network = Some(result.and_then(decode_network).map(Arc::new));
                g.rebuild(cx);
                g.update_targets();
            },
        );
    }

    pub(in crate::shell) fn knowledge_graph(&self, cx: &mut Cx) -> Div {
        let g = &self.knowledge.graph;
        let connecting = g.connections.is_some();
        let mut bar = row()
            .flex_wrap()
            .px_3()
            .py_2()
            .flex_none()
            .child(choice("Graph", !connecting, cx, |ws, _, _| {
                ws.knowledge.graph.connections = None
            }))
            .child(choice("Connections", connecting, cx, |ws, w, cx| {
                if ws.knowledge.graph.connections.is_none() {
                    ws.show_connections(None, w, cx);
                }
            }))
            .child(div().flex_1());
        if !connecting {
            bar = bar.child(g.zoom_controls(cx));
        }
        bar = bar.child(
            tool("Refresh knowledge graph", Glyph::RefreshCw)
                .small()
                .on_click(cx.listener(|ws, _, w, cx| {
                    let connecting = ws.knowledge.graph.connections.is_some();
                    ws.load_graph_network(w, cx);
                    if connecting {
                        ws.show_connections(None, w, cx);
                    }
                })),
        );
        let mut root = div()
            .flex()
            .flex_col()
            .size_full()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .bg(rgb(SUNKEN))
            .text_color(rgb(TEXT))
            .text_size(px(12.))
            .child(bar);
        if let Some(c) = &g.connections {
            return root.child(c.view(self, cx)).child(c.footer());
        }
        let mut area = div().flex().flex_1().min_h_0().min_w_0();
        let content = match &g.network {
            Some(Err(e)) => message("Could not load graph", e).child(action(
                "graph-retry",
                "Retry",
                cx,
                Workspace::load_graph_network,
            )),
            None => message("Loading graph…", "Fetching pages and links."),
            _ if g.layout_task.is_some() => {
                message("Arranging pages…", "Calculating link distances.")
            }
            Some(Ok(net)) if net.nodes.is_empty() => message(
                "No pages to draw yet",
                "Pages and the links between them appear here as you write.",
            ),
            _ if g.snapshot.nodes.is_empty() => message(
                "No pages match these filters",
                "Try including orphans or changing the audience.",
            )
            .child(action(
                "graph-reset",
                "Reset filters",
                cx,
                Workspace::reset_graph_filters,
            )),
            _ => g.canvas_view(cx),
        };
        area = area.child(content);
        if g.show_filters {
            area = area.child(g.controls(cx));
        }
        let s = &g.snapshot;
        let status = if g.filter.include_agent {
            "Including agent knowledge"
        } else {
            "Graph of your knowledge"
        };
        root = root.child(area);
        root.child(footer(
            format!(
                "{} pages · {} links · {} unresolved",
                s.nodes.len(),
                s.total_link_count,
                s.unresolved_count
            ),
            status,
        ))
    }
}

fn row() -> Div {
    div().flex().min_w_0().items_center().gap_1()
}
fn stack() -> Div {
    div().flex().flex_col().min_w_0().gap_2()
}
fn card() -> Div {
    stack()
        .flex_none()
        .rounded(px(10.))
        .border_1()
        .border_color(rgb(hig::LINE))
        .bg(rgb(SURFACE))
        .p_3()
}
fn hint(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(12.))
        .text_color(rgb(MUTED))
        .child(text.into())
}
fn message(title: &'static str, body: &'static str) -> Div {
    stack()
        .flex_1()
        .items_center()
        .justify_center()
        .p_4()
        .child(Icon::new(Glyph::Share2).size(px(28.)).text_color(rgb(DIM)))
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(16.))
                .child(title),
        )
        .child(hint(body))
}
fn footer(left: impl Into<SharedString>, right: impl Into<SharedString>) -> Div {
    row()
        .flex_none()
        .justify_between()
        .bg(rgb(BG))
        .border_t_1()
        .border_color(rgb(BORDER))
        .px_3()
        .py_1()
        .child(hint(left).truncate())
        .child(hint(right).text_color(rgb(DIM)).truncate())
}
fn action(
    id: impl Into<SharedString>,
    text: impl Into<SharedString>,
    cx: &Cx,
    f: impl Fn(&mut Workspace, &mut Window, &mut Cx) + 'static,
) -> Button {
    let id: SharedString = id.into();
    Button::new(id)
        .small()
        .label(text)
        .on_click(cx.listener(move |ws, _, w, cx| {
            f(ws, w, cx);
            cx.notify();
        }))
}
fn choice(
    text: &'static str,
    active: bool,
    cx: &Cx,
    f: impl Fn(&mut Workspace, &mut Window, &mut Cx) + 'static,
) -> Button {
    let b = action(format!("graph-{text}"), text, cx, f);
    if active {
        b.text_color(rgb(ACCENT))
    } else {
        b.ghost()
    }
}
