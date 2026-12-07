//! Browser security hardening, IDN homograph guard, tracking parameter stripping,
//! HTTPS-Only upgrades, download guard, and Safari User-Agent alignment (`BrowserSecurityLogic.swift`).

use serde::{Deserialize, Serialize};

use super::url_util::{is_covered, normalize_host, parse_url};

const EXACT_TRACKING_PARAMS: &[&str] = &[
    "fbclid",
    "gclid",
    "gbraid",
    "wbraid",
    "dclid",
    "yclid",
    "msclkid",
    "mc_eid",
    "mc_cid",
    "igshid",
    "igsh",
    "_hsenc",
    "_hsmi",
    "hsctatracking",
    "mkt_tok",
    "vero_id",
    "vero_conv",
    "oly_enc_id",
    "oly_anon_id",
    "rb_clickid",
    "s_cid",
    "wickedid",
    "twclid",
    "ttclid",
    "li_fat_id",
    "scid",
    "epik",
    "spm",
    "ref_src",
    "ref_url",
    "_openstat",
    "pk_campaign",
    "pk_kwd",
    "pk_source",
    "pk_medium",
    "pk_content",
    "mtm_campaign",
    "mtm_kwd",
    "mtm_source",
    "mtm_medium",
    "mtm_content",
    "icid",
    "ncid",
    "sr_share",
    "guccounter",
    "guce_referrer",
    "guce_referrer_sig",
];

const TRACKING_PREFIXES: &[&str] = &["utm_"];

const RISKY_EXTENSIONS: &[&str] = &[
    "app",
    "dmg",
    "pkg",
    "mpkg",
    "command",
    "sh",
    "zsh",
    "bash",
    "csh",
    "mobileconfig",
    "jar",
    "jnlp",
    "exe",
    "msi",
    "scr",
    "bat",
    "cmd",
    "iso",
    "img",
    "scpt",
    "applescript",
    "workflow",
    "action",
    "terminal",
    "inetloc",
    "webloc",
    "pkgproj",
    "kext",
    "dylib",
];

const LATIN_CONFUSABLE_SCALARS: &[u32] = &[
    // Cyrillic lookalikes
    0x0430, 0x0441, 0x0435, 0x0456, 0x0458, 0x043E, 0x0440, 0x0455, 0x0445, 0x0443, 0x0501, 0x051D,
    0x0410, 0x0421, 0x0415, 0x0406, 0x0408, 0x041E, 0x0420, 0x0405, 0x0425, 0x0423,
    // Greek lookalikes
    0x03B1, 0x03B5, 0x03B9, 0x03BF, 0x03C1, 0x03C5, 0x03BD, 0x03BA, 0x0391, 0x0392, 0x0395, 0x0396,
    0x0397, 0x0399, 0x039A, 0x039C, 0x039D, 0x039F, 0x03A1, 0x03A4, 0x03A7,
];

// NSURLErrorDomain TLS error codes on Apple platforms
const TLS_ERROR_CODES: &[i64] = &[-1200, -1201, -1202, -1203, -1204, -1205, -1206];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostSecurityDisplay {
    pub display_host: String,
    pub is_suspicious_idn: bool,
    pub warning_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StripTrackingResult {
    pub url: String,
    pub removed_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionSecurityResult {
    pub kind: String,
    pub tls_error: Option<String>,
}

fn is_dangerous_control_scalar(c: char) -> bool {
    let v = c as u32;
    (0x200B..=0x200F).contains(&v)
        || (0x202A..=0x202E).contains(&v)
        || (0x2060..=0x2069).contains(&v)
        || v == 0xFEFF
        || v == 0x00AD
}

#[derive(Clone, Copy)]
enum ScriptBucket {
    Latin,
    Cyrillic,
    Greek,
    OtherNonAscii,
    Neutral,
}

fn script_bucket(c: char) -> ScriptBucket {
    let v = c as u32;
    if (0x0041..=0x005A).contains(&v)
        || (0x0061..=0x007A).contains(&v)
        || (0x00C0..=0x024F).contains(&v)
        || (0x1E00..=0x1EFF).contains(&v)
    {
        return ScriptBucket::Latin;
    }
    if (0x0400..=0x052F).contains(&v) {
        return ScriptBucket::Cyrillic;
    }
    if (0x0370..=0x03FF).contains(&v) || (0x1F00..=0x1FFF).contains(&v) {
        return ScriptBucket::Greek;
    }
    if v < 0x0080 {
        return ScriptBucket::Neutral;
    }
    ScriptBucket::OtherNonAscii
}

pub fn idn_inspect_url(url_string: &str) -> HostSecurityDisplay {
    let Some(parsed) = parse_url(url_string) else {
        return HostSecurityDisplay {
            display_host: String::new(),
            is_suspicious_idn: false,
            warning_reason: None,
        };
    };
    if parsed.host.is_empty() {
        return HostSecurityDisplay {
            display_host: String::new(),
            is_suspicious_idn: false,
            warning_reason: None,
        };
    }
    idn_inspect_host(&parsed.host)
}

pub fn idn_inspect_host(raw_host: &str) -> HostSecurityDisplay {
    let lower = raw_host.to_lowercase();
    let display = lower.strip_prefix("www.").unwrap_or(&lower).to_string();
    let labels: Vec<&str> = display.split('.').filter(|s| !s.is_empty()).collect();

    if display.chars().any(is_dangerous_control_scalar) {
        return HostSecurityDisplay {
            display_host: display,
            is_suspicious_idn: true,
            warning_reason: Some(
                "Domain contains hidden or bidirectional control characters.".to_string(),
            ),
        };
    }

    if labels.iter().any(|l| l.starts_with("xn--")) {
        return HostSecurityDisplay {
            display_host: display,
            is_suspicious_idn: true,
            warning_reason: Some(
                "Internationalized domain shown in punycode (xn--) to prevent lookalike spoofing."
                    .to_string(),
            ),
        };
    }

    for label in labels {
        let mut has_latin = false;
        let mut has_cyrillic = false;
        let mut has_greek = false;
        let mut non_ascii_count = 0usize;
        let mut confusable_count = 0usize;

        for ch in label.chars() {
            let v = ch as u32;
            match script_bucket(ch) {
                ScriptBucket::Latin => {
                    has_latin = true;
                    if v >= 0x0080 {
                        non_ascii_count += 1;
                    }
                }
                ScriptBucket::Cyrillic => {
                    has_cyrillic = true;
                    non_ascii_count += 1;
                }
                ScriptBucket::Greek => {
                    has_greek = true;
                    non_ascii_count += 1;
                }
                ScriptBucket::OtherNonAscii => {
                    non_ascii_count += 1;
                }
                ScriptBucket::Neutral => {}
            }
            if LATIN_CONFUSABLE_SCALARS.contains(&v) {
                confusable_count += 1;
            }
        }

        if has_latin && (has_cyrillic || has_greek) {
            return HostSecurityDisplay {
                display_host: display,
                is_suspicious_idn: true,
                warning_reason: Some(
                    "Domain mixes Latin and Cyrillic/Greek characters (possible homograph spoof)."
                        .to_string(),
                ),
            };
        }
        if (has_cyrillic || has_greek) && non_ascii_count > 0 && confusable_count == non_ascii_count
        {
            return HostSecurityDisplay {
                display_host: display,
                is_suspicious_idn: true,
                warning_reason: Some(
                    "Domain consists entirely of lookalike Cyrillic/Greek characters.".to_string(),
                ),
            };
        }
    }

    HostSecurityDisplay {
        display_host: display,
        is_suspicious_idn: false,
        warning_reason: None,
    }
}

pub fn is_tracking_parameter(name: &str) -> bool {
    let lower = name.to_lowercase();
    if EXACT_TRACKING_PARAMS.contains(&lower.as_str()) {
        return true;
    }
    TRACKING_PREFIXES.iter().any(|p| lower.starts_with(p))
}

pub fn strip_tracking_params(url_string: &str) -> StripTrackingResult {
    let Some(mut parsed) = parse_url(url_string) else {
        return StripTrackingResult {
            url: url_string.to_string(),
            removed_count: 0,
        };
    };
    if parsed.scheme != "http" && parsed.scheme != "https" {
        return StripTrackingResult {
            url: url_string.to_string(),
            removed_count: 0,
        };
    }
    let Some(ref raw_query) = parsed.query else {
        return StripTrackingResult {
            url: url_string.to_string(),
            removed_count: 0,
        };
    };
    if raw_query.is_empty() {
        return StripTrackingResult {
            url: url_string.to_string(),
            removed_count: 0,
        };
    }

    let pairs: Vec<&str> = raw_query.split('&').collect();
    let mut kept: Vec<&str> = Vec::with_capacity(pairs.len());
    let mut removed = 0usize;
    for pair in pairs {
        let name = pair.split('=').next().unwrap_or(pair);
        if is_tracking_parameter(name) {
            removed += 1;
        } else {
            kept.push(pair);
        }
    }

    if removed == 0 {
        return StripTrackingResult {
            url: url_string.to_string(),
            removed_count: 0,
        };
    }

    parsed.query = if kept.is_empty() {
        None
    } else {
        Some(kept.join("&"))
    };
    StripTrackingResult {
        url: parsed.to_url_string(),
        removed_count: removed,
    }
}

pub fn is_local_or_private_host(raw_host: &str) -> bool {
    let host = raw_host.trim().to_lowercase();
    if host.is_empty() {
        return false;
    }
    if host == "localhost" || host.ends_with(".localhost") || host.ends_with(".local") {
        return true;
    }
    if host == "127.0.0.1" || host == "::1" || host == "[::1]" {
        return true;
    }
    let octets: Vec<u8> = host
        .split('.')
        .filter_map(|part| part.parse::<u8>().ok())
        .collect();
    if octets.len() == 4 && host.split('.').count() == 4 {
        let a = octets[0];
        let b = octets[1];
        if a == 10 || a == 127 {
            return true;
        }
        if a == 192 && b == 168 {
            return true;
        }
        if a == 172 && (16..=31).contains(&b) {
            return true;
        }
        if a == 169 && b == 254 {
            return true;
        }
    }
    false
}

pub fn upgraded_https_url(
    url_string: &str,
    https_only_enabled: bool,
    exceptions: &[String],
) -> Option<String> {
    if !https_only_enabled {
        return None;
    }
    let mut parsed = parse_url(url_string)?;
    if parsed.scheme != "http" || parsed.host.is_empty() || is_local_or_private_host(&parsed.host) {
        return None;
    }
    if let Some(normalized) = normalize_host(&parsed.host)
        && exceptions.iter().any(|e| is_covered(&normalized, e))
    {
        return None;
    }
    parsed.scheme = "https".to_string();
    if parsed.port == Some(80) {
        parsed.port = None;
    }
    Some(parsed.to_url_string())
}

pub fn should_block_navigation(
    url_string: &str,
    is_main_frame: bool,
    block_top_level_data: bool,
) -> bool {
    if !block_top_level_data || !is_main_frame {
        return false;
    }
    let Some(parsed) = parse_url(url_string) else {
        return url_string.trim().to_ascii_lowercase().starts_with("data:");
    };
    parsed.scheme == "data"
}

pub fn connection_security(
    url_string: &str,
    has_only_secure_content: bool,
    tls_error: Option<&str>,
) -> ConnectionSecurityResult {
    if let Some(err) = tls_error
        && !err.is_empty()
    {
        return ConnectionSecurityResult {
            kind: "tls_error".to_string(),
            tls_error: Some(err.to_string()),
        };
    }
    let Some(parsed) = parse_url(url_string) else {
        return ConnectionSecurityResult {
            kind: "internal_page".to_string(),
            tls_error: None,
        };
    };
    let kind = match parsed.scheme.as_str() {
        "https" => {
            if has_only_secure_content {
                "secure"
            } else {
                "mixed_content"
            }
        }
        "http" => {
            if !parsed.host.is_empty() && is_local_or_private_host(&parsed.host) {
                "local_http"
            } else {
                "insecure_http"
            }
        }
        _ => "internal_page",
    };
    ConnectionSecurityResult {
        kind: kind.to_string(),
        tls_error: None,
    }
}

pub fn is_lockdown_active(
    url_string: &str,
    global_enabled: bool,
    enabled_hosts: &[String],
    disabled_hosts: &[String],
) -> bool {
    let Some(host) = normalize_host(url_string) else {
        return global_enabled;
    };
    if global_enabled {
        !disabled_hosts.iter().any(|e| is_covered(&host, e))
    } else {
        enabled_hosts.iter().any(|e| is_covered(&host, e))
    }
}

pub fn is_javascript_allowed(url_string: &str, disabled_hosts: &[String]) -> bool {
    let Some(host) = normalize_host(url_string) else {
        return true;
    };
    !disabled_hosts.iter().any(|e| is_covered(&host, e))
}

pub fn is_tls_error(domain: &str, code: i64) -> bool {
    domain == "NSURLErrorDomain" && TLS_ERROR_CODES.contains(&code)
}

fn path_extension_lower(filename: &str) -> String {
    let base = filename.rsplit(['/', '\\']).next().unwrap_or(filename);
    match base.rfind('.') {
        Some(idx) if idx > 0 && idx + 1 < base.len() => base[idx + 1..].to_lowercase(),
        _ => String::new(),
    }
}

pub fn is_risky_filename(filename: &str) -> bool {
    let ext = path_extension_lower(filename);
    !ext.is_empty() && RISKY_EXTENSIONS.contains(&ext.as_str())
}

pub fn risk_warning(filename: &str) -> Option<String> {
    if !is_risky_filename(filename) {
        return None;
    }
    let ext = path_extension_lower(filename);
    Some(format!(
        "This file (.{ext}) can run code or install software on your Mac. macOS Gatekeeper quarantine will be applied."
    ))
}

pub fn safari_user_agent(major_version: i64, minor_version: i64) -> String {
    let safari_version = if major_version >= 26 {
        format!("{major_version}.{minor_version}")
    } else if major_version == 15 {
        format!("18.{}", minor_version.max(0))
    } else if major_version == 14 {
        format!("17.{}", minor_version.max(0))
    } else {
        "26.0".to_string()
    };
    format!(
        "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/{safari_version} Safari/605.1.15"
    )
}

pub fn proxy_is_configured(mode: &str, host: &str, port: i64) -> bool {
    mode != "none" && !host.trim().is_empty() && (1..=65535).contains(&port)
}

// MARK: - Typed UniFFI Exports

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BrHostSecurityDisplay {
    pub display_host: String,
    pub is_suspicious_idn: bool,
    pub warning_reason: Option<String>,
}

impl From<HostSecurityDisplay> for BrHostSecurityDisplay {
    fn from(v: HostSecurityDisplay) -> Self {
        Self {
            display_host: v.display_host,
            is_suspicious_idn: v.is_suspicious_idn,
            warning_reason: v.warning_reason,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BrTrackingStripResult {
    pub url: String,
    pub removed_count: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum BrConnectionSecurity {
    InternalPage,
    Secure,
    MixedContent,
    LocalHttp,
    InsecureHttp,
    TlsError { message: String },
}

#[uniffi::export]
pub fn br_security_proxy_is_configured(mode: String, host: String, port: i64) -> bool {
    proxy_is_configured(&mode, &host, port)
}

#[uniffi::export]
pub fn br_security_idn_inspect_url(url_string: String) -> BrHostSecurityDisplay {
    idn_inspect_url(&url_string).into()
}

#[uniffi::export]
pub fn br_security_idn_inspect_host(raw_host: String) -> BrHostSecurityDisplay {
    idn_inspect_host(&raw_host).into()
}

#[uniffi::export]
pub fn br_security_is_tracking_parameter(name: String) -> bool {
    is_tracking_parameter(&name)
}

#[uniffi::export]
pub fn br_security_strip_tracking_params(url_string: String) -> BrTrackingStripResult {
    let res = strip_tracking_params(&url_string);
    BrTrackingStripResult {
        url: res.url,
        removed_count: i64::try_from(res.removed_count).unwrap_or(0),
    }
}

#[uniffi::export]
pub fn br_security_is_local_or_private_host(raw_host: String) -> bool {
    is_local_or_private_host(&raw_host)
}

#[uniffi::export]
pub fn br_security_upgraded_https_url(
    url: String,
    https_only_enabled: bool,
    exceptions: Vec<String>,
) -> Option<String> {
    upgraded_https_url(&url, https_only_enabled, &exceptions)
}

#[uniffi::export]
pub fn br_security_should_block_navigation(
    url: String,
    is_main_frame: bool,
    block_top_level_data: bool,
) -> bool {
    should_block_navigation(&url, is_main_frame, block_top_level_data)
}

#[uniffi::export]
pub fn br_security_connection_security(
    url_string: String,
    has_only_secure_content: bool,
    tls_error: Option<String>,
) -> BrConnectionSecurity {
    let res = connection_security(&url_string, has_only_secure_content, tls_error.as_deref());
    match res.kind.as_str() {
        "secure" => BrConnectionSecurity::Secure,
        "mixed_content" => BrConnectionSecurity::MixedContent,
        "local_http" => BrConnectionSecurity::LocalHttp,
        "insecure_http" => BrConnectionSecurity::InsecureHttp,
        "tls_error" => BrConnectionSecurity::TlsError {
            message: res.tls_error.unwrap_or_default(),
        },
        _ => BrConnectionSecurity::InternalPage,
    }
}

#[uniffi::export]
pub fn br_security_is_lockdown_active(
    url_string: String,
    global_enabled: bool,
    enabled_hosts: Vec<String>,
    disabled_hosts: Vec<String>,
) -> bool {
    is_lockdown_active(&url_string, global_enabled, &enabled_hosts, &disabled_hosts)
}

#[uniffi::export]
pub fn br_security_is_javascript_allowed(url_string: String, disabled_hosts: Vec<String>) -> bool {
    is_javascript_allowed(&url_string, &disabled_hosts)
}

#[uniffi::export]
pub fn br_security_is_tls_error(domain: String, code: i64) -> bool {
    is_tls_error(&domain, code)
}

#[uniffi::export]
pub fn br_security_is_risky_filename(filename: String) -> bool {
    is_risky_filename(&filename)
}

#[uniffi::export]
pub fn br_security_risk_warning(filename: String) -> Option<String> {
    risk_warning(&filename)
}

#[uniffi::export]
pub fn br_security_safari_user_agent(major_version: i64, minor_version: i64) -> String {
    safari_user_agent(major_version, minor_version)
}

#[derive(Deserialize)]
struct ProxyConfiguredReq {
    mode: String,
    host: String,
    port: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StringInputReq {
    value: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpgradeReq {
    url: String,
    https_only_enabled: bool,
    exceptions: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BlockNavReq {
    url: String,
    is_main_frame: bool,
    block_top_level_data: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConnSecReq {
    url_string: String,
    has_only_secure_content: bool,
    tls_error: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LockdownReq {
    url_string: String,
    global_enabled: bool,
    enabled_hosts: Vec<String>,
    disabled_hosts: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct JsAllowedReq {
    url_string: String,
    disabled_hosts: Vec<String>,
}

#[derive(Deserialize)]
struct TlsErrorReq {
    domain: String,
    code: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SafariUaReq {
    major_version: i64,
    minor_version: i64,
}

#[derive(Serialize)]
struct BoolResp {
    value: bool,
}

#[derive(Serialize)]
struct OptStringResp {
    value: Option<String>,
}

#[derive(Serialize)]
struct StringResp {
    value: String,
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "security.proxy_is_configured" => {
            let req: ProxyConfiguredReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&BoolResp {
                value: proxy_is_configured(&req.mode, &req.host, req.port),
            })
            .map_err(|e| e.to_string())
        }
        "security.idn_inspect_url" => {
            let req: StringInputReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&idn_inspect_url(&req.value)).map_err(|e| e.to_string())
        }
        "security.idn_inspect_host" => {
            let req: StringInputReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&idn_inspect_host(&req.value)).map_err(|e| e.to_string())
        }
        "security.is_tracking_parameter" => {
            let req: StringInputReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&BoolResp {
                value: is_tracking_parameter(&req.value),
            })
            .map_err(|e| e.to_string())
        }
        "security.strip_tracking_params" => {
            let req: StringInputReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&strip_tracking_params(&req.value)).map_err(|e| e.to_string())
        }
        "security.is_local_or_private_host" => {
            let req: StringInputReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&BoolResp {
                value: is_local_or_private_host(&req.value),
            })
            .map_err(|e| e.to_string())
        }
        "security.upgraded_https_url" => {
            let req: UpgradeReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&OptStringResp {
                value: upgraded_https_url(&req.url, req.https_only_enabled, &req.exceptions),
            })
            .map_err(|e| e.to_string())
        }
        "security.should_block_navigation" => {
            let req: BlockNavReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&BoolResp {
                value: should_block_navigation(
                    &req.url,
                    req.is_main_frame,
                    req.block_top_level_data,
                ),
            })
            .map_err(|e| e.to_string())
        }
        "security.connection_security" => {
            let req: ConnSecReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&connection_security(
                &req.url_string,
                req.has_only_secure_content,
                req.tls_error.as_deref(),
            ))
            .map_err(|e| e.to_string())
        }
        "security.is_lockdown_active" => {
            let req: LockdownReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&BoolResp {
                value: is_lockdown_active(
                    &req.url_string,
                    req.global_enabled,
                    &req.enabled_hosts,
                    &req.disabled_hosts,
                ),
            })
            .map_err(|e| e.to_string())
        }
        "security.is_javascript_allowed" => {
            let req: JsAllowedReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&BoolResp {
                value: is_javascript_allowed(&req.url_string, &req.disabled_hosts),
            })
            .map_err(|e| e.to_string())
        }
        "security.is_tls_error" => {
            let req: TlsErrorReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&BoolResp {
                value: is_tls_error(&req.domain, req.code),
            })
            .map_err(|e| e.to_string())
        }
        "security.is_risky_filename" => {
            let req: StringInputReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&BoolResp {
                value: is_risky_filename(&req.value),
            })
            .map_err(|e| e.to_string())
        }
        "security.risk_warning" => {
            let req: StringInputReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&OptStringResp {
                value: risk_warning(&req.value),
            })
            .map_err(|e| e.to_string())
        }
        "security.safari_user_agent" => {
            let req: SafariUaReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: safari_user_agent(req.major_version, req.minor_version),
            })
            .map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown security op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idn_guard_catches_spoofs() {
        let ok = idn_inspect_url("https://www.github.com/liamphmurphy/vesper");
        assert!(!ok.is_suspicious_idn);
        assert_eq!(ok.display_host, "github.com");

        assert!(idn_inspect_url("https://xn--pple-43d.com/login").is_suspicious_idn);
        assert!(idn_inspect_host("p\u{0430}ypal.com").is_suspicious_idn);
        assert!(idn_inspect_host("\u{0430}\u{0440}\u{0440}\u{0435}.com").is_suspicious_idn);
        assert!(idn_inspect_host("bank\u{202E}moc.com").is_suspicious_idn);
    }

    #[test]
    fn tracking_param_stripping_preserves_oauth() {
        let r = strip_tracking_params(
            "https://example.com/article?id=42&utm_source=newsletter&utm_medium=email&fbclid=IwAR123&gclid=abc",
        );
        assert_eq!(r.removed_count, 4);
        assert_eq!(r.url, "https://example.com/article?id=42");

        let all = strip_tracking_params("https://example.com/page?fbclid=xyz&mc_eid=999");
        assert_eq!(all.removed_count, 2);
        assert_eq!(all.url, "https://example.com/page");

        let oauth = "https://auth.example.com/callback?code=123&state=xyz&redirect_uri=https%3A%2F%2Fapp.example.com";
        let kept = strip_tracking_params(oauth);
        assert_eq!(kept.removed_count, 0);
        assert_eq!(kept.url, oauth);
    }

    #[test]
    fn https_upgrade_and_download_and_ua() {
        assert_eq!(
            upgraded_https_url("http://example.com:80/docs?q=1", true, &[]).as_deref(),
            Some("https://example.com/docs?q=1")
        );
        assert_eq!(
            upgraded_https_url("http://localhost:3000/app", true, &[]),
            None
        );
        assert_eq!(
            upgraded_https_url("http://192.168.1.50:8080/", true, &[]),
            None
        );
        assert!(is_risky_filename("Installer.dmg"));
        assert!(!is_risky_filename("report.pdf"));
        assert!(safari_user_agent(26, 1).contains("Version/26.1 Safari/605.1.15"));
    }
}
