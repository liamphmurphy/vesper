//! Owner auth request payload encoding, endpoint paths, and response parsing (`OwnerAuthAPI.swift`).

use serde::{Deserialize, Serialize};

/// Decoded `/api/v1/auth/status` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ShSetOwnerAuthStatus {
    pub claimed: bool,
    pub password_set: bool,
    pub signed_in: bool,
    /// Owner username; the server sends it only when signed in.
    #[serde(default)]
    pub login: Option<String>,
}

/// Parsed outcome of a `POST /api/v1/auth/setup`, `/login` or `/password` HTTP response.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShSetOwnerCredentialsOutcome {
    Success {
        status: ShSetOwnerAuthStatus,
    },
    Failure {
        message: String,
        field: Option<String>,
    },
}

/// Returns the API path for an owner auth action (`"status"`, `"setup"`, `"login"`, `"password"`).
#[uniffi::export]
pub fn sh_set_owner_auth_path(action: String) -> String {
    format!("/api/v1/auth/{action}")
}

/// Encodes `{ "login": ..., "password": ... }` as UTF-8 JSON bytes.
#[uniffi::export]
pub fn sh_set_owner_auth_credentials_body(login: String, password: String) -> Vec<u8> {
    #[derive(Serialize)]
    struct Body<'a> {
        login: &'a str,
        password: &'a str,
    }
    serde_json::to_vec(&Body {
        login: &login,
        password: &password,
    })
    .unwrap_or_default()
}

/// Parses the HTTP status code and response body from `/api/v1/auth/{setup|login|password}`.
#[uniffi::export]
pub fn sh_set_owner_auth_parse_response(
    status_code: i64,
    body: Vec<u8>,
) -> ShSetOwnerCredentialsOutcome {
    if (200..300).contains(&status_code) {
        let status =
            serde_json::from_slice::<ShSetOwnerAuthStatus>(&body).unwrap_or(ShSetOwnerAuthStatus {
                claimed: true,
                password_set: true,
                signed_in: true,
                login: None,
            });
        return ShSetOwnerCredentialsOutcome::Success { status };
    }

    #[derive(Deserialize)]
    struct ErrorPayload {
        message: Option<String>,
        field: Option<String>,
    }

    let err = serde_json::from_slice::<ErrorPayload>(&body).ok();
    let field = err
        .as_ref()
        .and_then(|e| e.field.as_deref())
        .filter(|f| matches!(*f, "login" | "password"))
        .map(String::from);
    let msg = err
        .and_then(|e| e.message)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("Something went wrong ({status_code})."));

    ShSetOwnerCredentialsOutcome::Failure {
        message: msg,
        field,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_body_and_parses_success_field_and_rate_limit_errors() {
        assert_eq!(sh_set_owner_auth_path("setup".into()), "/api/v1/auth/setup");
        let body = sh_set_owner_auth_credentials_body("liam".into(), "secret".into());
        let val: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(val["login"], "liam");
        assert_eq!(val["password"], "secret");

        let ok = sh_set_owner_auth_parse_response(
            200,
            br#"{"claimed":true,"password_set":false,"signed_in":true}"#.to_vec(),
        );
        assert_eq!(
            ok,
            ShSetOwnerCredentialsOutcome::Success {
                status: ShSetOwnerAuthStatus {
                    claimed: true,
                    password_set: false,
                    signed_in: true,
                    login: None,
                }
            }
        );

        let with_login = sh_set_owner_auth_parse_response(
            200,
            br#"{"claimed":true,"password_set":true,"signed_in":true,"login":"liam"}"#.to_vec(),
        );
        assert_eq!(
            with_login,
            ShSetOwnerCredentialsOutcome::Success {
                status: ShSetOwnerAuthStatus {
                    claimed: true,
                    password_set: true,
                    signed_in: true,
                    login: Some("liam".into()),
                }
            }
        );

        let field_err = sh_set_owner_auth_parse_response(
            400,
            br#"{"message":"use 8 to 256 characters","field":"password"}"#.to_vec(),
        );
        assert_eq!(
            field_err,
            ShSetOwnerCredentialsOutcome::Failure {
                message: "use 8 to 256 characters".into(),
                field: Some("password".into()),
            }
        );

        let auth_err = sh_set_owner_auth_parse_response(
            401,
            br#"{"message":"That username and password don't match."}"#.to_vec(),
        );
        assert_eq!(
            auth_err,
            ShSetOwnerCredentialsOutcome::Failure {
                message: "That username and password don't match.".into(),
                field: None,
            }
        );

        let fallback = sh_set_owner_auth_parse_response(500, b"not json".to_vec());
        assert_eq!(
            fallback,
            ShSetOwnerCredentialsOutcome::Failure {
                message: "Something went wrong (500).".into(),
                field: None,
            }
        );
    }
}
