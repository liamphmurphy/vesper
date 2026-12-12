//! Authentication flows: Claude Code–style single browser-link CLI login wizard
//! and companion pairing-code redemption.

use std::time::{Duration, Instant};

use reqwest::Method;
use serde::{Deserialize, Serialize};
use tokio::time::sleep;

use crate::config::{AuthConfig, Profile};
use crate::error::{Result, TransportError};
use crate::http::VesperHttpClient;

pub const CLI_AUTH_START_PATH: &str = "/api/v1/cli-auth/start";
pub const CLI_AUTH_POLL_PREFIX: &str = "/api/v1/cli-auth/poll/";
pub const CLI_AUTH_POLL_TOKEN_HEADER: &str = "X-Vesper-Poll-Token";
pub const COMPANION_PAIR_PATH: &str = "/api/v1/companion/pair";

#[derive(Debug, Clone, Serialize)]
struct CliAuthStartRequest<'a> {
    device_name: &'a str,
    platform: &'a str,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CliAuthStartResponse {
    pub session_id: String,
    pub poll_token: String,
    pub code: String,
    pub verify_url: String,
    pub expires_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CliAuthStatus {
    Pending,
    Approved,
    Denied,
    Expired,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CliAuthPollResponse {
    pub status: CliAuthStatus,
    pub device_id: Option<String>,
    pub device_name: Option<String>,
    pub device_token: Option<String>,
    pub host_name: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct CompanionPairRequest<'a> {
    code: &'a str,
    device_name: &'a str,
    platform: &'a str,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CompanionPairResponse {
    pub device_id: String,
    pub device_name: String,
    pub device_token: String,
    pub host_name: String,
}

/// Runs the Claude Code–style single browser-link login wizard:
/// 1. Starts a pending CLI auth session (`POST /api/v1/cli-auth/start`).
/// 2. Invokes `on_verify_url(&verify_url)` so the caller can display and/or open the link.
/// 3. Polls `GET /api/v1/cli-auth/poll/{session_id}` until approved, denied, expired, or timed out.
/// 4. Returns a ready-to-save [`Profile`] with the minted `vcd_...` bearer token.
pub async fn browser_link_login<F>(
    base_url: &str,
    device_name: &str,
    platform: &str,
    poll_interval: Duration,
    timeout: Duration,
    mut on_verify_url: F,
) -> Result<Profile>
where
    F: FnMut(&CliAuthStartResponse),
{
    let client = VesperHttpClient::new(base_url, None)?;
    let start_req = CliAuthStartRequest {
        device_name,
        platform,
    };
    let started: CliAuthStartResponse = client
        .request_json(Method::POST, CLI_AUTH_START_PATH, Some(&start_req), &[])
        .await?;

    on_verify_url(&started);

    let poll_path = format!("{CLI_AUTH_POLL_PREFIX}{}", started.session_id);
    let deadline = Instant::now() + timeout;

    loop {
        let polled: CliAuthPollResponse = client
            .request_json::<CliAuthPollResponse>(
                Method::GET,
                &poll_path,
                Option::<&()>::None,
                &[(CLI_AUTH_POLL_TOKEN_HEADER, &started.poll_token)],
            )
            .await?;

        match polled.status {
            CliAuthStatus::Pending => {
                if Instant::now() >= deadline {
                    return Err(TransportError::AuthTimedOut);
                }
                sleep(poll_interval).await;
            }
            CliAuthStatus::Approved => {
                let token = polled
                    .device_token
                    .filter(|t| !t.is_empty())
                    .ok_or(TransportError::AuthExpired)?;
                return Ok(Profile {
                    url: base_url.to_string(),
                    auth: AuthConfig::Bearer { token },
                    tls_pin: None,
                    device_id: polled.device_id,
                    device_name: polled.device_name.or_else(|| Some(device_name.to_string())),
                    ..Profile::default()
                });
            }
            CliAuthStatus::Denied => return Err(TransportError::AuthDenied),
            CliAuthStatus::Expired => return Err(TransportError::AuthExpired),
        }
    }
}

/// Redeems a one-time companion pairing code (`POST /api/v1/companion/pair`) into a [`Profile`].
pub async fn companion_pair(
    base_url: &str,
    code: &str,
    device_name: &str,
    platform: &str,
    tls_pin: Option<String>,
) -> Result<Profile> {
    let client = VesperHttpClient::new(base_url, None)?;
    let req = CompanionPairRequest {
        code,
        device_name,
        platform,
    };
    let resp: CompanionPairResponse = client
        .request_json(Method::POST, COMPANION_PAIR_PATH, Some(&req), &[])
        .await?;
    Ok(Profile {
        url: base_url.to_string(),
        auth: AuthConfig::Bearer {
            token: resp.device_token,
        },
        tls_pin,
        device_id: Some(resp.device_id),
        device_name: Some(resp.device_name),
        ..Profile::default()
    })
}
