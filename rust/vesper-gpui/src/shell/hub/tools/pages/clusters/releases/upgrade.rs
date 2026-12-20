//! An approval response may be lost as the API it came from shuts down.
//! Track the approved ID across failed reads. Never retry the POST.
use super::*;
use deployment::{local_time, stage};
const PATH: &str = "/api/v1/k8s/control-plane-upgrades";
const MAX_POLLS: u16 = 240;

#[derive(Clone, Debug, Default)]
pub(in crate::shell::hub::tools::pages::clusters) struct State {
    token: u64,
    pending: bool,
    data: Value,
    tracking: Option<String>,
    polls: u16,
}
enum Action {
    History,
    Prepare,
    Approve(String),
}

impl State {
    pub(super) fn focused(&self) -> bool {
        self.tracking.is_some() || self.data["report"]["plan"].is_object()
    }
    fn operation(&self) -> Option<&Value> {
        array(&self.data["report"], "operations")
            .iter()
            .find(|o| self.tracking.as_ref().is_none_or(|id| o["plan_id"] == *id))
    }
    fn receive(&mut self, data: Value) -> bool {
        self.pending = false;
        self.data = data;
        if let Some(op) = self.operation() {
            if matches!(
                field(op, "stage"),
                "checking" | "upgrading" | "verifying" | "reconnecting"
            ) {
                self.tracking = Some(string(op, "plan_id"));
            } else if self.tracking.is_some() {
                let success = op["stage"] == "succeeded";
                self.tracking = None;
                return success;
            }
        }
        false
    }
}

impl Workspace {
    pub(in crate::shell::hub::tools) fn refresh_control_upgrade(
        &mut self,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        self.request_upgrade(Action::History, w, cx)
    }
    fn request_upgrade(&mut self, action: Action, w: &mut Window, cx: &mut Cx) {
        let Some((node, context)) = self.release_target("control_plane_upgrade_available") else {
            return;
        };
        let st = &self.hub.tools.pages.clusters.upgrade;
        if st.pending {
            return;
        }
        let node = node.to_owned();
        let context = context.to_owned();
        let mut body = json!({"node_id":node,"context":context});
        let mut tracking = st.tracking.clone();
        let (method, path, payload) = match action {
            Action::History => {
                let query = url::form_urlencoded::Serializer::new(String::new())
                    .append_pair("node_id", &node)
                    .append_pair("context", &context)
                    .finish();
                (Method::GET, format!("{PATH}?{query}"), None)
            }
            Action::Prepare => {
                let preview = &self.hub.data(KEY)["review"]["preview"];
                if st.focused() || preview["release"] != "vesper" {
                    return;
                }
                body["version"] = preview["version"].clone();
                (Method::POST, format!("{PATH}/prepare"), Some(body))
            }
            Action::Approve(id) => {
                let plan = &st.data["report"]["plan"];
                if tracking.is_some()
                    || plan["plan_id"] != id
                    || st.data["node_id"] != node
                    || st.data["context"] != context
                    || plan["preview"]["release"] != "vesper"
                    || plan["preview"]["version"]
                        != self.hub.data(KEY)["review"]["preview"]["version"]
                {
                    return;
                }
                body["plan_id"] = json!(id);
                body["confirm_release"] = json!("vesper");
                body["acknowledge_downtime"] = json!(true);
                tracking = Some(id);
                (Method::POST, format!("{PATH}/approve"), Some(body))
            }
        };
        self.hub.serial += 1;
        let token = self.hub.serial;
        let st = &mut self.hub.tools.pages.clusters.upgrade;
        st.token = token;
        st.pending = true;
        st.tracking = tracking;
        if method == Method::POST {
            st.data = Value::Null;
            st.polls = 0;
        }
        cx.notify();
        let posting = method == Method::POST;
        self.request_background(method, path, payload, w, cx, move |s, result, w, cx| {
            if s.release_target("control_plane_upgrade_available") != Some((&node, &context)) {
                return;
            }
            let st = &mut s.hub.tools.pages.clusters.upgrade;
            if st.token != token {
                return;
            }
            let data = match result {
                Ok(data)
                    if data["release"] == "vesper"
                        && data["namespace"] == "vesper"
                        && data["node_id"] == node
                        && data["context"] == context =>
                {
                    if posting && data["reason"].is_string() {
                        st.tracking = None;
                    }
                    data
                }
                Err("Mac authentication was not confirmed.") => {
                    st.tracking = None;
                    json!({"reason":"Mac authentication was not confirmed."})
                }
                _ if st.tracking.is_none()=>json!({"reason":"Could not reach the deployment host. Check upgrade history and try again."}),
                _ => Value::Null,
            };
            cx.notify();
            if st.receive(data) {
                s.review_release(None, w, cx);
                return;
            }
            if st.tracking.is_some() && st.polls < MAX_POLLS {
                st.polls += 1;
                let epoch = s.account.epoch;
                cx.spawn_in(w, async move |this, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(5))
                        .await;
                    let _ = this.update_in(cx, |s, w, cx| {
                        if s.account.epoch == epoch
                            && s.hub.tools.pages.clusters.upgrade.token == token
                        {
                            s.refresh_control_upgrade(w, cx);
                        }
                    });
                })
                .detach();
            }
        });
    }

    pub(super) fn upgrade_panel(&self, data: &Value, cx: &Cx) -> Option<Div> {
        let (node, context) = self.release_target("control_plane_upgrade_available")?;
        let preview = &data["review"]["preview"];
        let st = &self.hub.tools.pages.clusters.upgrade;
        let plan = &st.data["report"]["plan"];
        let mut panel = stack()
            .gap_2()
            .p_3()
            .rounded(px(10.))
            .border_1()
            .border_color(rgb(BORDER))
            .bg(rgb(SURFACE));
        let target = format!("Host {node} · Context {context} · Namespace vesper");
        if plan.is_object() && st.pending {
            return Some(panel.child(meta("Refreshing history…")));
        }
        if plan.is_object() {
            let id = string(plan, "plan_id");
            let proposed = &plan["preview"];
            let short = |s: &str| s.chars().take(12).collect::<String>();
            panel=panel.child(row().flex_wrap().child(label("Upgrade control plane")).child(badge_pill("One-time approval",GOLD,0.14)))
                .child(label(format!("vesper {} → {} · Revision {} · Schema {} → {}",field(plan,"previous_version"),field(proposed,"version"),n(plan,"previous_revision"),n(plan,"current_schema"),n(plan,"target_schema"))).whitespace_normal())
                .child(meta(target).whitespace_normal())
                .child(meta(format!("Verified image {} · Tested backup {} · Review expires {}",short(field(plan,"image_sha256")),local_time(n(plan,"backup_at")),local_time(n(plan,"expires_at")))).whitespace_normal())
                .child(meta("Expect downtime. The API and runners will disconnect while the new pod migrates the database. The host will keep working. There is no automatic rollback.").text_color(rgb(GOLD)).whitespace_normal());
            panel = changes(panel, proposed);
            return Some(
                panel.child(
                    row()
                        .flex_wrap()
                        .child(link("cancel-upgrade", "Cancel upgrade", cx, |s, w, cx| {
                            s.refresh_control_upgrade(w, cx)
                        }))
                        .child(link(
                            "approve-upgrade",
                            "Upgrade vesper once",
                            cx,
                            move |s, w, cx| s.request_upgrade(Action::Approve(id.clone()), w, cx),
                        )),
                ),
            );
        }
        let tracking = st.tracking.is_some();
        if tracking {
            panel=panel.child(label("Control plane upgrade")).child(meta(target).whitespace_normal())
                .child(meta("API downtime is expected. Keep this host running. Vesper checks history without resending approval.").whitespace_normal());
            if st.operation().is_none() {
                let msg = if st.polls >= MAX_POLLS {
                    "Status unknown. Check Helm history and the migration logs on the host."
                } else if st.pending && st.polls == 0 {
                    "Waiting for the host to record approval…"
                } else {
                    "Reconnecting · waiting for the host receipt…"
                };
                panel = panel.child(meta(msg).text_color(rgb(GOLD)).whitespace_normal());
            }
        } else if preview["release"] != "vesper" && st.operation().is_none() {
            return None;
        }
        if let Some(op) = st.operation() {
            let (text, color) = match field(op, "stage") {
                "upgrade_failed" => ("Helm failed · inspect release and migration logs", RED),
                "succeeded" => ("✓ API healthy · host reconnected", GREEN),
                status => stage(status),
            };
            panel = panel.child(
                row()
                    .flex_wrap()
                    .child(label(format!("Control plane {}", field(op, "version"))))
                    .child(meta(text).text_color(rgb(color)).whitespace_normal())
                    .child(meta(local_time(n(op, "updated_at")))),
            );
        }
        if !tracking && st.data["reason"].is_string() {
            panel = panel.child(
                meta(string(&st.data, "reason"))
                    .text_color(rgb(GOLD))
                    .whitespace_normal(),
            );
        }
        if tracking || st.operation().is_some_and(|op| op["stage"] != "succeeded") {
            panel=panel.child(meta("If the API stays offline, inspect Helm history, the Deployment and migration logs from the host. Verify schema compatibility before any manual rollback.").whitespace_normal());
        }
        if st.pending && !tracking {
            return Some(panel.child(meta("Checking the upgrade on the host…")));
        }
        let mut actions = row().flex_wrap();
        if !tracking && preview["release"] == "vesper" {
            actions = actions.child(link("prepare-upgrade", "Review upgrade", cx, |s, w, cx| {
                s.request_upgrade(Action::Prepare, w, cx)
            }));
        }
        Some(panel.child(actions.child(link(
            "upgrade-history",
            "Check upgrade history",
            cx,
            |s, w, cx| s.refresh_control_upgrade(w, cx),
        ))))
    }
}
