//! Rust domain API services for WarRoom, Evals, and LocalModels.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::generated::domain_schemas::{
    CaptureEvalChatBody, CommitWarRoomDecisionRequest, CreateEvalSuiteBody,
    CreateWarRoomSessionRequest, EvalCaptureChatResponse, EvalRunComparison, EvalRunDetail,
    EvalRunsResponse, EvalSuite, EvalSuitesResponse, ExecuteEvalRunBody,
    RecordWarRoomOutcomeRequest, RunWarRoomDeliberationRequest, SuggestWarRoomPanelRequest,
    SuggestWarRoomPanelResponse, UpdateEvalSuiteBody, WarRoomCalibrationStats,
    WarRoomDecisionEntry, WarRoomDecisionListResponse, WarRoomSessionDetail,
    WarRoomSessionListResponse,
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

fn default_true() -> bool {
    true
}

fn default_local_model_kind() -> String {
    "ollama".to_string()
}

// ============================================================================
// WarRoom Types & Endpoints
// ============================================================================

#[uniffi::export]
pub async fn api_war_room_list_sessions(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
) -> Result<WarRoomSessionListResponse, ApiTransportError> {
    ApiTransportClient::from_config(config, transport)
        .get_json("/api/v1/war-room/sessions", DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_war_room_create_session(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    body: CreateWarRoomSessionRequest,
) -> Result<WarRoomSessionDetail, ApiTransportError> {
    ApiTransportClient::from_config(config, transport)
        .send_json(
            "POST",
            "/api/v1/war-room/sessions",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

#[uniffi::export]
pub async fn api_war_room_get_session(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<WarRoomSessionDetail, ApiTransportError> {
    let path = format!(
        "/api/v1/war-room/sessions/{}",
        percent_encode_component(&id)
    );
    ApiTransportClient::from_config(config, transport)
        .get_json(&path, DEFAULT_TIMEOUT_SECS)
        .await
}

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
pub async fn api_war_room_run_session(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    phase: Option<String>,
) -> Result<WarRoomSessionDetail, ApiTransportError> {
    let path = format!(
        "/api/v1/war-room/sessions/{}/run",
        percent_encode_component(&id)
    );
    let body = RunWarRoomDeliberationRequest { phase };
    ApiTransportClient::from_config(config, transport)
        .send_json("POST", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_war_room_commit_decision(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    session_id: String,
    body: CommitWarRoomDecisionRequest,
) -> Result<WarRoomDecisionEntry, ApiTransportError> {
    let path = format!(
        "/api/v1/war-room/sessions/{}/commit",
        percent_encode_component(&session_id)
    );
    ApiTransportClient::from_config(config, transport)
        .send_json("POST", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_war_room_list_decisions(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    status: Option<String>,
) -> Result<WarRoomDecisionListResponse, ApiTransportError> {
    let trimmed = status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all"));
    let path = match trimmed {
        Some(s) => format!(
            "/api/v1/war-room/decisions?status={}",
            percent_encode_component(s)
        ),
        None => "/api/v1/war-room/decisions".to_string(),
    };
    ApiTransportClient::from_config(config, transport)
        .get_json(&path, DEFAULT_TIMEOUT_SECS)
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
pub async fn api_war_room_list_due_decisions(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
) -> Result<WarRoomDecisionListResponse, ApiTransportError> {
    ApiTransportClient::from_config(config, transport)
        .get_json("/api/v1/war-room/decisions/due", DEFAULT_TIMEOUT_SECS)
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

#[uniffi::export]
pub async fn api_war_room_get_calibration(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
) -> Result<WarRoomCalibrationStats, ApiTransportError> {
    ApiTransportClient::from_config(config, transport)
        .get_json("/api/v1/war-room/calibration", DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_war_room_suggest_panel(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    body: SuggestWarRoomPanelRequest,
) -> Result<SuggestWarRoomPanelResponse, ApiTransportError> {
    ApiTransportClient::from_config(config, transport)
        .send_json(
            "POST",
            "/api/v1/war-room/suggest-panel",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

// ============================================================================
// Evals Types & Endpoints
// ============================================================================

#[uniffi::export]
pub async fn api_evals_list_suites(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
) -> Result<EvalSuitesResponse, ApiTransportError> {
    ApiTransportClient::from_config(config, transport)
        .get_json("/api/v1/evals/suites", DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_evals_create_suite(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    body: CreateEvalSuiteBody,
) -> Result<EvalSuite, ApiTransportError> {
    ApiTransportClient::from_config(config, transport)
        .send_json(
            "POST",
            "/api/v1/evals/suites",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

#[uniffi::export]
pub async fn api_evals_get_suite(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<EvalSuite, ApiTransportError> {
    let path = format!("/api/v1/evals/suites/{}", percent_encode_component(&id));
    ApiTransportClient::from_config(config, transport)
        .get_json(&path, DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_evals_update_suite(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    body: UpdateEvalSuiteBody,
) -> Result<EvalSuite, ApiTransportError> {
    let path = format!("/api/v1/evals/suites/{}", percent_encode_component(&id));
    ApiTransportClient::from_config(config, transport)
        .send_json("PATCH", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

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
pub async fn api_evals_capture_from_chat(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    suite_id: String,
    body: CaptureEvalChatBody,
) -> Result<EvalCaptureChatResponse, ApiTransportError> {
    let path = format!(
        "/api/v1/evals/suites/{}/capture-chat",
        percent_encode_component(&suite_id)
    );
    ApiTransportClient::from_config(config, transport)
        .send_json("POST", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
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
pub async fn api_evals_execute_run(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    suite_id: String,
    body: ExecuteEvalRunBody,
    timeout_secs: f64,
) -> Result<EvalRunDetail, ApiTransportError> {
    let path = format!(
        "/api/v1/evals/suites/{}/runs",
        percent_encode_component(&suite_id)
    );
    ApiTransportClient::from_config(config, transport)
        .send_json("POST", &path, Some(&body), timeout_secs)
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

#[uniffi::export]
pub async fn api_evals_delete_run(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    run_id: String,
) -> Result<(), ApiTransportError> {
    let path = format!("/api/v1/evals/runs/{}", percent_encode_component(&run_id));
    ApiTransportClient::from_config(config, transport)
        .send_empty::<()>("DELETE", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_evals_compare_runs(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    baseline_id: String,
    candidate_id: String,
) -> Result<EvalRunComparison, ApiTransportError> {
    let path = format!(
        "/api/v1/evals/compare?baseline={}&candidate={}",
        percent_encode_component(&baseline_id),
        percent_encode_component(&candidate_id)
    );
    ApiTransportClient::from_config(config, transport)
        .get_json(&path, DEFAULT_TIMEOUT_SECS)
        .await
}

// ============================================================================
// LocalModels Types & Endpoints
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiDiscoveredLocalModel {
    pub id: String,
    #[serde(default)]
    pub owned_by: String,
    #[serde(default)]
    pub context_window: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiLocalModelProvider {
    pub id: String,
    #[serde(default)]
    pub workspace_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default = "default_local_model_kind")]
    pub kind: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub has_api_key: bool,
    #[serde(default)]
    pub default_model: String,
    #[serde(default)]
    pub fast_model: String,
    #[serde(default)]
    pub deep_model: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub auto_fallback: bool,
    #[serde(default)]
    pub background_tasks_local: bool,
    #[serde(default)]
    pub discovered_models: Vec<ApiDiscoveredLocalModel>,
    #[serde(default)]
    pub last_checked_at: Option<String>,
    #[serde(default)]
    pub last_status: String,
    #[serde(default)]
    pub last_error: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiCatalogLocalModel {
    #[serde(default)]
    pub provider_id: String,
    #[serde(default)]
    pub provider_name: String,
    #[serde(default)]
    pub provider_kind: String,
    #[serde(default)]
    pub model_id: String,
    #[serde(default)]
    pub owned_by: String,
    #[serde(default)]
    pub context_window: i64,
    #[serde(default)]
    pub tiers: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiLocalModelProviderResponse {
    pub provider: ApiLocalModelProvider,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiLocalModelsProvidersResponse {
    #[serde(default)]
    pub providers: Vec<ApiLocalModelProvider>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiLocalModelsStatusResponse {
    #[serde(default)]
    pub providers: Vec<ApiLocalModelProvider>,
    #[serde(default)]
    pub models: Vec<ApiCatalogLocalModel>,
    #[serde(default)]
    pub auto_fallback: bool,
    #[serde(default)]
    pub background_tasks_local: bool,
    #[serde(default)]
    pub has_healthy_provider: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiLocalOnlyToggleResponse {
    pub id: String,
    #[serde(default)]
    pub local_only: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiLocalPrivacyLockItem {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub local_only: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiLocalPrivacyLocksResponse {
    #[serde(default)]
    pub spaces: Vec<ApiLocalPrivacyLockItem>,
    #[serde(default)]
    pub personas: Vec<ApiLocalPrivacyLockItem>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiCreateLocalModelProviderBody {
    pub name: String,
    pub kind: String,
    pub base_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    pub default_model: String,
    pub fast_model: String,
    pub deep_model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_fallback: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background_tasks_local: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPatchLocalModelProviderBody {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fast_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deep_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_fallback: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background_tasks_local: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct SetLocalOnlyBody {
    local_only: bool,
}

#[uniffi::export]
pub async fn api_local_models_list_providers(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
) -> Result<ApiLocalModelsProvidersResponse, ApiTransportError> {
    ApiTransportClient::from_config(config, transport)
        .get_json("/api/v1/local-models/providers", DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_local_models_create_provider(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    body: ApiCreateLocalModelProviderBody,
) -> Result<ApiLocalModelProviderResponse, ApiTransportError> {
    ApiTransportClient::from_config(config, transport)
        .send_json(
            "POST",
            "/api/v1/local-models/providers",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

#[uniffi::export]
pub async fn api_local_models_patch_provider(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    body: ApiPatchLocalModelProviderBody,
) -> Result<ApiLocalModelProviderResponse, ApiTransportError> {
    let path = format!(
        "/api/v1/local-models/providers/{}",
        percent_encode_component(&id)
    );
    ApiTransportClient::from_config(config, transport)
        .send_json("PATCH", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_local_models_delete_provider(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<(), ApiTransportError> {
    let path = format!(
        "/api/v1/local-models/providers/{}",
        percent_encode_component(&id)
    );
    ApiTransportClient::from_config(config, transport)
        .send_empty::<()>("DELETE", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_local_models_probe_provider(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<ApiLocalModelProviderResponse, ApiTransportError> {
    let path = format!(
        "/api/v1/local-models/providers/{}/probe",
        percent_encode_component(&id)
    );
    ApiTransportClient::from_config(config, transport)
        .send_json::<(), _>("POST", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_local_models_get_status(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
) -> Result<ApiLocalModelsStatusResponse, ApiTransportError> {
    ApiTransportClient::from_config(config, transport)
        .get_json("/api/v1/local-models/status", DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_local_models_set_space_local_only(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    space_id: String,
    local_only: bool,
) -> Result<ApiLocalOnlyToggleResponse, ApiTransportError> {
    let path = format!(
        "/api/v1/spaces/{}/local-only",
        percent_encode_component(&space_id)
    );
    let body = SetLocalOnlyBody { local_only };
    ApiTransportClient::from_config(config, transport)
        .send_json("PUT", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_local_models_set_persona_local_only(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    persona_id: String,
    local_only: bool,
) -> Result<ApiLocalOnlyToggleResponse, ApiTransportError> {
    let path = format!(
        "/api/v1/personas/{}/local-only",
        percent_encode_component(&persona_id)
    );
    let body = SetLocalOnlyBody { local_only };
    ApiTransportClient::from_config(config, transport)
        .send_json("PUT", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_local_models_set_chat_local_only(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    chat_id: String,
    local_only: bool,
) -> Result<ApiLocalOnlyToggleResponse, ApiTransportError> {
    let path = format!(
        "/api/v1/chats/{}/local-only",
        percent_encode_component(&chat_id)
    );
    let body = SetLocalOnlyBody { local_only };
    ApiTransportClient::from_config(config, transport)
        .send_json("PUT", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_local_models_get_privacy_locks(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
) -> Result<ApiLocalPrivacyLocksResponse, ApiTransportError> {
    ApiTransportClient::from_config(config, transport)
        .get_json("/api/v1/local-models/privacy-locks", DEFAULT_TIMEOUT_SECS)
        .await
}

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
    fn war_room_list_sessions_and_decisions_status_query() {
        let fake = FakeTransport::ok_json(r#"{"sessions":[{"id":"wr-1","title":"Launch?"}]}"#);
        let res = block_on_ready(api_war_room_list_sessions(test_config(), fake.clone()))
            .expect("list sessions");
        assert_eq!(res.sessions.len(), 1);
        assert_eq!(res.sessions[0].id, "wr-1");
        assert_eq!(
            fake.last_request().url,
            "http://127.0.0.1:8080/api/v1/war-room/sessions"
        );

        let fake_dec = FakeTransport::ok_json(r#"{"decisions":[]}"#);
        let _ = block_on_ready(api_war_room_list_decisions(
            test_config(),
            fake_dec.clone(),
            Some("open".to_string()),
        ))
        .expect("list decisions");
        assert_eq!(
            fake_dec.last_request().url,
            "http://127.0.0.1:8080/api/v1/war-room/decisions?status=open"
        );

        let fake_all = FakeTransport::ok_json(r#"{"decisions":[]}"#);
        let _ = block_on_ready(api_war_room_list_decisions(
            test_config(),
            fake_all.clone(),
            Some("all".to_string()),
        ))
        .expect("list all decisions");
        assert_eq!(
            fake_all.last_request().url,
            "http://127.0.0.1:8080/api/v1/war-room/decisions"
        );
    }

    #[test]
    fn war_room_run_and_delete_session() {
        let fake = FakeTransport::ok_json(r#"{"session":{"id":"wr-1","title":"T"}}"#);
        let detail = block_on_ready(api_war_room_run_session(
            test_config(),
            fake.clone(),
            "wr/1".to_string(),
            Some("red_team".to_string()),
        ))
        .expect("run session");
        assert_eq!(detail.session.id, "wr-1");
        let req = fake.last_request();
        assert_eq!(req.method, "POST");
        assert_eq!(
            req.url,
            "http://127.0.0.1:8080/api/v1/war-room/sessions/wr%2F1/run"
        );
        let body: serde_json::Value =
            serde_json::from_slice(&req.body.expect("body")).expect("json");
        assert_eq!(body["phase"], "red_team");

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
    fn evals_execute_run_and_compare_runs() {
        let fake = FakeTransport::ok_json(
            r#"{"run":{"id":"run-1","suite_id":"s-1","harness":"codex"},"case_results":[]}"#,
        );
        let detail = block_on_ready(api_evals_execute_run(
            test_config(),
            fake.clone(),
            "s-1".to_string(),
            ExecuteEvalRunBody {
                label: "nightly".to_string(),
                harness: "codex".to_string(),
                model: "gpt-5".to_string(),
                effort: "high".to_string(),
                persona_id: Some("p-1".to_string()),
                code_mode: Some(true),
            },
            300.0,
        ))
        .expect("execute run");
        assert_eq!(detail.run.id, "run-1");
        let req = fake.last_request();
        assert_eq!(req.method, "POST");
        assert_eq!(req.timeout_secs, 300.0);
        assert_eq!(
            req.url,
            "http://127.0.0.1:8080/api/v1/evals/suites/s-1/runs"
        );
        let body: serde_json::Value =
            serde_json::from_slice(&req.body.expect("body")).expect("json");
        assert_eq!(body["persona_id"], "p-1");
        assert_eq!(body["code_mode"], true);

        let fake_cmp = FakeTransport::ok_json(
            r#"{"baseline_run":{"id":"r1"},"candidate_run":{"id":"r2"},"pass_rate_delta":0.1}"#,
        );
        let cmp = block_on_ready(api_evals_compare_runs(
            test_config(),
            fake_cmp.clone(),
            "r1".to_string(),
            "r2".to_string(),
        ))
        .expect("compare runs");
        assert_eq!(cmp.baseline_run.id, "r1");
        assert_eq!(
            fake_cmp.last_request().url,
            "http://127.0.0.1:8080/api/v1/evals/compare?baseline=r1&candidate=r2"
        );
    }

    #[test]
    fn local_models_status_probe_and_privacy_toggle() {
        let fake_status = FakeTransport::ok_json(
            r#"{"providers":[],"models":[],"auto_fallback":true,"background_tasks_local":false,"has_healthy_provider":true}"#,
        );
        let status = block_on_ready(api_local_models_get_status(
            test_config(),
            fake_status.clone(),
        ))
        .expect("get status");
        assert!(status.auto_fallback);
        assert!(status.has_healthy_provider);

        let fake_probe = FakeTransport::ok_json(r#"{"provider":{"id":"prov-1","name":"Ollama"}}"#);
        let probed = block_on_ready(api_local_models_probe_provider(
            test_config(),
            fake_probe.clone(),
            "prov-1".to_string(),
        ))
        .expect("probe provider");
        assert_eq!(probed.provider.id, "prov-1");
        assert_eq!(fake_probe.last_request().method, "POST");
        assert_eq!(
            fake_probe.last_request().url,
            "http://127.0.0.1:8080/api/v1/local-models/providers/prov-1/probe"
        );

        let fake_toggle = FakeTransport::ok_json(r#"{"id":"sp-1","local_only":true}"#);
        let toggled = block_on_ready(api_local_models_set_space_local_only(
            test_config(),
            fake_toggle.clone(),
            "sp-1".to_string(),
            true,
        ))
        .expect("set space local only");
        assert!(toggled.local_only);
        assert_eq!(fake_toggle.last_request().method, "PUT");
        assert_eq!(
            fake_toggle.last_request().url,
            "http://127.0.0.1:8080/api/v1/spaces/sp-1/local-only"
        );
    }

    #[test]
    fn war_room_records_decode_missing_keys_to_swift_fallbacks() {
        let fake = FakeTransport::ok_json(
            r#"{"session":{"id":"wr-1"},"blind_entries":[{"id":"e-1"}],"linked_decisions":[{"id":"d-1"}]}"#,
        );
        let detail = block_on_ready(api_war_room_get_session(
            test_config(),
            fake,
            "wr-1".to_string(),
        ))
        .expect("get session");
        assert_eq!(detail.session.status, "draft");
        assert_eq!(detail.blind_entries[0].phase, "blind");
        let decision = &detail.linked_decisions[0];
        assert_eq!(decision.status, "open");
        assert_eq!(decision.review_interval_days.0, 90);
        assert_eq!(decision.confidence_pct.0, 0);

        let fake_panel = FakeTransport::ok_json(r#"{"personas":[{"id":"p-1"}]}"#);
        let panel = block_on_ready(api_war_room_suggest_panel(
            test_config(),
            fake_panel,
            SuggestWarRoomPanelRequest {
                title: "T".to_string(),
                prompt: "P".to_string(),
                ..Default::default()
            },
        ))
        .expect("suggest panel");
        assert_eq!(panel.source, "heuristic");
    }

    #[test]
    fn war_room_request_bodies_omit_nil_optionals() {
        let fake = FakeTransport::ok_json(r#"{"session":{"id":"wr-1"}}"#);
        block_on_ready(api_war_room_create_session(
            test_config(),
            fake.clone(),
            CreateWarRoomSessionRequest {
                title: "T".to_string(),
                prompt: "P".to_string(),
                persona_ids: vec!["p-1".to_string()],
                auto_run: Some(true),
                ..Default::default()
            },
        ))
        .expect("create session");
        let body: serde_json::Value =
            serde_json::from_slice(&fake.last_request().body.expect("body")).expect("json");
        assert_eq!(
            body,
            serde_json::json!({"title":"T","prompt":"P","persona_ids":["p-1"],"auto_run":true})
        );
    }

    #[test]
    fn eval_records_decode_missing_keys_to_swift_fallbacks() {
        let fake = FakeTransport::ok_json(
            r#"{"run":{"id":"run-1"},"case_results":[{"id":"cr-1","assertion_results":[{"kind":"contains"}]}]}"#,
        );
        let detail = block_on_ready(api_evals_get_run(test_config(), fake, "run-1".to_string()))
            .expect("get run");
        assert_eq!(detail.case_results[0].assertion_results[0].weight, 1.0);

        let fake_cmp = FakeTransport::ok_json(
            r#"{"baseline_run":{"id":"r1"},"candidate_run":{"id":"r2"},"cases":[{"case_id":"c-1"}]}"#,
        );
        let cmp = block_on_ready(api_evals_compare_runs(
            test_config(),
            fake_cmp,
            "r1".to_string(),
            "r2".to_string(),
        ))
        .expect("compare runs");
        assert_eq!(cmp.cases[0].status, "unchanged");
    }
}
