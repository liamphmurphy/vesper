//! The resource snapshot is read-only. Release plans are bound to the full
//! snapshot target, the exact preview version and a one-time approval.
use super::*;
mod dashboard;
mod deployment;
mod dialog;
#[cfg(feature = "snapshots")]
mod fixtures;
mod readiness;

use Release::{Control, Runner};
use deployment::{Action, Channel, local_time};
const KEY: &str = "Helm review";
const ALL: [Release; 2] = [Runner, Control];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Release {
    Runner,
    Control,
}
impl Release {
    fn name(self) -> &'static str {
        match self {
            Runner => "vesper-runner",
            Control => "vesper",
        }
    }
    fn title(self) -> &'static str {
        match self {
            Runner => "Runner",
            Control => "Control plane",
        }
    }
    fn capability(self) -> &'static str {
        match self {
            Runner => "runner_deployment_available",
            Control => "control_plane_upgrade_available",
        }
    }
    fn path(self) -> &'static str {
        match self {
            Runner => "/api/v1/k8s/runner-deployments",
            Control => "/api/v1/k8s/control-plane-upgrades",
        }
    }
    fn mark(self) -> Div {
        match self {
            Runner => hig::tile(Glyph::SquareTerminal, BLUE, 28.),
            Control => hig::tile(Glyph::Layers, GREEN, 28.),
        }
    }
    fn installed(self, data: &Value) -> Option<&Value> {
        array(&data["review"], "installed")
            .iter()
            .find(|r| r["release"] == self.name())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Dialog {
    Connection,
    Version(Release),
    Changes(Release),
    Approval(Release),
    Progress(Release, String),
}

#[derive(Debug, Clone, Default)]
struct Review {
    pending: Option<u64>,
    preview: Value,
    plan: Value,
    error: Option<String>,
    acknowledged: bool,
    show_readiness: bool,
    expanded: bool,
    tag: String,
}

impl Review {
    fn blocked_reason(&self, r: Release) -> Option<&'static str> {
        let installed = r.installed(&self.preview);
        let current = installed.map_or("", |v| field(v, "version"));
        let preview = &self.preview["review"]["preview"];
        let version = field(preview, "version");
        if installed.is_some_and(|v| v["status"] != "deployed") {
            return Some(
                "The installed release is unhealthy. Check Helm history before continuing.",
            );
        }
        if r == Control {
            let Some(current) = version_parts(current) else {
                return Some("A deployed control plane is required for an upgrade.");
            };
            if version_parts(version).is_none_or(|new| new <= current) {
                return Some("Choose a newer stable chart version to upgrade the control plane.");
            }
        } else if version == current && self.tag.is_empty() && array(preview, "changes").is_empty()
        {
            return Some("No changes to deploy. Choose another chart version or image tag.");
        }
        None
    }
}

#[derive(Debug, Clone, Default)]
pub(super) struct State {
    target: Option<Target>,
    channels: [Channel; 2],
    custom_version: [bool; 2],
    review: Review,
    filter: Option<Release>,
    oldest_first: bool,
    pub(super) versions: [Option<Entity<InputState>>; 2],
    pub(super) image: Option<Entity<InputState>>,
}

impl State {
    // The host has no chart catalog. Offer known installed and successful
    // versions, and validate availability on every preview.
    fn version_options(&self, r: Release, data: &Value) -> Vec<String> {
        let ch = self.channel(r);
        let mut versions = r
            .installed(data)
            .into_iter()
            .chain(
                ch.operations()
                    .iter()
                    .filter(|op| op["stage"] == "succeeded"),
            )
            .map(|v| string(v, "version"))
            .filter(|v| version_parts(v).is_some() && ch.latest.as_ref() != Some(v))
            .collect::<Vec<_>>();
        versions.sort_by(|a, b| version_parts(b).cmp(&version_parts(a)));
        versions.dedup();
        versions
    }

    #[cfg(all(test, feature = "snapshots"))]
    pub(super) fn preview_for_test(&self) -> &Value {
        &self.review.preview
    }

    #[cfg(all(test, feature = "snapshots"))]
    pub(super) fn expire_review(&mut self) {
        self.review.plan["expires_at"] = json!(now() - 1);
    }

    pub(super) fn init_inputs(&mut self, w: &mut Window, cx: &mut Cx) {
        for v in &mut self.versions {
            v.get_or_insert_with(|| input("Latest stable", w, cx));
        }
        self.image
            .get_or_insert_with(|| input("Use chart default", w, cx));
    }
    fn channel(&self, r: Release) -> &Channel {
        &self.channels[r as usize]
    }
    fn channel_mut(&mut self, r: Release) -> &mut Channel {
        &mut self.channels[r as usize]
    }
    fn busy(&self) -> bool {
        self.channels.iter().any(|ch| ch.tracking.is_some())
    }
}

fn now() -> i64 {
    jiff::Timestamp::now().as_second()
}
pub(super) fn age(seconds: i64) -> String {
    if seconds <= 0 {
        return "—".into();
    }
    let elapsed = now() - seconds;
    match elapsed {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", elapsed / 60),
        3600..7200 => "1 hour ago".into(),
        7200..86400 => format!("{} hours ago", elapsed / 3600),
        86400..172800 => "1 day ago".into(),
        172800..604800 => format!("{} days ago", elapsed / 86400),
        _ => local_time(seconds),
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Target {
    node: String,
    context: String,
}
impl Target {
    fn matches(&self, v: &Value) -> bool {
        v["node_id"] == self.node && v["context"] == self.context && v["namespace"] == "vesper"
    }
    fn params(&self) -> String {
        url::form_urlencoded::Serializer::new(String::new())
            .append_pair("node_id", &self.node)
            .append_pair("context", &self.context)
            .finish()
    }
    fn path(&self, release: Release, version: &str) -> String {
        let mut params = url::form_urlencoded::Serializer::new(self.params());
        params.append_pair("release", release.name());
        if !version.is_empty() {
            params.append_pair("version", version);
        }
        format!("/api/v1/k8s/releases?{}", params.finish())
    }
}

// The host accepts canonical decimal components up to 48 bytes in total.
// Compare length before digits to avoid overflow on a long version.
fn version_parts(v: &str) -> Option<[(usize, &str); 3]> {
    let mut parts = v.split('.');
    let mut next = || {
        let field = parts.next()?;
        if field.is_empty()
            || field.len() > 1 && field.starts_with('0')
            || !field.bytes().all(|c| c.is_ascii_digit())
        {
            return None;
        }
        Some((field.len(), field))
    };
    let version = [next()?, next()?, next()?];
    (parts.next().is_none() && v.len() <= 48).then_some(version)
}

impl Workspace {
    fn releases(&self) -> &State {
        &self.hub.tools.pages.clusters.releases
    }
    fn releases_mut(&mut self) -> &mut State {
        &mut self.hub.tools.pages.clusters.releases
    }
    fn cluster_target(&self) -> Option<Target> {
        let data = self.hub.data("Clusters");
        let st = &self.hub.tools.pages.clusters;
        let node = field(data, "runner_node_id");
        let context = field(&data["snapshot"], "active_context");
        (data["available"] == true
            && !node.is_empty()
            && !context.is_empty()
            && (st.node_id.is_empty() || node == st.node_id)
            && (st.context.is_empty() || context == st.context))
            .then(|| Target {
                node: node.into(),
                context: context.into(),
            })
    }
    fn reviewed_target(&self) -> Option<Target> {
        let target = self.cluster_target()?;
        let data = self.hub.data(KEY);
        (target.matches(data) && data["review"].is_object()).then_some(target)
    }

    pub(in crate::shell::hub::tools) fn reload_cluster_releases(
        &mut self,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        if self.route() != Some(Route::Page(Clusters))
            || !matches!(self.section(Clusters), RELEASES | HISTORY)
            || self.hub.pending.contains_key("Clusters")
        {
            return;
        }
        if let Some(target) = self.cluster_target() {
            let st = &mut self.hub.tools.pages.clusters;
            if st
                .releases
                .target
                .as_ref()
                .is_some_and(|old| *old != target)
            {
                st.releases = State::default();
                st.releases.init_inputs(w, cx);
                st.dialog = None;
            }
            st.releases.target = Some(target.clone());
            self.fetch_hub(KEY, format!("k8s/releases?{}", target.params()), w, cx);
        }
    }

    pub(in crate::shell::hub::tools) fn cluster_releases_loaded(
        &mut self,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(target) = self.reviewed_target() else {
            return;
        };
        for r in ALL {
            if self.hub.data(KEY)[r.capability()] == true {
                self.release_request(r, Action::History, w, cx);
            } else {
                let ch = self.releases_mut().channel_mut(r);
                ch.data = Value::Null;
                ch.error = None;
                ch.tracking = None;
            }
            // Resolve latest on the host only. Keep the installed list usable even
            // when GHCR is unavailable. Avoid repeated pulls on hub refreshes.
            if self.section(Clusters) == RELEASES
                && r.installed(self.hub.data(KEY)).is_some()
                && now() - self.releases().channel(r).checked_at >= 300
            {
                self.check_latest(r, target.clone(), w, cx);
            }
        }
    }
    fn check_latest(&mut self, r: Release, target: Target, w: &mut Window, cx: &mut Cx) {
        self.hub.serial += 1;
        let token = self.hub.serial;
        let ch = self.releases_mut().channel_mut(r);
        ch.check_token = Some(token);
        ch.checked_at = now();
        self.request(
            Method::GET,
            target.path(r, ""),
            None,
            w,
            cx,
            move |s, result, _, _| {
                if s.cluster_target().as_ref() != Some(&target) {
                    return;
                }
                let ch = s.releases_mut().channel_mut(r);
                if ch.check_token != Some(token) {
                    return;
                }
                ch.check_token = None;
                ch.latest = result
                    .ok()
                    .filter(|v| target.matches(v) && v["review"]["preview"]["release"] == r.name())
                    .map(|v| string(&v["review"]["preview"], "version"))
                    .filter(|v| version_parts(v).is_some());
            },
        );
    }

    fn preview_release(&mut self, r: Release, pinned: Option<String>, w: &mut Window, cx: &mut Cx) {
        let Some(target) = self.reviewed_target() else {
            return;
        };
        let st = self.releases();
        let version = pinned.unwrap_or_else(|| {
            st.versions[r as usize]
                .as_ref()
                .map(|v| v.read(cx).value().trim().to_owned())
                .unwrap_or_default()
        });
        if version.is_empty() && st.custom_version[r as usize] {
            self.releases_mut().review.error =
                Some("Enter an exact version or choose Latest stable.".into());
            return;
        }
        let tag = if r == Runner && self.can_change(r) {
            st.image
                .as_ref()
                .map(|v| v.read(cx).value().trim().to_owned())
                .unwrap_or_default()
        } else {
            String::new()
        };
        // Pin the displayed stable choice. If it has not been resolved yet,
        // the host resolves latest as part of this preview.
        let version = if version.is_empty() && !st.custom_version[r as usize] {
            st.channel(r).latest.clone().unwrap_or_default()
        } else {
            version
        };
        if !version.is_empty() && version_parts(&version).is_none() {
            self.releases_mut().review.error = Some(
                "Use a stable chart version such as 0.7.4 or leave it blank for latest stable."
                    .into(),
            );
            return;
        }
        if tag.len() > 128
            || tag.starts_with(['-', '.'])
            || !tag
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.'))
        {
            self.releases_mut().review.error =
                Some("Enter just the image tag, without the registry or image name.".into());
            return;
        }
        self.hub.serial += 1;
        let token = self.hub.serial;
        self.open_cluster_dialog(Dialog::Changes(r), cx);
        self.releases_mut().review = Review {
            pending: Some(token),
            tag,
            ..Default::default()
        };
        self.request(Method::GET, target.path(r, &version), None, w, cx, move |s,result,_,_| {
            if s.releases().review.pending != Some(token) {
                return;
            }
            let data = result.unwrap_or_default();
            let preview = &data["review"]["preview"];
            let valid = target.matches(&data) && s.reviewed_target().as_ref() == Some(&target);
            let review = &mut s.releases_mut().review;
            review.pending = None;
            if valid && preview["release"] == r.name()
                && version_parts(field(preview,"version")).is_some()
                && (version.is_empty() || preview["version"] == version)
            {
                review.preview = data;
            } else {
                review.error = Some(if valid && !field(&data,"reason").is_empty() {
                    string(&data,"reason")
                } else {
                    "Could not load the preview. Check the host, context and version and try again.".into()
                });
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_versions_are_compared_numerically() {
        assert!(version_parts("0.9.10") > version_parts("0.9.9"));
        for v in [
            "",
            "01.2.3",
            "3.4.5.6",
            "v1.2.3",
            "1.2",
            "0.1.1-rc1",
            "1.2.",
        ] {
            assert_eq!(version_parts(v), None);
        }
    }

    #[test]
    fn version_picker_uses_only_successes_and_the_installed_chart() {
        let mut state = State::default();
        let channel = state.channel_mut(Runner);
        channel.latest = Some("1.0.0".into());
        channel.data = json!({"report":{"operations":[
            {"stage":"succeeded","version":"0.9.10"},
            {"stage":"succeeded","version":"0.9.9"},
            {"stage":"succeeded","version":"1.0.0"},
            {"stage":"upgrade_failed","version":"0.9.11"}
        ]}});
        let list = json!({"review":{"installed":[{"release":"vesper-runner","version":"0.9.9"}]}});
        assert_eq!(state.version_options(Runner, &list), ["0.9.10", "0.9.9"]);
        assert!(state.version_options(Control, &list).is_empty());
    }

    #[test]
    fn only_runner_can_install_or_redeploy_with_a_tag() {
        for r in ALL {
            let mut review = Review {
                preview: json!({"review":{"preview":{"version":"0.7.3","changes":[]}}}),
                ..Default::default()
            };
            assert_eq!(review.blocked_reason(r).is_none(), r == Runner);
            review.preview["review"]["installed"] =
                json!([{"release":r.name(),"version":"0.7.3","status":"deployed"}]);
            assert!(review.blocked_reason(r).is_some());
            review.tag = "new-build".into();
            assert_eq!(review.blocked_reason(r).is_none(), r == Runner);
            review.preview["review"]["preview"]["version"] = json!("0.7.4");
            assert!(review.blocked_reason(r).is_none());
            review.preview["review"]["installed"][0]["status"] = json!("failed");
            assert!(review.blocked_reason(r).is_some());
        }
    }

    #[test]
    fn full_target_must_match_and_query_values_are_encoded() {
        let t = Target {
            node: "a/b".into(),
            context: "dev & prod".into(),
        };
        let response = json!({"node_id":"a/b","context":"dev & prod","namespace":"vesper"});
        assert!(t.matches(&response));
        for field in ["node_id", "context", "namespace"] {
            let mut stale = response.clone();
            stale[field] = json!("other");
            assert!(!t.matches(&stale));
        }
        assert_eq!(
            t.path(Control, "0.9.1"),
            "/api/v1/k8s/releases?node_id=a%2Fb&context=dev+%26+prod&release=vesper&version=0.9.1"
        );
    }
}
