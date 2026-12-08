//! The Postgres pool, mirroring Go's `db.Open` (`pgxpool.ParseConfig` +
//! `pgxpool.NewWithConfig`, then ping until reachable).
//!
//! The Go server sets no `AfterConnect` hook, search_path or session
//! settings; it runs with pgxpool's defaults, which this module reproduces:
//! max conns `max(4, NumCPU)`, min conns 0, max lifetime 1h, max idle time
//! 30m. The `pool_*` URL parameters pgxpool understands override them and are
//! stripped before sqlx sees the URL.
//!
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
        Self {
            max_conns: cpus.max(4),
            min_conns: DEFAULT_MIN_CONNS,
            max_conn_lifetime: DEFAULT_MAX_CONN_LIFETIME,
            max_conn_idle_time: DEFAULT_MAX_CONN_IDLE_TIME,
        }
    }
}

/// Splits a database URL into sqlx connect options and pgxpool settings.
pub fn parse_url(raw: &str) -> Result<(PgConnectOptions, PoolSettings)> {
    let mut url = url::Url::parse(raw).map_err(|e| Error::Url(e.to_string()))?;
    let mut settings = PoolSettings::default();
    let mut kept: Vec<(String, String)> = Vec::new();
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
            _ => kept.push((key.into_owned(), value.into_owned())),
        }
    }
    if kept.is_empty() {
        url.set_query(None);
    } else {
        url.query_pairs_mut().clear().extend_pairs(kept);
    }
    let options =
        PgConnectOptions::from_str(url.as_str()).map_err(|e| Error::Url(e.to_string()))?;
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
/// database is ready. Go's `Open` takes the bound from its context instead.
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

/// Parses a Go `time.ParseDuration` string ("1h30m", "90s", "250ms").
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
}
