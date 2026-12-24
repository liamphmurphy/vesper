//! Rust domain API services for WarRoom, Evals, and LocalModels.

use std::sync::Arc;

use crate::generated::domain_schemas::{
    CommitWarRoomDecisionRequest, EvalRunDetail, EvalRunsResponse, RecordWarRoomOutcomeRequest,
    WarRoomDecisionEntry,
};
use crate::transport::{ApiHttpTransport, ApiSessionConfig, ApiTransportClient, ApiTransportError};

const DEFAULT_TIMEOUT_SECS: f64 = 15.0;

fn percent_encode_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        let is_unreserved =
            byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~');
        if is_unreserved {
            out.push(char::from(*byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

// ============================================================================
// WarRoom Types & Endpoints
// ============================================================================

#[uniffi::export]
pub async fn api_war_room_delete_session(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<(), ApiTransportError> {
    let path = format!(
        "/api/v1/war-room/sessions/{}",
        percent_encode_component(&id)
    );
    ApiTransportClient::from_config(config, transport)
        .send_empty::<()>("DELETE", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_war_room_create_standalone_decision(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    body: CommitWarRoomDecisionRequest,
) -> Result<WarRoomDecisionEntry, ApiTransportError> {
    ApiTransportClient::from_config(config, transport)
        .send_json(
            "POST",
            "/api/v1/war-room/decisions",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

#[uniffi::export]
pub async fn api_war_room_record_outcome(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    decision_id: String,
    body: RecordWarRoomOutcomeRequest,
) -> Result<WarRoomDecisionEntry, ApiTransportError> {
    let path = format!(
        "/api/v1/war-room/decisions/{}/outcome",
        percent_encode_component(&decision_id)
    );
    ApiTransportClient::from_config(config, transport)
        .send_json("POST", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

// ============================================================================
// Evals Types & Endpoints
// ============================================================================

#[uniffi::export]
pub async fn api_evals_delete_suite(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<(), ApiTransportError> {
    let path = format!("/api/v1/evals/suites/{}", percent_encode_component(&id));
    ApiTransportClient::from_config(config, transport)
        .send_empty::<()>("DELETE", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_evals_list_runs(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    suite_id: String,
) -> Result<EvalRunsResponse, ApiTransportError> {
    let path = format!(
        "/api/v1/evals/suites/{}/runs",
        percent_encode_component(&suite_id)
    );
    ApiTransportClient::from_config(config, transport)
        .get_json(&path, DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_evals_get_run(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    run_id: String,
) -> Result<EvalRunDetail, ApiTransportError> {
    let path = format!("/api/v1/evals/runs/{}", percent_encode_component(&run_id));
    ApiTransportClient::from_config(config, transport)
        .get_json(&path, DEFAULT_TIMEOUT_SECS)
        .await
}

// ============================================================================
// LocalModels Types & Endpoints
// ============================================================================

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::ApiAuthMethod;
    use crate::transport::{ApiHttpRequest, ApiHttpResponse};
    use std::future::Future;
    use std::sync::Mutex;

    struct FakeTransport {
        last_request: Mutex<Option<ApiHttpRequest>>,
        response: ApiHttpResponse,
    }

    impl FakeTransport {
        fn ok_json(body: &str) -> Arc<Self> {
            Arc::new(Self {
                last_request: Mutex::new(None),
                response: ApiHttpResponse {
                    status_code: 200,
                    body: body.as_bytes().to_vec(),
                },
            })
        }

        fn no_content() -> Arc<Self> {
            Arc::new(Self {
                last_request: Mutex::new(None),
                response: ApiHttpResponse {
                    status_code: 204,
                    body: Vec::new(),
                },
            })
        }

        fn last_request(&self) -> ApiHttpRequest {
            self.last_request
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
                .expect("expected captured request")
        }
    }

    #[async_trait::async_trait]
    impl ApiHttpTransport for FakeTransport {
        async fn execute(
            &self,
            request: ApiHttpRequest,
        ) -> Result<ApiHttpResponse, ApiTransportError> {
            *self.last_request.lock().unwrap_or_else(|e| e.into_inner()) = Some(request);
            Ok(self.response.clone())
        }
    }

    fn test_config() -> ApiSessionConfig {
        ApiSessionConfig {
            base_url: "http://127.0.0.1:8080".to_string(),
            auth: Some(ApiAuthMethod::Bearer {
                token: "tok-test".to_string(),
            }),
        }
    }

    fn block_on_ready<F: Future>(fut: F) -> F::Output {
        let waker = std::task::Waker::noop();
        let mut cx = std::task::Context::from_waker(waker);
        let mut pinned = Box::pin(fut);
        match pinned.as_mut().poll(&mut cx) {
            std::task::Poll::Ready(out) => out,
            std::task::Poll::Pending => panic!("expected immediate completion"),
        }
    }

    #[test]
    fn war_room_delete_session() {
        let fake_del = FakeTransport::no_content();
        block_on_ready(api_war_room_delete_session(
            test_config(),
            fake_del.clone(),
            "wr-1".to_string(),
        ))
        .expect("delete session");
        assert_eq!(fake_del.last_request().method, "DELETE");
    }

    #[test]
    fn eval_records_decode_missing_keys_to_swift_fallbacks() {
        let fake = FakeTransport::ok_json(
            r#"{"run":{"id":"run-1"},"case_results":[{"id":"cr-1","assertion_results":[{"kind":"contains"}]}]}"#,
        );
        let detail = block_on_ready(api_evals_get_run(test_config(), fake, "run-1".to_string()))
            .expect("get run");
        assert_eq!(detail.case_results[0].assertion_results[0].weight, 1.0);
    }
}
