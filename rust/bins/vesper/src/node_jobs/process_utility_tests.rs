use std::collections::BTreeSet;
use std::os::unix::fs::PermissionsExt as _;

use super::*;

/// The variable a Claude OAuth token login is passed in.
const OAUTH_ENV: &str = vesper_runner::engine::backend::CLAUDE_OAUTH_ENV;

const CODEX_LOGIN: &str =
    r#"{"auth_mode":"chatgpt","tokens":{"refresh_token":"rt-test","access_token":"at-test"}}"#;

fn cli_in(data_dir: &Path, overrides: &[(&str, PathBuf)]) -> ProcessUtilityCli {
    let mut cfg = ProcessTurnExecutorConfig::from_env(data_dir);
    cfg.binary_overrides = overrides
        .iter()
        .map(|(k, v)| ((*k).to_owned(), v.clone()))
        .collect();
    cfg.extra_env
        .insert("PATH".into(), "/nonexistent-vesper-test-path".into());
    ProcessUtilityCli::new(data_dir, &cfg)
}

fn allowed_keys() -> BTreeSet<String> {
    PASSTHROUGH_ENV
        .iter()
        .map(|k| (*k).to_owned())
        .chain(["PATH", "HOME", "TMPDIR", OAUTH_ENV].map(str::to_owned))
        .collect()
}

#[test]
fn codex_login_is_a_private_file_in_the_scratch_home_and_nothing_else_leaks() {
    let data = tempfile::tempdir().unwrap();
    let cli = cli_in(data.path(), &[]);
    let home = ScratchHome::create(&cli.scratch_parent).unwrap();

    let env = cli.child_env("codex", CODEX_LOGIN, &home).unwrap();

    assert_eq!(env["HOME"], home.path().to_string_lossy());
    assert_eq!(env["PATH"], "/nonexistent-vesper-test-path");
    assert!(
        env.keys().all(|k| allowed_keys().contains(k)),
        "unexpected variables: {:?}",
        env.keys().collect::<Vec<_>>()
    );
    assert!(!env.contains_key(OAUTH_ENV));
    let auth = home.path().join(".codex/auth.json");
    assert_eq!(std::fs::read_to_string(&auth).unwrap(), CODEX_LOGIN);
    assert_eq!(
        std::fs::metadata(&auth).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        std::fs::metadata(home.path()).unwrap().permissions().mode() & 0o777,
        0o700
    );
}

#[test]
fn claude_oauth_token_goes_in_the_environment_not_a_file() {
    let data = tempfile::tempdir().unwrap();
    let cli = cli_in(data.path(), &[]);
    let home = ScratchHome::create(&cli.scratch_parent).unwrap();

    let env = cli
        .child_env("claude-code", "sk-ant-oat01-test", &home)
        .unwrap();

    assert_eq!(env[OAUTH_ENV], "sk-ant-oat01-test");
    assert_eq!(std::fs::read_dir(home.path()).unwrap().count(), 0);
}

#[test]
fn scratch_home_scrubs_and_removes_everything() {
    let data = tempfile::tempdir().unwrap();
    let home = ScratchHome::create(data.path()).unwrap();
    home.write(".codex/auth.json", b"secret-login").unwrap();
    let path = home.path().to_path_buf();
    drop(home);
    assert!(!path.exists());

    // `scrub` itself zeroes files in place, nested ones included.
    let dir = tempfile::tempdir().unwrap();
    let nested = dir.path().join("a/b");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::write(nested.join("token"), b"refreshed-token").unwrap();
    scrub(dir.path());
    assert_eq!(
        std::fs::read(nested.join("token")).unwrap(),
        vec![0_u8; "refreshed-token".len()]
    );
}

#[test]
fn login_paths_cannot_leave_the_scratch_home() {
    let data = tempfile::tempdir().unwrap();
    let home = ScratchHome::create(data.path()).unwrap();
    for bad in ["../escape", "/etc/passwd", "", "a/../../b"] {
        assert!(home.write(bad, b"x").is_err(), "{bad:?} was allowed");
    }
    assert!(!data.path().join("escape").exists());
}

#[tokio::test]
async fn a_missing_cli_fails_with_a_clear_error() {
    let data = tempfile::tempdir().unwrap();
    let cli = cli_in(data.path(), &[]);
    let err = cli
        .list_models(&CancellationToken::new(), "codex", CODEX_LOGIN)
        .await
        .unwrap_err();
    assert_eq!(err, "codex is not installed on this runner");
}

#[tokio::test]
async fn lists_models_from_the_cli_run_in_a_throwaway_home() {
    let data = tempfile::tempdir().unwrap();
    let scratch_parent = data.path().join("utility");
    // Answers only when run from a scratch home under the node's data dir.
    let script = data.path().join("agy");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\ncase \"$HOME\" in\n  {}/home-*) [ \"$(pwd -P)\" = \"$(cd \"$HOME\" && pwd -P)\" ] && echo '* gemini-9-pro-medium Gemini 9 Pro (Medium)' ;;\nesac\n",
            scratch_parent.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let cli = cli_in(data.path(), &[("agy", script)]);

    let models = cli
        .list_models(&CancellationToken::new(), "antigravity", "")
        .await
        .unwrap();

    assert_eq!(models.len(), 1, "{models:?}");
    assert_eq!(models[0].id, "gemini-9-pro");
    assert!(models[0].default);
    assert_eq!(
        std::fs::read_dir(&scratch_parent).unwrap().count(),
        0,
        "scratch home left behind"
    );
}
