//! Rust domain API services for DoctorAndPolish, FolderSync, MessagingBridge, and TurnCheckpoints.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::transport::{ApiHttpTransport, ApiSessionConfig, ApiTransportClient, ApiTransportError};

const DEFAULT_TIMEOUT_SECS: f64 = 15.0;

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

// MARK: - Messaging Bridge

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

#[cfg(test)]
mod tests {}
