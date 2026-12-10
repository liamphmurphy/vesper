//! `vesper-guest-agent` runs inside Vesper microVMs as /sbin/init (PID 1)
//! and serves host-to-guest RPC, process execution, and network/cache setup
//! over AF_VSOCK (main.go).

use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use clap::Parser;
use tokio_util::sync::CancellationToken;
use vesper_guest_agent::agent::AgentServer;
use vesper_guest_agent::{AGENT_VERSION, init, net, vsock};

#[derive(Parser)]
#[command(version = AGENT_VERSION)]
struct Args {
    /// optional Unix socket path instead of AF_VSOCK (for host testing)
    #[arg(long = "listen-unix", default_value = "")]
    listen_unix: String,
    /// optional Unix socket path for PORT_DISPLAY instead of AF_VSOCK (for host testing)
    #[arg(long = "display-unix", default_value = "")]
    display_unix: String,
}

fn is_linux_pid1() -> bool {
    cfg!(target_os = "linux") && std::process::id() == 1
}

/// Keeps PID 1 alive long enough for serial console output to flush before
/// the kernel halts or reboots.
fn exit_after_flush() -> ExitCode {
    std::thread::sleep(Duration::from_secs(2));
    ExitCode::FAILURE
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_max_level(tracing::Level::INFO)
        .with_ansi(false)
        .init();

    if cfg!(target_os = "linux") && std::env::var_os("PATH").is_none_or(|p| p.is_empty()) {
        // SAFETY: still single-threaded; nothing else reads the environment.
        unsafe {
            std::env::set_var(
                "PATH",
                "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
            );
        }
    }
    if is_linux_pid1()
        && let Err(e) = init::bootstrap_pid1()
    {
        tracing::error!("vesper-guest-agent: pid1 bootstrap failed: {e}");
        return exit_after_flush();
    }

    let args = Args::parse();
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            tracing::error!(err = %e, "start runtime");
            return ExitCode::FAILURE;
        }
    };
    runtime.block_on(run(args))
}

async fn run(args: Args) -> ExitCode {
    let cancel = CancellationToken::new();
    spawn_signal_watcher(cancel.clone());

    let mut srv = AgentServer::new(cancel.clone());
    if cfg!(target_os = "macos") {
        // launchd (KeepAlive) restarts the agent, which beats a listener
        // that refuses every host connection while the process looks alive.
        srv.max_accept_failures = 20;
        srv.trace = true;
    }
    let srv = Arc::new(srv);

    if is_linux_pid1() {
        if let Err(e) = net::setup_guest_networking(Arc::clone(srv.dns_stub())).await {
            tracing::error!(err = %e, "guest networking setup failed");
            tokio::time::sleep(Duration::from_secs(2)).await;
            return ExitCode::FAILURE;
        }
        init::start_orphan_reaper(&cancel, srv.execs());
    }

    if !args.display_unix.is_empty() {
        match tokio::net::UnixListener::bind(&args.display_unix) {
            Ok(mut dln) => {
                let desktop = Arc::clone(srv.desktop());
                let dcancel = cancel.clone();
                tokio::spawn(async move { desktop.serve_listener(&mut dln, dcancel).await });
            }
            Err(e) => {
                tracing::error!(err = %e, "listen display unix failed");
                return ExitCode::FAILURE;
            }
        }
    }

    let served = if args.listen_unix.is_empty() {
        serve_vsock(&srv, cancel.clone()).await
    } else {
        match tokio::net::UnixListener::bind(&args.listen_unix) {
            Ok(mut ln) => {
                log_ready();
                srv.serve(&mut ln).await
            }
            Err(e) => {
                tracing::error!(err = %e, "listen rpc failed");
                return ExitCode::FAILURE;
            }
        }
    };
    if let Err(e) = served {
        tracing::error!(err = %e, "rpc listener broken; exiting for a restart");
        return ExitCode::FAILURE;
    }
    if srv.shutdown_requested() && is_linux_pid1() {
        init::power_off_guest();
    }
    ExitCode::SUCCESS
}

fn log_ready() {
    tracing::info!(
        version = AGENT_VERSION,
        pid = std::process::id(),
        "vesper-guest-agent ready"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
async fn serve_vsock(srv: &Arc<AgentServer>, cancel: CancellationToken) -> Result<(), String> {
    let mut ln = match vsock::listen_vsock(vesper_guest_proto::PORT_RPC) {
        Ok(ln) => ln,
        Err(e) => {
            tracing::error!(err = %e, "listen rpc failed");
            std::process::exit(1);
        }
    };
    #[cfg(target_os = "linux")]
    match vsock::listen_vsock(vesper_guest_proto::PORT_DISPLAY) {
        Ok(mut display_ln) => {
            let desktop = Arc::clone(srv.desktop());
            tokio::spawn(async move { desktop.serve_listener(&mut display_ln, cancel).await });
        }
        Err(e) => {
            tracing::warn!(err = %e, "listen display vsock failed; graphical desktop disabled");
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = cancel;
    // Tell the host (CID 2) on PORT_READY that PORT_RPC is listening.
    tokio::spawn(vsock::notify_host_ready());
    log_ready();
    srv.serve(&mut ln).await
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
async fn serve_vsock(_srv: &Arc<AgentServer>, _cancel: CancellationToken) -> Result<(), String> {
    match vsock::listen_vsock(vesper_guest_proto::PORT_RPC) {
        Ok(never) => match never {},
        Err(e) => {
            tracing::error!(err = %e, "listen rpc failed");
            std::process::exit(1);
        }
    }
}

/// Go's `signal.NotifyContext(ctx, SIGTERM, SIGINT)`.
fn spawn_signal_watcher(cancel: CancellationToken) {
    use tokio::signal::unix::{SignalKind, signal};
    let (Ok(mut term), Ok(mut int)) = (
        signal(SignalKind::terminate()),
        signal(SignalKind::interrupt()),
    ) else {
        tracing::warn!("cannot watch SIGTERM/SIGINT");
        return;
    };
    tokio::spawn(async move {
        tokio::select! {
            _ = term.recv() => {}
            _ = int.recv() => {}
        }
        cancel.cancel();
    });
}
