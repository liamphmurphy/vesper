//! Semantic Search, Mail Client/Compose, Owner Auth, Home, Mission Control, and Dock Chats REST API services (Wave 4b).

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::client::{ApiHeaderPair, api_auth_header, api_build_url};
use crate::generated::domain_schemas::{OwnerAuthField, OwnerAuthStatus};
use crate::transport::{
    ApiHttpRequest, ApiHttpTransport, ApiSessionConfig, ApiTransportClient, ApiTransportError,
};

// ============================================================================
// MARK: - Semantic Search
// ============================================================================

// ============================================================================
// MARK: - Mail Client & Mail Compose
// ============================================================================

// ============================================================================
// MARK: - Owner Auth
// ============================================================================

#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum ApiOwnerCredentialsResult {
    Success {
        status: OwnerAuthStatus,
    },
    Failure {
        message: String,
        field: Option<OwnerAuthField>,
    },
}

#[derive(Serialize)]
struct OwnerAuthCredentialsBody<'a> {
    login: &'a str,
    password: &'a str,
}

#[derive(Deserialize)]
struct OwnerAuthErrorPayload {
    message: Option<String>,
    field: Option<String>,
}

async fn submit_owner_auth(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    action: &str,
    login: String,
    password: String,
    timeout_secs: f64,
) -> ApiOwnerCredentialsResult {
    let path = format!("/api/v1/auth/{action}");
    let Ok(url) = api_build_url(config.base_url, path) else {
        return ApiOwnerCredentialsResult::Failure {
            message: "Invalid auth path.".to_string(),
            field: None,
        };
    };

    let mut headers = vec![
        ApiHeaderPair {
            name: "Accept".to_string(),
            value: "application/json".to_string(),
        },
        ApiHeaderPair {
            name: "Content-Type".to_string(),
            value: "application/json".to_string(),
        },
    ];
    if let Some(auth) = config.auth {
        headers.push(api_auth_header(auth));
    }

    let body = serde_json::to_vec(&OwnerAuthCredentialsBody {
        login: &login,
        password: &password,
    })
    .unwrap_or_default();

    let Ok(response) = transport
        .execute(ApiHttpRequest {
            method: "POST".to_string(),
            url,
            headers,
            body: Some(body),
            timeout_secs,
        })
        .await
    else {
        return ApiOwnerCredentialsResult::Failure {
            message: "Couldn't reach Vesper. Is the API running?".to_string(),
            field: None,
        };
    };

    if (200..300).contains(&response.status_code) {
        let status =
            serde_json::from_slice::<OwnerAuthStatus>(&response.body).unwrap_or(OwnerAuthStatus {
                claimed: true,
                password_set: true,
                signed_in: true,
                login: None,
            });
        return ApiOwnerCredentialsResult::Success { status };
    }

    let err = serde_json::from_slice::<OwnerAuthErrorPayload>(&response.body).ok();
    let field = err.as_ref().and_then(|e| match e.field.as_deref() {
        Some("login") => Some(OwnerAuthField::Login),
        Some("password") => Some(OwnerAuthField::Password),
        _ => None,
    });
    let message = err
        .and_then(|e| e.message)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("Something went wrong ({}).", response.status_code));

    ApiOwnerCredentialsResult::Failure { message, field }
}

/// `GET /api/v1/auth/status`
#[uniffi::export]
pub async fn api_owner_auth_status(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    timeout_secs: f64,
) -> Result<OwnerAuthStatus, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client.get_json("/api/v1/auth/status", timeout_secs).await
}

/// `POST /api/v1/auth/setup`
#[uniffi::export]
pub async fn api_owner_auth_setup(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    login: String,
    password: String,
    timeout_secs: f64,
) -> ApiOwnerCredentialsResult {
    submit_owner_auth(config, transport, "setup", login, password, timeout_secs).await
}

/// `POST /api/v1/auth/login`
#[uniffi::export]
pub async fn api_owner_auth_login(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    login: String,
    password: String,
    timeout_secs: f64,
) -> ApiOwnerCredentialsResult {
    submit_owner_auth(config, transport, "login", login, password, timeout_secs).await
}

/// `POST /api/v1/auth/password`
#[uniffi::export]
pub async fn api_owner_auth_change_password(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    login: String,
    password: String,
    timeout_secs: f64,
) -> ApiOwnerCredentialsResult {
    submit_owner_auth(config, transport, "password", login, password, timeout_secs).await
}

// ============================================================================
// MARK: - Home
// ============================================================================

// ============================================================================
// MARK: - Mission Control
// ============================================================================

// ============================================================================
// MARK: - Dock Chats
// ============================================================================

// ============================================================================
// MARK: - Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::ApiAuthMethod;
    use crate::transport::ApiHttpResponse;
    use std::future::Future;
    use std::sync::Mutex;

    struct FakeTransport {
        last_request: Mutex<Option<ApiHttpRequest>>,
        outcome: Result<ApiHttpResponse, ApiTransportError>,
    }

    impl FakeTransport {
        fn ok(status_code: u16, body: &[u8]) -> Arc<Self> {
            Arc::new(Self {
                last_request: Mutex::new(None),
                outcome: Ok(ApiHttpResponse {
                    status_code,
                    body: body.to_vec(),
                }),
            })
        }

        fn err(error: ApiTransportError) -> Arc<Self> {
            Arc::new(Self {
                last_request: Mutex::new(None),
                outcome: Err(error),
            })
        }

        fn captured(&self) -> ApiHttpRequest {
            self.last_request
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
                .expect("captured request")
        }
    }

    #[async_trait::async_trait]
    impl ApiHttpTransport for FakeTransport {
        async fn execute(
            &self,
            request: ApiHttpRequest,
        ) -> Result<ApiHttpResponse, ApiTransportError> {
            *self.last_request.lock().unwrap_or_else(|e| e.into_inner()) = Some(request);
            self.outcome.clone()
        }
    }

    fn block_ready<F: Future>(fut: F) -> F::Output {
        let waker = std::task::Waker::noop();
        let mut cx = std::task::Context::from_waker(waker);
        let mut pinned = Box::pin(fut);
        match pinned.as_mut().poll(&mut cx) {
            std::task::Poll::Ready(out) => out,
            std::task::Poll::Pending => panic!("expected immediate completion"),
        }
    }

    fn test_config() -> ApiSessionConfig {
        ApiSessionConfig {
            base_url: "http://127.0.0.1:8080".to_string(),
            auth: Some(ApiAuthMethod::Bearer {
                token: "tok".to_string(),
            }),
        }
    }

    #[test]
    fn owner_auth_status_and_error_parsing() {
        let fake_status = FakeTransport::ok(
            200,
            br#"{"claimed":true,"password_set":false,"signed_in":true,"login":"liam"}"#,
        );
        let status = block_ready(api_owner_auth_status(
            test_config(),
            fake_status.clone(),
            15.0,
        ))
        .expect("status");
        assert_eq!(status.login.as_deref(), Some("liam"));
        assert_eq!(
            fake_status.captured().url,
            "http://127.0.0.1:8080/api/v1/auth/status"
        );

        let fake_field_err = FakeTransport::ok(
            400,
            br#"{"message":"use 8 to 256 characters","field":"password"}"#,
        );
        let setup_res = block_ready(api_owner_auth_setup(
            test_config(),
            fake_field_err.clone(),
            "liam".into(),
            "short".into(),
            15.0,
        ));
        assert_eq!(
            setup_res,
            ApiOwnerCredentialsResult::Failure {
                message: "use 8 to 256 characters".into(),
                field: Some(OwnerAuthField::Password),
            }
        );

        let fake_401 = FakeTransport::ok(
            401,
            br#"{"message":"That username and password don't match."}"#,
        );
        let login_res = block_ready(api_owner_auth_login(
            test_config(),
            fake_401.clone(),
            "liam".into(),
            "wrong".into(),
            15.0,
        ));
        assert_eq!(
            login_res,
            ApiOwnerCredentialsResult::Failure {
                message: "That username and password don't match.".into(),
                field: None,
            }
        );

        let fake_pw = FakeTransport::ok(
            200,
            br#"{"claimed":true,"password_set":true,"signed_in":true,"login":"liam"}"#,
        );
        let pw_res = block_ready(api_owner_auth_change_password(
            test_config(),
            fake_pw.clone(),
            "liam".into(),
            "longenough".into(),
            15.0,
        ));
        assert_eq!(
            pw_res,
            ApiOwnerCredentialsResult::Success {
                status: OwnerAuthStatus {
                    claimed: true,
                    password_set: true,
                    signed_in: true,
                    login: Some("liam".into()),
                }
            }
        );
        assert_eq!(
            fake_pw.captured().url,
            "http://127.0.0.1:8080/api/v1/auth/password"
        );

        let fake_unreachable = FakeTransport::err(ApiTransportError::Unreachable {
            message: "offline".into(),
        });
        let unreachable_res = block_ready(api_owner_auth_login(
            test_config(),
            fake_unreachable,
            "liam".into(),
            "pw".into(),
            15.0,
        ));
        assert_eq!(
            unreachable_res,
            ApiOwnerCredentialsResult::Failure {
                message: "Couldn't reach Vesper. Is the API running?".into(),
                field: None,
            }
        );
    }
}
