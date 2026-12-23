//! Custom App UI and MCP server bundler.
//!
//! Standalone UI bundles mount themselves. Other entries use the legacy source
//! wrapper unless a compiler is supplied through the AppBundler trait.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use vesper_core::error::AppError;

use crate::customapps::manifest::{MAX_BUNDLE_BYTES, clean_posix_path};

/// Pre-bundled fast-tier npm packages available without booting a build microVM.
pub fn builtin_packages() -> BTreeMap<&'static str, &'static str> {
    BTreeMap::from([
        ("react", "19.3.1"),
        ("react-dom", "19.3.1"),
        ("react-dom/client", "19.3.1"),
        ("react/jsx-runtime", "19.3.1"),
        ("react-is", "19.3.1"),
        ("recharts", "3.0.0"),
        ("@tanstack/react-table", "8.21.3"),
        ("lucide-react", "0.511.0"),
        ("clsx", "2.1.1"),
        ("@vesper/bridge", "1.0.0"),
    ])
}

pub fn is_builtin_package(pkg: &str) -> bool {
    builtin_packages().contains_key(pkg)
}

/// Concatenates app CSS files with `styles.css` first followed by remaining
/// `.css` files in lexicographic order.
pub fn collect_app_css(files: &HashMap<String, String>) -> String {
    let mut order: Vec<&str> = Vec::new();
    if files.contains_key("styles.css") {
        order.push("styles.css");
    }
    let mut other: Vec<&str> = files
        .keys()
        .map(String::as_str)
        .filter(|name| {
            *name != "styles.css"
                && Path::new(name)
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("css"))
        })
        .collect();
    other.sort_unstable();
    order.extend(other);

    let mut out = String::new();
    for (i, name) in order.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        if let Some(content) = files.get(*name) {
            out.push_str(content);
        }
    }
    out
}

pub fn ui_entry_wrapper(entry: &str) -> String {
    format!(
        r##"import * as React from "react";
import {{ createRoot }} from "react-dom/client";
import * as EntryMod from "./{entry}";

class __VesperErrorBoundary extends React.Component {{
  constructor(props) {{
    super(props);
    this.state = {{ error: null }};
  }}
  static getDerivedStateFromError(error) {{
    return {{ error }};
  }}
  componentDidCatch(error) {{
    const msg = (error && error.message) || String(error || "Render error");
    try {{
      window.parent.postMessage({{ channel: "vesper:custom-app", id: "", type: "app-error", payload: {{ message: msg }} }}, "*");
    }} catch {{}}
  }}
  render() {{
    if (this.state.error) {{
      return React.createElement(
        "div",
        {{ style: {{ padding: "20px", fontFamily: "var(--font-mono, monospace)", fontSize: "13px", color: "#ef4444" }} }},
        "App render error: " + ((this.state.error && this.state.error.message) || String(this.state.error))
      );
    }}
    return this.props.children;
  }}
}}

const rootEl = document.getElementById("root");
const RootComp = EntryMod.default || EntryMod.App;
if (rootEl && rootEl.childNodes.length === 0 && typeof RootComp === "function") {{
  createRoot(rootEl).render(
    React.createElement(__VesperErrorBoundary, null, React.createElement(RootComp, null))
  );
}}
"##
    )
}

pub fn mcp_entry_wrapper(entry: &str) -> String {
    format!(
        "const {{ __hardenAndRun }} = require(\"@vesper/server\");\n__hardenAndRun(() => require(\"./{entry}\"));\n"
    )
}

/// Pluggable bundler seam.
pub trait AppBundler: Send + Sync {
    fn bundle_ui(
        &self,
        entry: &str,
        files: &HashMap<String, String>,
    ) -> Result<(String, String), AppError>;

    fn bundle_mcp_server(
        &self,
        entry: &str,
        files: &HashMap<String, String>,
    ) -> Result<String, AppError>;
}

/// Default bundler: validates entry/files/size, collects CSS, and emits a
/// deterministic bundle in process.
#[derive(Debug, Default, Clone)]
pub struct DefaultBundler;

impl AppBundler for DefaultBundler {
    fn bundle_ui(
        &self,
        entry: &str,
        files: &HashMap<String, String>,
    ) -> Result<(String, String), AppError> {
        bundle(entry, files)
    }

    fn bundle_mcp_server(
        &self,
        entry: &str,
        files: &HashMap<String, String>,
    ) -> Result<String, AppError> {
        bundle_mcp_server(entry, files)
    }
}

pub(super) const LEGACY_PREFIX: &str = "(() => {\n// vesper-custom-app bundle\n";
pub(super) const STANDALONE_SUFFIX: &str = ".bundle.js";

/// Packages a custom app's fast-tier UI (built-in packages only).
pub fn bundle(entry: &str, files: &HashMap<String, String>) -> Result<(String, String), AppError> {
    let entry = clean_posix_path(entry.trim().trim_start_matches('/'));
    let Some(entry_src) = files.get(&entry) else {
        return Err(AppError::invalid(
            "manifest",
            format!("entry file {entry:?} not found"),
        ));
    };

    let css_out = collect_app_css(files);
    let js_out = if entry.ends_with(STANDALONE_SUFFIX) {
        // The authored sources can coexist with their build output for later edits.
        entry_src.clone()
    } else {
        wrap_sources(&entry, entry_src, files)
    };

    if js_out.len() + css_out.len() > MAX_BUNDLE_BYTES {
        return Err(AppError::invalid(
            "files",
            format!(
                "compiled bundle exceeds {} MB limit",
                MAX_BUNDLE_BYTES >> 20
            ),
        ));
    }
    Ok((js_out, css_out))
}

fn wrap_sources(entry: &str, entry_src: &str, files: &HashMap<String, String>) -> String {
    let mut js_out = String::from(LEGACY_PREFIX);
    let mut sorted_names: Vec<&String> = files.keys().collect();
    sorted_names.sort();
    for name in sorted_names {
        if name == entry || name.ends_with(".css") || name.ends_with(".sql") {
            continue;
        }
        if let Some(src) = files.get(name) {
            js_out.push_str(&format!("// file: {name}\n{src}\n"));
        }
    }
    js_out.push_str(&format!("// entry: {entry}\n{entry_src}\n"));
    js_out.push_str(&format!(
        "// wrapper\n{}\n}})();\n",
        ui_entry_wrapper(entry)
    ));

    js_out
}

/// Compiles a custom app's server-side MCP entrypoint (`server.ts` / `server.js`).
pub fn bundle_mcp_server(entry: &str, files: &HashMap<String, String>) -> Result<String, AppError> {
    let entry = clean_posix_path(entry.trim().trim_start_matches('/'));
    let Some(entry_src) = files.get(&entry) else {
        return Err(AppError::invalid(
            "manifest",
            format!("mcp_entry file {entry:?} not found"),
        ));
    };

    let js_out = format!(
        "// vesper-custom-app-mcp bundle\n// entry: {entry}\n{entry_src}\n{}\n",
        mcp_entry_wrapper(&entry)
    );
    if js_out.len() > MAX_BUNDLE_BYTES {
        return Err(AppError::invalid(
            "files",
            format!(
                "compiled MCP bundle exceeds {} MB limit",
                MAX_BUNDLE_BYTES >> 20
            ),
        ));
    }
    Ok(js_out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collect_css_orders_styles_first() {
        let mut files = HashMap::new();
        files.insert("b.css".to_string(), ".b{}".to_string());
        files.insert("styles.css".to_string(), ".base{}".to_string());
        files.insert("a.css".to_string(), ".a{}".to_string());
        files.insert(
            "app.tsx".to_string(),
            "export default () => null;".to_string(),
        );

        assert_eq!(collect_app_css(&files), ".base{}\n.a{}\n.b{}");
        let (js, css) = bundle("app.tsx", &files).unwrap();
        assert!(js.contains("export default () => null;"));
        assert_eq!(css, ".base{}\n.a{}\n.b{}");
    }
}
