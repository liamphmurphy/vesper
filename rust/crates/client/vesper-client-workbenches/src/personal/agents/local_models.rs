//! Local Models provider defaults, labels, status tones, summary line, and API path helpers (`LocalModelsAPI.swift`).

use serde::Deserialize;

use super::util::percent_encode_path_segment;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSummaryInput {
    pub enabled: bool,
    #[serde(default)]
    pub last_status: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusSummaryInput {
    #[serde(default)]
    pub providers: Vec<ProviderSummaryInput>,
    #[serde(default)]
    pub model_count: usize,
    #[serde(default)]
    pub auto_fallback: bool,
    #[serde(default)]
    pub background_tasks_local: bool,
}

pub fn default_base_url(kind: &str) -> &'static str {
    match kind {
        "mlx" => "http://127.0.0.1:8080/v1",
        "openai_compat" => "http://127.0.0.1:1234/v1",
        "apple_foundation" => "http://127.0.0.1:11439/v1",
        _ => "http://127.0.0.1:11434/v1",
    }
}

pub fn kind_label(raw_kind: &str) -> String {
    match raw_kind {
        "ollama" => "Ollama".to_string(),
        "mlx" => "MLX Server".to_string(),
        "openai_compat" => "OpenAI-Compatible".to_string(),
        "apple_foundation" => "Apple Foundation Models".to_string(),
        "" => "Local".to_string(),
        other => other.to_string(),
    }
}

pub fn status_tone(last_status: &str) -> &'static str {
    match last_status.to_lowercase().as_str() {
        "ok" => "done",
        "error" => "blocked",
        _ => "muted",
    }
}

pub fn summary_line(input: &StatusSummaryInput) -> String {
    if input.providers.is_empty() {
        return "No local model providers configured.".to_string();
    }
    let total = input.providers.len();
    let enabled_count = input.providers.iter().filter(|p| p.enabled).count();
    let healthy_count = input
        .providers
        .iter()
        .filter(|p| p.enabled && p.last_status.eq_ignore_ascii_case("ok"))
        .count();

    let mut parts = Vec::new();
    let provider_word = if total == 1 { "provider" } else { "providers" };
    parts.push(format!(
        "{enabled_count} of {total} {provider_word} enabled"
    ));
    if healthy_count > 0 {
        parts.push(format!("{healthy_count} healthy"));
    } else if enabled_count > 0 {
        parts.push("none verified".to_string());
    }
    let model_word = if input.model_count == 1 {
        "model"
    } else {
        "models"
    };
    parts.push(format!("{} {model_word} available", input.model_count));
    if input.auto_fallback {
        parts.push("offline auto-fallback on".to_string());
    }
    if input.background_tasks_local {
        parts.push("local background tasks on".to_string());
    }
    parts.join(" • ")
}

pub fn api_route_path(route: &str, id: Option<&str>) -> Result<String, String> {
    let escaped = percent_encode_path_segment(id.unwrap_or_default());
    match route {
        "providers" => Ok("/local-models/providers".to_string()),
        "provider" => Ok(format!("/local-models/providers/{escaped}")),
        "probe_provider" => Ok(format!("/local-models/providers/{escaped}/probe")),
        "status" => Ok("/local-models/status".to_string()),
        "privacy_locks" => Ok("/local-models/privacy-locks".to_string()),
        "space_local_only" => Ok(format!("/spaces/{escaped}/local-only")),
        "persona_local_only" => Ok(format!("/personas/{escaped}/local-only")),
        "chat_local_only" => Ok(format!("/chats/{escaped}/local-only")),
        other => Err(format!("unknown local_models route: {other}")),
    }
}

#[derive(Deserialize)]
struct KindReq {
    kind: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StatusReq {
    last_status: String,
}

#[derive(Deserialize)]
struct RouteReq {
    route: String,
    #[serde(default)]
    id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PeLlmProviderSummaryInput {
    pub enabled: bool,
    pub last_status: String,
}

#[uniffi::export]
pub fn pe_llm_route_path(route: String, id: Option<String>) -> Option<String> {
    api_route_path(&route, id.as_deref()).ok()
}

#[uniffi::export]
pub fn pe_llm_default_base_url(kind: String) -> String {
    default_base_url(&kind).to_string()
}

#[uniffi::export]
pub fn pe_llm_kind_label(raw_kind: String) -> String {
    kind_label(&raw_kind)
}

#[uniffi::export]
pub fn pe_llm_status_tone(last_status: String) -> String {
    status_tone(&last_status).to_string()
}

#[uniffi::export]
pub fn pe_llm_summary_line(
    providers: Vec<PeLlmProviderSummaryInput>,
    model_count: i64,
    auto_fallback: bool,
    background_tasks_local: bool,
) -> String {
    let input = StatusSummaryInput {
        providers: providers
            .into_iter()
            .map(|p| ProviderSummaryInput {
                enabled: p.enabled,
                last_status: p.last_status,
            })
            .collect(),
        model_count: model_count.max(0) as usize,
        auto_fallback,
        background_tasks_local,
    };
    summary_line(&input)
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "local_models.default_base_url" => {
            let req: KindReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({ "url": default_base_url(&req.kind) }))
                .map_err(|e| e.to_string())
        }
        "local_models.kind_label" => {
            let req: KindReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({ "label": kind_label(&req.kind) }))
                .map_err(|e| e.to_string())
        }
        "local_models.status_tone" => {
            let req: StatusReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({
                "tone": status_tone(&req.last_status)
            }))
            .map_err(|e| e.to_string())
        }
        "local_models.summary_line" => {
            let req: StatusSummaryInput =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({ "summary": summary_line(&req) }))
                .map_err(|e| e.to_string())
        }
        "local_models.route_path" => {
            let req: RouteReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let path = api_route_path(&req.route, req.id.as_deref())?;
            serde_json::to_string(&serde_json::json!({ "path": path })).map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown local_models op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_labels_tones_and_summary() {
        assert_eq!(default_base_url("ollama"), "http://127.0.0.1:11434/v1");
        assert_eq!(default_base_url("mlx"), "http://127.0.0.1:8080/v1");
        assert_eq!(
            default_base_url("openai_compat"),
            "http://127.0.0.1:1234/v1"
        );
        assert_eq!(
            default_base_url("apple_foundation"),
            "http://127.0.0.1:11439/v1"
        );

        assert_eq!(kind_label("ollama"), "Ollama");
        assert_eq!(kind_label("mlx"), "MLX Server");
        assert_eq!(kind_label("openai_compat"), "OpenAI-Compatible");
        assert_eq!(kind_label("apple_foundation"), "Apple Foundation Models");
        assert_eq!(kind_label("custom_runtime"), "custom_runtime");
        assert_eq!(kind_label(""), "Local");

        assert_eq!(status_tone("ok"), "done");
        assert_eq!(status_tone("ERROR"), "blocked");
        assert_eq!(status_tone(""), "muted");

        let empty = StatusSummaryInput {
            providers: vec![],
            model_count: 0,
            auto_fallback: false,
            background_tasks_local: false,
        };
        assert_eq!(summary_line(&empty), "No local model providers configured.");

        let populated = StatusSummaryInput {
            providers: vec![
                ProviderSummaryInput {
                    enabled: true,
                    last_status: "ok".to_string(),
                },
                ProviderSummaryInput {
                    enabled: false,
                    last_status: String::new(),
                },
            ],
            model_count: 1,
            auto_fallback: true,
            background_tasks_local: true,
        };
        let line = summary_line(&populated);
        assert!(line.contains("1 of 2 providers enabled"));
        assert!(line.contains("1 healthy"));
        assert!(line.contains("1 model available"));
        assert!(line.contains("offline auto-fallback on"));
        assert!(line.contains("local background tasks on"));

        assert_eq!(
            api_route_path("provider", Some("prov/1")).unwrap(),
            "/local-models/providers/prov%2F1"
        );
    }
}
