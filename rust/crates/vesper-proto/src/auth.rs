//! Owner password sign-in: `server/internal/httpapi/owner_signin.go`.
//!
//! - `GET  /api/v1/auth/status`   → [`AuthStatus`]
//! - `POST /api/v1/auth/setup`    [`AuthCredentials`] → [`AuthStatus`]
//! - `POST /api/v1/auth/login`    [`AuthCredentials`] → [`AuthStatus`]
//! - `POST /api/v1/auth/password` [`AuthCredentials`] → [`AuthStatus`]
//!
//! Failures use [`crate::error::ErrorBody`]; validation errors name the
//! field [`FIELD_LOGIN`] or [`FIELD_PASSWORD`].

use std::fmt;

use serde::{Deserialize, Serialize};

pub const AUTH_STATUS_PATH: &str = "/api/v1/auth/status";
pub const AUTH_SETUP_PATH: &str = "/api/v1/auth/setup";
pub const AUTH_LOGIN_PATH: &str = "/api/v1/auth/login";
/// Changes the owner's username and password (behind the session check).
pub const AUTH_PASSWORD_PATH: &str = "/api/v1/auth/password";
/// Exchanges owner credentials directly for a revocable `vcd_` device token.
pub const AUTH_DEVICE_TOKEN_PATH: &str = "/api/v1/auth/device-token";

/// Password length bounds, in Unicode scalar values (Go counts runes).
pub const MIN_PASSWORD_LEN: usize = 8;
pub const MAX_PASSWORD_LEN: usize = 256;
/// Largest request body the auth routes read.
pub const MAX_AUTH_BODY: usize = 4 << 10;

/// `ErrorBody.field` for an invalid username.
pub const FIELD_LOGIN: &str = "login";
/// `ErrorBody.field` for an invalid password.
pub const FIELD_PASSWORD: &str = "password";

/// Sign-in state (`authStatus` in Go).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AuthStatus {
    pub claimed: bool,
    pub password_set: bool,
    pub signed_in: bool,
    /// The owner's username, sent only to a signed-in caller. Go's
    /// `omitempty` on a string: empty means absent.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub login: String,
}

/// Username and password (`authCredentials` in Go). Missing fields decode as
/// empty strings, as Go's decoder leaves them, so validation (not decoding)
/// rejects them.
#[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AuthCredentials {
    #[serde(default)]
    pub login: String,
    #[serde(default)]
    pub password: String,
}

impl fmt::Debug for AuthCredentials {
    // Keep passwords out of logs and panic messages.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthCredentials")
            .field("login", &self.login)
            .field("password", &"<redacted>")
            .finish()
    }
}

/// Request body for `POST /api/v1/auth/device-token`, exchanging owner
/// credentials directly for a revocable `vcd_` device token.
#[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AuthDeviceTokenRequest {
    #[serde(default)]
    pub login: String,
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub device_name: String,
    #[serde(default)]
    pub platform: String,
}

impl fmt::Debug for AuthDeviceTokenRequest {
    // Keep passwords out of logs and panic messages.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthDeviceTokenRequest")
            .field("login", &self.login)
            .field("password", &"<redacted>")
            .field("device_name", &self.device_name)
            .field("platform", &self.platform)
            .finish()
    }
}

/// Response body for `POST /api/v1/auth/device-token`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AuthDeviceTokenResponse {
    pub device_id: String,
    pub device_name: String,
    pub platform: String,
    pub device_token: String,
    pub login: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_in_status_matches_go() {
        let golden = r#"{"claimed":true,"password_set":true,"signed_in":true,"login":"liam"}"#;
        let st = AuthStatus {
            claimed: true,
            password_set: true,
            signed_in: true,
            login: "liam".to_owned(),
        };
        assert_eq!(serde_json::to_string(&st).unwrap(), golden);
        assert_eq!(serde_json::from_str::<AuthStatus>(golden).unwrap(), st);
    }

    #[test]
    fn signed_out_status_omits_login() {
        let golden = r#"{"claimed":true,"password_set":false,"signed_in":false}"#;
        let st = AuthStatus {
            claimed: true,
            ..AuthStatus::default()
        };
        assert_eq!(serde_json::to_string(&st).unwrap(), golden);
        assert_eq!(serde_json::from_str::<AuthStatus>(golden).unwrap(), st);
    }

    #[test]
    fn credentials_match_go() {
        let golden = r#"{"login":"owner","password":"hunter2hunter2"}"#;
        let c = AuthCredentials {
            login: "owner".to_owned(),
            password: "hunter2hunter2".to_owned(),
        };
        assert_eq!(serde_json::to_string(&c).unwrap(), golden);
        assert_eq!(serde_json::from_str::<AuthCredentials>(golden).unwrap(), c);
    }

    #[test]
    fn credentials_tolerate_missing_and_unknown_fields_like_go() {
        let c: AuthCredentials = serde_json::from_str(r#"{"login":"owner","extra":1}"#).unwrap();
        assert_eq!(c.login, "owner");
        assert_eq!(c.password, "");
    }

    #[test]
    fn credentials_debug_redacts_password() {
        let c = AuthCredentials {
            login: "owner".to_owned(),
            password: "s3cret-value".to_owned(),
        };
        assert!(!format!("{c:?}").contains("s3cret-value"));
    }

    #[test]
    fn device_token_request_and_response_round_trip() {
        let req = AuthDeviceTokenRequest {
            login: "liam".to_owned(),
            password: "correct horse".to_owned(),
            device_name: "Studio Mac".to_owned(),
            platform: "macos-owner".to_owned(),
        };
        let encoded_req = serde_json::to_string(&req).unwrap();
        assert_eq!(
            serde_json::from_str::<AuthDeviceTokenRequest>(&encoded_req).unwrap(),
            req
        );

        let partial: AuthDeviceTokenRequest =
            serde_json::from_str(r#"{"login":"liam","extra":true}"#).unwrap();
        assert_eq!(partial.login, "liam");
        assert_eq!(partial.password, "");
        assert_eq!(partial.device_name, "");
        assert_eq!(partial.platform, "");

        let resp = AuthDeviceTokenResponse {
            device_id: "01950000-0000-7000-8000-000000000001".to_owned(),
            device_name: "Studio Mac".to_owned(),
            platform: "macos-owner".to_owned(),
            device_token: "vcd_abc123".to_owned(),
            login: "liam".to_owned(),
        };
        let encoded_resp = serde_json::to_string(&resp).unwrap();
        assert_eq!(
            serde_json::from_str::<AuthDeviceTokenResponse>(&encoded_resp).unwrap(),
            resp
        );
    }

    #[test]
    fn device_token_request_debug_redacts_password() {
        let req = AuthDeviceTokenRequest {
            login: "owner".to_owned(),
            password: "top-secret-password".to_owned(),
            device_name: "Vesper Mac".to_owned(),
            platform: "macos-owner".to_owned(),
        };
        let dbg = format!("{req:?}");
        assert!(!dbg.contains("top-secret-password"));
        assert!(dbg.contains("<redacted>"));
        assert!(dbg.contains("Vesper Mac"));
    }
}
