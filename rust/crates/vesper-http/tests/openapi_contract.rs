//! OpenAPI contract tests for `vesper-http`.
//!
//! Verifies that:
//! 1. `vesper_http::registered_openapi_routes()` contains no duplicate
//!    `(method, path)` registrations.
//! 2. Every `(method, path)` registered in `vesper-http` exists in
//!    `api/openapi.yaml` (normalizing `{param}` names).
//! 3. `vesper_http::router` builds cleanly and serves `/api/v1/health`
//!    without requiring a live Postgres instance.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_yaml::Value;
use sqlx::postgres::PgPoolOptions;
use tower::ServiceExt as _;
use vesper_core::blob;
use vesper_http::{AppState, registered_openapi_routes, router};
use vesper_realtime::hub::Hub;

const HTTP_METHODS: &[&str] = &["get", "post", "put", "patch", "delete", "head", "options"];

/// Owner-auth endpoints mounted under `/api/v1/auth/*` in `vesper_http::lib`
/// that are not part of the public `api/openapi.yaml` contract.
const NON_OPENAPI_AUTH_ROUTES: &[(&str, &str)] = &[
    ("GET", "/auth/status"),
    ("POST", "/auth/setup"),
    ("POST", "/auth/login"),
    ("POST", "/auth/password"),
    ("POST", "/auth/device-token"),
    ("POST", "/auth/passkeys/enroll/start"),
    ("POST", "/auth/passkeys/enroll/finish"),
    ("POST", "/auth/passkeys/login/start"),
    ("POST", "/auth/passkeys/login/finish"),
];

fn openapi_yaml_path() -> PathBuf {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let candidates = [
        manifest_dir.join("../../../api/openapi.yaml"),
        manifest_dir.join("../../api/openapi.yaml"),
    ];
    for candidate in &candidates {
        if candidate.exists() {
            return candidate.clone();
        }
    }
    panic!(
        "could not locate api/openapi.yaml from CARGO_MANIFEST_DIR={}",
        manifest_dir.display()
    );
}

/// Normalizes path parameter names (`{id}`, `{chat_id}`, etc.) to `{}` so
/// parameter naming differences don't mask structural route parity.
fn normalize_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    let mut in_param = false;
    for ch in path.chars() {
        match ch {
            '{' => {
                in_param = true;
                out.push('{');
            }
            '}' => {
                in_param = false;
                out.push('}');
            }
            _ if in_param => {}
            other => out.push(other),
        }
    }
    out
}

fn load_openapi_routes() -> BTreeSet<(String, String)> {
    let path = openapi_yaml_path();
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
    let doc: Value = serde_yaml::from_str(&raw)
        .unwrap_or_else(|e| panic!("failed to parse {}: {e}", path.display()));

    let paths = doc
        .get("paths")
        .and_then(Value::as_mapping)
        .expect("api/openapi.yaml missing top-level `paths` mapping");

    let mut routes = BTreeSet::new();
    for (k, v) in paths {
        let Some(raw_path) = k.as_str() else {
            continue;
        };
        let Some(ops) = v.as_mapping() else {
            continue;
        };
        let norm_path = normalize_path(raw_path);
        for (method_key, _) in ops {
            let Some(m) = method_key.as_str() else {
                continue;
            };
            let lower = m.to_ascii_lowercase();
            if HTTP_METHODS.contains(&lower.as_str()) {
                routes.insert((lower.to_ascii_uppercase(), norm_path.clone()));
            }
        }
    }
    routes
}

#[test]
fn registered_routes_have_no_duplicates() {
    let registered = registered_openapi_routes();
    assert!(
        !registered.is_empty(),
        "registered_openapi_routes() should not be empty"
    );

    let mut seen: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    for (method, path) in registered {
        let key = (method.to_ascii_uppercase(), normalize_path(path));
        seen.entry(key).or_default().push(path.to_owned());
    }

    let duplicates: Vec<String> = seen
        .into_iter()
        .filter(|(_, paths)| paths.len() > 1)
        .map(|((method, norm), paths)| format!("{method} {norm} (registered as {paths:?})"))
        .collect();

    assert!(
        duplicates.is_empty(),
        "duplicate (method, path) entries in registered_openapi_routes():\n{}",
        duplicates.join("\n")
    );
}

#[test]
fn registered_routes_exist_in_openapi_spec() {
    let spec_routes = load_openapi_routes();
    assert!(
        !spec_routes.is_empty(),
        "api/openapi.yaml should contain paths"
    );

    let mut missing = Vec::new();
    for (method, path) in registered_openapi_routes() {
        let method_upper = method.to_ascii_uppercase();
        if NON_OPENAPI_AUTH_ROUTES
            .iter()
            .any(|(m, p)| *m == method_upper && *p == path)
        {
            continue;
        }
        let key = (method_upper, normalize_path(path));
        if !spec_routes.contains(&key) {
            missing.push(format!("{} {} (normalized: {})", key.0, path, key.1));
        }
    }

    assert!(
        missing.is_empty(),
        "routes registered in vesper-http but missing from api/openapi.yaml:\n{}",
        missing.join("\n")
    );
}

#[test]
fn all_openapi_spec_routes_are_registered() {
    let spec_routes = load_openapi_routes();
    let registered: BTreeSet<(String, String)> = registered_openapi_routes()
        .into_iter()
        .map(|(m, p)| (m.to_ascii_uppercase(), normalize_path(p)))
        .collect();

    let unimplemented: Vec<String> = spec_routes
        .iter()
        .filter(|key| !registered.contains(*key))
        .map(|(m, p)| format!("{m} {p}"))
        .collect();

    assert!(
        unimplemented.is_empty(),
        "routes in api/openapi.yaml not registered in vesper-http ({} missing):\n{}",
        unimplemented.len(),
        unimplemented.join("\n")
    );
}

#[tokio::test]
async fn router_builds_and_serves_health_without_db() {
    let pool = PgPoolOptions::new()
        .connect_lazy("postgres://vesper:vesper@127.0.0.1:1/vesper")
        .expect("lazy pool creation should not connect");
    let tmp = tempfile::tempdir().expect("create temp blob dir");
    let blobs = Arc::new(blob::Store::with_dir(tmp.path(), Vec::new()));
    let mut state = AppState::new(pool, Hub::new(), blobs, "test");
    state.checks = Arc::from([]);

    let app = router(state);
    let resp = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .expect("health request");

    assert_eq!(resp.status(), StatusCode::OK);
}
