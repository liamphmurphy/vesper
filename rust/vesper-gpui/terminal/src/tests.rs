use super::*;
use std::{
    path::Path,
    thread,
    time::{Duration, Instant},
};

fn host(home: &Path) -> HostShell {
    HostShell {
        home: home.into(),
        shell: "/bin/sh".into(),
        cwd: home.into(),
    }
}

fn eventually(check: impl Fn() -> bool) {
    let start = Instant::now();
    while !check() {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "timed out waiting for PTY"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

fn scripted(home: &Path, script: &str) -> Session {
    let mut cmd = CommandBuilder::new("/bin/sh");
    cmd.env_clear();
    cmd.env("HOME", home);
    cmd.env("PATH", "/bin:/usr/bin");
    cmd.cwd(home);
    cmd.args(["-c", script]);
    Session::start(cmd, dimensions(80, 12)).unwrap()
}

#[test]
fn hidden_output_is_bounded_and_resume_preserves_identity_and_scroll() {
    let tmp = tempfile::tempdir().unwrap();
    let s = scripted(
        tmp.path(),
        "read -r a; seq 1 20000; echo done; read -r b; echo resumed; read -r c",
    );
    let pid = s.pid();
    let visible = s.show();
    visible.recv_blocking().unwrap();
    s.hide();
    assert!(visible.is_closed());
    s.send(b"\r").unwrap();
    eventually(|| s.inspect(text).contains("done"));
    assert_eq!(s.inspect(Grid::history_size), 10_000);
    assert!(s.resize(dimensions(0, 0)).is_err());
    assert_eq!(s.size().cols, 80);
    s.scroll(5);
    let before = s.inspect(text);
    let visible = s.show();
    s.scroll(1);
    s.scroll(-1);
    assert_eq!(visible.len(), 1);
    assert_eq!(s.pid(), pid);
    assert_eq!(before, s.inspect(text));
    s.hide();
    s.send(b"\r").unwrap();
    eventually(|| s.inspect(Grid::display_offset) >= 7);
    assert_eq!(before, s.inspect(text));
    s.scroll(-100);
    assert!(s.inspect(text).contains("resumed"));
    s.close().recv_blocking().unwrap();
}

#[test]
fn exit_retry_and_stale_confirmation_are_scoped_to_one_launch() {
    let tmp = tempfile::tempdir().unwrap();
    let cwd = tmp.path().join("repo");
    std::fs::create_dir(&cwd).unwrap();
    let mut target = host(tmp.path());
    target.cwd = cwd.clone();
    let mut registry = Sessions::default();
    let id = registry.open(target.clone(), dimensions(80, 20)).unwrap();
    let Close::Confirm(old) = registry.request_close(id) else {
        panic!("missing confirmation")
    };
    // Cancelling a prompt does nothing, including when another tab opens.
    let second = registry.open(host(tmp.path()), dimensions(80, 20)).unwrap();
    assert!(registry.restart(id).is_err());
    let session = registry.get(id).unwrap();
    let old_input = session.sender();
    session.resize(dimensions(93, 18)).unwrap();
    session
        .send(b"printf 'final-%s' output; exit 17\r")
        .unwrap();
    eventually(|| session.status() != Status::Running);
    assert_eq!(
        session.status(),
        Status::Exited {
            code: 17,
            signal: None
        }
    );
    assert!(session.inspect(text).contains("final-output"));
    assert!(old_input.try_send(b"stale".to_vec()).is_err());
    std::fs::remove_dir(&cwd).unwrap();
    assert!(registry.restart(id).is_err());
    assert!(
        registry
            .get(id)
            .unwrap()
            .inspect(text)
            .contains("final-output")
    );
    std::fs::create_dir(&cwd).unwrap();
    let new = registry.restart(id).unwrap();
    assert_ne!(new, id);
    assert_eq!(registry.destination(new), Some(&target));
    registry.confirm_close(old);
    assert!(registry.get(id).is_none());
    let replacement = registry.get(new).unwrap();
    assert_eq!(replacement.size().cols, 93);
    assert!(!replacement.inspect(text).contains("final-output"));
    assert_eq!(registry.get(second).unwrap().status(), Status::Running);
    replacement.send(b"exit 0\r").unwrap();
    eventually(|| replacement.status() != Status::Running);
    assert!(matches!(registry.request_close(new), Close::Closed));
    registry.confirm_close(second);
    assert!(registry.get(second).is_none());
}

#[test]
fn non_reader_cannot_block_close_or_exhaust_the_input_queue() {
    let tmp = tempfile::tempdir().unwrap();
    let s = scripted(
        tmp.path(),
        "stty raw -echo; trap '' HUP; printf ready; exec sleep 10",
    );
    eventually(|| s.inspect(text).contains("ready"));
    let input = s.sender();
    assert!(s.send(&vec![1; 65537]).is_err());
    assert!((0..100).any(|_| s.send(&[1; 16384]).is_err()));
    let done = s.close();
    eventually(|| done.try_recv().is_ok());
    assert!(input.try_send(vec![1]).is_err());
}

#[test]
fn leader_exit_is_detected_even_with_an_inherited_slave() {
    let tmp = tempfile::tempdir().unwrap();
    let s = scripted(
        tmp.path(),
        "(trap '' HUP; sleep 2) & printf trailing; exit 9",
    );
    eventually(|| s.status() != Status::Running);
    assert_eq!(
        s.status(),
        Status::Exited {
            code: 9,
            signal: None
        }
    );
    assert!(s.inspect(text).contains("trailing"));
}

#[test]
fn invalid_launch_does_not_replace_another_session() {
    let tmp = tempfile::tempdir().unwrap();
    let mut registry = Sessions::default();
    let id = registry.open(host(tmp.path()), dimensions(80, 24)).unwrap();
    let mut bad = host(tmp.path());
    bad.shell = tmp.path().join("missing");
    assert!(registry.open(bad.clone(), dimensions(80, 24)).is_err());
    std::fs::write(&bad.shell, "not executable").unwrap();
    assert!(registry.open(bad, dimensions(80, 24)).is_err());
    assert_eq!(registry.get(id).unwrap().status(), Status::Running);
    let finished = registry.get(id).unwrap().finished.clone();
    drop(registry);
    eventually(|| finished.is_closed());
}

#[test]
fn login_builder_preserves_user_paths_without_service_configuration() {
    let tmp = tempfile::tempdir().unwrap();
    let cmd = host(tmp.path()).command().unwrap();
    assert!(cmd.is_default_prog());
    assert_eq!(cmd.get_env("PATH"), std::env::var_os("PATH").as_deref());
    assert_eq!(cmd.get_env("HOME"), Some(tmp.path().as_os_str()));
    assert_eq!(cmd.get_shell(), "/bin/sh");
    assert!(
        cmd.iter_full_env_as_str()
            .all(|(key, _)| !key.starts_with("VESPER_") && !key.starts_with("RUNNER_"))
    );
    for key in [
        "DATABASE_URL",
        "SECRETS_KEY",
        "SSH_AUTH_SOCK",
        "GITHUB_TOKEN",
    ] {
        assert!(cmd.get_env(key).is_none());
    }
}

#[test]
fn quitting_signals_running_and_already_closing_sessions_before_waiting() {
    let tmp = tempfile::tempdir().unwrap();
    let mut registry = Sessions::default();
    let first = registry.open(host(tmp.path()), dimensions(80, 24)).unwrap();
    let second = registry.open(host(tmp.path()), dimensions(80, 24)).unwrap();
    let completions = [first, second].map(|id| registry.get(id).unwrap().finished.clone());
    let writers = [first, second].map(|id| registry.get(id).unwrap().sender());
    registry.confirm_close(first);
    let _shutdown = registry.shutdown();
    assert!(registry.get(second).is_none());
    eventually(|| completions.iter().all(|rx| rx.is_closed()));
    assert!(writers.iter().all(|w| w.try_send(vec![1]).is_err()));
}
