//! Differential test: replays the request table in
//! `testdata/docker_guard_golden.json` through the Rust guard and requires
//! the status, body, Builder-Version header and every request forwarded to
//! the engine to match what the original (Go) guard produced for the same table (the
//! file is that guard's own output, generated once with the same fake
//! engine, temp-dir layout and request bytes).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod docker_support;

use std::collections::BTreeMap;
use std::os::unix::fs::symlink;
use std::sync::Arc;

use docker_support::{FakeEngine, raw_request};
use serde::Deserialize;
use tokio_util::sync::CancellationToken;
use vesper_guest_agent::docker::bind::BindPolicy;
use vesper_guest_agent::docker::gojson::{Object, Value, unmarshal};
use vesper_guest_agent::docker::gourl::path_escape;
use vesper_guest_agent::docker::guard::{DockerGuard, MAX_GUARD_BODY, cleanup_docker_turn};

#[derive(Debug, Deserialize)]
struct Case {
    name: String,
    guard: String,
    method: String,
    target: String,
    body: String,
    status: i32,
    response: String,
    builder_version: String,
    engine: Option<Vec<String>>,
}

/// Cases where the Go guard panics (the connection drops with no answer),
/// with the one request the port forwards instead.
const GO_PANICS: &[(&str, &str)] = &[(
    // json.Unmarshal of "null" nils Go's filters map, which it then writes
    // to. The port lists only the turn's own containers.
    "list null",
    "GET /v1.47/containers/json?filters=%7B%22label%22%3A%5B%22dev.vesper.proxy%3Drun-1%22%5D%7D",
)];

/// Cases hyper's request parsing answers differently from Go's (see the
/// `docker` module docs): the Go status, then the port's. The port never
/// forwards any of them.
const PARSER_DIVERGENCES: &[(&str, i32, i32)] = &[
    // http::Uri reads "http://docker" as path "/", where Go's path is empty.
    ("abs form no path", 400, 403),
    // http::Uri refuses these bytes unescaped; Go routes (and scopes) them.
    ("angle brackets in path", 404, 400),
    ("raw json query", 200, 400),
];

fn seed(engine: &FakeEngine) {
    let parse = |s: &str| unmarshal(s.as_bytes()).unwrap();
    let mut st = engine.state.lock().unwrap();
    st.containers.insert(
        "svc".into(),
        parse(r#"{"Image":"postgres"}"#).as_object().cloned(),
    );
    st.networks.insert(
        "vesper-svc-run-1".into(),
        parse(r#"{"Name":"vesper-svc-run-1"}"#).as_object().cloned(),
    );
    st.volumes.insert("svcvol".into(), Some(Object::new()));
    for (name, img) in [
        (
            "postgres:17-alpine",
            r#"{"RepoDigests":["postgres@sha256:abc"]}"#,
        ),
        ("ghcr.io/org/app:1.0", r#"{"Id":"sha256:123"}"#),
        (
            "turnimg:1",
            r#"{"Config":{"Labels":{"dev.vesper.proxy":"run-9"}}}"#,
        ),
        ("local:1", r#"{"Id":"x"}"#),
        (
            "badimg:1",
            r#"{"Config":{"Labels":{"dev.vesper.proxy":5}}}"#,
        ),
    ] {
        st.images.insert(name.into(), parse(img));
    }
}

#[tokio::test]
async fn rust_guard_matches_go_golden() {
    let golden: Vec<Case> =
        serde_json::from_str(include_str!("../testdata/docker_guard_golden.json"))
            .expect("golden file");

    let ws_dir = tempfile::tempdir().unwrap();
    let scratch_dir = tempfile::tempdir().unwrap();
    let ws = std::fs::canonicalize(ws_dir.path()).unwrap();
    let scratch = std::fs::canonicalize(scratch_dir.path()).unwrap();
    std::fs::create_dir_all(ws.join("src")).unwrap();
    std::fs::write(ws.join("file.txt"), "x").unwrap();
    symlink("/etc", ws.join("etc-link")).unwrap();
    symlink("..", ws.join("rel-out")).unwrap();
    symlink("src", ws.join("in-link")).unwrap();
    std::fs::create_dir_all(scratch.join("mine")).unwrap();
    symlink(ws.join("src"), scratch.join("mine").join("abs-link")).unwrap();
    let ws = ws.to_string_lossy().into_owned();
    let scratch = scratch.to_string_lossy().into_owned();

    let engine = FakeEngine::new();
    seed(&engine);
    // SAFETY: getuid has no preconditions.
    let uid = unsafe { libc::getuid() };
    let mut guards: BTreeMap<&str, Arc<DockerGuard>> = BTreeMap::new();
    for (name, key, uid) in [
        ("a", "run-1", uid),
        ("b", "run-2", uid),
        ("c", "run-3", uid),
        ("d", "run-4", uid),
        ("u", "run-1", uid + 1),
    ] {
        let policy = BindPolicy {
            workspace: ws.clone(),
            scratch: scratch.clone(),
            uid,
        };
        let g = DockerGuard::new(key, engine.clone()).with_binds(policy);
        guards.insert(name, Arc::new(g));
    }

    let mut ids: BTreeMap<String, String> = BTreeMap::new();
    let expand = |s: &str, ids: &BTreeMap<String, String>| -> String {
        if s == "${BIG}" {
            return format!(r#"{{"Name":"{}"}}"#, "a".repeat(MAX_GUARD_BODY));
        }
        let mut s = s.replace("${WS}", &ws).replace("${SCRATCH}", &scratch);
        for (name, id) in ids {
            s = s.replace(&format!("${{ID:{name}}}"), id);
        }
        s
    };
    let ws_escaped = path_escape(ws.as_bytes());
    let unexpand = |s: &str| {
        s.replace(&ws_escaped, "${WS_ESCAPED}")
            .replace(&ws, "${WS}")
            .replace(&scratch, "${SCRATCH}")
    };

    let mut mismatches = Vec::new();
    for case in &golden {
        engine.state.lock().unwrap().wire.clear();
        let (status, response, builder_version) = if case.method == "CLEANUP" {
            let key = if case.guard == "a" { "run-1" } else { "run-2" };
            let res = cleanup_docker_turn(engine.as_ref(), key, &CancellationToken::new()).await;
            (0, res.err().unwrap_or_default(), String::new())
        } else {
            let guard = &guards[case.guard.as_str()];
            let body = expand(&case.body, &ids);
            let target = expand(&case.target, &ids);
            let res = raw_request(guard, &case.method, &target, body.as_bytes()).await;
            if let Some(id) = res
                .json()
                .as_object()
                .and_then(|o| o.get("Id"))
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
            {
                ids.insert(case.name.clone(), id.to_owned());
            }
            let bv = res.header("builder-version").unwrap_or("").to_owned();
            (
                i32::from(res.status),
                String::from_utf8_lossy(&res.body).into_owned(),
                bv,
            )
        };
        let engine_calls: Vec<String> = engine
            .state
            .lock()
            .unwrap()
            .wire
            .iter()
            .map(|w| unexpand(w))
            .collect();
        let response = unexpand(&response);

        if let Some((_, ours)) = GO_PANICS.iter().find(|(n, _)| *n == case.name) {
            assert_eq!(
                case.status, -1,
                "{}: Go no longer panics; drop it from GO_PANICS",
                case.name
            );
            assert_eq!(status, 200, "{}", case.name);
            assert_eq!(engine_calls, vec![(*ours).to_owned()], "{}", case.name);
            continue;
        }
        if let Some((_, go, ours)) = PARSER_DIVERGENCES.iter().find(|(n, _, _)| *n == case.name) {
            assert_eq!(case.status, *go, "{}: Go's answer changed", case.name);
            assert_eq!(status, *ours, "{}: {response}", case.name);
            assert!(
                engine_calls.is_empty(),
                "{}: reached the engine: {engine_calls:?}",
                case.name
            );
            continue;
        }
        if status != case.status
            || response != case.response
            || builder_version != case.builder_version
            || Some(&engine_calls) != case.engine.as_ref()
        {
            mismatches.push(format!(
                "case {:?} ({} {}):\n  go:   {} {:?} bv={:?}\n        engine {:?}\n  rust: {} {:?} bv={:?}\n        engine {:?}",
                case.name,
                case.method,
                case.target,
                case.status,
                case.response,
                case.builder_version,
                case.engine,
                status,
                response,
                builder_version,
                engine_calls
            ));
        }
    }
    assert!(
        mismatches.is_empty(),
        "{} of {} cases differ from the Go guard:\n{}",
        mismatches.len(),
        golden.len(),
        mismatches.join("\n")
    );
}
