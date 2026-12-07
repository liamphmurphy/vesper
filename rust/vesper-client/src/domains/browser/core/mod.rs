//! Module root for `domains/browser/core`.
//! Exposes a single coarse JSON FFI entry point `br_core_call` so UniFFI bindings stay compact.

pub mod api;
pub mod copilot;
pub mod dark_mode;
pub mod logic;
pub mod models;
pub mod readability;
pub mod security;
pub mod synergy;
pub mod tier2;
pub(crate) mod url_util;

/// Coarse JSON FFI entry point for all Browser Core operations (API paths, Co-Pilot,
/// Auto Dark Mode, URL/Page/Tab/Content-Blocker logic, Persisted State sanitization,
/// Security/IDN/Tracking/HTTPS/Download/UA guards, Vesper Synergy, Tier 2 Profile/Split/AutoFill/Extensions,
/// and `scraper`-powered HTML Readability extraction).
#[uniffi::export]
pub fn br_core_call(op: String, input_json: String) -> String {
    let result = if op.starts_with("api.") {
        api::dispatch(&op, &input_json)
    } else if op.starts_with("copilot.") {
        copilot::dispatch(&op, &input_json)
    } else if op.starts_with("dark_mode.") {
        dark_mode::dispatch(&op, &input_json)
    } else if op.starts_with("logic.") {
        logic::dispatch(&op, &input_json)
    } else if op.starts_with("models.") {
        models::dispatch(&op, &input_json)
    } else if op.starts_with("security.") {
        security::dispatch(&op, &input_json)
    } else if op.starts_with("synergy.") {
        synergy::dispatch(&op, &input_json)
    } else if op.starts_with("tier2.") {
        tier2::dispatch(&op, &input_json)
    } else if op.starts_with("readability.") {
        readability::dispatch(&op, &input_json)
    } else {
        Err(format!("unknown br_core_call op: {op}"))
    };

    match result {
        Ok(json) => json,
        Err(err) => serde_json::json!({ "error": err }).to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dispatcher_routes_every_namespace() {
        let api_res = br_core_call(
            "api.extension_route_path".to_string(),
            r#"{"route":"config"}"#.to_string(),
        );
        assert!(api_res.contains("/api/v1/browser-extension/config"));

        let cp_res = br_core_call(
            "copilot.gate_description".to_string(),
            r#"{"reason":"captcha","summary":"Check"}"#.to_string(),
        );
        assert!(cp_res.contains("Human Verification"));

        let dm_res = br_core_call(
            "dark_mode.clamp_brightness".to_string(),
            r#"{"value":2.5}"#.to_string(),
        );
        assert!(dm_res.contains("1.15"));

        let logic_res = br_core_call(
            "logic.display_host".to_string(),
            r#"{"value":"https://www.github.com/a"}"#.to_string(),
        );
        assert!(logic_res.contains("github.com"));

        let models_res = br_core_call(
            "models.clamp_zoom".to_string(),
            r#"{"value":0.1}"#.to_string(),
        );
        assert!(models_res.contains("0.5"));

        let sec_res = br_core_call(
            "security.is_risky_filename".to_string(),
            r#"{"value":"Installer.dmg"}"#.to_string(),
        );
        assert!(sec_res.contains("true"));

        let syn_res = br_core_call(
            "synergy.safe_folder_segment".to_string(),
            r#"{"value":"Job Search"}"#.to_string(),
        );
        assert!(syn_res.contains("Job Search"));

        let t2_res = br_core_call(
            "tier2.domain_group".to_string(),
            r#"{"value":"accounts.github.com"}"#.to_string(),
        );
        assert!(t2_res.contains("github.com"));

        let read_res = br_core_call(
            "readability.extract_article".to_string(),
            r#"{"html":"<article><h1>Hello</h1><p>World content here.</p></article>","url":"https://example.com"}"#.to_string(),
        );
        assert!(read_res.contains("Hello"));

        let unknown = br_core_call("nope.op".to_string(), "{}".to_string());
        assert!(unknown.contains("error"));
    }
}
