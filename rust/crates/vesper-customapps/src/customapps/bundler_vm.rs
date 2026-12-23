//! Isolated microVM npm dependency bundler for Custom Apps.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use uuid::Uuid;
use vesper_core::error::AppError;

use crate::customapps::bundler::{
    AppBundler, DefaultBundler, collect_app_css, is_builtin_package, ui_entry_wrapper,
};
use crate::customapps::manifest::{MAX_BUNDLE_BYTES, clean_posix_path};
use crate::customapps::nix::shell_quote;
use crate::customapps::vm::{VmAppSpec, VmBackend, VmExecRequest, VmFileWrite};

const VM_BUILD_TIMEOUT: Duration = Duration::from_secs(3 * 60);
const ALLOW_HOST_APP_BUILD_ENV: &str = "VESPER_ALLOW_HOST_APP_BUILD";
const VM_BUILD_ESBUILD_VERSION: &str = "0.28.2";
const VM_BUILD_REACT_VERSION: &str = "19.3.1";

/// Controls how [`bundle_ui`] builds a custom app's frontend bundle.
#[derive(Clone, Default)]
pub struct BundleUiOptions {
    pub vm: Option<Arc<dyn VmBackend>>,
    pub slug: String,
    pub node_binary: String,
    pub npm_binary: String,
    pub allow_host_fallback: bool,
    pub bundler: Option<Arc<dyn AppBundler>>,
}

pub fn host_app_build_allowed(explicit: bool) -> bool {
    explicit
        || std::env::var(ALLOW_HOST_APP_BUILD_ENV)
            .map(|v| v.trim() == "1")
            .unwrap_or(false)
}

/// Reports whether `manifest.dependencies` declares any npm package outside
/// Vesper's pre-bundled fast-tier runtime.
pub fn needs_vm_build(deps: &BTreeMap<String, String>) -> bool {
    deps.keys().any(|pkg| !is_builtin_package(pkg))
}

pub fn build_package_json(deps: &BTreeMap<String, String>) -> Result<Vec<u8>, AppError> {
    let mut merged = deps.clone();
    merged
        .entry("react".to_string())
        .or_insert_with(|| VM_BUILD_REACT_VERSION.to_string());
    merged
        .entry("react-dom".to_string())
        .or_insert_with(|| VM_BUILD_REACT_VERSION.to_string());
    let pkg = json!({
        "name": "vesper-custom-app-build",
        "version": "0.0.0",
        "private": true,
        "type": "module",
        "dependencies": merged,
        "devDependencies": {
            "esbuild": VM_BUILD_ESBUILD_VERSION
        }
    });
    serde_json::to_vec_pretty(&pkg).map_err(AppError::internal)
}

pub fn merge_app_and_bundled_css(files: &HashMap<String, String>, bundled_css: &str) -> String {
    let base = collect_app_css(files);
    let extra = bundled_css.trim();
    if extra.is_empty() {
        return base;
    }
    if base.is_empty() {
        return extra.to_string();
    }
    format!("{base}\n{extra}")
}

/// Compiles a custom app's frontend bundle. Built-in-only apps compile in
/// process; apps with extra npm dependencies compile inside an ephemeral
/// zero-data build microVM (failing closed if no VM backend is attached unless
/// `allow_host_fallback` / `VESPER_ALLOW_HOST_APP_BUILD=1` is set).
pub async fn bundle_ui(
    opts: &BundleUiOptions,
    entry: &str,
    deps: &BTreeMap<String, String>,
    files: &HashMap<String, String>,
) -> Result<(String, String), AppError> {
    let entry = clean_posix_path(entry.trim().trim_start_matches('/'));
    if !files.contains_key(&entry) {
        return Err(AppError::invalid(
            "manifest",
            format!("entry file {entry:?} not found"),
        ));
    }
    if !needs_vm_build(deps) {
        if let Some(ref b) = opts.bundler {
            return b.bundle_ui(&entry, files);
        }
        return DefaultBundler.bundle_ui(&entry, files);
    }
    if let Some(ref vm) = opts.vm {
        return bundle_ui_in_vm(vm, &opts.slug, &entry, deps, files).await;
    }
    if host_app_build_allowed(opts.allow_host_fallback) {
        return DefaultBundler.bundle_ui(&entry, files);
    }
    Err(AppError::conflict(
        "custom app npm dependency builds require an isolated microVM backend",
    ))
}

async fn bundle_ui_in_vm(
    vm: &Arc<dyn VmBackend>,
    slug: &str,
    entry: &str,
    deps: &BTreeMap<String, String>,
    files: &HashMap<String, String>,
) -> Result<(String, String), AppError> {
    let build_id = Uuid::now_v7();
    let slug = if slug.trim().is_empty() {
        "app-build"
    } else {
        slug.trim()
    };
    let spec = VmAppSpec {
        app_id: build_id,
        slug: format!("{slug}-build"),
        mounts: Default::default(),
        allow_public: false,
        allow_cache_upstream: true,
    };

    let build_dir = "/workspace/build";
    let pkg_json = build_package_json(deps)?;
    let mut writes = vec![
        VmFileWrite {
            path: format!("{build_dir}/package.json"),
            data: pkg_json,
            mode: 0o600,
        },
        VmFileWrite {
            path: format!("{build_dir}/_vesper_entry.tsx"),
            data: ui_entry_wrapper(entry).into_bytes(),
            mode: 0o600,
        },
        VmFileWrite {
            path: format!("{build_dir}/_vesper_build.mjs"),
            data: VM_BUILD_SCRIPT_JS.as_bytes().to_vec(),
            mode: 0o600,
        },
    ];
    let mut names: Vec<&String> = files.keys().collect();
    names.sort();
    for name in names {
        if let Some(src) = files.get(name) {
            writes.push(VmFileWrite {
                path: format!("{build_dir}/{name}"),
                data: src.as_bytes().to_vec(),
                mode: 0o600,
            });
        }
    }

    let script = format!(
        "set -e\ncd {}\nnpm install --ignore-scripts --no-audit --no-fund --prefer-offline --loglevel=error\nnode _vesper_build.mjs\n",
        shell_quote(build_dir)
    );
    let mut env = HashMap::new();
    env.insert("HOME".to_string(), "/tmp/vesper-build-home".to_string());
    env.insert("TMPDIR".to_string(), "/tmp".to_string());
    env.insert("NODE_ENV".to_string(), "production".to_string());
    env.insert("NODE_NO_WARNINGS".to_string(), "1".to_string());

    let res = async {
        let proc = vm
            .start_app_vm_process(VmExecRequest {
                app: spec.clone(),
                argv: vec!["/bin/sh".to_string(), "-c".to_string(), script],
                env,
                dir: "/workspace".to_string(),
                files: writes,
            })
            .await
            .map_err(|e| AppError::internal(format!("start npm build in VM: {e}")))?;
        let _ = proc.close_stdin().await;
        let exit_code = match tokio::time::timeout(VM_BUILD_TIMEOUT, proc.wait()).await {
            Ok(Ok(code)) => code,
            Ok(Err(e)) => {
                let _ = proc.close().await;
                return Err(AppError::internal(format!("VM npm build: {e}")));
            }
            Err(_) => {
                let _ = proc.kill(Duration::from_secs(2)).await;
                let _ = proc.close().await;
                return Err(AppError::invalid("files", "npm build timed out"));
            }
        };
        let stderr = proc.read_stderr().await.unwrap_or_default();
        let _ = proc.close().await;
        if exit_code != 0 {
            let msg = String::from_utf8_lossy(&stderr).trim().to_string();
            return Err(AppError::invalid(
                "files",
                format!("npm build failed (exit {exit_code}): {msg}"),
            ));
        }

        let js_bytes = vm
            .read_app_vm_file(
                spec.clone(),
                format!("{build_dir}/out/bundle.js"),
                (MAX_BUNDLE_BYTES + 1) as i64,
            )
            .await
            .map_err(|e| AppError::internal(format!("read built bundle.js: {e}")))?;
        let css_bytes = vm
            .read_app_vm_file(
                spec.clone(),
                format!("{build_dir}/out/bundle.css"),
                (MAX_BUNDLE_BYTES + 1) as i64,
            )
            .await
            .unwrap_or_default();

        let js_out = String::from_utf8_lossy(&js_bytes).into_owned();
        let css_out = merge_app_and_bundled_css(files, &String::from_utf8_lossy(&css_bytes));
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
    .await;

    let _ = vm.delete_app_vm(build_id).await;
    res
}

const VM_BUILD_SCRIPT_JS: &str = r#"import * as esbuild from "esbuild";
await esbuild.build({
  entryPoints: ["_vesper_entry.tsx"],
  bundle: true,
  format: "iife",
  target: "es2022",
  jsx: "automatic",
  jsxImportSource: "react",
  treeShaking: true,
  define: { "process.env.NODE_ENV": '"production"' },
  outfile: "out/bundle.js",
});
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn standalone_bundle_mounts_itself_without_a_build_vm() {
        let entry = "dist/app.bundle.js";
        let script = "document.getElementById('root').textContent = 'Ready';";
        let files = HashMap::from([
            (entry.to_owned(), script.to_owned()),
            (
                "app.tsx".to_owned(),
                "export default () => <main/>".to_owned(),
            ),
            (
                "server.ts".to_owned(),
                "export const server = {};".to_owned(),
            ),
            ("styles.css".to_owned(), "main {}".to_owned()),
        ]);
        let opts = BundleUiOptions::default();
        let deps = BTreeMap::from([("d3".to_owned(), "^7.9.0".to_owned())]);
        assert!(matches!(
            bundle_ui(&opts, entry, &deps, &files).await,
            Err(AppError::Conflict { .. })
        ));
        let (js, css) = bundle_ui(&opts, entry, &BTreeMap::new(), &files)
            .await
            .unwrap();
        assert_eq!(js, script);
        assert_eq!(css, "main {}");
    }

    #[tokio::test]
    async fn external_deps_fail_closed_without_vm() {
        let mut deps = BTreeMap::new();
        deps.insert("d3".to_string(), "^7.9.0".to_string());
        assert!(needs_vm_build(&deps));

        let mut files = HashMap::new();
        files.insert(
            "app.tsx".to_string(),
            "export default () => null;".to_string(),
        );

        let err = bundle_ui(&BundleUiOptions::default(), "app.tsx", &deps, &files)
            .await
            .unwrap_err();
        assert!(matches!(err, AppError::Conflict { .. }));
    }
}
