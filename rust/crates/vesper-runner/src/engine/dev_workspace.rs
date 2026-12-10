//! Persistent standalone Nix + LazyVim dev workspace lifecycle and terminal
//! WebSocket handler. Port of `server/internal/runner/dev_workspace.go`.
//!
//! Stand-in traits for domains/modules not wired directly here:
//! - [`TerminalPorts`]: port allocation and custom HTTP handler registration
//!   (implemented by the playground host during integration).
//! - [`TerminalAuth`]: browser session cookie validation (stand-in for
//!   `vesper_http::session::valid_session` / Go `auth.ValidSession`).
//! - [`DevWorkspaceScripts`]: shell script generation for Nix setup, shell
//!   config sync, repo cloning, and branch checkout (stand-in for the unported
//!   `server/internal/devworkspace` package).

use std::future::Future;
use std::io;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use axum::Router;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{FromRequestParts, Request};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use bytes::Bytes;
use futures_util::future::BoxFuture;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_core::auth::SESSION_COOKIE;
use vesper_guest_proto::display::{DISPLAY_HEADER_SIZE, MAX_DISPLAY_FRAME_SIZE};

use super::execution::Ctx;
use super::prepare::SSH_KEY_ENV;
use super::runner_lifecycle::Runner;
use super::sandbox_shared::{DevPty, DevWorkspaceBackend};
use super::subagent_worktree::last_lines;
use crate::microvm::driver::ByteStream;
use crate::store::dev_workspace::{
    self as qdw, ClaimDevWorkspaceActionRow, UpdateDevWorkspaceStateParams,
};

/// The Dev workspace terminal's locale. Without a UTF-8 one, tmux draws every
/// non-ASCII character as `_` (box drawing, prompt glyphs, Claude Code's logo)
/// and CLIs fall back to ASCII. The PTY's tmux is also started with `-u`, in
/// case a user's shell config overrides `LANG`.
pub const DEV_TERMINAL_LANG: &str = "C.UTF-8";

/// Maximum repositories synced per script invocation.
pub const DEV_WORKSPACE_REPO_SYNC_BATCH_SIZE: usize = 100;

/// One repository configured to be auto-cloned into `/workspace`
/// (Go `devworkspace.RepoSpec`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoSpec {
    pub repo_url: String,
    pub directory: String,
}

/// Allocates and releases gateway ports for custom terminal WebSocket handlers
/// (Go's `playgroundHost` port map + `gateway.RegisterCustomHandler`).
pub trait TerminalPorts: Send + Sync {
    /// Allocates (or reuses) a gateway port for `key` and registers `handler`
    /// on it. Returns `None` when no gateway port is available.
    fn assign_port(&self, key: Uuid, handler: Router) -> Option<u16>;

    /// Unregisters any custom handler for `key` and returns its port to the
    /// pool.
    fn release_port(&self, key: Uuid);
}

/// Validates a browser session cookie for terminal WebSocket upgrades
/// (stand-in for `vesper_http::session::valid_session` / Go
/// `auth.ValidSession`).
pub trait TerminalAuth: Send + Sync {
    fn valid_session<'a>(&'a self, token: &'a str) -> BoxFuture<'a, bool>;
}

/// Generates shell scripts for the standalone dev workspace VM (stand-in for
/// the unported `server/internal/devworkspace` package).
pub trait DevWorkspaceScripts: Send + Sync {
    fn setup_nix_script(
        &self,
        rebuild: bool,
        custom_zshrc: &str,
        tmux_prefix: &str,
        custom_tmux_conf: &str,
        custom_gitconfig: &str,
        extra_packages: &[String],
    ) -> String;

    fn write_shell_config_script(
        &self,
        custom_zshrc: &str,
        tmux_prefix: &str,
        custom_tmux_conf: &str,
        custom_gitconfig: &str,
    ) -> String;

    fn sync_repos_script(&self, repos: &[RepoSpec], user_name: &str, user_email: &str) -> String;

    fn open_branch_script(
        &self,
        repos: &[RepoSpec],
        repo_url: &str,
        branch: &str,
        pr_number: i32,
        user_name: &str,
        user_email: &str,
    ) -> String;

    fn resolve_repo_dir(&self, repos: &[RepoSpec], repo_url: &str) -> String;
}

/// Opens an interactive PTY for an upgraded terminal WebSocket connection.
pub(crate) type OpenPtyFn = Arc<
    dyn Fn(CancellationToken, i32, i32) -> BoxFuture<'static, io::Result<Box<dyn DevPty>>>
        + Send
        + Sync,
>;

#[derive(Deserialize)]
struct ResizeControl {
    #[serde(default, rename = "type")]
    typ: String,
    #[serde(default)]
    cols: i32,
    #[serde(default)]
    rows: i32,
}

/// Parses the Nix system architecture from the last line of Nix setup output
/// (Go `parseArch`).
pub fn parse_arch(output: &str) -> String {
    let trimmed = output.trim();
    let Some(last) = trimmed.lines().next_back() else {
        return String::new();
    };
    match last.trim() {
        "x86_64" => "x86_64-linux".to_string(),
        "aarch64" | "arm64" => "aarch64-linux".to_string(),
        _ => String::new(),
    }
}

/// Syncs configured repositories into the dev workspace container in batches
/// of [`DEV_WORKSPACE_REPO_SYNC_BATCH_SIZE`], reporting progress via
/// `set_step`.
#[allow(clippy::too_many_arguments)]
pub async fn sync_dev_workspace_repos<F, Fut>(
    cancel: &CancellationToken,
    db: &dyn DevWorkspaceBackend,
    scripts: &dyn DevWorkspaceScripts,
    container_id: &str,
    repos: &[RepoSpec],
    user_name: &str,
    user_email: &str,
    env: &[String],
    mut set_step: F,
) -> Result<(), String>
where
    F: FnMut(String) -> Fut,
    Fut: Future<Output = ()>,
{
    let total = repos.len();
    let mut i = 0;
    while i < total {
        if cancel.is_cancelled() {
            return Err("repo sync canceled: context canceled".to_string());
        }
        let end = (i + DEV_WORKSPACE_REPO_SYNC_BATCH_SIZE).min(total);
        if total > DEV_WORKSPACE_REPO_SYNC_BATCH_SIZE {
            set_step(format!("Syncing repositories ({i}/{total})")).await;
        } else {
            set_step("Syncing repositories".to_string()).await;
        }
        let script = scripts.sync_repos_script(&repos[i..end], user_name, user_email);
        let res = db
            .exec_dev_workspace_script(cancel, container_id, &script, env)
            .await;
        if res.error.is_some() || res.code != 0 {
            let mut msg = last_lines(&res.output, 20);
            if msg.is_empty()
                && let Some(err) = res.error
            {
                msg = err.to_string();
            }
            return Err(format!("repo sync failed (exit {}): {msg}", res.code));
        }
        i = end;
    }
    Ok(())
}

/// Extracts the non-empty `vesper_session` cookie value from HTTP headers.
pub(crate) fn extract_session_cookie(headers: &HeaderMap) -> Option<&str> {
    for hv in headers.get_all(axum::http::header::COOKIE) {
        let Ok(raw) = hv.to_str() else {
            continue;
        };
        for part in raw.split(';') {
            if let Some((name, value)) = part.split_once('=')
                && name.trim() == SESSION_COOKIE
            {
                let v = value.trim();
                if !v.is_empty() {
                    return Some(v);
                }
            }
        }
    }
    None
}

fn parse_term_dimensions(query: Option<&str>) -> (i32, i32) {
    let mut cols = 0i32;
    let mut rows = 0i32;
    if let Some(q) = query {
        for pair in q.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                match k {
                    "cols" => cols = v.parse::<i32>().unwrap_or(0),
                    "rows" => rows = v.parse::<i32>().unwrap_or(0),
                    _ => {}
                }
            }
        }
    }
    if cols <= 0 {
        cols = 120;
    }
    if rows <= 0 {
        rows = 36;
    }
    (cols, rows)
}

/// Factory callback opening a live `PORT_DISPLAY` byte stream for Step Into Run GUI.
pub(crate) type OpenDisplayFn =
    Arc<dyn Fn(CancellationToken) -> BoxFuture<'static, io::Result<Box<dyn ByteStream>>> + Send + Sync>;

/// Builds the `/ws` HTTP router shared by dev workspaces and Step Into Run
/// terminal sessions, enforcing allowed `Origin` headers and session cookies
/// before upgrading the WebSocket.
pub(crate) fn terminal_router(
    origins: Vec<String>,
    auth: Option<Arc<dyn TerminalAuth>>,
    attach_err_prefix: &'static str,
    open_pty: OpenPtyFn,
) -> Router {
    terminal_router_with_display(origins, auth, attach_err_prefix, open_pty, None)
}

/// Builds `/ws` plus optional `/display` (live `PORT_DISPLAY` binary relay)
/// sharing the same Origin and session cookie gate.
pub(crate) fn terminal_router_with_display(
    origins: Vec<String>,
    auth: Option<Arc<dyn TerminalAuth>>,
    attach_err_prefix: &'static str,
    open_pty: OpenPtyFn,
    open_display: Option<OpenDisplayFn>,
) -> Router {
    let origins = Arc::new(origins);
    let ws_origins = Arc::clone(&origins);
    let ws_auth = auth.clone();
    let mut router = Router::new().route(
        "/ws",
        get(move |req: Request| {
            let origins = Arc::clone(&ws_origins);
            let auth = ws_auth.clone();
            let open_pty = Arc::clone(&open_pty);
            async move {
                handle_terminal_ws(req, &origins, auth.as_deref(), attach_err_prefix, open_pty)
                    .await
            }
        }),
    );
    if let Some(open_display) = open_display {
        router = router.route(
            "/display",
            get(move |req: Request| {
                let origins = Arc::clone(&origins);
                let auth = auth.clone();
                let open_display = Arc::clone(&open_display);
                async move {
                    handle_display_ws(req, &origins, auth.as_deref(), open_display).await
                }
            }),
        );
    }
    router
}

async fn handle_display_ws(
    req: Request,
    origins: &[String],
    auth: Option<&dyn TerminalAuth>,
    open_display: OpenDisplayFn,
) -> Response {
    let (mut parts, _body) = req.into_parts();
    let origin = parts
        .headers
        .get(axum::http::header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !origins.iter().any(|allowed| allowed == origin) {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    let Some(token) = extract_session_cookie(&parts.headers) else {
        return (StatusCode::UNAUTHORIZED, "Unauthorized").into_response();
    };
    let Some(auth) = auth else {
        return (StatusCode::UNAUTHORIZED, "Unauthorized").into_response();
    };
    if !auth.valid_session(token).await {
        return (StatusCode::UNAUTHORIZED, "Unauthorized").into_response();
    }
    let ws = match WebSocketUpgrade::from_request_parts(&mut parts, &()).await {
        Ok(ws) => ws,
        Err(rej) => return rej.into_response(),
    };
    ws.on_upgrade(move |mut socket| async move {
        let cancel = CancellationToken::new();
        match open_display(cancel).await {
            Ok(stream) => pump_display_websocket(socket, stream).await,
            Err(err) => {
                if let Ok(notice) = vesper_guest_proto::display::encode_server_msg(
                    &vesper_guest_proto::display::DisplayServerMsg::ErrorNotice {
                        code: 503,
                        message: err.to_string(),
                    },
                ) {
                    let _ = socket.send(Message::Binary(notice)).await;
                }
                let _ = socket.send(Message::Close(None)).await;
            }
        }
    })
}

/// Reads one complete `PORT_DISPLAY` 6-byte-framed binary envelope from `r`.
pub async fn read_raw_display_envelope<R: tokio::io::AsyncRead + Unpin>(
    r: &mut R,
) -> io::Result<Vec<u8>> {
    let mut hdr = [0u8; DISPLAY_HEADER_SIZE];
    r.read_exact(&mut hdr).await?;
    let len = u32::from_be_bytes([hdr[2], hdr[3], hdr[4], hdr[5]]) as usize;
    if len > MAX_DISPLAY_FRAME_SIZE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("display frame too large ({len} > {MAX_DISPLAY_FRAME_SIZE})"),
        ));
    }
    let mut out = vec![0u8; DISPLAY_HEADER_SIZE + len];
    out[..DISPLAY_HEADER_SIZE].copy_from_slice(&hdr);
    if len > 0 {
        r.read_exact(&mut out[DISPLAY_HEADER_SIZE..]).await?;
    }
    Ok(out)
}

/// Zero-reencode binary WebSocket relay for `PORT_DISPLAY` 6-byte envelopes,
/// shared between `/api/v1/desktops/{id}/stream` and Step Into Run `/display`.
pub async fn pump_display_websocket(socket: WebSocket, stream: Box<dyn ByteStream>) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let (mut guest_rd, mut guest_wr) = tokio::io::split(stream);

    let guest_to_ws = async {
        while let Ok(frame) = read_raw_display_envelope(&mut guest_rd).await {
            if ws_tx.send(Message::Binary(frame.into())).await.is_err() {
                break;
            }
        }
        let _ = ws_tx.close().await;
    };

    let ws_to_guest = async {
        while let Some(Ok(msg)) = ws_rx.next().await {
            match msg {
                Message::Binary(bytes) => {
                    if bytes.len() < DISPLAY_HEADER_SIZE {
                        break;
                    }
                    let payload_len =
                        u32::from_be_bytes([bytes[2], bytes[3], bytes[4], bytes[5]]) as usize;
                    if payload_len > MAX_DISPLAY_FRAME_SIZE
                        || DISPLAY_HEADER_SIZE + payload_len != bytes.len()
                    {
                        break;
                    }
                    if guest_wr.write_all(&bytes).await.is_err() {
                        break;
                    }
                    if guest_wr.flush().await.is_err() {
                        break;
                    }
                }
                Message::Close(_) => break,
                Message::Ping(_) | Message::Pong(_) | Message::Text(_) => {}
            }
        }
        let _ = guest_wr.shutdown().await;
    };

    tokio::select! {
        () = guest_to_ws => {}
        () = ws_to_guest => {}
    }
}

async fn handle_terminal_ws(
    req: Request,
    origins: &[String],
    auth: Option<&dyn TerminalAuth>,
    attach_err_prefix: &'static str,
    open_pty: OpenPtyFn,
) -> Response {
    let (mut parts, _body) = req.into_parts();
    // The session cookie is SameSite=Strict, which keeps other sites out but
    // not other origins on this one: a playground on a neighbouring port gets
    // the cookie too. Only Vesper's own pages may open the terminal.
    let origin = parts
        .headers
        .get(axum::http::header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !origins.iter().any(|allowed| allowed == origin) {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    let Some(token) = extract_session_cookie(&parts.headers) else {
        return (StatusCode::UNAUTHORIZED, "Unauthorized").into_response();
    };
    let Some(auth) = auth else {
        return (StatusCode::UNAUTHORIZED, "Unauthorized").into_response();
    };
    if !auth.valid_session(token).await {
        return (StatusCode::UNAUTHORIZED, "Unauthorized").into_response();
    }
    let (cols, rows) = parse_term_dimensions(parts.uri.query());
    let ws = match WebSocketUpgrade::from_request_parts(&mut parts, &()).await {
        Ok(ws) => ws,
        Err(rej) => return rej.into_response(),
    };
    ws.on_upgrade(move |socket| pump_terminal_ws(socket, cols, rows, attach_err_prefix, open_pty))
}

async fn pump_terminal_ws(
    mut ws: WebSocket,
    cols: i32,
    rows: i32,
    attach_err_prefix: &'static str,
    open_pty: OpenPtyFn,
) {
    let cancel = CancellationToken::new();
    let pty = match open_pty(cancel.clone(), cols, rows).await {
        Ok(pty) => pty,
        Err(err) => {
            let msg = format!("\r\n{attach_err_prefix}{err}\r\n");
            let _ = ws.send(Message::Text(msg.into())).await;
            let _ = ws.send(Message::Close(None)).await;
            return;
        }
    };
    pump_pty_websocket_with_cancel(ws, pty, cancel).await;
}

/// Bridges an already-upgraded WebSocket (SwiftTerm / `DevTerminalConnection`
/// wire format: binary frames = PTY I/O, JSON `{"type":"resize",...}` frames =
/// terminal resize) to an interactive [`DevPty`] without mutex contention.
pub async fn pump_pty_websocket(ws: WebSocket, pty: Box<dyn DevPty>) {
    pump_pty_websocket_with_cancel(ws, pty, CancellationToken::new()).await;
}

async fn pump_pty_websocket_with_cancel(
    mut ws: WebSocket,
    mut pty: Box<dyn DevPty>,
    cancel: CancellationToken,
) {
    let mut buf = vec![0u8; 32 * 1024];
    loop {
        tokio::select! {
            read_res = pty.read(&mut buf) => {
                match read_res {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if ws
                            .send(Message::Binary(Bytes::copy_from_slice(&buf[..n])))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                }
            }
            ws_msg = ws.recv() => {
                match ws_msg {
                    None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                    Some(Ok(msg)) => {
                        let raw: &[u8] = match &msg {
                            Message::Text(t) => t.as_bytes(),
                            Message::Binary(b) => b.as_ref(),
                            _ => continue,
                        };
                        if raw.first() == Some(&b'{')
                            && let Ok(ctrl) = serde_json::from_slice::<ResizeControl>(raw)
                            && ctrl.typ == "resize"
                        {
                            let _ = pty.resize(&cancel, ctrl.cols, ctrl.rows).await;
                            continue;
                        }
                        if let Err(err) = pty.write_all(raw).await
                            && err.kind() != io::ErrorKind::UnexpectedEof
                        {
                            break;
                        }
                    }
                }
            }
        }
    }

    cancel.cancel();
    let _ = pty.close().await;
    let _ = ws.send(Message::Close(None)).await;
}

impl Runner {
    /// Resets any stale dev-workspace ports from an earlier runner to stopped;
    /// the VM starts on demand when the Dev workspace is opened.
    pub async fn init_dev_workspaces(&self, ctx: &Ctx) {
        let Some(pb) = &self.caps.playground else {
            return;
        };
        let stack = pb.stack_name();
        if let Err(err) = qdw::stop_stack_dev_workspaces(&self.pool, Some(&stack)).await
            && !ctx.is_cancelled()
        {
            tracing::warn!(%err, "dev workspace: reset stack state");
        }
    }

    /// Claims and executes at most one queued dev-workspace action in a
    /// background task.
    pub async fn tick_dev_workspace(self: &Arc<Self>, ctx: &Ctx) {
        if self.caps.dev_workspace.is_none() {
            return;
        }
        if self
            .dev_ws_busy
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        self.wg.add();
        let r = Arc::clone(self);
        let ctx = ctx.clone();
        tokio::spawn(async move {
            let stack = r.caps.playground.as_ref().map(|pb| pb.stack_name());
            match qdw::claim_dev_workspace_action(&r.pool, Some(&r.cfg.id), stack.as_deref()).await
            {
                Ok(Some(row)) => r.run_dev_workspace_action(&ctx, row).await,
                Ok(None) => {}
                Err(err) => {
                    if !ctx.is_cancelled() {
                        tracing::warn!(%err, "dev workspace: claim action");
                    }
                }
            }
            r.dev_ws_busy.store(false, Ordering::SeqCst);
            r.wg.done();
        });
    }

    async fn fail_dev_workspace(&self, workspace_id: Uuid, msg: String) {
        self.release_dev_workspace_port(workspace_id);
        let _ = qdw::update_dev_workspace_state(
            &self.pool,
            &UpdateDevWorkspaceStateParams {
                workspace_id,
                state: "error".to_string(),
                error: Some(msg),
                ..Default::default()
            },
        )
        .await;
    }

    async fn set_dev_workspace_step(&self, workspace_id: Uuid, step: String) {
        let _ = qdw::update_dev_workspace_state(
            &self.pool,
            &UpdateDevWorkspaceStateParams {
                workspace_id,
                state: "starting".to_string(),
                step: Some(step),
                ..Default::default()
            },
        )
        .await;
    }

    /// Executes one claimed dev-workspace action (`start`, `rebuild`, `sync`,
    /// `open_branch`, or `stop`).
    pub async fn run_dev_workspace_action(
        self: &Arc<Self>,
        ctx: &Ctx,
        row: ClaimDevWorkspaceActionRow,
    ) {
        let Some(db) = self.caps.dev_workspace.clone() else {
            return;
        };
        let action = row.claimed_action.as_deref().unwrap_or("");
        if action == "stop" || !row.enabled {
            self.release_dev_workspace_port(row.workspace_id);
            if let Err(err) = db
                .stop_dev_workspace_container(&ctx.cancel, row.workspace_id)
                .await
            {
                tracing::warn!(
                    workspace = %row.workspace_id,
                    %err,
                    "dev workspace: stop container"
                );
            }
            let _ = qdw::update_dev_workspace_state(
                &self.pool,
                &UpdateDevWorkspaceStateParams {
                    workspace_id: row.workspace_id,
                    state: "stopped".to_string(),
                    ..Default::default()
                },
            )
            .await;
            return;
        }

        let Some(scripts) = self.dev_workspace_scripts.clone() else {
            self.fail_dev_workspace(
                row.workspace_id,
                "dev workspace scripts not configured".to_string(),
            )
            .await;
            return;
        };

        self.set_dev_workspace_step(row.workspace_id, "Starting container".to_string())
            .await;
        let container_id = match db
            .ensure_dev_workspace_container(&ctx.cancel, row.workspace_id)
            .await
        {
            Ok(id) => id,
            Err(err) => {
                self.fail_dev_workspace(row.workspace_id, err.to_string())
                    .await;
                return;
            }
        };

        let custom_zshrc = row.custom_zshrc.as_deref().unwrap_or("");
        let custom_tmux_conf = row.custom_tmux_conf.as_deref().unwrap_or("");
        let custom_gitconfig = row.custom_gitconfig.as_deref().unwrap_or("");
        let extra_packages: Vec<String> =
            serde_json::from_value(row.extra_packages).unwrap_or_default();
        let repos: Vec<RepoSpec> = serde_json::from_value(row.repos).unwrap_or_default();
        let mut arch: Option<String> = None;

        if action == "open_branch" {
            if row.arch.is_none() || row.port.is_none() {
                self.set_dev_workspace_step(
                    row.workspace_id,
                    "Installing Nix + LazyVim".to_string(),
                )
                .await;
                let script = scripts.setup_nix_script(
                    false,
                    custom_zshrc,
                    &row.tmux_prefix,
                    custom_tmux_conf,
                    custom_gitconfig,
                    &extra_packages,
                );
                let res = db
                    .exec_dev_workspace_script(&ctx.cancel, &container_id, &script, &[])
                    .await;
                if res.error.is_some() || res.code != 0 {
                    self.fail_dev_workspace(
                        row.workspace_id,
                        format!(
                            "nix setup failed (exit {}): {}",
                            res.code,
                            last_lines(&res.output, 20)
                        ),
                    )
                    .await;
                    return;
                }
                let a = parse_arch(&res.output);
                if !a.is_empty() {
                    arch = Some(a);
                }
            }
            let target_repo = row.claimed_repo.as_deref().unwrap_or("").trim();
            let target_branch = row.claimed_branch.as_deref().unwrap_or("").trim();
            if target_repo.is_empty() || target_branch.is_empty() {
                self.fail_dev_workspace(
                    row.workspace_id,
                    "open branch failed: missing target repository or branch".to_string(),
                )
                .await;
                return;
            }
            let pr_num = row.claimed_pr_number.unwrap_or(0);
            let dir = scripts.resolve_repo_dir(&repos, target_repo);
            self.set_dev_workspace_step(
                row.workspace_id,
                format!("Checking out {target_branch} in {dir}"),
            )
            .await;
            let env = self.dev_workspace_git_env(row.workspace_id).await;
            let (user_name, user_email) = self
                .dev_workspace_author(row.workspace_id, row.user_id)
                .await;
            let script = scripts.open_branch_script(
                &repos,
                target_repo,
                target_branch,
                pr_num,
                &user_name,
                &user_email,
            );
            let res = db
                .exec_dev_workspace_script(&ctx.cancel, &container_id, &script, &env)
                .await;
            if res.error.is_some() || res.code != 0 {
                let mut msg = last_lines(&res.output, 20);
                if msg.is_empty()
                    && let Some(err) = res.error
                {
                    msg = err.to_string();
                }
                self.fail_dev_workspace(
                    row.workspace_id,
                    format!("open branch failed (exit {}): {msg}", res.code),
                )
                .await;
                return;
            }
        } else {
            let mut arch_out: Option<String> = None;
            if action == "start" || action == "rebuild" {
                self.set_dev_workspace_step(
                    row.workspace_id,
                    "Installing Nix + LazyVim".to_string(),
                )
                .await;
                let script = scripts.setup_nix_script(
                    action == "rebuild",
                    custom_zshrc,
                    &row.tmux_prefix,
                    custom_tmux_conf,
                    custom_gitconfig,
                    &extra_packages,
                );
                let res = db
                    .exec_dev_workspace_script(&ctx.cancel, &container_id, &script, &[])
                    .await;
                if res.error.is_some() || res.code != 0 {
                    self.fail_dev_workspace(
                        row.workspace_id,
                        format!(
                            "nix setup failed (exit {}): {}",
                            res.code,
                            last_lines(&res.output, 20)
                        ),
                    )
                    .await;
                    return;
                }
                let a = parse_arch(&res.output);
                if !a.is_empty() {
                    arch_out = Some(a);
                }
            } else if action == "sync" {
                self.set_dev_workspace_step(row.workspace_id, "Updating shell config".to_string())
                    .await;
                let script = scripts.write_shell_config_script(
                    custom_zshrc,
                    &row.tmux_prefix,
                    custom_tmux_conf,
                    custom_gitconfig,
                );
                let res = db
                    .exec_dev_workspace_script(&ctx.cancel, &container_id, &script, &[])
                    .await;
                if res.error.is_some() || res.code != 0 {
                    self.fail_dev_workspace(
                        row.workspace_id,
                        format!(
                            "shell config sync failed (exit {}): {}",
                            res.code,
                            last_lines(&res.output, 20)
                        ),
                    )
                    .await;
                    return;
                }
            }
            if arch_out.is_some() {
                arch = arch_out;
            }

            if !repos.is_empty() {
                let env = self.dev_workspace_git_env(row.workspace_id).await;
                let (user_name, user_email) = self
                    .dev_workspace_author(row.workspace_id, row.user_id)
                    .await;
                let ws_id = row.workspace_id;
                let sync_res = sync_dev_workspace_repos(
                    &ctx.cancel,
                    db.as_ref(),
                    scripts.as_ref(),
                    &container_id,
                    &repos,
                    &user_name,
                    &user_email,
                    &env,
                    |step| self.set_dev_workspace_step(ws_id, step),
                )
                .await;
                if let Err(msg) = sync_res {
                    self.fail_dev_workspace(row.workspace_id, msg).await;
                    return;
                }
            }
        }

        let Some(port) = self.acquire_dev_workspace_port(row.workspace_id) else {
            self.fail_dev_workspace(
                row.workspace_id,
                "no gateway port available (increase RUNNER_PLAYGROUND_PORTS or stop an idle playground)".to_string(),
            )
            .await;
            return;
        };
        if let Err(err) = qdw::update_dev_workspace_state(
            &self.pool,
            &UpdateDevWorkspaceStateParams {
                workspace_id: row.workspace_id,
                state: "ready".to_string(),
                port: Some(i32::from(port)),
                arch,
                ..Default::default()
            },
        )
        .await
        {
            tracing::warn!(%err, "dev workspace: update ready state");
        }
    }

    async fn dev_workspace_git_env(&self, workspace_id: Uuid) -> Vec<String> {
        let Some(secrets) = &self.secrets else {
            return Vec::new();
        };
        let mut env = Vec::new();
        if let Ok(tok) = secrets.reveal(workspace_id, "git:pat").await
            && !tok.is_empty()
        {
            env.push(format!("GH_TOKEN={tok}"));
        }
        if let Ok(key) = secrets.reveal(workspace_id, "git:ssh").await
            && !key.is_empty()
        {
            env.push(format!("{SSH_KEY_ENV}={key}"));
        }
        env
    }

    async fn dev_workspace_author(&self, workspace_id: Uuid, user_id: Uuid) -> (String, String) {
        let Ok(Some(u)) = vesper_db::identity::get_user(&self.pool, user_id, workspace_id).await
        else {
            return ("Vesper User".to_string(), "vesper@localhost".to_string());
        };
        let name = u.name.trim();
        let name = if name.is_empty() {
            "Vesper User".to_string()
        } else {
            name.to_string()
        };
        let email = u.email.trim();
        let email = if email.is_empty() {
            "vesper@localhost".to_string()
        } else {
            email.to_string()
        };
        (name, email)
    }

    fn acquire_dev_workspace_port(self: &Arc<Self>, workspace_id: Uuid) -> Option<u16> {
        let handler = self.dev_workspace_handler(workspace_id);
        if let Some(ports) = &self.terminal_ports {
            return ports.assign_port(workspace_id, handler);
        }
        self.playground_host()?.acquire_port(workspace_id, handler)
    }

    fn release_dev_workspace_port(&self, workspace_id: Uuid) {
        if let Some(ports) = &self.terminal_ports {
            ports.release_port(workspace_id);
        } else if let Some(host) = self.playground_host() {
            host.release_port(workspace_id);
        }
    }

    /// HTTP/WebSocket router for a workspace's standalone dev terminal.
    pub fn dev_workspace_handler(self: &Arc<Self>, workspace_id: Uuid) -> Router {
        let r = Arc::clone(self);
        let open_pty: OpenPtyFn = Arc::new(move |cancel, cols, rows| {
            let r = Arc::clone(&r);
            Box::pin(async move {
                let db = r
                    .caps
                    .dev_workspace
                    .as_ref()
                    .ok_or_else(|| io::Error::other("dev workspace backend unavailable"))?;
                db.open_dev_workspace_pty(&cancel, workspace_id, cols, rows)
                    .await
            })
        });
        terminal_router(
            self.cfg.playgrounds.origins.clone(),
            self.terminal_auth.clone(),
            "[vesper] failed to attach terminal: ",
            open_pty,
        )
    }
}

#[cfg(test)]
#[path = "dev_workspace_tests.rs"]
mod tests;
