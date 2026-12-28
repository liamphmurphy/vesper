//! Tests of the `prgates` pieces: policies, checks, skipping and gate storage.

use super::config::*;
use super::eval::*;
use super::infer::InferenceResult;
use super::remediation::*;
use super::skip::*;
use super::*;
use crate::personas::prgates_policy::{PRESET_FAST, PRESET_STANDARD, PRESET_STRICT, preset_policy};
use regex::Regex;

fn diff(path: &str, status: &str, add: i64, del: i64) -> DiffFile {
    DiffFile {
        path: path.into(),
        status: status.into(),
        additions: add,
        deletions: del,
        patch: String::new(),
        ..DiffFile::default()
    }
}

#[test]
fn glob_pathological_star_pattern_is_fast() {
    let start = std::time::Instant::now();
    let name = "a".repeat(40);
    assert!(!match_glob("*a*a*a*a*a*a*a*a*a*a*b", &name));
    assert!(!match_glob(
        "**/*a*a*a*a*a*a*a*a*a*a*b",
        &format!("x/{name}")
    ));
    assert!(match_glob("*a*a*a*a*a*a*a*a*a*a", &name));
    assert!(
        start.elapsed() < std::time::Duration::from_secs(1),
        "glob matching must not backtrack exponentially"
    );
}

#[test]
fn path_match_edge_cases_follow_go() {
    // `*` never crosses `/` and may be empty.
    assert_eq!(path_match("a*b", "ab"), Some(true));
    assert_eq!(path_match("a*b", "a/b"), Some(false));
    assert_eq!(path_match("*", "a/b"), Some(false));
    assert_eq!(path_match("a*", "abc"), Some(true));
    assert_eq!(path_match("*b*", "abc"), Some(true));
    // `?` is one char (multibyte too), not `/`.
    assert_eq!(path_match("a?c", "a\u{e9}c"), Some(true));
    assert_eq!(path_match("a?c", "a/c"), Some(false));
    // Classes: ranges, negation with `^` only, escapes inside classes.
    assert_eq!(path_match("[a-c]x", "bx"), Some(true));
    assert_eq!(path_match("[a-c]x", "dx"), Some(false));
    assert_eq!(path_match("[^a-c]x", "dx"), Some(true));
    assert_eq!(path_match("[^a-c]x", "bx"), Some(false));
    assert_eq!(path_match("[!a]", "!"), Some(true));
    assert_eq!(path_match("[\\]]", "]"), Some(true));
    assert_eq!(path_match("[a\\-z]", "-"), Some(true));
    assert_eq!(path_match("[a\\-z]", "b"), Some(false));
    // Escapes match literally.
    assert_eq!(path_match("a\\*b", "a*b"), Some(true));
    assert_eq!(path_match("a\\*b", "axb"), Some(false));
    assert_eq!(path_match("\\?", "?"), Some(true));
    // Malformed patterns are errors even when the name already failed.
    assert_eq!(path_match("a[", "a"), None);
    assert_eq!(path_match("[a", "a"), None);
    assert_eq!(path_match("[]a]", "a"), None);
    assert_eq!(path_match("[-a]", "a"), None);
    assert_eq!(path_match("[a-]", "a"), None);
    assert_eq!(path_match("a\\", "a"), None);
    assert_eq!(path_match("x[", "y"), None);
    assert_eq!(path_match("*x[", "yy"), None);
    assert_eq!(path_match("[]", "a"), None);
    assert!(!match_glob("[a", "a"));
}

#[test]
fn glob_matching_follows_go() {
    assert!(match_glob("**/*_test.go", "a/b/c_test.go"));
    assert!(match_glob("**/*_test.go", "c_test.go"));
    assert!(match_glob("server/**", "server/x/y.go"));
    assert!(match_glob("./go.mod", "go.mod"));
    assert!(!match_glob("*/go.mod", "a/b/go.mod"));
    assert!(match_glob("*/go.mod", "a/go.mod"));
    assert!(match_glob("**/tests/**", "pkg/tests/x.rs"));
    assert!(match_glob("file?.[ch]", "file1.c"));
    assert!(
        match_glob("file?.[!ch]", "file1.c"),
        "Go negates with ^ only"
    );
    assert!(match_glob("file?.[^ch]", "file1.d"));
    assert!(!match_glob("[", "["), "a malformed pattern never matches");
    assert!(!match_glob("", "x"));
}

#[test]
fn parse_yaml_accepts_any_scalar_in_string_fields() {
    let raw = r#"
version: 1
commands:
  build:
    - name: 2024
      run: true
      lane: 1
      when_changed: [123, false, 1.5, src/**]
  lint:
    - name: ~
      run: echo hi
forbidden_patterns:
  - id: 1
    name: 3.25
    pattern: 12345
    paths: [7]
    exclude_paths: ~
    message: false
test_globs: [42]
ignore_globs: ~
"#;
    let cfg = parse_yaml(raw.as_bytes()).expect("scalars decode as strings");
    let b = &cfg.commands.build[0];
    assert_eq!(b.name, "2024");
    assert_eq!(b.run, "true");
    assert_eq!(b.lane, "1");
    assert_eq!(b.when_changed, ["123", "false", "1.5", "src/**"]);
    assert_eq!(
        cfg.commands.lint[0].name, "lint #1",
        "null is empty, so the default name applies"
    );
    let p = &cfg.forbidden_patterns[0];
    assert_eq!(p.id, "1");
    assert_eq!(p.name, "3.25");
    assert_eq!(p.pattern, "12345");
    assert_eq!(p.paths, ["7"]);
    assert!(p.exclude_paths.is_empty());
    assert_eq!(p.message, "false");
    assert_eq!(cfg.test_globs, ["42"]);
    assert!(cfg.ignore_globs.is_empty());
    // Containers are still not strings.
    assert!(parse_yaml(b"commands:\n  build:\n    - run: [a]\n").is_err());
    assert!(
        parse_yaml(b"commands:\n  build:\n    - run: x\n      when_changed: {a: b}\n").is_err()
    );
}

#[test]
fn parse_yaml_validation_and_resolution() {
    let raw = r#"
version: 1
commands:
  build:
    - name: Go build
      dir: server
      run: go build ./...
      when_changed: ["server/**"]
  lint:
    - name: Go vet
      dir: server
      run: go vet ./...
forbidden_patterns:
  - id: no-swallowed-sql
    name: No swallowed SQL errors
    pattern: '_\s*=\s*[A-Za-z0-9_.]+\.QueryRow\('
    paths: ["server/**/*.go"]
    exclude_paths: ["**/*_test.go"]
    message: Handle SQL errors explicitly
ignore_globs:
  - "server/internal/store/*.go"
"#;
    let checked_in = parse_yaml(raw.as_bytes()).expect("parse");
    assert_eq!(checked_in.commands.build.len(), 1);
    assert_eq!(checked_in.commands.build[0].dir, "server");

    assert!(
        parse_yaml(b"version: 1\ncommands:\n  build:\n    - run: echo hi\n      dir: ../escape\n")
            .is_err()
    );
    assert!(
        parse_yaml(b"version: 1\nforbidden_patterns:\n  - name: bad\n    pattern: '['\n").is_err()
    );
    assert!(
        parse_yaml(b"version: 1\nbogus: true\n").is_err(),
        "unknown fields are rejected"
    );
    assert_eq!(parse_yaml(b"").expect("empty").version, 1);

    let over = RepoConfig {
        version: 1,
        commands: CommandSet {
            lint: vec![CommandSpec {
                name: "Custom lint".into(),
                run: "golangci-lint run".into(),
                ..CommandSpec::default()
            }],
            ..CommandSet::default()
        },
        ..RepoConfig::default()
    };
    let inferred = RepoConfig {
        version: 1,
        commands: CommandSet {
            build: vec![CommandSpec {
                name: "Inferred build".into(),
                run: "make build".into(),
                ..CommandSpec::default()
            }],
            tests: vec![CommandSpec {
                name: "Inferred test".into(),
                run: "go test ./...".into(),
                ..CommandSpec::default()
            }],
            ..CommandSet::default()
        },
        ..RepoConfig::default()
    };
    let resolved = resolve(&over, &checked_in, &inferred, "inferred (go.mod)");
    assert_eq!(resolved.category_src[GATE_LINT], SOURCE_REPO_SETTINGS);
    assert_eq!(resolved.category_src[GATE_BUILD], SOURCE_CHECKED_IN_YAML);
    assert_eq!(resolved.category_src[GATE_TESTS], "inferred (go.mod)");
    assert_eq!(resolved.category_src[GATE_CODEGEN_SYNC], SOURCE_NONE);
    assert_eq!(resolved.primary_source, SOURCE_REPO_SETTINGS);
}

#[test]
fn repo_config_json_round_trips_go_shape() {
    let cfg = parse_repo_config_json(&serde_json::json!({
        "version": 1,
        "commands": {"tests": [{"name": "T", "run": "go test ./...", "when_changed": null}]},
        "extra": true
    }));
    assert_eq!(cfg.commands.tests[0].run, "go test ./...");
    assert!(parse_repo_config_json(&serde_json::Value::Null).is_empty());
    assert!(parse_repo_config_json(&serde_json::json!("nope")).is_empty());
}

#[test]
fn check_pr_contract_cases() {
    let p = preset_policy(PRESET_STANDARD);
    let good = "## Problem\nBug happened.\n\n## Change\nFixed it.\n\n## Verification\n`go test ./...`\n\n## Risk\nLow.";
    assert_eq!(
        check_pr_contract(&p, "Fix nil panic in worker loop", good, false).status,
        STATUS_PASSED
    );
    let bad = check_pr_contract(
        &p,
        &"a".repeat(80),
        "## Problem\nX\n## Change\nY\n## Verification\nZ",
        false,
    );
    assert_eq!(bad.status, STATUS_FAILED);
    assert!(
        bad.summary.contains("limit 72") && bad.summary.contains("Risk"),
        "{}",
        bad.summary
    );
    assert_eq!(
        check_pr_contract(&p, "WIP: explore worker fix", "short draft note", true).status,
        STATUS_PASSED
    );
}

#[test]
fn check_diff_budget_and_test_paired() {
    let p = preset_policy(PRESET_STRICT);
    let cfg = RepoConfig {
        ignore_globs: vec!["generated/**".into()],
        ..RepoConfig::default()
    };
    let mut files = vec![
        diff("server/internal/foo/foo.go", "modified", 120, 30),
        diff("server/internal/store/foo.sql.go", "modified", 900, 400),
        diff("generated/big.swift", "modified", 500, 0),
    ];
    assert_eq!(
        check_diff_budget(&p, &cfg, &files, false).status,
        STATUS_PASSED
    );
    assert_eq!(check_test_paired(&cfg, &files).status, STATUS_FAILED);
    files.push(diff("server/internal/foo/foo_test.go", "added", 50, 0));
    assert_eq!(check_test_paired(&cfg, &files).status, STATUS_PASSED);
    assert_eq!(
        check_test_paired(&cfg, &[diff("README.md", "modified", 10, 0)]).status,
        STATUS_SKIPPED
    );
}

#[test]
fn check_secrets_fails_when_a_forbidden_pattern_cannot_compile() {
    let cfg = RepoConfig {
        forbidden_patterns: vec![PatternRule {
            id: "lookbehind".into(),
            name: "Lookbehind".into(),
            pattern: "(?<=a)b".into(),
            ..PatternRule::default()
        }],
        ..RepoConfig::default()
    };
    // Even a clean diff fails: the rule can't be enforced.
    let files = [DiffFile {
        path: "a.go".into(),
        patch: "@@ -1 +1 @@\n+clean\n".into(),
        ..DiffFile::default()
    }];
    let res = check_secrets_and_patterns(&cfg, &files);
    assert_eq!(res.status, STATUS_FAILED);
    assert!(res.blocking);
    assert!(
        res.detail
            .starts_with("forbidden pattern lookbehind couldn't be compiled: "),
        "{}",
        res.detail
    );
    // A large bounded repeat the regex crate's default limit rejects
    // compiles under the raised size limit.
    assert!(Regex::new(r"\w{1,250}").is_err());
    assert!(compile_pattern(r"\w{1,250}").is_ok());
}

#[test]
fn check_secrets_and_forbidden_patterns() {
    let cfg = RepoConfig {
        forbidden_patterns: vec![PatternRule {
            id: "no-swallowed-sql".into(),
            name: "No swallowed SQL errors".into(),
            pattern: r"_\s*=\s*[A-Za-z0-9_.]+\.QueryRow\(".into(),
            paths: vec!["server/**/*.go".into()],
            exclude_paths: vec!["**/*_test.go".into()],
            message: "Handle SQL errors explicitly".into(),
        }],
        ..RepoConfig::default()
    };
    let bad = [DiffFile {
        path: "server/internal/heartbeat/service.go".into(),
        // The key is split so the repository's own secret scan doesn't
        // flag this fixture; the patch the check sees is whole.
        patch: concat!(
            "@@ -1,2 +1,4 @@\n-old\n+_ = s.pool.QueryRow(ctx, q).Scan(&n)\n+const tok = \"sk-",
            "proj-1234567890abcdefghijklmnop\"\n"
        )
        .into(),
        ..DiffFile::default()
    }];
    let res = check_secrets_and_patterns(&cfg, &bad);
    assert_eq!(res.status, STATUS_FAILED);
    assert!(
        res.summary.contains("1 secret hit") && res.summary.contains("1 forbidden pattern hit"),
        "{}\n{}",
        res.summary,
        res.detail
    );
    let ok = [
        DiffFile {
            path: "server/internal/heartbeat/service_test.go".into(),
            patch: "@@ -1 +1 @@\n+_ = s.pool.QueryRow(ctx, q).Scan(&n)\n".into(),
            ..DiffFile::default()
        },
        DiffFile {
            path: "server/internal/heartbeat/service.go".into(),
            patch: "@@ -1 +1 @@\n-_ = s.pool.QueryRow(ctx, q).Scan(&n)\n+if err := s.pool.QueryRow(ctx, q).Scan(&n); err != nil { return err }\n".into(),
            ..DiffFile::default()
        },
    ];
    assert_eq!(check_secrets_and_patterns(&cfg, &ok).status, STATUS_PASSED);
}

#[test]
fn check_gate_storage_policy_cases() {
    let added = [diff(".vesper/gates.yaml", "added", 10, 0)];
    let modified = [diff("./.vesper/gates.yml", "modified", 2, 0)];
    let deleted = [diff(".vesper/gates.yaml", "deleted", 0, 10)];
    let code = [diff("server/main.go", "modified", 5, 0)];
    let res = check_gate_storage_policy(STORAGE_INTERNAL, &added).expect("violation");
    assert_eq!(
        (res.status.as_str(), res.id.as_str()),
        (STATUS_FAILED, GATE_STORAGE_POLICY)
    );
    assert!(check_gate_storage_policy(STORAGE_INTERNAL, &modified).is_some());
    assert!(check_gate_storage_policy(STORAGE_INTERNAL, &deleted).is_none());
    assert!(check_gate_storage_policy(STORAGE_INTERNAL, &code).is_none());
    assert!(check_gate_storage_policy(STORAGE_REPO, &added).is_none());
    assert!(check_gate_storage_policy(STORAGE_UNSET, &added).is_none());
}

#[test]
fn inference_storage_state_and_label() {
    let mut inf = InferenceResult {
        evidence: vec![
            "go.mod".into(),
            "go.mod".into(),
            "package.json".into(),
            "x".into(),
        ],
        ..InferenceResult::default()
    };
    assert_eq!(
        inf.inferred_source_label(),
        "inferred (go.mod, package.json)"
    );
    inf.apply_storage_state("", RepoConfig::default());
    assert!(inf.ask_storage_location);
    assert_eq!(inf.gate_storage, STORAGE_UNSET);
    inf.apply_storage_state("INTERNAL", RepoConfig::default());
    assert!(!inf.ask_storage_location);
    assert!(inf.storage_guidance.contains("Do NOT create"));
}

#[test]
fn can_auto_remediate_and_format_prompt() {
    let gate = |id: &str, name: &str, status: &str| GateResult {
        id: id.into(),
        name: name.into(),
        status: status.into(),
        ..GateResult::default()
    };
    let passing = Report {
        status: STATUS_PASSED.into(),
        passed_count: 1,
        checks: vec![gate(GATE_LINT, "Lint", STATUS_PASSED)],
        ..Report::default()
    };
    assert!(!can_auto_remediate(&passing));
    let mut lint_fail_check = gate(GATE_LINT, "Lint & format clean", STATUS_FAILED);
    lint_fail_check.command = "make lint-server".into();
    lint_fail_check.summary = "Check lint failed (exit 1)".into();
    lint_fail_check.detail = "app.go:4: FORBIDDEN_LINT".into();
    let lint_fail = Report {
        status: STATUS_FAILED.into(),
        passed_count: 1,
        failed_count: 1,
        checks: vec![gate(GATE_BUILD, "Build", STATUS_PASSED), lint_fail_check],
        ..Report::default()
    };
    assert!(can_auto_remediate(&lint_fail));
    let mut tampered = lint_fail.clone();
    tampered.config_modified = true;
    assert!(!can_auto_remediate(&tampered));
    let storage_fail = Report {
        status: STATUS_FAILED.into(),
        failed_count: 1,
        checks: vec![gate(
            GATE_STORAGE_POLICY,
            "Repository gate storage policy",
            STATUS_FAILED,
        )],
        ..Report::default()
    };
    assert!(!can_auto_remediate(&storage_fail));

    let target = |report: Report| RemediationTarget {
        repository: "https://github.com/acme/alpha.git".into(),
        branch: "feat/fix-lint".into(),
        title: "Fix lint issue".into(),
        draft: false,
        report,
    };
    let auto = format_remediation_prompt(&[target(lint_fail)], 1, 2, true).expect("auto");
    for want in [
        "attempt 1 of 2",
        "feat/fix-lint",
        "Lint & format clean",
        "make lint-server",
        "FORBIDDEN_LINT",
        "run_pr_gates",
        "request_push",
    ] {
        assert!(auto.contains(want), "missing {want}:\n{auto}");
    }
    assert!(!auto.contains("Build"), "{auto}");
    let manual = format_remediation_prompt(&[target(tampered)], 0, 0, false).expect("manual");
    assert!(
        !manual.contains("automatic PR gate remediation")
            && manual.contains("Do not weaken or bypass")
    );
    assert!(format_remediation_prompt(&[target(passing)], 0, 0, false).is_err());
}

#[test]
fn command_spec_lane_validation_and_inference() {
    let cfg = parse_yaml(
        br#"version: 1
commands:
  build:
    - name: Go build
      run: make build-server
      lane: Go
    - name: Mac build
      run: mac make -C macos build
    - name: iOS build
      run: mac make build-ios
    - name: Worker build
      run: make lint-worker
    - name: Custom dir
      dir: tools/cli
      run: make check
"#,
    )
    .expect("parse");
    let lanes: Vec<String> = cfg.commands.build.iter().map(effective_lane).collect();
    assert_eq!(lanes, ["go", "macos", "ios", "worker", "dir:tools/cli"]);
    assert!(
        parse_yaml(b"version: 1\ncommands:\n  build:\n    - name: Bad\n      run: true\n      lane: 'bad lane!'\n")
            .is_err()
    );
}

#[test]
fn with_gates_skipped_keeps_only_secrets_scan() {
    let strict = preset_policy(PRESET_STRICT);
    let (run, skipped) = with_gates_skipped(&strict);
    assert_eq!(run.enabled_gate_ids(), [GATE_NO_SECRETS_AND_PATTERNS]);
    assert!(run.blocks_auto_push());
    let want: Vec<String> = strict
        .enabled_gate_ids()
        .into_iter()
        .filter(|id| *id != GATE_NO_SECRETS_AND_PATTERNS)
        .map(str::to_string)
        .collect();
    assert_eq!(skipped, want);
}

#[test]
fn skipped_report_status() {
    let (run, skipped) = with_gates_skipped(&preset_policy(PRESET_STANDARD));
    let new_report = || {
        let mut rep =
            Report::new_pending(&run, "Judy", "https://github.com/acme/alpha.git", "feat/x");
        rep.mark_gates_skipped("  skip PR gates  ", &skipped);
        rep
    };
    let mut rep = new_report();
    assert!(rep.gates_skipped);
    assert_eq!(rep.skip_reason, "skip PR gates");
    assert_eq!(rep.total_count, 1 + skipped.len() as i64);
    assert_eq!(rep.skipped_count, skipped.len() as i64);
    for ch in rep.checks.iter().filter(|c| c.status == STATUS_SKIPPED) {
        assert!(!ch.name.is_empty() && ch.summary == SKIPPED_GATE_SUMMARY && !ch.blocking);
    }
    rep.set_check(GateResult {
        id: GATE_NO_SECRETS_AND_PATTERNS.into(),
        status: STATUS_PASSED.into(),
        ..GateResult::default()
    });
    rep.recount(true);
    assert_eq!(rep.status, STATUS_SKIPPED);
    let mut leaked = new_report();
    leaked.set_check(GateResult {
        id: GATE_NO_SECRETS_AND_PATTERNS.into(),
        status: STATUS_FAILED.into(),
        ..GateResult::default()
    });
    leaked.recount(true);
    assert_eq!(leaked.status, STATUS_FAILED);
    let long = "é".repeat(MAX_SKIP_REASON_LENGTH + 10);
    assert_eq!(
        clip_skip_reason(&long).chars().count(),
        MAX_SKIP_REASON_LENGTH
    );
    let fast = Report::new_pending(&preset_policy(PRESET_FAST), "", "", "");
    assert_eq!(fast.status, STATUS_RUNNING);
}

#[test]
fn unified_diff_and_clip_tail() {
    let files = parse_unified_diff(
        "diff --git a/x.go b/x.go\nnew file mode 100644\n+++ b/x.go\n+a\n+b\ndiff --git a/y b/z\nrename to z\n-old\n",
    );
    assert_eq!(files.len(), 2);
    assert_eq!(
        (
            files[0].path.as_str(),
            files[0].status.as_str(),
            files[0].additions
        ),
        ("x.go", "added", 2)
    );
    assert_eq!(
        (
            files[1].path.as_str(),
            files[1].status.as_str(),
            files[1].deletions
        ),
        ("z", "renamed", 1)
    );
    assert_eq!(clip_tail("  abcdef  ", 3), "…\ndef");
    assert_eq!(clip_tail("abc", 0), "abc");
}

#[test]
fn repo_gates_yaml_blocks_vesper_internal_hosts() {
    let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
        .expect("repo root");
    let raw = std::fs::read(repo_root.join(".vesper/gates.yaml")).expect("read .vesper/gates.yaml");
    let cfg = parse_yaml(&raw).expect("parse .vesper/gates.yaml");

    for path in ["package-lock.json", "rust/Cargo.lock"] {
        let leaked = [DiffFile {
            path: path.into(),
            patch: "@@ -1 +1 @@\n+\"resolved\": \"http://cache.vesper.internal/npm/mermaid/-/mermaid-12.4.1.tgz\"\n"
                .into(),
            ..DiffFile::default()
        }];
        let res = check_secrets_and_patterns(&cfg, &leaked);
        assert_eq!(
            res.status, STATUS_FAILED,
            "expected *.vesper.internal in {path} to fail: {}",
            res.detail
        );
    }

    let allowed = [DiffFile {
        path: "rust/crates/vesper-microvm/src/microvm/cache.rs".into(),
        patch: "@@ -1 +1 @@\n+const HOST: &str = \"cache.vesper.internal\";\n".into(),
        ..DiffFile::default()
    }];
    assert_eq!(
        check_secrets_and_patterns(&cfg, &allowed).status,
        STATUS_PASSED
    );
}

#[test]
fn test_paired_and_secrets_handle_game_code_lfs_assets_and_binary_policies() {
    let cfg = parse_yaml(
        br#"
version: 2
max_non_lfs_binary_bytes: 5242880
lfs_required_globs:
  - "assets/**/*.png"
  - "assets/**/*.glb"
"#,
    )
    .expect("valid binary policy yaml");
    assert_eq!(cfg.max_non_lfs_binary_bytes, Some(5_242_880));
    assert_eq!(
        cfg.lfs_required_globs,
        vec!["assets/**/*.png", "assets/**/*.glb"]
    );

    // Reject max_non_lfs_binary_bytes: 0
    assert!(parse_yaml(b"version: 1\nmax_non_lfs_binary_bytes: 0\n").is_err());

    // 1. Asset-only PR (LFS pointer + .import + .wav) skips test_paired cleanly.
    let oid = "9f3a1b2c0000000000000000000000000000000000000000000000000000abcd";
    let asset_only = [
        DiffFile {
            path: "assets/sprites/hero.png".into(),
            status: "added".into(),
            additions: 3,
            lfs_pointer: true,
            lfs_size_bytes: Some(4_404_019),
            patch: format!(
                "@@ -0,0 +1,3 @@\n+version https://git-lfs.github.com/spec/v1\n+oid sha256:{oid}\n+size 4404019\n"
            ),
            ..DiffFile::default()
        },
        DiffFile {
            path: "assets/sprites/hero.png.import".into(),
            status: "added".into(),
            additions: 5,
            patch: "@@ -0,0 +1,2 @@\n+[remap]\n+importer=\"texture\"\n".into(),
            ..DiffFile::default()
        },
        DiffFile {
            path: "audio/jump.wav".into(),
            status: "added".into(),
            binary: true,
            size_bytes: Some(200_000),
            ..DiffFile::default()
        },
    ];
    let paired = check_test_paired(&cfg, &asset_only);
    assert_eq!(paired.status, STATUS_SKIPPED);

    // 2. Game source extensions (.gd, .lua, .wgsl, .glsl, .hlsl) still require paired tests.
    for ext in [
        "scripts/player.gd",
        "scripts/ai.lua",
        "shaders/water.wgsl",
        "shaders/bloom.glsl",
    ] {
        let code_only = [diff(ext, "modified", 12, 2)];
        let res = check_test_paired(&cfg, &code_only);
        assert_eq!(
            res.status, STATUS_FAILED,
            "expected {ext} without tests to fail test_paired"
        );
    }

    // 3. check_secrets_and_patterns reports binary_unscanned_files explicitly and passes compliant assets.
    let sec_ok = check_secrets_and_patterns(&cfg, &asset_only);
    assert_eq!(sec_ok.status, STATUS_PASSED, "detail: {}", sec_ok.detail);
    assert!(
        sec_ok.summary.contains("binary_unscanned_files=2"),
        "expected explicit binary_unscanned_files count in summary: {}",
        sec_ok.summary
    );
    assert!(sec_ok.detail.contains("assets/sprites/hero.png"));
    assert!(sec_ok.detail.contains("audio/jump.wav"));

    // 4. Raw oversized binary outside LFS fails max_non_lfs_binary_bytes.
    let oversized_raw = [DiffFile {
        path: "audio/boss_theme.wav".into(),
        status: "added".into(),
        binary: true,
        size_bytes: Some(12 << 20),
        ..DiffFile::default()
    }];
    let sec_big = check_secrets_and_patterns(&cfg, &oversized_raw);
    assert_eq!(sec_big.status, STATUS_FAILED);
    assert!(sec_big.detail.contains("max_non_lfs_binary_bytes"));

    // 5. File matching lfs_required_globs committed without LFS fails.
    let untracked_lfs = [DiffFile {
        path: "assets/models/boss.glb".into(),
        status: "added".into(),
        binary: true,
        size_bytes: Some(1024),
        ..DiffFile::default()
    }];
    let sec_req = check_secrets_and_patterns(&cfg, &untracked_lfs);
    assert_eq!(sec_req.status, STATUS_FAILED);
    assert!(sec_req.detail.contains("lfs_required_globs"));

    // 6. Text engine files (.tscn / .ron) are still fully scanned for secrets.
    let leaked_scene = [DiffFile {
        path: "scenes/main.tscn".into(),
        status: "modified".into(),
        additions: 1,
        patch: concat!(
            "@@ -1 +1 @@\n+api_key = \"sk-",
            "proj-1234567890abcdefghijklmnop\"\n"
        )
        .into(),
        ..DiffFile::default()
    }];
    let sec_scene = check_secrets_and_patterns(&cfg, &leaked_scene);
    assert_eq!(sec_scene.status, STATUS_FAILED);
    assert!(sec_scene.summary.contains("1 secret hit"));
}

#[test]
fn test_mac_changed_triggers_full_suite_for_rust_ffi_paths() {
    let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
        .expect("repo root");
    let script = repo_root.join("scripts/test-mac-changed.sh");

    for path in [
        "rust/vesper-client/src/lib.rs",
        "rust/crates/vesper-design/src/lib.rs",
        "rust/crates/vesper-proto/src/lib.rs",
        "rust/Cargo.lock",
        "scripts/build-rust-apple.sh",
    ] {
        let out = std::process::Command::new("bash")
            .arg(&script)
            .arg("--list")
            .current_dir(repo_root)
            .env("VESPER_CHANGED_FILES", path)
            .output()
            .expect("run test-mac-changed.sh");
        assert!(out.status.success(), "script failed for {path}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            "ALL",
            "expected full macOS suite for {path}"
        );
    }
}

#[test]
fn effective_lane_serializes_rust_and_apple_ffi_commands() {
    let cmd = |dir: &str, run: &str, lane: &str| CommandSpec {
        dir: dir.into(),
        run: run.into(),
        lane: lane.into(),
        ..CommandSpec::default()
    };

    for (desc, spec, want) in [
        (
            "rust server build",
            cmd("", "make build-rust-server", ""),
            "rust",
        ),
        ("rust lint", cmd("", "make lint-rust", ""), "rust"),
        ("rust tests", cmd("", "make test-rust", ""), "rust"),
        (
            "cargo clippy",
            cmd("", "cargo clippy --all-targets", ""),
            "rust",
        ),
        (
            "cargo with env prefix",
            cmd("", "RUSTFLAGS=-Dwarnings cargo nextest run", ""),
            "rust",
        ),
        (
            "macOS Swift build with rust FFI",
            cmd(
                "",
                "if [ \"${VESPER_MACOS:-}\" = \"1\" ]; then\n  scripts/mac-rust-ffi.sh && mac make -C macos build\nfi",
                "",
            ),
            "rust",
        ),
        (
            "iOS build with rust FFI",
            cmd("", "scripts/mac-rust-ffi.sh && mac make build-ios", ""),
            "rust",
        ),
        (
            "macOS tests with rust FFI",
            cmd(
                "",
                "scripts/mac-rust-ffi.sh && mac make test-mac-changed",
                "",
            ),
            "rust",
        ),
        ("rust dir command", cmd("rust", "make check", ""), "rust"),
        (
            "changed-only cargo in a subdirectory",
            cmd("tools", "vesper_changed rust lint -- -D warnings", ""),
            "rust",
        ),
        (
            "pure macOS build",
            cmd("", "mac make -C macos build", ""),
            "macos",
        ),
        ("pure iOS build", cmd("", "mac make build-ios", ""), "ios"),
        (
            "swift entrypoint lint",
            cmd("", "make lint-macos", ""),
            "default",
        ),
        (
            "vendor agnostic lint",
            cmd("", "make lint-vendor-agnostic", ""),
            "default",
        ),
        (
            "non-command cargo filename",
            cmd("", "cat Cargo.toml", ""),
            "default",
        ),
        (
            "explicit lane override",
            cmd("", "cargo test", "custom"),
            "custom",
        ),
    ] {
        assert_eq!(effective_lane(&spec), want, "{desc}");
    }

    // Verify Vesper's checked-in .vesper/gates.yaml puts every Rust command
    // into one shared serialization lane/pool ("linux-rust" in v2, "rust" in v1)
    // so none overlap inside one microVM.
    let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
        .expect("repo root");
    let raw = std::fs::read(repo_root.join(".vesper/gates.yaml")).expect("read .vesper/gates.yaml");
    let cfg = parse_yaml(&raw).expect("parse .vesper/gates.yaml");
    let mut rust_lanes = std::collections::BTreeSet::new();
    for spec in cfg
        .commands
        .build
        .iter()
        .chain(&cfg.commands.lint)
        .chain(&cfg.commands.tests)
    {
        let expect_rust = spec.run.contains("rust") || spec.run.contains("cargo");
        if expect_rust {
            let lane = effective_lane(spec);
            assert!(
                matches!(lane.as_str(), "rust" | "linux-rust"),
                "expected {:?} ({:?}) in rust/linux-rust lane, got {:?}",
                spec.name,
                spec.run,
                lane
            );
            rust_lanes.insert(lane);
        }
    }
    assert_eq!(
        rust_lanes.len(),
        1,
        "all Rust commands must share one pool/lane: {rust_lanes:?}"
    );
}

#[test]
fn parse_yaml_v2_artifacts_checks_and_skip_if_only_inversion() {
    let raw = br#"
version: 2
paths:
  docs-only:
    - "docs/*.md"
    - "README.md"
  swift-only:
    - "macos/Sources/**/*.swift"
    - "ios/**"
artifacts:
  - id: rust-ffi
    build: scripts/build-rust-apple.sh
    key: scripts/build-rust-apple.sh --print-stamp
    outputs:
      - "macos/staged/rust-ffi"
    needs:
      - linux
      - apple-sysroot
    timeout: 15m
checks:
  - id: rust-lint
    run: make lint-rust
    needs: [linux, toolchain]
    pool: linux-rust
    skip_if_only: [docs-only, swift-only]
    timeout: 15m
    ci_job: rust
  - id: mac-build
    gate: build
    run: mac make -C macos build
    needs: [mac, "artifact:rust-ffi"]
    pool: mac
    skip_if_only: [docs-only]
    timeout: 900
    ci_job: macos
    hermetic: false
  - id: live-stack-e2e
    gate: tests
    where: ci
    ci_job: macos-e2e
"#;
    let cfg = parse_yaml(raw).expect("parse v2 yaml");
    assert_eq!(cfg.version, 2);
    assert_eq!(cfg.artifacts.len(), 1);
    assert_eq!(cfg.artifacts[0].id, "rust-ffi");
    assert_eq!(cfg.artifacts[0].timeout_seconds, 900);
    assert_eq!(cfg.checks.len(), 3);

    // Lowered commands populate build / lint / tests seamlessly.
    assert_eq!(cfg.commands.lint.len(), 1);
    let rust_lint = &cfg.commands.lint[0];
    assert_eq!(rust_lint.id, "rust-lint");
    assert_eq!(effective_lane(rust_lint), "linux-rust");
    assert_eq!(rust_lint.timeout_seconds, 900);
    assert!(rust_lint.hermetic);

    assert_eq!(cfg.commands.build.len(), 1);
    let mac_build = &cfg.commands.build[0];
    assert_eq!(mac_build.id, "mac-build");
    assert_eq!(effective_lane(mac_build), "mac");
    assert!(!mac_build.hermetic);
    assert_eq!(mac_build.needs, ["mac", "artifact:rust-ffi"]);

    assert_eq!(cfg.commands.tests.len(), 1);
    let ci_only = &cfg.commands.tests[0];
    assert_eq!(ci_only.id, "live-stack-e2e");
    assert_eq!(ci_only.run_where, "ci");
    assert!(ci_only.run.is_empty());
    assert_eq!(ci_only.ci_job, "macos-e2e");

    // Inverted `skip_if_only`: skipped ONLY when non-empty and EVERY path matches.
    assert!(!command_matches_changed(
        rust_lint,
        &["README.md".into(), "docs/guide.md".into()]
    ));
    assert!(!command_matches_changed(
        rust_lint,
        &["README.md".into(), "macos/Sources/App/Foo.swift".into()]
    ));
    assert!(
        command_matches_changed(
            rust_lint,
            &["README.md".into(), "new_unlisted_dir/surprise.toml".into()]
        ),
        "unknown new directory must trigger checks by default"
    );
    assert!(
        command_matches_changed(rust_lint, &[]),
        "empty changed list must not skip checks"
    );

    // 3-tier `resolve` preserves v2 artifacts, paths, and checks.
    let resolved = resolve(
        &RepoConfig::default(),
        &cfg,
        &RepoConfig::default(),
        "inferred",
    );
    assert_eq!(resolved.config.version, 2);
    assert_eq!(resolved.config.artifacts.len(), 1);
    assert_eq!(resolved.config.checks.len(), 3);

    // Validation errors for broken v2 references.
    assert!(
        parse_yaml(
            b"version: 2\nchecks:\n  - id: bad-skip\n    gate: lint\n    run: true\n    skip_if_only: [missing-set]\n"
        )
        .is_err()
    );
    assert!(
        parse_yaml(
            b"version: 2\nchecks:\n  - id: bad-art\n    gate: build\n    run: true\n    needs: [\"artifact:missing\"]\n"
        )
        .is_err()
    );
    assert!(
        parse_yaml(b"version: 2\nchecks:\n  - id: missing-run\n    gate: lint\n").is_err(),
        "local check without run must fail validation"
    );
}

fn collect_rust_source_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    let entries = std::fs::read_dir(dir).expect("read_dir");
    for entry in entries {
        let entry = entry.expect("dir entry");
        let name = entry.file_name();
        if name == "target" || name == ".git" {
            continue;
        }
        let ft = entry.file_type().expect("file_type");
        let path = entry.path();
        if ft.is_dir() {
            collect_rust_source_files(&path, out);
        } else if ft.is_file() && path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

#[test]
fn repo_gates_yaml_never_skips_rust_embedded_files() {
    let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
        .expect("repo root")
        .canonicalize()
        .expect("canonical repo root");
    let raw = std::fs::read(repo_root.join(".vesper/gates.yaml")).expect("read .vesper/gates.yaml");
    let cfg = parse_yaml(&raw).expect("parse .vesper/gates.yaml");
    assert_eq!(cfg.version, 2);

    let rust_lint = cfg
        .commands
        .lint
        .iter()
        .find(|c| c.id == "rust-lint")
        .expect("rust-lint check");
    let rust_tests = cfg
        .commands
        .tests
        .iter()
        .find(|c| c.id == "rust-tests")
        .expect("rust-tests check");

    let inc_re = Regex::new(r#"include_(?:str|bytes)!\s*\(\s*"([^"]+)"\s*\)"#).expect("inc regex");
    let mut rs_files = Vec::new();
    collect_rust_source_files(&repo_root.join("rust"), &mut rs_files);

    let mut embedded_rel_paths = std::collections::BTreeSet::new();
    for rs_path in rs_files {
        let Ok(src) = std::fs::read_to_string(&rs_path) else {
            continue;
        };
        let parent = rs_path.parent().expect("rs parent");
        for cap in inc_re.captures_iter(&src) {
            let target = &cap[1];
            if target.contains('{') || target.contains('$') {
                continue;
            }
            let resolved = parent
                .join(target)
                .canonicalize()
                .unwrap_or_else(|e| panic!("embedded path {target:?} in {rs_path:?}: {e}"));
            let rel = resolved
                .strip_prefix(&repo_root)
                .expect("inside repo root")
                .to_string_lossy()
                .replace('\\', "/");
            embedded_rel_paths.insert(rel);
        }
    }
    assert!(
        !embedded_rel_paths.is_empty(),
        "expected include_str!/include_bytes! targets under rust/"
    );

    for rel in &embedded_rel_paths {
        let single = [rel.clone()];
        assert!(
            command_matches_changed(rust_lint, &single),
            "embedded Rust file {rel:?} must trigger rust-lint"
        );
        assert!(
            command_matches_changed(rust_tests, &single),
            "embedded Rust file {rel:?} must trigger rust-tests"
        );
    }
}

#[test]
fn repo_gates_yaml_runs_gpui_tests_for_desktop_changes() {
    let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
        .expect("repo root");
    let raw = std::fs::read(repo_root.join(".vesper/gates.yaml")).expect("read .vesper/gates.yaml");
    let cfg = parse_yaml(&raw).expect("parse .vesper/gates.yaml");
    let gpui = cfg
        .commands
        .tests
        .iter()
        .find(|c| c.id == "gpui-tests")
        .expect("gpui-tests check");
    // Deferring needs a CI job to defer to, and the `gpui` probe to decide.
    assert_eq!(gpui.ci_job, "macos");
    assert!(gpui.needs.iter().any(|n| n == "gpui"), "{:?}", gpui.needs);

    for f in [
        "rust/vesper-gpui/src/main.rs",
        "rust/vesper-gpui/PARITY.md",
        "rust/crates/client/vesper-client-store/src/lib.rs",
        "macos/Makefile",
    ] {
        assert!(
            command_matches_changed(gpui, &[f.to_string()]),
            "{f} must reach gpui-tests"
        );
    }
    for f in [
        "rust/crates/vesper-runner/src/lib.rs",
        "migrations/0001_init.sql",
        "docs/dev/native-mac-app.md",
    ] {
        assert!(
            !command_matches_changed(gpui, &[f.to_string()]),
            "{f} must not start a GPUI build"
        );
    }
}

#[test]
fn verdict_recount_classify_failure_and_remediation_guard() {
    // 1. `classify_command_failure` precedence rules.
    assert_eq!(
        classify_command_failure(Some(1), None, false, true, "", None),
        (OUTCOME_ERROR, "oom_or_signal")
    );
    assert_eq!(
        classify_command_failure(None, Some(9), false, false, "", None),
        (OUTCOME_ERROR, "oom_or_signal")
    );
    assert_eq!(
        classify_command_failure(
            Some(101),
            None,
            false,
            false,
            "Cannot allocate memory",
            None
        ),
        (OUTCOME_ERROR, "oom_or_signal")
    );
    assert_eq!(
        classify_command_failure(
            Some(127),
            None,
            false,
            false,
            "mac: command not found",
            None
        ),
        (OUTCOME_ERROR, "missing_tool")
    );
    assert_eq!(
        classify_command_failure(
            None,
            Some(9),
            true,
            false,
            "Blocking waiting for file lock on build directory",
            None
        ),
        (OUTCOME_ERROR, "lock_timeout")
    );
    assert_eq!(
        classify_command_failure(None, Some(9), true, false, "running slow suite...", None),
        (OUTCOME_ERROR, "timeout")
    );
    assert_eq!(
        classify_command_failure(Some(143), Some(15), false, false, "terminated", None),
        (OUTCOME_ERROR, "oom_or_signal")
    );
    for snippet in [
        "sandbox-exec: profile denied file-write-create",
        "Operation not permitted",
        "Agreeing to the Xcode/iOS license: Xcode license must be accepted",
        "error[E0463]: can't find crate for `std` — the Rust standard library for aarch64-apple-darwin",
        "sccache: error: ReadOnly storage backend",
        "Blocking waiting for file lock on package cache",
    ] {
        assert_eq!(
            classify_command_failure(Some(1), None, false, false, snippet, None),
            (OUTCOME_ERROR, "infra_fault"),
            "expected infra_fault for {snippet:?}"
        );
    }
    assert_eq!(
        classify_command_failure(
            Some(101),
            None,
            false,
            false,
            "error[E0412]: cannot find type `ReadOnly` in this scope",
            None
        ),
        (OUTCOME_FAIL, "code_failure")
    );
    assert_eq!(
        classify_command_failure(
            Some(100),
            None,
            false,
            false,
            "thread 'auth_profiles::tests' panicked: assertion `left == right` failed: AuthAccessMode::ReadOnly\nFAIL [ 0.012s] vesper-runner auth_profiles::tests",
            None
        ),
        (OUTCOME_FAIL, "code_failure")
    );
    assert_eq!(
        classify_command_failure(
            Some(101),
            None,
            false,
            false,
            "Blocking waiting for file lock on build directory\n   Compiling foo v0.1.0\nerror[E0308]: mismatched types\nerror: could not compile `foo`",
            None
        ),
        (OUTCOME_FAIL, "code_failure")
    );

    // 2. `Report::recount` wire status + v2 verdict + auto-remediation suppression.
    let mut inconclusive = Report {
        checks: vec![
            GateResult {
                id: "rust-lint".into(),
                status: STATUS_PASSED.into(),
                outcome: OUTCOME_PASS.into(),
                ..GateResult::default()
            },
            GateResult {
                id: "mac-tests".into(),
                status: STATUS_FAILED.into(),
                outcome: OUTCOME_ERROR.into(),
                cause_code: "missing_tool".into(),
                ..GateResult::default()
            },
            GateResult {
                id: "live-stack-e2e".into(),
                status: STATUS_SKIPPED.into(),
                outcome: OUTCOME_DEFERRED.into(),
                ..GateResult::default()
            },
        ],
        ..Report::default()
    };
    inconclusive.recount(true);
    assert_eq!(inconclusive.status, STATUS_FAILED);
    assert_eq!(inconclusive.verdict, VERDICT_INCONCLUSIVE);
    assert_eq!(inconclusive.passed_count, 1);
    assert_eq!(inconclusive.failed_count, 0);
    assert_eq!(inconclusive.error_count, 1);
    assert_eq!(inconclusive.deferred_count, 1);
    assert_eq!(inconclusive.skipped_count, 1);
    assert!(
        !can_auto_remediate(&inconclusive),
        "infra error must never trigger automatic LLM remediation"
    );

    // Mixed `fail` + `error`: verdict is `failed`, still must NOT auto-remediate while infra is broken.
    let mut mixed = inconclusive.clone();
    mixed.checks.push(GateResult {
        id: "vendor-agnostic-lint".into(),
        status: STATUS_FAILED.into(),
        outcome: OUTCOME_FAIL.into(),
        cause_code: "code_failure".into(),
        ..GateResult::default()
    });
    mixed.recount(true);
    assert_eq!(mixed.status, STATUS_FAILED);
    assert_eq!(mixed.verdict, VERDICT_FAILED);
    assert_eq!(mixed.failed_count, 1);
    assert_eq!(mixed.error_count, 1);
    assert!(!can_auto_remediate(&mixed));

    // Pure `pass` + `deferred` + `not_applicable` -> `passed`.
    let mut clean = Report {
        checks: vec![
            GateResult {
                id: "gates-ci-parity".into(),
                outcome: OUTCOME_PASS.into(),
                ..GateResult::default()
            },
            GateResult {
                id: "rust-lint".into(),
                outcome: OUTCOME_NOT_APPLICABLE.into(),
                ..GateResult::default()
            },
            GateResult {
                id: "live-stack-e2e".into(),
                outcome: OUTCOME_DEFERRED.into(),
                ..GateResult::default()
            },
        ],
        ..Report::default()
    };
    clean.recount(true);
    assert_eq!(clean.status, STATUS_PASSED);
    assert_eq!(clean.verdict, VERDICT_PASSED);
    assert_eq!(clean.passed_count, 1);
    assert_eq!(clean.skipped_count, 2);
    assert_eq!(clean.deferred_count, 1);

    // Tier 1 `check_base_is_current`.
    assert!(check_base_is_current(None, "main", "abcdef123456").is_none());
    assert!(check_base_is_current(Some(true), "main", "abcdef123456").is_none());
    let stale =
        check_base_is_current(Some(false), "main", "abcdef1234567890").expect("stale branch");
    assert_eq!(stale.id, GATE_BASE_IS_CURRENT);
    assert_eq!(stale.status, STATUS_FAILED);
    assert_eq!(stale.outcome, OUTCOME_FAIL);
    assert!(stale.summary.contains("origin/main"));
}
