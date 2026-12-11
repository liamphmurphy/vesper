//! Module root for `domains/engineering/pr`.
//! Exposes a single coarse JSON FFI entry point `en_pr_call` so UniFFI bindings stay compact.

pub mod api;
pub mod code_review;
pub mod diff_reading;
pub mod guide;
pub mod merge;
pub(crate) mod url_util;
pub mod workbench;

/// Coarse JSON FFI entry point for Engineering PR Workbench & Chat Code Review operations.
#[uniffi::export]
pub fn en_pr_call(op: String, input_json: String) -> String {
    let result = if op.starts_with("workbench.") {
        workbench::dispatch(&op, &input_json)
    } else if op.starts_with("diff.") {
        diff_reading::dispatch(&op, &input_json)
    } else if op.starts_with("guide.") {
        guide::dispatch(&op, &input_json)
    } else if op.starts_with("merge.") {
        merge::dispatch(&op, &input_json)
    } else if op.starts_with("code_review.") {
        code_review::dispatch(&op, &input_json)
    } else if op.starts_with("api.") {
        api::dispatch(&op, &input_json)
    } else {
        Err(format!("unknown en_pr_call op: {op}"))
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
        let wb = en_pr_call(
            "workbench.pr_route_path".to_string(),
            r#"{"owner":"acme","repo":"vesper","number":42}"#.to_string(),
        );
        assert!(wb.contains("/prs/acme/vesper/42"));

        let diff = en_pr_call(
            "diff.hunk_context".to_string(),
            r#"{"value":"@@ -1,2 +1,3 @@ func main()"}"#.to_string(),
        );
        assert!(diff.contains("func main()"));

        let guide = en_pr_call(
            "guide.level_label".to_string(),
            r#"{"value":"high"}"#.to_string(),
        );
        assert!(guide.contains("High risk"));

        let merge = en_pr_call(
            "merge.method_label".to_string(),
            r#"{"value":"squash"}"#.to_string(),
        );
        assert!(merge.contains("Squash and merge"));

        let cr = en_pr_call(
            "code_review.base_name".to_string(),
            r#"{"value":"macos/Sources/App.swift"}"#.to_string(),
        );
        assert!(cr.contains("App.swift"));

        let api = en_pr_call(
            "api.route_path".to_string(),
            r#"{"route":"pr_detail","owner":"acme","repo":"vesper","number":42}"#.to_string(),
        );
        assert!(api.contains("/github/prs/acme/vesper/42"));

        let unknown = en_pr_call("nope.op".to_string(), "{}".to_string());
        assert!(unknown.contains("error"));
    }
}
