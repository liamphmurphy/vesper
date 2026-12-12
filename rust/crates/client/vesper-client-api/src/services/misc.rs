//! Rust domain API services for DoctorAndPolish, FolderSync, MessagingBridge, and TurnCheckpoints.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::transport::{ApiHttpTransport, ApiSessionConfig, ApiTransportClient, ApiTransportError};

const DEFAULT_TIMEOUT_SECS: f64 = 15.0;

fn percent_encode_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        let unreserved = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~');
        if unreserved {
            out.push(byte as char);
        } else {
            out.push('%');
            let hi = (byte >> 4) & 0x0F;
            let lo = byte & 0x0F;
            out.push(hex_upper(hi));
            out.push(hex_upper(lo));
        }
    }
    out
}

fn hex_upper(nibble: u8) -> char {
    match nibble {
        0..=9 => (b'0' + nibble) as char,
        10..=15 => (b'A' + (nibble - 10)) as char,
        _ => '0',
    }
}

fn default_runtime() -> String {
    "runtime".to_string()
}

fn default_ok() -> String {
    "ok".to_string()
}

fn default_bidirectional() -> String {
    "bidirectional".to_string()
}

fn default_keep_both() -> String {
    "keep_both".to_string()
}

fn default_true() -> bool {
    true
}

// MARK: - Doctor & Polish

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiDoctorCheck {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default = "default_runtime")]
    pub category: String,
    #[serde(default = "default_ok")]
    pub status: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub repair_action: Option<String>,
    #[serde(default)]
    pub repair_label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiDoctorReport {
    #[serde(default = "default_ok")]
    pub overall: String,
    #[serde(default)]
    pub checked_at: String,
    #[serde(default)]
    pub host_os: String,
    #[serde(default)]
    pub go_version: String,
    #[serde(default)]
    pub checks: Vec<ApiDoctorCheck>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiDoctorRepairResponse {
    pub message: String,
    pub report: ApiDoctorReport,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiHeartbeatSignal {
    pub source: String,
    pub title: String,
    pub detail: String,
    pub urgency: i64,
    pub count: i64,
    #[serde(default)]
    pub action_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiHeartbeatConfig {
    pub enabled: bool,
    pub interval_minutes: i64,
    pub urgency_threshold: i64,
    pub include_needs_you: bool,
    pub include_mail: bool,
    pub include_pr_checks: bool,
    pub include_fsrs: bool,
    pub include_calendar: bool,
    pub notify_bridge: bool,
    pub quiet_hours_enabled: bool,
    pub quiet_hours_start: String,
    pub quiet_hours_end: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiHeartbeatDigest {
    pub id: String,
    pub urgency_score: i64,
    pub threshold: i64,
    pub interrupted: bool,
    pub summary: String,
    #[serde(default)]
    pub signals: Vec<ApiHeartbeatSignal>,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiHeartbeatDigestsResponse {
    #[serde(default)]
    pub digests: Vec<ApiHeartbeatDigest>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiCapabilityProfile {
    pub id: String,
    pub name: String,
    pub summary: String,
    pub rank: i64,
    pub ticket_edits: String,
    pub page_control: String,
    pub allow_shell: bool,
    pub allow_external_writes: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiCapabilityProfileAssignment {
    pub target_type: String,
    pub target_id: String,
    pub target_name: String,
    pub profile: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiCapabilityProfilesResponse {
    #[serde(default)]
    pub profiles: Vec<ApiCapabilityProfile>,
    #[serde(default)]
    pub assignments: Vec<ApiCapabilityProfileAssignment>,
}

#[derive(Serialize)]
struct DoctorRepairBody {
    action: String,
}

#[derive(Serialize)]
struct CapabilityProfileAssignBody {
    target_type: String,
    target_id: String,
    profile: String,
}

/// `GET /api/v1/doctor`
#[uniffi::export]
pub async fn api_doctor_report(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
) -> Result<ApiDoctorReport, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .get_json("/api/v1/doctor", DEFAULT_TIMEOUT_SECS)
        .await
}

/// `POST /api/v1/doctor/repair`
#[uniffi::export]
pub async fn api_doctor_repair(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    action: String,
) -> Result<ApiDoctorRepairResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let body = DoctorRepairBody { action };
    client
        .send_json(
            "POST",
            "/api/v1/doctor/repair",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

/// `GET /api/v1/heartbeat/config`
#[uniffi::export]
pub async fn api_heartbeat_get_config(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
) -> Result<ApiHeartbeatConfig, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .get_json("/api/v1/heartbeat/config", DEFAULT_TIMEOUT_SECS)
        .await
}

/// `PUT /api/v1/heartbeat/config`
#[uniffi::export]
pub async fn api_heartbeat_update_config(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    body: ApiHeartbeatConfig,
) -> Result<ApiHeartbeatConfig, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .send_json(
            "PUT",
            "/api/v1/heartbeat/config",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

/// `POST /api/v1/heartbeat/run`
#[uniffi::export]
pub async fn api_heartbeat_run_check(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
) -> Result<ApiHeartbeatDigest, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .send_json::<(), _>("POST", "/api/v1/heartbeat/run", None, DEFAULT_TIMEOUT_SECS)
        .await
}

/// `GET /api/v1/heartbeat/digests?limit={limit}`
#[uniffi::export]
pub async fn api_heartbeat_list_digests(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    limit: i64,
) -> Result<ApiHeartbeatDigestsResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!("/api/v1/heartbeat/digests?limit={limit}");
    client.get_json(&path, DEFAULT_TIMEOUT_SECS).await
}

/// `GET /api/v1/capability-profiles`
#[uniffi::export]
pub async fn api_capability_profiles_list(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
) -> Result<ApiCapabilityProfilesResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .get_json("/api/v1/capability-profiles", DEFAULT_TIMEOUT_SECS)
        .await
}

/// `PUT /api/v1/capability-profiles/assign`
#[uniffi::export]
pub async fn api_capability_profiles_assign(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    target_type: String,
    target_id: String,
    profile: String,
) -> Result<(), ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let body = CapabilityProfileAssignBody {
        target_type,
        target_id,
        profile,
    };
    client
        .send_empty(
            "PUT",
            "/api/v1/capability-profiles/assign",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

// MARK: - Folder Sync

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnowledgeFolderSync {
    pub id: String,
    #[serde(default)]
    pub local_path: String,
    #[serde(default)]
    pub knowledge_prefix: String,
    #[serde(default = "default_bidirectional")]
    pub direction: String,
    #[serde(default = "default_keep_both")]
    pub conflict_policy: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub files_synced: i64,
    #[serde(default)]
    pub open_conflicts: i64,
    #[serde(default)]
    pub last_synced_at: Option<String>,
    #[serde(default)]
    pub last_error: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnowledgeFolderSyncsResponse {
    #[serde(default)]
    pub syncs: Vec<ApiKnowledgeFolderSync>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiFolderSyncReport {
    #[serde(default)]
    pub sync_id: String,
    #[serde(default)]
    pub pulled: i64,
    #[serde(default)]
    pub pushed: i64,
    #[serde(default)]
    pub conflicts: i64,
    #[serde(default)]
    pub unchanged: i64,
    #[serde(default)]
    pub skipped: i64,
    #[serde(default)]
    pub total: i64,
    #[serde(default)]
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiFolderSyncMutationResponse {
    pub sync: ApiKnowledgeFolderSync,
    #[serde(default)]
    pub report: Option<ApiFolderSyncReport>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiCreateFolderSyncBody {
    pub local_path: String,
    pub knowledge_prefix: String,
    pub direction: String,
    pub conflict_policy: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiUpdateFolderSyncBody {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub knowledge_prefix: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub direction: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conflict_policy: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiFolderSyncConflict {
    pub id: String,
    pub sync_id: String,
    pub rel_path: String,
    pub conflict_path: String,
    #[serde(default)]
    pub page_id: Option<String>,
    pub disk_hash: String,
    pub vesper_hash: String,
    pub status: String,
    pub created_at: String,
    #[serde(default)]
    pub resolved_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiFolderSyncConflictsResponse {
    #[serde(default)]
    pub conflicts: Vec<ApiFolderSyncConflict>,
}

#[derive(Serialize)]
struct ResolveFolderSyncConflictBody {
    resolution: String,
}

/// `GET /api/v1/knowledge/folder-syncs`
#[uniffi::export]
pub async fn api_folder_sync_list(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
) -> Result<ApiKnowledgeFolderSyncsResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .get_json("/api/v1/knowledge/folder-syncs", DEFAULT_TIMEOUT_SECS)
        .await
}

/// `POST /api/v1/knowledge/folder-syncs`
#[uniffi::export]
pub async fn api_folder_sync_create(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    body: ApiCreateFolderSyncBody,
) -> Result<ApiFolderSyncMutationResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .send_json(
            "POST",
            "/api/v1/knowledge/folder-syncs",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

/// `PATCH /api/v1/knowledge/folder-syncs/{id}`
#[uniffi::export]
pub async fn api_folder_sync_update(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    body: ApiUpdateFolderSyncBody,
) -> Result<ApiKnowledgeFolderSync, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/knowledge/folder-syncs/{}",
        percent_encode_component(&id)
    );
    client
        .send_json("PATCH", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

/// `DELETE /api/v1/knowledge/folder-syncs/{id}`
#[uniffi::export]
pub async fn api_folder_sync_delete(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<(), ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/knowledge/folder-syncs/{}",
        percent_encode_component(&id)
    );
    client
        .send_empty::<()>("DELETE", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

/// `POST /api/v1/knowledge/folder-syncs/{id}/sync`
#[uniffi::export]
pub async fn api_folder_sync_now(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<ApiFolderSyncMutationResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/knowledge/folder-syncs/{}/sync",
        percent_encode_component(&id)
    );
    client
        .send_json::<(), _>("POST", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

/// `GET /api/v1/knowledge/folder-syncs/{id}/conflicts[?status=...]`
#[uniffi::export]
pub async fn api_folder_sync_conflicts(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    sync_id: String,
    status: Option<String>,
) -> Result<ApiFolderSyncConflictsResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let base = format!(
        "/api/v1/knowledge/folder-syncs/{}/conflicts",
        percent_encode_component(&sync_id)
    );
    let path = match status {
        Some(s) if !s.is_empty() => format!("{base}?status={}", percent_encode_component(&s)),
        _ => base,
    };
    client.get_json(&path, DEFAULT_TIMEOUT_SECS).await
}

/// `POST /api/v1/knowledge/folder-syncs/conflicts/{conflict_id}/resolve`
#[uniffi::export]
pub async fn api_folder_sync_resolve_conflict(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    conflict_id: String,
    resolution: String,
) -> Result<ApiFolderSyncConflict, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/knowledge/folder-syncs/conflicts/{}/resolve",
        percent_encode_component(&conflict_id)
    );
    let body = ResolveFolderSyncConflictBody { resolution };
    client
        .send_json("POST", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

// MARK: - Messaging Bridge

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiMessagingBridgeConfig {
    #[serde(default)]
    pub workspace_id: Option<String>,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub transport: String,
    #[serde(default)]
    pub allowlisted_senders: Vec<String>,
    #[serde(default)]
    pub default_space_id: Option<String>,
    #[serde(default = "default_true")]
    pub quiet_hours_enabled: bool,
    #[serde(default)]
    pub quiet_hours_start: String,
    #[serde(default)]
    pub quiet_hours_end: String,
    #[serde(default)]
    pub coalesce_window_sec: i64,
    #[serde(default = "default_true")]
    pub high_risk_confirm: bool,
    #[serde(default)]
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiMessagingBridgeTransportHealth {
    pub name: String,
    pub available: bool,
    pub status: String,
    #[serde(default)]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiMessagingBridgeConfigResponse {
    pub config: ApiMessagingBridgeConfig,
    #[serde(default)]
    pub transports: Vec<ApiMessagingBridgeTransportHealth>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiMessagingBridgeTestResponse {
    pub sent: bool,
    #[serde(default)]
    pub external_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiMessagingBridgeTriageItem {
    pub id: String,
    pub code: String,
    pub item_kind: String,
    pub item_id: String,
    pub title: String,
    pub high_risk: bool,
    pub pending_confirm: bool,
    #[serde(default)]
    pub snoozed_until: Option<String>,
    pub created_at: String,
}

#[derive(Deserialize)]
struct MessagingBridgeTriageListResponse {
    #[serde(default)]
    items: Vec<ApiMessagingBridgeTriageItem>,
}

/// `GET /api/v1/messaging-bridge/config`
#[uniffi::export]
pub async fn api_messaging_bridge_get_config(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
) -> Result<ApiMessagingBridgeConfigResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .get_json("/api/v1/messaging-bridge/config", DEFAULT_TIMEOUT_SECS)
        .await
}

/// `PUT /api/v1/messaging-bridge/config`
#[uniffi::export]
pub async fn api_messaging_bridge_update_config(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    body: ApiMessagingBridgeConfig,
) -> Result<ApiMessagingBridgeConfigResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .send_json(
            "PUT",
            "/api/v1/messaging-bridge/config",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

/// `POST /api/v1/messaging-bridge/test`
#[uniffi::export]
pub async fn api_messaging_bridge_send_test_alert(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
) -> Result<ApiMessagingBridgeTestResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .send_json::<(), _>(
            "POST",
            "/api/v1/messaging-bridge/test",
            None,
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

/// `GET /api/v1/messaging-bridge/triage`
#[uniffi::export]
pub async fn api_messaging_bridge_list_triage(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
) -> Result<Vec<ApiMessagingBridgeTriageItem>, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let resp: MessagingBridgeTriageListResponse = client
        .get_json("/api/v1/messaging-bridge/triage", DEFAULT_TIMEOUT_SECS)
        .await?;
    Ok(resp.items)
}

// MARK: - Turn Checkpoints

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiTurnCheckpoint {
    pub id: String,
    pub workspace_id: String,
    pub chat_id: String,
    pub turn_index: i64,
    pub kind: String,
    pub workspace_path: String,
    #[serde(default)]
    pub git_tree_sha: Option<String>,
    #[serde(default)]
    pub snapshot_path: Option<String>,
    pub snapshot_bytes: i64,
    #[serde(default)]
    pub fallback_reason: Option<String>,
    #[serde(default)]
    pub knowledge_page_ids: Vec<String>,
    #[serde(default)]
    pub knowledge_version_ids: Vec<String>,
    pub created_at: String,
    #[serde(default)]
    pub rolled_back_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiRollbackFileChange {
    pub path: String,
    pub status: String,
    pub conflicted: bool,
    pub default_selected: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiRollbackPreview {
    pub checkpoint: ApiTurnCheckpoint,
    #[serde(default)]
    pub files: Vec<ApiRollbackFileChange>,
    #[serde(default)]
    pub patch: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiRollbackExecuteResponse {
    pub rolled_back: bool,
    pub checkpoint_id: String,
}

#[derive(Deserialize)]
struct TurnCheckpointListResponse {
    #[serde(default)]
    checkpoints: Vec<ApiTurnCheckpoint>,
}

#[derive(Serialize)]
struct RollbackExecuteBody {
    selected_files: Vec<String>,
}

/// `GET /api/v1/chats/{chat_id}/checkpoints`
#[uniffi::export]
pub async fn api_turn_checkpoints_list(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    chat_id: String,
) -> Result<Vec<ApiTurnCheckpoint>, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/chats/{}/checkpoints",
        percent_encode_component(&chat_id)
    );
    let resp: TurnCheckpointListResponse = client.get_json(&path, DEFAULT_TIMEOUT_SECS).await?;
    Ok(resp.checkpoints)
}

/// `GET /api/v1/checkpoints/{id}/preview`
#[uniffi::export]
pub async fn api_turn_checkpoints_preview(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<ApiRollbackPreview, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/checkpoints/{}/preview",
        percent_encode_component(&id)
    );
    client.get_json(&path, DEFAULT_TIMEOUT_SECS).await
}

/// `POST /api/v1/checkpoints/{id}/rollback`
#[uniffi::export]
pub async fn api_turn_checkpoints_execute_rollback(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    selected_files: Vec<String>,
) -> Result<ApiRollbackExecuteResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/checkpoints/{}/rollback",
        percent_encode_component(&id)
    );
    let body = RollbackExecuteBody { selected_files };
    client
        .send_json("POST", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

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
        fn new(status_code: u16, body: &[u8]) -> Arc<Self> {
            Arc::new(Self {
                last_request: Mutex::new(None),
                response: ApiHttpResponse {
                    status_code,
                    body: body.to_vec(),
                },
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
            Ok(self.response.clone())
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
    fn doctor_report_and_repair() {
        let fake = FakeTransport::new(
            200,
            br#"{"overall":"ok","checked_at":"2026-01-01T00:00:00Z","host_os":"macos","go_version":"1.24","checks":[{"id":"db","name":"DB"}]}"#,
        );
        let report = block_ready(api_doctor_report(test_config(), fake.clone())).expect("ok");
        assert_eq!(report.overall, "ok");
        assert_eq!(report.checks.len(), 1);
        assert_eq!(report.checks[0].category, "runtime");
        assert_eq!(fake.captured().url, "http://127.0.0.1:8080/api/v1/doctor");

        let fake_repair = FakeTransport::new(
            200,
            br#"{"message":"repaired","report":{"overall":"ok","checks":[]}}"#,
        );
        let res = block_ready(api_doctor_repair(
            test_config(),
            fake_repair.clone(),
            "restart".to_string(),
        ))
        .expect("ok");
        assert_eq!(res.message, "repaired");
        let req = fake_repair.captured();
        assert_eq!(req.method, "POST");
        assert_eq!(req.url, "http://127.0.0.1:8080/api/v1/doctor/repair");
        assert_eq!(
            String::from_utf8(req.body.expect("body")).expect("utf8"),
            r#"{"action":"restart"}"#
        );
    }

    #[test]
    fn heartbeat_list_digests_and_run_check() {
        let fake = FakeTransport::new(200, br#"{"digests":[]}"#);
        let res =
            block_ready(api_heartbeat_list_digests(test_config(), fake.clone(), 25)).expect("ok");
        assert!(res.digests.is_empty());
        assert_eq!(
            fake.captured().url,
            "http://127.0.0.1:8080/api/v1/heartbeat/digests?limit=25"
        );

        let fake_run = FakeTransport::new(
            200,
            br#"{"id":"d1","urgency_score":5,"threshold":3,"interrupted":true,"summary":"hi","signals":[],"created_at":"2026-01-01"}"#,
        );
        let digest =
            block_ready(api_heartbeat_run_check(test_config(), fake_run.clone())).expect("ok");
        assert_eq!(digest.id, "d1");
        assert_eq!(fake_run.captured().method, "POST");
    }

    #[test]
    fn capability_profiles_list_and_assign() {
        let fake = FakeTransport::new(200, br#"{"profiles":[],"assignments":[]}"#);
        let res =
            block_ready(api_capability_profiles_list(test_config(), fake.clone())).expect("ok");
        assert!(res.profiles.is_empty());
        assert_eq!(
            fake.captured().url,
            "http://127.0.0.1:8080/api/v1/capability-profiles"
        );

        let fake_assign = FakeTransport::new(204, b"");
        block_ready(api_capability_profiles_assign(
            test_config(),
            fake_assign.clone(),
            "space".to_string(),
            "s1".to_string(),
            "readonly".to_string(),
        ))
        .expect("ok");
        let req = fake_assign.captured();
        assert_eq!(req.method, "PUT");
        assert_eq!(
            req.url,
            "http://127.0.0.1:8080/api/v1/capability-profiles/assign"
        );
    }
}
