//! Optional features a workspace can turn off in Settings → Workspace →
//! Features. With one off, the desktop leaves its screens and buttons out of
//! navigation, the way the server leaves its tools out of chats. Its data
//! stays, so a restored tab or a link to one still opens.
use std::collections::BTreeSet;

use serde_json::Value;
use vesper_transport::Method;

use super::*;

pub(in crate::shell) const READER: &str = "reader";
pub(in crate::shell) const LEARNING: &str = "learning";
pub(in crate::shell) const RECORDER: &str = "recorder";
pub(in crate::shell) const HTTP: &str = "http";
pub(in crate::shell) const TRIGGERS: &str = "triggers";
pub(in crate::shell) const FOLDER_SYNC: &str = "folder_sync";
pub(in crate::shell) const WAR_ROOM: &str = "war_room";
pub(in crate::shell) const CLUSTERS: &str = "clusters";
pub(in crate::shell) const EVALS: &str = "evals";

/// The optional features this workspace has off, by key. Nothing is off
/// until `GET /api/v1/features` answers, or against a server without the
/// switch, so a slow or older server never hides a screen.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::shell) struct Features {
    off: BTreeSet<String>,
}

impl Features {
    /// Reads a `{"features": [{"key", "enabled"}]}` response; None for
    /// anything else. Only an explicit `"enabled": false` turns one off.
    pub(in crate::shell) fn from_response(v: &Value) -> Option<Self> {
        let rows = v["features"].as_array()?;
        Some(Self {
            off: rows
                .iter()
                .filter(|f| f["enabled"] == false)
                .filter_map(|f| f["key"].as_str())
                .map(str::to_owned)
                .collect(),
        })
    }

    pub(in crate::shell) fn on(&self, key: &str) -> bool {
        !self.off.contains(key)
    }

    /// Whether `route`'s screen belongs in navigation.
    pub(in crate::shell) fn shows(&self, route: hub::Route) -> bool {
        route.feature().is_none_or(|key| self.on(key))
    }
}

impl Workspace {
    pub(in crate::shell) fn feature_on(&self, key: &str) -> bool {
        self.features.on(key)
    }

    pub(in crate::shell) fn shows(&self, route: hub::Route) -> bool {
        self.features.shows(route)
    }

    /// Asks the server which optional features are off, showing everything
    /// until it answers. A failed request (an older server, say) leaves
    /// everything showing.
    pub(in crate::shell) fn refresh_features(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.features != Features::default() {
            self.features = Features::default();
            cx.set_menus(toolbar::menus(&self.features));
        }
        self.request(
            Method::GET,
            "/api/v1/features".into(),
            None,
            w,
            cx,
            |s, r, _, cx| {
                if let Ok(v) = r {
                    s.set_features(&v, cx)
                }
            },
        )
    }

    /// Takes a features response (from the request above, or Settings after
    /// a toggle) and rebuilds the menus when it changed anything.
    pub(in crate::shell) fn set_features(&mut self, v: &Value, cx: &mut Context<Self>) {
        let Some(features) = Features::from_response(v) else {
            return;
        };
        if features != self.features {
            cx.set_menus(toolbar::menus(&features));
            self.features = features;
            cx.notify()
        }
    }
}

#[cfg(test)]
impl Features {
    pub(in crate::shell) fn with_off(keys: &[&str]) -> Self {
        Self {
            off: keys.iter().map(|k| (*k).to_owned()).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hub::{Destination, Route};
    use serde_json::json;

    #[test]
    fn only_an_explicit_off_hides_a_screen() {
        let v = json!({"features": [
            {"key": "recorder", "enabled": false},
            {"key": "evals", "enabled": true},
            {"key": "war_room"}
        ]});
        let f = Features::from_response(&v).unwrap();
        assert!(!f.shows(Route::Page(Destination::Recorder)));
        assert!(f.shows(Route::Page(Destination::Evals)));
        assert!(f.shows(Route::War));
        assert!(f.shows(Route::Page(Destination::Calendar)));
        assert!(Features::from_response(&json!({"error": "not found"})).is_none());
        assert!(Features::default().shows(Route::Page(Destination::Recorder)));
    }

    #[test]
    fn every_optional_screen_names_a_server_feature() {
        let keys = [
            READER,
            LEARNING,
            RECORDER,
            HTTP,
            TRIGGERS,
            FOLDER_SYNC,
            WAR_ROOM,
            CLUSTERS,
            EVALS,
        ];
        let routes = Destination::ALL
            .iter()
            .map(|&d| Route::Page(d))
            .chain([Route::War]);
        for route in routes {
            if let Some(key) = route.feature() {
                assert!(keys.contains(&key), "{route:?} names unknown {key}");
            }
        }
        // The server's catalog (vesper-harness `OptionalFeature`) uses the
        // same keys; the OpenAPI enum `WorkspaceFeatureKey` lists them.
        let spec = include_str!("../../../../api/openapi.yaml");
        let (_, schema) = spec.split_once("WorkspaceFeatureKey:").unwrap();
        let listed: Vec<&str> = schema
            .lines()
            .find_map(|l| l.trim().strip_prefix("enum:"))
            .unwrap()
            .trim_matches(|c: char| c == '[' || c == ']' || c.is_whitespace())
            .split(',')
            .map(str::trim)
            .collect();
        assert_eq!(listed, keys, "WorkspaceFeatureKey and this list drifted");
    }
}
