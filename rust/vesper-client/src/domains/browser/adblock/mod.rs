//! Module root for `domains/browser/adblock`.
//! Exposes a single coarse JSON FFI entry point `br_adblock_call` for Public Suffix List,
//! bundled starter lists, WebKit content blocker compilation, Phase B scriptlets/CSS runtime,
//! and native `adblock::Engine` queries.

pub mod bundle;
pub mod compiler;
pub mod engine;
pub mod models;
pub mod public_suffix;
pub mod scripts;

/// Coarse JSON FFI entry point for all Browser Adblock & Public Suffix operations.
#[uniffi::export]
pub fn br_adblock_call(op: String, input_json: String) -> String {
    let result = if op.starts_with("psl.") {
        public_suffix::dispatch(&op, &input_json)
    } else if op.starts_with("bundle.") {
        bundle::dispatch(&op, &input_json)
    } else if op.starts_with("config.") {
        models::dispatch(&op, &input_json)
    } else if op.starts_with("compiler.") {
        compiler::dispatch(&op, &input_json)
    } else if op.starts_with("scripts.") {
        scripts::dispatch(&op, &input_json)
    } else if op.starts_with("engine.") {
        engine::dispatch(&op, &input_json)
    } else {
        Err(format!("unknown br_adblock_call op: {op}"))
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
        let psl_out = br_adblock_call(
            "psl.registrable_domain".to_string(),
            r#"{"host":"sub.alice.github.io"}"#.to_string(),
        );
        let psl_val: serde_json::Value = serde_json::from_str(&psl_out).unwrap();
        assert_eq!(psl_val["value"], "alice.github.io");

        let bundle_out = br_adblock_call(
            "bundle.list_text".to_string(),
            r#"{"category":"ads"}"#.to_string(),
        );
        let bundle_val: serde_json::Value = serde_json::from_str(&bundle_out).unwrap();
        assert!(!bundle_val["text"].as_str().unwrap().is_empty());

        let cfg_out = br_adblock_call(
            "config.validate_subscription_url".to_string(),
            r#"{"url":"https://easylist.to/easylist/easylist.txt"}"#.to_string(),
        );
        let cfg_val: serde_json::Value = serde_json::from_str(&cfg_out).unwrap();
        assert_eq!(cfg_val["url"], "https://easylist.to/easylist/easylist.txt");

        let fnv_out = br_adblock_call(
            "compiler.stable_fnv1a_hex".to_string(),
            r#"{"text":"hello"}"#.to_string(),
        );
        let fnv_val: serde_json::Value = serde_json::from_str(&fnv_out).unwrap();
        assert_eq!(fnv_val["value"], "a430d84680aabd0b");

        let bridge_out = br_adblock_call(
            "scripts.metrics_bridge_source".to_string(),
            "{}".to_string(),
        );
        assert!(bridge_out.contains("vesperAdBlockMetrics"));

        let engine_out = br_adblock_call(
            "engine.check_network_url".to_string(),
            r#"{"url":"https://example.com/app.js","sourceUrl":"https://example.com/","requestType":"script"}"#.to_string(),
        );
        let engine_val: serde_json::Value = serde_json::from_str(&engine_out).unwrap();
        assert_eq!(engine_val["matched"], false);

        let unknown = br_adblock_call("nope.op".to_string(), "{}".to_string());
        assert!(unknown.contains("error"));
    }
}
