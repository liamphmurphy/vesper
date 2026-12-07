//! ABP / uBO / AdGuard / Hosts -> WebKit Content Blocker & Phase B Advanced Rules compiler.

use std::collections::{BTreeSet, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use super::models::{
    AdBlockCategory, AdvancedBlockingBundle, BrAdBlockCompilationResult, BrAdBlockFilterSource,
    ChunkKind, CompilationResult, CompilationStats, CompiledRuleChunk, ExtendedCssRule,
    FilterSource, InjectedStyleRule, ScriptletRule,
};

/// Stay comfortably below WebKit's hard 150,000-rule limit per `WKContentRuleList`.
pub const DEFAULT_MAX_RULES_PER_CHUNK: usize = 120_000;
/// Batch pure generic cosmetic selectors into comma-separated CSS rules to stay fast and compact.
pub const GENERIC_COSMETIC_BATCH_SIZE: usize = 40;

const UNSUPPORTED_NETWORK_OPTION_PREFIXES: &[&str] = &[
    "csp=",
    "redirect-rule=",
    "removeparam=",
    "replace=",
    "header=",
    "permissions=",
    "uritransform=",
    "rewrite=",
    "app=",
    "method=",
    "to=",
    "ipaddress=",
    "reason=",
    "urlskip=",
];

const SAFE_NOOP_REDIRECT_TARGETS: &[&str] = &[
    "empty",
    "noopjs",
    "noop.js",
    "nooptext",
    "noop.txt",
    "noopcss",
    "noop.css",
    "noopframe",
    "noop.html",
    "1x1.gif",
    "2x2.png",
    "3x2.png",
    "32x32.png",
    "noopmp3-0.1s",
    "noopmp4-1s",
];

const ENTITY_NETWORK_TLDS: &[&str] = &[
    "com", "net", "org", "co", "io", "tv", "me", "info", "biz", "cc", "to", "sx", "xxx", "pro",
    "live", "site", "online", "xyz", "club", "de", "fr", "es", "it", "nl", "pl", "ru", "uk",
    "co.uk", "ca", "au", "com.au", "br", "com.br", "jp", "co.jp", "in", "se", "ch", "at", "be",
];

const EXTENDED_CSS_MARKERS: &[&str] = &[
    ":has-text(",
    ":-abp-contains(",
    ":-abp-has(",
    ":upward(",
    ":matches-css(",
    ":matches-css-before(",
    ":matches-css-after(",
    ":matches-path(",
    ":matches-attr(",
    ":matches-prop(",
    ":xpath(",
    ":remove(",
    ":remove-attr(",
    ":remove-class(",
    ":style(",
    ":contains(",
    ":if(",
    ":if-not(",
    ":watch-attr(",
    ":min-text-length(",
    ":others(",
    ":nth-ancestor(",
    ":shadow(",
];

const ALL_WEBKIT_RESOURCE_TYPES: &[&str] = &[
    "document",
    "fetch",
    "font",
    "image",
    "media",
    "ping",
    "popup",
    "raw",
    "script",
    "style-sheet",
    "svg-document",
    "websocket",
];

#[derive(Debug, Clone, PartialEq, Eq)]
enum WebKitAction {
    Block,
    IgnorePreviousRules,
    CssDisplayNone(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct WebKitRule {
    url_filter: String,
    is_case_sensitive: bool,
    load_type: Option<Vec<String>>,
    resource_type: Option<Vec<String>>,
    if_domain: Option<Vec<String>>,
    unless_domain: Option<Vec<String>>,
    action_type: WebKitAction,
}

impl WebKitRule {
    fn dedup_key(&self) -> String {
        let load = self
            .load_type
            .as_ref()
            .map(|v| v.join(","))
            .unwrap_or_default();
        let res = self
            .resource_type
            .as_ref()
            .map(|v| v.join(","))
            .unwrap_or_default();
        let if_dom = self
            .if_domain
            .as_ref()
            .map(|v| v.join(","))
            .unwrap_or_default();
        let unless_dom = self
            .unless_domain
            .as_ref()
            .map(|v| v.join(","))
            .unwrap_or_default();
        let act = match &self.action_type {
            WebKitAction::Block => "block".to_string(),
            WebKitAction::IgnorePreviousRules => "ignore".to_string(),
            WebKitAction::CssDisplayNone(sel) => format!("css:{sel}"),
        };
        format!(
            "{}|{}|{load}|{res}|{if_dom}|{unless_dom}|{act}",
            self.url_filter, self.is_case_sensitive
        )
    }

    fn to_json_rule(&self) -> JsonWebKitRule<'_> {
        let if_domain = self.if_domain.as_deref().filter(|v| !v.is_empty());
        let unless_domain = if if_domain.is_some() {
            None
        } else {
            self.unless_domain.as_deref().filter(|v| !v.is_empty())
        };
        let trigger = JsonWebKitTrigger {
            url_filter: &self.url_filter,
            url_filter_is_case_sensitive: if self.is_case_sensitive {
                Some(true)
            } else {
                None
            },
            load_type: self.load_type.as_deref().filter(|v| !v.is_empty()),
            resource_type: self.resource_type.as_deref().filter(|v| !v.is_empty()),
            if_domain,
            unless_domain,
        };
        let action = match &self.action_type {
            WebKitAction::Block => JsonWebKitAction {
                action_type: "block",
                selector: None,
            },
            WebKitAction::IgnorePreviousRules => JsonWebKitAction {
                action_type: "ignore-previous-rules",
                selector: None,
            },
            WebKitAction::CssDisplayNone(sel) => JsonWebKitAction {
                action_type: "css-display-none",
                selector: Some(sel.as_str()),
            },
        };
        JsonWebKitRule { trigger, action }
    }
}

#[derive(Serialize)]
struct JsonWebKitRule<'a> {
    trigger: JsonWebKitTrigger<'a>,
    action: JsonWebKitAction<'a>,
}

#[derive(Serialize)]
#[serde(rename_all = "kebab-case")]
struct JsonWebKitTrigger<'a> {
    url_filter: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    url_filter_is_case_sensitive: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    load_type: Option<&'a [String]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    resource_type: Option<&'a [String]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    if_domain: Option<&'a [String]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    unless_domain: Option<&'a [String]>,
}

#[derive(Serialize)]
struct JsonWebKitAction<'a> {
    #[serde(rename = "type")]
    action_type: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    selector: Option<&'a str>,
}

struct CosmeticRule {
    selector: String,
    include_domains: Vec<String>,
    exclude_domains: Vec<String>,
}

struct ScriptletException {
    name: String,
    args: Vec<String>,
    domains: Vec<String>,
}

struct DenyAllowRuleGroup {
    block: WebKitRule,
    allow_rules: Vec<WebKitRule>,
}

enum NetworkParseResult {
    Block {
        rule: WebKitRule,
        important: bool,
    },
    DenyAllow(DenyAllowRuleGroup),
    Exception {
        rule: Option<WebKitRule>,
        cosmetic_allow_domains: Vec<String>,
    },
    Skipped,
}

enum StyleParseOutcome {
    Standard(InjectedStyleRule),
    Procedural(ExtendedCssRule),
}

enum HostsParseResult {
    Block(WebKitRule),
    Ignored,
    NotHosts,
}

#[derive(Default)]
struct ParsedDomains {
    include: Vec<String>,
    exclude: Vec<String>,
    has_invalid_domain: bool,
}

struct CosmeticOperatorMatch {
    start: usize,
    end: usize,
    is_exception: bool,
    is_extended: bool,
}

/// Compiles multiple categorized filter sources into WebKit rule chunks and an advanced blocking bundle.
pub fn compile(
    sources: &[FilterSource],
    youtube_ad_shield_enabled: bool,
    max_rules_per_chunk: usize,
) -> CompilationResult {
    let clamped_chunk_limit = max_rules_per_chunk.clamp(50, 145_000);

    let mut bad_filter_patterns: HashSet<String> = HashSet::new();
    let mut lines_by_category: HashMap<AdBlockCategory, Vec<String>> = HashMap::new();

    for source in sources {
        let bucket = lines_by_category.entry(source.category).or_default();
        for raw_line in source.text.lines() {
            let line = raw_line.trim();
            if line.is_empty()
                || line.starts_with('!')
                || line.starts_with('[')
                || line.starts_with("# ")
                || line == "#"
            {
                continue;
            }
            if let Some(bad_key) = extract_bad_filter_key(line) {
                bad_filter_patterns.insert(bad_key);
                continue;
            }
            bucket.push(line.to_string());
        }
    }

    let mut all_chunks: Vec<CompiledRuleChunk> = Vec::new();
    let mut all_scriptlets: Vec<ScriptletRule> = Vec::new();
    let mut scriptlet_exceptions: Vec<ScriptletException> = Vec::new();
    let mut all_extended_css: Vec<ExtendedCssRule> = Vec::new();
    let mut all_injected_styles: Vec<InjectedStyleRule> = Vec::new();
    let mut cosmetic_exception_domains: BTreeSet<String> = BTreeSet::new();
    let mut stats = CompilationStats::default();

    for category in AdBlockCategory::ALL {
        let Some(lines) = lines_by_category.get(&category) else {
            continue;
        };
        if lines.is_empty() {
            continue;
        }

        let mut network_blocks: Vec<WebKitRule> = Vec::new();
        let mut network_exceptions: Vec<WebKitRule> = Vec::new();
        let mut important_blocks: Vec<WebKitRule> = Vec::new();
        let mut deny_allow_groups: Vec<DenyAllowRuleGroup> = Vec::new();

        let mut generic_cosmetic_selectors: Vec<String> = Vec::new();
        let mut generic_cosmetic_seen: HashSet<String> = HashSet::new();
        let mut domain_cosmetic_rules: Vec<CosmeticRule> = Vec::new();
        let mut generic_cosmetic_exceptions: HashSet<String> = HashSet::new();
        let mut domain_cosmetic_exceptions: HashMap<String, BTreeSet<String>> = HashMap::new();

        let mut network_rule_dedup: HashSet<String> = HashSet::new();

        for line in lines {
            // 1. AdGuard scriptlets: `domains#%#//scriptlet('name', 'arg1')` / `#@%#`
            if let Some((rule, is_exception)) = parse_adguard_scriptlet(line) {
                if is_exception {
                    scriptlet_exceptions.push(ScriptletException {
                        name: rule.name,
                        args: rule.args,
                        domains: rule.include_domains,
                    });
                } else {
                    all_scriptlets.push(rule);
                    stats.scriptlet_rules += 1;
                }
                continue;
            }

            // 1b. AdGuard CSS injection: `domains#$#selector { css }`
            if let Some(adguard_style) = parse_adguard_css_injection(line) {
                all_injected_styles.push(adguard_style);
                stats.injected_style_rules += 1;
                continue;
            }

            // 2. Cosmetic / Extended CSS / uBO scriptlets (`##`, `#@#`, `#?#`, `#@?#`)
            if let Some(cosmetic_op) = find_cosmetic_operator(line) {
                let domain_part = line.get(..cosmetic_op.start).unwrap_or("");
                let body = line.get(cosmetic_op.end..).unwrap_or("").trim();
                if body.is_empty() {
                    stats.skipped_rules += 1;
                    continue;
                }

                let parsed_domains = parse_domain_list(domain_part, ',');
                if parsed_domains.has_invalid_domain {
                    stats.skipped_rules += 1;
                    continue;
                }

                // uBO scriptlet: `##+js(...)` or `#@#+js(...)`
                if let Some(inner) = body.strip_prefix("+js(").and_then(|s| s.strip_suffix(')')) {
                    if let Some(rule) = parse_ubo_scriptlet_body(
                        inner,
                        parsed_domains.include,
                        parsed_domains.exclude,
                    ) {
                        if cosmetic_op.is_exception {
                            scriptlet_exceptions.push(ScriptletException {
                                name: rule.name,
                                args: rule.args,
                                domains: rule.include_domains,
                            });
                        } else {
                            all_scriptlets.push(rule);
                            stats.scriptlet_rules += 1;
                        }
                    } else {
                        stats.skipped_rules += 1;
                    }
                    continue;
                }

                // Skip HTML response filters (`##^...`) which WebKit cannot execute natively.
                if body.starts_with('^') {
                    stats.skipped_rules += 1;
                    continue;
                }

                // Action pseudo-classes `:remove-attr(...)` / `:remove-class(...)` -> Phase B DOM scriptlets.
                let action_scriptlet = if cosmetic_op.is_exception {
                    None
                } else {
                    parse_cosmetic_action_scriptlet(
                        body,
                        &parsed_domains.include,
                        &parsed_domains.exclude,
                    )
                };
                if let Some(action_scriptlet) = action_scriptlet {
                    all_scriptlets.push(action_scriptlet);
                    stats.scriptlet_rules += 1;
                    continue;
                }

                // Style injection rule: `selector:style(css)`
                if let Some(style_outcome) = parse_style_injection_rule(
                    body,
                    &parsed_domains.include,
                    &parsed_domains.exclude,
                ) {
                    if !cosmetic_op.is_exception {
                        match style_outcome {
                            StyleParseOutcome::Standard(style_rule) => {
                                all_injected_styles.push(style_rule);
                                stats.injected_style_rules += 1;
                            }
                            StyleParseOutcome::Procedural(ext_rule) => {
                                all_extended_css.push(ext_rule);
                                stats.extended_css_rules += 1;
                            }
                        }
                    }
                    continue;
                }

                // Extended / procedural CSS (`#?#` or contains `:has-text(`, `:upward(`, `:remove()`, etc.)
                if cosmetic_op.is_extended || is_extended_css_selector(body) {
                    if !cosmetic_op.is_exception {
                        let (cleaned, remove_node) = match body.strip_suffix(":remove()") {
                            Some(prefix) => (prefix, true),
                            None => (body, false),
                        };
                        if !cleaned.is_empty() {
                            all_extended_css.push(ExtendedCssRule {
                                selector: cleaned.to_string(),
                                include_domains: parsed_domains.include,
                                exclude_domains: parsed_domains.exclude,
                                remove_node,
                                style_css: None,
                            });
                            stats.extended_css_rules += 1;
                        } else {
                            stats.skipped_rules += 1;
                        }
                    }
                    continue;
                }

                // Standard CSS hiding rule (`##selector` / `#@#selector`)
                if !is_valid_standard_css_selector(body) {
                    stats.skipped_rules += 1;
                    continue;
                }

                if cosmetic_op.is_exception {
                    if parsed_domains.include.is_empty() && parsed_domains.exclude.is_empty() {
                        generic_cosmetic_exceptions.insert(body.to_string());
                    } else {
                        let entry = domain_cosmetic_exceptions
                            .entry(body.to_string())
                            .or_default();
                        for d in parsed_domains.include {
                            entry.insert(d);
                        }
                    }
                } else if parsed_domains.include.is_empty() && parsed_domains.exclude.is_empty() {
                    if generic_cosmetic_seen.insert(body.to_string()) {
                        generic_cosmetic_selectors.push(body.to_string());
                    }
                } else {
                    domain_cosmetic_rules.push(CosmeticRule {
                        selector: body.to_string(),
                        include_domains: parsed_domains.include,
                        exclude_domains: parsed_domains.exclude,
                    });
                }
                continue;
            }

            // Skip AdGuard arbitrary JS (`#%#`, `#@%#`), exception CSS injection (`#@$#`), and HTML `$$` filters.
            if line.contains("#%#")
                || line.contains("#@%#")
                || line.contains("#$#")
                || line.contains("#@$#")
                || line.contains("$$")
            {
                stats.skipped_rules += 1;
                continue;
            }

            // 3. Hosts-file entry
            match parse_hosts_file_line(line) {
                HostsParseResult::Block(host_rule) => {
                    let dedup_key = format!("host:{}", host_rule.url_filter);
                    if !bad_filter_patterns.contains(&dedup_key)
                        && network_rule_dedup.insert(dedup_key)
                    {
                        network_blocks.push(host_rule);
                        stats.network_block_rules += 1;
                    }
                    continue;
                }
                HostsParseResult::Ignored => {
                    stats.skipped_rules += 1;
                    continue;
                }
                HostsParseResult::NotHosts => {}
            }

            // 4. Standard ABP/uBO network rule
            match parse_network_line(line, &bad_filter_patterns) {
                NetworkParseResult::Block { rule, important } => {
                    if network_rule_dedup.insert(rule.dedup_key()) {
                        if important {
                            important_blocks.push(rule);
                        } else {
                            network_blocks.push(rule);
                        }
                        stats.network_block_rules += 1;
                    }
                }
                NetworkParseResult::DenyAllow(group) => {
                    let allow_filters: Vec<&str> = group
                        .allow_rules
                        .iter()
                        .map(|r| r.url_filter.as_str())
                        .collect();
                    let dedup_key =
                        format!("da:{}|{}", group.block.dedup_key(), allow_filters.join(","));
                    if network_rule_dedup.insert(dedup_key) {
                        stats.network_block_rules += 1;
                        stats.network_exception_rules += group.allow_rules.len();
                        deny_allow_groups.push(group);
                    }
                }
                NetworkParseResult::Exception {
                    rule,
                    cosmetic_allow_domains,
                } => {
                    for d in cosmetic_allow_domains {
                        cosmetic_exception_domains.insert(d);
                    }
                    if let Some(rule) = rule.filter(|r| network_rule_dedup.insert(r.dedup_key())) {
                        network_exceptions.push(rule);
                        stats.network_exception_rules += 1;
                    }
                }
                NetworkParseResult::Skipped => {
                    stats.skipped_rules += 1;
                }
            }
        }

        // Build network chunks for this category.
        all_chunks.extend(build_network_chunks(
            category,
            &network_blocks,
            &network_exceptions,
            &important_blocks,
            clamped_chunk_limit,
        ));

        // `$denyallow=` isolated chunks.
        all_chunks.extend(build_deny_allow_chunks(
            category,
            &deny_allow_groups,
            &network_exceptions,
            clamped_chunk_limit,
        ));

        // Resolve cosmetic exceptions and build cosmetic chunks for this category.
        let mut resolved_cosmetic_rules: Vec<WebKitRule> = Vec::new();
        let mut pure_generic_selectors: Vec<String> = Vec::new();

        for selector in generic_cosmetic_selectors {
            if generic_cosmetic_exceptions.contains(&selector) {
                continue;
            }
            if let Some(excluded) = domain_cosmetic_exceptions
                .get(&selector)
                .filter(|set| !set.is_empty())
            {
                let concrete_excluded: Vec<&String> =
                    excluded.iter().filter(|d| !is_entity_domain(d)).collect();
                if !concrete_excluded.is_empty() {
                    let unless_domains: Vec<String> =
                        concrete_excluded.iter().map(|d| format!("*{d}")).collect();
                    resolved_cosmetic_rules.push(WebKitRule {
                        url_filter: ".*".to_string(),
                        is_case_sensitive: false,
                        load_type: None,
                        resource_type: None,
                        if_domain: None,
                        unless_domain: Some(unless_domains),
                        action_type: WebKitAction::CssDisplayNone(selector),
                    });
                    stats.cosmetic_rules += 1;
                } else {
                    all_injected_styles.push(InjectedStyleRule {
                        selector,
                        css_body: "display: none !important;".to_string(),
                        include_domains: Vec::new(),
                        exclude_domains: excluded.iter().cloned().collect(),
                    });
                    stats.injected_style_rules += 1;
                }
                continue;
            }
            pure_generic_selectors.push(selector);
        }

        // Batch pure generic selectors into compact comma-separated CSS rules.
        for chunk in pure_generic_selectors.chunks(GENERIC_COSMETIC_BATCH_SIZE) {
            let batch = chunk.join(", ");
            resolved_cosmetic_rules.push(WebKitRule {
                url_filter: ".*".to_string(),
                is_case_sensitive: false,
                load_type: None,
                resource_type: None,
                if_domain: None,
                unless_domain: None,
                action_type: WebKitAction::CssDisplayNone(batch),
            });
            stats.cosmetic_rules += chunk.len();
        }

        // Domain-scoped cosmetic rules.
        let mut seen_domain_cosmetic: HashSet<String> = HashSet::new();
        for rule in domain_cosmetic_rules {
            if generic_cosmetic_exceptions.contains(&rule.selector) {
                continue;
            }
            let exception_set = domain_cosmetic_exceptions.get(&rule.selector);
            let mut filtered_include: Vec<String> = rule
                .include_domains
                .iter()
                .filter(|d| exception_set.is_none_or(|ex| !ex.contains(d.as_str())))
                .cloned()
                .collect();
            filtered_include.sort();

            let mut merged_exclude: BTreeSet<String> =
                rule.exclude_domains.iter().cloned().collect();
            if let Some(ex) = exception_set {
                for d in ex {
                    merged_exclude.insert(d.clone());
                }
            }

            let has_entity = filtered_include.iter().any(|d| is_entity_domain(d))
                || merged_exclude.iter().any(|d| is_entity_domain(d));
            if has_entity {
                if !filtered_include.is_empty()
                    || (rule.include_domains.is_empty() && !merged_exclude.is_empty())
                {
                    all_injected_styles.push(InjectedStyleRule {
                        selector: rule.selector,
                        css_body: "display: none !important;".to_string(),
                        include_domains: filtered_include,
                        exclude_domains: merged_exclude.into_iter().collect(),
                    });
                    stats.injected_style_rules += 1;
                }
                continue;
            }

            if !filtered_include.is_empty() && merged_exclude.is_empty() {
                let domains: Vec<String> =
                    filtered_include.iter().map(|d| format!("*{d}")).collect();
                let key = format!("if:{}##{}", domains.join(","), rule.selector);
                if seen_domain_cosmetic.insert(key) {
                    resolved_cosmetic_rules.push(WebKitRule {
                        url_filter: ".*".to_string(),
                        is_case_sensitive: false,
                        load_type: None,
                        resource_type: None,
                        if_domain: Some(domains),
                        unless_domain: None,
                        action_type: WebKitAction::CssDisplayNone(rule.selector),
                    });
                    stats.cosmetic_rules += 1;
                }
            } else if filtered_include.is_empty()
                && !merged_exclude.is_empty()
                && rule.include_domains.is_empty()
            {
                let domains: Vec<String> = merged_exclude.iter().map(|d| format!("*{d}")).collect();
                let key = format!("un:{}##{}", domains.join(","), rule.selector);
                if seen_domain_cosmetic.insert(key) {
                    resolved_cosmetic_rules.push(WebKitRule {
                        url_filter: ".*".to_string(),
                        is_case_sensitive: false,
                        load_type: None,
                        resource_type: None,
                        if_domain: None,
                        unless_domain: Some(domains),
                        action_type: WebKitAction::CssDisplayNone(rule.selector),
                    });
                    stats.cosmetic_rules += 1;
                }
            } else if !filtered_include.is_empty() {
                all_injected_styles.push(InjectedStyleRule {
                    selector: rule.selector,
                    css_body: "display: none !important;".to_string(),
                    include_domains: filtered_include,
                    exclude_domains: merged_exclude.into_iter().collect(),
                });
                stats.injected_style_rules += 1;
            }
        }

        all_chunks.extend(build_cosmetic_chunks(
            category,
            &resolved_cosmetic_rules,
            clamped_chunk_limit,
        ));
    }

    let final_scriptlets = apply_scriptlet_exceptions(all_scriptlets, &scriptlet_exceptions);
    stats.scriptlet_rules = final_scriptlets.len();

    let advanced = AdvancedBlockingBundle {
        scriptlets: deduplicate_scriptlets(final_scriptlets),
        extended_css: deduplicate_extended_css(all_extended_css),
        injected_styles: deduplicate_injected_styles(all_injected_styles),
        cosmetic_exception_domains: cosmetic_exception_domains.into_iter().collect(),
        youtube_ad_shield_enabled,
    };

    CompilationResult {
        chunks: all_chunks,
        advanced,
        stats,
    }
}

// MARK: - Chunk Builders

fn build_network_chunks(
    category: AdBlockCategory,
    blocks: &[WebKitRule],
    exceptions: &[WebKitRule],
    important_blocks: &[WebKitRule],
    max_rules_per_chunk: usize,
) -> Vec<CompiledRuleChunk> {
    if blocks.is_empty() && important_blocks.is_empty() {
        return Vec::new();
    }

    let mut tail_rules: Vec<WebKitRule> =
        Vec::with_capacity(exceptions.len() + important_blocks.len());
    tail_rules.extend_from_slice(exceptions);
    tail_rules.extend_from_slice(important_blocks);

    let max_tail = max_rules_per_chunk / 3;
    let bounded_tail = tail_rules
        .get(..tail_rules.len().min(max_tail))
        .unwrap_or(&[]);
    let block_capacity = max_rules_per_chunk
        .saturating_sub(bounded_tail.len())
        .max(1);

    let mut chunks = Vec::new();
    if blocks.is_empty() {
        if let Some(chunk) = encode_chunk(
            format!("{}-net-0", category.as_str()),
            category,
            ChunkKind::Network,
            important_blocks,
        ) {
            chunks.push(chunk);
        }
        return chunks;
    }

    for (chunk_index, block_slice) in blocks.chunks(block_capacity).enumerate() {
        let mut combined = Vec::with_capacity(block_slice.len() + bounded_tail.len());
        combined.extend_from_slice(block_slice);
        combined.extend_from_slice(bounded_tail);
        if let Some(chunk) = encode_chunk(
            format!("{}-net-{chunk_index}", category.as_str()),
            category,
            ChunkKind::Network,
            &combined,
        ) {
            chunks.push(chunk);
        }
    }
    chunks
}

fn build_deny_allow_chunks(
    category: AdBlockCategory,
    groups: &[DenyAllowRuleGroup],
    exceptions: &[WebKitRule],
    max_rules_per_chunk: usize,
) -> Vec<CompiledRuleChunk> {
    if groups.is_empty() {
        return Vec::new();
    }

    let max_tail = max_rules_per_chunk / 4;
    let bounded_exceptions = exceptions
        .get(..exceptions.len().min(max_tail))
        .unwrap_or(&[]);
    let body_capacity = max_rules_per_chunk
        .saturating_sub(bounded_exceptions.len())
        .max(2);

    let mut chunks: Vec<CompiledRuleChunk> = Vec::new();
    let mut current: Vec<WebKitRule> = Vec::new();
    let mut chunk_index: usize = 0;

    let flush = |current: &mut Vec<WebKitRule>,
                 chunks: &mut Vec<CompiledRuleChunk>,
                 chunk_index: &mut usize| {
        if current.is_empty() {
            return;
        }
        let mut rules = Vec::with_capacity(current.len() + bounded_exceptions.len());
        rules.extend(current.iter().cloned());
        rules.extend_from_slice(bounded_exceptions);
        if let Some(chunk) = encode_chunk(
            format!("{}-denyallow-{}", category.as_str(), *chunk_index),
            category,
            ChunkKind::Network,
            &rules,
        ) {
            chunks.push(chunk);
            *chunk_index += 1;
        }
        current.clear();
    };

    for group in groups {
        let group_len = 1 + group.allow_rules.len();
        if group_len > body_capacity {
            continue;
        }
        if current.len() + group_len > body_capacity {
            flush(&mut current, &mut chunks, &mut chunk_index);
        }
        current.push(group.block.clone());
        current.extend_from_slice(&group.allow_rules);
    }
    flush(&mut current, &mut chunks, &mut chunk_index);
    chunks
}

fn build_cosmetic_chunks(
    category: AdBlockCategory,
    rules: &[WebKitRule],
    max_rules_per_chunk: usize,
) -> Vec<CompiledRuleChunk> {
    if rules.is_empty() {
        return Vec::new();
    }
    let mut chunks = Vec::new();
    for (chunk_index, slice) in rules.chunks(max_rules_per_chunk).enumerate() {
        if let Some(chunk) = encode_chunk(
            format!("{}-cos-{chunk_index}", category.as_str()),
            category,
            ChunkKind::Cosmetic,
            slice,
        ) {
            chunks.push(chunk);
        }
    }
    chunks
}

fn encode_chunk(
    id: String,
    category: AdBlockCategory,
    kind: ChunkKind,
    rules: &[WebKitRule],
) -> Option<CompiledRuleChunk> {
    if rules.is_empty() {
        return None;
    }
    let json_rules: Vec<JsonWebKitRule<'_>> = rules.iter().map(WebKitRule::to_json_rule).collect();
    let json = serde_json::to_string(&json_rules).ok()?;
    let content_hash = stable_fnv1a_hex(&json);
    Some(CompiledRuleChunk {
        id,
        category,
        kind,
        rule_count: rules.len(),
        json,
        content_hash,
    })
}

// MARK: - Network Rule Parsing

fn extract_bad_filter_key(line: &str) -> Option<String> {
    let dollar_idx = line.rfind('$')?;
    let options_part = line.get(dollar_idx + 1..)?;
    let opts: Vec<String> = options_part
        .split(',')
        .map(|s| s.trim().to_ascii_lowercase())
        .collect();
    if !opts.iter().any(|o| o == "badfilter") {
        return None;
    }
    let pattern = line.get(..dollar_idx)?;
    let mut remaining: Vec<&str> = opts
        .iter()
        .filter(|o| o.as_str() != "badfilter")
        .map(String::as_str)
        .collect();
    remaining.sort_unstable();
    Some(format!("{pattern}${}", remaining.join(",")))
}

fn parse_hosts_file_line(line: &str) -> HostsParseResult {
    let stripped = match line.split_once('#') {
        Some((before, _)) => before,
        None => line,
    };
    let parts: Vec<&str> = stripped
        .split([' ', '\t'])
        .filter(|s| !s.is_empty())
        .collect();
    if parts.len() < 2 {
        return HostsParseResult::NotHosts;
    }
    let Some(ip) = parts.first().copied() else {
        return HostsParseResult::NotHosts;
    };
    if !matches!(ip, "0.0.0.0" | "127.0.0.1" | "::" | "::1") {
        return HostsParseResult::NotHosts;
    }
    if parts.len() != 2 {
        return HostsParseResult::Ignored;
    }
    let Some(raw_host) = parts.get(1).copied() else {
        return HostsParseResult::Ignored;
    };
    let Some(host) = normalize_ascii_host(raw_host) else {
        return HostsParseResult::Ignored;
    };
    if matches!(
        host.as_str(),
        "localhost" | "localhost.localdomain" | "local" | "broadcasthost" | "0.0.0.0"
    ) {
        return HostsParseResult::Ignored;
    }
    let escaped = escape_for_webkit_regex(&host);
    let filter = format!("^https?://+([^:/]+\\.)?{escaped}[^a-zA-Z0-9._%-]");
    if !is_valid_webkit_url_filter(&filter) {
        return HostsParseResult::Ignored;
    }
    HostsParseResult::Block(WebKitRule {
        url_filter: filter,
        is_case_sensitive: false,
        load_type: None,
        resource_type: None,
        if_domain: None,
        unless_domain: None,
        action_type: WebKitAction::Block,
    })
}

fn parse_network_line(line: &str, bad_filters: &HashSet<String>) -> NetworkParseResult {
    if line.chars().any(char::is_whitespace) {
        return NetworkParseResult::Skipped;
    }
    let (working, is_exception) = match line.strip_prefix("@@") {
        Some(rest) => (rest, true),
        None => (line, false),
    };
    if working.is_empty() {
        return NetworkParseResult::Skipped;
    }

    let mut pattern = working;
    let mut raw_options: Vec<&str> = Vec::new();
    let is_bare_regex = working.starts_with('/') && working.ends_with('/') && working.len() >= 2;
    let split_opts = (!is_bare_regex)
        .then(|| working.rsplit_once('$'))
        .flatten()
        .filter(|(_, opts)| !opts.is_empty() && !opts.contains('/'));
    if let Some((pat, candidate_options)) = split_opts {
        pattern = pat;
        raw_options = candidate_options.split(',').map(str::trim).collect();
    }

    // Check `$badfilter` cancellation.
    let mut normalized_opts: Vec<String> =
        raw_options.iter().map(|o| o.to_ascii_lowercase()).collect();
    normalized_opts.sort_unstable();
    let rule_key = format!(
        "{}{pattern}${}",
        if is_exception { "@@" } else { "" },
        normalized_opts.join(",")
    );
    if bad_filters.contains(&rule_key) {
        return NetworkParseResult::Skipped;
    }

    let mut is_case_sensitive = false;
    let mut is_important = false;
    let mut load_type: Option<Vec<String>> = None;
    let mut include_resources: BTreeSet<&'static str> = BTreeSet::new();
    let mut exclude_resources: BTreeSet<&'static str> = BTreeSet::new();
    let mut include_domains: Vec<String> = Vec::new();
    let mut exclude_domains: Vec<String> = Vec::new();
    let mut deny_allow_domains: Vec<String> = Vec::new();
    let mut is_cosmetic_exception_only = false;
    let mut is_document_exception = false;

    for opt in raw_options {
        let lower = opt.to_ascii_lowercase();
        if lower.is_empty() || matches!(lower.as_str(), "all" | "empty" | "mp4") {
            continue;
        }
        if UNSUPPORTED_NETWORK_OPTION_PREFIXES
            .iter()
            .any(|p| lower.starts_with(p))
        {
            return NetworkParseResult::Skipped;
        }
        if let Some(target_raw) = lower.strip_prefix("redirect=") {
            if is_exception {
                return NetworkParseResult::Skipped;
            }
            let target_name = target_raw
                .split_once(':')
                .map_or(target_raw, |(name, _)| name);
            if SAFE_NOOP_REDIRECT_TARGETS.contains(&target_name) {
                continue;
            }
            return NetworkParseResult::Skipped;
        }
        if lower == "match-case" {
            is_case_sensitive = true;
            continue;
        }
        if lower == "important" {
            is_important = true;
            continue;
        }
        if matches!(
            lower.as_str(),
            "third-party" | "3p" | "~first-party" | "~1p" | "strict3p"
        ) {
            load_type = Some(vec!["third-party".to_string()]);
            continue;
        }
        if matches!(
            lower.as_str(),
            "~third-party" | "~3p" | "first-party" | "1p" | "strict1p"
        ) {
            load_type = Some(vec!["first-party".to_string()]);
            continue;
        }
        if matches!(
            lower.as_str(),
            "elemhide" | "ehide" | "generichide" | "ghide" | "specifichide" | "shide"
        ) {
            if is_exception {
                is_cosmetic_exception_only = true;
                continue;
            }
            return NetworkParseResult::Skipped;
        }
        if matches!(lower.as_str(), "document" | "doc") {
            if is_exception {
                is_document_exception = true;
                continue;
            }
            include_resources.insert("document");
            continue;
        }
        if lower.starts_with("domain=") || lower.starts_with("from=") {
            let prefix_len = if lower.starts_with("domain=") {
                "domain=".len()
            } else {
                "from=".len()
            };
            let dom_str = opt.get(prefix_len..).unwrap_or("");
            let parsed = parse_domain_list(dom_str, '|');
            if parsed.has_invalid_domain {
                return NetworkParseResult::Skipped;
            }
            include_domains.extend(parsed.include);
            exclude_domains.extend(parsed.exclude);
            continue;
        }
        if lower.starts_with("denyallow=") {
            if is_exception {
                return NetworkParseResult::Skipped;
            }
            let dom_str = opt.get("denyallow=".len()..).unwrap_or("");
            let parsed = parse_domain_list(dom_str, '|');
            if parsed.has_invalid_domain || !parsed.exclude.is_empty() || parsed.include.is_empty()
            {
                return NetworkParseResult::Skipped;
            }
            deny_allow_domains.extend(parsed.include);
            continue;
        }

        let (negated, name) = match lower.strip_prefix('~') {
            Some(rest) => (true, rest),
            None => (false, lower.as_str()),
        };
        if let Some(mapped) = map_resource_type(name) {
            for t in mapped {
                if negated {
                    exclude_resources.insert(*t);
                } else {
                    include_resources.insert(*t);
                }
            }
        } else {
            return NetworkParseResult::Skipped;
        }
    }

    // Document / elemhide allowlist extraction
    let mut cosmetic_allow_domains: Vec<String> = Vec::new();
    if is_exception && (is_cosmetic_exception_only || is_document_exception) {
        if let Some(anchored_host) = extract_anchored_domain(pattern) {
            cosmetic_allow_domains.push(anchored_host);
        }
        cosmetic_allow_domains.extend(include_domains.iter().cloned());
        if is_cosmetic_exception_only && !is_document_exception {
            return NetworkParseResult::Exception {
                rule: None,
                cosmetic_allow_domains,
            };
        }
    }

    // WebKit forbids BOTH `if-domain` and `unless-domain` in the same trigger.
    if !include_domains.is_empty() && !exclude_domains.is_empty() {
        return NetworkParseResult::Skipped;
    }

    // Safety guard: never emit a global wildcard block rule without a domain scope.
    let trimmed_pattern = pattern.trim();
    if !is_exception
        && (trimmed_pattern.is_empty() || trimmed_pattern == "*")
        && include_domains.is_empty()
    {
        return NetworkParseResult::Skipped;
    }

    let resolved_resources: Option<Vec<String>> = if !include_resources.is_empty() {
        let remaining: Vec<String> = include_resources
            .difference(&exclude_resources)
            .map(|s| (*s).to_string())
            .collect();
        if remaining.is_empty() {
            return NetworkParseResult::Skipped;
        }
        Some(remaining)
    } else if !exclude_resources.is_empty() {
        let remaining: Vec<String> = ALL_WEBKIT_RESOURCE_TYPES
            .iter()
            .filter(|t| !exclude_resources.contains(*t))
            .map(|s| (*s).to_string())
            .collect();
        if remaining.is_empty() {
            return NetworkParseResult::Skipped;
        }
        Some(remaining)
    } else {
        None
    };

    let (Some(expanded_include), Some(expanded_exclude)) = (
        expand_domains_for_webkit_trigger(&include_domains),
        expand_domains_for_webkit_trigger(&exclude_domains),
    ) else {
        return if is_exception && !cosmetic_allow_domains.is_empty() {
            NetworkParseResult::Exception {
                rule: None,
                cosmetic_allow_domains,
            }
        } else {
            NetworkParseResult::Skipped
        };
    };

    let Some(url_filter) = compile_url_pattern_to_webkit_regex(pattern) else {
        return if is_exception && !cosmetic_allow_domains.is_empty() {
            NetworkParseResult::Exception {
                rule: None,
                cosmetic_allow_domains,
            }
        } else {
            NetworkParseResult::Skipped
        };
    };

    let if_domain = if expanded_include.is_empty() {
        None
    } else {
        Some(expanded_include)
    };
    let unless_domain = if expanded_exclude.is_empty() {
        None
    } else {
        Some(expanded_exclude)
    };

    let rule = WebKitRule {
        url_filter,
        is_case_sensitive,
        load_type: load_type.clone(),
        resource_type: resolved_resources.clone(),
        if_domain: if_domain.clone(),
        unless_domain: unless_domain.clone(),
        action_type: if is_exception {
            WebKitAction::IgnorePreviousRules
        } else {
            WebKitAction::Block
        },
    };

    if is_exception {
        return NetworkParseResult::Exception {
            rule: Some(rule),
            cosmetic_allow_domains,
        };
    }

    if !deny_allow_domains.is_empty() {
        let mut allow_rules = Vec::new();
        for host in expand_deny_allow_hosts(&deny_allow_domains) {
            let escaped = escape_for_webkit_regex(&host);
            let filter = format!("^https?://+([^:/]+\\.)?{escaped}[^a-zA-Z0-9._%-]");
            if !is_valid_webkit_url_filter(&filter) {
                continue;
            }
            allow_rules.push(WebKitRule {
                url_filter: filter,
                is_case_sensitive: false,
                load_type: load_type.clone(),
                resource_type: resolved_resources.clone(),
                if_domain: if_domain.clone(),
                unless_domain: unless_domain.clone(),
                action_type: WebKitAction::IgnorePreviousRules,
            });
        }
        if allow_rules.is_empty() {
            return NetworkParseResult::Skipped;
        }
        return NetworkParseResult::DenyAllow(DenyAllowRuleGroup {
            block: rule,
            allow_rules,
        });
    }

    NetworkParseResult::Block {
        rule,
        important: is_important,
    }
}

fn map_resource_type(name: &str) -> Option<&'static [&'static str]> {
    match name {
        "script" => Some(&["script"]),
        "image" | "img" => Some(&["image"]),
        "stylesheet" | "css" => Some(&["style-sheet"]),
        "font" => Some(&["font"]),
        "media" => Some(&["media"]),
        "popup" | "popunder" => Some(&["popup"]),
        "ping" | "beacon" => Some(&["ping"]),
        "websocket" => Some(&["websocket"]),
        "subdocument" | "frame" | "document" | "doc" => Some(&["document"]),
        "xmlhttprequest" | "xhr" | "fetch" => Some(&["raw", "fetch"]),
        "other" | "object" | "object-subrequest" => Some(&["raw"]),
        _ => None,
    }
}

fn extract_anchored_domain(pattern: &str) -> Option<String> {
    let rest = pattern.strip_prefix("||")?;
    let host_end = rest.find(['^', '/', '*', '|']).unwrap_or(rest.len());
    normalize_ascii_host(rest.get(..host_end)?)
}

/// Translates an ABP/uBO URL pattern (or raw `/regex/`) into a WebKit-validated ASCII `url-filter`.
pub fn compile_url_pattern_to_webkit_regex(raw_pattern: &str) -> Option<String> {
    let pattern = raw_pattern.trim();
    if pattern.is_empty() || pattern == "*" {
        return Some(".*".to_string());
    }

    // Raw regex rule: `/pattern/`
    if pattern.len() >= 2 && pattern.starts_with('/') && pattern.ends_with('/') {
        let inner = pattern.get(1..pattern.len() - 1)?;
        if !inner.is_empty() && is_valid_webkit_url_filter(inner) {
            return Some(inner.to_string());
        }
        return None;
    }

    let mut working = pattern;
    let mut regex = String::new();

    if let Some(rest) = working.strip_prefix("||") {
        regex.push_str("^https?://+([^:/]+\\.)?");
        working = rest;
    } else if let Some(rest) = working.strip_prefix('|') {
        regex.push('^');
        working = rest;
    }

    let (working_no_end, has_end_anchor) = match working.strip_suffix('|') {
        Some(rest) => (rest, true),
        None => (working, false),
    };
    working = working_no_end;

    // Reject non-ASCII patterns immediately (WebKit content blockers are strictly ASCII).
    if !working.is_ascii() {
        return None;
    }

    // Trim redundant leading `*` only when unanchored, and trailing `*` always.
    if regex.is_empty() {
        working = working.trim_start_matches('*');
    }
    working = working.trim_end_matches('*');

    if working.is_empty() && !has_end_anchor {
        return if regex.is_empty() {
            Some(".*".to_string())
        } else {
            None
        };
    }

    let mut previous_was_wildcard = false;
    for ch in working.chars() {
        match ch {
            '*' => {
                if !previous_was_wildcard {
                    regex.push_str(".*");
                    previous_was_wildcard = true;
                }
            }
            '^' => {
                regex.push_str("[^a-zA-Z0-9._%-]");
                previous_was_wildcard = false;
            }
            '.' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|' | '\\' | '$' => {
                regex.push('\\');
                regex.push(ch);
                previous_was_wildcard = false;
            }
            _ => {
                regex.push(ch);
                previous_was_wildcard = false;
            }
        }
    }

    if has_end_anchor {
        regex.push('$');
    }

    if is_valid_webkit_url_filter(&regex) {
        Some(regex)
    } else {
        None
    }
}

/// Validates that a regex string conforms to WebKit's strict `URLFilterParser` DFA grammar so
/// compiling a 100,000-rule list never aborts with a single bad trigger.
pub fn is_valid_webkit_url_filter(filter: &str) -> bool {
    if filter.is_empty() || filter.len() > 2048 {
        return false;
    }
    let bytes = filter.as_bytes();
    if !bytes.iter().all(|&b| (0x20..0x7F).contains(&b)) {
        return false;
    }

    let mut paren_depth: i32 = 0;
    let mut in_char_class = false;
    let mut char_class_length: usize = 0;
    let mut escaped = false;
    let mut prev_was_quantifier = false;
    let mut prev_was_atom = false;

    for (i, &b) in bytes.iter().enumerate() {
        if escaped {
            if matches!(
                b,
                b'd' | b'D'
                    | b'w'
                    | b'W'
                    | b's'
                    | b'S'
                    | b'b'
                    | b'B'
                    | b'p'
                    | b'P'
                    | b'k'
                    | b'x'
                    | b'u'
                    | b'1'..=b'9'
            ) {
                return false;
            }
            escaped = false;
            if in_char_class {
                char_class_length += 1;
            } else {
                prev_was_quantifier = false;
                prev_was_atom = true;
            }
            continue;
        }

        if b == b'\\' {
            escaped = true;
            continue;
        }

        if in_char_class {
            if b == b']' {
                if char_class_length == 0 {
                    return false;
                }
                in_char_class = false;
                prev_was_atom = true;
                prev_was_quantifier = false;
            } else {
                char_class_length += 1;
            }
            continue;
        }

        match b {
            b'[' => {
                in_char_class = true;
                char_class_length = 0;
                prev_was_quantifier = false;
                prev_was_atom = false;
            }
            b']' | b'{' | b'}' | b'|' => return false,
            b'(' => {
                if matches!(bytes.get(i + 1), Some(b'?' | b')')) {
                    return false;
                }
                paren_depth += 1;
                prev_was_quantifier = false;
                prev_was_atom = false;
            }
            b')' => {
                paren_depth -= 1;
                if paren_depth < 0 {
                    return false;
                }
                prev_was_quantifier = false;
                prev_was_atom = true;
            }
            b'*' | b'+' | b'?' => {
                if !prev_was_atom || prev_was_quantifier {
                    return false;
                }
                prev_was_quantifier = true;
            }
            b'^' => {
                if i != 0 {
                    return false;
                }
                prev_was_quantifier = false;
                prev_was_atom = false;
            }
            b'$' => {
                if i + 1 != bytes.len() {
                    return false;
                }
                prev_was_quantifier = false;
                prev_was_atom = false;
            }
            _ => {
                prev_was_quantifier = false;
                prev_was_atom = true;
            }
        }
    }

    !escaped && !in_char_class && paren_depth == 0
}

// MARK: - Cosmetic, Extended CSS & Scriptlet Parsing

fn find_cosmetic_operator(line: &str) -> Option<CosmeticOperatorMatch> {
    let operators: [(&str, bool, bool); 4] = [
        ("#@?#", true, true),
        ("#@#", true, false),
        ("#?#", false, true),
        ("##", false, false),
    ];
    let mut earliest: Option<CosmeticOperatorMatch> = None;
    for (token, is_exception, is_extended) in operators {
        if let Some(pos) = line.find(token) {
            let prefix = line.get(..pos).unwrap_or("");
            if prefix.contains('/') || prefix.contains('$') || prefix.contains(' ') {
                continue;
            }
            let replace = earliest.as_ref().is_none_or(|e| pos < e.start);
            if replace {
                earliest = Some(CosmeticOperatorMatch {
                    start: pos,
                    end: pos + token.len(),
                    is_exception,
                    is_extended,
                });
            }
        }
    }
    earliest
}

fn is_extended_css_selector(selector: &str) -> bool {
    EXTENDED_CSS_MARKERS.iter().any(|m| selector.contains(m))
}

fn parse_adguard_css_injection(line: &str) -> Option<InjectedStyleRule> {
    if line.contains("#@$#") {
        return None;
    }
    let idx = line.find("#$#")?;
    let domain_part = line.get(..idx)?;
    if domain_part.contains('/') || domain_part.contains(' ') {
        return None;
    }
    let body = line.get(idx + 3..)?.trim();
    let open_brace = body.find('{')?;
    if !body.ends_with('}') {
        return None;
    }
    let selector = body.get(..open_brace)?.trim();
    let css = body.get(open_brace + 1..body.len() - 1)?.trim();
    if selector.is_empty() || css.is_empty() || css.contains('{') || css.contains('}') {
        return None;
    }
    let lower_css = css.to_ascii_lowercase();
    if lower_css.contains("</style") || lower_css.contains("@import") {
        return None;
    }
    if is_extended_css_selector(selector) || !is_valid_standard_css_selector(selector) {
        return None;
    }
    let parsed_domains = parse_domain_list(domain_part, ',');
    if parsed_domains.has_invalid_domain {
        return None;
    }
    Some(InjectedStyleRule {
        selector: selector.to_string(),
        css_body: css.to_string(),
        include_domains: parsed_domains.include,
        exclude_domains: parsed_domains.exclude,
    })
}

fn parse_cosmetic_action_scriptlet(
    body: &str,
    include_domains: &[String],
    exclude_domains: &[String],
) -> Option<ScriptletRule> {
    for (marker, scriptlet_name) in [
        (":remove-attr(", "remove-attr"),
        (":remove-class(", "remove-class"),
    ] {
        let Some(pos) = body.find(marker) else {
            continue;
        };
        if !body.ends_with(')') {
            continue;
        }
        let selector = body.get(..pos)?.trim();
        let arg = body.get(pos + marker.len()..body.len() - 1)?.trim();
        if selector.is_empty() || arg.is_empty() {
            return None;
        }
        if is_extended_css_selector(selector) || !is_valid_standard_css_selector(selector) {
            return None;
        }
        return Some(ScriptletRule {
            name: scriptlet_name.to_string(),
            args: vec![arg.to_string(), selector.to_string()],
            include_domains: include_domains.to_vec(),
            exclude_domains: exclude_domains.to_vec(),
        });
    }
    None
}

fn parse_style_injection_rule(
    body: &str,
    include_domains: &[String],
    exclude_domains: &[String],
) -> Option<StyleParseOutcome> {
    let pos = body.find(":style(")?;
    if !body.ends_with(')') {
        return None;
    }
    let selector = body.get(..pos)?.trim();
    let css = body.get(pos + ":style(".len()..body.len() - 1)?.trim();
    if selector.is_empty() || css.is_empty() {
        return None;
    }
    let lower_css = css.to_ascii_lowercase();
    if lower_css.contains("</style") || lower_css.contains("@import") {
        return None;
    }
    if is_extended_css_selector(selector) {
        return Some(StyleParseOutcome::Procedural(ExtendedCssRule {
            selector: selector.to_string(),
            include_domains: include_domains.to_vec(),
            exclude_domains: exclude_domains.to_vec(),
            remove_node: false,
            style_css: Some(css.to_string()),
        }));
    }
    if !is_valid_standard_css_selector(selector) {
        return None;
    }
    Some(StyleParseOutcome::Standard(InjectedStyleRule {
        selector: selector.to_string(),
        css_body: css.to_string(),
        include_domains: include_domains.to_vec(),
        exclude_domains: exclude_domains.to_vec(),
    }))
}

/// Checks whether a CSS selector is safe to emit into a WebKit `css-display-none` rule
/// (and safe to batch with commas without invalidating neighboring selectors).
pub fn is_valid_standard_css_selector(selector: &str) -> bool {
    let trimmed = selector.trim();
    if trimmed.is_empty() || trimmed.len() > 1024 {
        return false;
    }
    if trimmed.starts_with(',') || trimmed.ends_with(',') {
        return false;
    }
    if trimmed.contains('{')
        || trimmed.contains('}')
        || trimmed.contains(';')
        || trimmed.contains("##")
    {
        return false;
    }
    if is_extended_css_selector(trimmed) {
        return false;
    }

    let mut paren_depth: i32 = 0;
    let mut bracket_depth: i32 = 0;
    let mut quote: Option<char> = None;
    let mut escaped = false;

    for ch in trimmed.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '(' => paren_depth += 1,
            ')' => {
                paren_depth -= 1;
                if paren_depth < 0 {
                    return false;
                }
            }
            '[' => bracket_depth += 1,
            ']' => {
                bracket_depth -= 1;
                if bracket_depth < 0 {
                    return false;
                }
            }
            _ => {}
        }
    }
    !escaped && quote.is_none() && paren_depth == 0 && bracket_depth == 0
}

fn parse_ubo_scriptlet_body(
    inner: &str,
    include_domains: Vec<String>,
    exclude_domains: Vec<String>,
) -> Option<ScriptletRule> {
    let parts = split_scriptlet_args(inner, ',');
    let raw_name = parts.first()?.trim();
    if raw_name.is_empty() {
        return None;
    }
    let canonical = canonical_scriptlet_name(raw_name);
    let args = parts.iter().skip(1).map(|s| s.trim().to_string()).collect();
    Some(ScriptletRule {
        name: canonical,
        args,
        include_domains,
        exclude_domains,
    })
}

fn parse_adguard_scriptlet(line: &str) -> Option<(ScriptletRule, bool)> {
    let (is_exception, start, marker_len) = if let Some(pos) = line.find("#@%#//scriptlet(") {
        (true, pos, "#@%#//scriptlet(".len())
    } else {
        let pos = line.find("#%#//scriptlet(")?;
        (false, pos, "#%#//scriptlet(".len())
    };
    if !line.ends_with(')') {
        return None;
    }

    let domain_part = line.get(..start)?;
    let parsed_domains = parse_domain_list(domain_part, ',');
    if parsed_domains.has_invalid_domain {
        return None;
    }

    let inner = line.get(start + marker_len..line.len() - 1)?;
    let parts: Vec<String> = split_scriptlet_args(inner, ',')
        .into_iter()
        .map(|s| unquote_scriptlet_arg(&s))
        .collect();
    let raw_name = parts.first()?;
    if raw_name.is_empty() {
        return None;
    }
    let rule = ScriptletRule {
        name: canonical_scriptlet_name(raw_name),
        args: parts.into_iter().skip(1).collect(),
        include_domains: parsed_domains.include,
        exclude_domains: parsed_domains.exclude,
    };
    Some((rule, is_exception))
}

fn split_scriptlet_args(input: &str, delimiter: char) -> Vec<String> {
    let mut result = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;

    for ch in input.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            current.push(ch);
            continue;
        }
        if let Some(q) = quote {
            current.push(ch);
            if ch == q {
                quote = None;
            }
            continue;
        }
        if ch == '\'' || ch == '"' {
            quote = Some(ch);
            current.push(ch);
            continue;
        }
        if ch == delimiter {
            result.push(current);
            current = String::new();
            continue;
        }
        current.push(ch);
    }
    result.push(current);
    result
}

fn unquote_scriptlet_arg(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('\'') && trimmed.ends_with('\''))
            || (trimmed.starts_with('"') && trimmed.ends_with('"')))
    {
        return trimmed
            .get(1..trimmed.len() - 1)
            .unwrap_or(trimmed)
            .to_string();
    }
    trimmed.to_string()
}

fn canonical_scriptlet_name(raw: &str) -> String {
    let name = raw.to_ascii_lowercase().replace(".js", "");
    match name.as_str() {
        "set" | "set-constant" => "set-constant".to_string(),
        "aopr" | "abort-on-property-read" => "abort-on-property-read".to_string(),
        "aopw" | "abort-on-property-write" => "abort-on-property-write".to_string(),
        "acis" | "abort-current-inline-script" | "abort-current-script" => {
            "abort-current-inline-script".to_string()
        }
        "json-prune" => "json-prune".to_string(),
        "json-prune-fetch-response" => "json-prune-fetch-response".to_string(),
        "json-prune-xhr-response" => "json-prune-xhr-response".to_string(),
        "nostif" | "no-settimeout-if" | "prevent-settimeout" => "no-setTimeout-if".to_string(),
        "nosiif" | "no-setinterval-if" | "prevent-setinterval" => "no-setInterval-if".to_string(),
        "no-fetch-if" | "prevent-fetch" => "no-fetch-if".to_string(),
        "no-xhr-if" | "prevent-xhr" => "no-xhr-if".to_string(),
        "aeld" | "addeventlistener-defuser" | "prevent-addeventlistener" => {
            "prevent-addEventListener".to_string()
        }
        "nowoif" | "no-window-open-if" | "prevent-window-open" => "nowoif".to_string(),
        "noeval-if" | "prevent-eval-if" => "noeval-if".to_string(),
        "ra" | "remove-attr" => "remove-attr".to_string(),
        "rc" | "remove-class" => "remove-class".to_string(),
        "set-attr" => "set-attr".to_string(),
        "set-local-storage-item" => "set-local-storage-item".to_string(),
        "set-session-storage-item" => "set-session-storage-item".to_string(),
        "disable-newtab-links" => "disable-newtab-links".to_string(),
        "trusted-click-element" | "click-element" => "click-element".to_string(),
        _ => name,
    }
}

fn apply_scriptlet_exceptions(
    rules: Vec<ScriptletRule>,
    exceptions: &[ScriptletException],
) -> Vec<ScriptletRule> {
    if exceptions.is_empty() {
        return rules;
    }
    rules
        .into_iter()
        .filter_map(|rule| {
            let mut excluded: BTreeSet<String> = rule.exclude_domains.iter().cloned().collect();
            for ex in exceptions {
                let name_matches = ex.name.is_empty() || ex.name == rule.name;
                let args_match = ex.args.is_empty() || ex.args == rule.args;
                if !(name_matches && args_match) {
                    continue;
                }
                if ex.domains.is_empty() {
                    return None;
                }
                for d in &ex.domains {
                    excluded.insert(d.clone());
                }
            }
            let remaining_include: Vec<String> = rule
                .include_domains
                .iter()
                .filter(|d| !excluded.contains(d.as_str()))
                .cloned()
                .collect();
            if !rule.include_domains.is_empty() && remaining_include.is_empty() {
                return None;
            }
            Some(ScriptletRule {
                name: rule.name,
                args: rule.args,
                include_domains: remaining_include,
                exclude_domains: excluded.into_iter().collect(),
            })
        })
        .collect()
}

// MARK: - Domain Helpers & Utilities

fn is_entity_domain(domain: &str) -> bool {
    domain.ends_with(".*")
}

fn normalize_entity_domain(raw: &str) -> Option<String> {
    let lower = raw.trim().to_ascii_lowercase();
    let stem_raw = lower.strip_suffix(".*")?;
    let stem = stem_raw.trim_start_matches('.');
    if stem.len() < 2
        || stem.len() > 240
        || stem.contains('*')
        || stem.contains("..")
        || stem.starts_with('-')
        || stem.ends_with('-')
        || stem.ends_with('.')
    {
        return None;
    }
    if !stem
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.')
    {
        return None;
    }
    Some(format!("{stem}.*"))
}

fn expand_domains_for_webkit_trigger(domains: &[String]) -> Option<Vec<String>> {
    if domains.is_empty() {
        return Some(Vec::new());
    }
    let mut expanded = Vec::new();
    let mut seen = HashSet::new();
    for domain in domains {
        if let Some(stem) = domain.strip_suffix(".*") {
            for tld in ENTITY_NETWORK_TLDS {
                let entry = format!("*{stem}.{tld}");
                if seen.insert(entry.clone()) {
                    expanded.push(entry);
                }
            }
        } else {
            let entry = format!("*{domain}");
            if seen.insert(entry.clone()) {
                expanded.push(entry);
            }
        }
        if expanded.len() > 250 {
            return None;
        }
    }
    Some(expanded)
}

fn expand_deny_allow_hosts(domains: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for domain in domains {
        if let Some(stem) = domain.strip_suffix(".*") {
            for tld in ENTITY_NETWORK_TLDS {
                let host = format!("{stem}.{tld}");
                if seen.insert(host.clone()) {
                    out.push(host);
                }
            }
        } else if seen.insert(domain.clone()) {
            out.push(domain.clone());
        }
    }
    out
}

fn parse_domain_list(raw: &str, separator: char) -> ParsedDomains {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return ParsedDomains::default();
    }
    let mut parsed = ParsedDomains::default();
    for piece in trimmed.split(separator) {
        let token = piece.trim();
        if token.is_empty() {
            continue;
        }
        let (is_negated, token) = match token.strip_prefix('~') {
            Some(rest) => (true, rest),
            None => (false, token),
        };
        if token.contains('/') {
            parsed.has_invalid_domain = true;
            return parsed;
        }
        let normalized = if token.contains('*') {
            normalize_entity_domain(token)
        } else {
            normalize_ascii_host(token)
        };
        let Some(host) = normalized else {
            parsed.has_invalid_domain = true;
            return parsed;
        };
        if is_negated {
            parsed.exclude.push(host);
        } else {
            parsed.include.push(host);
        }
    }
    parsed
}

fn normalize_ascii_host(raw: &str) -> Option<String> {
    let lower = raw.trim().to_ascii_lowercase();
    let s = lower.trim_start_matches('.').trim_end_matches('.');
    if s.is_empty() || s.len() > 253 {
        return None;
    }
    if !s
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.')
    {
        return None;
    }
    if !s.contains('.') && s != "localhost" {
        return None;
    }
    Some(s.to_string())
}

fn escape_for_webkit_regex(literal: &str) -> String {
    let mut out = String::with_capacity(literal.len() + 8);
    for ch in literal.chars() {
        if matches!(
            ch,
            '.' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|' | '\\' | '^' | '$' | '*'
        ) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn deduplicate_scriptlets(list: Vec<ScriptletRule>) -> Vec<ScriptletRule> {
    let mut seen = HashSet::new();
    list.into_iter()
        .filter(|item| {
            let key = format!(
                "{}|{}|{}|{}",
                item.name,
                item.args.join("\u{1F}"),
                item.include_domains.join(","),
                item.exclude_domains.join(",")
            );
            seen.insert(key)
        })
        .collect()
}

fn deduplicate_extended_css(list: Vec<ExtendedCssRule>) -> Vec<ExtendedCssRule> {
    let mut seen = HashSet::new();
    list.into_iter()
        .filter(|item| {
            let key = format!(
                "{}|{}|{}|{}|{}",
                item.selector,
                item.remove_node,
                item.style_css.as_deref().unwrap_or(""),
                item.include_domains.join(","),
                item.exclude_domains.join(",")
            );
            seen.insert(key)
        })
        .collect()
}

fn deduplicate_injected_styles(list: Vec<InjectedStyleRule>) -> Vec<InjectedStyleRule> {
    let mut seen = HashSet::new();
    list.into_iter()
        .filter(|item| {
            let key = format!(
                "{}|{}|{}|{}",
                item.selector,
                item.css_body,
                item.include_domains.join(","),
                item.exclude_domains.join(",")
            );
            seen.insert(key)
        })
        .collect()
}

/// Deterministic 64-bit FNV-1a hex digest for stable `WKContentRuleListStore` cache identifiers.
pub fn stable_fnv1a_hex(input: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in input.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

// MARK: - Typed UniFFI Exports

#[uniffi::export]
pub fn br_adblock_compile(
    sources: Vec<BrAdBlockFilterSource>,
    youtube_ad_shield_enabled: bool,
    max_rules_per_chunk: i64,
) -> BrAdBlockCompilationResult {
    let internal_sources: Vec<FilterSource> = sources.into_iter().map(Into::into).collect();
    let max_rules = usize::try_from(max_rules_per_chunk).unwrap_or(DEFAULT_MAX_RULES_PER_CHUNK);
    compile(&internal_sources, youtube_ad_shield_enabled, max_rules).into()
}

#[uniffi::export]
pub fn br_adblock_compile_url_pattern(raw_pattern: String) -> Option<String> {
    compile_url_pattern_to_webkit_regex(&raw_pattern)
}

#[uniffi::export]
pub fn br_adblock_is_valid_webkit_url_filter(filter: String) -> bool {
    is_valid_webkit_url_filter(&filter)
}

#[uniffi::export]
pub fn br_adblock_is_valid_standard_css_selector(selector: String) -> bool {
    is_valid_standard_css_selector(&selector)
}

#[uniffi::export]
pub fn br_adblock_stable_fnv1a_hex(input: String) -> String {
    stable_fnv1a_hex(&input)
}

// MARK: - FFI Dispatch

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CompileReq {
    sources: Vec<FilterSource>,
    #[serde(default = "default_true")]
    youtube_ad_shield_enabled: bool,
    #[serde(default = "default_max_rules")]
    max_rules_per_chunk: usize,
}

const fn default_true() -> bool {
    true
}

const fn default_max_rules() -> usize {
    DEFAULT_MAX_RULES_PER_CHUNK
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TextReq {
    text: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OptStrResp {
    value: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BoolResp {
    value: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StrResp {
    value: String,
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "compiler.compile" => {
            let req: CompileReq = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let result = compile(
                &req.sources,
                req.youtube_ad_shield_enabled,
                req.max_rules_per_chunk,
            );
            serde_json::to_string(&result).map_err(|e| e.to_string())
        }
        "compiler.compile_url_pattern" => {
            let req: TextReq = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&OptStrResp {
                value: compile_url_pattern_to_webkit_regex(&req.text),
            })
            .map_err(|e| e.to_string())
        }
        "compiler.is_valid_webkit_url_filter" => {
            let req: TextReq = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&BoolResp {
                value: is_valid_webkit_url_filter(&req.text),
            })
            .map_err(|e| e.to_string())
        }
        "compiler.is_valid_standard_css_selector" => {
            let req: TextReq = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&BoolResp {
                value: is_valid_standard_css_selector(&req.text),
            })
            .map_err(|e| e.to_string())
        }
        "compiler.stable_fnv1a_hex" => {
            let req: TextReq = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&StrResp {
                value: stable_fnv1a_hex(&req.text),
            })
            .map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown compiler op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domains::browser::adblock::bundle::all_bundled_lists;

    #[test]
    fn compiles_abp_network_rules_and_hosts_entries() {
        let list = "\
! Comment line
[Adblock Plus 2.0]
# Hash comment
0.0.0.0 tracker.bad.example
127.0.0.1 localhost
||ads.example.com^$third-party,script
|https://cdn.example.com/ad.js$image,domain=news.example.com
@@||ads.example.com/allow.js$script
||important.ads.example^$important
||cancelled.ads.example^$script
||cancelled.ads.example^$script,badfilter
";
        let result = compile(
            &[FilterSource {
                category: AdBlockCategory::Ads,
                text: list.to_string(),
            }],
            false,
            DEFAULT_MAX_RULES_PER_CHUNK,
        );
        assert_eq!(result.chunks.len(), 1);
        let chunk = &result.chunks[0];
        assert_eq!(chunk.kind, ChunkKind::Network);
        assert!(!chunk.json.contains("localhost"));
        assert!(!chunk.json.contains("cancelled\\.ads\\.example"));

        let rules: Vec<serde_json::Value> = serde_json::from_str(&chunk.json).unwrap();
        assert_eq!(rules.len(), 5);
        let action_types: Vec<&str> = rules
            .iter()
            .filter_map(|r| r["action"]["type"].as_str())
            .collect();
        assert_eq!(
            action_types,
            vec!["block", "block", "block", "ignore-previous-rules", "block"]
        );
        assert_eq!(
            rules[2]["trigger"]["if-domain"],
            serde_json::json!(["*news.example.com"])
        );
        assert_eq!(
            rules[2]["trigger"]["resource-type"],
            serde_json::json!(["image"])
        );
    }

    #[test]
    fn rejects_webkit_incompatible_regex_syntax() {
        assert!(is_valid_webkit_url_filter(
            "^https?://+([^:/]+\\.)?doubleclick\\.net[^a-zA-Z0-9._%-]"
        ));
        assert!(is_valid_webkit_url_filter(".*"));
        assert!(is_valid_webkit_url_filter(
            "^https://example\\.com/ads/[0-9]+\\.js$"
        ));

        for invalid in [
            "^https?://example\\.com([:/?#]|$)",
            "^https://(ads|track)\\.example\\.com/",
            "(?<=foo)bar",
            "(?!ads)foo",
            "^https://example\\.com/\\d+\\.js$",
            "^https://example\\.com/a{2,4}\\.js$",
            "^https://example\\.com/.*?\\.js$",
            "^https://example\\.com/(\\w+)\\1$",
            "^https://exämple\\.com/$",
            "^https://example\\.com/(unclosed",
            "|leading-or",
            "^https://example\\.com/[]$",
        ] {
            assert!(
                !is_valid_webkit_url_filter(invalid),
                "should reject {invalid}"
            );
        }
    }

    #[test]
    fn supports_denyallow_entity_domains_and_scriptlets() {
        let list = "\
||ads.trafficjunky.net^$script,redirect=noopjs,from=tube.example.com
||surrogate.example^$script,redirect-rule=noopjs
||pop.example^$popunder,~1p
||banner.example^$~document,~3p
*$script,3p,denyallow=cdn.example.com|static.example.com,from=tube.example.com
*$script,3p
";
        let result = compile(
            &[FilterSource {
                category: AdBlockCategory::Ads,
                text: list.to_string(),
            }],
            false,
            DEFAULT_MAX_RULES_PER_CHUNK,
        );
        assert_eq!(result.chunks.len(), 2);
        assert_eq!(result.stats.skipped_rules, 2);
        let da_chunk = result
            .chunks
            .iter()
            .find(|c| c.id == "ads-denyallow-0")
            .unwrap();
        let da_rules: Vec<serde_json::Value> = serde_json::from_str(&da_chunk.json).unwrap();
        assert_eq!(da_rules.len(), 3);
    }

    #[test]
    fn compiles_bundled_starter_lists_cleanly() {
        let sources: Vec<FilterSource> = all_bundled_lists()
            .into_iter()
            .map(|(category, text)| FilterSource {
                category,
                text: text.to_string(),
            })
            .collect();
        let compiled = compile(&sources, true, DEFAULT_MAX_RULES_PER_CHUNK);
        assert!(compiled.stats.network_block_rules > 150);
        assert!(compiled.stats.cosmetic_rules > 50);
        assert!(compiled.stats.scriptlet_rules > 10);
        assert!(compiled.stats.extended_css_rules > 5);
        assert!(compiled.stats.injected_style_rules > 5);
        assert!(compiled.chunks.len() >= 4);

        for chunk in &compiled.chunks {
            let arr: Vec<serde_json::Value> = serde_json::from_str(&chunk.json).unwrap();
            assert_eq!(arr.len(), chunk.rule_count);
            for item in &arr {
                let trigger = &item["trigger"];
                let url_filter = trigger["url-filter"].as_str().unwrap();
                assert!(
                    is_valid_webkit_url_filter(url_filter),
                    "invalid trigger: {url_filter}"
                );
                assert!(
                    !(trigger.get("if-domain").is_some() && trigger.get("unless-domain").is_some())
                );
            }
        }
    }

    #[test]
    fn fnv1a_is_deterministic() {
        assert_eq!(stable_fnv1a_hex(""), "cbf29ce484222325");
        assert_eq!(stable_fnv1a_hex("hello"), "a430d84680aabd0b");
    }
}
