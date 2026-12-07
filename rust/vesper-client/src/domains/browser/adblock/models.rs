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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "lowercase")]
pub enum BrAdBlockCategory {
    Ads,
    Trackers,
    Annoyances,
    Scriptlets,
}

impl From<AdBlockCategory> for BrAdBlockCategory {
    fn from(v: AdBlockCategory) -> Self {
        match v {
            AdBlockCategory::Ads => Self::Ads,
            AdBlockCategory::Trackers => Self::Trackers,
            AdBlockCategory::Annoyances => Self::Annoyances,
            AdBlockCategory::Scriptlets => Self::Scriptlets,
        }
    }
}

impl From<BrAdBlockCategory> for AdBlockCategory {
    fn from(v: BrAdBlockCategory) -> Self {
        match v {
            BrAdBlockCategory::Ads => Self::Ads,
            BrAdBlockCategory::Trackers => Self::Trackers,
            BrAdBlockCategory::Annoyances => Self::Annoyances,
            BrAdBlockCategory::Scriptlets => Self::Scriptlets,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "lowercase")]
pub enum BrAdBlockChunkKind {
    Network,
    Cosmetic,
}

impl From<ChunkKind> for BrAdBlockChunkKind {
    fn from(v: ChunkKind) -> Self {
        match v {
            ChunkKind::Network => Self::Network,
            ChunkKind::Cosmetic => Self::Cosmetic,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BrCompiledRuleChunk {
    pub id: String,
    pub category: BrAdBlockCategory,
    pub kind: BrAdBlockChunkKind,
    pub raw_rule_count: i64,
    pub json: String,
    pub content_hash: String,
}

impl From<CompiledRuleChunk> for BrCompiledRuleChunk {
    fn from(c: CompiledRuleChunk) -> Self {
        Self {
            id: c.id,
            category: c.category.into(),
            kind: c.kind.into(),
            raw_rule_count: i64::try_from(c.rule_count).unwrap_or(i64::MAX),
            json: c.json,
            content_hash: c.content_hash,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BrScriptletRule {
    pub name: String,
    pub args: Vec<String>,
    pub include_domains: Vec<String>,
    pub exclude_domains: Vec<String>,
}

impl From<ScriptletRule> for BrScriptletRule {
    fn from(r: ScriptletRule) -> Self {
        Self {
            name: r.name,
            args: r.args,
            include_domains: r.include_domains,
            exclude_domains: r.exclude_domains,
        }
    }
}

impl From<BrScriptletRule> for ScriptletRule {
    fn from(r: BrScriptletRule) -> Self {
        Self {
            name: r.name,
            args: r.args,
            include_domains: r.include_domains,
            exclude_domains: r.exclude_domains,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BrExtendedCssRule {
    pub selector: String,
    pub include_domains: Vec<String>,
    pub exclude_domains: Vec<String>,
    pub remove_node: bool,
    pub style_css: Option<String>,
}

impl From<ExtendedCssRule> for BrExtendedCssRule {
    fn from(r: ExtendedCssRule) -> Self {
        Self {
            selector: r.selector,
            include_domains: r.include_domains,
            exclude_domains: r.exclude_domains,
            remove_node: r.remove_node,
            style_css: r.style_css,
        }
    }
}

impl From<BrExtendedCssRule> for ExtendedCssRule {
    fn from(r: BrExtendedCssRule) -> Self {
        Self {
            selector: r.selector,
            include_domains: r.include_domains,
            exclude_domains: r.exclude_domains,
            remove_node: r.remove_node,
            style_css: r.style_css,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BrInjectedStyleRule {
    pub selector: String,
    pub css_body: String,
    pub include_domains: Vec<String>,
    pub exclude_domains: Vec<String>,
}

impl From<InjectedStyleRule> for BrInjectedStyleRule {
    fn from(r: InjectedStyleRule) -> Self {
        Self {
            selector: r.selector,
            css_body: r.css_body,
            include_domains: r.include_domains,
            exclude_domains: r.exclude_domains,
        }
    }
}

impl From<BrInjectedStyleRule> for InjectedStyleRule {
    fn from(r: BrInjectedStyleRule) -> Self {
        Self {
            selector: r.selector,
            css_body: r.css_body,
            include_domains: r.include_domains,
            exclude_domains: r.exclude_domains,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BrAdvancedBlockingBundle {
    pub scriptlets: Vec<BrScriptletRule>,
    pub extended_css: Vec<BrExtendedCssRule>,
    pub injected_styles: Vec<BrInjectedStyleRule>,
    pub cosmetic_exception_domains: Vec<String>,
    pub youtube_ad_shield_enabled: bool,
}

impl From<AdvancedBlockingBundle> for BrAdvancedBlockingBundle {
    fn from(b: AdvancedBlockingBundle) -> Self {
        Self {
            scriptlets: b.scriptlets.into_iter().map(Into::into).collect(),
            extended_css: b.extended_css.into_iter().map(Into::into).collect(),
            injected_styles: b.injected_styles.into_iter().map(Into::into).collect(),
            cosmetic_exception_domains: b.cosmetic_exception_domains,
            youtube_ad_shield_enabled: b.youtube_ad_shield_enabled,
        }
    }
}

impl From<BrAdvancedBlockingBundle> for AdvancedBlockingBundle {
    fn from(b: BrAdvancedBlockingBundle) -> Self {
        Self {
            scriptlets: b.scriptlets.into_iter().map(Into::into).collect(),
            extended_css: b.extended_css.into_iter().map(Into::into).collect(),
            injected_styles: b.injected_styles.into_iter().map(Into::into).collect(),
            cosmetic_exception_domains: b.cosmetic_exception_domains,
            youtube_ad_shield_enabled: b.youtube_ad_shield_enabled,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BrAdBlockCompilationStats {
    pub network_block_rules: i64,
    pub network_exception_rules: i64,
    pub cosmetic_rules: i64,
    pub scriptlet_rules: i64,
    pub extended_css_rules: i64,
    pub injected_style_rules: i64,
    pub skipped_rules: i64,
}

impl From<CompilationStats> for BrAdBlockCompilationStats {
    fn from(s: CompilationStats) -> Self {
        Self {
            network_block_rules: i64::try_from(s.network_block_rules).unwrap_or(i64::MAX),
            network_exception_rules: i64::try_from(s.network_exception_rules).unwrap_or(i64::MAX),
            cosmetic_rules: i64::try_from(s.cosmetic_rules).unwrap_or(i64::MAX),
            scriptlet_rules: i64::try_from(s.scriptlet_rules).unwrap_or(i64::MAX),
            extended_css_rules: i64::try_from(s.extended_css_rules).unwrap_or(i64::MAX),
            injected_style_rules: i64::try_from(s.injected_style_rules).unwrap_or(i64::MAX),
            skipped_rules: i64::try_from(s.skipped_rules).unwrap_or(i64::MAX),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BrAdBlockCompilationResult {
    pub chunks: Vec<BrCompiledRuleChunk>,
    pub advanced: BrAdvancedBlockingBundle,
    pub stats: BrAdBlockCompilationStats,
}

impl From<CompilationResult> for BrAdBlockCompilationResult {
    fn from(r: CompilationResult) -> Self {
        Self {
            chunks: r.chunks.into_iter().map(Into::into).collect(),
            advanced: r.advanced.into(),
            stats: r.stats.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BrAdBlockFilterSource {
    pub category: BrAdBlockCategory,
    pub text: String,
}

impl From<BrAdBlockFilterSource> for FilterSource {
    fn from(s: BrAdBlockFilterSource) -> Self {
        Self {
            category: s.category.into(),
            text: s.text,
        }
    }
}

#[uniffi::export]
pub fn br_adblock_validate_subscription_url(raw: String) -> Option<String> {
    validate_subscription_url(&raw)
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
