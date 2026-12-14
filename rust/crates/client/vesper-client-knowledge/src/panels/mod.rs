//! Module root for `domains/knowledge/panels`.
//! Knowledge Panels, Docs, Learn, Library, Print, Canvas Scroll, and ZIP expose typed `Kl*` / `kl_*`
//! UniFFI exports directly. `kn_panels_call` remains only for `reader.*` / `fsrs.*` ops still used
//! by `ReaderRetentionAPI.swift`.

pub mod canvas_scroll;
pub mod doc_editor;
pub mod graph;
pub mod inspector;
pub mod learn;
pub mod learn_nav;
pub mod library;
pub mod library_selection;
pub mod panels_logic;
pub mod print_doc;
pub mod quick_switcher;
pub mod reader_retention;
pub mod zip_writer;

/// Legacy JSON FFI entry point kept only for `reader.*` and `fsrs.*` operations
/// called by `ReaderRetentionAPI.swift`.
#[uniffi::export]
pub fn kn_panels_call(op: String, input_json: String) -> String {
    let result = if op.starts_with("reader.") || op.starts_with("fsrs.") {
        reader_retention::dispatch(&op, &input_json)
    } else {
        Err(format!("unknown kn_panels_call op: {op}"))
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
    fn dispatcher_routes_reader_and_fsrs_namespaces() {
        let fsrs = kn_panels_call(
            "fsrs.retrievability".to_string(),
            r#"{"elapsedDays":10.0,"stability":10.0}"#.to_string(),
        );
        let parsed: serde_json::Value = serde_json::from_str(&fsrs).unwrap();
        assert!((parsed["retrievability"].as_f64().unwrap() - 0.90).abs() < 1e-9);

        let unknown = kn_panels_call("nope.op".to_string(), "{}".to_string());
        assert!(unknown.contains("error"));
    }

    #[test]
    fn typed_kl_exports_smoke_check() {
        assert_eq!(zip_writer::kl_zip_crc32(b"123456789".to_vec()), 0xCBF4_3926);
        assert_eq!(
            print_doc::kl_print_callout_tone("WARNING".to_string()),
            print_doc::KlCalloutTone::Warning
        );
    }
}
