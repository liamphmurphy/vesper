use std::sync::Mutex;

use super::*;

/// A transport answering from a closure (Go's `roundTripFunc`).
struct FnTransport<F>(F);

impl<F> DockerTransport for FnTransport<F>
where
    F: Fn(&DockerRequest) -> DockerResponse + Send + Sync,
{
    fn round_trip(&self, req: DockerRequest) -> BoxFuture<'_, io::Result<DockerResponse>> {
        let res = (self.0)(&req);
        Box::pin(async move { Ok(res) })
    }
}

fn resp(status: u16, body: &str) -> DockerResponse {
    DockerResponse {
        status,
        body: body.as_bytes().to_vec(),
    }
}

#[tokio::test]
async fn create_recovers_from_a_name_conflict_409() {
    let cname = service_container_name("run1-3", "postgres");
    let calls = Mutex::new(Vec::<String>::new());
    let creates = Mutex::new(0);
    let hc = FnTransport(|req: &DockerRequest| {
        calls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(format!("{} {}", req.method, req.uri));
        if req.method == "POST" && req.uri.starts_with("/containers/create") {
            let mut n = creates.lock().unwrap_or_else(|e| e.into_inner());
            *n += 1;
            if *n == 1 {
                return resp(
                    409,
                    &format!(
                        r#"{{"message":"Conflict. The container name \"/{cname}\" is already in use"}}"#
                    ),
                );
            }
            return resp(201, r#"{"Id":"cid-fresh-123"}"#);
        }
        if req.method == "DELETE" && req.uri == format!("/containers/{cname}?force=true&v=true") {
            return resp(204, "");
        }
        panic!("unexpected docker request: {} {}", req.method, req.uri);
    });
    let (id, recovered) = create_guest_service_container(
        &CancellationToken::new(),
        &hc,
        &cname,
        &json!({"Image": "postgres:17-alpine"}),
    )
    .await
    .expect("create");
    assert!(recovered, "expected recovered after 409 conflict cleanup");
    assert_eq!(id, "cid-fresh-123");
    assert_eq!(
        calls.lock().unwrap_or_else(|e| e.into_inner()).len(),
        3,
        "create 409, delete, create 201"
    );
}

#[tokio::test]
async fn create_does_not_delete_on_a_non_conflict_error() {
    let deleted = Mutex::new(false);
    let hc = FnTransport(|req: &DockerRequest| {
        if req.method == "DELETE" {
            *deleted.lock().unwrap_or_else(|e| e.into_inner()) = true;
        }
        resp(500, r#"{"message":"daemon error"}"#)
    });
    let err = create_guest_service_container(
        &CancellationToken::new(),
        &hc,
        "c",
        &json!({"Image": "postgres:17-alpine"}),
    )
    .await
    .expect_err("500");
    assert_eq!(err.status, 500);
    assert!(
        !*deleted.lock().unwrap_or_else(|e| e.into_inner()),
        "DELETE must not be issued on non-409 create errors"
    );
}

#[tokio::test]
async fn docker_errors_carry_the_status_and_body() {
    let hc = FnTransport(|_: &DockerRequest| resp(404, " no such image \n"));
    let err = docker_do(
        &CancellationToken::new(),
        &hc,
        "GET",
        "/images/x/json",
        None,
    )
    .await
    .expect_err("404");
    assert_eq!(err.status, 404);
    assert_eq!(
        err.msg,
        "guest docker GET /images/x/json (404): no such image"
    );
}

#[tokio::test]
async fn pull_is_skipped_when_the_image_is_there_and_reports_stream_errors() {
    let pulls = Mutex::new(0);
    let hc = FnTransport(|req: &DockerRequest| match (req.method, req.uri.as_str()) {
        ("GET", "/images/have%3Alatest/json") | ("GET", "/images/have:latest/json") => {
            resp(200, "{}")
        }
        ("GET", _) => resp(404, "no"),
        ("POST", u) if u.contains("bad") => {
            *pulls.lock().unwrap_or_else(|e| e.into_inner()) += 1;
            resp(200, r#"{"errorDetail":{"message":"denied"}}"#)
        }
        _ => {
            *pulls.lock().unwrap_or_else(|e| e.into_inner()) += 1;
            resp(200, r#"{"status":"done"}"#)
        }
    });
    let ctx = CancellationToken::new();
    ensure_guest_image(&ctx, &hc, "have:latest")
        .await
        .expect("present");
    assert_eq!(*pulls.lock().unwrap_or_else(|e| e.into_inner()), 0);
    ensure_guest_image(&ctx, &hc, "new:1")
        .await
        .expect("pulled");
    assert_eq!(*pulls.lock().unwrap_or_else(|e| e.into_inner()), 1);
    let err = ensure_guest_image(&ctx, &hc, "bad:1")
        .await
        .expect_err("stream error");
    assert!(err.to_string().starts_with("pull bad:1: "), "{err}");
}

#[test]
fn escaping_matches_gos_url_package() {
    assert_eq!(path_escape("a b/c:d"), "a%20b%2Fc:d");
    assert_eq!(query_escape("postgres:17 alpine"), "postgres%3A17+alpine");
}

#[tokio::test]
async fn the_vsock_transport_speaks_http_to_the_guests_dockerd() {
    use crate::engine::microvm_backend::tests::test_cfg;
    use crate::engine::test_guest::{GuestReply, scripted_driver};

    let seen = Arc::new(Mutex::new(Vec::<(String, String, String)>::new()));
    let seen2 = seen.clone();
    let drv = Arc::new(scripted_driver(|_, _| GuestReply::ok()));
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut cfg = test_cfg(drv.clone(), tmp.path());
    cfg.spare_vms = 0;
    let listener: crate::microvm::VSockHandler = Arc::new(move |conn| {
        let seen = seen2.clone();
        tokio::spawn(async move {
            let svc =
                hyper::service::service_fn(move |req: http::Request<hyper::body::Incoming>| {
                    let seen = seen.clone();
                    async move {
                        let (parts, body) = req.into_parts();
                        let raw = body
                            .collect()
                            .await
                            .map(|b| b.to_bytes())
                            .unwrap_or_default();
                        seen.lock().unwrap_or_else(|e| e.into_inner()).push((
                            parts.method.to_string(),
                            parts.uri.to_string(),
                            String::from_utf8_lossy(&raw).into_owned(),
                        ));
                        Ok::<_, std::convert::Infallible>(http::Response::new(Full::new(
                            Bytes::from_static(br#"{"Id":"abc"}"#),
                        )))
                    }
                });
            let _ = hyper::server::conn::http1::Builder::new()
                .serve_connection(hyper_util::rt::TokioIo::new(conn), svc)
                .await;
        });
    });
    // The scripted guest has no dockerd; give every VM a listener on its port.
    drv.listen(PORT_DOCKER, listener);
    let b = MicroVm::new(cfg);
    let rvm = b
        .acquire_vm(&CancellationToken::new(), "r1")
        .await
        .expect("acquire");

    let hc = VsockDocker { rvm: rvm.clone() };
    let (status, body) = docker_do(
        &CancellationToken::new(),
        &hc,
        "POST",
        "/containers/create?name=x",
        Some(&json!({"Image": "i"})),
    )
    .await
    .expect("docker call");
    assert_eq!(
        (status, body.as_slice()),
        (200, br#"{"Id":"abc"}"#.as_slice())
    );
    let got = seen.lock().unwrap_or_else(|e| e.into_inner()).clone();
    assert_eq!(
        got,
        vec![(
            "POST".to_string(),
            "/v1.47/containers/create?name=x".to_string(),
            r#"{"Image":"i"}"#.to_string()
        )]
    );
    b.release_vm(&rvm).await;
    b.close().await.expect("close");
}
