//! The Postgres pool: parse the URL, build the pool, then ping until reachable.
//! No `AfterConnect` hook, search_path or session settings are set; the pool runs with pgxpool's
//! defaults, which this module reproduces: max conns `max(4, NumCPU)`, min conns 0, max lifetime
//! 1h, max idle time 30m. The `pool_*` URL parameters pgxpool understands override them and are
//! stripped before sqlx sees the URL.
//! One unavoidable difference: sqlx always sends `TimeZone=UTC` in the
//! startup packet, while pgx leaves the session on the server's default
//! time zone. `timestamptz` values are instants either way; only SQL that
//! formats or truncates local time (`::date`, `date_trunc` on timestamptz,
//! `timestamp` columns defaulting to `now()`, such as goose's `tstamp`) sees
//! UTC instead of the server's zone.

use std::str::FromStr;
use std::time::Duration;

use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions};

use crate::{Error, Result};

/// pgxpool's defaults (pgx v5 `pgxpool/pool.go`).
const DEFAULT_MAX_CONN_LIFETIME: Duration = Duration::from_secs(60 * 60);
const DEFAULT_MAX_CONN_IDLE_TIME: Duration = Duration::from_secs(30 * 60);
const DEFAULT_MIN_CONNS: u32 = 0;

/// Pool settings parsed from the URL's `pool_*` parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PoolSettings {
    pub max_conns: u32,
    pub min_conns: u32,
    pub max_conn_lifetime: Duration,
    pub max_conn_idle_time: Duration,
}

impl Default for PoolSettings {
    fn default() -> Self {
        let cpus = std::thread::available_parallelism()
            .map(|n| u32::try_from(n.get()).unwrap_or(u32::MAX))
            .unwrap_or(1);
        // Reserve headroom above Vesper's long-lived `PgListener` tasks (`Hub::listen`,
        // `push::Dispatcher`, `vault_jobs`, `Runner`) so 1–4 vCPU containers and VMs
        // always keep free connections for concurrent HTTP requests and workers.
        Self {
            max_conns: cpus.max(8),
            min_conns: DEFAULT_MIN_CONNS,
            max_conn_lifetime: DEFAULT_MAX_CONN_LIFETIME,
            max_conn_idle_time: DEFAULT_MAX_CONN_IDLE_TIME,
        }
    }
}

/// Parses a PostgreSQL URL, accepting libpq / `pgembed` Unix-socket DSNs
/// whose authority omits the host (`postgres://vesper@/vesper?host=%2Ftmp%2F...`).
fn parse_postgres_url(raw: &str) -> Result<url::Url> {
    match url::Url::parse(raw) {
        Ok(u) => Ok(u),
        Err(url::ParseError::EmptyHost) => {
            let candidate = if let Some(idx) = raw.find("@/") {
                format!("{}@localhost/{}", &raw[..idx], &raw[idx + 2..])
            } else if let Some(idx) = raw.find(":///") {
                format!("{}://localhost/{}", &raw[..idx], &raw[idx + 4..])
            } else {
                return Err(Error::Url(url::ParseError::EmptyHost.to_string()));
            };
            let parsed = url::Url::parse(&candidate).map_err(|e| Error::Url(e.to_string()))?;
            let has_unix_host = parsed
                .query_pairs()
                .any(|(k, v)| k == "host" && v.starts_with('/'));
            if !has_unix_host {
                return Err(Error::Url(url::ParseError::EmptyHost.to_string()));
            }
            Ok(parsed)
        }
        Err(e) => Err(Error::Url(e.to_string())),
    }
}

/// Splits a database URL into sqlx connect options and pgxpool settings.
pub fn parse_url(raw: &str) -> Result<(PgConnectOptions, PoolSettings)> {
    let mut url = parse_postgres_url(raw)?;
    let mut settings = PoolSettings::default();
    let mut kept: Vec<(String, String)> = Vec::new();
    let mut unix_socket: Option<String> = None;
    let mut query_port: Option<u16> = None;
    for (key, value) in url.query_pairs() {
        let bad = |what: &str| Error::Url(format!("cannot parse {key} {what}: {value:?}"));
        match key.as_ref() {
            "pool_max_conns" => {
                let n: u32 = value.parse().map_err(|_| bad("as an integer"))?;
                if n < 1 {
                    return Err(bad("(must be at least 1)"));
                }
                settings.max_conns = n;
            }
            "pool_min_conns" => {
                settings.min_conns = value.parse().map_err(|_| bad("as an integer"))?
            }
            "pool_max_conn_lifetime" => {
                settings.max_conn_lifetime =
                    parse_go_duration(&value).ok_or_else(|| bad("as a duration"))?;
            }
            "pool_max_conn_idle_time" => {
                settings.max_conn_idle_time =
                    parse_go_duration(&value).ok_or_else(|| bad("as a duration"))?;
            }
            // pgxpool settings with no sqlx equivalent: accepted, not applied.
            "pool_health_check_period" | "pool_max_conn_lifetime_jitter" => {
                tracing::debug!(%key, "pgxpool setting has no sqlx equivalent; ignored");
            }
            "host" if value.starts_with('/') => {
                unix_socket = Some(value.into_owned());
            }
            "port" if url.port().is_none() => {
                query_port = Some(value.parse::<u16>().map_err(|_| bad("as a port"))?);
            }
            _ => kept.push((key.into_owned(), value.into_owned())),
        }
    }
    if kept.is_empty() {
        url.set_query(None);
    } else {
        url.query_pairs_mut().clear().extend_pairs(kept);
    }
    let mut options =
        PgConnectOptions::from_str(url.as_str()).map_err(|e| Error::Url(e.to_string()))?;
    if let Some(sock) = unix_socket {
        options = options.socket(sock);
    }
    if let Some(port) = query_port {
        options = options.port(port);
    }
    Ok((options, settings))
}

/// Builds a lazily connecting pool for `url` with pgxpool's settings.
pub fn connect_lazy(url: &str) -> Result<PgPool> {
    let (options, settings) = parse_url(url)?;
    Ok(PgPoolOptions::new()
        .max_connections(settings.max_conns)
        .min_connections(settings.min_conns)
        .max_lifetime(settings.max_conn_lifetime)
        .idle_timeout(settings.max_conn_idle_time)
        .connect_lazy_with(options))
}

/// Connects to Postgres, retrying every second (each ping bounded to 2s)
/// until it answers or `wait` runs out, so the server can start before the
/// database is ready.
pub async fn open(url: &str, wait: Duration) -> Result<PgPool> {
    let pool = connect_lazy(url)?;
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        let err = match tokio::time::timeout(Duration::from_secs(2), ping(&pool)).await {
            Ok(Ok(())) => return Ok(pool),
            Ok(Err(e)) => e.to_string(),
            Err(_) => "ping timed out".to_owned(),
        };
        let now = tokio::time::Instant::now();
        if now + Duration::from_secs(1) > deadline {
            pool.close().await;
            return Err(Error::NotReachable(err));
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

async fn ping(pool: &PgPool) -> Result<(), sqlx::Error> {
    use sqlx::Connection as _;
    pool.acquire().await?.ping().await
}

/// Parses a Go-style duration string ("1h30m", "90s", "250ms").
fn parse_go_duration(s: &str) -> Option<Duration> {
    if s == "0" {
        return Some(Duration::ZERO);
    }
    let mut rest = s;
    let mut total = Duration::ZERO;
    if rest.is_empty() {
        return None;
    }
    while !rest.is_empty() {
        let num_len = rest.find(|c: char| !(c.is_ascii_digit() || c == '.'))?;
        let (num, tail) = rest.split_at(num_len);
        let value: f64 = num.parse().ok()?;
        let unit_len = tail
            .find(|c: char| c.is_ascii_digit() || c == '.')
            .unwrap_or(tail.len());
        let (unit, tail) = tail.split_at(unit_len);
        let secs = match unit {
            "ns" => 1e-9,
            "us" | "µs" | "μs" => 1e-6,
            "ms" => 1e-3,
            "s" => 1.0,
            "m" => 60.0,
            "h" => 3600.0,
            _ => return None,
        };
        total += Duration::try_from_secs_f64(value * secs).ok()?;
        rest = tail;
    }
    Some(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn go_durations() {
        assert_eq!(parse_go_duration("1h"), Some(Duration::from_secs(3600)));
        assert_eq!(parse_go_duration("1m30s"), Some(Duration::from_secs(90)));
        assert_eq!(parse_go_duration("250ms"), Some(Duration::from_millis(250)));
        assert_eq!(parse_go_duration("0"), Some(Duration::ZERO));
        assert_eq!(parse_go_duration("5"), None);
        assert_eq!(parse_go_duration("1d"), None);
    }

    #[test]
    fn pool_params_are_stripped_and_applied() {
        let (opts, s) = parse_url(
            "postgres://u@localhost:5432/db?sslmode=disable&pool_max_conns=7&pool_max_conn_idle_time=5m",
        )
        .unwrap();
        assert_eq!(s.max_conns, 7);
        assert_eq!(s.max_conn_idle_time, Duration::from_secs(300));
        assert_eq!(s.max_conn_lifetime, DEFAULT_MAX_CONN_LIFETIME);
        assert_eq!(opts.get_database(), Some("db"));
        assert!(parse_url("postgres://u@h/db?pool_max_conns=0").is_err());
    }

    #[test]
    fn defaults_match_pgxpool() {
        let s = PoolSettings::default();
        assert!(s.max_conns >= 4);
        assert_eq!(s.min_conns, 0);
    }

    #[test]
    fn parses_pgembed_unix_socket_dsn() {
        let (opts, s) = parse_url(
            "postgres://vesper@/vesper?host=%2Ftmp%2Fvesper-pg-123&port=5432&sslmode=disable&pool_max_conns=8",
        )
        .unwrap();
        assert_eq!(opts.get_database(), Some("vesper"));
        assert_eq!(opts.get_username(), "vesper");
        assert_eq!(opts.get_port(), 5432);
        assert_eq!(
            opts.get_socket().map(std::path::PathBuf::as_path),
            Some(std::path::Path::new("/tmp/vesper-pg-123"))
        );
        assert_eq!(s.max_conns, 8);
        // Hostless URL without a Unix socket `?host=/...` param still fails.
        assert!(parse_url("postgres://vesper@/vesper?sslmode=disable").is_err());
    }

    #[tokio::test]
    async fn tls_sslmode_require_negotiates_tls_instead_of_missing_feature() {
        use sqlx::Connection as _;
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        // Fake Postgres listener that rejects SSLRequest with `N` so we verify
        // sqlx actually enters the TLS handshake path (rather than failing with
        // "TLS feature not compiled in").
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind ephemeral listener");
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 8];
                let _ = sock.read_exact(&mut buf).await;
                let _ = sock.write_all(b"N").await;
            }
        });

        let url = format!("postgres://vesper:vesper@127.0.0.1:{port}/vesper?sslmode=require");
        let (opts, _) = parse_url(&url).expect("parse sslmode=require url");
        assert!(matches!(
            opts.get_ssl_mode(),
            sqlx::postgres::PgSslMode::Require
        ));

        let err = sqlx::postgres::PgConnection::connect_with(&opts)
            .await
            .expect_err("server replied N to SSLRequest");
        let msg = err.to_string();
        assert!(
            !msg.contains("without TLS") && !msg.contains("not enabled"),
            "sqlx must be built with TLS support, got: {msg}"
        );
        let _ = server.await;
    }
}
