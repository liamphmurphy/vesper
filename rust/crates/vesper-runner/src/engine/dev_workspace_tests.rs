use std::io;
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use uuid::Uuid;
use vesper_core::auth::SESSION_COOKIE;

use super::*;
use crate::engine::microvm_backend::{MicroVm, MicroVmConfig};
use crate::engine::sandbox_shared::{DevPty, DevWorkspaceBackend, ScriptOutcome};

#[test]
fn parse_arch_cases() {
    let cases = [
        ("nix done\nx86_64\n", "x86_64-linux"),
        ("nix done\naarch64\n", "aarch64-linux"),
        ("arm64\n", "aarch64-linux"),
        ("mips\n", ""),
        ("", ""),
    ];
    for (input, want) in cases {
        assert_eq!(parse_arch(input), want, "parse_arch({input:?})");
    }
}

struct RejectAllAuth;

impl TerminalAuth for RejectAllAuth {
    fn valid_session<'a>(&'a self, _token: &'a str) -> BoxFuture<'a, bool> {
        Box::pin(async { false })
    }
}

fn noop_open_pty() -> OpenPtyFn {
    Arc::new(|_cancel, _cols, _rows| {
        Box::pin(async { Err(io::Error::other("not expected to open pty")) })
    })
}

#[tokio::test]
async fn dev_workspace_handler_rejects_unauthenticated() {
    let app = terminal_router(
        vec!["http://localhost:8080".to_string()],
        Some(Arc::new(RejectAllAuth)),
        "[vesper] failed to attach terminal: ",
        noop_open_pty(),
    );
    let resp = app
        .oneshot(
            Request::builder()
                .uri("/ws")
                .header("origin", "http://localhost:8080")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

// The session cookie is SameSite=Strict, so a playground on a neighbouring
// port of the same host still sends it: only Vesper's pages may connect.
#[tokio::test]
async fn dev_workspace_handler_rejects_other_origins() {
    for origin in ["", "http://localhost:8091", "https://evil.example"] {
        let app = terminal_router(
            vec!["http://localhost:8080".to_string()],
            Some(Arc::new(RejectAllAuth)),
            "[vesper] failed to attach terminal: ",
            noop_open_pty(),
        );
        let mut req = Request::builder()
            .uri("/ws")
            .header("cookie", format!("{SESSION_COOKIE}=stolen"));
        if !origin.is_empty() {
            req = req.header("origin", origin);
        }
        let resp = app.oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::FORBIDDEN,
            "Origin {origin:?}: status = {:?}, want 403",
            resp.status()
        );
    }
}

struct StubDevWorkspaceBackend {
    scripts: Mutex<Vec<String>>,
    fail_at: usize,
    fail_out: String,
}

impl StubDevWorkspaceBackend {
    fn new(fail_at: usize, fail_out: &str) -> Self {
        Self {
            scripts: Mutex::new(Vec::new()),
            fail_at,
            fail_out: fail_out.to_string(),
        }
    }

    fn recorded_scripts(&self) -> Vec<String> {
        self.scripts.lock().unwrap().clone()
    }
}

impl DevWorkspaceBackend for StubDevWorkspaceBackend {
    fn ensure_dev_workspace_container<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        _workspace_id: Uuid,
    ) -> BoxFuture<'a, io::Result<String>> {
        Box::pin(async { Ok("c1".to_string()) })
    }

    fn exec_dev_workspace_script<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        _container_id: &'a str,
        script: &'a str,
        _env: &'a [String],
    ) -> BoxFuture<'a, ScriptOutcome> {
        let count = {
            let mut scripts = self.scripts.lock().unwrap();
            scripts.push(script.to_string());
            scripts.len()
        };
        let fail = self.fail_at > 0 && count == self.fail_at;
        let fail_out = self.fail_out.clone();
        Box::pin(async move {
            if fail {
                ScriptOutcome {
                    output: fail_out,
                    code: 1,
                    error: None,
                }
            } else {
                ScriptOutcome {
                    output: String::new(),
                    code: 0,
                    error: None,
                }
            }
        })
    }

    fn stop_dev_workspace_container<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        _workspace_id: Uuid,
    ) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async { Ok(()) })
    }

    fn open_dev_workspace_pty<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        _workspace_id: Uuid,
        _cols: i32,
        _rows: i32,
    ) -> BoxFuture<'a, io::Result<Box<dyn DevPty>>> {
        Box::pin(async { Err(io::Error::other("unused in test")) })
    }
}

struct StubDevWorkspaceScripts;

impl DevWorkspaceScripts for StubDevWorkspaceScripts {
    fn setup_nix_script(
        &self,
        _rebuild: bool,
        _custom_zshrc: &str,
        _tmux_prefix: &str,
        _custom_tmux_conf: &str,
        _custom_gitconfig: &str,
        _extra_packages: &[String],
    ) -> String {
        String::new()
    }

    fn write_shell_config_script(
        &self,
        _custom_zshrc: &str,
        _tmux_prefix: &str,
        _custom_tmux_conf: &str,
        _custom_gitconfig: &str,
    ) -> String {
        String::new()
    }

    fn sync_repos_script(&self, repos: &[RepoSpec], _user_name: &str, _user_email: &str) -> String {
        repos
            .iter()
            .map(|r| format!("{}\n/workspace/{}\n", r.repo_url, r.directory))
            .collect()
    }

    fn open_branch_script(
        &self,
        _repos: &[RepoSpec],
        _repo_url: &str,
        _branch: &str,
        _pr_number: i32,
        _user_name: &str,
        _user_email: &str,
    ) -> String {
        String::new()
    }

    fn resolve_repo_dir(&self, _repos: &[RepoSpec], _repo_url: &str) -> String {
        "repo".to_string()
    }
}

#[tokio::test]
async fn sync_dev_workspace_repos_batches_and_reports_progress() {
    let repos: Vec<RepoSpec> = (0..560)
        .map(|i| RepoSpec {
            repo_url: format!("https://github.com/org/repo-{i:03}"),
            directory: format!("repo-{i:03}"),
        })
        .collect();
    let backend = StubDevWorkspaceBackend::new(0, "");
    let scripts = StubDevWorkspaceScripts;
    let cancel = CancellationToken::new();
    let steps = Arc::new(Mutex::new(Vec::<String>::new()));
    let steps_ref = Arc::clone(&steps);

    let res = sync_dev_workspace_repos(
        &cancel,
        &backend,
        &scripts,
        "c1",
        &repos,
        "Liam",
        "liam@example.com",
        &[],
        move |step| {
            let steps_ref = Arc::clone(&steps_ref);
            async move {
                steps_ref.lock().unwrap().push(step);
            }
        },
    )
    .await;
    assert!(res.is_ok(), "sync_dev_workspace_repos err = {res:?}");

    let want_batches = 560usize.div_ceil(DEV_WORKSPACE_REPO_SYNC_BATCH_SIZE);
    let recorded = backend.recorded_scripts();
    assert_eq!(recorded.len(), want_batches);

    let recorded_steps = steps.lock().unwrap().clone();
    assert_eq!(recorded_steps[0], "Syncing repositories (0/560)");
    assert_eq!(
        recorded_steps.last().map(String::as_str),
        Some("Syncing repositories (500/560)")
    );
    for (i, repo) in repos.iter().enumerate() {
        let batch = &recorded[i / DEV_WORKSPACE_REPO_SYNC_BATCH_SIZE];
        assert!(
            batch.contains(&repo.repo_url),
            "batch {} missing repo {}",
            i / DEV_WORKSPACE_REPO_SYNC_BATCH_SIZE,
            repo.repo_url
        );
    }

    let failing = StubDevWorkspaceBackend::new(
        2,
        "/workspace/repo-031 (https://github.com/org/repo-031): not found\n",
    );
    let err = sync_dev_workspace_repos(
        &cancel,
        &failing,
        &scripts,
        "c1",
        &repos,
        "Liam",
        "liam@example.com",
        &[],
        |_| async {},
    )
    .await
    .unwrap_err();
    assert!(
        err.contains("repo sync failed (exit 1)") && err.contains("repo-031"),
        "unexpected failure err = {err:?}"
    );
}

// tmux draws every non-ASCII character as "_" when the client's locale isn't
// UTF-8, which mangled Claude Code's logo and the shell prompt in the Dev
// workspace terminal. This pins the terminal to a UTF-8 locale.
#[test]
fn microvm_dev_shell_env_uses_utf8_locale() {
    let env = MicroVm::new(MicroVmConfig::default()).dev_shell_env();
    assert_eq!(
        env.get("LANG").map(String::as_str),
        Some(DEV_TERMINAL_LANG),
        "dev_shell_env LANG = {:?}, want {DEV_TERMINAL_LANG}",
        env.get("LANG")
    );
}
