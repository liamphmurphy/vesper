use std::sync::Arc;
use std::sync::Mutex;

use vesper_guest_proto::{
    ExecExit, OP_EXEC_START, OP_READ_FILE, OP_START_NIX_DAEMON, OP_WRITE_FILES, ReadFileReq,
    WriteFilesReq,
};

use super::*;
use crate::engine::microvm_backend::tests::test_cfg;
use crate::engine::test_guest::{GuestReply, scripted_driver};
use crate::microvm::{CacheStore, CacheStoreConfig};
use crate::vmdeps::DEFAULT_NIXPKGS_REV;

#[test]
fn parse_nix_manifest_reads_both_layouts() {
    let v2 = r#"{"version":2,"elements":[
      {"attrPath":"legacyPackages.aarch64-linux.protobuf","originalUrl":"flake:nixpkgs","url":"github:NixOS/nixpkgs/abc"},
      {"attrPath":"packages.x86_64-linux.default","originalUrl":"github:acme/tool"},
      {"storePaths":["/nix/store/x-hand"]}]}"#;
    assert_eq!(
        parse_nix_manifest(v2.as_bytes()),
        Some(vec![
            "github:acme/tool#default".to_string(),
            "nixpkgs#protobuf".to_string()
        ])
    );
    let v3 = r#"{"version":3,"elements":{"jdk":{"attrPath":"legacyPackages.x86_64-linux.jdk21","originalUrl":"flake:nixpkgs"}}}"#;
    assert_eq!(
        parse_nix_manifest(v3.as_bytes()),
        Some(vec!["nixpkgs#jdk21".to_string()])
    );
    assert_eq!(parse_nix_manifest(b"not json"), None);
    assert_eq!(parse_nix_manifest(br#"{"version":2}"#), None);
}

#[derive(Default)]
struct Seen {
    daemon_starts: usize,
    files: std::collections::HashMap<String, Vec<u8>>,
    execs: Vec<ExecReq>,
}

#[tokio::test]
async fn run_mounts_persistent_nix_starts_daemon_and_pins_registry() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let s2 = seen.clone();
    let drv = Arc::new(scripted_driver(move |op, payload| {
        let mut st = s2.lock().unwrap_or_else(|e| e.into_inner());
        let mut r = GuestReply::ok();
        match op {
            OP_START_NIX_DAEMON => st.daemon_starts += 1,
            OP_WRITE_FILES => {
                let w: WriteFilesReq = serde_json::from_str(payload).expect("write req");
                for f in w.files {
                    st.files.insert(f.path, f.data);
                }
            }
            OP_READ_FILE => {
                let req: ReadFileReq = serde_json::from_str(payload).expect("read req");
                if req.path.ends_with("manifest.json") {
                    r.stdout = br#"{"version":2,"elements":[{"attrPath":"legacyPackages.aarch64-linux.rustc","originalUrl":"flake:nixpkgs"}]}"#.to_vec();
                } else {
                    r.err = "not found".into();
                }
            }
            OP_EXEC_START => {
                let req: ExecReq = serde_json::from_str(payload).expect("exec req");
                for f in &req.files {
                    st.files.insert(f.path.clone(), f.data.clone());
                }
                st.execs.push(req);
                r.exit = Some(ExecExit::default());
            }
            _ => {}
        }
        r
    }));
    let tmp = tempfile::tempdir().expect("tempdir");
    let cache_dir = tempfile::tempdir().expect("tempdir");
    let mut cfg = test_cfg(drv.clone(), tmp.path());
    cfg.cache_store = Some(Arc::new(
        CacheStore::new(CacheStoreConfig {
            dir: cache_dir.path().to_path_buf(),
            ..Default::default()
        })
        .expect("cache store"),
    ));
    cfg.nixpkgs_rev = DEFAULT_NIXPKGS_REV.to_string();
    cfg.test_nix_bytes = 2 << 20;
    let b = MicroVm::new(cfg);
    let ctx = CancellationToken::new();

    let p = b
        .start_process(
            &ctx,
            "nix-run",
            super::super::backend::ExecSpec {
                name: "t1".into(),
                argv: vec!["true".into()],
                ..Default::default()
            },
        )
        .await
        .expect("start");
    for r in [p.take_stdout(), p.take_stderr()].into_iter().flatten() {
        let mut r = r;
        tokio::spawn(async move {
            let _ = tokio::io::copy(&mut r, &mut tokio::io::sink()).await;
        });
    }
    assert_eq!(p.wait().await.expect("wait"), 0);

    // The persistent nix.ext4 exists and is attached to the run's VM.
    let nix_disk = tmp.path().join("runs/nix-run/nix.ext4");
    assert!(nix_disk.exists(), "expected persistent nix.ext4");
    let cfgs = drv.configs();
    assert!(
        cfgs[0]
            .drives
            .iter()
            .any(|d| d.path == nix_disk && !d.read_only),
        "nix.ext4 not attached: {:?}",
        cfgs[0].drives
    );

    {
        let st = seen.lock().unwrap_or_else(|e| e.into_inner());
        assert!(
            st.daemon_starts >= 1,
            "expected start_nix_daemon at VM boot"
        );
        let reg = String::from_utf8_lossy(&st.files["/etc/nix/registry.json"]).into_owned();
        assert!(reg.contains(DEFAULT_NIXPKGS_REV), "{reg}");
        let conf = String::from_utf8_lossy(&st.files["/etc/nix/nix.conf"]).into_owned();
        assert!(
            conf.contains("extra-substituters = http://cache.vesper.internal/nix"),
            "{conf}"
        );
        assert_eq!(
            st.execs[0].env.get("NIX_REMOTE").map(String::as_str),
            Some("daemon")
        );
    }

    // install_nix_packages runs `nix profile install` with NIX_REMOTE=daemon and
    // honours allow_unfree.
    let prog = b
        .install_nix_packages(
            &ctx,
            "nix-run",
            &format!("github:NixOS/nixpkgs/{DEFAULT_NIXPKGS_REV}"),
            &["rustc".to_string(), "cargo".to_string()],
            true,
        )
        .await
        .expect("install");
    assert_eq!(prog.packages.len(), 2, "{:?}", prog.packages);
    assert!(
        prog.packages
            .iter()
            .all(|p| p.status == "installed" && p.cache_state == "unknown")
    );
    assert_eq!(
        prog.message,
        "Installed 2 package(s) into /home/node/.nix-profile"
    );
    {
        let st = seen.lock().unwrap_or_else(|e| e.into_inner());
        let last = st.execs.last().expect("exec");
        assert!(last.argv.contains(&"--impure".to_string()));
        assert_eq!(
            last.env.get("NIXPKGS_ALLOW_UNFREE").map(String::as_str),
            Some("1")
        );
        assert_eq!(
            last.argv.last().map(String::as_str),
            Some(&*format!(
                "github:NixOS/nixpkgs/{DEFAULT_NIXPKGS_REV}#rustc"
            ))
        );
        assert_eq!(last.cgroup_name, "vmdeps-rustc");
    }

    assert_eq!(
        b.list_run_nix_packages(&ctx, "nix-run")
            .await
            .expect("list"),
        vec!["nixpkgs#rustc".to_string()]
    );
    b.close().await.expect("close");
}

#[tokio::test]
async fn a_failed_install_reports_the_tail_of_stderr() {
    let drv = Arc::new(scripted_driver(|op, _| {
        let mut r = GuestReply::ok();
        if op == OP_EXEC_START {
            r.stderr = b"error: attribute 'nope' missing\n".to_vec();
            r.exit = Some(ExecExit {
                code: 1,
                ..ExecExit::default()
            });
        }
        r
    }));
    let tmp = tempfile::tempdir().expect("tempdir");
    let b = MicroVm::new(test_cfg(drv, tmp.path()));
    let err = b
        .install_nix_packages(
            &CancellationToken::new(),
            "r",
            "",
            &["nope".to_string()],
            false,
        )
        .await
        .expect_err("fails");
    assert_eq!(err.progress.packages[0].status, "failed");
    assert_eq!(
        err.progress.error,
        "nix profile install nope failed: error: attribute 'nope' missing"
    );
    assert_eq!(err.error.to_string(), err.progress.error);

    let bad = b
        .install_nix_packages(
            &CancellationToken::new(),
            "r",
            "",
            &["bad; rm -rf /".to_string()],
            false,
        )
        .await
        .expect_err("invalid attribute");
    assert!(bad.progress.packages.is_empty());
    let none = b
        .install_nix_packages(&CancellationToken::new(), "r", "", &[], false)
        .await
        .expect("nothing to do");
    assert!(none.packages.is_empty());
    b.close().await.expect("close");
}

#[tokio::test]
async fn prewarm_uses_a_throwaway_run() {
    let drv = Arc::new(scripted_driver(|_, _| GuestReply::ok()));
    let tmp = tempfile::tempdir().expect("tempdir");
    let b = MicroVm::new(test_cfg(drv, tmp.path()));
    let ctx = CancellationToken::new();
    let p = b
        .prewarm_nix_package(&ctx, "", "python3Packages.numpy")
        .await
        .expect("prewarm");
    assert_eq!(
        (p.name.as_str(), p.status.as_str()),
        ("python3Packages.numpy", "installed")
    );
    assert!(
        !b.has_workspace("nix-prewarm-python3Packages-numpy")
            .await
            .expect("has"),
        "the throwaway run is removed"
    );
    assert!(b.prewarm_nix_package(&ctx, "", "bad attr").await.is_err());
    assert!(
        b.prewarm_nix_packages(&ctx, "", &[])
            .await
            .expect("none")
            .packages
            .is_empty()
    );
    b.close().await.expect("close");
}

#[test]
fn cache_calls_without_a_store_are_empty() {
    let b = MicroVm::new(crate::engine::microvm_backend::MicroVmConfig::default());
    assert_eq!(b.cache_stats(), CacheStats::default());
    assert_eq!(b.prune_cache("nix").expect("prune"), (0, 0));
    assert_eq!(
        b.prune_cache_lru("nix", Duration::from_secs(1), 1)
            .expect("prune"),
        (0, 0)
    );
    assert_eq!(b.nix_cache_counts(), (0, 0));
}

#[test]
fn cache_stats_and_prune_include_crates_build_and_git_buckets() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let cache_dir = tmp.path().join("caches");
    let store = Arc::new(
        crate::microvm::CacheStore::new(crate::microvm::CacheStoreConfig {
            dir: cache_dir.clone(),
            ..Default::default()
        })
        .expect("cache store"),
    );
    // Populate one file in crates, one in build, and one synthetic bare mirror in git.
    let crates_file = cache_dir.join("crates/dl/serde/1.0.0/crate");
    std::fs::create_dir_all(crates_file.parent().unwrap()).unwrap();
    std::fs::write(&crates_file, vec![b'c'; 8192]).unwrap();

    let build_file = cache_dir.join("build/deadbeef/ab/obj");
    std::fs::create_dir_all(build_file.parent().unwrap()).unwrap();
    std::fs::write(&build_file, vec![b'b'; 8192]).unwrap();

    let git_mirror_dir = cache_dir.join("git/0123456789abcdef/acme/demo.git");
    std::fs::create_dir_all(&git_mirror_dir).unwrap();
    std::fs::write(git_mirror_dir.join("HEAD"), b"ref: refs/heads/main\n").unwrap();
    std::fs::write(git_mirror_dir.join("pack.bin"), vec![b'g'; 16384]).unwrap();

    let b = MicroVm::new(crate::engine::microvm_backend::MicroVmConfig {
        state_dir: tmp.path().to_path_buf(),
        cache_store: Some(store),
        ..Default::default()
    });

    let stats = b.cache_stats();
    let kinds: Vec<&str> = stats.buckets.iter().map(|bk| bk.kind.as_str()).collect();
    for want in ["nix", "oci", "gomod", "npm", "crates", "build", "git"] {
        assert!(kinds.contains(&want), "missing bucket {want} in {kinds:?}");
    }
    let git_bucket = stats.buckets.iter().find(|bk| bk.kind == "git").unwrap();
    assert_eq!(git_bucket.objects, 1);
    assert!(git_bucket.bytes > 0);
    assert!(stats.total_bytes >= git_bucket.bytes);

    // Pruning "git" clears only the git mirror bucket.
    let (freed_git, removed_git) = b.prune_cache("git").expect("prune git");
    assert_eq!(removed_git, 1);
    assert!(freed_git > 0);
    assert!(!git_mirror_dir.exists());
    assert!(crates_file.exists());
    assert!(build_file.exists());

    // Pruning "all" clears remaining buckets cleanly.
    let (freed_all, removed_all) = b.prune_cache("all").expect("prune all");
    assert!(removed_all >= 2);
    assert!(freed_all >= 16384);
    assert!(!crates_file.exists());
    assert!(!build_file.exists());
}

#[tokio::test]
async fn install_nix_packages_retries_with_lower_priority_on_file_collision() {
    let calls = Arc::new(Mutex::new(Vec::<Vec<String>>::new()));
    let calls_cb = Arc::clone(&calls);
    let drv = Arc::new(scripted_driver(move |op, raw| {
        let mut r = GuestReply::ok();
        if op == OP_EXEC_START {
            let req: ExecReq = serde_json::from_str(raw).expect("exec req");
            let has_priority_50 = req
                .argv
                .windows(2)
                .any(|w| w[0] == "--priority" && w[1] == "50");
            calls_cb.lock().unwrap().push(req.argv);
            if !has_priority_50 {
                r.stderr = b"error: An existing package already provides the following file:\n  \"/nix/store/a-cargo/share/zsh/site-functions/_cargo\"\nThe conflicting packages have a priority of 5.\n".to_vec();
                r.exit = Some(ExecExit {
                    code: 1,
                    ..ExecExit::default()
                });
            }
        }
        r
    }));
    let tmp = tempfile::tempdir().expect("tempdir");
    let b = MicroVm::new(test_cfg(drv, tmp.path()));
    let prog = b
        .install_nix_packages(
            &CancellationToken::new(),
            "collide-run",
            "nixpkgs",
            &["rustup".to_string()],
            false,
        )
        .await
        .expect("collision retry should succeed at priority 50");
    assert_eq!(prog.packages.len(), 1);
    assert_eq!(prog.packages[0].status, "installed");
    let recorded = calls.lock().unwrap();
    assert_eq!(
        recorded.len(),
        2,
        "expected initial attempt + priority-50 retry"
    );
    assert!(!recorded[0].contains(&"--priority".to_string()));
    assert!(
        recorded[1]
            .windows(2)
            .any(|w| w[0] == "--priority" && w[1] == "50"),
        "retry must pass --priority 50: {:?}",
        recorded[1]
    );
}
