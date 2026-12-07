//! Module root for `domains/knowledge/panels`.
//! Exposes a single coarse JSON FFI entry point `kn_panels_call` so UniFFI bindings stay compact.

pub mod canvas_scroll;
pub mod doc_editor;
pub mod graph;
pub mod inspector;
pub mod learn;
pub mod library;
pub mod library_selection;
pub mod panels_logic;
pub mod print_doc;
pub mod quick_switcher;
pub mod reader_retention;
pub mod zip_writer;

/// Coarse JSON FFI entry point for all Knowledge Panels, Docs, Learn, Reader/FSRS-5,
/// Library, Print, Canvas Scroll, and ZIP operations.
#[uniffi::export]
pub fn kn_panels_call(op: String, input_json: String) -> String {
    let result = if op.starts_with("graph.") {
        graph::dispatch(&op, &input_json)
    } else if op.starts_with("inspector.") {
        inspector::dispatch(&op, &input_json)
    } else if op.starts_with("panels.") {
        panels_logic::dispatch(&op, &input_json)
    } else if op.starts_with("quick_switcher.") {
        quick_switcher::dispatch(&op, &input_json)
    } else if op.starts_with("doc.") {
        doc_editor::dispatch(&op, &input_json)
    } else if op.starts_with("learn.") {
        learn::dispatch(&op, &input_json)
    } else if op.starts_with("reader.") || op.starts_with("fsrs.") {
        reader_retention::dispatch(&op, &input_json)
    } else if op.starts_with("library.") {
        library::dispatch(&op, &input_json)
    } else if op.starts_with("selection.") {
        library_selection::dispatch(&op, &input_json)
    } else if op.starts_with("print.") {
        print_doc::dispatch(&op, &input_json)
    } else if op.starts_with("canvas.") {
        canvas_scroll::dispatch(&op, &input_json)
    } else if op.starts_with("zip.") {
        zip_writer::dispatch(&op, &input_json)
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
    fn dispatcher_routes_every_namespace() {
        let crc = kn_panels_call(
            "zip.crc32".to_string(),
            r#"{"dataBase64":"MTIzNDU2Nzg5"}"#.to_string(),
        );
        assert!(crc.contains("3421780262")); // 0xCBF43926

        let tone = kn_panels_call(
            "print.callout_tone".to_string(),
            r#"{"text":"WARNING"}"#.to_string(),
        );
        assert!(tone.contains("warning"));

        let fsrs = kn_panels_call(
            "fsrs.retrievability".to_string(),
            r#"{"elapsedDays":10.0,"stability":10.0}"#.to_string(),
        );
        let parsed: serde_json::Value = serde_json::from_str(&fsrs).unwrap();
        assert!((parsed["retrievability"].as_f64().unwrap() - 0.90).abs() < 1e-9);

        let unknown = kn_panels_call("nope.op".to_string(), "{}".to_string());
        assert!(unknown.contains("error"));
    }
}
