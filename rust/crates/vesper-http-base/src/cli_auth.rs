//! In-memory browser-link CLI/TUI login state machine, held in
//! [`crate::AppState::cli_auth`] and driven by the `companion_auth` routes.

use std::collections::HashMap;
use std::sync::Mutex;

use chrono::{DateTime, Utc};
use serde::Serialize;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CliAuthStatus {
    Pending,
    Approved,
    Denied,
    Expired,
}

#[derive(Debug, Clone)]
pub struct CliAuthSession {
    pub code: String,
    pub poll_token: String,
    pub csrf_token: String,
    pub device_name: String,
    pub platform: String,
    pub status: CliAuthStatus,
    pub expires_at: DateTime<Utc>,
    pub device_id: Option<Uuid>,
    pub device_token: Option<String>,
    pub host_name: Option<String>,
    pub consumed: bool,
}

#[derive(Default)]
pub struct CliAuthInner {
    pub by_id: HashMap<String, CliAuthSession>,
    pub by_code: HashMap<String, String>,
}

impl CliAuthInner {
    pub fn prune(&mut self, now: DateTime<Utc>) {
        let expired_ids: Vec<(String, String)> = self
            .by_id
            .iter()
            .filter(|(_, s)| now > s.expires_at || s.consumed)
            .map(|(id, s)| (id.clone(), s.code.clone()))
            .collect();
        for (id, code) in expired_ids {
            self.by_id.remove(&id);
            self.by_code.remove(&code);
        }
    }
}

/// In-memory CLI/TUI browser-link login state.
#[derive(Default)]
pub struct CliAuthStore {
    inner: Mutex<CliAuthInner>,
}

impl CliAuthStore {
    pub fn lock_inner(&self) -> std::sync::MutexGuard<'_, CliAuthInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
}
