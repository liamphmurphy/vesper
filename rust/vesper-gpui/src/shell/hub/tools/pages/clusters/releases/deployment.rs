//! Keep the two host journals independent. After approval only poll history,
//! including across expected loss of the API during a control plane upgrade.
use super::*;

const MAX_POLLS: u16 = 240;

#[derive(Debug, Clone, Default)]
pub(super) struct Channel {
    pub(super) latest: Option<String>,
    pub(super) checked_at: i64,
    pub(super) check_token: Option<u64>,
    pub(super) data: Value,
    pub(super) error: Option<String>,
    pub(super) tracking: Option<String>,
    pub(super) pending: bool,
    token: u64,
    polls: u16,
}

pub(super) enum Action {
    History,
    Prepare,
    Approve(String),
}
pub(super) fn active(status: &str) -> bool {
    matches!(
        status,
        "checking" | "applying_policy" | "upgrading" | "verifying" | "reconnecting"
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
    if seconds <= 0 {
        return "—".into();
    }
    jiff::Timestamp::from_second(seconds)
        .map(|t| {
            t.to_zoned(jiff::tz::TimeZone::system())
                .strftime("%b %d, %H:%M")
                .to_string()
        })
        .unwrap_or_else(|_| "—".into())
}

impl Channel {
    pub(super) fn operations(&self) -> &[Value] {
        array(&self.data["report"], "operations")
    }
    pub(super) fn receipt(&self, id: &str) -> Option<&Value> {
        self.operations().iter().find(|op| op["plan_id"] == id)
    }
    // Never use an unrelated journal entry to settle a lost approval.
    fn receive(&mut self, data: Value) -> bool {
        self.data = data;
        self.error = None;
        if let Some(id) = &self.tracking {
            if let Some(op) = self.receipt(id)
                && !active(field(op, "stage"))
            {
                let done = op["stage"] == "succeeded";
                self.tracking = None;
                return done;
            }
        } else if let Some(op) = self.operations().iter().find(|o| active(field(o, "stage"))) {
            self.tracking = Some(string(op, "plan_id"));
            self.polls = 0;
        }
        false
    }
}

impl Workspace {
    pub(super) fn can_change(&self, r: Release) -> bool {
        let channel = self.releases().channel(r);
        self.hub.data(KEY)[r.capability()] == true
            && channel.error.is_none()
            && channel.data["report"].is_object()
            && channel.data["release"] == r.name()
            && self
                .reviewed_target()
                .is_some_and(|target| target.matches(&channel.data))
    }

    pub(super) fn write_allowed(&self, r: Release) -> bool {
        let state = self.releases();
        let preview = &state.review.preview;
        let v = &preview["review"]["preview"];
        self.can_change(r)
            && !state.channel(r).pending
            && state.review.blocked_reason(r).is_none()
            && !state.busy()
            && state.review.pending.is_none()
            && !self.hub.pending.contains_key(KEY)
            && !self.hub.pending.contains_key("Clusters")
            && self.reviewed_target().is_some_and(|t| t.matches(preview))
            && preview[r.capability()] == true
            && v["release"] == r.name()
            && version_parts(field(v, "version")).is_some()
    }

    pub(super) fn release_request(
        &mut self,
        r: Release,
        action: Action,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(target) = self.reviewed_target() else {
            return;
        };
        let ch = self.releases().channel(r);
        if self.route() != Some(Route::Page(Clusters))
            || self.hub.data(KEY)[r.capability()] != true
            || ch.pending
        {
            return;
        }
        let root = r.path();
        let mut body = json!({"node_id":target.node,"context":target.context});
        let dialog = &self.hub.tools.pages.clusters.dialog;
        let review = &self.releases().review;
        let version = &review.preview["review"]["preview"]["version"];
        let (method, path, payload) = match &action {
            Action::History => (Method::GET, format!("{root}?{}", target.params()), None),
            Action::Prepare => {
                if *dialog != Some(Dialog::Changes(r)) || !self.write_allowed(r) {
                    return;
                }
                body["version"] = version.clone();
                if r == Runner && !review.tag.is_empty() {
                    body["image_tag"] = json!(review.tag);
                }
                (Method::POST, format!("{root}/prepare"), Some(body))
            }
            Action::Approve(id) => {
                let plan = &review.plan;
                if *dialog != Some(Dialog::Approval(r))
                    || !self.write_allowed(r)
                    || id.is_empty()
                    || plan["plan_id"] != *id
                    || plan["preview"]["release"] != r.name()
                    || plan["preview"]["version"] != *version
                    || (r == Control && !review.acknowledged)
                {
                    return;
                }
                if n(plan, "expires_at") <= now() {
                    cx.notify();
                    return;
                }
                body["plan_id"] = json!(id);
                body["confirm_release"] = json!(r.name());
                if r == Control {
                    body["acknowledge_downtime"] = json!(true);
                }
                (Method::POST, format!("{root}/approve"), Some(body))
            }
        };
        self.hub.serial += 1;
        let token = self.hub.serial;
        let ch = self.releases_mut().channel_mut(r);
        ch.token = token;
        ch.pending = true;
        match &action {
            Action::Approve(id) => {
                ch.tracking = Some(id.clone());
                ch.polls = 0;
                self.open_cluster_dialog(Dialog::Progress(r, id.clone()), cx);
            }
            Action::Prepare => {
                let review = &mut self.releases_mut().review;
                review.pending = Some(token);
                review.error = None;
            }
            Action::History => {}
        }
        cx.notify();
        self.request(method, path, payload, w, cx, move |s, result, w, cx| {
            if s.releases().channel(r).token != token {
                return;
            }
            s.releases_mut().channel_mut(r).pending = false;
            if s.reviewed_target().as_ref() != Some(&target) || s.hub.data(KEY)[r.capability()] != true {
                if s.releases().review.pending == Some(token) {
                    let review = &mut s.releases_mut().review;
                    review.pending = None;
                    review.error = Some("Host access changed. Refresh and review the target again.".into());
                }
                return;
            }
            let auth_failed = result == Err("Mac authentication was not confirmed.");
            let data = result.unwrap_or_default();
            let valid = target.matches(&data) && data["release"] == r.name();
            let report = valid && data["report"]["operations"].is_array();
            let reason = if auth_failed {
                "Mac authentication was not confirmed.".into()
            } else if valid && !field(&data, "reason").is_empty() {
                string(&data, "reason")
            } else {
                "The host did not confirm this operation. Check deployment history before retrying."
                    .into()
            };

            if matches!(action, Action::Prepare) {
                let review = &mut s.releases_mut().review;
                if review.pending != Some(token) {
                    return;
                }
                review.pending = None;
                let plan = &data["report"]["plan"];
                if !report
                    || field(plan, "plan_id").is_empty()
                    || plan["preview"]["release"] != r.name()
                    || plan["preview"]["version"] != review.preview["review"]["preview"]["version"]
                    || (r == Runner && field(plan, "image_tag") != review.tag)
                {
                    review.error = Some(reason);
                    return;
                }
                review.plan = plan.clone();
                review.acknowledged = false;
                review.expanded = review.preview["review"]["preview"] != plan["preview"];
                s.hub.tools.pages.clusters.dialog = Some(Dialog::Approval(r));
                let seconds = (n(plan, "expires_at") - now()).clamp(0, 601);
                cx.spawn_in(w, async move |this, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(seconds as u64))
                        .await;
                    let _ = this.update(cx, |s, cx| {
                        if s.releases().review.plan.is_object() {
                            cx.notify()
                        }
                    });
                })
                .detach();
                return;
            }

            let ch = s.releases_mut().channel_mut(r);
            if report {
                if ch.receive(data) {
                    s.reload_cluster_releases(w, cx);
                    return;
                }
            } else {
                ch.error = Some(reason);
                if matches!(action, Action::Approve(_))
                    && (auth_failed || valid && data["reason"].is_string())
                {
                    ch.tracking = None;
                }
            }
            if ch.tracking.is_some() && ch.polls >= MAX_POLLS {
                ch.error = Some("Automatic checks stopped. Check history or verify the release on the host before retrying.".into());
            } else if ch.tracking.is_some() {
                ch.polls += 1;
                let epoch = s.account.epoch;
                cx.spawn_in(w, async move |this, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(if r == Runner {
                            3
                        } else {
                            5
                        }))
                        .await;
                    let _ = this.update_in(cx, |s, w, cx| {
                        if s.account.epoch == epoch && s.releases().channel(r).token == token {
                            s.release_request(r, Action::History, w, cx);
                        }
                    });
                })
                .detach();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn journal(id: &str, stage: &str) -> Value {
        json!({"report":{"operations":[{"plan_id":id,"stage":stage}]}})
    }

    #[test]
    fn lost_response_waits_for_the_same_plan() {
        let mut channel = Channel {
            tracking: Some("approved".into()),
            ..Default::default()
        };
        assert!(!channel.receive(journal("earlier", "succeeded")));
        assert_eq!(channel.tracking.as_deref(), Some("approved"));
        assert!(!channel.receive(journal("approved", "reconnecting")));
        assert!(channel.receive(journal("approved", "succeeded")));
        assert_eq!(channel.tracking, None);
        assert!(!channel.receive(journal("approved", "succeeded")));
    }

    #[test]
    fn reopening_a_running_rollout_tracks_it_until_failure() {
        let mut channel = Channel::default();
        assert!(!channel.receive(journal("active", "verifying")));
        assert_eq!(channel.tracking.as_deref(), Some("active"));
        assert!(!channel.receive(journal("active", "verification_failed")));
        assert_eq!(channel.tracking, None);
        assert_eq!(
            channel.receipt("active").unwrap()["stage"],
            "verification_failed"
        );
    }
}
