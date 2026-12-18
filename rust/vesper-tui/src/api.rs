//! Re-exports the shared typed Vesper API client from `vesper-app-core`.
//!
//! Keeps `TuiApi` as a compatibility alias so `vesper-tui` and future Rust
//! desktop shells share a single wire DTO and endpoint implementation.

pub use vesper_app_core::api::{
    ChatMessageItem, ChatSummary, HARNESS_CHOICES, InboxItemSummary, KnowledgePageSummary,
    PersonaSummary, PushRequestSummary, RepositorySummary, SpaceSummary, VesperApi,
};

pub type TuiApi = VesperApi;

/// Only use the live-steer endpoint when the active adapter advertises it.
pub async fn send_mid_turn(
    api: &TuiApi,
    id: &str,
    harness: Option<&str>,
    mode: crate::app::SendMode,
    text: &str,
) -> Result<&'static str, String> {
    use crate::app::SendMode;
    use serde_json::Value;
    use vesper_transport::Method;
    let (route, receipt) = match mode {
        SendMode::Steer => {
            let models: Vec<Value> = api
                .http()
                .request_json(Method::GET, "/api/v1/chat-models", Option::<&()>::None, &[])
                .await
                .map_err(|e| e.to_string())?;
            if !models.iter().any(|g| {
                harness.is_some()
                    && g["harness"].as_str() == harness
                    && g["capabilities"]["steer"] == true
            }) {
                return Err("Live steering unavailable. Choose Queue or Interrupt.".into());
            }
            ("steer", "Steered current turn")
        }
        SendMode::Queue => ("followups", "Queued after this reply"),
        SendMode::Aside => ("asides", "Started a side thread"),
        _ => return Err("Select a turn action".into()),
    };
    api.http()
        .request_bytes(
            Method::POST,
            &format!("/api/v1/chats/{id}/{route}"),
            Some(&serde_json::json!({"body":text})),
            &[],
        )
        .await
        .map_err(|e| e.to_string())?;
    Ok(receipt)
}
