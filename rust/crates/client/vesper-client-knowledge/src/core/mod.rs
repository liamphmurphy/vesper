//! Module root for `domains/knowledge/core`.
//!
//! Typed UniFFI exports live in `inbox`, `print`, and `shell_ffi`.
//! `kn_core_call` remains intact for `api.*` and `bases.*` ops (Wave 5).

pub mod api_helpers;
pub mod bases;
pub mod folder_sync;
pub mod folder_sync_three_way;
pub mod inbox;
pub mod print;
pub mod shell;
pub mod shell_ffi;
pub mod types;

/// Coarse JSON FFI entry point retained for `api.*` and `bases.*` ops only.
#[uniffi::export]
pub fn kn_core_call(op: String, input_json: String) -> String {
    dispatch(&op, &input_json).unwrap_or_else(|| "{}".to_string())
}

fn dispatch(op: &str, input_json: &str) -> Option<String> {
    if op.starts_with("api.") {
        api_helpers::handle(op, input_json)
    } else if op.starts_with("bases.") {
        bases::handle(op, input_json)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn test_kn_core_call_dispatches_api_and_bases() {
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

        assert_eq!(kn_core_call("unknown.op".into(), "{}".into()), "{}");
    }
}
