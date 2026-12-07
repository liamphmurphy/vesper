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

/// Parses a workspace menu item id (`"ws:<id>"`), returning `None` if unrelated or empty.
#[uniffi::export]
pub fn sh_nav_http_parse_workspace_item_id(raw: String) -> Option<String> {
    let id = raw.strip_prefix("ws:")?;
    if id.is_empty() {
        None
    } else {
        Some(id.to_string())
    }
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
mod tests {
    use super::*;

    #[test]
    fn http_client_ids() {
        assert_eq!(sh_nav_http_workspace_item_id("w1".into()), "ws:w1");
        assert_eq!(
            sh_nav_http_parse_workspace_item_id("ws:w1".into()),
            Some("w1".into())
        );
        assert_eq!(sh_nav_http_parse_workspace_item_id("ws:".into()), None);
        assert_eq!(sh_nav_http_environment_item_id(None), "env:");
        assert_eq!(
            sh_nav_http_parse_environment_item_id("env:".into()),
            ShNavHttpEnvParseResult::ClearEnvironment
        );
        assert_eq!(
            sh_nav_http_parse_environment_item_id("env:prod".into()),
            ShNavHttpEnvParseResult::Environment { id: "prod".into() }
        );
        assert_eq!(
            sh_nav_http_parse_environment_item_id("other".into()),
            ShNavHttpEnvParseResult::NotAnEnvItem
        );
    }
}
