//! Additional PR gate pieces:
//! - Preset catalog descriptions and [`Policy::prompt_markdown`] (`catalog.rs`)
//! - [`validate_yaml_with_samples`] and YAML config validation (`yaml_preview.rs`)
//! - [`check_unwired_exports`] behind a narrow [`CodeGraphIndex`] trait seam (`unwired.rs`)

pub mod catalog;
pub mod unwired;
pub mod yaml_preview;

pub use catalog::{
    CatalogData, GateDescriptor, Policy, PresetInfo, catalog, normalize_gate_storage,
    preset_policy, total_gates,
};
pub use unwired::{
    CallersQuery, CodeGraphIndex, Reference, Symbol, SymbolKind, SymbolsQuery,
    check_unwired_exports,
};
pub use yaml_preview::{
    ArtifactSpec, CheckSpec, CommandSet, CommandSpec, DiffFile, GateResult, PatternRule,
    RepoConfig, ValidateYamlPreviewResult, check_secrets_and_patterns, command_matches_changed,
    match_any_glob, match_changed_commands, match_glob, parse_human_duration_seconds, parse_yaml,
    validate_yaml_with_samples,
};

#[cfg(test)]
mod tests {
    use super::*;
    use catalog::{
        GATE_NO_UNWIRED_EXPORTS, PRESET_FAST, PRESET_STANDARD, PRESET_STRICT, RUN_MODE_ASK,
        STORAGE_INTERNAL, STORAGE_REPO, STORAGE_UNSET,
    };
    use yaml_preview::{STATUS_FAILED, STATUS_PASSED, STATUS_SKIPPED};

    struct FakeGraph {
        symbols: Vec<Symbol>,
        callers: Vec<(String, Reference)>,
    }

    impl CodeGraphIndex for FakeGraph {
        fn supported_file(&self, rel_path: &str) -> bool {
            rel_path.ends_with(".go") || rel_path.ends_with(".swift") || rel_path.ends_with(".ts")
        }

        fn query_symbols(&self, query: &SymbolsQuery) -> Vec<Symbol> {
            self.symbols
                .iter()
                .filter(|s| s.file.starts_with(&query.path_prefix))
                .take(query.limit)
                .cloned()
                .collect()
        }

        fn query_callers(&self, query: &CallersQuery) -> Vec<Reference> {
            self.callers
                .iter()
                .filter(|(name, _)| name == &query.symbol)
                .map(|(_, r)| r.clone())
                .take(query.limit)
                .collect()
        }
    }

    #[test]
    fn catalog_contains_all_gates_and_presets() {
        let cat = catalog();
        assert_eq!(cat.gates.len(), total_gates());
        assert_eq!(cat.presets.len(), 4);
        assert!(cat.gates.iter().all(|g| !g.description.is_empty()));
        assert!(cat.presets.iter().all(|p| !p.description.is_empty()));
    }

    #[test]
    fn prompt_markdown_respects_storage_and_modes() {
        let std_pol = preset_policy(PRESET_STANDARD);
        let unset = std_pol.prompt_markdown("Judy", None, STORAGE_UNSET);
        assert!(unset.contains("First-time gate setup"));
        assert!(unset.contains("Automatic remediation"));
        // The policy's own gates stay inline; how to run, skip and fix any
        // gate is the vesper-pr-gates reference's, not repeated per chat.
        assert!(unset.contains("`vesper-pr-gates` skill"));
        for moved in ["Merge first", "Draft-first", "skip_gates_reason"] {
            assert!(!unset.contains(moved), "{moved}");
        }

        let internal_cfg = RepoConfig {
            version: 1,
            commands: CommandSet {
                tests: vec![CommandSpec {
                    name: "Unit".into(),
                    run: "go test ./...".into(),
                    ..Default::default()
                }],
                ..Default::default()
            },
            ..Default::default()
        };
        let internal = std_pol.prompt_markdown("Judy", Some(&internal_cfg), STORAGE_INTERNAL);
        assert!(internal.contains("Internal in Vesper"));
        assert!(internal.contains("Configured repo gate commands"));
        assert!(internal.contains("`go test ./...` (Unit)"));

        let repo_md = std_pol.prompt_markdown("Judy", None, STORAGE_REPO);
        assert!(repo_md.contains("In-repo (`.vesper/gates.yaml`)"));

        let mut ask_pol = preset_policy(PRESET_FAST);
        ask_pol.run_mode = RUN_MODE_ASK.into();
        ask_pol.auto_remediate = Some(false);
        let ask_md = ask_pol.prompt_markdown("Judy", None, STORAGE_UNSET);
        assert!(ask_md.contains("**Ask first:**"));
        assert!(!ask_md.contains("Automatic remediation"));
    }

    #[test]
    fn validate_yaml_with_samples_matches_commands_and_patterns() {
        let raw = r#"
version: 1
commands:
  tests:
    - name: Go server tests
      run: go test ./internal/foo
      when_changed:
        - "server/**/*.go"
forbidden_patterns:
  - id: no-panic
    name: Disallow panic
    pattern: '\bpanic\('
    paths:
      - "server/**/*.go"
"#;
        let res = validate_yaml_with_samples(
            raw,
            &["server/internal/foo/a.go".into()],
            &[r#"panic("boom")"#.into()],
        );
        assert!(res.valid, "err: {}", res.error);
        assert!(res.matched_commands.contains_key("tests"));
        assert_eq!(res.pattern_violations.len(), 1);
        assert!(res.pattern_violations[0].contains("no-panic"));

        let bad = validate_yaml_with_samples("version: 99\n", &[], &[]);
        assert!(!bad.valid);
        assert!(bad.error.contains("version 1"));

        let v2_raw = r#"
version: 2
paths:
  docs-only:
    - "docs/*.md"
    - "README.md"
artifacts:
  - id: rust-ffi
    build: scripts/build-rust-apple.sh
    key: scripts/build-rust-apple.sh --print-stamp
    outputs:
      - "macos/staged/rust-ffi"
    timeout: 15m
checks:
  - id: rust-lint
    gate: lint
    run: make lint-rust
    pool: linux-rust
    skip_if_only:
      - docs-only
    timeout: 15m
  - id: mac-build
    gate: build
    run: mac make -C macos build
    needs:
      - mac
      - "artifact:rust-ffi"
    pool: mac
    skip_if_only:
      - docs-only
    timeout: 15m
  - id: live-stack-e2e
    gate: tests
    where: ci
    ci_job: macos-e2e
"#;
        let v2_docs = validate_yaml_with_samples(v2_raw, &["README.md".into()], &[]);
        assert!(v2_docs.valid, "err: {}", v2_docs.error);
        assert!(!v2_docs.matched_commands.contains_key("lint"));
        assert!(!v2_docs.matched_commands.contains_key("build"));
        assert!(v2_docs.matched_commands.contains_key("tests"));

        let v2_unknown =
            validate_yaml_with_samples(v2_raw, &["brand_new_dir/file.txt".into()], &[]);
        assert!(v2_unknown.valid, "err: {}", v2_unknown.error);
        assert!(v2_unknown.matched_commands.contains_key("lint"));
        assert!(v2_unknown.matched_commands.contains_key("build"));

        let v2_bad_art = validate_yaml_with_samples(
            "version: 2\nchecks:\n  - id: mac-build\n    gate: build\n    run: true\n    needs: [\"artifact:missing\"]\n",
            &[],
            &[],
        );
        assert!(!v2_bad_art.valid);
        assert!(v2_bad_art.error.contains("unknown artifact"));
    }

    #[test]
    fn check_unwired_exports_flags_dead_and_passes_wired() {
        let graph = FakeGraph {
            symbols: vec![
                Symbol {
                    file: "pkg/svc.go".into(),
                    line: 10,
                    name: "WiredFunc".into(),
                    container: String::new(),
                    kind: SymbolKind::Func,
                },
                Symbol {
                    file: "pkg/svc.go".into(),
                    line: 20,
                    name: "DeadFunc".into(),
                    container: String::new(),
                    kind: SymbolKind::Func,
                },
            ],
            callers: vec![
                (
                    "WiredFunc".into(),
                    Reference {
                        file: "pkg/main.go".into(),
                        line: 5,
                    },
                ),
                (
                    "DeadFunc".into(),
                    Reference {
                        file: "pkg/svc_test.go".into(),
                        line: 12,
                    },
                ),
            ],
        };

        let skipped = check_unwired_exports(None, &RepoConfig::default(), &[]);
        assert_eq!(skipped.id, GATE_NO_UNWIRED_EXPORTS);
        assert_eq!(skipped.status, STATUS_SKIPPED);

        let failed = check_unwired_exports(
            Some(&graph),
            &RepoConfig::default(),
            &[DiffFile {
                path: "pkg/svc.go".into(),
                status: "added".into(),
                ..Default::default()
            }],
        );
        assert_eq!(failed.status, STATUS_FAILED);
        assert!(failed.detail.contains("DeadFunc"));
        assert!(!failed.detail.contains("WiredFunc"));

        let passed = check_unwired_exports(
            Some(&graph),
            &RepoConfig::default(),
            &[DiffFile {
                path: "pkg/svc.go".into(),
                status: "modified".into(),
                patch: "@@ -8,0 +10,1 @@\n+func WiredFunc() {}\n".into(),
                ..Default::default()
            }],
        );
        assert_eq!(passed.status, STATUS_PASSED);
        let _ = preset_policy(PRESET_STRICT);
    }
}
