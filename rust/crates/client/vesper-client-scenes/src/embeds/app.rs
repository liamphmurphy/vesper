//! Portable ChatApp sandbox document, CSP, content rule list, navigation policy, and resize script.

use regex::Regex;
use std::sync::LazyLock;

const CDNS: [&str; 3] = [
    "https://cdn.jsdelivr.net",
    "https://unpkg.com",
    "https://cdnjs.cloudflare.com",
];

const BASE_STYLE: &str = "<style>:root{color-scheme:light}html,body{margin:0;background:#fff;color:#111}body{padding:12px;font:14px/1.45 system-ui,-apple-system,sans-serif}</style>";

static DOCTYPE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^\s*<!doctype[^>]*>").expect("valid doctype regex"));

#[uniffi::export]
pub fn em_app_cdns() -> Vec<String> {
    CDNS.iter().map(|s| (*s).to_string()).collect()
}

#[uniffi::export]
pub fn em_app_csp() -> String {
    let cdns = CDNS.join(" ");
    [
        "default-src 'none'".to_string(),
        format!("script-src 'unsafe-inline' 'unsafe-eval' {cdns}"),
        format!("style-src 'unsafe-inline' {cdns}"),
        format!("font-src data: {cdns}"),
        "img-src data: blob:".to_string(),
        "media-src data: blob:".to_string(),
        "connect-src 'none'".to_string(),
        "form-action 'none'".to_string(),
        "base-uri 'none'".to_string(),
    ]
    .join("; ")
}

#[uniffi::export]
pub fn em_app_escape_attribute(s: String) -> String {
    s.replace('&', "&amp;").replace('"', "&quot;")
}

#[uniffi::export]
pub fn em_app_document(source: String) -> String {
    let body = DOCTYPE_RE.replace(&source, "");
    let csp = em_app_escape_attribute(em_app_csp());
    format!(
        "<!doctype html><meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"{csp}\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">{BASE_STYLE}{body}"
    )
}

#[uniffi::export]
pub fn em_app_content_rule_list() -> String {
    let mut rules: Vec<serde_json::Value> = vec![serde_json::json!({
        "action": { "type": "block" },
        "trigger": { "url-filter": ".*" }
    })];
    let mut allowed: Vec<String> = CDNS
        .iter()
        .map(|cdn| format!("^{}/", cdn.replace('.', "\\.")))
        .collect();
    allowed.extend(["^data:".into(), "^blob:".into(), "^about:".into()]);
    for filter in allowed {
        rules.push(serde_json::json!({
            "action": { "type": "ignore-previous-rules" },
            "trigger": { "url-filter": filter }
        }));
    }
    serde_json::to_string(&rules).unwrap_or_else(|_| "[]".to_string())
}

#[uniffi::export]
pub fn em_app_allows_navigation(
    url: Option<String>,
    is_main_frame: bool,
    is_user_initiated_link: bool,
) -> bool {
    if !is_main_frame || is_user_initiated_link {
        return false;
    }
    let Some(u) = url else {
        return false;
    };
    u.eq_ignore_ascii_case("about:blank")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csp_document_height_nav_and_rules() {
        let csp = em_app_csp();
        assert!(csp.starts_with("default-src 'none'; script-src 'unsafe-inline' 'unsafe-eval'"));
        let doc = em_app_document("<!DOCTYPE html><p>hi</p>".into());
        assert!(doc.starts_with(&format!(
            "<!doctype html><meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"{csp}\">"
        )));
        assert!(doc.ends_with("sans-serif}</style><p>hi</p>"));
        assert!(!doc.contains("<!DOCTYPE"));
        assert_eq!(em_app_escape_attribute("a&\"b".into()), "a&amp;&quot;b");

        assert!(em_app_allows_navigation(
            Some("about:blank".into()),
            true,
            false
        ));
        assert!(!em_app_allows_navigation(
            Some("about:blank".into()),
            false,
            false
        ));
        assert!(!em_app_allows_navigation(
            Some("about:blank".into()),
            true,
            true
        ));
        assert!(!em_app_allows_navigation(
            Some("https://evil.example".into()),
            true,
            false
        ));

        let rules: serde_json::Value = serde_json::from_str(&em_app_content_rule_list()).unwrap();
        assert_eq!(rules.as_array().unwrap().len(), 7);
    }
}
