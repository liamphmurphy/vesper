//! Port of `server/internal/runs/webfetch.go`: the assistant's WebFetch
//! allowlist (ADR "Assistant web access"). It makes no network requests of
//! its own: it only reads what the person wrote and what the run's own
//! WebSearch results returned.

use serde::Deserialize;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::store::chat::{chat_user_mentions, run_web_search_events};

pub use crate::policy::search_result_links;

/// Go's `encoding/json` tolerates `null` for any field; so does this.
#[derive(Default, Deserialize)]
struct SearchPayload {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    is_error: Option<bool>,
    #[serde(default)]
    output: Option<String>,
    #[serde(default)]
    links: Option<Vec<Option<String>>>,
    #[serde(default)]
    input: Option<SearchInput>,
}

#[derive(Default, Deserialize)]
struct SearchInput {
    #[serde(default)]
    query: Option<String>,
}

/// The assistant's WebFetch allowlist: the exact URL must be one the person
/// wrote in the conversation, or a link in the Links array of one of the
/// run's own WebSearch results. Only that array counts. The result's header
/// echoes the query, and the run controls the query, so text there must
/// never whitelist a URL.
pub async fn web_fetch_allowed(
    conn: &mut PgConnection,
    run: Uuid,
    url: &str,
) -> Result<bool, sqlx::Error> {
    let url = url.trim();
    if url.is_empty() {
        return Ok(false);
    }
    // `EXISTS` always yields a row.
    if chat_user_mentions(&mut *conn, url, Some(run))
        .await?
        .unwrap_or(false)
    {
        return Ok(true);
    }
    run_web_search_returned_url(conn, run, url).await
}

/// Whether `url` appeared in the parsed Links array of one of the run's own
/// successful WebSearch results.
pub async fn run_web_search_returned_url(
    conn: &mut PgConnection,
    run: Uuid,
    url: &str,
) -> Result<bool, sqlx::Error> {
    let url = url.trim();
    if url.is_empty() {
        return Ok(false);
    }
    let rows = run_web_search_events(&mut *conn, run).await?;
    let mut queries: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for r in rows {
        let Ok(p) = serde_json::from_value::<SearchPayload>(r.payload) else {
            continue;
        };
        let id = p.id.unwrap_or_default();
        if id.is_empty() {
            continue;
        }
        if r.r#type == "tool_call" {
            // A repeated id can't swap the query.
            queries
                .entry(id)
                .or_insert_with(|| p.input.and_then(|i| i.query).unwrap_or_default());
            continue;
        }
        let Some(query) = queries.get(&id) else {
            continue;
        };
        if p.is_error.unwrap_or(false) {
            continue;
        }
        // Prefer links parsed from the full result before the 4,000-char
        // clip; fall back to parsing output for older run events without
        // links.
        let mut links: Vec<String> = p
            .links
            .unwrap_or_default()
            .into_iter()
            .map(Option::unwrap_or_default)
            .collect();
        if links.is_empty() {
            links = search_result_links(query, &p.output.unwrap_or_default());
        }
        if links.iter().any(|l| l == url) {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
#[path = "webfetch_tests.rs"]
mod tests;
