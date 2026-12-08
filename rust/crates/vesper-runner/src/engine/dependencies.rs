//! Dependency setup script, shared caches and environment-report parsing.
//!
//! Ported from `server/internal/runner/dependencies.go`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use super::backend::{Fake, abs_path, shell_quote};
use super::execution::Ctx;
use super::runner_lifecycle::{RunCtx, Runner};

/// The setup program, embedded from `dependencies.py` (shared with the Go server).
pub const DEPENDENCY_SETUP: &str =
    include_str!("../../../../../server/internal/runner/dependencies.py");

/// Dependency setup is opt-in through a versioned file in the checkout. The
/// runner owns execution, including for read-only delegated agents.
pub fn dependency_setup_script() -> String {
    format!("python3 -c {}\n", shell_quote(DEPENDENCY_SETUP))
}

/// Leaves Playwright's browsers to the first browser test: a coding chat's
/// reply waits for its setup, a new chat's workspace would download Chromium
/// (about 700 MB) every time, and most chats never open a browser. Playwright's
/// own error names the install command.
pub fn chat_dependency_setup_script() -> String {
    format!(
        "VESPER_PLAYWRIGHT_BROWSERS=on-demand {}",
        dependency_setup_script()
    )
}

/// Supplies a persistent cache shared by this runner's workspaces. Package
/// installations remain checkout-local; download, browser and Go build caches
/// are shared, so a new chat doesn't compile its dependencies from scratch.
/// These caches are intended for one trusted user's projects.
pub trait CacheBackend {
    fn dependency_cache_dir(&self) -> String;
}

impl Fake {
    pub(crate) fn dependency_cache_path(&self) -> PathBuf {
        abs_path(&self.dir.join("cache"))
    }
}

impl CacheBackend for Fake {
    fn dependency_cache_dir(&self) -> String {
        self.dependency_cache_path().to_string_lossy().into_owned()
    }
}

/// The cache locations of the toolchains, as environment for a process.
pub fn dependency_env(cache: &str, _workspace: &str) -> HashMap<String, String> {
    let join = |name: &str| Path::new(cache).join(name).to_string_lossy().into_owned();
    HashMap::from([
        ("GOMODCACHE".to_string(), join("go-mod")),
        ("GOCACHE".to_string(), join("go-build")),
        ("npm_config_cache".to_string(), join("npm")),
        ("PLAYWRIGHT_BROWSERS_PATH".to_string(), join("playwright")),
    ])
}

/// Strips machine-readable setup metadata from the human log: returns the log
/// without those lines and the reports they carried. With `failed`, a report
/// that isn't already failed is marked failed. Lines that aren't valid JSON
/// objects are dropped.
pub fn extract_environment_reports(
    output: &str,
    failed: bool,
) -> (String, Vec<Map<String, Value>>) {
    const PREFIX: &str = "VESPER_ENVIRONMENT=";
    const LEGACY_PREFIX: &str = "LAZYAGENTS_ENVIRONMENT=";
    let mut log: Vec<&str> = Vec::new();
    let mut reports = Vec::new();
    for line in output.split('\n') {
        let raw = if let Some(r) = line.strip_prefix(PREFIX) {
            r
        } else if let Some(r) = line.strip_prefix(LEGACY_PREFIX) {
            r
        } else {
            log.push(line);
            continue;
        };
        let Ok(Value::Object(mut report)) = serde_json::from_str::<Value>(raw) else {
            continue;
        };
        if failed && report.get("status") != Some(&Value::String("failed".into())) {
            report.insert("status".into(), "failed".into());
            report.insert(
                "error".into(),
                "Workspace setup failed after dependency preparation. Open the run log for details."
                    .into(),
            );
        }
        reports.push(report);
    }
    (log.join("\n"), reports)
}

impl Runner {
    /// Records each environment report setup printed as a lifecycle event
    /// and returns the log without them (Go `recordEnvironment`).
    pub async fn record_environment(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        output: &str,
        failed: bool,
    ) -> String {
        let (log, reports) = extract_environment_reports(output, failed);
        for report in reports {
            self.event(
                ctx,
                c.run.id,
                "lifecycle",
                json!({"state": "environment_snapshot", "runner_id": self.cfg.id,
                    "backend": self.backend.name(), "report": report}),
            )
            .await;
        }
        log
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::backend::{Backend, ExecSpec};
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;
    use tokio::io::AsyncReadExt;
    use tokio_util::sync::CancellationToken;

    fn write(root: &Path, name: &str, content: &str, mode: u32) {
        let p = root.join(name);
        std::fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
        std::fs::write(&p, content).expect("write");
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode)).expect("chmod");
    }

    fn path_with(bin: &Path) -> String {
        format!(
            "{}:{}",
            bin.display(),
            std::env::var("PATH").unwrap_or_default()
        )
    }

    fn read_report(out: &str) -> Value {
        for line in out.lines() {
            if let Some(v) = line.strip_prefix("VESPER_ENVIRONMENT=") {
                return serde_json::from_str(v).expect("report json");
            }
        }
        panic!("environment snapshot missing");
    }

    #[test]
    fn dependency_setup() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path();
        let bin = root.join("bin");
        for d in ["bin", ".vesper", "web", "server"] {
            std::fs::create_dir_all(root.join(d)).expect("mkdir");
        }
        write(root, "bin/node", "#!/bin/sh\necho v24\n", 0o755);
        write(
            root,
            "bin/npm",
            "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 11; else echo install >> ../installs; mkdir -p node_modules; fi\n",
            0o755,
        );
        write(
            root,
            "bin/go",
            "#!/bin/sh\necho download >> ../downloads\n",
            0o755,
        );
        write(root, "server/go.mod", "module test\n", 0o755);
        write(
            root,
            "web/package.json",
            r#"{"dependencies":{"example":"^1.0.0"}}"#,
            0o755,
        );
        write(
            root,
            "web/package-lock.json",
            r#"{"packages":{"node_modules/example":{"version":"1.2.3"}}}"#,
            0o755,
        );
        write(
            root,
            ".vesper/deps.json",
            r#"{"version":1,"required_tools":["go","npm"],"go_modules":["server"],"npm_projects":["web"]}"#,
            0o755,
        );
        let run = || {
            let o = Command::new("python3")
                .args(["-c", DEPENDENCY_SETUP])
                .current_dir(root)
                .env("PATH", path_with(&bin))
                .env("GOMODCACHE", root.join("cache").join("go-mod"))
                .output()
                .expect("python3");
            let mut s = String::from_utf8_lossy(&o.stdout).into_owned();
            s.push_str(&String::from_utf8_lossy(&o.stderr));
            (o.status.success(), s)
        };
        let mut last = Value::Null;
        for _ in 0..2 {
            let (ok, out) = run();
            assert!(ok, "{out}");
            last = read_report(&out);
        }
        assert_eq!(last["status"], "ready");
        assert_eq!(last["manifest"], ".vesper/deps.json");
        assert_eq!(last["tools"].as_array().expect("tools").len(), 2);
        let packages = last["packages"].as_array().expect("packages");
        assert_eq!(packages.len(), 1);
        assert_eq!(packages[0]["version"], "1.2.3");
        let caches = last["caches"].as_array().expect("caches");
        assert!(!caches.is_empty() && caches[0]["shared"] == true);
        assert_eq!(
            std::fs::read_to_string(root.join("installs")).expect("installs"),
            "install\n",
            "reinstalled unchanged lock"
        );
        write(root, "web/package-lock.json", r#"{"changed":true}"#, 0o755);
        let (ok, out) = run();
        assert!(ok, "{out}");
        assert_eq!(
            std::fs::read_to_string(root.join("installs")).expect("installs"),
            "install\ninstall\n",
            "did not refresh changed lock"
        );
        // Legacy .lazyagents-deps.json fallback keeps older repos working.
        std::fs::remove_file(root.join(".vesper/deps.json")).expect("rm");
        write(
            root,
            ".lazyagents-deps.json",
            r#"{"version":1,"required_tools":["go"]}"#,
            0o755,
        );
        let (ok, out) = run();
        assert!(ok, "legacy fallback: {out}");
        let rep = read_report(&out);
        assert_eq!(rep["status"], "ready");
        assert_eq!(rep["manifest"], ".lazyagents-deps.json");
        std::fs::remove_file(root.join(".lazyagents-deps.json")).expect("rm");

        write(
            root,
            ".vesper/deps.json",
            r#"{"version":1,"required_tools":["not-a-real-tool-vesper"]}"#,
            0o755,
        );
        let (ok, out) = run();
        assert!(!ok && out.contains("missing required tool"), "{out}");
        let failed = read_report(&out);
        assert_eq!(failed["status"], "failed");
        assert!(!failed["error"].is_null());
        write(
            root,
            ".vesper/deps.json",
            r#"{"version":1,"npm_projects":["../escape"]}"#,
            0o755,
        );
        let (ok, out) = run();
        assert!(!ok && out.contains("inside the checkout"), "{out}");
        write(
            root,
            ".vesper/deps.json",
            r#"{"version":1,"npm_projects":["web"]}"#,
            0o755,
        );
        write(
            root,
            "bin/npm",
            "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 12; else exit 42; fi\n",
            0o755,
        );
        let (ok, out) = run();
        assert!(!ok && out.contains("Environment setup failed"), "{out}");
    }

    #[tokio::test]
    async fn local_dependency_caches_are_shared_across_workspaces() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let l = Fake::new(tmp.path());
        let ctx = CancellationToken::new();
        for id in ["one", "two"] {
            l.ensure_workspace(&ctx, id).await.expect("ensure");
            let spec = ExecSpec {
                argv: vec![
                    "sh".into(),
                    "-c".into(),
                    r#"printf '%s\n' "$GOMODCACHE" "$GOCACHE" "$npm_config_cache" "$PLAYWRIGHT_BROWSERS_PATH""#.into(),
                ],
                ..ExecSpec::default()
            };
            let p = l.start(&ctx, id, spec).await.expect("start");
            let mut out = String::new();
            p.take_stdout()
                .expect("stdout")
                .read_to_string(&mut out)
                .await
                .expect("read");
            assert_eq!(p.wait().await.expect("wait"), 0);
            p.close();
            let lines: Vec<&str> = out.trim().split('\n').collect();
            let cache = PathBuf::from(l.dependency_cache_dir());
            assert_eq!(lines.len(), 4, "{lines:?}");
            assert_eq!(lines[0], cache.join("go-mod").to_string_lossy());
            assert_eq!(lines[1], cache.join("go-build").to_string_lossy());
        }
    }

    #[test]
    fn chat_dependency_setup_leaves_browsers_to_first_use() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path();
        let bin = root.join("bin");
        std::fs::create_dir_all(root.join("web/node_modules/playwright")).expect("mkdir");
        std::fs::create_dir_all(&bin).expect("mkdir");
        std::fs::create_dir_all(root.join(".vesper")).expect("mkdir");
        write(
            root,
            "bin/node",
            "#!/bin/sh\nif [ \"$1\" = --version ]; then echo v24; else echo \"$2 $3\" >> \"$BROWSER_LOG\"; fi\n",
            0o755,
        );
        write(root, "bin/npm", "#!/bin/sh\necho 11\n", 0o755);
        write(root, "web/package.json", "{}", 0o644);
        write(root, "web/package-lock.json", "{}", 0o644);
        write(root, "web/node_modules/playwright/cli.js", "", 0o644);
        write(
            root,
            ".vesper/deps.json",
            r#"{"version":1,"npm_projects":["web"],"playwright":["web"]}"#,
            0o644,
        );
        let browser_log = root.join("browsers");
        let run = |script: String| {
            let o = Command::new("sh")
                .args(["-c", &script])
                .current_dir(root)
                .env("PATH", path_with(&bin))
                .env("BROWSER_LOG", &browser_log)
                .output()
                .expect("sh");
            let mut s = String::from_utf8_lossy(&o.stdout).into_owned();
            s.push_str(&String::from_utf8_lossy(&o.stderr));
            assert!(
                o.status.success() && s.contains("dependencies ready"),
                "{s}"
            );
            s
        };
        let out = run(chat_dependency_setup_script());
        assert!(
            !browser_log.exists(),
            "a chat's setup installed Playwright's browsers"
        );
        assert!(out.contains("npx playwright install chromium"), "{out}");
        run(dependency_setup_script());
        assert_eq!(
            std::fs::read_to_string(&browser_log).expect("log"),
            "install chromium\n"
        );
    }

    #[test]
    fn environment_reports_are_stripped_from_the_log() {
        let out = "a\nVESPER_ENVIRONMENT={\"status\":\"ready\"}\nLAZYAGENTS_ENVIRONMENT=null\nVESPER_ENVIRONMENT=nope\nb";
        let (log, reports) = extract_environment_reports(out, true);
        assert_eq!(log, "a\nb");
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0]["status"], "failed");
        assert!(
            reports[0]["error"]
                .as_str()
                .expect("error")
                .starts_with("Workspace setup failed")
        );
    }
}
