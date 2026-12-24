//! HTTP Client toolbar item ID encoding/decoding (`HttpClientNav.swift`).

/// Result of parsing an `"env:<id>"` menu item id.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShNavHttpEnvParseResult {
    NotAnEnvItem,
    ClearEnvironment,
    Environment { id: String },
}

/// Encodes a workspace menu item id (`"ws:<id>"`).
#[uniffi::export]
pub fn sh_nav_http_workspace_item_id(id: String) -> String {
    format!("ws:{id}")
}

/// Encodes an environment menu item id (`"env:"` or `"env:<id>"`).
#[uniffi::export]
pub fn sh_nav_http_environment_item_id(id: Option<String>) -> String {
    format!("env:{}", id.unwrap_or_default())
}

/// Parses an environment menu item id.
#[uniffi::export]
pub fn sh_nav_http_parse_environment_item_id(raw: String) -> ShNavHttpEnvParseResult {
    let Some(rest) = raw.strip_prefix("env:") else {
        return ShNavHttpEnvParseResult::NotAnEnvItem;
    };
    if rest.is_empty() {
        ShNavHttpEnvParseResult::ClearEnvironment
    } else {
        ShNavHttpEnvParseResult::Environment {
            id: rest.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {}
