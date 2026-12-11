//! Ports of the `Infer` tests in `server/internal/prgates/prgates_test.go`
//! and `gate_storage_test.go`.

use std::collections::BTreeMap;

use super::*;
use crate::personas::prgates_policy::PRESET_STRICT;
use crate::prgates::config::{CommandSet, parse_yaml};

fn files(entries: &[(&str, &str)]) -> BTreeMap<String, Vec<u8>> {
    entries
        .iter()
        .map(|(k, v)| (k.to_string(), v.as_bytes().to_vec()))
        .collect()
}

fn go_files() -> BTreeMap<String, Vec<u8>> {
    files(&[("go.mod", "module example.com/work\n\ngo 1.24\n")])
}

fn internal_cfg() -> RepoConfig {
    RepoConfig {
        version: 1,
        commands: CommandSet {
            tests: vec![CommandSpec {
                name: "Go".into(),
                run: "go test ./...".into(),
                ..CommandSpec::default()
            }],
            ..CommandSet::default()
        },
        ..RepoConfig::default()
    }
}

#[test]
fn infer_multi_stack_repo() {
    let res = infer(&files(&[
        ("server/go.mod", "module example.com/app\n\ngo 1.24\n"),
        (
            "web/package.json",
            r#"{
            "scripts": {"typecheck": "tsc --noEmit", "lint": "eslint .", "test": "vitest run"},
            "devDependencies": {"typescript": "^5.0.0"}
        }"#,
        ),
        ("Makefile", "gen-check:\n\t@echo ok\n"),
    ]));
    assert_eq!(res.stacks, ["go", "typescript"]);
    assert_eq!(res.recommended_preset, PRESET_STRICT);
    let codegen = &res.suggested_config.commands.codegen;
    assert_eq!(codegen.len(), 1);
    assert_eq!(codegen[0].run, "make gen-check");
    if let Err(e) = parse_yaml(res.suggested_yaml.as_bytes()) {
        panic!(
            "inferred YAML did not round-trip: {e}\n{}",
            res.suggested_yaml
        );
    }
    let c = &res.suggested_config.commands;
    assert_eq!(c.build[0].name, "Go build (server)");
    assert_eq!(c.build[0].when_changed, ["server/**"]);
    assert_eq!(c.build[1].run, "npm run typecheck");
    assert_eq!(c.lint[0].run, r#"go vet ./... && test -z "$(gofmt -l .)""#);
    assert_eq!(
        res.evidence,
        ["Makefile", "server/go.mod", "web/package.json"]
    );
}

#[test]
fn infer_yaml_round_trips_to_the_suggested_config() {
    let res = infer(&files(&[
        ("go.mod", "module x\n"),
        ("Cargo.toml", "[package]\n"),
        ("pyproject.toml", "[tool.ruff]\n[tool.mypy]\n"),
        ("Package.swift", "// swift-tools-version: 6.0\n"),
    ]));
    let parsed = parse_yaml(res.suggested_yaml.as_bytes()).expect("parses");
    assert_eq!(parsed.commands, res.suggested_config.commands);
    assert_eq!(parsed.test_globs, res.suggested_config.test_globs);
    assert!(
        res.suggested_yaml
            .starts_with("version: 1\ncommands:\n  build:\n    - name: ")
    );
    assert!(res.suggested_yaml.contains("  - '**/*_test.go'\n"));
}

#[test]
fn infer_package_managers_and_root_swift_note() {
    let res = infer(&files(&[
        (
            "web/package.json",
            r#"{"scripts":{"typecheck":"tsc --noEmit","lint":"eslint .","test":"vitest"},"devDependencies":{"typescript":"^5"}}"#,
        ),
        ("web/pnpm-lock.yaml", "lockfileVersion: '9.0'\n"),
        ("Package.swift", "// swift-tools-version: 6.0\n"),
    ]));
    assert!(
        res.suggested_config
            .commands
            .tests
            .iter()
            .any(|c| c.run == "pnpm test"),
        "{:?}",
        res.suggested_config.commands.tests
    );
    assert!(res.notes.iter().all(|n| !n.contains("make -C  test")));
    assert!(res.notes.iter().any(|n| n.contains("`mac swift test`")));
}

#[test]
fn infer_package_json_variants() {
    let res = infer(&files(&[
        (
            "package.json",
            r#"{"scripts":{"build":"tsc","test":"echo \"Error: no test specified\" && exit 1"}}"#,
        ),
        ("bun.lockb", ""),
        ("bad/package.json", "{not json"),
    ]));
    assert_eq!(res.stacks, ["node"]);
    assert_eq!(res.suggested_config.commands.build[0].run, "bun run build");
    assert!(res.suggested_config.commands.tests.is_empty());
    assert_eq!(res.evidence, ["package.json"]);
}

#[test]
fn infer_nothing_recommends_fast_with_a_note() {
    let res = infer(&files(&[("README.md", "hi")]));
    assert_eq!(res.recommended_preset, "fast");
    assert_eq!(res.notes.len(), 1);
    assert!(res.stacks.is_empty());
    assert_eq!(res.inferred_source_label(), "inferred");
}

#[test]
fn infer_makefile_fallbacks_and_workflows() {
    let res = infer(&files(&[
        (
            "Makefile",
            "# c\nbuild:\n\tx\nlint: a\ntest:\n\t@t\n.PHONY: build\nFOO=bar:\n",
        ),
        (".github/workflows/ci.yml", "on: push\n"),
        (".github/workflows/notes.txt", "x"),
    ]));
    let c = &res.suggested_config.commands;
    assert_eq!(
        (
            c.build[0].run.as_str(),
            c.lint[0].run.as_str(),
            c.tests[0].run.as_str()
        ),
        ("make build", "make lint", "make test")
    );
    assert_eq!(res.evidence, ["Makefile", ".github/workflows/ci.yml"]);
    assert_eq!(res.recommended_preset, "fast");
}

#[test]
fn infer_reports_an_existing_gates_yaml() {
    let res = infer(&files(&[(
        ".vesper/gates.yaml",
        "version: 1\ncommands:\n  tests:\n    - name: Go test\n      run: go test ./...\n",
    )]));
    assert!(res.has_existing_yaml && res.existing_valid);
    assert_eq!(res.existing_path, ".vesper/gates.yaml");
    assert!(!res.ask_storage_location);
    let v2 = infer(&files(&[(
        ".vesper/gates.yaml",
        "version: 2\nchecks:\n  - id: go-test\n    gate: tests\n    run: go test ./...\n",
    )]));
    assert!(v2.has_existing_yaml && v2.existing_valid);
    let bad = infer(&files(&[(".vesper/gates.yml", "version: 99\n")]));
    assert!(bad.has_existing_yaml && !bad.existing_valid && !bad.existing_error.is_empty());
}

#[test]
fn inference_result_apply_storage_state() {
    // 1. Fresh repo must ask first.
    let fresh = infer(&go_files());
    assert!(fresh.ask_storage_location && fresh.gate_storage == STORAGE_UNSET);
    assert!(
        fresh
            .storage_guidance
            .contains("Ask the person BEFORE creating .vesper/gates.yaml")
    );

    // 2. Repo with an existing gates.yaml must not ask.
    let with_yaml = infer(&files(&[
        ("go.mod", "module example.com/vesper\n\ngo 1.24\n"),
        (
            ".vesper/gates.yaml",
            "version: 1\ncommands:\n  tests:\n    - name: Go test\n      run: go test ./...\n",
        ),
    ]));
    assert!(!with_yaml.ask_storage_location);

    // 3. Internal storage must not ask and must forbid gates.yaml.
    let mut internal = infer(&go_files());
    internal.apply_storage_state(STORAGE_INTERNAL, internal_cfg());
    assert!(
        !internal.ask_storage_location
            && internal.gate_storage == STORAGE_INTERNAL
            && internal.has_internal_config
    );
    assert!(
        internal
            .storage_guidance
            .contains("Do NOT create or modify .vesper/gates.yaml")
    );

    // 4. Explicit repo storage must not ask.
    let mut repo = infer(&go_files());
    repo.apply_storage_state(STORAGE_REPO, RepoConfig::default());
    assert!(!repo.ask_storage_location && repo.gate_storage == STORAGE_REPO);

    // 5. Legacy internal config with storage unset must not ask.
    let mut legacy = infer(&go_files());
    legacy.apply_storage_state(STORAGE_UNSET, internal_cfg());
    assert!(!legacy.ask_storage_location && legacy.has_internal_config);
}

#[test]
fn marshal_yaml_quotes_like_yaml_v3() {
    let cfg = RepoConfig {
        commands: CommandSet {
            lint: vec![CommandSpec {
                name: "a: b".into(),
                run: "true".into(),
                dir: "x".into(),
                when_changed: vec!["x/**".into()],
                timeout_seconds: 9,
                ..CommandSpec::default()
            }],
            ..CommandSet::default()
        },
        ..RepoConfig::default()
    };
    assert_eq!(
        marshal_yaml(&cfg),
        "version: 1\ncommands:\n  lint:\n    - name: 'a: b'\n      dir: x\n      run: \"true\"\n      when_changed:\n        - x/**\n      timeout_seconds: 9\n"
    );
}
