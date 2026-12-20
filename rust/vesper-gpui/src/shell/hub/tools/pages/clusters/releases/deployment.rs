//! A review is tied to the current snapshot target. Navigating away cannot
//! redirect an approval, and only status reads are polled or retried.
use super::*;

const PATH: &str = "/api/v1/k8s/runner-deployments";

#[derive(Clone, Debug, Default)]
pub(in crate::shell::hub::tools::pages::clusters) struct State {
    pub image: Option<Entity<InputState>>,
    token: u64,
    pub(super) data: Value,
    pending: Option<&'static str>,
}

impl State {
    pub fn reset(&mut self) {
        self.token = 0;
        self.data = Value::Null;
        self.pending = None;
    }
}

enum Action {
    History,
    Prepare(String),
    Approve(String),
}

fn active(status: &str) -> bool {
    matches!(
        status,
        "checking" | "applying_policy" | "upgrading" | "verifying"
    )
}

pub(super) fn stage(status: &str) -> (&'static str, u32) {
    match status {
        "checking" => ("Checking approved inputs", BLUE),
        "applying_policy" => ("Applying NetworkPolicy", BLUE),
        "upgrading" => ("Helm rollout in progress", BLUE),
        "verifying" => ("Verifying rollout and revision", BLUE),
        "reconnecting" => ("Checking API health and host reconnection", BLUE),
        "reconnect_failed" => ("API health or host reconnection unconfirmed", GOLD),
        "succeeded" => ("✓ Deployed", GREEN),
        "stale" => ("Review changed or expired · prepare again", GOLD),
        "check_failed" => ("Preflight failed · no changes applied", RED),
        "policy_failed" => ("Policy step failed · inspect NetworkPolicy", RED),
        "upgrade_failed" => ("Helm failed · inspect release and policy", RED),
        "verification_failed" => ("Could not verify rollout · inspect release", GOLD),
        _ => ("Interrupted · verify the cluster before retrying", GOLD),
    }
}

pub(super) fn local_time(seconds: i64) -> String {
    jiff::Timestamp::from_second(seconds)
        .map(|t| {
            t.to_zoned(jiff::tz::TimeZone::system())
                .strftime("%b %d, %H:%M")
                .to_string()
        })
        .unwrap_or_else(|_| "—".into())
}

impl Workspace {
    fn deployment_target(&self) -> Option<(&str, &str)> {
        self.release_target("runner_deployment_available")
    }
    pub(super) fn release_target(&self, capability: &str) -> Option<(&str, &str)> {
        let review = self.hub.data(KEY);
        let (node, context) = target(self.hub.data("Clusters"))?;
        (self.route() == Some(Route::Page(Clusters))
            && self.section(Clusters) == RELEASES
            && !self.hub.pending.contains_key("Clusters")
            && !self.hub.pending.contains_key(KEY)
            && review[capability] == true
            && review["node_id"] == node
            && review["context"] == context
            && review["namespace"] == "vesper")
            .then_some((node, context))
    }

    pub(in crate::shell::hub::tools) fn refresh_runner_deployments(
        &mut self,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        self.request_deployment(Action::History, w, cx);
    }

    fn request_deployment(&mut self, action: Action, w: &mut Window, cx: &mut Cx) {
        let Some((node, context)) = self.deployment_target() else {
            return;
        };
        let st = &self.hub.tools.pages.clusters.deploy;
        if st.pending.is_some() {
            return;
        }
        let mut body = json!({"context":context,"node_id":node});
        let (method, path, payload, message) = match action {
            Action::History => {
                let qs = url::form_urlencoded::Serializer::new(String::new())
                    .append_pair("node_id", node)
                    .append_pair("context", context)
                    .finish();
                (
                    Method::GET,
                    format!("{PATH}?{qs}"),
                    None,
                    "Checking deployment history…",
                )
            }
            Action::Prepare(version) => {
                body["version"] = json!(version);
                if let Some(input) = &st.image {
                    let tag = input.read(cx).value();
                    if !tag.trim().is_empty() {
                        body["image_tag"] = json!(tag.trim());
                    }
                }
                (
                    Method::POST,
                    format!("{PATH}/prepare"),
                    Some(body),
                    "Checking the chart, values and policy…",
                )
            }
            Action::Approve(id) => {
                if st.data["report"]["plan"]["plan_id"] != id
                    || st.data["context"] != context
                    || st.data["node_id"] != node
                {
                    return;
                }
                body["plan_id"] = json!(id);
                body["confirm_release"] = json!("vesper-runner");
                (
                    Method::POST,
                    format!("{PATH}/approve"),
                    Some(body),
                    "Waiting for the host to record approval…",
                )
            }
        };
        self.hub.serial += 1;
        let token = self.hub.serial;
        let st = &mut self.hub.tools.pages.clusters.deploy;
        st.token = token;
        st.pending = Some(message);
        if method == Method::POST || st.data["report"]["plan"].is_object() {
            st.data = Value::Null;
        }
        self.request(method, path, payload, w, cx, move |s, result, w, cx| {
            let st = &mut s.hub.tools.pages.clusters.deploy;
            if st.token != token {
                return;
            }
            let was_running = active(field(&st.data["report"]["operations"][0], "stage"));
            st.pending = None;
            st.data = result.unwrap_or_else(|_| json!({"failed":true}));
            let running = active(field(&st.data["report"]["operations"][0], "stage"));
            if was_running
                && st.data["report"]["operations"][0]["stage"] == "succeeded"
                && s.deployment_target().is_some()
            {
                // The old preview and installed revision are now stale.
                s.review_release(None, w, cx);
                return;
            }
            if running {
                let epoch = s.account.epoch;
                cx.spawn_in(w, async move |this, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(3))
                        .await;
                    let _ = this.update_in(cx, |s, w, cx| {
                        if s.account.epoch == epoch
                            && s.hub.tools.pages.clusters.deploy.token == token
                        {
                            s.refresh_runner_deployments(w, cx);
                        }
                    });
                })
                .detach();
            }
        });
    }

    pub(super) fn deployment_panel(&self, view: Div, preview: &Value, cx: &Cx) -> Div {
        let Some((node, context)) = self.deployment_target() else {
            let hint = "Deployment requires a signed-in session and a host opted in with RUNNER_VESPER_DEPLOY_CONTEXT.";
            return view.when(preview["release"] == "vesper-runner", |v| {
                v.child(meta(hint).whitespace_normal())
            });
        };
        let st = &self.hub.tools.pages.clusters.deploy;
        let data = &st.data;
        let report = &data["report"];
        let matches = data["context"] == context
            && data["node_id"] == node
            && data["namespace"] == "vesper"
            && data["release"] == "vesper-runner";
        let mut panel = stack()
            .gap_2()
            .p_3()
            .rounded(px(10.))
            .border_1()
            .border_color(rgb(BORDER))
            .bg(rgb(SURFACE));
        if let Some(msg) = st.pending
            && (!matches || !report.is_object())
        {
            return view.child(panel.child(meta(msg)));
        }
        if !matches || !report.is_object() {
            let reason = if matches {
                string(data, "reason")
            } else {
                "No host receipt. Check history before starting another deployment.".into()
            };
            return view.child(
                panel
                    .child(meta(reason).text_color(rgb(GOLD)).whitespace_normal())
                    .child(
                        row().child(link("check-deploy", "Check history", cx, |s, w, cx| {
                            s.refresh_runner_deployments(w, cx)
                        })),
                    ),
            );
        }
        let plan = &report["plan"];
        if plan.is_object() {
            let proposed = &plan["preview"];
            let id = string(plan, "plan_id");
            let revision = n(plan, "previous_revision");
            let action = if revision == 0 {
                "Install".to_owned()
            } else {
                format!("Upgrade from revision {revision} to")
            };
            let image = field(plan, "image_tag");
            panel = panel
                .child(
                    row()
                        .flex_wrap()
                        .child(label("Review runner deployment"))
                        .child(badge_pill("One-time approval", GOLD, 0.14)),
                )
                .child(
                    label(format!(
                        "{action} vesper-runner {} · namespace vesper",
                        field(proposed, "version")
                    ))
                    .whitespace_normal(),
                )
                .child(meta(format!("Host {node} · Context {context}")).whitespace_normal())
                .child(
                    meta(format!(
                        "Image tag · {}    Approval expires {}",
                        if image.is_empty() {
                            "Chart values"
                        } else {
                            image
                        },
                        local_time(n(plan, "expires_at"))
                    ))
                    .whitespace_normal(),
                )
                .child(meta(format!(
                    "Policy SHA-256 · {}…",
                    field(plan, "policy_sha256")
                        .chars()
                        .take(12)
                        .collect::<String>()
                )));
            panel = changes(panel, proposed);
            let warning = "Applies the runner NetworkPolicy first, then runs Helm. Active turns may be interrupted. A failed upgrade can leave the policy applied.";
            let cancel = link("cancel-runner", "Cancel", cx, |s, w, cx| {
                s.refresh_runner_deployments(w, cx)
            });
            let approve = link(
                "approve-runner",
                "Deploy vesper-runner once",
                cx,
                move |s, w, cx| s.request_deployment(Action::Approve(id.clone()), w, cx),
            )
            .bg(rgb(hig::SELECTED))
            .text_color(rgb(BLUE));
            panel = panel
                .child(meta(warning).whitespace_normal().text_color(rgb(GOLD)))
                .child(row().flex_wrap().child(cancel).child(approve));
            return view.child(panel);
        }
        let operations = array(report, "operations");
        let running = operations
            .first()
            .is_some_and(|o| active(field(o, "stage")));
        if preview["release"] == "vesper-runner" && !running {
            let version = string(preview, "version");
            panel = panel
                .child(label(format!("Deploy vesper-runner {version}")))
                .child(
                    row()
                        .flex_wrap()
                        .child(meta("Image tag override"))
                        .when_some(st.image.as_ref(), |r, i| {
                            r.child(
                                div().w(rems(12.)).max_w_full().child(
                                    Input::new(i)
                                        .aria_label("Optional runner image tag")
                                        .small(),
                                ),
                            )
                        })
                        .child(link(
                            "prepare-runner",
                            "Review deployment",
                            cx,
                            move |s, w, cx| {
                                s.request_deployment(Action::Prepare(version.clone()), w, cx)
                            },
                        )),
                );
        }
        if operations.is_empty() && preview["release"] != "vesper-runner" {
            return view;
        }
        if !operations.is_empty() {
            panel = panel.child(
                row()
                    .flex_wrap()
                    .child(label("Runner deployment history"))
                    .child(link("check-deploy", "Check history", cx, |s, w, cx| {
                        s.refresh_runner_deployments(w, cx)
                    })),
            );
            for op in operations {
                let (description, color) = stage(field(op, "stage"));
                let end = if active(field(op, "stage")) {
                    jiff::Timestamp::now().as_second()
                } else {
                    n(op, "updated_at")
                };
                let elapsed = end.saturating_sub(n(op, "started_at")).max(0);
                let tag = field(op, "image_tag");
                panel = panel.child(
                    row()
                        .flex_wrap()
                        .border_t_1()
                        .border_color(rgb(BORDER))
                        .pt_1()
                        .child(meta(local_time(n(op, "started_at"))))
                        .child(label(string(op, "version")))
                        .when(!tag.is_empty(), |r| {
                            r.child(meta(format!("Image {tag}")).whitespace_normal())
                        })
                        .child(meta(description).text_color(rgb(color)).whitespace_normal())
                        .child(meta(format!("{elapsed}s"))),
                );
            }
        }
        view.child(panel)
    }
}
