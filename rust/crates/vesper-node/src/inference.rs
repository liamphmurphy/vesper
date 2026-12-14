//! Discovery of local inference runtimes (Ollama, an OpenAI-compatible MLX
//! server) and their advertisement as mesh `inference:*` node capabilities.
//!
//! The format is the one `vesper-runner-base`'s `localmodel::locality` parses:
//! `inference:ollama:<model>`, `inference:mlx` and `inference:mlx:<model>`.
//! Discovery is best effort: every failure yields no capabilities and never
//! stops the node from connecting.

use std::sync::{Arc, RwLock};
use std::time::Duration;

use serde_json::Value;
use tokio_util::sync::CancellationToken;

/// Default Ollama base URL.
pub const DEFAULT_OLLAMA_URL: &str = "http://127.0.0.1:11434";
/// Default OpenAI-compatible MLX server base URL (`mlx_lm.server`).
pub const DEFAULT_MLX_URL: &str = "http://127.0.0.1:8080";
/// How often the advertised set is refreshed.
pub const INFERENCE_REFRESH_INTERVAL: Duration = Duration::from_secs(300);
/// Per-request timeout for runtime probes.
pub const INFERENCE_PROBE_TIMEOUT: Duration = Duration::from_millis(1500);
/// Capability prefix shared with the control plane.
pub const INFERENCE_CAPABILITY_PREFIX: &str = "inference:";
const MAX_MODELS_PER_RUNTIME: usize = 64;

/// Which runtimes to probe and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InferenceDiscoveryConfig {
    pub ollama_url: String,
    pub mlx_url: String,
}

impl Default for InferenceDiscoveryConfig {
    fn default() -> Self {
        Self {
            ollama_url: DEFAULT_OLLAMA_URL.to_owned(),
            mlx_url: DEFAULT_MLX_URL.to_owned(),
        }
    }
}

impl InferenceDiscoveryConfig {
    /// Builds a config from optional overrides (blank means default).
    #[must_use]
    pub fn with_overrides(ollama_url: Option<&str>, mlx_url: Option<&str>) -> Self {
        let pick = |v: Option<&str>, d: &str| {
            v.map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(d)
                .trim_end_matches('/')
                .to_owned()
        };
        Self {
            ollama_url: pick(ollama_url, DEFAULT_OLLAMA_URL),
            mlx_url: pick(mlx_url, DEFAULT_MLX_URL),
        }
    }
}

fn clean_model(raw: &str) -> Option<&str> {
    let m = raw.trim();
    (!m.is_empty() && !m.contains(char::is_whitespace) && m != "*").then_some(m)
}

/// Model names from an Ollama `GET /api/tags` body.
#[must_use]
pub fn parse_ollama_tags(body: &str) -> Vec<String> {
    let Ok(v) = serde_json::from_str::<Value>(body) else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    for m in v
        .get("models")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let name = m
            .get("name")
            .or_else(|| m.get("model"))
            .and_then(Value::as_str)
            .and_then(clean_model);
        if let Some(n) = name
            && !out.iter().any(|e| e == n)
        {
            out.push(n.to_owned());
        }
    }
    out.truncate(MAX_MODELS_PER_RUNTIME);
    out
}

/// Model ids from an OpenAI-compatible `GET /v1/models` body.
#[must_use]
pub fn parse_openai_models(body: &str) -> Vec<String> {
    let Ok(v) = serde_json::from_str::<Value>(body) else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    for m in v
        .get("data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(id) = m.get("id").and_then(Value::as_str).and_then(clean_model)
            && !out.iter().any(|e| e == id)
        {
            out.push(id.to_owned());
        }
    }
    out.truncate(MAX_MODELS_PER_RUNTIME);
    out
}

/// Capability tokens for an Ollama runtime that reported `models`.
#[must_use]
pub fn ollama_capabilities(models: &[String]) -> Vec<String> {
    if models.is_empty() {
        return Vec::new();
    }
    let mut caps = vec!["inference:ollama".to_owned()];
    caps.extend(models.iter().map(|m| format!("inference:ollama:{m}")));
    caps
}

/// Capability tokens for a reachable MLX server that reported `models`.
#[must_use]
pub fn mlx_capabilities(models: &[String]) -> Vec<String> {
    let mut caps = vec!["inference:mlx".to_owned()];
    caps.extend(models.iter().map(|m| format!("inference:mlx:{m}")));
    caps
}

async fn fetch_body(client: &reqwest::Client, url: &str) -> Option<String> {
    let resp = client.get(url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.text().await.ok()
}

/// Probes both runtimes and returns the `inference:*` capabilities found.
pub async fn discover_inference_capabilities(cfg: &InferenceDiscoveryConfig) -> Vec<String> {
    let Ok(client) = reqwest::Client::builder()
        .timeout(INFERENCE_PROBE_TIMEOUT)
        .connect_timeout(INFERENCE_PROBE_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
    else {
        return Vec::new();
    };
    let ollama_url = format!("{}/api/tags", cfg.ollama_url);
    let mlx_url = format!("{}/v1/models", cfg.mlx_url);
    let (ollama, mlx) = tokio::join!(
        fetch_body(&client, &ollama_url),
        fetch_body(&client, &mlx_url)
    );
    let mut caps = Vec::new();
    if let Some(body) = ollama {
        caps.extend(ollama_capabilities(&parse_ollama_tags(&body)));
    }
    if let Some(body) = mlx {
        caps.extend(mlx_capabilities(&parse_openai_models(&body)));
    }
    caps
}

/// Shared, periodically refreshed set of advertised `inference:*` capabilities.
#[derive(Debug, Clone)]
pub struct InferenceAdvertiser {
    cfg: InferenceDiscoveryConfig,
    current: Arc<RwLock<Vec<String>>>,
}

impl InferenceAdvertiser {
    #[must_use]
    pub fn new(cfg: InferenceDiscoveryConfig) -> Self {
        Self {
            cfg,
            current: Arc::new(RwLock::new(Vec::new())),
        }
    }

    /// The capabilities discovered by the latest refresh.
    #[must_use]
    pub fn snapshot(&self) -> Vec<String> {
        self.current.read().map(|g| g.clone()).unwrap_or_default()
    }

    /// Probes the runtimes once and stores the result.
    pub async fn refresh(&self) {
        let caps = discover_inference_capabilities(&self.cfg).await;
        if let Ok(mut g) = self.current.write() {
            if *g != caps {
                tracing::info!(capabilities = ?caps, "inference capabilities changed");
            }
            *g = caps;
        }
    }

    /// Refreshes every `interval` until `shutdown` is cancelled.
    pub async fn run_refresh_loop(&self, interval: Duration, shutdown: CancellationToken) {
        loop {
            tokio::select! {
                () = shutdown.cancelled() => return,
                () = tokio::time::sleep(interval) => self.refresh().await,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, routing::get};

    #[test]
    fn parses_ollama_and_openai_bodies() {
        let tags = r#"{"models":[{"name":"qwen2.5-coder:32b"},{"model":"llama3.3:70b"},{"name":"qwen2.5-coder:32b"},{"name":""}]}"#;
        assert_eq!(
            parse_ollama_tags(tags),
            vec!["qwen2.5-coder:32b", "llama3.3:70b"]
        );
        assert!(parse_ollama_tags("not json").is_empty());
        let oa = r#"{"data":[{"id":"mlx-community/Llama-3.3-70B-4bit"},{"id":"b"}]}"#;
        assert_eq!(
            parse_openai_models(oa),
            vec!["mlx-community/Llama-3.3-70B-4bit", "b"]
        );
    }

    #[test]
    fn capability_format() {
        assert_eq!(
            ollama_capabilities(&["phi4:14b".into()]),
            vec!["inference:ollama", "inference:ollama:phi4:14b"]
        );
        assert!(ollama_capabilities(&[]).is_empty());
        assert_eq!(mlx_capabilities(&[]), vec!["inference:mlx"]);
    }

    #[tokio::test]
    async fn discovers_from_mock_servers_and_survives_dead_ones() {
        let app = Router::new()
            .route(
                "/api/tags",
                get(|| async { r#"{"models":[{"name":"qwen2.5-coder:32b"}]}"# }),
            )
            .route("/v1/models", get(|| async { r#"{"data":[{"id":"m1"}]}"# }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let url = format!("http://{addr}");
        let cfg = InferenceDiscoveryConfig::with_overrides(Some(&url), Some(&url));
        let adv = InferenceAdvertiser::new(cfg);
        adv.refresh().await;
        let caps = adv.snapshot();
        assert!(caps.contains(&"inference:ollama:qwen2.5-coder:32b".to_owned()));
        assert!(caps.contains(&"inference:mlx".to_owned()));
        assert!(caps.contains(&"inference:mlx:m1".to_owned()));

        let dead = InferenceDiscoveryConfig::with_overrides(
            Some("http://127.0.0.1:1"),
            Some("http://127.0.0.1:1"),
        );
        assert!(discover_inference_capabilities(&dead).await.is_empty());
    }
}
