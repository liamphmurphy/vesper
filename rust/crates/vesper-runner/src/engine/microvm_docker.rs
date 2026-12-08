//! Docker inside a run's microVM: the per-turn Docker API (guarded by the
//! guest) and the services a run's spec declares.
//!
//! Ported from `server/internal/runner/microvm_docker.go`. Requests to the
//! guest's dockerd travel over a [`DockerTransport`] (Go's `http.Client` with a
//! vsock dialer), so tests can stand in for it. `ServiceBackend` and
//! `serviceNotice` live in the unported `services.go`; [`ServiceBackend`] and
//! [`ServiceNotice`] here stand in for them, with the context-carried notice
//! hook passed as an argument.

use crate::microvm::Vm;
use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use vesper_guest_proto::{DOCKER_GUARD_LABEL, PORT_DOCKER};
use vesper_harness::agentdef::Service;

use super::microvm_backend::{MicroVm, RunVm, or_cancelled};
use super::sandbox_shared::{
    ProxyBackend, SERVICE_POLL, SERVICE_PULL_TIMEOUT, SERVICE_READY_TIMEOUT, StopFn, TurnDocker,
    proxy_network_name, service_container_name, service_network_name,
};
use crate::microvm::INTERNAL_CACHE_HOST;
use crate::microvm::driver::BoxFuture;

const API_BASE: &str = "/v1.47";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const MAX_JSON_RESPONSE: usize = 4 << 20;
const MAX_PULL_RESPONSE: usize = 1 << 20;

/// What a service start tells the turn it surprised the person with
/// (stand-in for `serviceNotice` in `services.go`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceNotice {
    pub kind: String,
    pub service: String,
    pub detail: String,
}

/// Receives [`ServiceNotice`]s (Go carries this in the context).
pub type ServiceNoticeFn = Arc<dyn Fn(ServiceNotice) + Send + Sync>;

/// Starts the services a run's spec declares next to one turn (stand-in for
/// `ServiceBackend` in `services.go`).
pub trait ServiceBackend: Send + Sync {
    /// Starts `services` on a new network named for `key` and waits until each
    /// is ready. The turn joins the returned network; the stop function removes
    /// the services and the network.
    fn start_services<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
        key: &'a str,
        services: &'a [Service],
        notify: Option<&'a ServiceNoticeFn>,
    ) -> BoxFuture<'a, io::Result<(String, StopFn)>>;
}

/// One request to the guest's Docker API; `uri` is path and query, without the
/// version prefix.
#[derive(Debug, Clone)]
pub struct DockerRequest {
    pub method: &'static str,
    pub uri: String,
    pub json_body: Option<Value>,
    /// Bounds how much of the response is read.
    pub max_body: usize,
}

/// A response's status and (bounded) body.
#[derive(Debug, Clone)]
pub struct DockerResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

/// Carries requests to a guest's dockerd.
pub trait DockerTransport: Send + Sync {
    fn round_trip(&self, req: DockerRequest) -> BoxFuture<'_, io::Result<DockerResponse>>;
}

/// A failed Docker call; `status` is 0 when it never got a response.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{msg}")]
pub struct DockerError {
    pub status: u16,
    pub msg: String,
}

impl DockerError {
    fn transport(e: impl std::fmt::Display) -> Self {
        DockerError {
            status: 0,
            msg: e.to_string(),
        }
    }
}

impl From<DockerError> for io::Error {
    fn from(e: DockerError) -> Self {
        io::Error::other(e.msg)
    }
}

/// Dials the guest's Docker port over vsock, one connection per request.
struct VsockDocker {
    rvm: Arc<RunVm>,
}

impl DockerTransport for VsockDocker {
    fn round_trip(&self, req: DockerRequest) -> BoxFuture<'_, io::Result<DockerResponse>> {
        Box::pin(async move {
            let vm = self.rvm.st.lock().await.vm.clone();
            let Some(vm) = vm else {
                return Err(io::Error::other("microvm: vm stopped"));
            };
            vm_round_trip(&vm, req).await
        })
    }
}

/// As [`VsockDocker`], for a VM that no run holds (a playground's).
pub(crate) struct VmDocker {
    pub(crate) vm: Arc<dyn Vm>,
}

impl DockerTransport for VmDocker {
    fn round_trip(&self, req: DockerRequest) -> BoxFuture<'_, io::Result<DockerResponse>> {
        Box::pin(vm_round_trip(&self.vm, req))
    }
}

async fn vm_round_trip(vm: &Arc<dyn Vm>, req: DockerRequest) -> io::Result<DockerResponse> {
    let work = async {
        let stream = vm.dial_vsock(PORT_DOCKER).await?;
        let (mut sender, conn) =
            hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(stream))
                .await
                .map_err(io::Error::other)?;
        tokio::spawn(async move {
            let _ = conn.await;
        });
        let mut b = http::Request::builder()
            .method(req.method)
            .uri(format!("{API_BASE}{}", req.uri))
            .header(http::header::HOST, "docker");
        let body = match &req.json_body {
            Some(v) => {
                b = b.header(http::header::CONTENT_TYPE, "application/json");
                Bytes::from(serde_json::to_vec(v).map_err(io::Error::other)?)
            }
            None => Bytes::new(),
        };
        let request = b.body(Full::new(body)).map_err(io::Error::other)?;
        let resp = sender
            .send_request(request)
            .await
            .map_err(io::Error::other)?;
        let status = resp.status().as_u16();
        let mut body = resp.into_body();
        let mut out = Vec::new();
        while let Some(frame) = body.frame().await {
            let frame = frame.map_err(io::Error::other)?;
            if let Some(d) = frame.data_ref() {
                let rem = req.max_body.saturating_sub(out.len());
                out.extend_from_slice(&d[..d.len().min(rem)]);
                if out.len() >= req.max_body {
                    break;
                }
            }
        }
        Ok(DockerResponse { status, body: out })
    };
    match tokio::time::timeout(REQUEST_TIMEOUT, work).await {
        Ok(r) => r,
        Err(_) => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "context deadline exceeded",
        )),
    }
}

/// Sends one Docker API call and returns the status and body; a status of 400
/// or more is an error carrying it (`dockerDo`).
pub(crate) async fn docker_do(
    ctx: &CancellationToken,
    hc: &dyn DockerTransport,
    method: &'static str,
    path: &str,
    body: Option<&Value>,
) -> Result<(u16, Vec<u8>), DockerError> {
    let req = DockerRequest {
        method,
        uri: path.to_string(),
        json_body: body.cloned(),
        max_body: MAX_JSON_RESPONSE,
    };
    let res = or_cancelled(ctx, hc.round_trip(req))
        .await
        .map_err(DockerError::transport)?;
    if res.status >= 400 {
        return Err(DockerError {
            status: res.status,
            msg: format!(
                "guest docker {method} {path} ({}): {}",
                res.status,
                String::from_utf8_lossy(&res.body).trim()
            ),
        });
    }
    Ok((res.status, res.body))
}

/// As [`docker_do`], decoding a non-empty body into `T`.
async fn docker_json<T: for<'de> Deserialize<'de>>(
    ctx: &CancellationToken,
    hc: &dyn DockerTransport,
    method: &'static str,
    path: &str,
    body: Option<&Value>,
) -> Result<Option<T>, DockerError> {
    let (_, raw) = docker_do(ctx, hc, method, path, body).await?;
    if raw.is_empty() {
        return Ok(None);
    }
    serde_json::from_slice(&raw)
        .map(Some)
        .map_err(DockerError::transport)
}

fn path_escape(s: &str) -> String {
    percent_encoding::utf8_percent_encode(s, PATH_SEGMENT).to_string()
}

fn query_escape(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

/// Go's `url.PathEscape`: everything but unreserved and `$&+=:@`.
const PATH_SEGMENT: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~')
    .remove(b'$')
    .remove(b'&')
    .remove(b'+')
    .remove(b'=')
    .remove(b':')
    .remove(b'@');

/// Pulls `image` unless the guest has it already.
async fn ensure_guest_image(
    ctx: &CancellationToken,
    hc: &dyn DockerTransport,
    image: &str,
) -> io::Result<()> {
    let have = docker_do(
        ctx,
        hc,
        "GET",
        &format!("/images/{}/json", path_escape(image)),
        None,
    )
    .await;
    if matches!(have, Ok((200, _))) {
        return Ok(());
    }
    let req = DockerRequest {
        method: "POST",
        uri: format!("/images/create?fromImage={}", query_escape(image)),
        json_body: None,
        max_body: MAX_PULL_RESPONSE,
    };
    let res = or_cancelled(ctx, hc.round_trip(req))
        .await
        .map_err(|e| io::Error::other(format!("pull {image}: {e}")))?;
    let body = String::from_utf8_lossy(&res.body);
    if res.status >= 400 {
        return Err(io::Error::other(format!(
            "pull {image} ({}): {}",
            res.status,
            body.trim()
        )));
    }
    // Docker streams JSON progress and reports errors inside {"error": "..."}.
    if body.contains("\"errorDetail\"") {
        return Err(io::Error::other(format!("pull {image}: {}", body.trim())));
    }
    Ok(())
}

/// Creates a named guest service container, recovering cleanly from HTTP 409
/// name conflicts left behind when an earlier turn attempt was interrupted or
/// restarted before cleanup could run. Returns the container id and whether it
/// recovered.
pub(crate) async fn create_guest_service_container(
    ctx: &CancellationToken,
    hc: &dyn DockerTransport,
    cname: &str,
    body: &Value,
) -> Result<(String, bool), DockerError> {
    #[derive(Deserialize)]
    struct Created {
        #[serde(rename = "Id", default)]
        id: String,
    }
    let create_path = format!("/containers/create?name={}", query_escape(cname));
    match docker_json::<Created>(ctx, hc, "POST", &create_path, Some(body)).await {
        Ok(c) => return Ok((c.map(|c| c.id).unwrap_or_default(), false)),
        Err(e) if e.status != 409 => return Err(e),
        Err(_) => {}
    }
    let del_path = format!("/containers/{}?force=true&v=true", path_escape(cname));
    if let Err(e) = docker_do(ctx, hc, "DELETE", &del_path, None).await {
        return Err(DockerError {
            status: e.status,
            msg: format!("remove stale container {cname} after conflict: {e}"),
        });
    }
    let c = docker_json::<Created>(ctx, hc, "POST", &create_path, Some(body)).await?;
    Ok((c.map(|c| c.id).unwrap_or_default(), true))
}

async fn wait_guest_service_ready(
    ctx: &CancellationToken,
    hc: &dyn DockerTransport,
    id: &str,
    net_name: &str,
    s: &Service,
) -> io::Result<String> {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Health {
        #[serde(rename = "Status")]
        status: String,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct State {
        #[serde(rename = "Status")]
        status: String,
        #[serde(rename = "Running")]
        running: bool,
        #[serde(rename = "ExitCode")]
        exit_code: i64,
        #[serde(rename = "Health")]
        health: Option<Health>,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Network {
        #[serde(rename = "IPAddress")]
        ip: String,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Settings {
        #[serde(rename = "Networks")]
        networks: BTreeMap<String, Network>,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Info {
        #[serde(rename = "State")]
        state: State,
        #[serde(rename = "NetworkSettings")]
        settings: Settings,
    }

    let wctx = ctx.child_token();
    let deadline = tokio::time::Instant::now() + SERVICE_READY_TIMEOUT.get();
    let path = format!("/containers/{}/json", path_escape(id));
    loop {
        let info =
            tokio::time::timeout_at(deadline, docker_json::<Info>(&wctx, hc, "GET", &path, None))
                .await
                .map_err(|_| io::Error::other("context deadline exceeded"))??
                .unwrap_or_default();
        if !info.state.running && info.state.status == "exited" {
            return Err(io::Error::other(format!(
                "exited unexpectedly (code {})",
                info.state.exit_code
            )));
        }
        let ip = info
            .settings
            .networks
            .get(net_name)
            .map(|n| n.ip.clone())
            .unwrap_or_default();
        if info.state.running {
            let health = info.state.health.as_ref().map(|h| h.status.as_str());
            if s.healthcheck.is_empty() && !ip.is_empty() {
                return Ok(ip);
            }
            if health == Some("healthy") && !ip.is_empty() {
                return Ok(ip);
            }
            if health == Some("unhealthy") {
                return Err(io::Error::other("healthcheck failed"));
            }
        }
        tokio::select! {
            () = tokio::time::sleep_until(deadline) => {
                return Err(io::Error::other(format!("timed out waiting for service {}", s.name)));
            }
            () = ctx.cancelled() => return Err(io::Error::other("timed out waiting for service")),
            () = tokio::time::sleep(SERVICE_POLL.get()) => {}
        }
    }
}

fn already_exists(e: &DockerError) -> bool {
    e.msg.contains("already exists")
}

impl MicroVm {
    fn registry_mirror_url(&self) -> String {
        if self.cfg.cache_store.is_none() && self.cfg.cache_handler.is_none() {
            return String::new();
        }
        format!("http://{INTERNAL_CACHE_HOST}")
    }

    async fn run_vm_client(rvm: &RunVm) -> io::Result<crate::microvm::driver::GuestClient> {
        let vm = rvm.st.lock().await.vm.clone();
        vm.map(|v| v.client())
            .ok_or_else(|| io::Error::other("microvm: vm stopped"))
    }

    /// Serves a Docker API for one turn through the guest's guard.
    pub async fn start_docker_proxy(
        &self,
        ctx: &CancellationToken,
        run_id: &str,
        key: &str,
    ) -> io::Result<TurnDocker> {
        let rvm = self.acquire_vm(ctx, run_id).await?;
        let released = Arc::new(AtomicBool::new(false));
        let release_once = {
            let (b, rvm, released) = (self.clone(), rvm.clone(), released.clone());
            move || {
                let (b, rvm, released) = (b.clone(), rvm.clone(), released.clone());
                async move {
                    if !released.swap(true, Ordering::SeqCst) {
                        b.release_vm(&rvm).await;
                    }
                }
            }
        };

        let started: io::Result<(String, String)> = async {
            let client = Self::run_vm_client(&rvm).await?;
            or_cancelled(ctx, async {
                client
                    .start_dockerd(&self.registry_mirror_url())
                    .await
                    .map_err(super::microvm_backend::guest_err)
            })
            .await?;
            let hc = VsockDocker { rvm: rvm.clone() };
            let net_name = proxy_network_name(key);
            let nerr = docker_do(
                ctx,
                &hc,
                "POST",
                "/networks/create",
                Some(&json!({
                    "Name": net_name,
                    "Driver": "bridge",
                    "Labels": {DOCKER_GUARD_LABEL: key},
                })),
            )
            .await;
            if let Err(e) = nerr
                && !already_exists(&e)
            {
                return Err(e.into());
            }
            let sock = or_cancelled(ctx, async {
                client
                    .open_docker_guard(key)
                    .await
                    .map_err(super::microvm_backend::guest_err)
            })
            .await
            .map_err(|e| io::Error::other(format!("open the turn's docker guard: {e}")))?;
            Ok((net_name, sock))
        }
        .await;
        let (net_name, sock) = match started {
            Ok(v) => v,
            Err(e) => {
                release_once().await;
                return Err(e);
            }
        };

        let stopped = Arc::new(AtomicBool::new(false));
        let (run, key_owned) = (run_id.to_string(), key.to_string());
        let rvm2 = rvm.clone();
        let stop: StopFn = Arc::new(move || {
            let (run, key, rvm, stopped, release_once) = (
                run.clone(),
                key_owned.clone(),
                rvm2.clone(),
                stopped.clone(),
                release_once.clone(),
            );
            Box::pin(async move {
                if stopped.swap(true, Ordering::SeqCst) {
                    return;
                }
                // The guest removes everything carrying the turn's label, the
                // network above included.
                let closed = async {
                    let client = Self::run_vm_client(&rvm).await?;
                    tokio::time::timeout(Duration::from_secs(30), client.close_docker_guard(&key))
                        .await
                        .map_err(|_| io::Error::other("context deadline exceeded"))?
                        .map_err(super::microvm_backend::guest_err)
                }
                .await;
                if let Err(e) = closed {
                    tracing::warn!(run = %run, key = %key, err = %e, "close turn docker guard");
                }
                release_once().await;
            })
        });
        Ok(TurnDocker {
            network: net_name,
            env: [
                ("DOCKER_HOST".to_string(), format!("unix://{sock}")),
                // Ryuk reaps containers by mounting the Docker socket, which
                // the guard refuses; closing the turn removes them instead.
                (
                    "TESTCONTAINERS_RYUK_DISABLED".to_string(),
                    "true".to_string(),
                ),
                // The guard only accepts classic builds: BuildKit's session and
                // gRPC streams can't be inspected.
                ("DOCKER_BUILDKIT".to_string(), "0".to_string()),
            ]
            .into_iter()
            .collect(),
            stop,
        })
    }

    /// Starts `services` in the run's VM on a network named for `key`.
    pub async fn start_services(
        &self,
        ctx: &CancellationToken,
        run_id: &str,
        key: &str,
        services: &[Service],
        notify: Option<&ServiceNoticeFn>,
    ) -> io::Result<(String, StopFn)> {
        let rvm = self.acquire_vm(ctx, run_id).await?;
        let net_name = service_network_name(key);
        let hc: Arc<dyn DockerTransport> = Arc::new(VsockDocker { rvm: rvm.clone() });
        let started = async {
            let client = Self::run_vm_client(&rvm).await?;
            self.start_guest_services(ctx, &client, &hc, &net_name, key, services, notify)
                .await
        }
        .await;
        let stop_containers = match started {
            Ok(s) => s,
            Err(e) => {
                self.release_vm(&rvm).await;
                return Err(e);
            }
        };
        let stopped = Arc::new(AtomicBool::new(false));
        let b = self.clone();
        let stop: StopFn = Arc::new(move || {
            let (b, rvm, stopped, stop_containers) = (
                b.clone(),
                rvm.clone(),
                stopped.clone(),
                stop_containers.clone(),
            );
            Box::pin(async move {
                if stopped.swap(true, Ordering::SeqCst) {
                    return;
                }
                stop_containers().await;
                b.release_vm(&rvm).await;
            })
        });
        Ok((net_name, stop))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn start_guest_services(
        &self,
        ctx: &CancellationToken,
        client: &crate::microvm::driver::GuestClient,
        hc: &Arc<dyn DockerTransport>,
        net_name: &str,
        key: &str,
        services: &[Service],
        notify: Option<&ServiceNoticeFn>,
    ) -> io::Result<StopFn> {
        let gerr = super::microvm_backend::guest_err;
        or_cancelled(ctx, async {
            client
                .start_dockerd(&self.registry_mirror_url())
                .await
                .map_err(gerr)
        })
        .await?;
        let nerr = docker_do(
            ctx,
            hc.as_ref(),
            "POST",
            "/networks/create",
            Some(&json!({"Name": net_name, "Driver": "bridge"})),
        )
        .await;
        if let Err(e) = nerr
            && !already_exists(&e)
        {
            return Err(e.into());
        }

        let started = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let stopped = Arc::new(AtomicBool::new(false));
        let stop: StopFn = {
            let (client, hc, net_name) = (client.clone(), hc.clone(), net_name.to_string());
            let (started, stopped) = (started.clone(), stopped.clone());
            Arc::new(move || {
                let (client, hc, net_name, started, stopped) = (
                    client.clone(),
                    hc.clone(),
                    net_name.clone(),
                    started.clone(),
                    stopped.clone(),
                );
                Box::pin(async move {
                    if stopped.swap(true, Ordering::SeqCst) {
                        return;
                    }
                    // A fresh budget: the turn's context may be spent.
                    let sctx = CancellationToken::new();
                    let _ = tokio::time::timeout(Duration::from_secs(15), async {
                        let _ = client.ensure_bridge_aliases(BTreeMap::new()).await;
                        let ids = started.lock().unwrap_or_else(|e| e.into_inner()).clone();
                        for id in ids {
                            let _ = docker_do(
                                &sctx,
                                hc.as_ref(),
                                "DELETE",
                                &format!("/containers/{}?force=true&v=true", path_escape(&id)),
                                None,
                            )
                            .await;
                        }
                        let _ = docker_do(
                            &sctx,
                            hc.as_ref(),
                            "DELETE",
                            &format!("/networks/{}", path_escape(&net_name)),
                            None,
                        )
                        .await;
                    })
                    .await;
                })
            })
        };

        let mut aliases = BTreeMap::new();
        for s in services {
            let step = async {
                let pull = ensure_guest_image(ctx, hc.as_ref(), &s.image);
                tokio::time::timeout(SERVICE_PULL_TIMEOUT.get(), pull)
                    .await
                    .map_err(|_| io::Error::other("context deadline exceeded"))?
                    .map_err(|e| io::Error::other(format!("service {}: {e}", s.name)))?;

                let tmpfs: BTreeMap<&str, &str> =
                    s.tmpfs.iter().map(|t| (t.as_str(), "rw")).collect();
                let env_list: Vec<String> =
                    s.env.iter().map(|(k, v)| format!("{k}={v}")).collect();
                let mut body = json!({
                    "Image": s.image,
                    "Cmd": s.command,
                    "User": s.user,
                    "Env": env_list,
                    "HostConfig": {
                        "NetworkMode": net_name,
                        "Tmpfs": tmpfs,
                        "SecurityOpt": ["no-new-privileges:true"],
                        "ReadonlyRootfs": false,
                    },
                    "NetworkingConfig": {
                        "EndpointsConfig": {
                            net_name: {"Aliases": [s.name]},
                        },
                    },
                });
                if !s.healthcheck.is_empty() {
                    body["Healthcheck"] = json!({
                        "Test": s.healthcheck,
                        "Interval": 1_000_000_000_i64,
                        "Timeout": 2_000_000_000_i64,
                        "Retries": 30,
                        "StartPeriod": 500_000_000_i64,
                    });
                }

                let cname = service_container_name(key, &s.name);
                let (id, recovered) =
                    create_guest_service_container(ctx, hc.as_ref(), &cname, &body)
                        .await
                        .map_err(|e| io::Error::other(format!("service {} create: {e}", s.name)))?;
                if recovered {
                    tracing::warn!(service = %s.name, container = %cname, "removed stale guest service container after name conflict");
                    if let Some(n) = notify {
                        n(ServiceNotice {
                            kind: "services_recovered".to_string(),
                            service: s.name.clone(),
                            detail: format!(
                                "Removed stale {} container from an interrupted turn retry",
                                s.name
                            ),
                        });
                    }
                }
                started
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(id.clone());
                docker_do(
                    ctx,
                    hc.as_ref(),
                    "POST",
                    &format!("/containers/{}/start", path_escape(&id)),
                    None,
                )
                .await
                .map_err(|e| io::Error::other(format!("service {} start: {e}", s.name)))?;

                wait_guest_service_ready(ctx, hc.as_ref(), &id, net_name, s)
                    .await
                    .map_err(|e| io::Error::other(format!("service {}: {e}", s.name)))
            }
            .await;
            match step {
                Ok(ip) if !ip.is_empty() => {
                    aliases.insert(s.name.clone(), ip);
                }
                Ok(_) => {}
                Err(e) => {
                    stop().await;
                    return Err(e);
                }
            }
        }

        if let Err(e) = or_cancelled(ctx, async {
            client.ensure_bridge_aliases(aliases).await.map_err(gerr)
        })
        .await
        {
            stop().await;
            return Err(io::Error::other(format!(
                "register guest service DNS aliases: {e}"
            )));
        }
        Ok(stop)
    }
}

impl ServiceBackend for MicroVm {
    fn start_services<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
        key: &'a str,
        services: &'a [Service],
        notify: Option<&'a ServiceNoticeFn>,
    ) -> BoxFuture<'a, io::Result<(String, StopFn)>> {
        Box::pin(MicroVm::start_services(
            self, ctx, run_id, key, services, notify,
        ))
    }
}

impl ProxyBackend for MicroVm {
    fn start_docker_proxy<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
        _workspace_id: &'a str,
        key: &'a str,
    ) -> BoxFuture<'a, io::Result<TurnDocker>> {
        Box::pin(MicroVm::start_docker_proxy(self, ctx, run_id, key))
    }
}

#[cfg(test)]
#[path = "microvm_docker_tests.rs"]
mod tests;
