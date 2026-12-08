//! Bind pinning with real mounts. It needs root (mount(2) and
//! /run/vesper-binds), so it passes vacuously elsewhere; the resolution
//! rules themselves are covered without root by docker_guard.rs and the
//! golden test.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod docker_support;

use std::sync::Arc;

use docker_support::{FakeEngine, raw_request};
use vesper_guest_agent::docker::bind::BindPolicy;
use vesper_guest_agent::docker::gojson::Value;
use vesper_guest_agent::docker::guard::DockerGuard;

#[tokio::test]
async fn pins_binds_with_real_mounts_as_root() {
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } != 0 {
        return;
    }
    let engine = FakeEngine::new();
    let ws_dir = tempfile::tempdir().unwrap();
    let scratch_dir = tempfile::tempdir().unwrap();
    let ws = std::fs::canonicalize(ws_dir.path()).unwrap();
    std::fs::create_dir_all(ws.join("src")).unwrap();
    std::fs::write(ws.join("src").join("marker"), "pinned").unwrap();
    let bind_root = format!("/run/vesper-binds/test-{}", std::process::id());
    let guard = Arc::new(
        DockerGuard::new("run-1", engine.clone())
            .with_binds(BindPolicy {
                workspace: ws.to_string_lossy().into_owned(),
                scratch: scratch_dir.path().to_string_lossy().into_owned(),
                uid: 0,
            })
            .with_bind_root(&bind_root),
    );
    let body = format!(
        r#"{{"Image":"x","HostConfig":{{"Binds":["{}/src:/w"]}}}}"#,
        ws.display()
    );
    let res = raw_request(&guard, "POST", "/v1.47/containers/create", body.as_bytes()).await;
    assert_eq!(res.status, 201, "{}", String::from_utf8_lossy(&res.body));
    let id = res
        .json()
        .as_object()
        .unwrap()
        .get("Id")
        .and_then(Value::as_str)
        .unwrap()
        .to_owned();
    let created = engine.container_body(&id);
    let source = created
        .get("HostConfig")
        .and_then(Value::as_object)
        .and_then(|h| h.get("Mounts"))
        .and_then(Value::as_array)
        .and_then(|m| m[0].as_object().cloned())
        .and_then(|m| m.get("Source").and_then(Value::as_str).map(str::to_owned))
        .unwrap();
    assert_eq!(source, format!("{bind_root}/1"));
    // The pin shows the validated directory even if the path is swapped.
    std::fs::rename(ws.join("src"), ws.join("moved")).unwrap();
    std::os::unix::fs::symlink("/etc", ws.join("src")).unwrap();
    assert_eq!(
        std::fs::read_to_string(format!("{source}/marker")).unwrap(),
        "pinned"
    );

    guard.unmount_binds();
    assert!(
        !std::path::Path::new(&bind_root).exists(),
        "pins survived unmount"
    );
}
