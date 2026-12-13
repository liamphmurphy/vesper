//! Module root for `domains/engineering/tools`.
//! Exposes a single coarse JSON FFI entry point `en_tools_call` so UniFFI bindings stay compact.

pub mod desktop_viewer;
pub mod dev_terminal;
pub mod http_client;
pub mod interactive_vm;
pub mod run_files;
pub(crate) mod util;
pub mod vm_deps;

/// Coarse JSON FFI entry point for all Engineering Tools workbenches
/// (HTTP Client, Dev Terminal, VM Deps, and Run Files).
#[uniffi::export]
pub fn en_tools_call(op: String, input_json: String) -> String {
    let result = if op.starts_with("http.") {
        http_client::dispatch(&op, &input_json)
    } else if op.starts_with("terminal.") {
        dev_terminal::dispatch(&op, &input_json)
    } else if op.starts_with("vm_deps.") {
        vm_deps::dispatch(&op, &input_json)
    } else if op.starts_with("run_files.") {
        run_files::dispatch(&op, &input_json)
    } else {
        Err(format!("unknown en_tools_call op: {op}"))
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
        let http = en_tools_call(
            "http.default_env_color".to_string(),
            r#"{"value":"prod"}"#.to_string(),
        );
        assert!(http.contains("red"));

        let term = en_tools_call(
            "terminal.resize_message".to_string(),
            r#"{"cols":120,"rows":36}"#.to_string(),
        );
        assert!(term.contains("resize"));

        let vm = en_tools_call(
            "vm_deps.format_bytes".to_string(),
            r#"{"value":1536}"#.to_string(),
        );
        assert!(vm.contains("1.5 KB"));

        let rf = en_tools_call(
            "run_files.language_for_path".to_string(),
            r#"{"path":"src/main.rs"}"#.to_string(),
        );
        assert!(rf.contains("rust"));

        let unknown = en_tools_call("nope.op".to_string(), "{}".to_string());
        assert!(unknown.contains("error"));
    }
}
