//! Release data is fetched only while reviewing the selected snapshot target.
//! Never infer a kube context from a display label or use the CLI default.
use super::*;

pub(super) mod deployment;
mod readiness;
pub(super) mod upgrade;
const KEY: &str = "Helm review";

fn target(data: &Value) -> Option<(&str, &str)> {
    let node = field(data, "runner_node_id");
    let context = field(&data["snapshot"], "active_context");
    (!node.is_empty() && !context.is_empty()).then_some((node, context))
}

impl Workspace {
    pub(in crate::shell::hub::tools) fn reload_cluster_releases(
        &mut self,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        if self.section(Clusters) == RELEASES && self.route() == Some(Route::Page(Clusters)) {
            self.review_release(None, w, cx);
        }
    }

    pub(super) fn review_release(&mut self, release: Option<&str>, w: &mut Window, cx: &mut Cx) {
        self.review_at(release, None, w, cx)
    }

    fn review_at(
        &mut self,
        release: Option<&str>,
        pinned: Option<&str>,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        if self.hub.pending.contains_key("Clusters") {
            return;
        }
        let Some((node, context)) = target(self.hub.data("Clusters")) else {
            return;
        };
        let mut params = url::form_urlencoded::Serializer::new(String::new());
        params
            .append_pair("node_id", node)
            .append_pair("context", context);
        if let Some(name) = release {
            params.append_pair("release", name);
            if let Some(version) = pinned {
                params.append_pair("version", version);
            } else if let Some(input) = &self.hub.tools.pages.clusters.chart_version {
                let version = input.read(cx).value();
                if !version.trim().is_empty() {
                    params.append_pair("version", version.trim());
                }
            }
        }
        self.hub.tools.pages.clusters.deploy.reset();
        self.hub.tools.pages.clusters.upgrade = Default::default();
        self.fetch_hub(KEY, format!("k8s/releases?{}", params.finish()), w, cx);
    }

    pub(super) fn releases_view(&self, cx: &Cx) -> Div {
        let mut view = stack().gap_3();
        if self.hub.pending.contains_key("Clusters") {
            return view.child(meta("Loading cluster…"));
        }
        let Some((node, context)) = target(self.hub.data("Clusters")) else {
            return view.child(meta(
                "Select a runner and kubeconfig context to review releases.",
            ));
        };
        view = view
            .child(
                row()
                    .flex_wrap()
                    .child(label("Helm releases"))
                    .child(badge_pill(
                        if self.hub.data(KEY)["runner_deployment_available"] == true {
                            "Runner deployments"
                        } else {
                            "Read-only"
                        },
                        BLUE,
                        0.14,
                    ))
                    .child(meta("Namespace · vesper")),
            )
            .child(meta(format!("{node}  ·  {context}")).whitespace_normal());
        if self.hub.pending.contains_key(KEY) {
            return view.child(meta("Checking releases on the runner…"));
        }
        let data = self.hub.data(KEY);
        if let Some(panel) = self.upgrade_panel(data, cx) {
            if self.hub.tools.pages.clusters.upgrade.focused() {
                return stack().gap_3().child(panel);
            }
            view = view.child(panel);
        }
        if field(data, "node_id") != node
            || field(data, "context") != context
            || data["namespace"] != "vesper"
            || !data["review"].is_object()
        {
            let reason = if field(data, "node_id") == node
                && field(data, "context") == context
                && !field(data, "reason").is_empty()
            {
                string(data, "reason")
            } else {
                "Could not load the review. Check the runner, context and chart version.".into()
            };
            return self
                .deployment_panel(view, &Value::Null, cx)
                .child(meta(reason).text_color(rgb(GOLD)).whitespace_normal())
                .child(
                    row().child(link("retry-releases", "Reload releases", cx, |s, w, cx| {
                        s.review_release(None, w, cx)
                    })),
                );
        }
        let review = &data["review"];
        if review["preview"]["release"] == "vesper" {
            return changes(view.child(readiness::panel(data, cx)), &review["preview"])
                .child(meta("The diff compares the installed Helm manifest with the rendered chart. Secrets and hooks are excluded.").whitespace_normal());
        }
        if self.hub.tools.pages.clusters.deploy.data["report"]["plan"].is_object() {
            return self.deployment_panel(stack(), &review["preview"], cx);
        }
        view = self.deployment_panel(view, &review["preview"], cx);
        if let Some(input) = &self.hub.tools.pages.clusters.chart_version {
            view = view.child(
                row()
                    .flex_wrap()
                    .child(label("Chart version"))
                    .child(
                        div()
                            .w(rems(13.))
                            .max_w_full()
                            .child(Input::new(input).aria_label("Chart version").small()),
                    )
                    .child(meta("Leave blank for latest stable, or enter x.y.z.")),
            );
        }
        let mut cards = row().items_start().flex_wrap().gap_2();
        for (release, title, action) in [
            ("vesper", "Control plane", "Preview control plane"),
            ("vesper-runner", "Runner", "Preview runner"),
        ] {
            let current = array(review, "installed")
                .iter()
                .find(|r| r["release"] == release);
            let info = current.map_or_else(
                || "Not installed".into(),
                |r| {
                    format!(
                        "{} · revision {} · {}",
                        field(r, "version"),
                        n(r, "revision"),
                        field(r, "status")
                    )
                },
            );
            cards = cards.child(
                stack()
                    .flex_1()
                    .min_w(rems(14.))
                    .max_w_full()
                    .gap_2()
                    .p_3()
                    .rounded(px(10.))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .bg(rgb(SURFACE))
                    .child(row().flex_wrap().child(label(title)).child(meta(release)))
                    .child(meta(info))
                    .child(row().child(link(action, action, cx, move |s, w, cx| {
                        s.review_release(Some(release), w, cx)
                    }))),
            );
        }
        view = view.child(cards);
        let preview = &review["preview"];
        if preview.is_object() {
            let release = field(preview, "release");
            view = view.child(label(format!("Preview · {release} {}", field(preview,"version"))))
                    .child(meta("Includes the separate runner NetworkPolicy comparison against the cluster.")
                        .text_color(rgb(GOLD)).whitespace_normal());
            view = changes(view, preview);
        }
        view.child(meta("Compares the installed Helm manifest with a local render using vesper-infra values. The resource diff excludes Secrets and Helm hooks. Preview makes no changes.").whitespace_normal())
    }
}

fn changes(mut view: Div, preview: &Value) -> Div {
    let changes = array(preview, "changes");
    let short = |key| field(preview, key).chars().take(12).collect::<String>();
    view = view.child(
        meta(format!(
            "{} {} · SHA-256 · chart {}… · values {}…",
            changes.len(),
            if changes.len() == 1 {
                "change"
            } else {
                "changes"
            },
            short("chart_sha256"),
            short("values_sha256")
        ))
        .whitespace_normal(),
    );
    if changes.is_empty() {
        view = view.child(meta("No changes to the compared resources."));
    }
    for change in changes {
        let (action, color) = match field(change, "action") {
            "add" => ("+ Add", GREEN),
            "remove" => ("− Remove", RED),
            _ => ("~ Change", GOLD),
        };
        view = view.child(
            row()
                .flex_wrap()
                .py_1()
                .border_b_1()
                .border_color(rgb(hig::LINE))
                .child(div().w(rems(6.)).child(badge_pill(action, color, 0.14)))
                .child(meta(string(change, "kind")))
                .child(label(string(change, "name")).whitespace_normal()),
        );
    }
    view
}
