use std::sync::atomic::AtomicUsize;

use axum::routing::get;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tower::ServiceExt;
use vesper_guest_proto::{OP_CHECK_TCP_PORT, OP_EXEC_START};

use super::*;
use crate::engine::microvm_backend::MicroVmConfig;
use crate::engine::microvm_backend::tests::test_cfg;
use crate::engine::sandbox_shared::{PlaygroundProcess, PlaygroundRoute};
use crate::engine::test_guest::{GuestReply, scripted_driver};
use crate::microvm::MemDriver;

async fn serve(app: Router) -> std::net::SocketAddr {
    let ln = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = ln.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(ln, app).await;
    });
    addr
}

/// A guest process's redirect must not make the host request its target.
#[tokio::test]
async fn warm_up_playground_route_does_not_follow_redirects() {
    let target_hits = Arc::new(AtomicUsize::new(0));
    let t = target_hits.clone();
    let target = serve(Router::new().fallback(move || {
        let t = t.clone();
        async move {
            t.fetch_add(1, Ordering::SeqCst);
            http::StatusCode::OK
        }
    }))
    .await;

    for status in [301u16, 302, 303, 307, 308] {
        let guest_hits = Arc::new(AtomicUsize::new(0));
        let (g, location) = (guest_hits.clone(), format!("http://{target}/secret"));
        let guest = serve(Router::new().fallback(move || {
            let (g, location) = (g.clone(), location.clone());
            async move {
                g.fetch_add(1, Ordering::SeqCst);
                (
                    http::StatusCode::from_u16(status).unwrap_or(http::StatusCode::FOUND),
                    [(http::header::LOCATION, location)],
                )
            }
        }))
        .await;

        warm_up_playground_route(&CancellationToken::new(), &guest.to_string()).await;

        assert_eq!(
            guest_hits.load(Ordering::SeqCst),
            1,
            "status {status}: guest should get exactly one request"
        );
        assert_eq!(
            target_hits.load(Ordering::SeqCst),
            0,
            "status {status}: redirect target was requested (SSRF)"
        );
    }
}

#[tokio::test]
async fn playground_url_is_rewritten_to_the_internal_host() {
    let gw = serve(Router::new().fallback(|| async { "pg-gw" })).await;
    let b = MicroVm::new(MicroVmConfig::default());
    let eg = Arc::new(Egress::new(EgressConfig::default()));
    let pg_id = Uuid::new_v4();
    let port = gw.port();
    let mut env = HashMap::from([
        (
            "PLAYGROUND_URL".to_string(),
            format!("http://{PLAYGROUND_HOST}:{port}/app"),
        ),
        (
            "PLAYGROUND_ENTER_URL".to_string(),
            format!("http://{PLAYGROUND_HOST}:{port}/__vesper/enter?token=abc"),
        ),
    ]);
    let spec = ExecSpec {
        networks: vec![PlaygroundBackend::playground_network(&b, pg_id)],
        ..ExecSpec::default()
    };
    assert!(b.attach_playground_proxy(&spec, &mut env, Some(&eg)));
    assert_eq!(
        env["PLAYGROUND_URL"],
        format!("http://{INTERNAL_PLAYGROUND_HOST}/app")
    );
    assert!(
        env["PLAYGROUND_ENTER_URL"]
            .starts_with(&format!("http://{INTERNAL_PLAYGROUND_HOST}/__vesper/enter")),
        "{}",
        env["PLAYGROUND_ENTER_URL"]
    );

    // No playground network, or no egress: nothing attaches.
    let mut env2 = HashMap::new();
    assert!(!b.attach_playground_proxy(&ExecSpec::default(), &mut env2, Some(&eg)));
    assert!(!b.attach_playground_proxy(&spec, &mut env2, None));
    // A playground network with nothing running behind it: nothing to proxy.
    assert!(!b.attach_playground_proxy(&spec, &mut env2, Some(&eg)));
    assert!(env2.is_empty());
}

fn line(text: &str) -> PlaygroundLogLine {
    PlaygroundLogLine {
        time: Utc::now(),
        source: "web".into(),
        stream: "stdout".into(),
        text: text.into(),
    }
}

async fn collect(
    hub: &PlaygroundLogHub,
    tail: usize,
    follow: bool,
) -> (Vec<String>, io::Result<()>) {
    let mut got = Vec::new();
    let mut emit = |l: PlaygroundLogLine| {
        got.push(l.text);
        Ok(())
    };
    let r = hub
        .stream(&CancellationToken::new(), tail, follow, &mut emit)
        .await;
    (got, r)
}

#[tokio::test]
async fn log_hub_keeps_the_newest_lines_and_streams_a_tail() {
    let hub = PlaygroundLogHub::new(3);
    for t in ["a", "b", "c", "d"] {
        hub.add(line(t));
    }
    assert_eq!(hub.tail_text(2), "c\nd");
    assert_eq!(hub.tail_text(0), "");
    assert_eq!(hub.tail_text(99), "b\nc\nd");
    let (got, r) = collect(&hub, 2, false).await;
    assert!(r.is_ok());
    assert_eq!(got, ["c", "d"]);
    assert!(collect(&hub, 0, false).await.0.is_empty());
}

#[tokio::test]
async fn log_hub_follow_streams_new_lines_until_closed_or_cancelled() {
    let hub = Arc::new(PlaygroundLogHub::new(10));
    hub.add(line("old"));
    let h = hub.clone();
    let follower = tokio::spawn(async move { collect(&h, 1, true).await });
    tokio::time::sleep(Duration::from_millis(30)).await;
    hub.add(line("new"));
    tokio::time::sleep(Duration::from_millis(30)).await;
    hub.close();
    let (got, r) = follower.await.expect("join");
    assert!(r.is_ok(), "{r:?}");
    assert_eq!(got, ["old", "new"]);
    // A closed hub still serves its tail but never follows.
    let (got, r) = collect(&hub, 5, true).await;
    assert!(r.is_ok());
    assert_eq!(got, ["old", "new"]);

    let hub = Arc::new(PlaygroundLogHub::new(10));
    let ctx = CancellationToken::new();
    let (h, c) = (hub.clone(), ctx.clone());
    let follower = tokio::spawn(async move {
        let mut emit = |_: PlaygroundLogLine| Ok(());
        h.stream(&c, 0, true, &mut emit).await
    });
    tokio::time::sleep(Duration::from_millis(30)).await;
    ctx.cancel();
    assert_eq!(
        follower.await.expect("join").err().map(|e| e.kind()),
        Some(io::ErrorKind::Interrupted)
    );
    assert!(hub.state().subs.is_empty(), "the follower unsubscribes");
}

#[tokio::test]
async fn pipes_become_log_lines() {
    let hub = Arc::new(PlaygroundLogHub::new(10));
    let (mut w, r) = tokio::io::duplex(1 << 10);
    let task = tokio::spawn(stream_playground_pipe(
        hub.clone(),
        "web".into(),
        "stderr",
        r,
    ));
    w.write_all(b"one\r\ntwo\nthree").await.expect("write");
    drop(w);
    task.await.expect("join");
    let (got, _) = collect(&hub, 10, false).await;
    assert_eq!(got, ["one", "two", "three"]);
    let all_stderr = hub
        .state()
        .lines
        .iter()
        .all(|l| l.source == "web" && l.stream == "stderr");
    assert!(all_stderr);

    // A line past the cap ends the capture but the pipe is still drained.
    let hub = Arc::new(PlaygroundLogHub::new(10));
    let (mut w, r) = tokio::io::duplex(1 << 10);
    let task = tokio::spawn(stream_playground_pipe(
        hub.clone(),
        "web".into(),
        "stdout",
        r,
    ));
    w.write_all(b"ok\n").await.expect("write");
    let big = vec![b'x'; MAX_LOG_LINE + 10];
    w.write_all(&big).await.expect("write");
    w.write_all(b"\nafter\n").await.expect("write");
    drop(w);
    task.await.expect("join");
    let (got, _) = collect(&hub, 10, false).await;
    assert_eq!(got, ["ok"]);
}

fn two_process_spec() -> PlaygroundSpec {
    PlaygroundSpec {
        directory: "app".into(),
        processes: vec![
            PlaygroundProcess {
                name: "web".into(),
                command: "serve".into(),
                port: 3000,
                ..PlaygroundProcess::default()
            },
            PlaygroundProcess {
                name: "api".into(),
                command: "api".into(),
                dir: "api".into(),
                port: 4000,
                ..PlaygroundProcess::default()
            },
            PlaygroundProcess {
                name: "worker".into(),
                command: "work".into(),
                ..PlaygroundProcess::default()
            },
        ],
        routes: vec![
            PlaygroundRoute {
                path: "/".into(),
                process: "web".into(),
            },
            PlaygroundRoute {
                path: "/api".into(),
                process: "api".into(),
            },
        ],
        ..PlaygroundSpec::default()
    }
}

#[test]
fn routes_pick_the_longest_matching_prefix() {
    let spec = two_process_spec();
    let name = |p: &str| spec.route(p).map(|p| p.name.clone());
    assert_eq!(name("/"), Some("web".into()));
    assert_eq!(name("/index.html"), Some("web".into()));
    assert_eq!(name("/api"), Some("api".into()));
    assert_eq!(name("/api/users"), Some("api".into()));
    assert_eq!(name("/apiary"), Some("web".into()));
    let mut none = spec.clone();
    none.routes.clear();
    assert_eq!(none.route("/"), None);
}

fn active(spec: PlaygroundSpec, addrs: HashMap<String, String>) -> ActivePlaygroundVm {
    ActivePlaygroundVm {
        id: Uuid::new_v4(),
        dir: PathBuf::new(),
        spec,
        vm: None,
        _egress: None,
        addrs,
        listeners: StdMutex::default(),
        logs: Arc::new(PlaygroundLogHub::new(10)),
        stopped: AtomicBool::new(false),
    }
}

async fn body_of(app: &Router, path: &str) -> (http::StatusCode, String) {
    let req = http::Request::builder()
        .uri(path)
        .body(axum::body::Body::empty())
        .expect("request");
    let resp = app.clone().oneshot(req).await.expect("response");
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .expect("body");
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

#[tokio::test]
async fn the_reverse_proxy_routes_by_prefix_and_falls_back_to_a_process() {
    let web = serve(
        Router::new().fallback(|uri: http::Uri| async move { format!("web:{}", uri.path()) }),
    )
    .await;
    let api = serve(
        Router::new().fallback(|uri: http::Uri| async move { format!("api:{}", uri.path()) }),
    )
    .await;
    let ap = active(
        two_process_spec(),
        HashMap::from([
            ("web".into(), web.to_string()),
            ("api".into(), api.to_string()),
        ]),
    );
    let app = ap.reverse_proxy().expect("proxy");
    assert_eq!(body_of(&app, "/").await.1, "web:/");
    assert_eq!(body_of(&app, "/api/users").await.1, "api:/api/users");
    assert_eq!(body_of(&app, "/api").await.1, "api:/api");
    assert_eq!(body_of(&app, "/other").await.1, "web:/other");

    // No routes: the first process with an address answers everything.
    let mut spec = two_process_spec();
    spec.routes.clear();
    let ap = active(spec, HashMap::from([("api".into(), api.to_string())]));
    let app = ap.reverse_proxy().expect("proxy");
    assert_eq!(body_of(&app, "/x").await.1, "api:/x");

    // Nothing listening yet: no proxy.
    assert!(
        active(two_process_spec(), HashMap::new())
            .reverse_proxy()
            .is_none()
    );
}

/// A redirect from a process reaches the caller as it is.
#[tokio::test]
async fn the_reverse_proxy_does_not_follow_redirects() {
    let target_hits = Arc::new(AtomicUsize::new(0));
    let t = target_hits.clone();
    let target = serve(Router::new().fallback(move || {
        let t = t.clone();
        async move {
            t.fetch_add(1, Ordering::SeqCst);
            "secret"
        }
    }))
    .await;
    let location = format!("http://{target}/secret");
    let web = serve(Router::new().route(
        "/go",
        get(move || {
            let location = location.clone();
            async move {
                (
                    http::StatusCode::FOUND,
                    [(http::header::LOCATION, location)],
                )
            }
        }),
    ))
    .await;
    let ap = active(
        PlaygroundSpec {
            processes: vec![PlaygroundProcess {
                name: "web".into(),
                port: 3000,
                ..PlaygroundProcess::default()
            }],
            ..PlaygroundSpec::default()
        },
        HashMap::from([("web".into(), web.to_string())]),
    );
    let app = ap.reverse_proxy().expect("proxy");
    let req = http::Request::builder()
        .uri("/go")
        .body(axum::body::Body::empty())
        .expect("request");
    let resp = app.oneshot(req).await.expect("response");
    assert_eq!(resp.status(), http::StatusCode::FOUND);
    assert_eq!(target_hits.load(Ordering::SeqCst), 0);
}

/// A guest that serves HTTP on the playground forwarder port.
fn forward_guest(drv: &MemDriver) {
    drv.listen(
        PORT_PLAYGROUND,
        Arc::new(|mut conn| {
            tokio::spawn(async move {
                let mut port = [0u8; 2];
                if conn.read_exact(&mut port).await.is_err() {
                    return;
                }
                let mut seen = Vec::new();
                let mut buf = [0u8; 512];
                while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
                    match conn.read(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => seen.extend_from_slice(&buf[..n]),
                    }
                }
                let body = format!("guest:{}", u16::from_be_bytes(port));
                let _ = conn
                    .write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                        .as_bytes(),
                    )
                    .await;
                let _ = conn.shutdown().await;
            });
        }),
    );
}

fn playground_driver(setup_exit: i64) -> Arc<MemDriver> {
    let drv = scripted_driver(move |op, payload| {
        let mut r = GuestReply::ok();
        match op {
            OP_CHECK_TCP_PORT => r.v = Some(serde_json::json!({"listening": true})),
            OP_EXEC_START if payload.contains("\"PORT\"") => {
                // A server process keeps running.
                r.exit = None;
                r.stdout = b"listening\n".to_vec();
            }
            OP_EXEC_START => {
                r.stdout = b"setup ran\n".to_vec();
                r.exit = Some(vesper_guest_proto::ExecExit {
                    code: setup_exit,
                    ..Default::default()
                });
            }
            _ => {}
        }
        r
    });
    forward_guest(&drv);
    Arc::new(drv)
}

fn web_run(run_id: &str) -> PlaygroundRun {
    PlaygroundRun {
        id: Uuid::new_v4(),
        run_id: run_id.into(),
        spec: PlaygroundSpec {
            setup: vec!["make deps".into()],
            processes: vec![PlaygroundProcess {
                name: "web".into(),
                command: "serve".into(),
                port: 3000,
                ..PlaygroundProcess::default()
            }],
            routes: vec![PlaygroundRoute {
                path: "/".into(),
                process: "web".into(),
            }],
            ..PlaygroundSpec::default()
        },
    }
}

async fn get_body(addr: &str) -> String {
    let mut s = tokio::net::TcpStream::connect(addr).await.expect("connect");
    s.write_all(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
        .await
        .expect("write");
    let mut out = String::new();
    s.read_to_string(&mut out).await.expect("read");
    out
}

#[tokio::test]
async fn a_playground_starts_serves_logs_and_stops() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let drv = playground_driver(0);
    let b = MicroVm::new(test_cfg(drv.clone(), tmp.path()));
    let ctx = CancellationToken::new();
    b.ensure_workspace(&ctx, "run-pg").await.expect("workspace");
    let pg = web_run("run-pg");
    let id = pg.id;

    let steps = StdMutex::new(Vec::<String>::new());
    let step = |s: &str| {
        steps
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(s.to_string())
    };
    let addrs = b.start_playground(&ctx, pg, &step).await.expect("start");
    assert_eq!(
        *steps.lock().unwrap_or_else(|e| e.into_inner()),
        [
            "Running setup",
            "Starting web",
            "Waiting for web on :3000",
            "Loading web's first page"
        ]
    );
    let web = addrs.get("web").expect("web address");
    let resp = get_body(web).await;
    assert!(resp.contains("guest:3000"), "{resp}");

    // No home.ext4, and the run's workspace disk is cloned in.
    let cfgs = drv.configs();
    assert_eq!(cfgs.len(), 1);
    assert!(
        cfgs[0]
            .drives
            .iter()
            .all(|d| !d.path.to_string_lossy().contains("home.ext4"))
    );
    assert!(
        cfgs[0]
            .drives
            .iter()
            .any(|d| d.path.ends_with("workspace.ext4") && !d.read_only)
    );

    assert_eq!(b.running_playgrounds(), vec![id]);
    let mut lines = Vec::new();
    let mut emit = |l: PlaygroundLogLine| {
        lines.push(format!("{}/{}:{}", l.source, l.stream, l.text.trim()));
        Ok(())
    };
    b.playground_logs(&ctx, id, 10, false, &mut emit)
        .await
        .expect("logs");
    assert!(
        lines.contains(&"setup/stdout:setup ran".to_string()),
        "{lines:?}"
    );
    assert!(
        lines.contains(&"web/stdout:listening".to_string()),
        "{lines:?}"
    );

    assert!(
        b.read_playground_file(&ctx, id, "../etc/passwd")
            .await
            .is_err()
    );
    assert_eq!(
        b.read_playground_file(&ctx, Uuid::new_v4(), "a")
            .await
            .err()
            .map(|e| e.to_string()),
        Some("the playground isn't running".into())
    );

    let dir = b.playground_dir(id).expect("dir");
    assert!(dir.exists());
    b.stop_playground(&ctx, id).await.expect("stop");
    assert!(b.running_playgrounds().is_empty());
    assert!(!dir.exists(), "stopping removes the playground's files");
    b.close().await.expect("close");
}

#[tokio::test]
async fn a_failing_setup_reports_its_output() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let b = MicroVm::new(test_cfg(playground_driver(2), tmp.path()));
    let ctx = CancellationToken::new();
    b.ensure_workspace(&ctx, "run-pg").await.expect("workspace");
    let pg = web_run("run-pg");
    let id = pg.id;
    let err = b
        .start_playground(&ctx, pg, &|_: &str| {})
        .await
        .expect_err("setup fails");
    match err {
        PlaygroundStartError::Playground(e) => {
            assert_eq!(e.msg, "setup exited with code 2");
            assert_eq!(e.log, "setup ran");
        }
        other => panic!("unexpected error: {other:?}"),
    }
    assert!(b.running_playgrounds().is_empty());
    assert!(
        !b.playground_dir(id).expect("dir").exists(),
        "a failed start cleans up"
    );
    b.close().await.expect("close");
}

#[tokio::test]
async fn a_missing_workspace_stops_the_start() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let b = MicroVm::new(test_cfg(playground_driver(0), tmp.path()));
    let err = b
        .start_playground(&CancellationToken::new(), web_run("nope"), &|_: &str| {})
        .await
        .expect_err("no workspace");
    assert!(
        err.to_string()
            .contains("playground workspace missing for run nope"),
        "{err}"
    );
}
