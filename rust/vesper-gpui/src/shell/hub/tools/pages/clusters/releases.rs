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
    expanded: bool,
    tag: String,
}

#[derive(Debug, Clone, Default)]
pub(super) struct State {
    channels: [Channel; 2],
    review: Review,
    filter: Option<Release>,
    oldest_first: bool,
    pub(super) versions: [Option<Entity<InputState>>; 2],
    pub(super) image: Option<Entity<InputState>>,
}

impl State {
    #[cfg(all(test, feature = "snapshots"))]
    pub(super) fn preview_for_test(&self) -> &Value {
        &self.review.preview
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

fn version_parts(v: &str) -> Option<[u64; 3]> {
    let mut parts = v.split('.');
    let mut next = || {
        let field = parts.next()?;
        if field.len() > 1 && field.starts_with('0') || !field.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        field.parse().ok()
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
            if !target.matches(self.hub.data.get(KEY).unwrap_or(&Value::Null)) {
                st.releases = State::default();
                st.releases.init_inputs(w, cx);
                st.dialog = None;
            }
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
                *self.releases_mut().channel_mut(r) = Channel::default();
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
        let tag = if r == Runner && self.can_change(r) {
            st.image
                .as_ref()
                .map(|v| v.read(cx).value().trim().to_owned())
                .unwrap_or_default()
        } else {
            String::new()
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
        self.request(Method::GET,target.path(r,&version),None,w,cx,move|s,result,_,_|{
            if s.releases().review.pending!=Some(token){return}
            let data=result.unwrap_or_default();
            let preview=&data["review"]["preview"];
            let valid=target.matches(&data)&&s.reviewed_target().as_ref()==Some(&target);
            let review=&mut s.releases_mut().review;
            review.pending=None;
            if valid && preview["release"]==r.name() && version_parts(field(preview,"version")).is_some() && (version.is_empty()||preview["version"]==version){
                review.preview=data;
            }else{
                review.error=Some(if valid&&!field(&data,"reason").is_empty(){string(&data,"reason")}else{"Could not load the preview. Check the host, context and version and try again.".into()});
            }
        });
    }
}
