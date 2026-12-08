//! docker_guard_test.go, case for case, against the in-memory fake engine
//! and the real HTTP server code.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod docker_support;

use std::os::unix::fs::symlink;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use docker_support::{FakeEngine, raw_request};
use serde_json::json;
use tokio_util::sync::CancellationToken;
use vesper_guest_agent::docker::bind::BindPolicy;
use vesper_guest_agent::docker::gojson::{Object, Value, unmarshal};
use vesper_guest_agent::docker::gourl::parse_query;
use vesper_guest_agent::docker::guard::{DockerGuard, cleanup_docker_turn};
use vesper_guest_agent::docker::valid_guard_key;

const LABEL: &str = "dev.vesper.proxy";

struct Client {
    guard: Arc<DockerGuard>,
}

impl Client {
    fn new(key: &str, engine: &Arc<FakeEngine>) -> Client {
        Client {
            guard: Arc::new(DockerGuard::new(key, engine.clone())),
        }
    }

    /// One Engine call through the guard: the status and the decoded body.
    async fn send(
        &self,
        method: &str,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> (u16, Value) {
        let raw = body.map(|b| b.to_string()).unwrap_or_default();
        self.raw(method, path, &raw).await
    }

    async fn raw(&self, method: &str, path: &str, body: &str) -> (u16, Value) {
        let res = raw_request(
            &self.guard,
            method,
            &format!("/v1.47{path}"),
            body.as_bytes(),
        )
        .await;
        (res.status, res.json())
    }
}

fn id_of(v: &Value) -> String {
    v.as_object()
        .and_then(|o| o.get("Id"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn labels_of(body: &Object) -> Object {
    body.get("Labels")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

fn get<'a>(o: &'a Object, k: &str) -> Option<&'a Value> {
    o.get(k)
}

fn s(v: Option<&Value>) -> Option<&str> {
    v.and_then(Value::as_str)
}

#[tokio::test]
async fn labels_what_the_turn_creates() {
    let engine = FakeEngine::new();
    let c = Client::new("run-1", &engine);
    let (code, out) = c
        .send(
            "POST",
            "/containers/create",
            Some(json!({"Image": "postgres", "Labels": {"com.docker.compose.project": "app"}})),
        )
        .await;
    assert_eq!(code, 201, "create: {out:?}");
    let labels = labels_of(&engine.container_body(&id_of(&out)));
    assert_eq!(s(labels.get(LABEL)), Some("run-1"), "{labels:?}");
    assert_eq!(
        s(labels.get("com.docker.compose.project")),
        Some("app"),
        "{labels:?}"
    );
    assert_eq!(
        c.send("POST", "/networks/create", Some(json!({"Name": "appnet"})))
            .await
            .0,
        201
    );
    assert_eq!(
        c.send("POST", "/volumes/create", Some(json!({"Name": "pgdata"})))
            .await
            .0,
        201
    );
    let st = engine.state.lock().unwrap();
    let net = st.networks["appnet"].clone().unwrap_or_default();
    let vol = st.volumes["pgdata"].clone().unwrap_or_default();
    assert_eq!(s(labels_of(&net).get(LABEL)), Some("run-1"));
    assert_eq!(s(labels_of(&vol).get(LABEL)), Some("run-1"));
}

#[tokio::test]
async fn cleanup_removes_only_that_turns_objects() {
    let engine = FakeEngine::new();
    let mine = Client::new("run-1", &engine);
    let other = Client::new("run-2", &engine);
    let (_, a) = mine
        .send("POST", "/containers/create", Some(json!({"Image": "x"})))
        .await;
    let (_, b) = other
        .send("POST", "/containers/create", Some(json!({"Image": "x"})))
        .await;
    mine.send("POST", "/networks/create", Some(json!({"Name": "n1"})))
        .await;
    mine.send("POST", "/volumes/create", Some(json!({"Name": "v1"})))
        .await;
    // Started by the host on the raw socket (a run service): never the turn's.
    engine.state.lock().unwrap().containers.insert(
        "svc".into(),
        unmarshal(br#"{"Image":"postgres"}"#)
            .unwrap()
            .as_object()
            .cloned(),
    );

    cleanup_docker_turn(engine.as_ref(), "run-1", &CancellationToken::new())
        .await
        .unwrap();
    let st = engine.state.lock().unwrap();
    assert!(
        !st.containers.contains_key(&id_of(&a)),
        "the turn's container survived cleanup"
    );
    assert!(
        st.containers.contains_key(&id_of(&b)),
        "cleanup removed another turn's container"
    );
    assert!(
        st.containers.contains_key("svc"),
        "cleanup removed a service container"
    );
    assert!(
        st.networks.is_empty() && st.volumes.is_empty(),
        "networks/volumes survived cleanup"
    );
    drop(st);
    assert!(
        engine.reached(&format!("DELETE /containers/{}?force=1&v=1", id_of(&a))),
        "containers must be removed with force and their anonymous volumes"
    );
}

#[test]
fn guard_keys() {
    for ok in ["0a1b2c3d-4e5f-6789-abcd-ef0123456789-3", "turn-1"] {
        assert!(valid_guard_key(ok), "{ok} should be a valid key");
    }
    let long = "a".repeat(200);
    for bad in ["", "../raw", "a/b", ".hidden", long.as_str()] {
        assert!(!valid_guard_key(bad), "{bad} should be refused as a key");
    }
}

/// A guard whose bind roots are temp dirs: workspace and scratch, with
/// scratch/mine owned by the test's user.
struct Sandbox {
    client: Client,
    ws: String,
    scratch: String,
    _dirs: (tempfile::TempDir, tempfile::TempDir),
}

fn uid() -> u32 {
    // SAFETY: getuid has no preconditions.
    unsafe { libc::getuid() }
}

fn sandbox_guard(engine: &Arc<FakeEngine>) -> Sandbox {
    let ws_dir = tempfile::tempdir().unwrap();
    let scratch_dir = tempfile::tempdir().unwrap();
    // Resolved, so expectations match through symlinked temp roots.
    let ws = std::fs::canonicalize(ws_dir.path()).unwrap();
    let scratch = std::fs::canonicalize(scratch_dir.path()).unwrap();
    std::fs::create_dir_all(ws.join("src")).unwrap();
    std::fs::create_dir_all(scratch.join("mine")).unwrap();
    // A symlink in the checkout must not lead a bind out of it.
    symlink("/etc", ws.join("etc-link")).unwrap();
    let ws = ws.to_string_lossy().into_owned();
    let scratch = scratch.to_string_lossy().into_owned();
    let policy = BindPolicy {
        workspace: ws.clone(),
        scratch: scratch.clone(),
        uid: uid(),
    };
    Sandbox {
        client: Client {
            guard: Arc::new(DockerGuard::new("run-1", engine.clone()).with_binds(policy)),
        },
        ws,
        scratch,
        _dirs: (ws_dir, scratch_dir),
    }
}

#[tokio::test]
async fn refuses_escapes_from_the_vm() {
    let engine = FakeEngine::new();
    let sb = sandbox_guard(&engine);
    let (c, ws, scratch) = (&sb.client, &sb.ws, &sb.scratch);
    let cases: Vec<(&str, serde_json::Value)> = vec![
        // The three a 2026-11-17 probe got past the old denylist:
        (
            "local-driver bind volume",
            json!({"Mounts": [{"Type": "volume", "Target": "/h", "VolumeOptions": {"DriverConfig": {"Name": "local",
                "Options": {"type": "none", "o": "bind", "device": "/home/node"}}}}]}),
        ),
        (
            "seccomp unconfined",
            json!({"SecurityOpt": ["seccomp=unconfined"]}),
        ),
        (
            "apparmor unconfined",
            json!({"SecurityOpt": ["apparmor=unconfined"]}),
        ),
        ("cgroupns host", json!({"CgroupnsMode": "host"})),
        ("privileged", json!({"Privileged": true})),
        ("host network", json!({"NetworkMode": "host"})),
        ("another's network", json!({"NetworkMode": "container:abc"})),
        (
            "service network",
            json!({"NetworkMode": "vesper-svc-run-1"}),
        ),
        ("host pid", json!({"PidMode": "host"})),
        ("cap add", json!({"CapAdd": ["SYS_ADMIN"]})),
        ("devices", json!({"Devices": [{"PathOnHost": "/dev/vda"}]})),
        ("runtime", json!({"Runtime": "runc-unsafe"})),
        ("cgroup parent", json!({"CgroupParent": "/"})),
        ("volume driver", json!({"VolumeDriver": "local"})),
        ("volumes from", json!({"VolumesFrom": ["svc"]})),
        ("bind /etc", json!({"Binds": ["/etc:/hostetc"]})),
        (
            "bind dotdot",
            json!({"Binds": [format!("{ws}/../../etc:/e")]}),
        ),
        (
            "bind via symlink",
            json!({"Binds": [format!("{ws}/etc-link:/e")]}),
        ),
        (
            "bind docker socket",
            json!({"Binds": ["/var/run/docker.sock:/var/run/docker.sock"]}),
        ),
        (
            "bind all of scratch",
            json!({"Binds": [format!("{scratch}:/s")]}),
        ),
        (
            "unowned named volume",
            json!({"Binds": ["pgdata:/var/lib/postgresql"]}),
        ),
        (
            "mount bind /",
            json!({"Mounts": [{"Type": "bind", "Source": "/", "Target": "/r"}]}),
        ),
        (
            "mount npipe",
            json!({"Mounts": [{"Type": "npipe", "Source": "x", "Target": "/r"}]}),
        ),
        (
            "mount unowned volume",
            json!({"Mounts": [{"Type": "volume", "Source": "pgdata", "Target": "/r"}]}),
        ),
    ];
    for (name, hc) in cases {
        let (code, out) = c
            .send(
                "POST",
                "/containers/create",
                Some(json!({"Image": "alpine", "HostConfig": hc})),
            )
            .await;
        assert_eq!(code, 403, "{name}: create answered {code} {out:?}");
    }
    let (code, _) = c
        .send(
            "POST",
            "/containers/create",
            Some(json!({"Image": "alpine",
                "NetworkingConfig": {"EndpointsConfig": {"vesper-svc-run-1": {}}}})),
        )
        .await;
    assert_eq!(code, 403, "endpoint on a network the turn didn't create");
    assert!(
        engine.state.lock().unwrap().containers.is_empty(),
        "refused creates reached dockerd"
    );

    // Under /tmp, only what the turn's user owns: root keeps the writable
    // layers of the /nix overlay there.
    let foreign = Client {
        guard: Arc::new(
            DockerGuard::new("run-1", engine.clone()).with_binds(BindPolicy {
                workspace: ws.clone(),
                scratch: scratch.clone(),
                uid: uid() + 1,
            }),
        ),
    };
    let (code, out) = foreign
        .send(
            "POST",
            "/containers/create",
            Some(
                json!({"Image": "alpine", "HostConfig": {"Binds": [format!("{scratch}/mine:/s")]}}),
            ),
        )
        .await;
    assert_eq!(
        code, 403,
        "bind of a /tmp path the turn doesn't own: {out:?}"
    );

    // Volumes can't carry driver options either (the same local-driver bind).
    let (code, _) = c
        .send(
            "POST",
            "/volumes/create",
            Some(json!({"Name": "v", "DriverOpts": {"type": "none", "o": "bind", "device": "/"}})),
        )
        .await;
    assert_eq!(code, 403, "volume with driver options");
    let (code, _) = c
        .send(
            "POST",
            "/networks/create",
            Some(json!({"Name": "n", "Driver": "macvlan"})),
        )
        .await;
    assert_eq!(code, 403, "non-bridge network");
}

#[tokio::test]
async fn rebuilds_allowed_creates() {
    let engine = FakeEngine::new();
    let sb = sandbox_guard(&engine);
    let (c, ws, scratch) = (&sb.client, &sb.ws, &sb.scratch);
    c.send("POST", "/volumes/create", Some(json!({"Name": "pgdata"})))
        .await;
    c.send("POST", "/networks/create", Some(json!({"Name": "appnet"})))
        .await;

    let (code, out) = c
        .send(
            "POST",
            "/containers/create",
            Some(json!({
                "Image": "postgres",
                "HostConfig": {
                    "Binds": [format!("{ws}/src:/app:ro,rshared"), format!("{scratch}/mine:/scratch"), "pgdata:/var/lib/postgresql"],
                    "NetworkMode": "appnet",
                    "PortBindings": {"5432/tcp": [{"HostPort": ""}]},
                    "RestartPolicy": {"Name": "always"},
                    "LogConfig": {"Type": "syslog"},
                },
            })),
        )
        .await;
    assert_eq!(code, 201, "create: {out:?}");
    let body = engine.container_body(&id_of(&out));
    let hc = get(&body, "HostConfig")
        .and_then(Value::as_object)
        .cloned()
        .unwrap();
    let mounts = get(&hc, "Mounts")
        .and_then(Value::as_array)
        .unwrap()
        .to_vec();
    assert_eq!(
        mounts.len(),
        2,
        "path binds should become 2 mounts, got {hc:?}"
    );
    let app = mounts[0].as_object().unwrap();
    assert_eq!(s(app.get("Source")), Some(format!("{ws}/src").as_str()));
    assert_eq!(s(app.get("Target")), Some("/app"));
    assert_eq!(app.get("ReadOnly"), Some(&Value::Bool(true)));
    assert!(app.get("BindOptions").is_none(), "no propagation: {app:?}");
    let binds = get(&hc, "Binds").and_then(Value::as_array).unwrap();
    assert_eq!(binds, &[Value::from("pgdata:/var/lib/postgresql")]);
    assert_eq!(s(hc.get("NetworkMode")), Some("appnet"));
    assert!(hc.get("PortBindings").is_some(), "ports not kept: {hc:?}");
    let rp = hc.get("RestartPolicy").and_then(Value::as_object).unwrap();
    assert_eq!(s(rp.get("Name")), Some("no"));
    assert!(
        hc.get("LogConfig").is_none(),
        "log config not dropped: {hc:?}"
    );
    assert_eq!(
        hc.get("SecurityOpt").and_then(Value::as_array).unwrap(),
        &[Value::from("no-new-privileges")]
    );

    // A plain docker run with the old test's binds still works.
    let (code, out) = c
        .send(
            "POST",
            "/containers/create",
            Some(json!({"Image": "x", "HostConfig": {"Binds": [format!("{ws}:/ws")]}})),
        )
        .await;
    assert_eq!(code, 201, "checkout bind: {out:?}");
}

#[tokio::test]
async fn scopes_calls_to_the_turns_objects() {
    let engine = FakeEngine::new();
    let c = Client::new("run-1", &engine);
    let other = Client::new("run-2", &engine);
    let (_, mine) = c
        .send("POST", "/containers/create", Some(json!({"Image": "x"})))
        .await;
    let (_, theirs) = other
        .send("POST", "/containers/create", Some(json!({"Image": "x"})))
        .await;
    // A run service, started by the host.
    engine.state.lock().unwrap().containers.insert(
        "svc".into(),
        unmarshal(br#"{"Image":"postgres"}"#)
            .unwrap()
            .as_object()
            .cloned(),
    );
    let (id, their_id) = (id_of(&mine), id_of(&theirs));

    for target in [their_id.as_str(), "svc"] {
        let (code, _) = c
            .send(
                "POST",
                &format!("/containers/{target}/exec"),
                Some(json!({"Cmd": ["sh"]})),
            )
            .await;
        assert_eq!(code, 404, "exec into {target}");
        let (code, _) = c
            .send("DELETE", &format!("/containers/{target}"), None)
            .await;
        assert_eq!(code, 404, "delete {target}");
    }
    let (code, _) = c
        .send(
            "POST",
            &format!("/containers/{id}/exec"),
            Some(json!({"Cmd": ["sh"], "Privileged": true})),
        )
        .await;
    assert_eq!(code, 403, "privileged exec");
    let (code, ex) = c
        .send(
            "POST",
            &format!("/containers/{id}/exec"),
            Some(json!({"Cmd": ["sh"]})),
        )
        .await;
    assert_eq!(code, 201, "exec in own container");
    let (code, _) = c
        .send(
            "POST",
            &format!("/exec/{}/start", id_of(&ex)),
            Some(json!({})),
        )
        .await;
    assert!(code < 300, "start own exec: {code}");
    let (_, their_ex) = other
        .send(
            "POST",
            &format!("/containers/{their_id}/exec"),
            Some(json!({"Cmd": ["sh"]})),
        )
        .await;
    let (code, _) = c
        .send(
            "POST",
            &format!("/exec/{}/start", id_of(&their_ex)),
            Some(json!({})),
        )
        .await;
    assert_eq!(code, 404, "start another turn's exec");
    let (code, _) = c
        .send(
            "POST",
            &format!("/containers/{id}/update"),
            Some(json!({"Memory": 0})),
        )
        .await;
    assert_eq!(code, 403, "update");

    c.send("GET", "/containers/json?all=1", None).await;
    assert!(
        engine.reached("GET /containers/json?all=1&filters="),
        "container listing must be filtered to the turn's label"
    );
}

#[tokio::test]
async fn refuses_other_endpoints() {
    let engine = FakeEngine::new();
    let c = Client::new("run-1", &engine);
    for (method, path) in [
        ("POST", "/session"),
        ("POST", "/grpc"),
        ("POST", "/build?version=2"),
        ("POST", "/build?networkmode=host"),
        ("GET", "/plugins"),
        ("POST", "/swarm/init"),
        ("POST", "/containers/prune"),
        ("POST", "/volumes/prune"),
        ("POST", "/images/postgres/tag?repo=x"),
        (
            "POST",
            "/images/create?fromSrc=http://example.com/rootfs.tar",
        ),
        ("GET", "/events"),
    ] {
        let (code, out) = c.send(method, path, None).await;
        assert!(
            code >= 400,
            "{method} {path} answered {code} {out:?}, want refused"
        );
        let bare = path.split('?').next().unwrap();
        assert!(
            !engine.reached(&format!("{method} {bare}")),
            "{method} {path} reached dockerd"
        );
    }
    for (method, path) in [
        ("GET", "/_ping"),
        ("HEAD", "/_ping"),
        ("GET", "/version"),
        ("POST", "/images/create?fromImage=postgres&tag=17"),
        ("GET", "/images/postgres:17/json"),
    ] {
        c.send(method, path, None).await;
        let bare = path.split('?').next().unwrap();
        assert!(
            engine.reached(&format!("{method} {bare}")),
            "{method} {path} wasn't forwarded"
        );
    }
}

#[tokio::test]
async fn labels_builds_and_imports() {
    let engine = FakeEngine::new();
    let c = Client::new("run-1", &engine);
    let (code, _) = c.send("POST", "/build?t=app:dev", None).await;
    assert!(code < 400, "classic build refused: {code}");
    assert!(
        engine.reached("POST /build?labels=%7B%22dev.vesper.proxy%22%3A%22run-1%22%7D"),
        "build must carry the turn's label; engine saw {:?}",
        engine.state.lock().unwrap().seen
    );
    let (code, _) = c
        .send("POST", "/images/create?fromSrc=-&repo=tiny&tag=test", None)
        .await;
    assert!(code < 400, "docker import refused: {code}");
    assert!(
        engine.reached("POST /images/create?changes=LABEL+dev.vesper.proxy%3Drun-1"),
        "import must carry the turn's label; engine saw {:?}",
        engine.state.lock().unwrap().seen
    );

    // The host pulled this for the run's services: a turn can't put its own
    // image under that name for the next turn's services to run.
    engine.state.lock().unwrap().images.insert(
        "postgres:17-alpine".into(),
        unmarshal(br#"{"RepoDigests":["postgres@sha256:abc"]}"#).unwrap(),
    );
    for p in [
        "/images/create?fromSrc=-&repo=postgres&tag=17-alpine",
        "/build?t=postgres:17-alpine",
    ] {
        let (code, _) = c.send("POST", p, None).await;
        assert_eq!(code, 403, "POST {p} over a service image");
    }
    let (code, _) = c.send("DELETE", "/images/postgres:17-alpine", None).await;
    assert_eq!(code, 403, "removing a service image");
    // Re-pulling it from the registry is fine.
    let (code, _) = c
        .send(
            "POST",
            "/images/create?fromImage=postgres&tag=17-alpine",
            None,
        )
        .await;
    assert!(code < 400, "re-pull of a registry image: {code}");
}

#[tokio::test]
async fn blocks_case_insensitive_json_smuggling() {
    let engine = FakeEngine::new();
    let sb = sandbox_guard(&engine);
    let c = &sb.client;
    let (_, mine) = c
        .send(
            "POST",
            "/containers/create",
            Some(json!({"Image": "alpine"})),
        )
        .await;
    let my_id = id_of(&mine);
    c.send("POST", "/networks/create", Some(json!({"Name": "appnet"})))
        .await;
    engine.state.lock().unwrap().containers.insert(
        "svc".into(),
        unmarshal(br#"{"Image":"postgres"}"#)
            .unwrap()
            .as_object()
            .cloned(),
    );

    // Duplicate keys differing only in case must be rejected with 400.
    for (name, raw) in [
        (
            "dup HostConfig/hostconfig",
            r#"{"Image":"alpine","HostConfig":{},"hostconfig":{"Privileged":true}}"#,
        ),
        (
            "dup Labels/labels",
            r#"{"Image":"alpine","Labels":{"a":"1"},"labels":{"b":"2"}}"#,
        ),
        (
            "dup nested Privileged",
            r#"{"Image":"alpine","HostConfig":{"Privileged":false,"privileged":true}}"#,
        ),
    ] {
        let (code, out) = c.raw("POST", "/containers/create", raw).await;
        assert_eq!(code, 400, "{name}: {out:?}");
    }

    // Single differently-cased keys must still be enforced (403), never
    // smuggled past the guard.
    for (name, raw) in [
        (
            "lowercase hostconfig privileged",
            r#"{"Image":"alpine","hostconfig":{"privileged":true}}"#,
        ),
        (
            "lowercase hostconfig binds",
            r#"{"Image":"alpine","hostconfig":{"binds":["/:/host"]}}"#,
        ),
        (
            "lowercase networkingconfig",
            r#"{"Image":"alpine","networkingconfig":{"endpointsconfig":{"vesper-svc-run-1":{}}}}"#,
        ),
        (
            "lowercase mount volumeoptions",
            r#"{"Image":"alpine","hostconfig":{"mounts":[{"type":"volume","target":"/h","volumeoptions":{"driverconfig":{"name":"local","options":{"type":"none","o":"bind","device":"/"}}}}]}}"#,
        ),
    ] {
        let (code, out) = c.raw("POST", "/containers/create", raw).await;
        assert_eq!(code, 403, "{name}: {out:?}");
    }

    // Lowercase exec privileged, network connect container, and volume driveropts.
    let (code, out) = c
        .raw(
            "POST",
            &format!("/containers/{my_id}/exec"),
            r#"{"Cmd":["sh"],"privileged":true}"#,
        )
        .await;
    assert_eq!(code, 403, "lowercase exec privileged: {out:?}");
    let (code, out) = c
        .raw("POST", "/networks/appnet/connect", r#"{"container":"svc"}"#)
        .await;
    assert_eq!(
        code, 404,
        "lowercase network connect to unowned container: {out:?}"
    );
    let (code, out) = c
        .raw(
            "POST",
            "/volumes/create",
            r#"{"Name":"v","driveropts":{"type":"none","o":"bind","device":"/"}}"#,
        )
        .await;
    assert_eq!(code, 403, "lowercase volume driveropts: {out:?}");

    // Unknown top-level keys must never be copied into the forwarded request.
    let (code, created) = c
        .raw(
            "POST",
            "/containers/create",
            r#"{"Image":"alpine","UnknownTopLevel":{"Privileged":true}}"#,
        )
        .await;
    assert_eq!(code, 201, "create with benign unknown key: {created:?}");
    let body = engine.container_body(&id_of(&created));
    assert!(
        body.get("UnknownTopLevel").is_none(),
        "unknown key forwarded: {body:?}"
    );
}

#[tokio::test]
async fn rejects_duplicate_query_params_and_unsafe_host_config() {
    let engine = FakeEngine::new();
    let sb = sandbox_guard(&engine);
    let c = &sb.client;
    for p in [
        "/build?networkmode=bridge&networkmode=host",
        "/build?version=1&version=2",
        "/images/create?fromSrc=-&fromSrc=http://evil.example/a.tar",
    ] {
        let (code, out) = c.send("POST", p, None).await;
        assert_eq!(code, 400, "POST {p}: {out:?}");
    }
    let (code, out) = c
        .send(
            "GET",
            "/containers/json?filters=%7B%7D&filters=%7B%7D",
            None,
        )
        .await;
    assert_eq!(code, 400, "duplicate filters: {out:?}");

    // Negative OomScoreAdj and non-allowlisted Sysctls must be refused.
    for (name, hc) in [
        ("negative OomScoreAdj", json!({"OomScoreAdj": -500})),
        ("huge OomScoreAdj", json!({"OomScoreAdj": 2000})),
        (
            "unsafe sysctl",
            json!({"Sysctls": {"kernel.core_pattern": "|/bin/sh"}}),
        ),
    ] {
        let (code, out) = c
            .send(
                "POST",
                "/containers/create",
                Some(json!({"Image": "alpine", "HostConfig": hc})),
            )
            .await;
        assert_eq!(code, 403, "{name}: {out:?}");
    }

    // Safe OomScoreAdj and allowlisted Sysctl succeed.
    let (code, out) = c
        .send(
            "POST",
            "/containers/create",
            Some(json!({"Image": "alpine", "HostConfig": {"OomScoreAdj": 200, "Sysctls": {"net.core.somaxconn": "1024"}}})),
        )
        .await;
    assert_eq!(code, 201, "safe OomScoreAdj + Sysctl: {out:?}");
}

#[tokio::test]
async fn pins_bind_mounts_via_fd() {
    let engine = FakeEngine::new();
    let ws_dir = tempfile::tempdir().unwrap();
    let scratch_dir = tempfile::tempdir().unwrap();
    let ws = std::fs::canonicalize(ws_dir.path()).unwrap();
    let src_dir = ws.join("app");
    std::fs::create_dir_all(&src_dir).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&calls);
    let guard = DockerGuard::new("run-pin", engine.clone())
        .with_binds(BindPolicy {
            workspace: ws.to_string_lossy().into_owned(),
            scratch: scratch_dir.path().to_string_lossy().into_owned(),
            uid: uid(),
        })
        .with_pin_hook(Box::new(move |fd, is_dir| {
            seen.fetch_add(1, Ordering::SeqCst);
            if fd < 0 || !is_dir {
                return Err(format!("unexpected fd={fd} isDir={is_dir}"));
            }
            Ok("/run/vesper-binds/run-pin/1".to_owned())
        }));
    let c = Client {
        guard: Arc::new(guard),
    };
    let (code, out) = c
        .send(
            "POST",
            "/containers/create",
            Some(json!({"Image": "alpine", "HostConfig": {"Binds": [format!("{}:/work:ro", src_dir.display())]}})),
        )
        .await;
    assert_eq!(code, 201, "create with pinned bind: {out:?}");
    assert_eq!(calls.load(Ordering::SeqCst), 1, "pin hook calls");
    let body = engine.container_body(&id_of(&out));
    let mounts = body
        .get("HostConfig")
        .and_then(Value::as_object)
        .and_then(|h| h.get("Mounts"))
        .and_then(Value::as_array)
        .unwrap()
        .to_vec();
    assert_eq!(mounts.len(), 1);
    assert_eq!(
        s(mounts[0].as_object().unwrap().get("Source")),
        Some("/run/vesper-binds/run-pin/1")
    );
}

#[tokio::test]
async fn rejects_path_traversal_and_dot_segments() {
    let engine = FakeEngine::new();
    let c = Client::new("run-1", &engine);
    for (method, target) in [
        ("POST", "/v1.45/images/../containers/create"),
        ("POST", "/containers/foo/../create"),
        ("POST", "/v1.45/./build"),
        ("POST", "//containers/create"),
        ("POST", "/v1.45//containers/create"),
        ("POST", "/v1.45/%2e%2e/containers/create"),
        ("POST", "/v1.45/%2E%2E/containers/create"),
        ("POST", "/v1.45/images%2f..%2fcontainers/create"),
        ("POST", "/v1.45/containers%2Fcreate"),
        ("POST", "/v1.45/containers%5ccreate"),
        ("POST", "/v1.45/containers/create%00"),
        ("GET", "/v1.45/images/postgres/../../containers/json"),
    ] {
        let res = raw_request(
            &c.guard,
            method,
            target,
            br#"{"Image":"alpine","HostConfig":{"Privileged":true}}"#,
        )
        .await;
        assert_eq!(res.status, 400, "{method} {target}");
    }
    assert!(
        engine.state.lock().unwrap().seen.is_empty(),
        "traversal requests reached dockerd"
    );

    // Legitimate dotted registry image names still work.
    engine.state.lock().unwrap().images.insert(
        "ghcr.io/org/app:1.0".into(),
        unmarshal(br#"{"Id":"sha256:123"}"#).unwrap(),
    );
    let (code, _) = c
        .send("GET", "/images/ghcr.io/org/app:1.0/json", None)
        .await;
    assert_eq!(code, 200, "GET dotted image name");
}

#[tokio::test]
async fn build_query_allowlist() {
    let engine = FakeEngine::new();
    let c = Client::new("run-1", &engine);
    for bad in [
        "/build?remote=http://169.254.169.254/latest/meta-data",
        "/build?cgroupparent=/",
        "/build?securityopt=seccomp=unconfined",
        "/build?extrahosts=host.docker.internal:127.0.0.1",
        "/build?outputs=type=local,dest=/etc",
        "/build?session=abc",
        "/build?shmsize=67108864",
        "/build?unknownparam=1",
        "/build?dockerfile=../../etc/passwd",
        "/build?dockerfile=/etc/passwd",
        "/build?dockerfile=foo%5cbar",
    ] {
        let (code, out) = c.send("POST", bad, None).await;
        assert_eq!(code, 403, "POST {bad}: {out:?}");
    }
    let (code, out) = c.send("POST", "/build?labels=not-json", None).await;
    assert_eq!(code, 400, "invalid labels JSON: {out:?}");
    let (code, out) = c
        .send("POST", "/build?t=app:1;remote=http://evil", None)
        .await;
    assert_eq!(code, 400, "semicolon query: {out:?}");
    let (code, out) = c
        .send(
            "POST",
            "/containers/create?unknown=1",
            Some(json!({"Image": "alpine"})),
        )
        .await;
    assert_eq!(code, 403, "unknown create param: {out:?}");
    let (code, out) = c
        .send("POST", "/images/create?fromImage=alpine&unknown=1", None)
        .await;
    assert_eq!(code, 403, "unknown image param: {out:?}");
    assert!(
        engine.state.lock().unwrap().seen.is_empty(),
        "refused query param requests reached dockerd"
    );

    // Safe build params are forwarded with the turn label stamped and version=1.
    let q = "t=app%3Adev&t=app%3Alatest&dockerfile=docker%2FDockerfile.prod&buildargs=%7B%22GO_VERSION%22%3A%221.24%22%7D\
             &target=builder&nocache=1&pull=1&rm=1&forcerm=1&q=1&labels=%7B%22env%22%3A%22test%22%7D&networkmode=bridge&memory=536870912";
    let (code, out) = c.send("POST", &format!("/build?{q}"), None).await;
    assert!(code < 400, "safe build params: {code} {out:?}");
    assert!(
        engine.reached("POST /build?"),
        "safe build did not reach dockerd"
    );
    let last = engine.state.lock().unwrap().seen.last().cloned().unwrap();
    let forwarded = last.strip_prefix("POST /build?").unwrap();
    let (got, _) = parse_query(forwarded.as_bytes());
    assert_eq!(got.get(b"version"), b"1");
    assert_eq!(got.get(b"dockerfile"), b"docker/Dockerfile.prod");
    assert_eq!(got.get(b"target"), b"builder");
    let labels = unmarshal(got.get(b"labels")).unwrap();
    let labels = labels.as_object().unwrap();
    assert_eq!(s(labels.get("env")), Some("test"));
    assert_eq!(s(labels.get(LABEL)), Some("run-1"));

    // Safe container create query params (name, platform) succeed.
    let (code, out) = c
        .send(
            "POST",
            "/containers/create?name=web&platform=linux/amd64",
            Some(json!({"Image": "alpine"})),
        )
        .await;
    assert_eq!(code, 201, "safe create params: {out:?}");
}

/// Beyond the Go tests: the per-turn cap.
#[tokio::test]
async fn caps_containers_per_turn() {
    let engine = FakeEngine::new();
    let c = Client::new("run-1", &engine);
    for i in 0..20 {
        let (code, out) = c
            .send("POST", "/containers/create", Some(json!({"Image": "x"})))
            .await;
        assert_eq!(code, 201, "create {i}: {out:?}");
    }
    let (code, out) = c
        .send("POST", "/containers/create", Some(json!({"Image": "x"})))
        .await;
    assert_eq!(code, 429, "{out:?}");
}
