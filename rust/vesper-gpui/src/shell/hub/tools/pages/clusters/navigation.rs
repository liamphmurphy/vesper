//! Snapshot exploration and release management share one selected host and context.
use super::*;

const LINKS: [(usize, &str, Glyph); 7] = [
    (RELEASES, "Releases", Glyph::Rocket),
    (HISTORY, "Deploy history", Glyph::ClockFading),
    (0, "Deployments", Glyph::Boxes),
    (1, "Pods", Glyph::Box),
    (3, "Services & Ingress", Glyph::Waypoints),
    (2, "Nodes", Glyph::Server),
    (TOPOLOGY, "Topology", Glyph::Network),
];

fn context_label(name: &str) -> String {
    let display = name
        .strip_prefix("gke_")
        .and_then(|s| s.splitn(3, '_').nth(2))
        .unwrap_or(name);
    if display.chars().count() <= 26 {
        return display.to_owned();
    }
    format!(
        "{}…{}",
        display.chars().take(12).collect::<String>(),
        display
            .chars()
            .rev()
            .take(12)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<String>()
    )
}

fn health(snap: &Value) -> (&'static str, u32, Glyph) {
    let nodes = array(snap, "nodes");
    if nodes.iter().any(|n| n["ready"] != true)
        || array(snap, "pods")
            .iter()
            .any(|p| pod_status(p).2 < 2 && p["phase"] != "Succeeded")
        || array(snap, "deployments")
            .iter()
            .any(|d| n(d, "ready_replicas") < n(d, "desired_replicas"))
    {
        ("Needs attention", GOLD, Glyph::CircleAlert)
    } else if nodes.is_empty() || !array(snap, "warnings").is_empty() || snap["truncated"] == true {
        ("Partial snapshot", MUTED, Glyph::CircleAlert)
    } else {
        ("Healthy", GREEN, Glyph::CircleCheck)
    }
}

impl Workspace {
    pub(super) fn cluster_section(&mut self, index: usize, w: &mut Window, cx: &mut Cx) {
        let previous = self.section(Clusters);
        self.overlay_sidebar = false;
        self.close_cluster_dialog();
        self.hub.tools.pages.section.insert(Clusters, index);
        if index == TOPOLOGY && previous != TOPOLOGY {
            self.hub
                .tools
                .pages
                .clusters
                .topology
                .open(previous == 2, w, cx);
        } else if (index == RELEASES && previous != RELEASES)
            || (index == HISTORY && !matches!(previous, RELEASES | HISTORY))
        {
            self.reload_cluster_releases(w, cx);
        }
        cx.notify();
    }

    pub(in crate::shell::hub::tools::pages) fn clusters_side(&self, cx: &Cx) -> Div {
        let snap = &self.hub.data("Clusters")["snapshot"];
        let counts = [
            array(snap, "deployments").len(),
            array(snap, "pods").len(),
            array(snap, "nodes").len(),
            array(snap, "services").len() + array(snap, "ingresses").len(),
        ];
        let mut nav = stack().gap_1().child(sidebar_group("Manage"));
        for (idx, title, icon) in LINKS {
            if idx == 0 {
                nav = nav.child(sidebar_group("Explore cluster"))
            }
            let selected = self.section(Clusters) == idx;
            nav = nav.child(
                side_item_led(
                    ("cluster-section", idx),
                    title,
                    selected,
                    div()
                        .pl_2()
                        .child(hig::icon(icon, if selected { BLUE } else { MUTED }, 16.)),
                )
                .pl_1()
                .min_h(rems(2.2))
                .when(idx < 4 && snap.is_object(), |b| {
                    b.child(meta(counts[idx].to_string()))
                })
                .debug_selector(move || format!("hub-{title}"))
                .on_click(cx.listener(move |s, _, w, cx| s.cluster_section(idx, w, cx))),
            );
        }
        nav
    }

    pub(in crate::shell::hub) fn cluster_connection(&self, cx: &Cx) -> Div {
        let data = self.hub.data("Clusters");
        let host = match field(data, "runner_node_name") {
            "" => match field(data, "runner_node_id") {
                "" => "Choose host",
                id => id,
            },
            name => name,
        };
        stack()
            .flex_none()
            .gap_1()
            .mb_2()
            .child(sidebar_group("Connected via"))
            .child(
                side_item_led(
                    "cluster-host",
                    host.to_owned(),
                    false,
                    hig::icon(Glyph::Laptop, MUTED, 15.),
                )
                .child(hig::icon(Glyph::ChevronsUpDown, MUTED, 13.))
                .debug_selector(|| "cluster-host".into())
                .on_click(cx.listener(|s, _, _, cx| s.open_cluster_dialog(Dialog::Connection, cx))),
            )
    }

    pub(super) fn connection_picker(&self, cx: &Cx) -> Div {
        let data = self.hub.data("Clusters");
        let snap = &data["snapshot"];
        let mut list = stack().gap_1().child(section_title("Host"));
        let hosts = array(data, "capable_runner_nodes");
        if hosts.is_empty() {
            let message =
                "No connected hosts can read a cluster. Check the runner connection and kubectl.";
            list = list.child(meta(message).whitespace_normal());
        }
        for (i, host) in hosts.iter().enumerate() {
            let id = string(host, "node_id");
            let name = if field(host, "name").is_empty() {
                id.clone()
            } else {
                string(host, "name")
            };
            list = list.child(
                side_item_led(
                    ("cluster-runner", i),
                    name,
                    host["node_id"] == data["runner_node_id"],
                    div().pl_2().child(hig::icon(Glyph::Laptop, MUTED, 15.)),
                )
                .pl_1()
                .tooltip(format!(
                    "{id} · {} {}",
                    field(host, "os"),
                    field(host, "arch")
                ))
                .debug_selector(move || format!("cluster-runner-{i}"))
                .on_click(cx.listener(move |s, _, w, cx| {
                    s.change_cluster(id.clone(), String::new(), w, cx)
                })),
            );
        }
        list = list.child(section_title("Kubernetes context").mt_3());
        for (i, ctx) in array(snap, "contexts").iter().enumerate() {
            let name = string(ctx, "name");
            let node = string(data, "runner_node_id");
            let active = ctx["name"] == snap["active_context"];
            list = list.child(
                side_item_led(
                    ("cluster-ctx", i),
                    name.clone(),
                    active,
                    div().pl_2().child(hig::icon(
                        Glyph::ShipWheel,
                        if active { BLUE } else { MUTED },
                        16.,
                    )),
                )
                .pl_1()
                .tooltip(format!(
                    "{name} · {} · {}",
                    field(ctx, "provider_hint"),
                    or_dash(field(ctx, "auth_kind"))
                ))
                .debug_selector(move || format!("cluster-ctx-{i}"))
                .on_click(cx.listener(move |s, _, w, cx| {
                    s.change_cluster(node.clone(), name.clone(), w, cx)
                })),
            );
        }
        if hosts.is_empty() || !snap.is_object() {
            list = list.child(link(
                "default-cluster",
                "Use default host and context",
                cx,
                |s, w, cx| s.change_cluster(String::new(), String::new(), w, cx),
            ));
        }
        let info = "Credentials stay on the host. Kubernetes resources are read-only. Hosts can enable release changes separately.";
        list.child(rule().mt_3())
            .child(meta(info).whitespace_normal())
            .when(snap.is_object(), |d| {
                d.child(meta(cluster_meta_summary(snap)))
            })
            .child(
                link(
                    "docker-preview",
                    "Docker inspection preview",
                    cx,
                    |s, w, cx| s.cluster_section(DOCKER, w, cx),
                )
                .text_color(rgb(BLUE)),
            )
    }

    fn change_cluster(&mut self, node: String, context: String, w: &mut Window, cx: &mut Cx) {
        self.close_cluster_dialog();
        self.overlay_sidebar = false;
        let st = &mut self.hub.tools.pages.clusters;
        st.node_id = node;
        st.context = context;
        st.namespace.clear();
        st.selected = None;
        st.topology = Default::default();
        st.releases = Default::default();
        st.scroll = Default::default();
        st.tables = Default::default();
        self.hub.data.remove("Clusters");
        self.hub.data.remove("Helm review");
        self.hub.pending.remove("Helm review");
        self.init_cluster_search(w, cx);
        self.refresh_hub(w, cx);
        cx.notify();
    }

    pub(super) fn cluster_title(&self, cx: &Cx) -> Div {
        let name = LINKS
            .iter()
            .find(|(i, _, _)| *i == self.section(Clusters))
            .map_or("Docker", |(_, name, _)| *name);
        row()
            .gap_1()
            .child(title_text(name))
            .when(!self.side_slide.target(), |d| {
                d.child(
                    tool("Browse Clusters", hig::icon(Glyph::ChevronDown, MUTED, 15.))
                        .debug_selector(|| "cluster-browse".into())
                        .on_click(cx.listener(|s, _, w, cx| s.toggle_sidebar(w, cx))),
                )
            })
    }

    pub(in crate::shell::hub::tools::pages) fn cluster_screen(&self, width: f32, cx: &Cx) -> Div {
        let snap = &self.hub.data("Clusters")["snapshot"];
        let context = field(snap, "active_context");
        let location = ["zones", "regions"]
            .into_iter()
            .find_map(|k| snap[k][0].as_str())
            .unwrap_or("");
        let provider = if context.starts_with("gke_") {
            "GKE"
        } else {
            provider_meta(field(snap, "provider")).0
        };
        let place = if location.is_empty() {
            provider.to_owned()
        } else {
            format!("{provider}  ·  {location}")
        };
        let (word, color, icon) = health(snap);
        let scale = self.interface_scale.max(1.);
        let logical = width / scale;
        let menu = side_item_led(
            "cluster-context",
            if context.is_empty() {
                "Choose cluster".into()
            } else {
                context_label(context)
            },
            false,
            hig::icon(Glyph::ShipWheel, BLUE, 18.),
        )
        .w_auto()
        .max_w(relative(if logical < 500. { 0.62 } else { 0.4 }))
        .text_color(rgb(TEXT))
        .child(hig::icon(Glyph::ChevronDown, MUTED, 13.))
        .debug_selector(|| "cluster-context".into())
        .tooltip(context.to_owned())
        .on_click(cx.listener(|s, _, _, cx| s.open_cluster_dialog(Dialog::Connection, cx)));
        let bar = row()
            .w_full()
            .flex_none()
            .min_h(px(52.))
            .px_5()
            .py_1()
            .flex_wrap()
            .border_b_1()
            .border_color(rgb(hig::LINE))
            .when(logical >= 500., |d| {
                d.child(section_title("Clusters"))
                    .child(hig::icon(Glyph::ChevronRight, MUTED, 13.))
            })
            .child(menu)
            .when(logical > 720. && snap.is_object(), |d| d.child(meta(place)))
            .child(div().flex_1())
            .when(snap.is_object() && logical > 440., |d| {
                d.child(
                    row()
                        .gap_1()
                        .child(hig::icon(icon, color, 14.))
                        .child(meta(word).text_color(rgb(color))),
                )
            })
            .when(logical > 830., |d| {
                d.when_some(
                    field(snap, "collected_at").parse::<jiff::Timestamp>().ok(),
                    |d, t| {
                        d.child(
                            meta(format!("Updated {}", releases::age(t.as_second())))
                                .pl_3()
                                .ml_2()
                                .border_l_1()
                                .border_color(rgb(BORDER)),
                        )
                    },
                )
            })
            .child(self.tool_actions(Route::Page(Clusters), cx));
        let section = self.section(Clusters);
        let padding = if logical > 900. { 40. } else { 20. };
        stack().flex_1().size_full().child(bar).child(
            stack()
                .id(("cluster-page", section))
                .w_full()
                .flex_1()
                .overflow_y_scroll()
                .track_scroll(&self.hub.tools.pages.clusters.scroll[section])
                .items_center()
                .child(
                    stack()
                        .w_full()
                        .max_w(px(1184.))
                        .px(px(padding))
                        .py(px(if logical > 900. { 30. } else { 18. }))
                        .flex_none()
                        .child(self.clusters_page(width - 2. * padding, cx)),
                ),
        )
    }
}
