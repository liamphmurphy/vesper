//! Playgrounds in their own microVMs: a run's workspace, its services and
//! its processes, reachable through host loopback listeners.
//!
//! Ported from `server/internal/runner/microvm_playground.go`. The
//! `playground` package is unported; its types are the stand-ins in
//! [`super::sandbox_shared`].
//!
//! Security invariant (unchanged): a playground VM never attaches
//! `home.ext4`, so `/home/node` stays an empty tmpfs overlay isolated from
//! harness OAuth credentials. The first-page warm-up and the playground
//! reverse proxies never follow a redirect: a 3xx `Location` from a guest
//! process pointing at a host, loopback, LAN or metadata address would make the
//! runner request it on the host network.
//!
//! Two small differences from Go: a log subscriber that can't keep up drops
//! lines the same way, but its channel closes when the hub does rather than
//! through a second signal; and `attach_playground_proxy` reads only an
//! explicit non-default port from `PLAYGROUND_URL` (`url::Url` drops `:80`).

use std::collections::{HashMap, VecDeque};
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use axum::Router;
use axum::extract::Request;
use axum::response::IntoResponse;
use chrono::Utc;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_guest_proto::{ExecReq, PORT_PLAYGROUND, write_playground_header};

use super::backend::ExecSpec;
use super::dependencies::dependency_env;
use super::microvm_backend::{
    DKR_DISK_LABEL, DKR_TEMPLATE_SIZE, MicroVm, cache_drives, cancelled, guest_err, or_cancelled,
    path_join, proxy_client, proxy_request, within,
};
use super::microvm_docker::VmDocker;
use super::microvm_trust::apply_trust_env;
use super::sandbox_shared::{
    EmitLogFn, HOME_PATH, PLAYGROUND_BACKGROUND_GRACE, PLAYGROUND_HOST, PLAYGROUND_READY_TIMEOUT,
    PLAYGROUND_SETUP, PLAYGROUND_SETUP_TIMEOUT, PLAYGROUND_TOOLS, PLAYGROUND_WARM_UP_TIMEOUT,
    PlaygroundBackend, PlaygroundError, PlaygroundLogLine, PlaygroundRun, PlaygroundSpec,
    PlaygroundStartError, StepFn, WORKSPACE_PATH, go_duration, join_and, nix_install_script,
    playground_key, playground_network, process_script, setup_script, starting_step,
};
use crate::microvm::driver::{BoxFuture, DriveSpec, VirtioFsSpec, VmConfig};
use crate::microvm::egress::INTERNAL_PLAYGROUND_HOST;
use crate::microvm::{Egress, EgressConfig, Vm};

/// Logs kept per playground.
const PLAYGROUND_LOG_LINES: usize = 2000;
/// Lines a follower may fall behind before it starts losing them.
const LOG_SUBSCRIBER_BUFFER: usize = 128;
/// The longest log line kept; a longer one ends that pipe's capture.
const MAX_LOG_LINE: usize = 1 << 20;
/// How much of the log a start failure carries.
const FAILURE_LOG_LINES: usize = 60;

#[derive(Default)]
struct LogHubState {
    lines: VecDeque<PlaygroundLogLine>,
    closed: bool,
    subs: HashMap<u64, mpsc::Sender<PlaygroundLogLine>>,
}

/// A playground's recent log lines and the followers of them.
pub(crate) struct PlaygroundLogHub {
    max: usize,
    next_sub: AtomicU64,
    st: StdMutex<LogHubState>,
    done: CancellationToken,
}

impl PlaygroundLogHub {
    fn new(max: usize) -> Self {
        PlaygroundLogHub {
            max: if max == 0 { 1000 } else { max },
            next_sub: AtomicU64::new(0),
            st: StdMutex::default(),
            done: CancellationToken::new(),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, LogHubState> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn add(&self, l: PlaygroundLogLine) {
        let mut st = self.state();
        if st.lines.len() >= self.max {
            st.lines.pop_front();
        }
        st.lines.push_back(l.clone());
        for tx in st.subs.values() {
            let _ = tx.try_send(l.clone());
        }
    }

    fn close(&self) {
        let mut st = self.state();
        if st.closed {
            return;
        }
        st.closed = true;
        self.done.cancel();
        st.subs.clear();
    }

    /// The last `n` lines, newline-joined and trimmed.
    fn tail_text(&self, n: usize) -> String {
        let st = self.state();
        if n == 0 || st.lines.is_empty() {
            return String::new();
        }
        let start = st.lines.len().saturating_sub(n);
        let text: Vec<&str> = st
            .lines
            .iter()
            .skip(start)
            .map(|l| l.text.as_str())
            .collect();
        text.join("\n").trim().to_string()
    }

    async fn stream(
        &self,
        ctx: &CancellationToken,
        tail: usize,
        follow: bool,
        emit: EmitLogFn<'_>,
    ) -> io::Result<()> {
        let (snap, mut sub) = {
            let mut st = self.state();
            let snap: Vec<PlaygroundLogLine> = if tail > 0 && !st.lines.is_empty() {
                let start = st.lines.len().saturating_sub(tail);
                st.lines.iter().skip(start).cloned().collect()
            } else {
                Vec::new()
            };
            let sub = (follow && !st.closed).then(|| {
                let id = self.next_sub.fetch_add(1, Ordering::Relaxed);
                let (tx, rx) = mpsc::channel(LOG_SUBSCRIBER_BUFFER);
                st.subs.insert(id, tx);
                (id, rx)
            });
            (snap, sub)
        };
        let result = async {
            for l in snap {
                emit(l)?;
            }
            let Some((_, rx)) = sub.as_mut() else {
                return Ok(());
            };
            loop {
                tokio::select! {
                    () = ctx.cancelled() => return Err(cancelled()),
                    () = self.done.cancelled() => return Ok(()),
                    l = rx.recv() => match l {
                        None => return Ok(()),
                        Some(l) => emit(l)?,
                    },
                }
            }
        }
        .await;
        if let Some((id, _)) = sub {
            self.state().subs.remove(&id);
        }
        result
    }
}

/// Copies a pipe into the hub line by line, then discards the rest.
async fn stream_playground_pipe(
    hub: Arc<PlaygroundLogHub>,
    source: String,
    stream_name: &'static str,
    r: impl AsyncRead + Unpin,
) {
    let mut r = BufReader::new(r);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        // One byte past the cap tells a too-long line from one that ends.
        let n = (&mut r)
            .take(MAX_LOG_LINE as u64 + 1)
            .read_until(b'\n', &mut buf)
            .await;
        match n {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if buf.last() == Some(&b'\n') {
            buf.pop();
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }
        } else if buf.len() > MAX_LOG_LINE {
            break;
        }
        hub.add(PlaygroundLogLine {
            time: Utc::now(),
            source: source.clone(),
            stream: stream_name.to_string(),
            text: String::from_utf8_lossy(&buf).into_owned(),
        });
    }
    let _ = tokio::io::copy(&mut r, &mut tokio::io::sink()).await;
}

/// A running playground's VM and what serves it.
pub(crate) struct ActivePlaygroundVm {
    id: Uuid,
    dir: PathBuf,
    spec: PlaygroundSpec,
    vm: Option<Arc<dyn Vm>>,
    _egress: Option<Arc<Egress>>,
    addrs: HashMap<String, String>,
    listeners: StdMutex<Vec<JoinHandle<()>>>,
    logs: Arc<PlaygroundLogHub>,
    stopped: AtomicBool,
}

impl ActivePlaygroundVm {
    /// Ends the playground: logs, port forwards, the VM (10 s at most) and its
    /// directory. Safe to call more than once.
    async fn stop(&self, ctx: &CancellationToken) {
        if self.stopped.swap(true, Ordering::AcqRel) {
            return;
        }
        self.logs.close();
        for h in self
            .listeners
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
        {
            h.abort();
        }
        if let Some(vm) = &self.vm {
            let _ = or_cancelled(ctx, within(Duration::from_secs(10), vm.stop())).await;
        }
        if !self.dir.as_os_str().is_empty() {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// A handler that sends each request to the process its path routes to
    /// (the longest matching route first, else the first process with an
    /// address); `None` when nothing is listening yet.
    fn reverse_proxy(&self) -> Option<Router> {
        let local = |name: &str| -> Option<url::Url> {
            let addr = self.addrs.get(name).filter(|a| !a.is_empty())?;
            url::Url::parse(&format!("http://{addr}")).ok()
        };
        let mut routes: Vec<(String, url::Url)> = self
            .spec
            .routes
            .iter()
            .filter_map(|rt| local(&rt.process).map(|u| (rt.path.clone(), u)))
            .collect();
        // Stable, longest prefix first.
        routes.sort_by_key(|(prefix, _)| std::cmp::Reverse(prefix.len()));
        let fallback = self.spec.processes.iter().find_map(|p| local(&p.name));
        if fallback.is_none() && routes.is_empty() {
            return None;
        }
        let client = playground_client();
        let routes = Arc::new(routes);
        let fallback = Arc::new(fallback);
        Some(Router::new().fallback(move |req: Request| {
            let (client, routes, fallback) = (client.clone(), routes.clone(), fallback.clone());
            async move {
                let path = req.uri().path().to_string();
                for (prefix, upstream) in routes.iter() {
                    if path == *prefix
                        || path.starts_with(&format!("{}/", prefix.trim_end_matches('/')))
                        || prefix == "/"
                    {
                        return proxy_request(&client, upstream, req).await;
                    }
                }
                match fallback.as_ref() {
                    Some(upstream) => proxy_request(&client, upstream, req).await,
                    None => http::StatusCode::NOT_FOUND.into_response(),
                }
            }
        }))
    }
}

/// Talks directly to local playground listeners: no `HTTP_PROXY`, no redirects.
fn playground_client() -> reqwest::Client {
    proxy_client(false)
}

/// Loads the first page so the first real request isn't the slow one. Any
/// failure, and any redirect, is ignored.
pub(crate) async fn warm_up_playground_route(ctx: &CancellationToken, addr: &str) {
    let client = playground_client();
    let get = async {
        if let Ok(res) = client.get(format!("http://{addr}/")).send().await {
            let _ = res.bytes().await;
        }
        Ok(())
    };
    let _ = or_cancelled(ctx, within(PLAYGROUND_WARM_UP_TIMEOUT.get(), get)).await;
}

/// Forwards each connection on `ln` to `guest_port` in the guest.
async fn serve_playground_port_forward(ln: TcpListener, vm: Arc<dyn Vm>, guest_port: u16) {
    loop {
        let Ok((mut conn, _)) = ln.accept().await else {
            return;
        };
        let vm = vm.clone();
        tokio::spawn(async move {
            let Ok(Ok(mut vconn)) =
                tokio::time::timeout(Duration::from_secs(5), vm.dial_vsock(PORT_PLAYGROUND)).await
            else {
                return;
            };
            if write_playground_header(&mut vconn, guest_port)
                .await
                .is_err()
            {
                return;
            }
            let _ = tokio::io::copy_bidirectional(&mut conn, &mut vconn).await;
        });
    }
}

/// Waits until the guest listens on `port`, the process behind it exits, or
/// the ready timeout passes.
async fn wait_guest_port_listening(
    ctx: &CancellationToken,
    client: &crate::microvm::driver::GuestClient,
    port: u16,
    exited: &mut oneshot::Receiver<String>,
) -> io::Result<()> {
    let timeout = PLAYGROUND_READY_TIMEOUT.get();
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let probe = within(Duration::from_secs(1), async {
            client.check_tcp_port(port).await.map_err(guest_err)
        });
        if let Ok(true) = or_cancelled(ctx, probe).await {
            return Ok(());
        }
        tokio::select! {
            exit = &mut *exited => {
                let exit = exit.unwrap_or_else(|_| "exited".to_string());
                return Err(io::Error::other(format!("{exit} before listening on its port")));
            }
            () = ctx.cancelled() => return Err(cancelled()),
            () = tokio::time::sleep_until(deadline) => {
                return Err(io::Error::other(format!(
                    "wasn't listening on 0.0.0.0:{port} after {}",
                    go_duration(timeout)
                )));
            }
            () = tokio::time::sleep(Duration::from_millis(50)) => {}
        }
    }
}

fn playground_err(msg: String, logs: &PlaygroundLogHub) -> PlaygroundStartError {
    PlaygroundError {
        msg,
        log: logs.tail_text(FAILURE_LOG_LINES),
    }
    .into()
}

impl MicroVm {
    fn playgrounds(&self) -> std::sync::MutexGuard<'_, HashMap<Uuid, Arc<ActivePlaygroundVm>>> {
        self.st
            .playgrounds
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn playground_dir(&self, id: Uuid) -> io::Result<PathBuf> {
        if self.cfg.state_dir.as_os_str().is_empty() {
            return Err(io::Error::other("microvm: StateDir is required"));
        }
        Ok(self.cfg.state_dir.join("playgrounds").join(id.to_string()))
    }

    /// Starts a playground fresh, replacing one running, and returns where
    /// each non-background process listens on the host.
    pub async fn start_playground(
        &self,
        ctx: &CancellationToken,
        pg: PlaygroundRun,
        step: StepFn<'_>,
    ) -> Result<HashMap<String, String>, PlaygroundStartError> {
        let _ = self.stop_playground(ctx, pg.id).await;

        let pg_dir = self.playground_dir(pg.id)?;
        std::fs::create_dir_all(&pg_dir)?;

        let mut ap = ActivePlaygroundVm {
            id: pg.id,
            dir: pg_dir,
            spec: pg.spec.clone(),
            vm: None,
            _egress: None,
            addrs: HashMap::new(),
            listeners: StdMutex::default(),
            logs: Arc::new(PlaygroundLogHub::new(PLAYGROUND_LOG_LINES)),
            stopped: AtomicBool::new(false),
        };
        match self
            .boot_and_start_playground(ctx, &mut ap, &pg, step)
            .await
        {
            Ok(()) => {
                let addrs = ap.addrs.clone();
                self.playgrounds().insert(pg.id, Arc::new(ap));
                Ok(addrs)
            }
            Err(e) => {
                ap.stop(&CancellationToken::new()).await;
                Err(e)
            }
        }
    }

    async fn boot_and_start_playground(
        &self,
        ctx: &CancellationToken,
        ap: &mut ActivePlaygroundVm,
        pg: &PlaygroundRun,
        step: StepFn<'_>,
    ) -> Result<(), PlaygroundStartError> {
        let driver = self.driver()?.clone();
        let spec = &pg.spec;
        let logs = ap.logs.clone();

        // Security invariant: never attach home.ext4 to a playground VM.
        let mut drives = vec![DriveSpec {
            path: self.cfg.rootfs_path.clone(),
            read_only: true,
        }];
        let mut shares = Vec::new();
        if let Some(host_dir) = self.host_workspace_path(&pg.run_id) {
            shares.push(VirtioFsSpec {
                tag: "workspace".to_string(),
                host_dir,
                read_only: false,
            });
        } else {
            let run_dir = self.run_dir(&pg.run_id)?;
            let parent_ws = run_dir.join("workspace.ext4");
            if let Err(e) = std::fs::metadata(&parent_ws) {
                return Err(io::Error::other(format!(
                    "playground workspace missing for run {}: {e}",
                    pg.run_id
                ))
                .into());
            }
            let pg_ws = ap.dir.join("workspace.ext4");
            super::disk::clone_file(&parent_ws, &pg_ws)
                .map_err(|e| io::Error::other(format!("clone workspace for playground: {e}")))?;
            drives.push(DriveSpec {
                path: pg_ws,
                read_only: false,
            });
        }

        if !spec.services.is_empty() {
            let size = if self.cfg.test_docker_bytes > 0 {
                self.cfg.test_docker_bytes
            } else {
                DKR_TEMPLATE_SIZE
            };
            let tmpl = self
                .ensure_ext4_template(ctx, "dkr.ext4", DKR_DISK_LABEL, size)
                .await?;
            let pg_dkr = ap.dir.join("docker.ext4");
            super::disk::clone_file(&tmpl, &pg_dkr)
                .map_err(|e| io::Error::other(format!("clone docker disk for playground: {e}")))?;
            drives.push(DriveSpec {
                path: pg_dkr,
                read_only: false,
            });
        }
        if let Some(cs) = &self.cfg.cache_store {
            drives.extend(cache_drives(cs));
        }

        let eg = Arc::new(Egress::new(EgressConfig {
            cache_handler: self.cache_handler(),
            resolver: self.cfg.resolver.clone(),
            test_upstreams: self.cfg.test_upstreams.clone(),
            ..EgressConfig::default()
        }));
        let cpus = if self.cfg.cpus <= 0 { 2 } else { self.cfg.cpus };
        let mem_mb = if self.cfg.memory_mb <= 0 {
            2048
        } else {
            self.cfg.memory_mb
        };
        let started = or_cancelled(
            ctx,
            driver.start(VmConfig {
                kernel_path: self.cfg.kernel_path.clone(),
                cpus: u32::try_from(cpus).unwrap_or(2),
                memory_bytes: u64::try_from(mem_mb).unwrap_or(0) << 20,
                drives,
                shares,
                listeners: eg.listeners(),
                ..VmConfig::default()
            }),
        )
        .await;
        ap._egress = Some(eg);
        let vm = started.map_err(|e| io::Error::other(format!("boot playground VM: {e}")))?;
        ap.vm = Some(vm.clone());
        let client = vm.client();
        self.trust_new_vm(&client).await;

        let nix_files: Vec<_> = self
            .nix_conf_file_write()
            .into_iter()
            .chain(self.nix_registry_file_write())
            .collect();
        if !nix_files.is_empty() {
            or_cancelled(ctx, async {
                client.write_files(nix_files).await.map_err(guest_err)
            })
            .await
            .map_err(|e| io::Error::other(format!("configure playground nix: {e}")))?;
        }
        if !spec.nix_packages.is_empty() {
            let r = or_cancelled(ctx, async {
                client.start_nix_daemon().await.map_err(guest_err)
            })
            .await;
            if let Err(e) = r
                && !driver.is_memory()
            {
                return Err(io::Error::other(format!("start playground nix-daemon: {e}")).into());
            }
        }

        if !spec.services.is_empty() || !spec.nix_packages.is_empty() {
            step(&starting_step(spec));
        }
        if !spec.services.is_empty() {
            let hc: Arc<dyn super::microvm_docker::DockerTransport> =
                Arc::new(VmDocker { vm: vm.clone() });
            let key = playground_key(pg.id);
            let net_name = format!("vesper-pg-{key}");
            if let Err(e) = self
                .start_guest_services(
                    ctx,
                    &client,
                    &hc,
                    &net_name,
                    &format!("pg-{key}"),
                    &spec.services,
                    None,
                )
                .await
            {
                return Err(playground_err(e.to_string(), &logs));
            }
        }

        let mut base_env = dependency_env("/cache", WORKSPACE_PATH);
        for (k, v) in [
            ("HOME", HOME_PATH),
            ("USER", "node"),
            ("LOGNAME", "node"),
            ("TMPDIR", "/tmp"),
            ("GOCACHE", "/tmp/go-build"),
            ("NIX_REMOTE", "daemon"),
        ] {
            base_env.insert(k.to_string(), v.to_string());
        }
        base_env.insert(
            "PATH".to_string(),
            format!(
                "{HOME_PATH}/.nix-profile/bin:/usr/local/go/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:/nix/var/nix/profiles/default/bin"
            ),
        );
        self.apply_cache_env(&mut base_env);
        apply_trust_env(&self.cfg.extra_ca_certs, &mut base_env);
        base_env.extend(spec.env.iter().map(|(k, v)| (k.clone(), v.clone())));

        if !spec.nix_packages.is_empty()
            && let Err(e) = self
                .run_playground_one_shot(
                    ctx,
                    &client,
                    &logs,
                    PLAYGROUND_TOOLS,
                    &nix_install_script(&spec.nix_packages),
                    &base_env,
                )
                .await
        {
            return Err(playground_err(
                format!("installing {} {e}", spec.nix_packages.join(", ")),
                &logs,
            ));
        }
        if !spec.setup.is_empty() {
            step("Running setup");
            if let Err(e) = self
                .run_playground_one_shot(
                    ctx,
                    &client,
                    &logs,
                    PLAYGROUND_SETUP,
                    &setup_script(&spec.setup),
                    &base_env,
                )
                .await
            {
                return Err(playground_err(format!("setup {e}"), &logs));
            }
        }

        let names: Vec<String> = spec.processes.iter().map(|p| p.name.clone()).collect();
        step(&format!("Starting {}", join_and(&names)));

        let mut exits: HashMap<String, oneshot::Receiver<String>> = HashMap::new();
        for p in &spec.processes {
            let mut env = base_env.clone();
            env.extend(p.env.iter().map(|(k, v)| (k.clone(), v.clone())));
            if p.port > 0 {
                env.insert("PORT".to_string(), p.port.to_string());
            }
            let dir = path_join(&spec.directory, &p.dir);
            let started = or_cancelled(ctx, async {
                client
                    .start_exec(&ExecReq {
                        argv: vec!["bash".into(), "-c".into(), process_script(&dir, &p.command)],
                        env: env.into_iter().collect(),
                        dir: WORKSPACE_PATH.to_string(),
                        uid: 1000,
                        gid: 1000,
                        ..ExecReq::default()
                    })
                    .await
                    .map_err(guest_err)
            })
            .await;
            let mut rp = match started {
                Ok(rp) => rp,
                Err(e) => {
                    return Err(playground_err(format!("start {}: {e}", p.name), &logs));
                }
            };
            if let Some(out) = rp.take_stdout() {
                tokio::spawn(stream_playground_pipe(
                    logs.clone(),
                    p.name.clone(),
                    "stdout",
                    out,
                ));
            }
            if let Some(err) = rp.take_stderr() {
                tokio::spawn(stream_playground_pipe(
                    logs.clone(),
                    p.name.clone(),
                    "stderr",
                    err,
                ));
            }
            let (tx, rx) = oneshot::channel();
            tokio::spawn(async move {
                let msg = match rp.wait().await {
                    Ok(ex) => format!("exited with code {}", ex.code),
                    Err(e) => e.to_string(),
                };
                let _ = tx.send(msg);
                rp.close();
            });
            exits.insert(p.name.clone(), rx);
        }

        for p in spec.processes.iter().filter(|p| !p.background()) {
            step(&format!("Waiting for {} on :{}", p.name, p.port));
            let Some(rx) = exits.get_mut(&p.name) else {
                continue;
            };
            if let Err(e) = wait_guest_port_listening(ctx, &client, p.port, rx).await {
                return Err(playground_err(format!("{} {e}", p.name), &logs));
            }
            let ln = TcpListener::bind("127.0.0.1:0").await?;
            ap.addrs
                .insert(p.name.clone(), ln.local_addr()?.to_string());
            let fwd = tokio::spawn(serve_playground_port_forward(ln, vm.clone(), p.port));
            ap.listeners
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(fwd);
        }

        for p in spec.processes.iter().filter(|p| p.background()) {
            step(&format!("Checking {}", p.name));
            let Some(rx) = exits.get_mut(&p.name) else {
                continue;
            };
            tokio::select! {
                exit = rx => {
                    let exit = exit.unwrap_or_else(|_| "exited".to_string());
                    return Err(playground_err(format!("{} {exit}", p.name), &logs));
                }
                () = tokio::time::sleep(PLAYGROUND_BACKGROUND_GRACE.get()) => {}
                () = ctx.cancelled() => return Err(cancelled().into()),
            }
        }

        if let Some(p) = spec.route("/")
            && !p.background()
        {
            step(&format!("Loading {}'s first page", p.name));
            if let Some(addr) = ap.addrs.get(&p.name) {
                warm_up_playground_route(ctx, addr).await;
            }
        }
        Ok(())
    }

    /// Runs one setup script to completion in the guest, logging its output.
    async fn run_playground_one_shot(
        &self,
        ctx: &CancellationToken,
        client: &crate::microvm::driver::GuestClient,
        hub: &Arc<PlaygroundLogHub>,
        source: &str,
        script: &str,
        env: &HashMap<String, String>,
    ) -> io::Result<()> {
        let timeout = PLAYGROUND_SETUP_TIMEOUT.get();
        let mut rp = or_cancelled(ctx, async {
            client
                .start_exec(&ExecReq {
                    argv: vec!["bash".into(), "-c".into(), script.to_string()],
                    env: env.clone().into_iter().collect(),
                    dir: WORKSPACE_PATH.to_string(),
                    uid: 1000,
                    gid: 1000,
                    ..ExecReq::default()
                })
                .await
                .map_err(guest_err)
        })
        .await?;
        let out = rp.take_stdout();
        let err = rp.take_stderr();
        let pipes = async {
            let a = async {
                if let Some(r) = out {
                    stream_playground_pipe(hub.clone(), source.to_string(), "stdout", r).await;
                }
            };
            let b = async {
                if let Some(r) = err {
                    stream_playground_pipe(hub.clone(), source.to_string(), "stderr", r).await;
                }
            };
            tokio::join!(a, b);
        };
        let finished = tokio::select! {
            biased;
            () = ctx.cancelled() => Err(cancelled()),
            r = tokio::time::timeout(timeout, async {
                pipes.await;
                rp.wait().await
            }) => match r {
                Ok(r) => r.map_err(guest_err),
                Err(_) => Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("took longer than {}", go_duration(timeout)),
                )),
            },
        };
        let ex = match finished {
            Ok(ex) => ex,
            Err(e) => {
                let _ = rp.kill(vesper_guest_proto::KILL_GRACE).await;
                rp.close();
                return Err(e);
            }
        };
        rp.close();
        if ex.code != 0 {
            return Err(io::Error::other(format!("exited with code {}", ex.code)));
        }
        Ok(())
    }

    /// Stops the playground and removes its files, or just the files when it
    /// isn't running here.
    pub async fn stop_playground(&self, ctx: &CancellationToken, id: Uuid) -> io::Result<()> {
        let ap = self.playgrounds().remove(&id);
        if let Some(ap) = ap {
            ap.stop(ctx).await;
            return Ok(());
        }
        if let Ok(dir) = self.playground_dir(id) {
            let _ = std::fs::remove_dir_all(dir);
        }
        Ok(())
    }

    pub fn running_playgrounds(&self) -> Vec<Uuid> {
        self.playgrounds().keys().copied().collect()
    }

    /// Reads a workspace-relative file from the playground's VM.
    pub async fn read_playground_file(
        &self,
        ctx: &CancellationToken,
        id: Uuid,
        rel: &str,
    ) -> io::Result<Vec<u8>> {
        let ap = self.playgrounds().get(&id).cloned();
        let Some(vm) = ap.and_then(|ap| ap.vm.clone()) else {
            return Err(io::Error::other("the playground isn't running"));
        };
        let clean = super::microvm_backend::path_clean(&format!("/{rel}"));
        if rel.contains("..") {
            return Err(io::Error::other(format!("invalid path {rel:?}")));
        }
        let target = match clean.trim_start_matches('/') {
            "" => WORKSPACE_PATH.to_string(),
            t => path_join(WORKSPACE_PATH, t),
        };
        let client = vm.client();
        or_cancelled(ctx, async {
            client
                .read_file(&target, PLAYGROUND_MAX_SPEC_BYTES + 1)
                .await
                .map_err(guest_err)
        })
        .await
    }

    /// Streams the playground's logs.
    pub async fn playground_logs(
        &self,
        ctx: &CancellationToken,
        id: Uuid,
        tail: usize,
        follow: bool,
        emit: EmitLogFn<'_>,
    ) -> io::Result<()> {
        let logs = self.playgrounds().get(&id).map(|ap| ap.logs.clone());
        let Some(logs) = logs else {
            return Err(io::Error::other("the playground isn't running"));
        };
        logs.stream(ctx, tail, follow, emit).await
    }

    pub(crate) async fn cleanup_playgrounds(&self, ctx: &CancellationToken) {
        let list: Vec<Arc<ActivePlaygroundVm>> =
            self.playgrounds().drain().map(|(_, ap)| ap).collect();
        for ap in list {
            ap.stop(ctx).await;
        }
    }

    /// Lets a turn whose networks include a playground's reach it at
    /// `playground.vesper.internal`, rewriting `PLAYGROUND_URL` (and
    /// `PLAYGROUND_ENTER_URL`) to match. Returns whether it attached.
    pub(crate) fn attach_playground_proxy(
        &self,
        spec: &ExecSpec,
        env: &mut HashMap<String, String>,
        eg: Option<&Arc<Egress>>,
    ) -> bool {
        let Some(eg) = eg else { return false };
        if spec.networks.is_empty() {
            return false;
        }
        let Some(pg_net) = spec
            .networks
            .iter()
            .find(|n| n.starts_with("vesper-play-") || n.starts_with("lazyagents-play-"))
        else {
            return false;
        };

        // The runner sets PLAYGROUND_URL=http://playground:<gatewayPort>:
        // proxy playground.vesper.internal to 127.0.0.1:<gatewayPort>.
        if let Some(raw) = env.get("PLAYGROUND_URL").filter(|r| !r.is_empty()).cloned()
            && let Ok(u) = url::Url::parse(&raw)
            && u.host_str()
                .is_some_and(|h| h.eq_ignore_ascii_case(PLAYGROUND_HOST))
            && let Some(port) = u.port()
            && let Ok(target) = url::Url::parse(&format!("http://127.0.0.1:{port}"))
        {
            let client = playground_client();
            let target = Arc::new(target);
            eg.set_playground_handler(Some(Router::new().fallback(move |req: Request| {
                let (client, target) = (client.clone(), target.clone());
                async move { proxy_request(&client, &target, req).await }
            })));
            let old_base = format!(
                "{}://{}:{port}",
                u.scheme(),
                u.host_str().unwrap_or_default()
            );
            let new_base = format!("http://{INTERNAL_PLAYGROUND_HOST}");
            env.insert(
                "PLAYGROUND_URL".to_string(),
                raw.replacen(&old_base, &new_base, 1),
            );
            if let Some(enter) = env
                .get("PLAYGROUND_ENTER_URL")
                .filter(|e| !e.is_empty())
                .cloned()
            {
                env.insert(
                    "PLAYGROUND_ENTER_URL".to_string(),
                    enter.replacen(&old_base, &new_base, 1),
                );
            }
            return true;
        }

        let matched = self
            .playgrounds()
            .values()
            .find(|ap| &playground_network(ap.id) == pg_net)
            .cloned();
        let Some(matched) = matched else { return false };
        let Some(h) = matched.reverse_proxy() else {
            return false;
        };
        eg.set_playground_handler(Some(h));
        if env.get("PLAYGROUND_URL").is_none_or(|u| u.is_empty()) {
            env.insert(
                "PLAYGROUND_URL".to_string(),
                format!("http://{INTERNAL_PLAYGROUND_HOST}"),
            );
        }
        true
    }
}

/// `playground.MaxSpecBytes`: the most of a file `read_playground_file` reads
/// (one more is asked for to tell a too-large file).
const PLAYGROUND_MAX_SPEC_BYTES: i64 = 8 << 20;

impl PlaygroundBackend for MicroVm {
    fn start_playground<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        pg: PlaygroundRun,
        step: StepFn<'a>,
    ) -> BoxFuture<'a, Result<HashMap<String, String>, PlaygroundStartError>> {
        Box::pin(MicroVm::start_playground(self, ctx, pg, step))
    }

    fn stop_playground<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        id: Uuid,
    ) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(MicroVm::stop_playground(self, ctx, id))
    }

    fn running_playgrounds<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
    ) -> BoxFuture<'a, io::Result<Vec<Uuid>>> {
        Box::pin(async move { Ok(MicroVm::running_playgrounds(self)) })
    }

    fn stack_name(&self) -> String {
        "microvm".to_string()
    }

    fn playground_network(&self, id: Uuid) -> String {
        playground_network(id)
    }

    fn pull_missing<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        _image: &'a str,
    ) -> BoxFuture<'a, io::Result<bool>> {
        Box::pin(async { Ok(false) })
    }

    fn read_file<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        id: Uuid,
        path: &'a str,
    ) -> BoxFuture<'a, io::Result<Vec<u8>>> {
        Box::pin(MicroVm::read_playground_file(self, ctx, id, path))
    }

    fn logs<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        id: Uuid,
        tail: usize,
        follow: bool,
        emit: EmitLogFn<'a>,
    ) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(MicroVm::playground_logs(self, ctx, id, tail, follow, emit))
    }
}

#[cfg(test)]
#[path = "microvm_playground_tests.rs"]
mod tests;
