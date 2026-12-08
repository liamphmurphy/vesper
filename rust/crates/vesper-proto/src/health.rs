//! `GET /api/v1/health`: `api.Health` from `Server.GetHealth` in
//! `server/internal/httpapi/server.go`. The server answers 200 with status
//! `ok`, or 503 with the same body and status `degraded` when any check fails.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// The health check route.
pub const HEALTH_PATH: &str = "/api/v1/health";

/// `Health.status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HealthStatus {
    Ok,
    Degraded,
}

/// One dependency probe. Go field order: `error`, `latency_ms`, `ok`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthCheck {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<i64>,
    pub ok: bool,
}

/// The health response body. Go field order: `checks`, `status`, `version`.
///
/// `checks` is a `BTreeMap` because Go's encoder writes map keys sorted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Health {
    pub checks: BTreeMap<String, HealthCheck>,
    pub status: HealthStatus,
    pub version: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn degraded_health_matches_go() {
        let golden = r#"{"checks":{"blobs":{"latency_ms":1,"ok":true},"db":{"error":"dial tcp: refused","latency_ms":3,"ok":false}},"status":"degraded","version":"1.2.3"}"#;
        let health = Health {
            checks: BTreeMap::from([
                (
                    "db".to_owned(),
                    HealthCheck {
                        error: Some("dial tcp: refused".to_owned()),
                        latency_ms: Some(3),
                        ok: false,
                    },
                ),
                (
                    "blobs".to_owned(),
                    HealthCheck {
                        error: None,
                        latency_ms: Some(1),
                        ok: true,
                    },
                ),
            ]),
            status: HealthStatus::Degraded,
            version: "1.2.3".to_owned(),
        };
        assert_eq!(serde_json::to_string(&health).unwrap(), golden);
        assert_eq!(serde_json::from_str::<Health>(golden).unwrap(), health);
    }

    #[test]
    fn ok_health_with_no_checks_matches_go() {
        // Go makes the map with make(), so it is {} rather than null.
        let golden = r#"{"checks":{},"status":"ok","version":"dev"}"#;
        let health = Health {
            checks: BTreeMap::new(),
            status: HealthStatus::Ok,
            version: "dev".to_owned(),
        };
        assert_eq!(serde_json::to_string(&health).unwrap(), golden);
        assert_eq!(serde_json::from_str::<Health>(golden).unwrap(), health);
    }
}
