//! Module root for `domains/knowledge/core`.
//! Exposes a single coarse JSON FFI entry point (`kn_core_call`) for all Knowledge core logic.

pub mod api_helpers;
pub mod bases;
pub mod inbox;
pub mod print;
pub mod shell;
pub mod types;

/// Single coarse JSON FFI entry point for Knowledge Core domain logic.
/// Dispatches `op` to the appropriate submodule (`inbox.*`, `print.*`, `api.*`, `bases.*`, `shell.*`)
/// and returns a JSON-encoded response string (or `"{}"` on unknown op / invalid input).
#[uniffi::export]
pub fn kn_core_call(op: String, input_json: String) -> String {
    dispatch(&op, &input_json).unwrap_or_else(|| "{}".to_string())
}

fn dispatch(op: &str, input_json: &str) -> Option<String> {
    if op.starts_with("inbox.") {
        inbox::handle(op, input_json)
    } else if op.starts_with("print.") {
        print::handle(op, input_json)
    } else if op.starts_with("api.") {
        api_helpers::handle(op, input_json)
    } else if op.starts_with("bases.") {
        bases::handle(op, input_json)
    } else if op.starts_with("shell.") {
        shell::handle(op, input_json)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn test_kn_core_call_dispatches_across_all_submodules() {
        let inbox_res: Value = serde_json::from_str(&kn_core_call(
            "inbox.is_inbox_page".into(),
            r#"{"path":"Inbox/Note"}"#.into(),
        ))
        .unwrap();
        assert_eq!(inbox_res["value"], true);

        let print_res: Value = serde_json::from_str(&kn_core_call(
            "print.print_path".into(),
            r#"{"page_id":"a/b c","style":"clean"}"#.into(),
        ))
        .unwrap();
        assert_eq!(print_res["value"], "/print/knowledge/a%2Fb%20c?style=clean");

        let api_res: Value = serde_json::from_str(&kn_core_call(
            "api.attachment_usage_summary".into(),
            r#"{"usage_count":1}"#.into(),
        ))
        .unwrap();
        assert_eq!(api_res["value"], "Used in 1 doc");

        let bases_res: Value = serde_json::from_str(&kn_core_call(
            "bases.parse_edit_value".into(),
            r#"{"raw":"42","column_type":"number"}"#.into(),
        ))
        .unwrap();
        assert_eq!(bases_res["value"], 42);

        let shell_res: Value = serde_json::from_str(&kn_core_call(
            "shell.slug".into(),
            r#"{"text":"ADR 1: Storage & Auth!"}"#.into(),
        ))
        .unwrap();
        assert_eq!(shell_res["value"], "adr-1-storage-auth");

        assert_eq!(kn_core_call("unknown.op".into(), "{}".into()), "{}");
    }
}
