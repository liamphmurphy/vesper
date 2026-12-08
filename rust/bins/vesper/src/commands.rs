//! The small subcommands and what they share with `serve`, ported from
//! `server/cmd/vesper/main.go`: `connect`, `migrateOnly`, `healthcheck`,
//! `printSignInLink`, and the process-wide shutdown signal.

use std::time::Duration;

use anyhow::{Context as _, anyhow, bail};
use sqlx::PgPool;
use tokio::sync::watch;
use vesper_core::config::Config;
use vesper_http::SIGN_IN_PATH;
use vesper_http::session::new_sign_in_code;

/// Set once SIGINT or SIGTERM arrives (Go's `signal.NotifyContext`).
#[derive(Clone)]
pub struct Shutdown(watch::Receiver<bool>);

impl Shutdown {
    /// Starts listening for SIGINT and SIGTERM.
    pub fn install() -> Self {
        let (tx, rx) = watch::channel(false);
        tokio::spawn(async move {
            wait_for_signal().await;
            let _ = tx.send(true);
            // Keep the sender alive so receivers never see a closed channel
            // as a second, spurious signal.
            tx.closed().await;
        });
        Self(rx)
    }

    /// Resolves once a signal has arrived.
    pub async fn wait(mut self) {
        let _ = self.0.wait_for(|&fired| fired).await;
    }
}

#[cfg(unix)]
async fn wait_for_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    match signal(SignalKind::terminate()) {
        Ok(mut term) => {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            }
        }
        Err(err) => {
            tracing::warn!(err = %err, "SIGTERM handler unavailable; only SIGINT stops the server");
            let _ = tokio::signal::ctrl_c().await;
        }
    }
}

#[cfg(not(unix))]
async fn wait_for_signal() {
    let _ = tokio::signal::ctrl_c().await;
}

/// Opens the database and applies migrations, all within Go's 60s budget;
/// a signal cancels it, as Go's context would.
pub async fn connect(cfg: &Config, shutdown: Shutdown) -> anyhow::Result<PgPool> {
    let open_and_migrate = async {
        let pool = vesper_db::open(&cfg.database_url, Duration::from_secs(60)).await?;
        if let Err(err) = vesper_db::migrate(&pool, &cfg.database_url).await {
            pool.close().await;
            return Err(anyhow::Error::from(err));
        }
        Ok(pool)
    };
    tokio::select! {
        r = tokio::time::timeout(Duration::from_secs(60), open_and_migrate) => {
            r.map_err(|_| anyhow!("context deadline exceeded"))?
        }
        () = shutdown.wait() => bail!("context canceled"),
    }
}

/// `vesper migrate`: apply migrations and exit.
pub async fn migrate_only(shutdown: Shutdown) -> anyhow::Result<()> {
    let cfg = Config::from_env()?;
    connect(&cfg, shutdown).await?.close().await;
    Ok(())
}

/// The browser link that spends `code`.
pub fn sign_in_link(cfg: &Config, code: &str) -> String {
    format!("{}{SIGN_IN_PATH}?code={code}", cfg.web_url)
}

/// `vesper sign-in-link [-code]`: prints a one-time sign-in link (or only
/// its code). It talks to the database directly: whoever can run it already
/// holds the database credentials, and no agent container can.
pub async fn print_sign_in_link(code_only: bool, shutdown: Shutdown) -> anyhow::Result<()> {
    let cfg = Config::from_env()?;
    let pool = connect(&cfg, shutdown).await?;
    let code = new_sign_in_code(&pool).await;
    pool.close().await;
    let code = code?;
    if code_only {
        println!("{code}");
    } else {
        println!("{}", sign_in_link(&cfg, &code));
    }
    Ok(())
}

/// `vesper healthcheck`: exits 0 if the local API reports healthy (for
/// container probes; distroless images have no curl).
pub async fn healthcheck() -> anyhow::Result<()> {
    let cfg = Config::from_env()?;
    let port = cfg
        .addr
        .rsplit_once(':')
        .map_or(cfg.addr.as_str(), |(_, p)| p);
    let url = format!("http://127.0.0.1:{port}/api/v1/health");
    let resp = reqwest::Client::new()
        .get(&url)
        .timeout(Duration::from_secs(3))
        .send()
        .await
        .with_context(|| format!("Get {url:?}"))?;
    if resp.status() != reqwest::StatusCode::OK {
        bail!("health: status {}", resp.status().as_u16());
    }
    Ok(())
}

/// Go's `time.Duration.String` for whole seconds ("15m0s").
pub fn go_duration(d: Duration) -> String {
    let s = d.as_secs();
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 {
        format!("{h}h{m}m{s}s")
    } else if m > 0 {
        format!("{m}m{s}s")
    } else {
        format!("{s}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_format_like_go() {
        assert_eq!(go_duration(Duration::from_secs(15 * 60)), "15m0s");
        assert_eq!(go_duration(Duration::from_secs(3661)), "1h1m1s");
        assert_eq!(go_duration(Duration::from_secs(9)), "9s");
    }
}
