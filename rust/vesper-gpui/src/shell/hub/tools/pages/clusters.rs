//! Kubernetes cluster and runner inspector (`Destination::Clusters`).
//!
//! Renders the zero-secret `K8sSnapshotResponse` returned by
//! `GET /api/v1/k8s/snapshot`. All cluster metadata is untrusted external
//! output. Only the separate Releases review can approve a runner deployment.

use std::cmp::Ordering;
use std::collections::BTreeSet;

use super::*;
use vesper_client_workbenches::engineering::clusters::{
    Kind, Resource, matches_query as row_matches_query,
};
mod releases;
mod topology;
const TOPOLOGY: usize = 4;
const RELEASES: usize = 5;
const DOCKER: usize = 6;

#[derive(Debug, Clone)]
pub(in crate::shell) struct ClusterViewState {
    pub(super) node_id: String,
    pub(super) context: String,
    pub(super) namespace: String,
    selected: Option<Resource>,
    tables: [ScrollHandle; TOPOLOGY],
    topology: topology::State,
    chart_version: Option<Entity<InputState>>,
    deploy: releases::deployment::State,
    upgrade: releases::upgrade::State,
    pub(super) sort_col: &'static str,
    pub(super) sort_asc: bool,
}

impl Default for ClusterViewState {
    fn default() -> Self {
        Self {
            node_id: String::new(),
            context: String::new(),
            namespace: String::new(),
            selected: None,
            tables: Default::default(),
            topology: Default::default(),
            chart_version: None,
            deploy: Default::default(),
            upgrade: Default::default(),
            sort_col: "name",
            sort_asc: true,
        }
    }
}

impl ClusterViewState {
    pub(super) fn query_path(&self) -> String {
        let mut params = Vec::new();
        for (key, val) in [
            ("node_id", self.node_id.as_str()),
            ("context", self.context.as_str()),
            ("namespace", self.namespace.as_str()),
        ] {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                let enc: String =
                    url::form_urlencoded::byte_serialize(trimmed.as_bytes()).collect();
                params.push(format!("{key}={enc}"));
            }
        }
        if params.is_empty() {
            "k8s/snapshot".to_owned()
        } else {
            format!("k8s/snapshot?{}", params.join("&"))
        }
    }

    fn toggle_sort(&mut self, col: &'static str) {
        if self.sort_col == col {
            self.sort_asc = !self.sort_asc;
        } else {
            self.sort_col = col;
            self.sort_asc = true;
        }
    }
}

fn provider_meta(raw: &str) -> (&'static str, u32) {
    match raw.to_ascii_lowercase().as_str() {
        "gcp" | "gke" => ("GCP", GREEN),
        "aws" | "eks" => ("AWS", GOLD),
        "azure" | "aks" => ("Azure", BLUE),
        "digitalocean" => ("DO", BLUE),
        "hetzner" => ("Hetzner", RED),
        "linode" => ("Linode", GREEN),
        "orbstack" => ("OrbStack", BLUE),
        "local" | "kind" | "k3s" | "minikube" | "colima" => ("Local", BLUE),
        _ => ("Cluster", MUTED),
    }
}

fn short_ctx(name: &str) -> String {
    if name.len() <= 28 {
        return name.to_owned();
    }
    let parts: Vec<&str> = name.split('_').collect();
    if parts.len() >= 4 {
        let zone = parts[parts.len() - 2];
        let cluster = parts[parts.len() - 1];
        return format!("{}_{}…{}_{}", parts[0], "", zone, cluster);
    }
    let head: String = name.chars().take(12).collect();
    let tail: String = name
        .chars()
        .rev()
        .take(12)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    format!("{head}…{tail}")
}

fn or_dash(s: &str) -> &str {
    if s.is_empty() { "—" } else { s }
}

fn first_image(v: &Value) -> &str {
    v["images"]
        .as_array()
        .and_then(|arr| arr.first())
        .and_then(Value::as_str)
        .unwrap_or("—")
}

fn format_ports(v: &Value) -> String {
    let ports: Vec<String> = array(v, "ports")
        .iter()
        .map(|p| {
            let port = n(p, "port");
            let proto = or_dash(field(p, "protocol"));
            let target = field(p, "target_port");
            if target.is_empty() {
                format!("{port}/{proto}")
            } else {
                format!("{port}/{proto}→{target}")
            }
        })
        .collect();
    if ports.is_empty() {
        "—".into()
    } else {
        ports.join(", ")
    }
}

fn dep_status(v: &Value) -> (&'static str, u32, u8) {
    let desired = n(v, "desired_replicas");
    let ready = n(v, "ready_replicas");
    let avail = n(v, "available_replicas");
    if desired == 0 {
        ("○ Scaled to 0", MUTED, 2)
    } else if ready >= desired && avail >= desired {
        ("✓ Available", GREEN, 3)
    } else if ready == 0 {
        ("✕ Unavailable", RED, 0)
    } else {
        ("● Progressing", GOLD, 1)
    }
}

fn pod_status(v: &Value) -> (String, u32, u8) {
    let reason = field(v, "reason");
    if !reason.is_empty() {
        return (format!("✕ {reason}"), RED, 0);
    }
    let phase = field(v, "phase");
    if phase != "Running" {
        return (format!("● {}", or_dash(phase)), GOLD, 1);
    }
    let ready = n(v, "ready_containers");
    let total = n(v, "total_containers");
    if ready < total {
        return ("● NotReady".into(), GOLD, 1);
    }
    ("✓ Running".into(), GREEN, 2)
}

fn badge_pill(text: impl Into<SharedString>, color: u32, bg_alpha: f32) -> Div {
    div()
        .flex_none()
        .px(px(8.))
        .py(px(2.))
        .rounded_full()
        .bg(rgb(color).opacity(bg_alpha))
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(color))
        .child(text.into())
}

fn cmp_str(a: &str, b: &str) -> Ordering {
    a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase())
}

fn cmp_dir(ord: Ordering, asc: bool) -> Ordering {
    if asc { ord } else { ord.reverse() }
}

fn kpi_card(label: &'static str, value: String, sub: String, sub_color: u32) -> Div {
    div()
        .flex_1()
        .min_w(px(140.))
        .bg(rgb(SURFACE))
        .border_1()
        .border_color(rgb(hig::LINE))
        .rounded(px(8.))
        .px(px(10.))
        .py(px(8.))
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(meta(label))
        .child(
            row()
                .gap(px(8.))
                .items_baseline()
                .flex_wrap()
                .child(
                    div()
                        .text_size(px(18.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(TEXT))
                        .child(value),
                )
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(sub_color))
                        .child(sub),
                ),
        )
}

fn sort_header(
    id: &'static str,
    label: &'static str,
    col: &'static str,
    active_col: &'static str,
    asc: bool,
    cx: &Cx,
) -> Button {
    let text = if active_col == col {
        format!("{label} {}", if asc { "▲" } else { "▼" })
    } else {
        label.to_owned()
    };
    let btn = Button::new(id)
        .ghost()
        .xsmall()
        .label(text)
        .text_color(rgb(if active_col == col { TEXT } else { MUTED }))
        .on_click(cx.listener(move |s, _, _, cx| {
            s.hub.tools.pages.clusters.toggle_sort(col);
            cx.notify();
        }));
    #[cfg(feature = "snapshots")]
    let btn = btn.debug_selector(move || id.to_owned());
    btn
}

fn kv_cell(label: &'static str, val: String) -> Div {
    div()
        .flex_1()
        .min_w(rems(7.))
        .when(val.chars().count() > 14, |d| d.min_w_full())
        .flex()
        .flex_col()
        .gap(px(1.))
        .child(meta(label))
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(TEXT))
                .child(val),
        )
}

fn chain_card(role: &'static str, value: String) -> Div {
    div()
        .w_full()
        .bg(rgb(SURFACE))
        .border_1()
        .border_color(rgb(hig::LINE))
        .rounded(px(7.))
        .px(px(9.))
        .py(px(6.))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .text_xs()
        .child(
            div()
                .flex_none()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(BLUE))
                .child(role),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(rgb(TEXT))
                .child(value),
        )
}

fn table_row_shell(
    id: (&'static str, usize),
    selected: bool,
    resource: Resource,
    cx: &Cx,
    inner: Div,
) -> Stateful<Div> {
    let row_el = div()
        .id(id)
        .w_full()
        .px(px(10.))
        .py(px(8.))
        .border_b_1()
        .border_color(rgb(hig::LINE))
        .cursor_pointer()
        .bg(rgb(if selected { hig::SELECTED } else { SURFACE }))
        .when(selected, |d| d.border_l_3().border_color(rgb(BLUE)))
        .hover(|d| d.bg(rgb(if selected { hig::SELECTED } else { hig::HOVER })))
        .on_click(cx.listener(move |s, _, _, cx| {
            s.hub.tools.pages.clusters.selected = Some(resource.clone());
            cx.notify();
        }))
        .child(inner);
    #[cfg(feature = "snapshots")]
    let row_el = row_el.debug_selector(move || format!("{}-{}", id.0, id.1));
    row_el
}

fn discovered_namespaces(snap: &Value) -> Vec<String> {
    let mut set = BTreeSet::new();
    for key in [
        "deployments",
        "replica_sets",
        "pods",
        "services",
        "ingresses",
    ] {
        for item in array(snap, key) {
            let ns = field(item, "namespace");
            if !ns.is_empty() {
                set.insert(ns.to_owned());
            }
        }
    }
    set.into_iter().collect()
}

fn cluster_meta_summary(snap: &Value) -> String {
    let elapsed = n(snap, "elapsed_ms");
    let kb = serde_json::to_vec(snap)
        .map(|b| (b.len() as f64 / 1024.0).round() as usize)
        .unwrap_or(0);
    if kb > 0 && elapsed > 0 {
        format!("{kb} KB · {elapsed} ms")
    } else if elapsed > 0 {
        format!("{elapsed} ms")
    } else {
        "—".into()
    }
}

impl Workspace {
    pub(in crate::shell::hub) fn init_cluster_search(&mut self, w: &mut Window, cx: &mut Cx) {
        self.hub
            .tools
            .pages
            .clusters
            .deploy
            .image
            .get_or_insert_with(|| input("Use chart values", w, cx));
        self.hub
            .tools
            .pages
            .clusters
            .chart_version
            .get_or_insert_with(|| input("Latest stable", w, cx));
        self.hub
            .tools
            .pages
            .filters
            .entry(Clusters)
            .or_insert_with(|| search("Filter name, namespace, image, node…", w, cx));
    }

    pub(super) fn clusters_side(&self, cx: &Cx) -> Div {
        let data = self.hub.data("Clusters");
        let snap = &data["snapshot"];
        let active_ctx = if !self.hub.tools.pages.clusters.context.is_empty() {
            self.hub.tools.pages.clusters.context.as_str()
        } else {
            field(snap, "active_context")
        };
        let active_runner = if !self.hub.tools.pages.clusters.node_id.is_empty() {
            self.hub.tools.pages.clusters.node_id.as_str()
        } else {
            field(data, "runner_node_id")
        };

        let mut nav = stack().gap_1().child(sidebar_group("Kubeconfig Contexts"));
        let contexts = array(snap, "contexts");
        if contexts.is_empty() {
            nav = nav.child(
                div()
                    .px(px(10.))
                    .py(px(6.))
                    .child(meta("No contexts discovered yet.")),
            );
        } else {
            for (i, ctx_item) in contexts.iter().enumerate().take(60) {
                let ctx_name = string(ctx_item, "name");
                let provider = field(ctx_item, "provider_hint");
                let auth = or_dash(field(ctx_item, "auth_kind"));
                let (_, color) = provider_meta(provider);
                let is_active = ctx_name == active_ctx || (active_ctx.is_empty() && i == 0);
                let display = short_ctx(&ctx_name);
                nav = nav.child(
                    side_item_led(
                        ("cluster-ctx", i),
                        display,
                        is_active,
                        div().size(px(7.)).rounded_full().flex_none().bg(rgb(color)),
                    )
                    .tooltip(format!("{ctx_name} ({provider} · {auth})"))
                    .on_click(cx.listener(move |s, _, w, cx| {
                        let st = &mut s.hub.tools.pages.clusters;
                        st.context = ctx_name.clone();
                        st.namespace.clear();
                        st.selected = None;
                        st.topology = Default::default();
                        s.choose_tool(Route::Page(Clusters), w, cx);
                    })),
                );
            }
        }

        let runners = array(data, "capable_runner_nodes");
        if !runners.is_empty() {
            nav = nav.child(sidebar_group("Capable Runners"));
            for (i, r) in runners.iter().enumerate().take(20) {
                let rid = string(r, "node_id");
                let rname = if !field(r, "name").is_empty() {
                    field(r, "name")
                } else {
                    rid.as_str()
                };
                let is_active = rid == active_runner;
                nav = nav.child(
                    side_item(("cluster-runner", i), rname.to_owned(), is_active)
                        .icon(hig::icon(
                            Glyph::Cpu,
                            if is_active { BLUE } else { MUTED },
                            14.,
                        ))
                        .tooltip(format!(
                            "{} ({} · {})",
                            rid,
                            field(r, "os"),
                            field(r, "arch")
                        ))
                        .on_click(cx.listener(move |s, _, w, cx| {
                            let st = &mut s.hub.tools.pages.clusters;
                            st.node_id = rid.clone();
                            st.context.clear();
                            st.namespace.clear();
                            st.selected = None;
                            st.topology = Default::default();
                            s.choose_tool(Route::Page(Clusters), w, cx);
                        })),
                );
            }
        }

        nav.child(
            div()
                .mt_3()
                .mx_1()
                .px(px(9.))
                .py(px(8.))
                .rounded(px(8.))
                .bg(rgb(hig::CHROME))
                .border_1()
                .border_color(rgb(hig::LINE))
                .child(meta(
                    if self.section(Clusters) == RELEASES
                        && self.hub.data("Helm review")["runner_deployment_available"] == true
                    {
                        "Deploy with approval"
                    } else {
                        "● Read-only snapshot"
                    },
                ))
                .child(meta("Zero creds on Plane 1")),
        )
        .child(self.destination_links(Clusters, cx))
    }

    pub(super) fn clusters_page(&self, width: f32, cx: &Cx) -> Div {
        let data = self.hub.data("Clusters");
        let pending = self.hub.pending.contains_key("Clusters");
        let available = data["available"].as_bool();
        let snap = &data["snapshot"];
        let has_snap = snap.is_object();
        let st = &self.hub.tools.pages.clusters;
        let scale = (f32::from(gpui_component::Theme::global(cx).font_size) / 16.).max(1.);
        let compact = width.min(1080.) / scale < 760.;

        let (prov_label, prov_color) = provider_meta(field(snap, "provider"));
        let region_badge = snap["regions"]
            .as_array()
            .and_then(|a| a.first())
            .and_then(Value::as_str)
            .unwrap_or("—");
        let zone_badge = {
            let zones: Vec<&str> = snap["zones"]
                .as_array()
                .map(|a| a.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            if zones.is_empty() {
                "—".to_owned()
            } else {
                zones.join(", ")
            }
        };

        let mut page = stack().gap_3().w_full();

        // Header bar
        let mut title_group = row()
            .gap_2()
            .items_center()
            .flex_wrap()
            .child(hig::icon(Glyph::Network, BLUE, 19.))
            .child(section_title("Clusters"));
        if has_snap {
            title_group = title_group
                .child(badge_pill(prov_label, prov_color, 0.14))
                .child(badge_pill(region_badge.to_owned(), MUTED, 0.12))
                .child(badge_pill(zone_badge, MUTED, 0.12));
        }

        let mut header_right = row().gap_2().items_center().flex_wrap();
        if has_snap {
            header_right = header_right.child(badge_pill(cluster_meta_summary(snap), MUTED, 0.12));
        }
        header_right = header_right.child(self.tool_actions(Route::Page(Clusters), cx));

        page = page.child(
            div()
                .w_full()
                .bg(rgb(hig::CHROME))
                .border_1()
                .border_color(rgb(hig::LINE))
                .rounded(px(10.))
                .px(px(12.))
                .py(px(10.))
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .child(title_group)
                .child(header_right),
        );

        // Initial loading skeleton
        if pending && data.is_null() {
            let mut skel = stack()
                .gap_2()
                .p_4()
                .bg(rgb(SURFACE))
                .border_1()
                .border_color(rgb(BORDER))
                .rounded(px(8.));
            for i in 0usize..6 {
                skel = skel.child(
                    div()
                        .id(("cluster-skel", i))
                        .h(px(14.))
                        .w(relative(if i % 2 == 0 { 0.92 } else { 0.78 }))
                        .rounded(px(4.))
                        .bg(rgb(hig::RAISED)),
                );
            }
            return page.child(skel);
        }

        // No capable runner / kubectl missing
        if available == Some(false) {
            let reason = if !field(data, "reason").is_empty() {
                field(data, "reason")
            } else {
                "No connected runner node advertises job:k8s_snapshot."
            };
            return page
                .child(
                    div()
                        .w_full()
                        .bg(rgb(hig::NEGATIVE))
                        .border_1()
                        .border_color(rgb(RED).opacity(0.45))
                        .rounded(px(8.))
                        .px(px(12.))
                        .py(px(10.))
                        .text_sm()
                        .text_color(rgb(RED))
                        .child(format!("No capable runner: {reason}")),
                )
                .child(
                    div()
                        .w_full()
                        .bg(rgb(SURFACE))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .rounded(px(8.))
                        .p_6()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_1()
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(TEXT))
                                .child("Cluster snapshot unavailable"),
                        )
                        .child(meta(
                            "Verify kubectl is installed on the runner node’s login-shell PATH, or pick another runner in the sidebar, then refresh.",
                        )),
                );
        }

        // Load error before any snapshot arrived
        if !has_snap && self.hub.failed.contains(&"Clusters") {
            return page.child(
                div()
                    .w_full()
                    .bg(rgb(hig::NEGATIVE))
                    .border_1()
                    .border_color(rgb(RED).opacity(0.45))
                    .rounded(px(8.))
                    .p_5()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(RED))
                            .child("Could not load Kubernetes cluster snapshot"),
                    )
                    .child(meta(
                        "Check that the Vesper server is reachable and refresh to try again.",
                    )),
            );
        }

        // Empty kubeconfig state
        let contexts = array(snap, "contexts");
        let nodes = array(snap, "nodes");
        let deployments = array(snap, "deployments");
        let pods = array(snap, "pods");
        let services = array(snap, "services");
        let ingresses = array(snap, "ingresses");
        let replica_sets = array(snap, "replica_sets");
        let warnings: Vec<&str> = snap["warnings"]
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();

        if has_snap
            && contexts.is_empty()
            && nodes.is_empty()
            && deployments.is_empty()
            && pods.is_empty()
            && replica_sets.is_empty()
            && services.is_empty()
            && ingresses.is_empty()
        {
            return page.child(
                div()
                    .w_full()
                    .bg(rgb(SURFACE))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .rounded(px(8.))
                    .p_6()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(TEXT))
                            .child("No kubeconfig contexts found"),
                    )
                    .child(meta(
                        "Add a read-only context to ~/.kube/config on the runner node, then press Refresh.",
                    )),
            );
        }

        if !has_snap {
            return page.child(
                div()
                    .w_full()
                    .bg(rgb(SURFACE))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .rounded(px(8.))
                    .p_6()
                    .child(meta(
                        "Press Refresh to capture a read-only cluster snapshot.",
                    )),
            );
        }

        // RBAC / partial snapshot warnings
        for (i, w) in warnings.iter().enumerate() {
            page = page.child(
                div()
                    .id(("cluster-warn", i))
                    .w_full()
                    .bg(rgb(hig::CAUTION))
                    .border_1()
                    .border_color(rgb(GOLD).opacity(0.45))
                    .rounded(px(8.))
                    .px(px(12.))
                    .py(px(8.))
                    .text_xs()
                    .text_color(rgb(GOLD))
                    .child(format!("Partial snapshot: {w}")),
            );
        }

        if snap["truncated"] == true {
            page = page.child(meta(format!(
                "Partial snapshot · Showing {} of {} pods.",
                pods.len(),
                n(snap, "total_pods")
            )));
        }

        // KPI strip
        let ready_nodes = nodes.iter().filter(|nd| nd["ready"] == true).count();
        let rolling = deployments
            .iter()
            .filter(|d| n(d, "ready_replicas") < n(d, "desired_replicas"))
            .count();
        let pod_alerts = pods.iter().filter(|p| pod_status(p).2 < 2).count();
        let (node_val, node_sub, node_col) = if nodes.is_empty() && !warnings.is_empty() {
            ("—".into(), "RBAC restricted".into(), MUTED)
        } else if nodes.is_empty() {
            ("0 / 0".into(), "○ None".into(), MUTED)
        } else if ready_nodes == nodes.len() {
            (
                format!("{ready_nodes} / {}", nodes.len()),
                "✓ Ready".into(),
                GREEN,
            )
        } else {
            (
                format!("{ready_nodes} / {}", nodes.len()),
                "● Degraded".into(),
                GOLD,
            )
        };
        let kpis = row()
            .gap_2()
            .flex_wrap()
            .child(kpi_card("Nodes", node_val, node_sub, node_col))
            .child(kpi_card(
                "Deployments",
                deployments.len().to_string(),
                if rolling > 0 {
                    format!("● {rolling} rolling")
                } else {
                    "✓ Healthy".into()
                },
                if rolling > 0 { GOLD } else { GREEN },
            ))
            .child(kpi_card(
                "Pods",
                pods.len().to_string(),
                if pod_alerts > 0 {
                    format!("✕ {pod_alerts} alert")
                } else {
                    "✓ Running".into()
                },
                if pod_alerts > 0 { RED } else { GREEN },
            ))
            .child(kpi_card(
                "Services / Ingress",
                format!("{} / {}", services.len(), ingresses.len()),
                format!("{} active RS", replica_sets.len()),
                MUTED,
            ));

        // Resource tabs
        let active_tab = self.section(Clusters);
        let tab_specs = [
            ("Deployments", deployments.len().to_string()),
            ("Pods", pods.len().to_string()),
            ("Nodes", nodes.len().to_string()),
            (
                "Services & Ingress",
                (services.len() + ingresses.len()).to_string(),
            ),
            ("Topology", String::new()),
            ("Releases", String::new()),
            ("Docker", "P3".into()),
        ];
        let mut tabs_bar = row().gap_1().flex_wrap();
        for (i, (label, cnt)) in tab_specs.into_iter().enumerate() {
            tabs_bar = tabs_bar.child(
                tab(
                    ("cluster-tab", i),
                    if cnt.is_empty() {
                        label.to_owned()
                    } else {
                        format!("{label} ({cnt})")
                    },
                    active_tab == i,
                )
                .on_click(cx.listener(move |s, _, w, cx| {
                    s.hub.tools.pages.section.insert(Clusters, i);
                    if i == RELEASES {
                        s.review_release(None, w, cx);
                    }
                    if i == TOPOLOGY && active_tab != TOPOLOGY {
                        let st = &mut s.hub.tools.pages.clusters;
                        st.topology.open(active_tab == 2, w, cx);
                    }
                    cx.notify();
                })),
            );
        }

        if active_tab == RELEASES {
            return page.child(tabs_bar).child(self.releases_view(cx));
        }

        // Filter row (namespace chips + search input + sort label)
        let filter_entity = self.hub.tools.pages.filters.get(&Clusters);
        let query = filter_entity
            .map(|e| e.read(cx).value().trim().to_owned())
            .unwrap_or_default();
        let mut filter_bar = row().gap_2().items_center().flex_wrap();
        if active_tab != 2 && active_tab != DOCKER {
            let ns_list = discovered_namespaces(snap);
            filter_bar = filter_bar.child(
                tab("cluster-ns-all", "ns: All", st.namespace.is_empty()).on_click(cx.listener(
                    |s, _, w, cx| {
                        if !s.hub.tools.pages.clusters.namespace.is_empty() {
                            s.hub.tools.pages.clusters.namespace.clear();
                            s.choose_tool(Route::Page(Clusters), w, cx);
                        }
                    },
                )),
            );
            for (i, ns) in ns_list.into_iter().enumerate().take(6) {
                let is_sel = st.namespace == ns;
                filter_bar = filter_bar.child(tab(("cluster-ns", i), ns.clone(), is_sel).on_click(
                    cx.listener(move |s, _, w, cx| {
                        s.hub.tools.pages.clusters.namespace = ns.clone();
                        s.choose_tool(Route::Page(Clusters), w, cx);
                    }),
                ));
            }
        }
        filter_bar = filter_bar
            .when_some(filter_entity, |r, input| {
                r.child(
                    div().min_w(px(200.)).flex_1().child(
                        Input::new(input)
                            .aria_label("Filter cluster resources")
                            .small(),
                    ),
                )
            })
            .when(active_tab != TOPOLOGY && active_tab != DOCKER, |bar| {
                bar.child(meta(format!(
                    "Sorted by {} {}",
                    st.sort_col,
                    if st.sort_asc { "▲" } else { "▼" }
                )))
            });

        // Main table + selected inspector payload
        let (table_card, inspector) = match active_tab {
            1 => self.clusters_pods_table(pods, &query, st, cx),
            2 => self.clusters_nodes_table(nodes, &warnings, &query, st, cx),
            3 => self.clusters_routing_table(services, ingresses, &query, st, cx),
            TOPOLOGY => self.cluster_topology(snap, &query, scale, cx),
            DOCKER => (
                div()
                    .w_full()
                    .bg(rgb(SURFACE))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .rounded(px(8.))
                    .p_6()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(TEXT))
                            .child("Docker daemon inspection (Phase 3)"),
                    )
                    .child(meta(
                        "Phase 3 will add a read-only host Docker snapshot job resolving the active docker context (Colima / OrbStack / default).",
                    )),
                self.cluster_inspector_shell("Docker", "Phase 3 preview".to_owned(), vec![], vec![]),
            ),
            _ => self.clusters_deployments_table(deployments, replica_sets, services, ingresses, &query, st, cx),
        };

        // Keep the selected resource readable when returning from Topology
        // at large text sizes. Each table retains its own horizontal offset.
        let table_card = if let Some(scroll) = st.tables.get(active_tab) {
            div().w_full().child(
                div()
                    .id(("cluster-table", active_tab))
                    .w_full()
                    .overflow_x_scroll()
                    .track_scroll(scroll)
                    .child(table_card.min_w(rems(43.)).flex_none()),
            )
        } else {
            table_card
        };
        let left_col = stack()
            .flex_1()
            .min_w_0()
            .gap_2()
            .child(kpis)
            .child(tabs_bar)
            .child(filter_bar)
            .child(table_card);

        let workspace_layout = if compact {
            stack().gap_3().child(left_col).child(inspector)
        } else {
            row()
                .items_start()
                .gap_3()
                .child(left_col)
                .child(div().w(px(280.)).flex_none().child(inspector))
        };

        page.child(workspace_layout)
    }

    #[allow(clippy::too_many_arguments)]
    fn clusters_deployments_table(
        &self,
        deployments: &[Value],
        replica_sets: &[Value],
        services: &[Value],
        ingresses: &[Value],
        query: &str,
        st: &ClusterViewState,
        cx: &Cx,
    ) -> (Div, Div) {
        let mut rows: Vec<&Value> = deployments
            .iter()
            .filter(|d| row_matches_query(d, query))
            .collect();
        rows.sort_by(|a, b| {
            let ord = match st.sort_col {
                "ns" => cmp_str(field(a, "namespace"), field(b, "namespace")),
                "ready" => {
                    let fa = n(a, "ready_replicas") as f64 / n(a, "desired_replicas").max(1) as f64;
                    let fb = n(b, "ready_replicas") as f64 / n(b, "desired_replicas").max(1) as f64;
                    fa.partial_cmp(&fb).unwrap_or(Ordering::Equal)
                }
                "strategy" => cmp_str(field(a, "strategy"), field(b, "strategy")),
                "status" => dep_status(a).2.cmp(&dep_status(b).2),
                _ => cmp_str(field(a, "name"), field(b, "name")),
            };
            cmp_dir(ord, st.sort_asc)
        });

        let selected = rows
            .iter()
            .copied()
            .find(|d| st.selected.as_ref() == Some(&Resource::new(Kind::Deployment, d)))
            .or_else(|| rows.first().copied());

        let mut card = div()
            .w_full()
            .bg(rgb(SURFACE))
            .border_1()
            .border_color(rgb(BORDER))
            .rounded(px(8.))
            .overflow_hidden()
            .child(
                div()
                    .w_full()
                    .bg(rgb(hig::CHROME))
                    .border_b_1()
                    .border_color(rgb(hig::LINE))
                    .px(px(10.))
                    .py(px(6.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(sort_header(
                        "sort-dep-name",
                        "Name",
                        "name",
                        st.sort_col,
                        st.sort_asc,
                        cx,
                    )))
                    .child(div().w(rems(100. / 16.)).flex_none().child(sort_header(
                        "sort-dep-ns",
                        "Namespace",
                        "ns",
                        st.sort_col,
                        st.sort_asc,
                        cx,
                    )))
                    .child(div().w(rems(108. / 16.)).flex_none().child(sort_header(
                        "sort-dep-ready",
                        "Ready",
                        "ready",
                        st.sort_col,
                        st.sort_asc,
                        cx,
                    )))
                    .child(div().w(rems(96. / 16.)).flex_none().child(sort_header(
                        "sort-dep-strat",
                        "Strategy",
                        "strategy",
                        st.sort_col,
                        st.sort_asc,
                        cx,
                    )))
                    .child(div().w(rems(110. / 16.)).flex_none().child(sort_header(
                        "sort-dep-stat",
                        "Status",
                        "status",
                        st.sort_col,
                        st.sort_asc,
                        cx,
                    ))),
            );

        if rows.is_empty() {
            card = card.child(div().p_5().child(meta("No deployments match this filter.")));
        } else {
            for (i, d) in rows.iter().enumerate() {
                let name = string(d, "name");
                let ns = or_dash(field(d, "namespace"));
                let ready = n(d, "ready_replicas");
                let desired = n(d, "desired_replicas");
                let frac = ready as f32 / desired.max(1) as f32;
                let (st_label, st_col, _) = dep_status(d);
                let is_sel = selected.is_some_and(|sel| std::ptr::eq(sel, *d));
                card = card.child(table_row_shell(
                    ("dep-row", i),
                    is_sel,
                    Resource::new(Kind::Deployment, d),
                    cx,
                    row()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .truncate()
                                        .child(name),
                                )
                                .child(meta(first_image(d)).truncate()),
                        )
                        .child(
                            div()
                                .w(rems(100. / 16.))
                                .text_xs()
                                .truncate()
                                .child(ns.to_owned()),
                        )
                        .child(
                            row()
                                .w(rems(108. / 16.))
                                .gap_2()
                                .items_center()
                                .child(div().w(rems(48. / 16.)).child(hig::meter(frac, st_col)))
                                .child(div().text_xs().child(format!("{ready}/{desired}"))),
                        )
                        .child(
                            div()
                                .w(rems(96. / 16.))
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .truncate()
                                .child(or_dash(field(d, "strategy")).to_owned()),
                        )
                        .child(
                            div()
                                .w(rems(110. / 16.))
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(st_col))
                                .child(st_label),
                        ),
                ));
            }
        }
        card = card.child(
            div()
                .w_full()
                .bg(rgb(hig::CHROME))
                .px(px(10.))
                .py(px(6.))
                .child(meta(format!(
                    "Showing {} of {} deployments · read-only K8sClusterSnapshot",
                    rows.len(),
                    deployments.len()
                ))),
        );

        let insp = if let Some(d) = selected {
            let name = field(d, "name");
            let ns = field(d, "namespace");
            let rs_match = replica_sets
                .iter()
                .find(|rs| field(rs, "namespace") == ns && field(rs, "owner_name") == name)
                .map(|rs| {
                    format!(
                        "{} (rev {})",
                        field(rs, "name"),
                        or_dash(field(rs, "revision"))
                    )
                })
                .unwrap_or_else(|| "—".into());
            let svc_match = services.iter().find(|s| {
                field(s, "namespace") == ns
                    && array(s, "target_deployments")
                        .iter()
                        .any(|t| t.as_str() == Some(name))
            });
            let svc_label = svc_match
                .map(|s| format!("{} ({})", field(s, "name"), format_ports(s)))
                .unwrap_or_else(|| "—".into());
            let ing_label = svc_match
                .and_then(|s| {
                    let sname = field(s, "name");
                    ingresses.iter().find(|ing| {
                        field(ing, "namespace") == ns
                            && array(ing, "routes")
                                .iter()
                                .any(|rt| field(rt, "service_name") == sname)
                    })
                })
                .map(|ing| {
                    format!(
                        "{} ({})",
                        field(ing, "name"),
                        or_dash(field(ing, "ingress_class"))
                    )
                })
                .unwrap_or_else(|| "—".into());

            self.cluster_inspector_shell(
                "Deployment",
                or_dash(name).to_owned(),
                vec![
                    ("Namespace", or_dash(ns).to_owned()),
                    ("Strategy", or_dash(field(d, "strategy")).to_owned()),
                    (
                        "Ready",
                        format!("{}/{}", n(d, "ready_replicas"), n(d, "desired_replicas")),
                    ),
                    (
                        "Updated / Avail",
                        format!(
                            "{}/{}",
                            n(d, "updated_replicas"),
                            n(d, "available_replicas")
                        ),
                    ),
                ],
                vec![
                    ("Ingress", ing_label),
                    ("Service", svc_label),
                    ("ReplicaSet", rs_match),
                    ("Image", first_image(d).to_owned()),
                ],
            )
            .child(topology::open_button(
                Resource::new(Kind::Deployment, d),
                cx,
            ))
        } else {
            self.cluster_inspector_shell("Deployment", "None selected".into(), vec![], vec![])
        };

        (card, insp)
    }

    fn clusters_pods_table(
        &self,
        pods: &[Value],
        query: &str,
        st: &ClusterViewState,
        cx: &Cx,
    ) -> (Div, Div) {
        let mut rows: Vec<&Value> = pods
            .iter()
            .filter(|p| row_matches_query(p, query))
            .collect();
        rows.sort_by(|a, b| {
            let ord = match st.sort_col {
                "ns" => cmp_str(field(a, "namespace"), field(b, "namespace")),
                "node" => cmp_str(field(a, "node_name"), field(b, "node_name")),
                "restarts" => n(a, "restarts").cmp(&n(b, "restarts")),
                "status" => pod_status(a).2.cmp(&pod_status(b).2),
                _ => cmp_str(field(a, "name"), field(b, "name")),
            };
            cmp_dir(ord, st.sort_asc)
        });
        let selected = rows
            .iter()
            .copied()
            .find(|p| st.selected.as_ref() == Some(&Resource::new(Kind::Pod, p)))
            .or_else(|| rows.first().copied());

        let mut card = div()
            .w_full()
            .bg(rgb(SURFACE))
            .border_1()
            .border_color(rgb(BORDER))
            .rounded(px(8.))
            .overflow_hidden()
            .child(
                div()
                    .w_full()
                    .bg(rgb(hig::CHROME))
                    .border_b_1()
                    .border_color(rgb(hig::LINE))
                    .px(px(10.))
                    .py(px(6.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(sort_header(
                        "sort-pod-name",
                        "Pod / Deployment",
                        "name",
                        st.sort_col,
                        st.sort_asc,
                        cx,
                    )))
                    .child(div().w(rems(90. / 16.)).child(sort_header(
                        "sort-pod-ns",
                        "Namespace",
                        "ns",
                        st.sort_col,
                        st.sort_asc,
                        cx,
                    )))
                    .child(div().w(rems(120. / 16.)).child(sort_header(
                        "sort-pod-node",
                        "Node",
                        "node",
                        st.sort_col,
                        st.sort_asc,
                        cx,
                    )))
                    .child(div().w(rems(50. / 16.)).child(meta("Ready")))
                    .child(div().w(rems(72. / 16.)).child(sort_header(
                        "sort-pod-restarts",
                        "Restarts",
                        "restarts",
                        st.sort_col,
                        st.sort_asc,
                        cx,
                    )))
                    .child(div().w(rems(116. / 16.)).child(sort_header(
                        "sort-pod-stat",
                        "Status",
                        "status",
                        st.sort_col,
                        st.sort_asc,
                        cx,
                    ))),
            );

        if rows.is_empty() {
            card = card.child(div().p_5().child(meta("No pods match this filter.")));
        } else {
            for (i, p) in rows.iter().enumerate() {
                let name = string(p, "name");
                let (st_label, st_col, _) = pod_status(p);
                let is_sel = selected.is_some_and(|sel| std::ptr::eq(sel, *p));
                card = card.child(table_row_shell(
                    ("pod-row", i),
                    is_sel,
                    Resource::new(Kind::Pod, p),
                    cx,
                    row()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .truncate()
                                        .child(name),
                                )
                                .child(meta(or_dash(field(p, "deployment_name"))).truncate()),
                        )
                        .child(
                            div()
                                .w(rems(90. / 16.))
                                .text_xs()
                                .truncate()
                                .child(or_dash(field(p, "namespace")).to_owned()),
                        )
                        .child(
                            div()
                                .w(rems(120. / 16.))
                                .text_xs()
                                .truncate()
                                .child(or_dash(field(p, "node_name")).to_owned()),
                        )
                        .child(div().w(rems(50. / 16.)).text_xs().child(format!(
                            "{}/{}",
                            n(p, "ready_containers"),
                            n(p, "total_containers")
                        )))
                        .child(
                            div()
                                .w(rems(72. / 16.))
                                .text_xs()
                                .child(n(p, "restarts").to_string()),
                        )
                        .child(
                            div()
                                .w(rems(116. / 16.))
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(st_col))
                                .truncate()
                                .child(st_label),
                        ),
                ));
            }
        }
        card = card.child(
            div()
                .w_full()
                .bg(rgb(hig::CHROME))
                .px(px(10.))
                .py(px(6.))
                .child(meta(format!(
                    "Showing {} of {} pods · env vars & free-form container messages stripped on node",
                    rows.len(),
                    pods.len()
                ))),
        );

        let insp = if let Some(p) = selected {
            self.cluster_inspector_shell(
                "Pod",
                or_dash(field(p, "name")).to_owned(),
                vec![
                    ("Namespace", or_dash(field(p, "namespace")).to_owned()),
                    ("Phase", or_dash(field(p, "phase")).to_owned()),
                    (
                        "Ready",
                        format!("{}/{}", n(p, "ready_containers"), n(p, "total_containers")),
                    ),
                    ("Restarts", n(p, "restarts").to_string()),
                ],
                vec![
                    ("Node", or_dash(field(p, "node_name")).to_owned()),
                    (
                        "Deployment",
                        or_dash(field(p, "deployment_name")).to_owned(),
                    ),
                    (
                        "Owner",
                        format!(
                            "{} {}",
                            or_dash(field(p, "owner_kind")),
                            field(p, "owner_name")
                        ),
                    ),
                    ("Image", first_image(p).to_owned()),
                ],
            )
            .child(topology::open_button(Resource::new(Kind::Pod, p), cx))
        } else {
            self.cluster_inspector_shell("Pod", "None selected".into(), vec![], vec![])
        };

        (card, insp)
    }

    fn clusters_nodes_table(
        &self,
        nodes: &[Value],
        warnings: &[&str],
        query: &str,
        st: &ClusterViewState,
        cx: &Cx,
    ) -> (Div, Div) {
        if nodes.is_empty() && !warnings.is_empty() {
            return (
                div()
                    .w_full()
                    .bg(rgb(SURFACE))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .rounded(px(8.))
                    .p_6()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(TEXT))
                            .child("Nodes hidden by RBAC"),
                    )
                    .child(meta(
                        "This kubeconfig context cannot list cluster-scoped nodes. Switch context or request read-only node RBAC.",
                    )),
                self.cluster_inspector_shell("Node", "RBAC restricted".into(), vec![], vec![]),
            );
        }

        let mut rows: Vec<&Value> = nodes
            .iter()
            .filter(|nd| row_matches_query(nd, query))
            .collect();
        rows.sort_by(|a, b| {
            let ord = match st.sort_col {
                "region" => cmp_str(field(a, "region"), field(b, "region")),
                "type" => cmp_str(field(a, "instance_type"), field(b, "instance_type")),
                "status" => (a["ready"] == true).cmp(&(b["ready"] == true)),
                _ => cmp_str(field(a, "name"), field(b, "name")),
            };
            cmp_dir(ord, st.sort_asc)
        });
        let selected = rows
            .iter()
            .copied()
            .find(|nd| st.selected.as_ref() == Some(&Resource::new(Kind::Node, nd)))
            .or_else(|| rows.first().copied());

        let mut card = div()
            .w_full()
            .bg(rgb(SURFACE))
            .border_1()
            .border_color(rgb(BORDER))
            .rounded(px(8.))
            .overflow_hidden()
            .child(
                div()
                    .w_full()
                    .bg(rgb(hig::CHROME))
                    .border_b_1()
                    .border_color(rgb(hig::LINE))
                    .px(px(10.))
                    .py(px(6.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(sort_header(
                        "sort-node-name",
                        "Node",
                        "name",
                        st.sort_col,
                        st.sort_asc,
                        cx,
                    )))
                    .child(div().w(rems(72. / 16.)).child(meta("Provider")))
                    .child(div().w(rems(108. / 16.)).child(sort_header(
                        "sort-node-region",
                        "Region / Zone",
                        "region",
                        st.sort_col,
                        st.sort_asc,
                        cx,
                    )))
                    .child(div().w(rems(108. / 16.)).child(sort_header(
                        "sort-node-type",
                        "Instance / Arch",
                        "type",
                        st.sort_col,
                        st.sort_asc,
                        cx,
                    )))
                    .child(div().w(rems(104. / 16.)).child(meta("Allocatable")))
                    .child(div().w(rems(84. / 16.)).child(sort_header(
                        "sort-node-stat",
                        "Status",
                        "status",
                        st.sort_col,
                        st.sort_asc,
                        cx,
                    ))),
            );

        for (i, nd) in rows.iter().enumerate() {
            let name = string(nd, "name");
            let ready = nd["ready"] == true;
            let (p_label, p_col) = provider_meta(field(nd, "provider"));
            let is_sel = selected.is_some_and(|sel| std::ptr::eq(sel, *nd));
            card = card.child(table_row_shell(
                ("node-row", i),
                is_sel,
                Resource::new(Kind::Node, nd),
                cx,
                row()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .truncate()
                                    .child(name),
                            )
                            .child(meta(or_dash(field(nd, "kubelet_version"))).truncate()),
                    )
                    .child(
                        div()
                            .w(rems(72. / 16.))
                            .child(badge_pill(p_label, p_col, 0.14)),
                    )
                    .child(
                        div()
                            .w(rems(108. / 16.))
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_xs()
                                    .truncate()
                                    .child(or_dash(field(nd, "region")).to_owned()),
                            )
                            .child(meta(or_dash(field(nd, "zone"))).truncate()),
                    )
                    .child(
                        div()
                            .w(rems(108. / 16.))
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_xs()
                                    .truncate()
                                    .child(or_dash(field(nd, "instance_type")).to_owned()),
                            )
                            .child(meta(or_dash(field(nd, "arch"))).truncate()),
                    )
                    .child(
                        div()
                            .w(rems(104. / 16.))
                            .flex()
                            .flex_col()
                            .child(div().text_xs().truncate().child(format!(
                                "{} · {}",
                                or_dash(field(nd, "allocatable_cpu")),
                                or_dash(field(nd, "allocatable_memory"))
                            )))
                            .child(meta(format!(
                                "{} max pods",
                                or_dash(field(nd, "allocatable_pods"))
                            ))),
                    )
                    .child(
                        div()
                            .w(rems(84. / 16.))
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(if ready { GREEN } else { RED }))
                            .child(if ready { "✓ Ready" } else { "✕ NotReady" }),
                    ),
            ));
        }

        let insp = if let Some(nd) = selected {
            self.cluster_inspector_shell(
                "Node",
                or_dash(field(nd, "name")).to_owned(),
                vec![
                    ("Provider", or_dash(field(nd, "provider")).to_owned()),
                    ("Region", or_dash(field(nd, "region")).to_owned()),
                    ("Zone", or_dash(field(nd, "zone")).to_owned()),
                    ("Arch", or_dash(field(nd, "arch")).to_owned()),
                ],
                vec![
                    ("Kubelet", or_dash(field(nd, "kubelet_version")).to_owned()),
                    ("Instance", or_dash(field(nd, "instance_type")).to_owned()),
                    (
                        "CPU / Mem",
                        format!(
                            "{} · {}",
                            or_dash(field(nd, "allocatable_cpu")),
                            or_dash(field(nd, "allocatable_memory"))
                        ),
                    ),
                ],
            )
            .child(topology::open_button(Resource::new(Kind::Node, nd), cx))
        } else {
            self.cluster_inspector_shell("Node", "None selected".into(), vec![], vec![])
        };

        (card, insp)
    }

    fn clusters_routing_table(
        &self,
        services: &[Value],
        ingresses: &[Value],
        query: &str,
        st: &ClusterViewState,
        cx: &Cx,
    ) -> (Div, Div) {
        let svc_rows: Vec<&Value> = services
            .iter()
            .filter(|s| row_matches_query(s, query))
            .collect();
        let ing_rows: Vec<&Value> = ingresses
            .iter()
            .filter(|i| row_matches_query(i, query))
            .collect();
        let selected_svc = svc_rows
            .iter()
            .copied()
            .find(|s| st.selected.as_ref() == Some(&Resource::new(Kind::Service, s)))
            .or_else(|| svc_rows.first().copied());

        let mut card = div()
            .w_full()
            .bg(rgb(SURFACE))
            .border_1()
            .border_color(rgb(BORDER))
            .rounded(px(8.))
            .overflow_hidden()
            .child(
                div()
                    .w_full()
                    .bg(rgb(hig::SUNKEN))
                    .border_b_1()
                    .border_color(rgb(hig::LINE))
                    .px(px(10.))
                    .py(px(6.))
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(MUTED))
                    .child(format!("Services ({})", svc_rows.len())),
            );
        if svc_rows.is_empty() {
            card = card.child(div().p_4().child(meta("No services match this filter.")));
        } else {
            for (i, s) in svc_rows.iter().enumerate() {
                let name = string(s, "name");
                let targets: Vec<&str> = s["target_deployments"]
                    .as_array()
                    .map(|a| a.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();
                let target_txt = if targets.is_empty() {
                    "—".to_owned()
                } else {
                    targets.join(", ")
                };
                let is_sel = selected_svc.is_some_and(|sel| std::ptr::eq(sel, *s));
                card = card.child(table_row_shell(
                    ("svc-row", i),
                    is_sel,
                    Resource::new(Kind::Service, s),
                    cx,
                    row()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .truncate()
                                        .child(name),
                                )
                                .child(meta(format!(
                                    "{} · {}",
                                    or_dash(field(s, "namespace")),
                                    or_dash(field(s, "service_type"))
                                ))),
                        )
                        .child(
                            div()
                                .w(rems(108. / 16.))
                                .text_xs()
                                .truncate()
                                .child(or_dash(field(s, "cluster_ip")).to_owned()),
                        )
                        .child(
                            div()
                                .w(rems(120. / 16.))
                                .text_xs()
                                .truncate()
                                .child(format_ports(s)),
                        )
                        .child(
                            div()
                                .w(rems(120. / 16.))
                                .text_xs()
                                .truncate()
                                .child(format!("{target_txt} ({} pods)", n(s, "matching_pods"))),
                        ),
                ));
            }
        }
        card = card.child(
            div()
                .w_full()
                .bg(rgb(hig::SUNKEN))
                .border_b_1()
                .border_color(rgb(hig::LINE))
                .px(px(10.))
                .py(px(6.))
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(MUTED))
                .child(format!("Ingresses ({})", ing_rows.len())),
        );
        if ing_rows.is_empty() {
            card = card.child(div().p_4().child(meta("No ingresses in this snapshot.")));
        } else {
            for (i, ing) in ing_rows.iter().enumerate() {
                let first_rt = array(ing, "routes").first();
                let host = first_rt.map(|r| or_dash(field(r, "host"))).unwrap_or("—");
                let backend = first_rt
                    .map(|r| {
                        format!(
                            "{}:{}",
                            or_dash(field(r, "service_name")),
                            or_dash(field(r, "service_port"))
                        )
                    })
                    .unwrap_or_else(|| "—".into());
                card = card.child(
                    div()
                        .id(("ing-row", i))
                        .w_full()
                        .px(px(10.))
                        .py(px(8.))
                        .border_b_1()
                        .border_color(rgb(hig::LINE))
                        .child(
                            row()
                                .gap_2()
                                .items_center()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .truncate()
                                                .child(or_dash(field(ing, "name")).to_owned()),
                                        )
                                        .child(meta(format!(
                                            "{} · class {}",
                                            or_dash(field(ing, "namespace")),
                                            or_dash(field(ing, "ingress_class"))
                                        ))),
                                )
                                .child(
                                    div()
                                        .w(rems(160. / 16.))
                                        .text_xs()
                                        .truncate()
                                        .child(host.to_owned()),
                                )
                                .child(
                                    div()
                                        .w(rems(140. / 16.))
                                        .text_xs()
                                        .truncate()
                                        .child(backend),
                                ),
                        ),
                );
            }
        }

        let insp = if let Some(s) = selected_svc {
            let targets: Vec<&str> = s["target_deployments"]
                .as_array()
                .map(|a| a.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            self.cluster_inspector_shell(
                "Service",
                or_dash(field(s, "name")).to_owned(),
                vec![
                    ("Namespace", or_dash(field(s, "namespace")).to_owned()),
                    ("Type", or_dash(field(s, "service_type")).to_owned()),
                    ("ClusterIP", or_dash(field(s, "cluster_ip")).to_owned()),
                    ("Matching Pods", n(s, "matching_pods").to_string()),
                ],
                vec![
                    ("Ports", format_ports(s)),
                    (
                        "Targets",
                        if targets.is_empty() {
                            "—".into()
                        } else {
                            targets.join(", ")
                        },
                    ),
                ],
            )
            .child(topology::open_button(Resource::new(Kind::Service, s), cx))
        } else {
            self.cluster_inspector_shell("Routing", "None selected".into(), vec![], vec![])
        };

        (card, insp)
    }

    fn cluster_inspector_shell(
        &self,
        kind: &'static str,
        name: String,
        kv: Vec<(&'static str, String)>,
        chain: Vec<(&'static str, String)>,
    ) -> Div {
        let mut panel = div()
            .w_full()
            .bg(rgb(hig::CHROME))
            .border_1()
            .border_color(rgb(hig::LINE))
            .rounded(px(10.))
            .p_3()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                stack()
                    .gap(px(2.))
                    .child(meta(kind.to_ascii_uppercase()))
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(TEXT))
                            .child(name),
                    ),
            );

        if !kv.is_empty() {
            let mut grid = div()
                .w_full()
                .bg(rgb(SURFACE))
                .border_1()
                .border_color(rgb(hig::LINE))
                .rounded(px(8.))
                .p_2()
                .flex()
                .flex_wrap()
                .gap_2();
            for (k, v) in kv {
                grid = grid.child(kv_cell(k, v));
            }
            panel = panel.child(grid);
        }

        if !chain.is_empty() {
            let mut sec = stack()
                .gap_1()
                .pt_2()
                .border_t_1()
                .border_color(rgb(hig::LINE))
                .child(meta("Ownership & Routing"));
            for (role, val) in chain {
                sec = sec.child(chain_card(role, val));
            }
            panel = panel.child(sec);
        }

        panel
            .child(
                div()
                    .w_full()
                    .bg(rgb(hig::SUNKEN))
                    .border_1()
                    .border_color(rgb(hig::LINE))
                    .rounded(px(8.))
                    .p_2()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(TEXT))
                            .child("Read-only · Zero-secret boundary"),
                    )
                    .child(meta(
                        "Env vars, volumes, raw labels, and free-form container messages are stripped on the runner node.",
                    )),
            )
    }
}

#[cfg(feature = "snapshots")]
pub(super) fn sample_snapshot() -> Value {
    json!({
        "available": true,
        "runner_node_id": "local-app-host",
        "runner_node_name": "Liam's MacBook Pro",
        "capable_runner_nodes": [
            {"node_id": "local-app-host", "name": "Liam's MacBook Pro", "hostname": "macbook.local", "os": "macos", "arch": "arm64"},
            {"node_id": "homelab-nuc", "name": "homelab-nuc", "hostname": "nuc.local", "os": "linux", "arch": "amd64"}
        ],
        "tainted": true,
        "snapshot": {
            "contexts": [
                {"name": "gke_project_us-west1-a_vesper", "provider_hint": "gcp", "auth_kind": "exec", "is_current": true},
                {"name": "orbstack", "provider_hint": "orbstack", "auth_kind": "token", "is_current": false}
            ],
            "active_context": "gke_project_us-west1-a_vesper",
            "provider": "gcp",
            "regions": ["us-west1"],
            "zones": ["us-west1-a"],
            "collected_at": "2026-12-19T23:00:00Z",
            "elapsed_ms": 717,
            "nodes": [
                {"name": "gke-vesper-primary-pfzk", "provider": "gcp", "region": "us-west1", "zone": "us-west1-a", "instance_type": "e2-standard-2", "arch": "amd64", "kubelet_version": "v1.31.2-gke.100", "ready": true, "allocatable_cpu": "1930m", "allocatable_memory": "6Gi", "allocatable_pods": "110"}
            ],
            "deployments": [
                {"namespace": "vesper", "name": "vesper-api", "desired_replicas": 2, "ready_replicas": 1, "updated_replicas": 2, "available_replicas": 1, "strategy": "RollingUpdate", "images": ["ghcr.io/liamphmurphy/vesper:v0.9.8"]},
                {"namespace": "kube-system", "name": "kube-dns", "desired_replicas": 2, "ready_replicas": 2, "updated_replicas": 2, "available_replicas": 2, "strategy": "RollingUpdate", "images": ["registry.k8s.io/dns/k8s-dns-kube-dns"]}
            ],
            "replica_sets": [
                {"namespace": "vesper", "name": "vesper-api-7d9b", "owner_kind": "Deployment", "owner_name": "vesper-api", "revision": "4", "desired_replicas": 2, "ready_replicas": 1}
            ],
            "pods": [
                {"namespace": "vesper", "name": "vesper-api-7d9b-p1", "node_name": "gke-vesper-primary-pfzk", "owner_kind": "ReplicaSet", "owner_name": "vesper-api-7d9b", "deployment_name": "vesper-api", "phase": "Running", "ready_containers": 1, "total_containers": 1, "restarts": 0, "images": ["ghcr.io/liamphmurphy/vesper:v0.9.8"]},
                {"namespace": "vesper", "name": "vesper-api-7d9b-p2", "node_name": "gke-vesper-primary-pfzk", "owner_kind": "ReplicaSet", "owner_name": "vesper-api-7d9b", "deployment_name": "vesper-api", "phase": "Running", "ready_containers": 0, "total_containers": 1, "restarts": 3, "reason": "CrashLoopBackOff", "images": ["ghcr.io/liamphmurphy/vesper:v0.9.8"]}
            ],
            "services": [
                {"namespace": "vesper", "name": "vesper-svc", "service_type": "ClusterIP", "cluster_ip": "10.8.1.25", "ports": [{"protocol": "TCP", "port": 80, "target_port": "8000"}], "target_deployments": ["vesper-api"], "matching_pods": 2}
            ],
            "ingresses": [
                {"namespace": "vesper", "name": "vesper-ing", "ingress_class": "tailscale", "routes": [{"host": "vesper.tailnet.ts.net", "path": "/", "service_name": "vesper-svc", "service_port": "80"}]}
            ],
            "total_pods": 2,
            "truncated": false,
            "warnings": []
        }
    })
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn query_path_encodes_filters_and_omits_empty_fields() {
        let mut st = ClusterViewState::default();
        assert_eq!(st.query_path(), "k8s/snapshot");
        st.node_id = "host 1".into();
        st.context = "gke_proj_us-west1-a_vesper".into();
        st.namespace = "vesper".into();
        assert_eq!(
            st.query_path(),
            "k8s/snapshot?node_id=host+1&context=gke_proj_us-west1-a_vesper&namespace=vesper"
        );
    }
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn clusters_tables_topology_and_recovery_for_each_harness(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    for (index, harness) in crate::live::chat_catalog_fixture()
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
    {
        let i = index % 2;
        let requested = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let req_log = requested.clone();
        let mut view = None;
        let handle = cx.open_window(
            size(
                px(if i == 0 { 1280. } else { 760. }),
                px(if i == 0 { 825. } else { 1350. }),
            ),
            |w, cx| {
                let client = crate::live::documents_fixture_result(
                    cx,
                    move |method, path, body| {
                        if path.starts_with("/api/v1/k8s/control-plane-upgrades") {
                            req_log.borrow_mut().push(path.to_string());
                            let mut data=json!({"node_id":"local-app-host","context":"gke_project_us-west1-a_vesper","namespace":"vesper","release":"vesper","report":{"operations":[]}});
                            if path.ends_with("/prepare"){
                                assert_eq!(body["version"],"0.9.10");
                                assert_eq!(method,Method::POST);
                                data["report"]["plan"]=json!({"plan_id":"control","expires_at":jiff::Timestamp::now().as_second()+600,
                                    "previous_revision":2,"previous_version":"0.9.9","current_schema":288,"target_schema":289,
                                    "preview":{"version":"0.9.10","release":"vesper","changes":[]}});
                            }else if path.ends_with("/approve"){
                                assert_eq!(method,Method::POST);
                                assert_eq!(body,json!({"node_id":"local-app-host","context":"gke_project_us-west1-a_vesper","plan_id":"control","confirm_release":"vesper","acknowledge_downtime":true}));
                                return Err("Disconnected");
                            }else{
                                assert_eq!(method,Method::GET);
                                if req_log.borrow().iter().any(|p|p.ends_with("control-plane-upgrades/approve")){
                                    data["report"]["operations"]=json!([{"plan_id":"control","version":"0.9.10","stage":"succeeded"}]);
                                }
                            }
                            return Ok(data)
                        }
                        if path.starts_with("/api/v1/k8s/runner-deployments") {
                            req_log.borrow_mut().push(path.to_string());
                            let mut data = json!({
                                "node_id":"local-app-host", "context":"gke_project_us-west1-a_vesper",
                                "namespace":"vesper", "release":"vesper-runner", "report":{"operations":[]}
                            });
                            if path.ends_with("/prepare") {
                                assert_eq!(method, Method::POST);
                                assert_eq!(body["version"], "0.9.10");
                                assert_eq!(body["node_id"], "local-app-host");
                                assert_eq!(body["image_tag"], "v0.9.10");
                                data["report"]["plan"] = json!({
                                    "plan_id":"fixture", "previous_revision":2, "image_tag":"v0.9.10",
                                    "expires_at":jiff::Timestamp::now().as_second()+600,
                                    "preview":{"version":"0.9.10","release":"vesper-runner","changes":[]}
                                });
                            } else if path.ends_with("/approve") {
                                assert_eq!(method, Method::POST);
                                assert_eq!(body, json!({
                                    "node_id":"local-app-host", "context":"gke_project_us-west1-a_vesper",
                                    "confirm_release":"vesper-runner", "plan_id":"fixture"
                                }));
                                data["report"]["operations"] = json!([{"version":"0.9.10","stage":"upgrading"}]);
                            } else {
                                assert_eq!(method, Method::GET);
                                assert!(path.contains("node_id=local-app-host&context=gke_project_us-west1-a_vesper"));
                                if req_log.borrow().iter().any(|p| p.ends_with("/approve")) {
                                    data["report"]["operations"] = json!([{"version":"0.9.10","stage":"succeeded"}]);
                                }
                            }
                            return Ok(data);
                        }
                        if path.starts_with("/api/v1/k8s/snapshot") {
                            req_log.borrow_mut().push(path.to_string());
                            return Ok(sample_snapshot());
                        }
                        if path.starts_with("/api/v1/k8s/releases?") {
                            req_log.borrow_mut().push(path.to_string());
                            let mut data=json!({"node_id":"local-app-host","context":"gke_project_us-west1-a_vesper","namespace":"vesper","review":{"installed":[]}});
                            if req_log.borrow().iter().any(|p|p.ends_with("control-plane-upgrades/approve")){
                                data["control_plane_upgrade_available"]=json!(true);
                                data["review"]["installed"]=json!([{"release":"vesper","version":"0.9.10","revision":5,"status":"deployed"}]);
                            }else if path.contains("release=vesper&") && req_log.borrow().iter().any(|p|p.ends_with("runner-deployments/approve")){
                                data["control_plane_upgrade_available"]=json!(true);
                                data["review"]["preview"]=json!({"release":"vesper","version":"0.9.10","changes":[]});
                            }else if req_log.borrow().iter().any(|p|p.ends_with("/approve")){
                                data["runner_deployment_available"]=json!(true);
                                data["review"]["installed"]=json!([{"release":"vesper-runner","version":"0.9.10","revision":3,"status":"deployed"}]);
                            } else if path.contains("release=vesper-runner")
                                && req_log.borrow().iter().filter(|p| p.contains("release=vesper-runner")).count() > 1
                            {
                                data["runner_deployment_available"]=json!(true);
                                data["review"]["preview"]=json!({"release":"vesper-runner","version":"0.9.10","changes":[]});
                            }else if path.contains("release=vesper-runner"){
                                data["review"]=Value::Null;
                                data["reason"]=json!("Cannot fetch the chart.");
                            } else if path.contains("release=vesper") {
                                // An older host lacks readiness. The next review returns partial evidence.
                                if req_log.borrow().iter().filter(|p| p.contains("release=vesper&")).count() > 1 {
                                    data["review"]["readiness"] = json!({
                                        "checked_at": 1, "deployment":"passed", "permissions":"unknown",
                                        "migration":"init_container","target_schema":289,
                                        "storage":"passed","backup":"failed",
                                        "chart_signature":"unknown","image_signature":"unknown"
                                    });
                                }
                                data["review"]["preview"]=json!({"release":"vesper","version":"0.9.10","changes":[{"action":"change","kind":"Deployment","name":"vesper"}]});
                            }
                            return Ok(data);
                        }
                        Ok(json!({"chats":[],"messages":[],"has_more":false}))
                    },
                    |_| vec![],
                );
                let ws = cx.new(|cx| Workspace::new(w, cx));
                ws.update(cx, |s, cx| {
                    s.client = Some(client);
                    s.pages[0].options.harness = Some(string(harness, "harness"));
                    s.change_appearance(
                        if i == 0 {
                            json!({"appearance":{"mode":"dark","textSize":"default"}})
                        } else {
                            json!({"appearance":{"mode":"light","textSize":"xxxlarge"}})
                        },
                        w,
                        cx,
                    );
                    if i == 1 {
                        s.hub.appearance.contrast = true;
                    }
                    s.hub.appearance.still = true;
                    s.open_page(Clusters, "", w, cx);
                });
                view = Some(ws.clone());
                gpui_component::Root::new(ws, w, cx)
            },
        );
        let ws = view.unwrap();
        let mut ui = gpui::VisualTestContext::from_window(handle.into(), cx);
        ui.run_until_parked();

        // Click sorting, row selection, tabs, and sidebar context switcher
        let click = |ui: &mut gpui::VisualTestContext, name: &'static str| {
            let pos = ui
                .debug_bounds(name)
                .unwrap_or_else(|| panic!("missing {name} (mode {i})"))
                .center();
            ui.simulate_click(pos, Default::default());
            ui.run_until_parked();
        };

        ui.update(|w, cx| {
            ws.update(cx, |s, cx| {
                assert_eq!(s.hub.data("Clusters")["available"], true);
                s.hub.tools.pages.filters[&Clusters]
                    .update(cx, |inp, cx| inp.set_value("vesper-api", w, cx));
                cx.notify();
            });
        });
        ui.run_until_parked();

        // Clear filter, click Deployment sort column twice, then switch to Pods & context
        ui.update(|w, cx| {
            ws.update(cx, |s, cx| {
                s.hub.tools.pages.filters[&Clusters].update(cx, |inp, cx| inp.set_value("", w, cx));
                cx.notify();
            });
        });
        ui.run_until_parked();

        let scroll = ui.read(|cx| ws.read(cx).hub.tools.pages.clusters.tables[0].clone());
        ui.update(|w, _| {
            scroll.set_offset(point(-scroll.max_offset().x, px(0.)));
            w.refresh();
        });
        ui.run_until_parked();
        click(&mut ui, "sort-dep-stat");
        ui.read(|cx| {
            let st = &ws.read(cx).hub.tools.pages.clusters;
            assert_eq!(st.sort_col, "status");
            assert!(st.sort_asc);
        });

        click(&mut ui, "sort-dep-stat");
        ui.read(|cx| {
            let st = &ws.read(cx).hub.tools.pages.clusters;
            assert_eq!(st.sort_col, "status");
            assert!(!st.sort_asc);
        });

        ui.update(|w, _| {
            scroll.set_offset(point(-scroll.max_offset().x / 2., px(0.)));
            w.refresh();
        });
        ui.run_until_parked();
        click(&mut ui, "dep-row-1");
        ui.read(|cx| {
            assert!(ws.read(cx).hub.tools.pages.clusters.selected.is_some());
        });

        let requests_before = requested.borrow().len();
        if i == 0 {
            click(&mut ui, "hub-Open in Topology");
        } else {
            click(&mut ui, "hub-Topology");
        }
        let pod = "topology-vesper-vesper-api-7d9b-p2";
        assert!(ui.debug_bounds(pod).is_none());
        click(&mut ui, "hub-Show replicas");
        assert!(ui.debug_bounds(pod).is_some());
        click(&mut ui, "hub-Collapse replicas");
        assert!(ui.debug_bounds(pod).is_none());
        // Opening the graph focuses Ownership. Tab to Placement and activate it.
        ui.update(|w, cx| {
            w.focus_next(cx);
            w.draw(cx).clear(cx);
        });
        let keystroke = Keystroke::parse("enter").unwrap();
        ui.simulate_event(KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        ui.simulate_event(KeyUpEvent { keystroke });
        ui.run_until_parked();
        ui.read(|cx| assert!(ws.read(cx).hub.tools.pages.clusters.topology.placement));
        // Auto-framing uses the measured viewport on the next draw. Settle
        // that frame before using the tile bounds for the next mouse event.
        let settle = |ui: &mut gpui::VisualTestContext| {
            ui.update(|w, cx| {
                w.refresh();
                w.draw(cx).clear(cx);
            });
            ui.run_until_parked();
        };
        settle(&mut ui);
        if i == 0 {
            click(&mut ui, pod);
            click(&mut ui, "hub-Show in table");
            ui.read(|cx| {
                let s = ws.read(cx);
                assert_eq!(s.section(Clusters), 1);
                assert_eq!(
                    s.hub.tools.pages.clusters.selected.as_ref().unwrap().name,
                    "vesper-api-7d9b-p2"
                );
            });
            click(&mut ui, "hub-Open in Topology");
            assert!(ui.debug_bounds(pod).is_some());
        }
        let inline = ui.debug_bounds("topology-surface").unwrap();
        click(&mut ui, "hub-Enlarge");
        settle(&mut ui);
        let enlarged = ui.debug_bounds("topology-surface").unwrap();
        assert!(
            enlarged.size.height > inline.size.height,
            "{enlarged:?} {inline:?}"
        );
        click(&mut ui, "hub-Fit");
        settle(&mut ui);
        let before = ui.debug_bounds(pod).unwrap();
        let start = enlarged.center();
        let delta = point(px(40.), px(24.));
        ui.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        ui.simulate_mouse_move(start + delta, MouseButton::Left, Modifiers::default());
        ui.simulate_mouse_up(start + delta, MouseButton::Left, Modifiers::default());
        ui.run_until_parked();
        let moved = ui.debug_bounds(pod).unwrap();
        assert!(
            (moved.origin.x - before.origin.x - delta.x).abs() <= px(1.),
            "{before:?} {moved:?}"
        );
        assert!((moved.origin.y - before.origin.y - delta.y).abs() <= px(1.));
        click(&mut ui, "hub-+");
        assert!(ui.debug_bounds(pod).unwrap().size.width > before.size.width);
        click(&mut ui, "hub-Ownership");
        assert!(ui.debug_bounds("card-overlay").is_some());
        click(&mut ui, "hub-Fit");
        ui.simulate_keystrokes("escape");
        ui.run_until_parked();
        assert!(ui.debug_bounds("card-overlay").is_none());
        ui.update(|w, cx| {
            let filter = ws.read(cx).hub.tools.pages.filters[&Clusters].clone();
            filter.update(cx, |input, cx| input.set_value("crashloop", w, cx));
        });
        ui.run_until_parked();
        assert!(ui.debug_bounds(pod).is_some());
        assert!(
            ui.debug_bounds("topology-vesper-vesper-api-7d9b-p1")
                .is_none()
        );
        click(&mut ui, "hub-Reset view");
        assert!(ui.debug_bounds(pod).is_none());
        assert_eq!(
            requested.borrow().len(),
            requests_before,
            "Topology must reuse the snapshot"
        );

        click(&mut ui, "hub-Releases");
        assert!(requested.borrow().last().unwrap().ends_with(
            "k8s/releases?node_id=local-app-host&context=gke_project_us-west1-a_vesper"
        ));
        ui.update(|w, cx| {
            let version = ws
                .read(cx)
                .hub
                .tools
                .pages
                .clusters
                .chart_version
                .clone()
                .unwrap();
            version.update(cx, |v, cx| v.set_value("0.9.10", w, cx));
        });
        click(&mut ui, "hub-Preview control plane");
        assert!(
            requested
                .borrow()
                .last()
                .unwrap()
                .ends_with("&release=vesper&version=0.9.10")
        );
        ui.read(|cx| {
            assert_eq!(
                ws.read(cx).hub.data("Helm review")["review"]["preview"]["version"],
                "0.9.10"
            )
        });
        assert!(ui.debug_bounds("hub-Review deployment").is_none());
        assert!(ui.debug_bounds("hub-Check again").is_some());
        // Rechecking a preview must stay on the version being reviewed.
        ui.update(|w, cx| {
            let input = ws
                .read(cx)
                .hub
                .tools
                .pages
                .clusters
                .chart_version
                .clone()
                .unwrap();
            input.update(cx, |v, cx| v.set_value("0.9.11", w, cx));
        });
        ui.run_until_parked();
        click(&mut ui, "hub-Check again");
        assert_eq!(
            requested
                .borrow()
                .iter()
                .filter(|p| p.contains("release=vesper&"))
                .count(),
            2,
            "width mode {i}"
        );
        assert!(
            requested
                .borrow()
                .last()
                .unwrap()
                .ends_with("&release=vesper&version=0.9.10")
        );
        ui.read(|cx| {
            assert_eq!(
                ws.read(cx).hub.data("Helm review")["review"]["readiness"]["backup"],
                "failed"
            )
        });
        assert!(ui.debug_bounds("hub-Review deployment").is_none());
        ui.update(|w, cx| {
            let input = ws
                .read(cx)
                .hub
                .tools
                .pages
                .clusters
                .chart_version
                .clone()
                .unwrap();
            assert_eq!(input.read(cx).value().to_string(), "0.9.11");
            input.update(cx, |v, cx| v.set_value("0.9.10", w, cx));
        });
        ui.run_until_parked();
        click(&mut ui, "hub-Back to releases");
        click(&mut ui, "hub-Preview runner");
        assert!(ui.debug_bounds("hub-Preview control plane").is_none());
        click(&mut ui, "hub-Reload releases");
        assert!(ui.debug_bounds("hub-Preview control plane").is_some());
        click(&mut ui, "hub-Preview runner");
        ui.update(|w, cx| {
            let tag = ws
                .read(cx)
                .hub
                .tools
                .pages
                .clusters
                .deploy
                .image
                .clone()
                .unwrap();
            tag.update(cx, |v, cx| v.set_value("v0.9.10", w, cx));
        });
        ui.run_until_parked();
        click(&mut ui, "hub-Review deployment");
        assert!(
            ui.debug_bounds("hub-Deploy vesper-runner once").is_some(),
            "mode {i} {:?} {:?}",
            ui.debug_bounds("hub-Review deployment"),
            requested.borrow()
        );
        let click_decision = |ui: &mut gpui::VisualTestContext, selector: &'static str| {
            // The consequence text wraps at 175%. Scroll to the decision
            // instead of dispatching an off-window mouse event.
            let pos = ui.debug_bounds(selector).unwrap().center();
            let height = px(if i == 0 { 825. } else { 1350. });
            if pos.y > height - px(40.) {
                ui.simulate_event(ScrollEvent {
                    position: point(pos.x, height - px(110.)),
                    delta: ScrollDelta::Pixels(point(px(0.), height - pos.y - px(90.))),
                    ..Default::default()
                });
                ui.run_until_parked();
            }
            assert!(
                ui.debug_bounds(selector).unwrap().center().y < height,
                "mode {i} {:?}",
                ui.debug_bounds(selector)
            );
            click(ui, selector);
        };
        click_decision(&mut ui, "hub-Cancel");
        assert!(ui.debug_bounds("hub-Deploy vesper-runner once").is_none());
        assert!(!requested.borrow().iter().any(|p| p.ends_with("/approve")));
        click(&mut ui, "hub-Review deployment");
        click_decision(&mut ui, "hub-Deploy vesper-runner once");
        assert!(ui.debug_bounds("hub-Deploy vesper-runner once").is_none());
        assert!(ui.debug_bounds("hub-Review deployment").is_none());
        click_decision(&mut ui, "hub-Check history");
        assert!(ui.debug_bounds("hub-Review deployment").is_none());
        ui.read(|cx| {
            assert_eq!(
                ws.read(cx).hub.data("Helm review")["review"]["installed"][0]["revision"],
                3
            )
        });
        assert_eq!(
            requested
                .borrow()
                .iter()
                .filter(|p| p.ends_with("/approve"))
                .count(),
            1
        );

        click_decision(&mut ui, "hub-Preview control plane");
        click(&mut ui, "hub-Review upgrade");
        click_decision(&mut ui, "hub-Cancel upgrade");
        assert!(ui.debug_bounds("hub-Upgrade vesper once").is_none());
        click(&mut ui, "hub-Review upgrade");
        click_decision(&mut ui, "hub-Upgrade vesper once");
        assert!(ui.debug_bounds("hub-Upgrade vesper once").is_none());
        assert!(ui.debug_bounds("hub-Review upgrade").is_none());
        ui.cx
            .executor()
            .advance_clock(std::time::Duration::from_secs(6));
        ui.run_until_parked();
        ui.read(|cx| {
            assert_eq!(
                ws.read(cx).hub.data("Helm review")["review"]["installed"][0]["revision"],
                5
            )
        });
        assert_eq!(
            requested
                .borrow()
                .iter()
                .filter(|p| p.ends_with("control-plane-upgrades/approve"))
                .count(),
            1
        );

        ui.update(|w, cx| {
            ws.update(cx, |s, cx| {
                s.hub.tools.pages.section.insert(Clusters, 1);
                s.hub.tools.pages.clusters.context = "orbstack".into();
                s.hub.tools.pages.clusters.node_id = "homelab-nuc".into();
                s.choose_tool(Route::Page(Clusters), w, cx);
            });
        });
        ui.run_until_parked();
        assert!(
            requested
                .borrow()
                .iter()
                .any(|p| p.contains("node_id=homelab-nuc") && p.contains("context=orbstack")),
            "expected reload with node_id & context, got {:?}",
            requested.borrow()
        );

        ui.update(|_, cx| {
            ws.update(cx, |s, cx| {
                let mut warn_snap = sample_snapshot();
                warn_snap["snapshot"]["warnings"] = json!(["nodes returned 403 Forbidden"]);
                warn_snap["snapshot"]["nodes"] = json!([]);
                s.hub.data.insert("Clusters", warn_snap);
                s.hub.tools.pages.section.insert(Clusters, TOPOLOGY);
                s.hub.tools.pages.clusters.topology.placement = true;
                cx.notify();
            });
        });
        ui.run_until_parked();

        ui.update(|_, cx| {
            ws.update(cx, |s, cx| {
                s.hub.data.insert(
                    "Clusters",
                    json!({
                        "available": false,
                        "reason": "No connected runner node advertises job:k8s_snapshot",
                        "capable_runner_nodes": [],
                        "tainted": true,
                        "snapshot": null
                    }),
                );
                cx.notify();
            });
        });
        ui.run_until_parked();
        assert!(ui.debug_bounds(pod).is_none());
        ui.update(|_, cx| {
            ws.update(cx, |s, cx| {
                s.hub.data.insert("Clusters", sample_snapshot());
                cx.notify();
            })
        });
        ui.run_until_parked();
        assert!(ui.debug_bounds(pod).is_some());
        assert!(
            requested
                .borrow()
                .iter()
                .any(|p| p.starts_with("/api/v1/k8s/snapshot"))
        );
    }
}
