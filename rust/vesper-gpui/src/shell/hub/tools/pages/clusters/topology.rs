//! Two projections of the same snapshot. Graph interactions never fetch or
//! execute anything on the runner.
use super::*;
use std::cell::{Cell, OnceCell};
use vesper_client_workbenches::engineering::clusters::{Ownership, ownership, placement};

#[derive(Clone, Debug, Default)]
pub(super) struct State {
    pub(super) placement: bool,
    expanded: BTreeSet<Resource>,
    reveal: Cell<bool>,
    modes: [OnceCell<FocusHandle>; 2],
    scroll: ScrollHandle,
    grid_scroll: ScrollHandle,
}

impl State {
    fn mode_focus(&self, placement: bool, cx: &App) -> &FocusHandle {
        self.modes[usize::from(placement)].get_or_init(|| cx.focus_handle())
    }
    pub(super) fn open(&mut self, placement: bool, w: &mut Window, cx: &mut App) {
        self.placement = placement;
        self.reveal.set(true);
        self.mode_focus(placement, cx).focus(w, cx);
    }
}

pub(super) fn open_button(id: Resource, cx: &Cx) -> Button {
    link("open-topology", "Open in Topology", cx, move |s, w, cx| {
        let pages = &mut s.hub.tools.pages;
        pages.section.insert(Clusters, TOPOLOGY);
        pages.clusters.topology.open(id.kind == Kind::Node, w, cx);
        pages.clusters.selected = Some(id.clone());
    })
    .icon(hig::icon(Glyph::Network, BLUE, 15.))
}

fn status(id: &Resource, v: &Value) -> (String, u32) {
    match id.kind {
        Kind::Deployment => {
            let (s, c, _) = dep_status(v);
            (s.into(), c)
        }
        Kind::ReplicaSet => (format!("Revision {}", or_dash(field(v, "revision"))), MUTED),
        Kind::Pod => {
            let (s, c, _) = pod_status(v);
            (s, c)
        }
        Kind::Service => (
            format!(
                "{} · pods {}",
                or_dash(field(v, "service_type")),
                n(v, "matching_pods")
            ),
            MUTED,
        ),
        Kind::Ingress => (
            format!(
                "{} · routes {}",
                or_dash(field(v, "ingress_class")),
                array(v, "routes").len()
            ),
            MUTED,
        ),
        Kind::Node if v["ready"] == true => ("✓ Ready".into(), GREEN),
        Kind::Node => ("✕ NotReady".into(), RED),
    }
}

fn tile(id: &Resource, v: &Value, selected: bool, cx: &Cx) -> Button {
    let (summary, color) = status(id, v);
    let mut header = row()
        .w_full()
        .justify_between()
        .child(meta(id.kind.label()));
    if matches!(id.kind, Kind::Deployment | Kind::ReplicaSet) {
        header = header.child(badge_pill(
            format!("{}/{}", n(v, "ready_replicas"), n(v, "desired_replicas")),
            color,
            0.14,
        ));
    }
    let title = format!(
        "{} · {} · {} · {summary}",
        id.kind.label(),
        id.namespace,
        id.name
    );
    let target = id.clone();
    let button = Button::new(SharedString::from(format!(
        "resource-{:?}/{}/{}",
        id.kind, id.namespace, id.name
    )))
    .ghost()
    .small()
    .p_0()
    .justify_start()
    .aria_selected(selected)
    .accessibility_label(title.clone())
    .tooltip(title)
    .child(
        stack()
            .w_full()
            .h_full()
            .justify_center()
            .px(px(10.))
            .rounded(px(8.))
            .bg(rgb(if selected { hig::SELECTED } else { SURFACE }))
            .border_1()
            .border_color(rgb(if selected { BLUE } else { BORDER }))
            .when(selected, |d| d.border_l_3())
            .hover(|d| d.bg(rgb(if selected { hig::SELECTED } else { hig::HOVER })))
            .child(header)
            .child(
                div()
                    .w_full()
                    .truncate()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(TEXT))
                    .child(id.name.clone()),
            )
            .child(meta(id.namespace.clone()).w_full().truncate())
            .child(
                div()
                    .w_full()
                    .truncate()
                    .text_xs()
                    .text_color(rgb(color))
                    .child(summary),
            ),
    )
    .on_click(cx.listener(move |s, _, _, cx| {
        s.hub.tools.pages.clusters.selected = Some(target.clone());
        cx.notify();
    }));
    #[cfg(all(test, feature = "snapshots"))]
    let button = {
        let name = format!("topology-{}-{}", id.namespace, id.name);
        button.debug_selector(move || name.clone())
    };
    button
}

impl Workspace {
    pub(super) fn cluster_topology(
        &self,
        snap: &Value,
        query: &str,
        scale: f32,
        cx: &Cx,
    ) -> (Div, Div) {
        let st = &self.hub.tools.pages.clusters;
        let state = &st.topology;
        let mut bar = row().tab_group().flex_wrap();
        for (to_grid, label) in [(false, "Ownership"), (true, "Placement")] {
            bar = bar.child(
                tab(label, label, state.placement == to_grid)
                    .track_focus(state.mode_focus(to_grid, cx))
                    .aria_selected(state.placement == to_grid)
                    .on_click(cx.listener(move |s, _, _, cx| {
                        let state = &mut s.hub.tools.pages.clusters.topology;
                        state.placement = to_grid;
                        state.reveal.set(true);
                        cx.notify();
                    })),
            );
        }
        let mut view = stack().gap_2().child(bar);
        if state.placement {
            return self.cluster_placement(view, snap, query, cx);
        }
        let graph = ownership(
            snap,
            &st.namespace,
            query,
            &state.expanded,
            st.selected.as_ref(),
        );
        if graph.items.is_empty() {
            return (
                view.child(meta(
                    "No workloads or routes to show. Clear the filter, check Placement or refresh.",
                )),
                self.cluster_inspector_shell("Topology", "No matches".into(), vec![], vec![]),
            );
        }
        let selected = graph
            .items
            .iter()
            .position(|(id, _)| Some(id) == st.selected.as_ref())
            .or_else(|| {
                graph
                    .items
                    .iter()
                    .position(|(id, _)| graph.expandable.contains(id))
            })
            .unwrap_or(0);
        let (id, v) = &graph.items[selected];
        let inspector = self.topology_inspector(id, v, cx);
        let mut actions = row().flex_wrap();
        if query.is_empty() && graph.expandable.contains(id) {
            let target = id.clone();
            let expanded = graph.expanded.contains(id);
            actions = actions.child(link(
                "toggle-replicas",
                if expanded {
                    "Collapse replicas"
                } else {
                    "Show replicas"
                },
                cx,
                move |s, _, _| {
                    let st = &mut s.hub.tools.pages.clusters;
                    st.selected = Some(target.clone());
                    if expanded {
                        st.topology.expanded.remove(&target);
                    } else {
                        st.topology.expanded.insert(target.clone());
                    }
                    st.topology.reveal.set(true);
                },
            ));
        }
        actions = actions.child(
            meta(if query.is_empty() {
                "Replicas · ready / desired"
            } else {
                "Matches and their owners"
            })
            .whitespace_normal(),
        );
        if !query.is_empty() || !state.expanded.is_empty() {
            actions = actions.child(link("reset-graph", "Reset view", cx, |s, w, cx| {
                let pages = &mut s.hub.tools.pages;
                pages.clusters.topology.expanded.clear();
                pages.clusters.selected = None;
                pages.clusters.topology.reveal.set(true);
                if let Some(input) = pages.filters.get(&Clusters) {
                    input.update(cx, |i, cx| i.set_value("", w, cx));
                }
            }));
        }
        view = view.child(actions);
        let frame = ownership_canvas(&graph, selected, state, scale, cx);
        // Direct links keep off-screen neighbours accessible without a trackpad.
        let mut links = stack().gap_1();
        for &(from, to) in &graph.edges {
            let (other, verb) = if to == selected {
                (
                    from,
                    if matches!(id.kind, Kind::Deployment | Kind::Service) {
                        "Routed from"
                    } else {
                        "Owned by"
                    },
                )
            } else if from == selected {
                (
                    to,
                    if matches!(id.kind, Kind::Ingress | Kind::Service) {
                        "Routes to"
                    } else {
                        "Owns"
                    },
                )
            } else {
                continue;
            };
            let target = graph.items[other].0.clone();
            let title = format!("{verb} {} · {}", target.kind.label(), target.name);
            links = links.child(
                side_item(("cluster-relation", other), title, false).on_click(cx.listener(
                    move |s, _, _, cx| {
                        let st = &mut s.hub.tools.pages.clusters;
                        st.selected = Some(target.clone());
                        st.topology.reveal.set(true);
                        cx.notify();
                    },
                )),
            );
        }
        (view.child(frame), inspector.child(links))
    }

    fn cluster_placement(&self, mut view: Div, snap: &Value, query: &str, cx: &Cx) -> (Div, Div) {
        let st = &self.hub.tools.pages.clusters;
        let state = &st.topology;
        let mut inspector =
            self.cluster_inspector_shell("Topology", "Select a resource".into(), vec![], vec![]);
        let groups = placement(snap, &st.namespace, query);
        if groups.is_empty() {
            return (
                view.child(meta(
                    "No nodes or pods to show. Clear the filter or refresh the snapshot.",
                )),
                inspector,
            );
        }
        let mut grid = Vec::new();
        for (i, group) in groups.into_iter().enumerate() {
            let mut panel = stack()
                .gap_2()
                .p_3()
                .rounded(px(10.))
                .bg(rgb(hig::SUNKEN))
                .border_1()
                .border_color(rgb(BORDER));
            let mut header = row().flex_wrap();
            let mut reveal = false;
            if let Some(node) = group.node {
                let id = Resource::new(Kind::Node, node);
                if st.selected.as_ref() == Some(&id) {
                    reveal = true;
                    inspector = self.topology_inspector(&id, node, cx);
                }
                let (summary, color) = status(&id, node);
                header = header
                    .child(
                        tab(("placement-node", i), id.name.clone(), reveal)
                            .max_w_full()
                            .tooltip(id.name.clone())
                            .on_click(cx.listener(move |s, _, _, cx| {
                                s.hub.tools.pages.clusters.selected = Some(id.clone());
                                cx.notify();
                            })),
                    )
                    .child(badge_pill(summary, color, 0.14))
                    .child(meta(format!(
                        "{} · {} · {}",
                        provider_meta(field(node, "provider")).0,
                        or_dash(field(node, "region")),
                        or_dash(field(node, "zone"))
                    )));
            } else if group.name.is_empty() {
                header = header.child(label("Unscheduled"));
            } else {
                header = header
                    .child(label(group.name.to_owned()))
                    .child(meta("Node details unavailable"));
            }
            panel = panel.child(header.child(meta(format!("Pods shown · {}", group.pods.len()))));
            let mut tiles = row().flex_wrap();
            for pod in group.pods {
                let id = Resource::new(Kind::Pod, pod);
                let selected = st.selected.as_ref() == Some(&id);
                if selected {
                    inspector = self.topology_inspector(&id, pod, cx);
                    reveal = true;
                }
                tiles = tiles.child(
                    tile(&id, pod, selected, cx)
                        .w(rems(12.5))
                        .max_w_full()
                        .h(rems(6.)),
                );
            }
            if reveal && state.reveal.replace(false) {
                state.grid_scroll.scroll_to_top_of_item(i);
            }
            grid.push(panel.child(tiles).flex_none());
        }
        view = view.child(
            stack()
                .gap_3()
                .id("cluster-grid")
                .max_h(rems(28.))
                .overflow_y_scroll()
                .track_scroll(&state.grid_scroll)
                .children(grid),
        );
        (view, inspector)
    }

    fn topology_inspector(&self, id: &Resource, v: &Value, cx: &Cx) -> Div {
        let (summary, _) = status(id, v);
        let mut fields = vec![];
        if !id.namespace.is_empty() {
            fields.push(("Namespace", id.namespace.clone()));
        }
        fields.push(("Status", summary));
        let field_value = |key| or_dash(field(v, key)).to_owned();
        let table = match id.kind {
            Kind::Deployment | Kind::ReplicaSet => {
                fields.push((
                    "Ready / desired",
                    format!("{} / {}", n(v, "ready_replicas"), n(v, "desired_replicas")),
                ));
                if id.kind == Kind::Deployment {
                    fields.push(("Strategy", field_value("strategy")));
                    Some(0)
                } else {
                    fields.push(("Owner", field_value("owner_name")));
                    None
                }
            }
            Kind::Pod => {
                fields.extend([
                    ("Node", field_value("node_name")),
                    ("Owner", field_value("owner_name")),
                    ("Restarts", n(v, "restarts").to_string()),
                    (
                        "Ready",
                        format!(
                            "{} / {}",
                            n(v, "ready_containers"),
                            n(v, "total_containers")
                        ),
                    ),
                ]);
                Some(1)
            }
            Kind::Node => {
                fields.extend([
                    ("Zone", field_value("zone")),
                    ("Instance", field_value("instance_type")),
                    ("Pod capacity", field_value("allocatable_pods")),
                ]);
                Some(2)
            }
            Kind::Service => {
                fields.push(("Ports", format_ports(v)));
                fields.push(("Targets", lines(v, "target_deployments").join(", ")));
                Some(3)
            }
            Kind::Ingress => {
                for route in array(v, "routes") {
                    fields.push((
                        "Backend",
                        format!(
                            "{}:{}",
                            or_dash(field(route, "service_name")),
                            or_dash(field(route, "service_port"))
                        ),
                    ));
                }
                None
            }
        };
        let target = id.clone();
        let matches = self
            .hub
            .tools
            .pages
            .filters
            .get(&Clusters)
            .is_none_or(|input| row_matches_query(v, input.read(cx).value().trim()));
        self.cluster_inspector_shell(id.kind.label(), id.name.clone(), fields, vec![])
            .when_some(table, |d, index| {
                d.child(link(
                    "topology-table",
                    if matches {
                        "Show in table"
                    } else {
                        "Clear filter and show in table"
                    },
                    cx,
                    move |s, w, cx| {
                        if !matches && let Some(input) = s.hub.tools.pages.filters.get(&Clusters) {
                            input.update(cx, |i, cx| i.set_value("", w, cx));
                        }
                        s.hub.tools.pages.section.insert(Clusters, index);
                        s.hub.tools.pages.clusters.selected = Some(target.clone());
                    },
                ))
            })
    }
}

fn ownership_canvas(
    graph: &Ownership<'_>,
    selected: usize,
    state: &State,
    scale: f32,
    cx: &Cx,
) -> Div {
    // Limit per-frame layout and painting for dense, many-to-many routes.
    if graph.items.len() > 250 || graph.edges.len() > 1000 {
        return meta(
            "Too many resources to draw together. Filter by name or namespace, or collapse replicas.",
        );
    }
    let width = 200. * scale;
    let height = 96. * scale;
    let Ok(layout) = graph.layout(width as f64, height as f64) else {
        return meta("Could not arrange this topology. Use the resource tables or refresh.");
    };
    let w = layout.width.unwrap_or_default() as f32 + 24.;
    let h = layout.height.unwrap_or_default() as f32 + 24.;
    let mut diagram = div().relative().flex_none().w(px(w)).h(px(h));
    let mut paths = Vec::new();
    for (edge, &(from, to)) in layout.edges.iter().zip(&graph.edges) {
        let route = matches!(graph.items[from].0.kind, Kind::Service | Kind::Ingress);
        for section in edge.sections.iter().flatten() {
            paths.push((
                section.start_point,
                section.end_point,
                route,
                from == selected || to == selected,
            ));
        }
    }
    diagram = diagram.child(
        gpui::canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                for (a, b, route, active) in paths {
                    let at = |x: f64, y: f64| {
                        bounds.origin + point(px(x as f32 + 12.), px(y as f32 + 12.))
                    };
                    let mut path = PathBuilder::stroke(px(if active { 2. } else { 1.5 }));
                    let mid = (a.x + b.x) * 0.5;
                    path.move_to(at(a.x, a.y));
                    path.cubic_bezier_to(at(b.x, b.y), at(mid, a.y), at(mid, b.y));
                    path.move_to(at(b.x - 6., b.y - 4.));
                    path.line_to(at(b.x, b.y));
                    path.line_to(at(b.x - 6., b.y + 4.));
                    if let Ok(path) = path.build() {
                        window.paint_path(
                            path,
                            rgb(if active {
                                BLUE
                            } else if route {
                                hig::SOFT
                            } else {
                                MUTED
                            }),
                        );
                    }
                }
            },
        )
        .absolute()
        .size_full(),
    );
    for (i, (node, (key, value))) in layout.children.iter().zip(&graph.items).enumerate() {
        let x = node.x.unwrap_or_default() as f32;
        let y = node.y.unwrap_or_default() as f32;
        if i == selected && state.reveal.replace(false) {
            state.scroll.set_offset(point(px(-x), px(-y)));
        }
        diagram = diagram.child(
            div()
                .absolute()
                .left(px(x + 12.))
                .top(px(y + 12.))
                .w(px(width))
                .h(px(height))
                .child(tile(key, value, i == selected, cx).size_full()),
        );
    }
    let frame = div()
        .id("ownership-canvas")
        .w_full()
        .h(px(h.min(410. * scale)))
        .flex_none()
        .bg(rgb(hig::SUNKEN))
        .rounded(px(10.))
        .border_1()
        .border_color(rgb(BORDER))
        .overflow_scroll()
        .track_scroll(&state.scroll)
        .child(diagram);
    div().child(frame)
}
