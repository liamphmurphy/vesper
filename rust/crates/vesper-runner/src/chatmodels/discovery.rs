//! Listing a harness's models over its provider's API with an API key,
//! ported from `server/internal/chatmodels/discovery.go`. Credentials and
//! provider response bodies never leave this server: errors are fixed text.

use std::collections::HashSet;
use std::time::Duration;

use futures_util::StreamExt as _;
use serde::Deserialize;
use vesper_harness::agentdef::{HARNESS_ANTIGRAVITY, HARNESS_CLAUDE_CODE, HARNESS_CODEX};
use vesper_harness::gocompat::null_default;

use super::{DiscoverError, Model, fallback_efforts};

const CLIENT_TIMEOUT: Duration = Duration::from_secs(10);
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(15);
const BODY_LIMIT: usize = 4 << 20;

/// Asks the provider behind `harness` for its current models, with `key`
/// or, when empty, the provider key from the environment.
pub async fn discover(harness: &str, key: &str) -> Result<Vec<Model>, DiscoverError> {
    discover_with_env(harness, key, &|k| std::env::var(k).unwrap_or_default()).await
}

/// `discover` with the environment passed in, so tests needn't mutate the
/// process's.
pub(crate) async fn discover_with_env(
    harness: &str,
    key: &str,
    env: &(dyn Fn(&str) -> String + Sync),
) -> Result<Vec<Model>, DiscoverError> {
    let base = env("OPENAI_BASE_URL").trim_end_matches('/').to_string();
    let base = if base.is_empty() {
        "https://api.openai.com".to_string()
    } else {
        base
    };
    let mut key = key.to_string();
    let endpoint = match harness {
        HARNESS_CLAUDE_CODE => {
            let cbase = env("ANTHROPIC_BASE_URL").trim_end_matches('/').to_string();
            let cbase = if cbase.is_empty() {
                "https://api.anthropic.com".to_string()
            } else {
                cbase
            };
            if key.is_empty() {
                key = env("ANTHROPIC_API_KEY");
            }
            format!("{cbase}/v1/models?limit=1000")
        }
        HARNESS_CODEX => {
            if key.is_empty() {
                key = env("CODEX_API_KEY");
            }
            if key.is_empty() {
                key = env("OPENAI_API_KEY");
            }
            format!("{base}/v1/models")
        }
        HARNESS_ANTIGRAVITY => {
            return Err(DiscoverError::msg(
                "Antigravity lists models through `agy models`",
            ));
        }
        _ => return Err(DiscoverError::msg("unsupported harness")),
    };
    if key.is_empty() {
        return Err(DiscoverError::msg("missing provider credential"));
    }
    let client = reqwest::Client::builder()
        .timeout(CLIENT_TIMEOUT)
        .build()
        .map_err(|_| DiscoverError::msg("provider unavailable"))?;
    discover_http(&client, &endpoint, harness, &key).await
}

#[derive(Deserialize, Default)]
struct PageModel {
    #[serde(default, deserialize_with = "null_default")]
    id: String,
    #[serde(default, deserialize_with = "null_default")]
    display_name: String,
}

#[derive(Deserialize, Default)]
struct Page {
    #[serde(default, deserialize_with = "null_default")]
    data: Vec<PageModel>,
    #[serde(default, deserialize_with = "null_default")]
    has_more: bool,
    #[serde(default, deserialize_with = "null_default")]
    last_id: String,
}

/// Up to `BODY_LIMIT` bytes of the body, truncated like Go's `io.LimitReader`.
async fn read_limited(resp: reqwest::Response) -> Result<Vec<u8>, reqwest::Error> {
    let mut stream = resp.bytes_stream();
    let mut out = Vec::new();
    while out.len() < BODY_LIMIT {
        match stream.next().await {
            Some(chunk) => {
                let chunk = chunk?;
                let take = chunk.len().min(BODY_LIMIT - out.len());
                out.extend_from_slice(&chunk[..take]);
            }
            None => break,
        }
    }
    Ok(out)
}

/// The first JSON value in `body`, as Go's `json.Decoder.Decode` reads it
/// (trailing data is ignored).
fn decode_first(body: &[u8]) -> Option<Page> {
    serde_json::Deserializer::from_slice(body)
        .into_iter::<Option<Page>>()
        .next()?
        .ok()
        .map(Option::unwrap_or_default)
}

/// `endpoint` with `after_id` set, its query re-encoded sorted by key as Go's
/// `url.Values.Encode` does.
fn with_after_id(endpoint: &str, last_id: &str) -> Result<String, DiscoverError> {
    let mut u = url::Url::parse(endpoint).map_err(|e| DiscoverError::msg(e.to_string()))?;
    let mut pairs: Vec<(String, String)> = u
        .query_pairs()
        .filter(|(k, _)| k != "after_id")
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    pairs.push(("after_id".into(), last_id.into()));
    pairs.sort_by(|a, b| a.0.cmp(&b.0));
    let query = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs)
        .finish();
    u.set_query(Some(&query));
    Ok(u.into())
}

/// Pages through a provider's model list. Codex keeps only text reasoning
/// models; the result is sorted by ID with the first as default.
pub(crate) async fn discover_http(
    client: &reqwest::Client,
    endpoint: &str,
    harness: &str,
    key: &str,
) -> Result<Vec<Model>, DiscoverError> {
    tokio::time::timeout(
        DISCOVERY_TIMEOUT,
        discover_pages(client, endpoint, harness, key),
    )
    .await
    .unwrap_or(Err(DiscoverError::msg("provider unavailable")))
}

async fn discover_pages(
    client: &reqwest::Client,
    endpoint: &str,
    harness: &str,
    key: &str,
) -> Result<Vec<Model>, DiscoverError> {
    let mut endpoint = endpoint.to_string();
    let mut out: Vec<Model> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    loop {
        let req = client.get(&endpoint);
        let req = if harness == HARNESS_CLAUDE_CODE {
            req.header("x-api-key", key)
                .header("anthropic-version", "2023-06-01")
        } else {
            req.header("Authorization", format!("Bearer {key}"))
        };
        let res = req
            .send()
            .await
            .map_err(|_| DiscoverError::msg("provider unavailable"))?;
        let status = res.status().as_u16();
        let page = read_limited(res)
            .await
            .ok()
            .and_then(|body| decode_first(&body));
        let page = match page {
            Some(p) if status == 200 => p,
            _ => {
                return Err(DiscoverError::msg(format!(
                    "provider model discovery failed ({status})"
                )));
            }
        };
        let mut added = 0;
        for m in page.data {
            if m.id.is_empty() || !seen.insert(m.id.clone()) {
                continue;
            }
            added += 1;
            if harness == HARNESS_CODEX && !codex_text_model(&m.id) {
                continue;
            }
            let label = if m.display_name.is_empty() {
                m.id.clone()
            } else {
                m.display_name
            };
            out.push(Model {
                id: m.id,
                label,
                efforts: fallback_efforts(harness),
                ..Model::default()
            });
        }
        if !page.has_more {
            break;
        }
        if added == 0 || page.last_id.is_empty() {
            return Err(DiscoverError::msg("invalid model pagination"));
        }
        endpoint = with_after_id(&endpoint, &page.last_id)?;
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    if let Some(first) = out.first_mut() {
        first.default = true;
    }
    Ok(out)
}

/// Codex needs a text reasoning model: media, embedding and realtime
/// endpoints are left out.
fn codex_text_model(id: &str) -> bool {
    let reasoning = ["gpt-", "o1", "o3", "o4"].iter().any(|p| id.starts_with(p));
    reasoning
        && !["audio", "realtime", "image", "transcribe"]
            .iter()
            .any(|s| id.contains(s))
}
