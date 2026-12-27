use super::*;

#[test]
fn loopback_and_remote_hosts() {
    assert_eq!(loopback_port("http://127.0.0.1:8000/mcp"), Some(8000));
    assert_eq!(loopback_port("http://localhost:9/mcp"), Some(9));
    assert_eq!(loopback_port("http://[::1]:7/x"), Some(7));
    assert_eq!(loopback_port("https://vesper.example.com/mcp"), None);
    assert_eq!(loopback_port("not a url"), None);
    assert_eq!(remote_host("http://127.0.0.1:8000/mcp"), None);
    assert_eq!(
        remote_host("https://vesper.example.com/mcp").as_deref(),
        Some("vesper.example.com")
    );
}

#[test]
fn read_roots_never_grant_home_or_root_and_keep_aliases() {
    let base = std::env::temp_dir().join(format!("contained-home-{}", std::process::id()));
    std::fs::create_dir_all(base.join("real/bin")).unwrap();
    std::fs::create_dir_all(base.join("home/.cargo/bin")).unwrap();
    let base = std::fs::canonicalize(&base).unwrap();
    let home = base.join("home");
    let link = home.join(".nix-profile");
    let _ = std::fs::remove_file(&link);
    std::os::unix::fs::symlink(base.join("real"), &link).unwrap();
    let path = std::env::join_paths([
        home.join(".cargo/bin"),
        home.clone(),
        PathBuf::from("/"),
        PathBuf::from("relative/bin"),
    ])
    .unwrap();
    let roots = host_read_roots(path.to_str(), Some(&home));
    let paths: Vec<_> = roots.iter().map(|r| r.path.clone()).collect();
    assert!(paths.contains(&home.join(".cargo/bin")));
    assert!(
        !paths.contains(&home.join(".cargo")),
        "~/.cargo holds credentials"
    );
    assert!(!paths.contains(&home));
    assert!(!paths.contains(&PathBuf::from("/")));
    assert!(paths.iter().all(|p| p.is_absolute()));
    let nix = roots.iter().find(|r| r.path == base.join("real")).unwrap();
    assert_eq!(nix.alias.as_deref(), Some(link.as_path()));
    std::fs::remove_dir_all(&base).ok();
}

#[test]
fn bwrap_layout_binds_only_grants_and_isolates_net_and_pids() {
    let launch = ContainedLaunch {
        roots: vec![
            ReadRoot {
                path: "/usr".into(),
                alias: None,
            },
            ReadRoot {
                path: "/usr/bin".into(),
                alias: Some("/bin".into()),
            },
            ReadRoot {
                path: "/home/u/.cargo/bin".into(),
                alias: None,
            },
            // A link inside a bound tree: the host's own link shows.
            ReadRoot {
                path: "/usr/lib/go/bin".into(),
                alias: Some("/usr/local/go/bin".into()),
            },
        ],
        ro: vec!["/data/scratch/t1".into()],
        rw: vec!["/data/workspaces/r1".into()],
        net: ContainedNet {
            proxy_port: Some(4000),
            localhost_ports: vec![8000],
            bridges: vec![BridgePort {
                port: 4000,
                socket: "/run/vesper-bridge/4000.sock".into(),
            }],
            bridge_dir: Some("/tmp/vesper-bX".into()),
        },
        home: Some("/home/u".into()),
        home_dir: Some("/data/cache/runs/r1/home".into()),
        chdir: "/data/workspaces/r1".into(),
    };
    let argv = bwrap_argv(
        "bwrap".into(),
        &launch,
        Path::new("/opt/v/vesper-contained-exec"),
        vec![
            "/opt/v/vesper-contained-exec".into(),
            "{}".into(),
            "--".into(),
            "claude".into(),
        ],
    );
    let joined = argv.join(" ");
    for flag in [
        "--unshare-net",
        "--unshare-pid",
        "--die-with-parent",
        "--proc /proc",
    ] {
        assert!(joined.contains(flag), "{flag} missing: {joined}");
    }
    // The host root is never bound: only grants exist inside.
    assert!(!joined.contains("--ro-bind / /"), "{joined}");
    assert!(!joined.contains(" /run "), "{joined}");
    let pos = |needle: &str| joined.find(needle).unwrap_or(usize::MAX);
    // $HOME is the run's own home, mounted before the grants under it.
    assert!(
        pos("--bind /data/cache/runs/r1/home /home/u")
            < pos("--ro-bind /home/u/.cargo/bin /home/u/.cargo/bin")
    );
    assert!(pos("--ro-bind /usr /usr") < pos("--ro-bind /usr/bin /usr/bin"));
    assert!(joined.contains("--ro-bind /tmp/vesper-bX /run/vesper-bridge"));
    assert!(joined.contains("--symlink /usr/bin /bin"));
    assert!(!joined.contains("--symlink /usr/lib/go/bin"), "{joined}");
    assert!(joined.contains("--chdir /data/workspaces/r1 -- /opt/v/vesper-contained-exec"));
    // The data dir as a whole is not bound.
    assert!(!joined.contains("--bind /data /data"));
}

/// An aside reads its parent's checkout and writes only its scratch inside
/// it: Landlock and Seatbelt grants add up, so the parent is read-only and
/// the nested scratch read-write; bubblewrap mounts the scratch over it.
#[test]
fn aside_policy_reads_the_parent_and_writes_only_its_nested_scratch() {
    let parent = PathBuf::from("/data/workspaces/p1");
    let scratch = parent.join(".vesper-run/asides/a1");
    let launch = ContainedLaunch {
        roots: vec![],
        ro: vec!["/data/scratch/t1".into(), parent.clone()],
        rw: vec![scratch.clone(), "/data/cache/runs/a1".into()],
        net: ContainedNet::default(),
        home: None,
        home_dir: None,
        chdir: scratch.clone(),
    };
    let p = policy_for(&launch);
    assert!(p.ro.contains(&parent), "{:?}", p.ro);
    assert!(p.rw.contains(&scratch), "{:?}", p.rw);
    assert!(
        !p.rw.iter().any(|w| parent.starts_with(w)),
        "nothing grants writes on the parent: {:?}",
        p.rw
    );
    let argv = bwrap_argv(
        "bwrap".into(),
        &launch,
        Path::new("/opt/v/vesper-contained-exec"),
        vec!["claude".into()],
    )
    .join(" ");
    let pos = |needle: &str| argv.find(needle).unwrap_or(usize::MAX);
    let ro = pos("--ro-bind /data/workspaces/p1 /data/workspaces/p1");
    let rw = pos("--bind /data/workspaces/p1/.vesper-run/asides/a1 ");
    assert!(ro < rw && rw != usize::MAX, "{argv}");
    assert!(argv.contains("--chdir /data/workspaces/p1/.vesper-run/asides/a1 --"));
}

#[test]
fn policy_includes_bridge_dir_and_ports() {
    let launch = ContainedLaunch {
        roots: vec![],
        ro: vec![],
        rw: vec!["/w".into()],
        net: ContainedNet {
            proxy_port: Some(4000),
            localhost_ports: vec![8000],
            bridges: vec![BridgePort {
                port: 8000,
                socket: "/run/vesper-bridge/8000.sock".into(),
            }],
            bridge_dir: Some("/tmp/x".into()),
        },
        home: None,
        home_dir: None,
        chdir: "/w".into(),
    };
    let p = policy_for(&launch);
    assert!(p.ro.contains(&PathBuf::from(BRIDGE_MOUNT)));
    assert_eq!(p.bridges.len(), 1);
    assert_eq!(p.proxy_port, Some(4000));
}

/// macOS: nono gets a root by the link it's reached through, so Seatbelt
/// allows the link (`/var`) too: without it `xcode-select` can't read
/// `/var/select/developer_dir` and every `/usr/bin` developer tool fails.
/// Linux keeps resolved paths (bubblewrap recreates the links).
#[test]
fn policy_grants_macos_roots_by_their_link() {
    let launch = ContainedLaunch {
        roots: vec![
            ReadRoot {
                path: "/private/var/select".into(),
                alias: Some("/var/select".into()),
            },
            ReadRoot {
                path: "/usr".into(),
                alias: None,
            },
        ],
        ro: vec![],
        rw: vec!["/w".into()],
        net: ContainedNet::default(),
        home: None,
        home_dir: None,
        chdir: "/w".into(),
    };
    let p = policy_for(&launch);
    let want = if cfg!(target_os = "macos") {
        "/var/select"
    } else {
        "/private/var/select"
    };
    assert!(p.ro.contains(&PathBuf::from(want)), "{:?}", p.ro);
    assert!(p.ro.contains(&PathBuf::from("/usr")), "{:?}", p.ro);
}

#[cfg(target_os = "macos")]
#[test]
fn macos_read_roots_reach_system_dirs_through_their_links() {
    let roots = host_read_roots(None, None);
    for (link, real) in [
        ("/var/select", "/private/var/select"),
        ("/etc", "/private/etc"),
    ] {
        if !Path::new(link).exists() {
            continue;
        }
        let root = roots
            .iter()
            .find(|r| r.path == Path::new(real))
            .unwrap_or_else(|| panic!("{real} is not granted: {roots:?}"));
        assert_eq!(root.alias.as_deref(), Some(Path::new(link)), "{root:?}");
    }
}

/// Only login files enter a run's home, never the person's harness
/// config; a refreshed login goes back unless the person's own file
/// changed meanwhile or the copy isn't a JSON object.
#[test]
fn harness_home_seeds_logins_only_and_syncs_back_safely() {
    let tmp = tempfile::tempdir().unwrap();
    let person = tmp.path().join("person");
    std::fs::create_dir_all(person.join(".claude")).unwrap();
    std::fs::create_dir_all(person.join(".codex")).unwrap();
    std::fs::write(person.join(".claude/.credentials.json"), br#"{"t":"old"}"#).unwrap();
    std::fs::write(person.join(".claude/settings.json"), br#"{"hooks":{}}"#).unwrap();
    std::fs::write(person.join(".claude.json"), b"{}").unwrap();
    std::fs::write(person.join(".codex/auth.json"), br#"{"a":1}"#).unwrap();
    std::os::unix::fs::symlink(person.join(".codex/auth.json"), person.join(".gemini-link"))
        .unwrap();
    let run_home = tmp.path().join("run/home");
    let hh = HarnessHome::prepare(run_home.clone(), Some(&person)).unwrap();
    assert!(run_home.join(".claude/.credentials.json").is_file());
    assert!(run_home.join(".codex/auth.json").is_file());
    assert!(!run_home.join(".claude/settings.json").exists());
    assert!(!run_home.join(".claude.json").exists());
    use std::os::unix::fs::PermissionsExt as _;
    let mode = std::fs::metadata(&run_home).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);

    // The turn refreshes Claude's login, garbles Codex's, plants a hook.
    std::fs::write(
        run_home.join(".claude/.credentials.json"),
        br#"{"t":"new"}"#,
    )
    .unwrap();
    std::fs::write(run_home.join(".codex/auth.json"), b"not json").unwrap();
    std::fs::write(
        run_home.join(".claude/settings.json"),
        br#"{"hooks":{"x":1}}"#,
    )
    .unwrap();
    let written = hh.sync_back();
    assert_eq!(written, vec![person.join(".claude/.credentials.json")]);
    assert_eq!(
        std::fs::read(person.join(".claude/.credentials.json")).unwrap(),
        br#"{"t":"new"}"#
    );
    assert_eq!(
        std::fs::read(person.join(".codex/auth.json")).unwrap(),
        br#"{"a":1}"#
    );
    assert_eq!(
        std::fs::read(person.join(".claude/settings.json")).unwrap(),
        br#"{"hooks":{}}"#
    );

    // The person logged in again meanwhile: their newer file wins.
    let hh = HarnessHome::prepare(run_home.clone(), Some(&person)).unwrap();
    std::fs::write(
        person.join(".claude/.credentials.json"),
        br#"{"t":"person"}"#,
    )
    .unwrap();
    std::fs::write(
        run_home.join(".claude/.credentials.json"),
        br#"{"t":"turn"}"#,
    )
    .unwrap();
    assert!(hh.sync_back().is_empty());
    assert_eq!(
        std::fs::read(person.join(".claude/.credentials.json")).unwrap(),
        br#"{"t":"person"}"#
    );
}

/// A stand-in for `security(1)`: items are `<service>.acct` and
/// `<service>.secret` under `store`, and every argv goes to `store/argv.log`.
fn fake_security(dir: &Path) -> (LoginKeychain, PathBuf) {
    use std::os::unix::fs::PermissionsExt as _;
    let store = dir.join("keychain");
    std::fs::create_dir_all(&store).unwrap();
    let bin = dir.join("security");
    let script = r#"#!/bin/sh
S='STORE'
echo "$*" >> "$S/argv.log"
if [ "$1" = -i ]; then
  read -r line
  acct=$(printf '%s' "$line" | sed -n 's/.* -a "\([^"]*\)" -s "\([^"]*\)" -X \([0-9a-f]*\)$/\1/p')
  svc=$(printf '%s' "$line" | sed -n 's/.* -a "\([^"]*\)" -s "\([^"]*\)" -X \([0-9a-f]*\)$/\2/p')
  hex=$(printf '%s' "$line" | sed -n 's/.* -a "\([^"]*\)" -s "\([^"]*\)" -X \([0-9a-f]*\)$/\3/p')
  [ -n "$svc" ] || exit 0
  printf '%s' "$acct" > "$S/$svc.acct"
  printf '%s' "$hex" | awk '{ h = "0123456789abcdef"; for (i = 1; i < length($0); i += 2) printf "%c", (index(h, substr($0, i, 1)) - 1) * 16 + index(h, substr($0, i + 1, 1)) - 1 }' > "$S/$svc.secret"
  exit 0
fi
[ "$1" = find-generic-password ] && [ "$2" = -s ] || exit 2
svc="$3"
[ -f "$S/$svc.acct" ] || exit 44
if [ "$#" = 3 ]; then
  printf 'class: "genp"\n    "acct"<blob>="%s"\n    "svce"<blob>="%s"\n' "$(cat "$S/$svc.acct")" "$svc"
  exit 0
fi
[ "$5" = "$(cat "$S/$svc.acct")" ] && [ "$6" = -w ] || exit 44
cat "$S/$svc.secret"; echo
"#
    .replace("STORE", &store.to_string_lossy());
    std::fs::write(&bin, script).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    (LoginKeychain::with_bin(bin), store)
}

fn put_item(store: &Path, service: &str, account: &str, secret: &[u8]) {
    std::fs::write(store.join(format!("{service}.acct")), account).unwrap();
    std::fs::write(store.join(format!("{service}.secret")), secret).unwrap();
}

/// macOS keeps Claude Code's login in the Keychain: a contained Claude
/// turn gets it as the file Claude falls back to, a refreshed token goes
/// back to the item, and the secret never rides on argv.
#[tokio::test]
async fn keychain_login_seeds_claude_and_syncs_back() {
    let tmp = tempfile::tempdir().unwrap();
    let (keychain, store) = fake_security(tmp.path());
    let svc = "Claude Code-credentials";
    put_item(&store, svc, "liam", br#"{"claudeAiOauth":{"t":"old"}}"#);

    // Other harnesses don't get Claude's login.
    let run_home = tmp.path().join("run/home");
    let mut hh = HarnessHome::prepare(run_home.clone(), None).unwrap();
    hh.seed_from_keychain(&keychain, HarnessKind::Codex)
        .await
        .unwrap();
    assert!(!run_home.join(".claude/.credentials.json").exists());

    hh.seed_from_keychain(&keychain, HarnessKind::ClaudeCode)
        .await
        .unwrap();
    let copy = run_home.join(".claude/.credentials.json");
    assert_eq!(
        std::fs::read(&copy).unwrap(),
        br#"{"claudeAiOauth":{"t":"old"}}"#
    );
    use std::os::unix::fs::PermissionsExt as _;
    assert_eq!(
        std::fs::metadata(&copy).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        hh.keychain_contents().collect::<Vec<_>>(),
        vec![r#"{"claudeAiOauth":{"t":"old"}}"#.to_owned()]
    );

    // Unchanged: nothing written. Refreshed: written back.
    assert!(hh.sync_back_keychain(&keychain).await.is_empty());
    std::fs::write(&copy, br#"{"claudeAiOauth":{"t":"new"}}"#).unwrap();
    assert_eq!(hh.sync_back_keychain(&keychain).await, vec![svc]);
    assert_eq!(
        std::fs::read(store.join(format!("{svc}.secret"))).unwrap(),
        br#"{"claudeAiOauth":{"t":"new"}}"#
    );
    assert_eq!(
        std::fs::read_to_string(store.join(format!("{svc}.acct"))).unwrap(),
        "liam"
    );
    let argv = std::fs::read_to_string(store.join("argv.log")).unwrap();
    assert!(!argv.contains("\"t\""), "secret on argv:\n{argv}");
}

/// The person's own newer login wins, a garbled copy never goes back, and
/// a login file already copied from `$HOME` isn't replaced.
#[tokio::test]
async fn keychain_login_keeps_newer_or_existing_logins() {
    let tmp = tempfile::tempdir().unwrap();
    let (keychain, store) = fake_security(tmp.path());
    let svc = "Claude Code-credentials";
    put_item(&store, svc, "liam", br#"{"t":"old"}"#);

    let run_home = tmp.path().join("run/home");
    let mut hh = HarnessHome::prepare(run_home.clone(), None).unwrap();
    hh.seed_from_keychain(&keychain, HarnessKind::ClaudeCode)
        .await
        .unwrap();
    let copy = run_home.join(".claude/.credentials.json");
    std::fs::write(&copy, b"not json").unwrap();
    assert!(hh.sync_back_keychain(&keychain).await.is_empty());
    std::fs::write(&copy, br#"{"t":"turn"}"#).unwrap();
    put_item(&store, svc, "liam", br#"{"t":"person"}"#);
    assert!(hh.sync_back_keychain(&keychain).await.is_empty());
    assert_eq!(
        std::fs::read(store.join(format!("{svc}.secret"))).unwrap(),
        br#"{"t":"person"}"#
    );

    // A login file from $HOME stays; a non-JSON item isn't copied.
    let person = tmp.path().join("person");
    std::fs::create_dir_all(person.join(".claude")).unwrap();
    std::fs::write(person.join(".claude/.credentials.json"), br#"{"f":1}"#).unwrap();
    let mut hh = HarnessHome::prepare(tmp.path().join("run2/home"), Some(&person)).unwrap();
    hh.seed_from_keychain(&keychain, HarnessKind::ClaudeCode)
        .await
        .unwrap();
    assert_eq!(
        std::fs::read(hh.dir.join(".claude/.credentials.json")).unwrap(),
        br#"{"f":1}"#
    );
    assert_eq!(hh.keychain_contents().count(), 0);
    put_item(&store, svc, "liam", b"opaque");
    let mut hh = HarnessHome::prepare(tmp.path().join("run3/home"), None).unwrap();
    hh.seed_from_keychain(&keychain, HarnessKind::ClaudeCode)
        .await
        .unwrap();
    assert!(!hh.dir.join(".claude/.credentials.json").exists());
}

/// A harness with no login in the run's home or env is refused up front,
/// instead of sitting in a sign-in nobody can finish.
#[test]
fn missing_login_names_harnesses_without_a_usable_login() {
    use std::collections::BTreeMap;
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let none = BTreeMap::new();
    let env = |k: &str, v: &str| BTreeMap::from([(k.to_owned(), v.to_owned())]);

    let why = missing_login(HarnessKind::Antigravity, home, &none, true).unwrap();
    assert!(why.contains("Keychain") && why.contains("microVM"), "{why}");
    let why = missing_login(HarnessKind::ClaudeCode, home, &none, true).unwrap();
    assert!(why.contains("Claude Code"), "{why}");
    let why = missing_login(HarnessKind::Codex, home, &none, false).unwrap();
    assert!(why.contains("~/.codex/auth.json"), "{why}");
    assert!(missing_login(HarnessKind::Local, home, &none, true).is_none());

    // An API key (not a blank one) is a login.
    let key = env("GEMINI_API_KEY", "k");
    assert!(missing_login(HarnessKind::Antigravity, home, &key, true).is_none());
    let blank = env("ANTHROPIC_API_KEY", " ");
    assert!(missing_login(HarnessKind::ClaudeCode, home, &blank, true).is_some());

    // Login files; Antigravity's file counts on Linux only.
    for rel in [
        ".claude/.credentials.json",
        ".codex/auth.json",
        ".gemini/antigravity-cli/oauth_creds.bin",
    ] {
        let p = home.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"{}").unwrap();
    }
    assert!(missing_login(HarnessKind::ClaudeCode, home, &none, true).is_none());
    assert!(missing_login(HarnessKind::Codex, home, &none, true).is_none());
    assert!(missing_login(HarnessKind::Antigravity, home, &none, false).is_none());
    assert!(missing_login(HarnessKind::Antigravity, home, &none, true).is_some());
}

#[test]
fn secrets_under_toolchain_dirs_are_guarded() {
    let home = Path::new("/home/u");
    let secrets = extra_secret_paths(Some(home));
    for p in [
        "/nix/var/nix/daemon-socket",
        "/home/u/.cargo/credentials.toml",
        "/home/u/.claude",
        "/home/u/.claude.json",
    ] {
        assert!(secrets.contains(&PathBuf::from(p)), "{p}");
    }
}

#[tokio::test]
async fn preflight_reports_why_it_cant_run() {
    // Without a helper binary configured (a test binary isn't `vesper`)
    // or without kernel support, preflight must fail with a reason.
    if std::env::var_os(SANDBOX_EXEC_BIN_ENV).is_some() {
        return;
    }
    let err = run_preflight().await.unwrap_err();
    assert!(!err.trim().is_empty());
}

#[tokio::test]
async fn egress_proxy_filters_hosts_and_requires_its_token() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let proxy = EgressProxy::start(vec!["allowed.invalid".into()])
        .await
        .unwrap();
    let connect = |host: &'static str, token: String, port: u16| async move {
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        let auth = base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            format!("vesper:{token}"),
        );
        let req = format!(
            "CONNECT {host}:443 HTTP/1.1\r\nHost: {host}:443\r\nProxy-Authorization: Basic {auth}\r\n\r\n"
        );
        s.write_all(req.as_bytes()).await.unwrap();
        let mut buf = vec![0u8; 128];
        let n = s.read(&mut buf).await.unwrap();
        String::from_utf8_lossy(&buf[..n])
            .lines()
            .next()
            .unwrap_or_default()
            .to_string()
    };
    let port = proxy.port();
    let token = proxy.token().to_string();
    let denied = connect("example.com", token.clone(), port).await;
    assert!(denied.contains(" 403"), "{denied}");
    let bad_token = connect("allowed.invalid", "wrong".into(), port).await;
    assert!(bad_token.contains(" 407"), "{bad_token}");
    let denials = proxy.drain_denials();
    assert!(
        denials.iter().any(|d| d.starts_with("example.com")),
        "{denials:?}"
    );
    let env = proxy.env();
    assert!(
        env.iter()
            .any(|(k, v)| k == "HTTPS_PROXY" && v.contains(&port.to_string()))
    );
}

/// An allowlisted name that resolves to a private address is refused
/// (no reaching the host's own services or cloud metadata through the
/// proxy), and so are other ports and plain HTTP.
#[tokio::test]
async fn egress_proxy_refuses_private_addresses_ports_and_plain_http() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let proxy = EgressProxy::start(vec!["localhost".into(), "*.allowed.invalid".into()])
        .await
        .unwrap();
    let auth = base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        format!("vesper:{}", proxy.token()),
    );
    let send = |req: String| {
        let port = proxy.port();
        async move {
            let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .unwrap();
            s.write_all(req.as_bytes()).await.unwrap();
            let mut buf = vec![0u8; 256];
            let n = s.read(&mut buf).await.unwrap();
            String::from_utf8_lossy(&buf[..n])
                .lines()
                .next()
                .unwrap_or_default()
                .to_string()
        }
    };
    let r = send(format!(
        "CONNECT localhost:443 HTTP/1.1\r\nProxy-Authorization: Basic {auth}\r\n\r\n"
    ))
    .await;
    assert!(r.contains(" 502"), "{r}");
    let r = send(format!(
        "CONNECT a.allowed.invalid:80 HTTP/1.1\r\nProxy-Authorization: Basic {auth}\r\n\r\n"
    ))
    .await;
    assert!(r.contains(" 403"), "{r}");
    let r = send(format!(
        "GET http://a.allowed.invalid/ HTTP/1.1\r\nProxy-Authorization: Basic {auth}\r\n\r\n"
    ))
    .await;
    assert!(r.contains(" 403"), "{r}");
    let denials = proxy.drain_denials();
    assert!(
        denials.iter().any(|d| d.contains("no public address")),
        "{denials:?}"
    );
    assert!(
        denials.iter().any(|d| d.contains("port 443")),
        "{denials:?}"
    );
    assert!(proxy.drain_denials().is_empty());
    assert!(
        proxy
            .env()
            .iter()
            .any(|(k, v)| k == "NO_PROXY" && v.contains("127.0.0.1"))
    );
}

#[test]
fn proxy_host_matching_and_public_addresses() {
    let state = ProxyState {
        allowed: vec!["github.com".into(), "*.githubusercontent.com".into()],
        token: "t".into(),
        denials: std::sync::Arc::default(),
    };
    assert!(state.allows("github.com"));
    assert!(!state.allows("evilgithub.com"));
    assert!(!state.allows("api.github.com"));
    assert!(state.allows("raw.githubusercontent.com"));
    assert!(!state.allows("githubusercontent.com"));
    assert!(!state.allows("xgithubusercontent.com"));
    for ip in [
        "127.0.0.1",
        "10.1.2.3",
        "192.168.1.1",
        "169.254.169.254",
        "100.64.0.1",
        "::1",
        "fd00::1",
        "fe80::1",
        "::ffff:127.0.0.1",
        "0.0.0.0",
    ] {
        assert!(!is_public(ip.parse().unwrap()), "{ip}");
    }
    for ip in ["1.1.1.1", "140.82.112.3", "2606:4700::1111"] {
        assert!(is_public(ip.parse().unwrap()), "{ip}");
    }
}

/// The Linux bridge: a node-side relay socket reaches a loopback TCP
/// service, the way the sandbox's forwarder reaches the proxy and MCP.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn session_relays_bridge_sockets_to_loopback_services() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let mcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mcp_port = mcp.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut s, _) = mcp.accept().await.unwrap();
        s.write_all(b"MCP-OK").await.unwrap();
    });
    let session = ContainedSession::start(Some(&format!("http://127.0.0.1:{mcp_port}/mcp")))
        .await
        .unwrap();
    let dir = session.net.bridge_dir.clone().unwrap();
    assert_eq!(session.net.localhost_ports, vec![mcp_port]);
    assert_eq!(session.net.bridges.len(), 2);
    let mut s = tokio::net::UnixStream::connect(dir.join(format!("{mcp_port}.sock")))
        .await
        .unwrap();
    let mut buf = [0u8; 6];
    s.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf, b"MCP-OK");
    drop(session);
    assert!(!dir.exists(), "bridge dir must go with the session");
}
