//! Shared DTOs and configuration validation for Browser Adblock.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AdBlockCategory {
    Ads,
    Trackers,
    Annoyances,
    Scriptlets,
}

impl AdBlockCategory {
    pub const ALL: [AdBlockCategory; 4] = [
        AdBlockCategory::Ads,
        AdBlockCategory::Trackers,
        AdBlockCategory::Annoyances,
        AdBlockCategory::Scriptlets,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            AdBlockCategory::Ads => "ads",
            AdBlockCategory::Trackers => "trackers",
            AdBlockCategory::Annoyances => "annoyances",
            AdBlockCategory::Scriptlets => "scriptlets",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChunkKind {
    Network,
    Cosmetic,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompiledRuleChunk {
    pub id: String,
    pub category: AdBlockCategory,
    pub kind: ChunkKind,
    pub rule_count: usize,
    pub json: String,
    pub content_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptletRule {
    pub name: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub include_domains: Vec<String>,
    #[serde(default)]
    pub exclude_domains: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtendedCssRule {
    pub selector: String,
    #[serde(default)]
    pub include_domains: Vec<String>,
    #[serde(default)]
    pub exclude_domains: Vec<String>,
    #[serde(default)]
    pub remove_node: bool,
    #[serde(rename = "styleCSS", default, skip_serializing_if = "Option::is_none")]
    pub style_css: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InjectedStyleRule {
    pub selector: String,
    pub css_body: String,
    #[serde(default)]
    pub include_domains: Vec<String>,
    #[serde(default)]
    pub exclude_domains: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdvancedBlockingBundle {
    #[serde(default)]
    pub scriptlets: Vec<ScriptletRule>,
    #[serde(rename = "extendedCSS", default)]
    pub extended_css: Vec<ExtendedCssRule>,
    #[serde(default)]
    pub injected_styles: Vec<InjectedStyleRule>,
    #[serde(default)]
    pub cosmetic_exception_domains: Vec<String>,
    #[serde(default = "default_true")]
    pub youtube_ad_shield_enabled: bool,
}

const fn default_true() -> bool {
    true
}

impl Default for AdvancedBlockingBundle {
    fn default() -> Self {
        Self {
            scriptlets: Vec::new(),
            extended_css: Vec::new(),
            injected_styles: Vec::new(),
            cosmetic_exception_domains: Vec::new(),
            youtube_ad_shield_enabled: true,
        }
    }
}

impl AdvancedBlockingBundle {
    pub fn is_empty(&self) -> bool {
        self.scriptlets.is_empty()
            && self.extended_css.is_empty()
            && self.injected_styles.is_empty()
            && !self.youtube_ad_shield_enabled
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompilationStats {
    pub network_block_rules: usize,
    pub network_exception_rules: usize,
    pub cosmetic_rules: usize,
    pub scriptlet_rules: usize,
    #[serde(rename = "extendedCSSRules")]
    pub extended_css_rules: usize,
    pub injected_style_rules: usize,
    pub skipped_rules: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompilationResult {
    pub chunks: Vec<CompiledRuleChunk>,
    pub advanced: AdvancedBlockingBundle,
    pub stats: CompilationStats,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FilterSource {
    pub category: AdBlockCategory,
    pub text: String,
}

/// Validates a user-supplied custom filter list URL (strictly HTTPS only to prevent
/// local file / SSRF reads). Returns the trimmed URL string if valid.
pub fn validate_subscription_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let prefix = trimmed.get(..8)?;
    if !prefix.eq_ignore_ascii_case("https://") {
        return None;
    }
    let rest = trimmed.get(8..)?;
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = rest.get(..authority_end)?;
    if authority.is_empty() {
        return None;
    }

    let host_port = match authority.rfind('@') {
        Some(at_idx) => authority.get(at_idx + 1..)?,
        None => authority,
    };
    if host_port.is_empty() {
        return None;
    }

    let host = if let Some(after_open) = host_port.strip_prefix('[') {
        let close_idx = after_open.find(']')?;
        let ipv6_host = after_open.get(..close_idx)?;
        if ipv6_host.is_empty() {
            return None;
        }
        let trailing = after_open.get(close_idx + 1..)?;
        if !trailing.is_empty() {
            let port = trailing.strip_prefix(':')?;
            if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
        }
        ipv6_host
    } else if let Some((h, port)) = host_port.split_once(':') {
        if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        h
    } else {
        host_port
    };

    if host.is_empty() {
        return None;
    }
    Some(trimmed.to_string())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ValidateUrlReq {
    url: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ValidateUrlResp {
    url: Option<String>,
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "config.validate_subscription_url" => {
            let req: ValidateUrlReq =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let resp = ValidateUrlResp {
                url: validate_subscription_url(&req.url),
            };
            serde_json::to_string(&resp).map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown config op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_https_subscription_urls_only() {
        assert_eq!(
            validate_subscription_url("https://easylist.to/easylist/easylist.txt").as_deref(),
            Some("https://easylist.to/easylist/easylist.txt")
        );
        assert_eq!(
            validate_subscription_url("  HTTPS://example.com:8443/list.txt  ").as_deref(),
            Some("HTTPS://example.com:8443/list.txt")
        );
        assert_eq!(
            validate_subscription_url("https://[::1]:8443/list.txt").as_deref(),
            Some("https://[::1]:8443/list.txt")
        );
        assert!(validate_subscription_url("http://insecure.example/list.txt").is_none());
        assert!(validate_subscription_url("file:///etc/passwd").is_none());
        assert!(validate_subscription_url("not a url").is_none());
        assert!(validate_subscription_url("https://").is_none());
        assert!(validate_subscription_url("https:///only-path").is_none());
        assert!(validate_subscription_url("https://example.com/has space").is_none());
    }
}
