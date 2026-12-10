//! Dusk design token snapshot (`tokens.generated.json`) used by Inspect's
//! Tailwind token emitter (`inspect.rs`) and design token sync.

use std::collections::HashMap;
use std::sync::OnceLock;

use serde::Deserialize;

const TOKENS_GENERATED_JSON: &str =
    include_str!("../../vesper-knowledge/assets/tokens.generated.json");

#[derive(Debug, Clone, Deserialize)]
pub struct TokenSnapshot {
    pub source: String,
    pub hash: String,
    #[serde(default)]
    pub tailwind: HashMap<String, String>,
}

/// Returns the embedded Dusk token snapshot (including Tailwind `@theme` mappings).
pub fn dusk() -> &'static TokenSnapshot {
    static SNAP: OnceLock<TokenSnapshot> = OnceLock::new();
    SNAP.get_or_init(|| {
        serde_json::from_str(TOKENS_GENERATED_JSON).unwrap_or(TokenSnapshot {
            source: "web/styles/tokens.css".to_string(),
            hash: String::new(),
            tailwind: HashMap::new(),
        })
    })
}

/// Returns the Tailwind token suffix for a Dusk token name, if mapped by `@theme`.
pub fn tailwind_name(token: &str) -> Option<&'static str> {
    dusk().tailwind.get(token).map(String::as_str)
}
