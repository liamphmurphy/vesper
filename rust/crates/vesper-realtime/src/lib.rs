//! vesper-realtime: the Postgres NOTIFY event hub with SSE fan-out, the
//! credential broker, companion pairing/TLS/network discovery and direct APNs
//! push. Ported from `server/internal/{realtime,broker,companion,push}`.
//!
//! Phase 0 keeps this crate free of other `vesper-*` crates: database access
//! takes a `sqlx::PgPool` directly and HTTP framing is exposed as plain
//! strings/streams so `vesper-http` can mount it on axum later.

pub mod broker;
pub mod companion;
pub mod hub;
pub mod local_lease;
pub mod node_jobs;
pub mod node_lease;
pub mod node_tunnel;
pub mod node_workloads;
pub mod push;

/// Serializes `value` exactly as Go's `encoding/json.Marshal` would for the
/// same field layout: serde already emits compact JSON in declaration order,
/// and Go additionally escapes `<`, `>`, `&`, U+2028 and U+2029 inside strings.
/// Those characters can only appear inside JSON strings, so a textual
/// replacement on the compact output is exact.
pub(crate) fn to_go_json<T: serde::Serialize + ?Sized>(
    value: &T,
) -> Result<String, serde_json::Error> {
    let raw = serde_json::to_string(value)?;
    if !raw.contains(['<', '>', '&', '\u{2028}', '\u{2029}']) {
        return Ok(raw);
    }
    let mut out = String::with_capacity(raw.len() + 16);
    for c in raw.chars() {
        match c {
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c => out.push(c),
        }
    }
    Ok(out)
}

/// Returns the longest prefix of `s` that is at most `max` bytes and ends on a
/// char boundary. Go slices bytes (`s[:max]`); Rust can't split a UTF-8
/// sequence, so non-ASCII input is cut at the previous boundary instead.
pub(crate) fn truncate_bytes(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

#[cfg(test)]
pub(crate) mod testdb {
    //! Throwaway Postgres databases for DB-backed tests, mirroring Go's
    //! `testdb` rules for when a missing `TEST_DATABASE_URL` fails vs skips.
    //! These tests create only the tables they need; once the crates are wired
    //! together they should switch to vesper-db's migrated test databases.

    use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
    use sqlx::{Connection, Executor, PgConnection, PgPool};
    use std::str::FromStr;

    pub struct TestDb {
        pub pool: PgPool,
        pub url: String,
        admin: PgConnectOptions,
        name: String,
    }

    impl TestDb {
        pub async fn drop_db(self) {
            self.pool.close().await;
            if let Ok(mut conn) = PgConnection::connect_with(&self.admin).await {
                let _ = conn
                    .execute(sqlx::AssertSqlSafe(format!(
                        r#"DROP DATABASE IF EXISTS "{}" WITH (FORCE)"#,
                        self.name
                    )))
                    .await;
            }
        }
    }

    /// Returns None (skip) when TEST_DATABASE_URL is unset outside a Vesper run or CI.
    pub async fn new() -> Option<TestDb> {
        let Ok(base) = std::env::var("TEST_DATABASE_URL") else {
            let required = ["VESPER_RUN_ID", "LAZYAGENTS_RUN_ID", "CI"]
                .iter()
                .any(|k| std::env::var(k).is_ok_and(|v| !v.is_empty()));
            assert!(
                !required,
                "testdb: TEST_DATABASE_URL is not set, and this environment requires database tests to run"
            );
            return None;
        };
        let admin = PgConnectOptions::from_str(&base).expect("parse TEST_DATABASE_URL");
        let name = format!("vesper_rt_{}", uuid::Uuid::new_v4().simple());
        let mut conn = PgConnection::connect_with(&admin)
            .await
            .expect("connect admin");
        conn.execute(sqlx::AssertSqlSafe(format!(r#"CREATE DATABASE "{name}""#)))
            .await
            .expect("create database");
        conn.close().await.expect("close admin");
        let opts = admin.clone().database(&name);
        let pool = PgPoolOptions::new()
            .max_connections(8)
            .connect_with(opts)
            .await
            .expect("connect test database");
        let url = replace_db_name(&base, &name);
        Some(TestDb {
            pool,
            url,
            admin,
            name,
        })
    }

    fn replace_db_name(url: &str, name: &str) -> String {
        let (head, query) = match url.split_once('?') {
            Some((h, q)) => (h, Some(q)),
            None => (url, None),
        };
        let scheme_end = head.find("://").map_or(0, |i| i + 3);
        let path_start = head[scheme_end..].find('/').map(|i| i + scheme_end);
        let host = path_start.map_or(head, |i| &head[..i]);
        match query {
            Some(q) => format!("{host}/{name}?{q}"),
            None => format!("{host}/{name}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn go_json_escapes_html_characters_like_encoding_json() {
        let got = to_go_json(&serde_json::json!({"a": "<b>&\u{2028}"})).unwrap();
        assert_eq!(got, r#"{"a":"\u003cb\u003e\u0026\u2028"}"#);
    }

    #[test]
    fn truncate_bytes_stops_on_char_boundary() {
        assert_eq!(truncate_bytes("abcdef", 3), "abc");
        assert_eq!(truncate_bytes("ab", 3), "ab");
        assert_eq!(truncate_bytes("aé", 2), "a");
    }
}
