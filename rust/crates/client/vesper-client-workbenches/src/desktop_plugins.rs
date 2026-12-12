//! Portable desktop-hosted MCP plugin engine shared across native shells (macOS, Linux, Windows):
//! variable interpolation, command resolution for all four source types, canonical SHA-256 bundle
//! integrity hashing, safe relative path validation, write-tool classification, and WS URL/backoff.

use std::collections::{BTreeMap, HashMap};

use sha2::{Digest, Sha256};

const READ_ONLY_PREFIXES: &[&str] = &[
    "get_",
    "list_",
    "read_",
    "search_",
    "tail_",
    "capture_",
    "inspect_",
    "describe_",
    "fetch_",
    "find_",
    "show_",
];

/// Portable launch specification for a desktop-hosted MCP plugin.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct WbDesktopPluginLaunchSpec {
    pub command: String,
    pub args: Vec<String>,
    pub env: HashMap<String, String>,
    pub flake_ref: Option<String>,
    pub package_spec: Option<String>,
    pub working_dir: Option<String>,
    pub idle_timeout_sec: Option<i32>,
    pub requested_capabilities: Vec<String>,
}

/// Result of resolving a desktop plugin's launch command and environment.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum WbDesktopPluginResolveResult {
    Ok {
        executable: String,
        arguments: Vec<String>,
        environment: HashMap<String, String>,
        working_directory: Option<String>,
    },
    Err {
        code: String,
        message: String,
    },
}

/// Replaces `${WORKTREE_LOCAL_PATH}` and `${WORKSPACE_PATH}` in a single non-recursive pass.
#[uniffi::export]
pub fn wb_desktop_plugin_interpolate_vars(
    input: String,
    variables: HashMap<String, String>,
) -> String {
    if !input.contains("${") || variables.is_empty() {
        return input;
    }
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'$'
            && i + 1 < bytes.len()
            && bytes[i + 1] == b'{'
            && let Some(rel_end) = input[i + 2..].find('}')
            && let Some(val) = variables.get(&input[i + 2..i + 2 + rel_end])
        {
            out.push_str(val);
            i = i + 2 + rel_end + 1;
            continue;
        }
        let ch = input[i..].chars().next().unwrap_or_default();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Resolves executable, arguments, environment, and working directory for a desktop plugin.
///
/// `default_bundle_entry` is an optional default entry filename discovered in `bundle_dir`
/// (e.g. `"server.js"`, `"server.ts"`, `"server.py"`), kept pure so Rust never touches the FS.
#[uniffi::export]
pub fn wb_desktop_plugin_resolve_command(
    source_type: String,
    spec: WbDesktopPluginLaunchSpec,
    bundle_dir: Option<String>,
    default_bundle_entry: Option<String>,
    variables: HashMap<String, String>,
) -> WbDesktopPluginResolveResult {
    let interpolated_args: Vec<String> = spec
        .args
        .iter()
        .map(|a| wb_desktop_plugin_interpolate_vars(a.clone(), variables.clone()))
        .collect();
    let interpolated_env: HashMap<String, String> = spec
        .env
        .iter()
        .map(|(k, v)| {
            (
                k.clone(),
                wb_desktop_plugin_interpolate_vars(v.clone(), variables.clone()),
            )
        })
        .collect();
    let explicit_wd = spec
        .working_dir
        .as_deref()
        .map(|w| wb_desktop_plugin_interpolate_vars(w.to_owned(), variables.clone()))
        .map(|w| w.trim().to_owned())
        .filter(|w| !w.is_empty());

    let raw_cmd = wb_desktop_plugin_interpolate_vars(spec.command.clone(), variables.clone())
        .trim()
        .to_owned();

    match source_type.as_str() {
        "local_binary" | "" => {
            if raw_cmd.is_empty() {
                return WbDesktopPluginResolveResult::Err {
                    code: "invalid_command".to_owned(),
                    message: "local_binary plugin requires a non-empty command".to_owned(),
                };
            }
            let (executable, arguments) = split_executable(&raw_cmd, interpolated_args);
            WbDesktopPluginResolveResult::Ok {
                executable,
                arguments,
                environment: interpolated_env,
                working_directory: explicit_wd.or(bundle_dir),
            }
        }
        "npx_uvx" => {
            let pkg = spec
                .package_spec
                .as_deref()
                .map(|p| wb_desktop_plugin_interpolate_vars(p.to_owned(), variables.clone()))
                .map(|p| p.trim().to_owned())
                .filter(|p| !p.is_empty());
            if let Some(package) = pkg {
                let runner = if raw_cmd.eq_ignore_ascii_case("uvx") {
                    "uvx"
                } else {
                    "npx"
                };
                let mut arguments = if runner == "uvx" {
                    vec!["uvx".to_owned(), package]
                } else {
                    vec!["npx".to_owned(), "-y".to_owned(), package]
                };
                arguments.extend(interpolated_args);
                WbDesktopPluginResolveResult::Ok {
                    executable: "/usr/bin/env".to_owned(),
                    arguments,
                    environment: interpolated_env,
                    working_directory: explicit_wd.or(bundle_dir),
                }
            } else if !raw_cmd.is_empty() {
                let (executable, arguments) = split_executable(&raw_cmd, interpolated_args);
                WbDesktopPluginResolveResult::Ok {
                    executable,
                    arguments,
                    environment: interpolated_env,
                    working_directory: explicit_wd.or(bundle_dir),
                }
            } else {
                WbDesktopPluginResolveResult::Err {
                    code: "missing_package_spec".to_owned(),
                    message: "npx_uvx plugin requires a non-empty package_spec or command."
                        .to_owned(),
                }
            }
        }
        "nix_flake" => {
            let flake_ref = spec
                .flake_ref
                .as_deref()
                .map(|f| wb_desktop_plugin_interpolate_vars(f.to_owned(), variables.clone()))
                .map(|f| f.trim().to_owned())
                .filter(|f| !f.is_empty());
            let Some(flake) = flake_ref else {
                return WbDesktopPluginResolveResult::Err {
                    code: "missing_flake_ref".to_owned(),
                    message: "nix_flake plugin requires a non-empty flake_ref.".to_owned(),
                };
            };
            let mut arguments = vec!["nix".to_owned(), "run".to_owned(), flake, "--".to_owned()];
            arguments.extend(interpolated_args);
            WbDesktopPluginResolveResult::Ok {
                executable: "/usr/bin/env".to_owned(),
                arguments,
                environment: interpolated_env,
                working_directory: explicit_wd.or(bundle_dir),
            }
        }
        "scripted_bundle" => {
            let Some(dir) = bundle_dir else {
                return WbDesktopPluginResolveResult::Err {
                    code: "missing_bundle_directory".to_owned(),
                    message: "scripted_bundle plugin requires a bundle directory.".to_owned(),
                };
            };
            let working_directory = explicit_wd.or(Some(dir));
            if !raw_cmd.is_empty() {
                let (executable, arguments) = split_executable(&raw_cmd, interpolated_args);
                return WbDesktopPluginResolveResult::Ok {
                    executable,
                    arguments,
                    environment: interpolated_env,
                    working_directory,
                };
            }
            let mut arguments = match default_bundle_entry.as_deref() {
                Some("server.ts") => {
                    vec!["npx".to_owned(), "tsx".to_owned(), "server.ts".to_owned()]
                }
                Some("server.py") => vec!["python3".to_owned(), "server.py".to_owned()],
                Some(other) if other.ends_with(".py") => {
                    vec!["python3".to_owned(), other.to_owned()]
                }
                Some(other) if other.ends_with(".ts") => {
                    vec!["npx".to_owned(), "tsx".to_owned(), other.to_owned()]
                }
                Some(other) => vec!["node".to_owned(), other.to_owned()],
                None => vec!["node".to_owned(), "server.js".to_owned()],
            };
            arguments.extend(interpolated_args);
            WbDesktopPluginResolveResult::Ok {
                executable: "/usr/bin/env".to_owned(),
                arguments,
                environment: interpolated_env,
                working_directory,
            }
        }
        other => WbDesktopPluginResolveResult::Err {
            code: "unsupported_source_type".to_owned(),
            message: format!("Unsupported desktop plugin source type: {other}"),
        },
    }
}

fn split_executable(command: &str, args: Vec<String>) -> (String, Vec<String>) {
    if command.starts_with('/') {
        (command.to_owned(), args)
    } else {
        let mut all = Vec::with_capacity(args.len() + 1);
        all.push(command.to_owned());
        all.extend(args);
        ("/usr/bin/env".to_owned(), all)
    }
}

/// Computes the canonical lowercase hex SHA-256 digest matching the server's
/// `vesper-mcp-bundle-v1` framing (`vesper-comms/src/connectors/bundle.rs`).
#[uniffi::export]
pub fn wb_desktop_plugin_compute_bundle_sha256(
    spec: WbDesktopPluginLaunchSpec,
    files: HashMap<String, String>,
) -> String {
    let sorted: BTreeMap<String, String> = files.into_iter().collect();
    let mut hasher = Sha256::new();
    hasher.update(b"vesper-mcp-bundle-v1\n");
    for (path, content) in &sorted {
        hasher.update(b"file:");
        hasher.update(path.as_bytes());
        hasher.update(b"\n");
        hasher.update(content.len().to_string().as_bytes());
        hasher.update(b"\n");
        hasher.update(content.as_bytes());
        hasher.update(b"\n");
    }
    hasher.update(b"command:");
    hasher.update(spec.command.as_bytes());
    hasher.update(b"\n");
    hasher.update(b"args:");
    hasher.update(spec.args.join("\0").as_bytes());
    hasher.update(b"\n");
    hasher.update(b"flake_ref:");
    hasher.update(spec.flake_ref.as_deref().unwrap_or("").as_bytes());
    hasher.update(b"\n");
    hasher.update(b"package_spec:");
    hasher.update(spec.package_spec.as_deref().unwrap_or("").as_bytes());
    hasher.update(b"\n");
    hex::encode(hasher.finalize())
}

/// Validates that `path` is a safe relative path inside a bundle directory.
#[uniffi::export]
pub fn wb_desktop_plugin_validate_bundle_path(path: String) -> bool {
    if path.is_empty()
        || path.as_bytes().contains(&0)
        || path.starts_with('/')
        || path.contains('\\')
    {
        return false;
    }
    let parts: Vec<&str> = path.split('/').collect();
    if parts.is_empty() {
        return false;
    }
    parts
        .into_iter()
        .all(|c| !c.is_empty() && c != "." && c != "..")
}

/// Classifies whether an MCP tool should be treated as a write tool (`Ask` by default).
#[uniffi::export]
pub fn wb_desktop_plugin_classify_write_tool(name: String, read_only_hint: Option<bool>) -> bool {
    if let Some(ro) = read_only_hint {
        return !ro;
    }
    let lower = name.trim().to_ascii_lowercase();
    !READ_ONLY_PREFIXES.iter().any(|p| lower.starts_with(p))
}

/// Converts a Vesper HTTP(S) base URL into the `/api/v1/desktop-plugins/ws` WebSocket URL,
/// replacing any path suffix on `base_url`.
#[uniffi::export]
pub fn wb_desktop_plugin_ws_url(base_url: String) -> Option<String> {
    let trimmed = base_url.trim();
    let (ws_scheme, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        ("wss", r)
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        ("ws", r)
    } else if let Some(r) = trimmed.strip_prefix("wss://") {
        ("wss", r)
    } else {
        ("ws", trimmed.strip_prefix("ws://")?)
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() {
        return None;
    }
    Some(format!(
        "{ws_scheme}://{authority}/api/v1/desktop-plugins/ws"
    ))
}

/// Capped exponential reconnect backoff in seconds (`1s -> 2s -> 4s -> 8s -> 16s -> 30s`).
#[uniffi::export]
pub fn wb_desktop_plugin_reconnect_backoff_secs(attempt: u32) -> f64 {
    let clamped = attempt.min(5);
    let secs = (1u32 << clamped) as f64;
    secs.min(30.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_known_server_vector() {
        let spec = WbDesktopPluginLaunchSpec {
            command: "node".to_owned(),
            args: vec!["server.js".to_owned(), "--port=8080".to_owned()],
            env: HashMap::new(),
            flake_ref: None,
            package_spec: None,
            working_dir: None,
            idle_timeout_sec: None,
            requested_capabilities: vec![],
        };
        let mut files = HashMap::new();
        files.insert("server.js".to_owned(), "console.log(\"hi\");\n".to_owned());
        files.insert("a/util.js".to_owned(), "export const x = 1;\n".to_owned());
        let h1 = wb_desktop_plugin_compute_bundle_sha256(spec.clone(), files.clone());
        assert_eq!(
            h1,
            "afaf2062b1fc6096dfed14cec3d5a575d0bdd33e3649b04f7040e3b9d4d89eb9"
        );
        assert_eq!(h1, wb_desktop_plugin_compute_bundle_sha256(spec, files));
    }

    #[test]
    fn interpolation_is_single_pass() {
        let mut vars = HashMap::new();
        vars.insert(
            "WORKTREE_LOCAL_PATH".to_owned(),
            "${WORKSPACE_PATH}".to_owned(),
        );
        vars.insert("WORKSPACE_PATH".to_owned(), "/nope".to_owned());
        assert_eq!(
            wb_desktop_plugin_interpolate_vars("${WORKTREE_LOCAL_PATH}".to_owned(), vars),
            "${WORKSPACE_PATH}"
        );
    }

    #[test]
    fn bundle_path_rejects_traversal() {
        assert!(wb_desktop_plugin_validate_bundle_path(
            "src/server.ts".to_owned()
        ));
        assert!(!wb_desktop_plugin_validate_bundle_path(
            "../escape.js".to_owned()
        ));
        assert!(!wb_desktop_plugin_validate_bundle_path(
            "/etc/passwd".to_owned()
        ));
        assert!(!wb_desktop_plugin_validate_bundle_path("a\\b".to_owned()));
    }

    #[test]
    fn write_tool_classification_respects_hint_and_prefixes() {
        assert!(!wb_desktop_plugin_classify_write_tool(
            "delete_all".to_owned(),
            Some(true)
        ));
        assert!(wb_desktop_plugin_classify_write_tool(
            "list_files".to_owned(),
            Some(false)
        ));
        assert!(!wb_desktop_plugin_classify_write_tool(
            "tail_logs".to_owned(),
            None
        ));
        assert!(wb_desktop_plugin_classify_write_tool(
            "run_scene".to_owned(),
            None
        ));
    }

    #[test]
    fn ws_url_and_backoff() {
        assert_eq!(
            wb_desktop_plugin_ws_url("https://vesper.local:8443/".to_owned()).as_deref(),
            Some("wss://vesper.local:8443/api/v1/desktop-plugins/ws")
        );
        assert_eq!(wb_desktop_plugin_reconnect_backoff_secs(0), 1.0);
        assert_eq!(wb_desktop_plugin_reconnect_backoff_secs(5), 30.0);
        assert_eq!(wb_desktop_plugin_reconnect_backoff_secs(99), 30.0);
    }
}
