//! Repository stack inference: a port of `server/internal/prgates/infer.go`.
//! The files scanned ([`CANDIDATE_GLOBS`]), the result's shape, its
//! storage-state and label helpers, and [`infer`] itself (the manifest
//! heuristics). `RepoConfig.MarshalYAML` (config.go) is rendered here by
//! [`marshal_yaml`], which mimics yaml.v3's block style at indent 2.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use vesper_harness::gocompat::{is_false, null_default};

use super::changed_only;
use super::config::{
    CommandSpec, MAX_COMMANDS_PER_CATEGORY, RepoConfig, STORAGE_INTERNAL, STORAGE_REPO,
    STORAGE_UNSET, merge_unique_strings, normalize_gate_storage, parse_yaml,
};
use crate::personas::prgates_policy::{PRESET_FAST, PRESET_STANDARD, PRESET_STRICT};

/// The repository files scanned for stack inference and existing
/// `.vesper/gates.yaml` discovery.
pub const CANDIDATE_GLOBS: &[&str] = &[
    ".vesper/gates.yaml",
    ".vesper/gates.yml",
    "go.mod",
    "*/go.mod",
    "package.json",
    "*/package.json",
    "pnpm-lock.yaml",
    "*/pnpm-lock.yaml",
    "yarn.lock",
    "*/yarn.lock",
    "bun.lock",
    "bun.lockb",
    "*/bun.lock",
    "*/bun.lockb",
    "Package.swift",
    "*/Package.swift",
    "Cargo.toml",
    "*/Cargo.toml",
    "pyproject.toml",
    "*/pyproject.toml",
    "pytest.ini",
    "pom.xml",
    "*/pom.xml",
    "build.gradle",
    "build.gradle.kts",
    "*/build.gradle",
    "*/build.gradle.kts",
    "settings.gradle",
    "settings.gradle.kts",
    "*/settings.gradle",
    "*/settings.gradle.kts",
    "Makefile",
    ".github/workflows/*.yml",
    ".github/workflows/*.yaml",
];

/// Detected stacks, any existing `.vesper/gates.yaml`, the saved storage
/// preference and recommended gate settings for a repository (Go
/// `InferenceResult`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InferenceResult {
    #[serde(default, deserialize_with = "null_default")]
    pub stacks: Vec<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub evidence: Vec<String>,
    #[serde(default)]
    pub has_existing_yaml: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub existing_path: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub existing_valid: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub existing_error: String,
    /// Go's `omitempty` never drops a struct.
    #[serde(default)]
    pub existing_config: RepoConfig,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub gate_storage: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub has_internal_config: bool,
    #[serde(default)]
    pub internal_config: RepoConfig,
    #[serde(default)]
    pub ask_storage_location: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub storage_guidance: String,
    #[serde(default)]
    pub suggested_config: RepoConfig,
    #[serde(default)]
    pub suggested_yaml: String,
    #[serde(default)]
    pub recommended_preset: String,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_default"
    )]
    pub notes: Vec<String>,
}

impl InferenceResult {
    /// Adds the saved per-repo storage preference and internal gate config,
    /// telling personas whether to ask before creating `.vesper/gates.yaml`.
    pub fn apply_storage_state(&mut self, storage: &str, internal: RepoConfig) {
        self.gate_storage = normalize_gate_storage(storage).to_string();
        self.has_internal_config = !internal.is_empty();
        self.internal_config = if self.has_internal_config {
            internal
        } else {
            RepoConfig::default()
        };
        self.ask_storage_location = self.gate_storage == STORAGE_UNSET
            && !self.has_existing_yaml
            && !self.has_internal_config;
        let guidance = if self.ask_storage_location {
            "No .vesper/gates.yaml or internal Vesper gate config exists for this repository yet. Ask the person BEFORE creating .vesper/gates.yaml whether to (1) store it in the repository (.vesper/gates.yaml, shared and versioned with the repo) or (2) save it internally in Vesper (no files added to the repo — ideal for shared/work repos where teammates don't use Vesper). Wait for their choice, then either commit .vesper/gates.yaml or call propose_pr_gate_settings with gate_storage=\"internal\" and repo_config."
        } else if self.gate_storage == STORAGE_INTERNAL {
            "Gate storage for this repository is set to internal in Vesper. Do NOT create or modify .vesper/gates.yaml in the repository; propose updates via propose_pr_gate_settings with repo_config instead."
        } else if self.gate_storage == STORAGE_REPO || self.has_existing_yaml {
            "Gate config for this repository is stored in the repository (.vesper/gates.yaml)."
        } else if self.has_internal_config {
            "This repository already has an internal Vesper gate config saved (propose_pr_gate_settings). Confirm with the person before adding .vesper/gates.yaml to the repository."
        } else {
            return;
        };
        self.storage_guidance = guidance.to_string();
    }

    /// A readable label like `inferred (go.mod, package.json)`.
    pub fn inferred_source_label(&self) -> String {
        if self.evidence.is_empty() {
            return "inferred".into();
        }
        let mut clean: Vec<&str> = Vec::new();
        for e in self.evidence.iter().take(3) {
            if !clean.contains(&e.as_str()) {
                clean.push(e);
            }
        }
        format!("inferred ({})", clean.join(", "))
    }
}

/// Go's `path.Dir` for the slash paths in a file map, with `.` as "".
fn dir_and_base(p: &str) -> (String, &str) {
    match p.rfind('/') {
        None => (String::new(), p),
        Some(0) => ("/".to_string(), &p[1..]),
        Some(i) => (p[..i].to_string(), &p[i + 1..]),
    }
}

fn spec(name: String, dir: &str, run: &str, when_changed: &[String]) -> CommandSpec {
    CommandSpec {
        name,
        dir: dir.to_string(),
        run: run.to_string(),
        when_changed: when_changed.to_vec(),
        ..CommandSpec::default()
    }
}

fn merge_into(dst: &mut Vec<String>, add: &[&str]) {
    let add: Vec<String> = add.iter().map(|s| s.to_string()).collect();
    let merged = merge_unique_strings(&[dst.as_slice(), add.as_slice()]);
    *dst = merged;
}

struct Inferrer {
    res: InferenceResult,
    stacks: BTreeSet<String>,
    /// Directories already given Gradle commands (a project has several
    /// Gradle files).
    gradle_dirs: BTreeSet<String>,
    /// Whether any suggested command runs changed-only.
    changed_only: bool,
}

/// The note added when inferred commands scope themselves to the change.
pub const CHANGED_ONLY_NOTE: &str = "Go, Python, JS/TS and Java gates run changed-only through `vesper_changed` (built into Vesper's gate runner): they check the packages, modules and tests the changed files can affect, and fall back to the full sweep when a manifest, lockfile or tool config changes. Set VESPER_FULL_GATES=1 in a command to force the full sweep; CI should keep running the full suites.";

fn has_root_gradle(files: &BTreeMap<String, Vec<u8>>) -> bool {
    [
        "build.gradle",
        "build.gradle.kts",
        "settings.gradle",
        "settings.gradle.kts",
    ]
    .iter()
    .any(|f| files.contains_key(*f))
}

/// Maven or Gradle build and test commands for the project in `dir`.
fn infer_jvm(
    st: &mut Inferrer,
    label: &str,
    tool: &str,
    dir: &str,
    when_changed: &[String],
    label_suffix: &str,
) {
    st.changed_only = true;
    let cmds = &mut st.res.suggested_config.commands;
    cmds.build.push(changed_only::command(
        format!("{label} build{label_suffix}"),
        dir,
        &format!("vesper_changed {tool} build"),
        when_changed,
    ));
    cmds.tests.push(changed_only::command(
        format!("{label} test{label_suffix}"),
        dir,
        &format!("vesper_changed {tool} test"),
        when_changed,
    ));
    merge_into(
        &mut st.res.suggested_config.test_globs,
        &[
            "**/src/test/**",
            "**/*Test.java",
            "**/*Tests.java",
            "**/*Test.kt",
        ],
    );
}

impl Inferrer {
    fn add_stack(&mut self, s: &str) {
        if self.stacks.insert(s.to_string()) {
            self.res.stacks.push(s.to_string());
        }
    }
}

/// Analyzes repository manifest and CI files to detect stacks and produce a
/// ready-to-use `RepoConfig` and `.vesper/gates.yaml` draft (Go `Infer`).
pub fn infer(files: &BTreeMap<String, Vec<u8>>) -> InferenceResult {
    let mut st = Inferrer {
        res: InferenceResult {
            suggested_config: RepoConfig {
                version: 1,
                ..RepoConfig::default()
            },
            recommended_preset: PRESET_STANDARD.to_string(),
            ..InferenceResult::default()
        },
        stacks: BTreeSet::new(),
        gradle_dirs: BTreeSet::new(),
        changed_only: false,
    };
    // A BTreeMap iterates in sorted (byte) order, like Go's sort.Strings.
    let paths: Vec<&String> = files.keys().collect();

    // 1. Check existing .vesper/gates.yaml / .yml first.
    for candidate in [".vesper/gates.yaml", ".vesper/gates.yml"] {
        if let Some(raw) = files.get(candidate) {
            st.res.has_existing_yaml = true;
            st.res.existing_path = candidate.to_string();
            match parse_yaml(raw) {
                Ok(cfg) => {
                    st.res.existing_valid = true;
                    st.res.existing_config = cfg;
                }
                Err(e) => st.res.existing_error = e.to_string(),
            }
            break;
        }
    }

    // Track Makefile targets for codegen/lint hints.
    let mut make_targets: BTreeSet<&str> = BTreeSet::new();
    let makefile = files
        .get("Makefile")
        .map(|raw| String::from_utf8_lossy(raw).into_owned());
    if let Some(text) = &makefile {
        st.res.evidence.push("Makefile".to_string());
        for line in text.split('\n') {
            if line.starts_with('#') || line.starts_with('\t') || line.starts_with(' ') {
                continue;
            }
            let Some((target, _)) = line.split_once(':') else {
                continue;
            };
            let target = target.trim();
            if !target.is_empty() && !target.contains([' ', '$', '=', '.', '%']) {
                make_targets.insert(target);
            }
        }
    }

    // 2. Inspect language manifests across root and direct subdirectories.
    for p in &paths {
        let p: &str = p;
        let (dir, base) = dir_and_base(p);
        let (when_changed, label_suffix): (Vec<String>, String) = if dir.is_empty() {
            (Vec::new(), String::new())
        } else {
            (vec![format!("{dir}/**")], format!(" ({dir})"))
        };
        let wc = when_changed.as_slice();
        match base {
            "go.mod" => {
                st.add_stack("go");
                st.res.evidence.push(p.to_string());
                st.changed_only = true;
                let cmds = &mut st.res.suggested_config.commands;
                cmds.build.push(changed_only::command(
                    format!("Go build{label_suffix}"),
                    &dir,
                    "vesper_changed go build",
                    wc,
                ));
                cmds.lint.push(changed_only::command(
                    format!("Go vet & gofmt{label_suffix}"),
                    &dir,
                    "vesper_changed go lint",
                    wc,
                ));
                cmds.tests.push(changed_only::command(
                    format!("Go test{label_suffix}"),
                    &dir,
                    "vesper_changed go test",
                    wc,
                ));
                merge_into(&mut st.res.suggested_config.test_globs, &["**/*_test.go"]);
            }
            "package.json" => {
                let raw = files.get(p).map(Vec::as_slice).unwrap_or_default();
                infer_package_json(p, &dir, wc, &label_suffix, raw, files, &mut st);
            }
            "Package.swift" => {
                st.add_stack("swift");
                st.res.evidence.push(p.to_string());
                let cmds = &mut st.res.suggested_config.commands;
                cmds.build.push(spec(
                    format!("Swift build{label_suffix}"),
                    &dir,
                    "swift build",
                    wc,
                ));
                cmds.tests.push(spec(
                    format!("Swift test{label_suffix}"),
                    &dir,
                    "swift test",
                    wc,
                ));
                merge_into(
                    &mut st.res.suggested_config.test_globs,
                    &["**/*Tests.swift", "**/*Test.swift"],
                );
                let hint = if dir.is_empty() {
                    "`mac swift test`".to_string()
                } else {
                    format!("`mac make -C {dir} test`")
                };
                st.res.notes.push(format!(
                    "SwiftUI/AppKit targets on Linux runners need the `mac` helper (e.g. {hint})."
                ));
            }
            "Cargo.toml" => {
                st.add_stack("rust");
                st.res.evidence.push(p.to_string());
                let cmds = &mut st.res.suggested_config.commands;
                cmds.build.push(spec(
                    format!("Cargo check{label_suffix}"),
                    &dir,
                    "cargo check --all-targets",
                    wc,
                ));
                cmds.lint.push(spec(
                    format!("Cargo clippy{label_suffix}"),
                    &dir,
                    "cargo clippy --all-targets -- -D warnings",
                    wc,
                ));
                cmds.tests.push(spec(
                    format!("Cargo test{label_suffix}"),
                    &dir,
                    "cargo test",
                    wc,
                ));
                merge_into(
                    &mut st.res.suggested_config.test_globs,
                    &["**/*_test.rs", "**/tests/**"],
                );
            }
            "pyproject.toml" | "pytest.ini" if !st.stacks.contains("python") || !dir.is_empty() => {
                st.add_stack("python");
                st.res.evidence.push(p.to_string());
                let body = files
                    .get(p)
                    .map(|b| String::from_utf8_lossy(b).into_owned())
                    .unwrap_or_default();
                st.changed_only = true;
                let cmds = &mut st.res.suggested_config.commands;
                if body.contains("ruff") {
                    cmds.lint.push(changed_only::command(
                        format!("Ruff check{label_suffix}"),
                        &dir,
                        "vesper_changed python ruff",
                        wc,
                    ));
                }
                if body.contains("mypy") {
                    cmds.build.push(changed_only::command(
                        format!("Mypy typecheck{label_suffix}"),
                        &dir,
                        "vesper_changed python mypy",
                        wc,
                    ));
                }
                cmds.tests.push(changed_only::command(
                    format!("Pytest{label_suffix}"),
                    &dir,
                    "vesper_changed python pytest",
                    wc,
                ));
                merge_into(
                    &mut st.res.suggested_config.test_globs,
                    &["**/test_*.py", "**/*_test.py", "**/tests/**"],
                );
            }
            "pom.xml" if dir.is_empty() || !files.contains_key("pom.xml") => {
                st.add_stack("java");
                st.res.evidence.push(p.to_string());
                infer_jvm(&mut st, "Maven", "maven", &dir, wc, &label_suffix);
            }
            "build.gradle" | "build.gradle.kts" | "settings.gradle" | "settings.gradle.kts"
                if (dir.is_empty() || !has_root_gradle(files))
                    && st.gradle_dirs.insert(dir.clone()) =>
            {
                st.add_stack("java");
                st.res.evidence.push(p.to_string());
                infer_jvm(&mut st, "Gradle", "gradle", &dir, wc, &label_suffix);
            }
            _ => {}
        }
    }

    if st.changed_only {
        st.res.notes.push(CHANGED_ONLY_NOTE.to_string());
    }

    // 3. Makefile fallbacks & codegen target detection.
    let cmds = &mut st.res.suggested_config.commands;
    let plain = |name: &str, run: &str| spec(name.to_string(), "", run, &[]);
    if make_targets.contains("gen-check") {
        cmds.codegen
            .push(plain("Generated code sync", "make gen-check"));
    }
    if cmds.build.is_empty() && make_targets.contains("build") {
        cmds.build.push(plain("Make build", "make build"));
    }
    if cmds.lint.is_empty() && make_targets.contains("lint") {
        cmds.lint.push(plain("Make lint", "make lint"));
    }
    if cmds.tests.is_empty() && make_targets.contains("test") {
        cmds.tests.push(plain("Make test", "make test"));
    }

    // 4. Note GitHub workflows as evidence so personas know what CI runs.
    for p in &paths {
        if p.starts_with(".github/workflows/") && (p.ends_with(".yml") || p.ends_with(".yaml")) {
            st.res.evidence.push(p.to_string());
        }
    }

    let mut res = st.res;

    // 5. Recommend preset based on detected repo maturity.
    if !res.suggested_config.commands.codegen.is_empty() || res.stacks.len() >= 2 {
        res.recommended_preset = PRESET_STRICT.to_string();
    } else if res.stacks.is_empty() {
        res.recommended_preset = PRESET_FAST.to_string();
        res.notes.push("No standard build/test manifest detected; add custom commands in .vesper/gates.yaml or repository gate settings.".to_string());
    }

    res.evidence = merge_unique_strings(&[res.evidence.as_slice()]);
    res.stacks.sort();
    let c = &mut res.suggested_config.commands;
    c.build.truncate(MAX_COMMANDS_PER_CATEGORY);
    c.lint.truncate(MAX_COMMANDS_PER_CATEGORY);
    c.tests.truncate(MAX_COMMANDS_PER_CATEGORY);
    c.codegen.truncate(MAX_COMMANDS_PER_CATEGORY);

    res.suggested_yaml = marshal_yaml(&res.suggested_config);
    res.apply_storage_state(STORAGE_UNSET, RepoConfig::default());
    res
}

/// Go's `detectJSPackageManager`: the script-run prefix and test command
/// for the lockfile in `dir` (or the root).
fn detect_js_package_manager(
    dir: &str,
    files: &BTreeMap<String, Vec<u8>>,
) -> (&'static str, &'static str) {
    let has = |name: &str| {
        (!dir.is_empty() && files.contains_key(&format!("{dir}/{name}")))
            || files.contains_key(name)
    };
    if has("pnpm-lock.yaml") {
        ("pnpm run ", "pnpm test")
    } else if has("yarn.lock") {
        ("yarn ", "yarn test")
    } else if has("bun.lock") || has("bun.lockb") {
        ("bun run ", "bun test")
    } else {
        ("npm run ", "npm test")
    }
}

#[derive(Default, Deserialize)]
struct PackageJson {
    #[serde(default, deserialize_with = "null_default")]
    scripts: BTreeMap<String, String>,
    #[serde(default, deserialize_with = "null_default")]
    dependencies: BTreeMap<String, String>,
    #[serde(default, rename = "devDependencies", deserialize_with = "null_default")]
    dev_dependencies: BTreeMap<String, String>,
}

fn infer_package_json(
    p: &str,
    dir: &str,
    when_changed: &[String],
    label_suffix: &str,
    raw: &[u8],
    files: &BTreeMap<String, Vec<u8>>,
    st: &mut Inferrer,
) {
    let Ok(pkg) = serde_json::from_slice::<PackageJson>(raw) else {
        return;
    };
    let is_ts = pkg.dev_dependencies.contains_key("typescript")
        || pkg.dependencies.contains_key("typescript");
    st.add_stack(if is_ts { "typescript" } else { "node" });
    st.res.evidence.push(p.to_string());
    let (run_prefix, test_cmd) = detect_js_package_manager(dir, files);
    let cmds = &mut st.res.suggested_config.commands;
    if pkg.scripts.contains_key("typecheck") {
        cmds.build.push(spec(
            format!("Typecheck{label_suffix}"),
            dir,
            &format!("{run_prefix}typecheck"),
            when_changed,
        ));
    } else if pkg.scripts.contains_key("build") {
        cmds.build.push(spec(
            format!("Build{label_suffix}"),
            dir,
            &format!("{run_prefix}build"),
            when_changed,
        ));
    }
    if let Some(script) = pkg.scripts.get("lint") {
        cmds.lint.push(if js_lint_is_scopable(script) {
            st.changed_only = true;
            changed_only::command(
                format!("Lint{label_suffix}"),
                dir,
                "vesper_changed js lint",
                when_changed,
            )
        } else {
            spec(
                format!("Lint{label_suffix}"),
                dir,
                &format!("{run_prefix}lint"),
                when_changed,
            )
        });
    }
    if let Some(script) = pkg.scripts.get("test")
        && !script.contains("no test specified")
    {
        cmds.tests.push(if js_test_is_scopable(script) {
            st.changed_only = true;
            changed_only::command(
                format!("Test{label_suffix}"),
                dir,
                "vesper_changed js test",
                when_changed,
            )
        } else {
            spec(format!("Test{label_suffix}"), dir, test_cmd, when_changed)
        });
    }
    merge_into(
        &mut st.res.suggested_config.test_globs,
        &[
            "**/*.test.ts",
            "**/*.test.tsx",
            "**/*.test.js",
            "**/*.spec.ts",
        ],
    );
}

/// Whether a package.json `test` script runs vitest or jest, whose
/// related-file modes (`vitest related`, `jest --findRelatedTests`) the
/// `vesper_changed js test` helper uses. Mirrors the helper's word match.
fn js_test_is_scopable(script: &str) -> bool {
    script
        .split(|c: char| !(c.is_ascii_lowercase() || c == '-'))
        .any(|w| w == "vitest" || w == "jest")
}

/// Whether a package.json `lint` script is a single plain eslint or biome
/// call that `vesper_changed js lint` can point at the changed files.
fn js_lint_is_scopable(script: &str) -> bool {
    if ["&&", "||", ";", "|"].iter().any(|op| script.contains(op)) {
        return false;
    }
    matches!(script.split_whitespace().next(), Some("eslint" | "biome"))
}

// ---- RepoConfig.MarshalYAML ------------------------------------------

/// Whether yaml.v3 would read `s` back as something other than a string,
/// so it must quote it.
fn yaml_ambiguous(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    matches!(
        l.as_str(),
        "" | "~"
            | "null"
            | "true"
            | "false"
            | "yes"
            | "no"
            | "on"
            | "off"
            | "y"
            | "n"
            | ".inf"
            | "-.inf"
            | "+.inf"
            | ".nan"
    ) || s.parse::<f64>().is_ok()
        || s.starts_with("0x")
        || s.starts_with("0o")
        || s.starts_with("0b")
}

/// Whether a block-context plain scalar can hold `s` (libyaml's analysis,
/// simplified).
fn yaml_plain_ok(s: &str) -> bool {
    let (Some(first), Some(last)) = (s.chars().next(), s.chars().last()) else {
        return false;
    };
    if first.is_whitespace() || last.is_whitespace() {
        return false;
    }
    if "-?:,[]{}#&*!|>'\"%@`".contains(first) {
        return false;
    }
    if s.contains(": ") || s.contains(" #") || s.ends_with(':') {
        return false;
    }
    s.chars().all(|c| !c.is_control())
}

fn yaml_scalar(s: &str) -> String {
    if s.chars().any(|c| c.is_control()) {
        // yaml.v3 emits a literal block for multi-line text; a double-quoted
        // scalar reads back the same.
        return serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string());
    }
    if yaml_ambiguous(s) {
        return format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
    }
    if yaml_plain_ok(s) {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', "''"))
}

fn yaml_str_list(out: &mut String, indent: usize, key: &str, items: &[String]) {
    if items.is_empty() {
        return;
    }
    let pad = " ".repeat(indent);
    out.push_str(&format!("{pad}{key}:\n"));
    for it in items {
        out.push_str(&format!("{pad}  - {}\n", yaml_scalar(it)));
    }
}

fn yaml_kv(out: &mut String, lead: &str, pad: &str, key: &str, val: &str, first: &mut bool) {
    let prefix = if *first { lead } else { pad };
    *first = false;
    out.push_str(&format!("{prefix}{key}: {}\n", yaml_scalar(val)));
}

/// Go's `RepoConfig.MarshalYAML`: yaml.v3 block style at indent 2, with a
/// zero version rendered as 1.
pub fn marshal_yaml(cfg: &RepoConfig) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "version: {}\n",
        if cfg.version == 0 { 1 } else { cfg.version }
    ));
    let sets: [(&str, &Vec<CommandSpec>); 4] = [
        ("build", &cfg.commands.build),
        ("lint", &cfg.commands.lint),
        ("tests", &cfg.commands.tests),
        ("codegen", &cfg.commands.codegen),
    ];
    if sets.iter().any(|(_, l)| !l.is_empty()) {
        out.push_str("commands:\n");
        for (key, list) in sets {
            if list.is_empty() {
                continue;
            }
            out.push_str(&format!("  {key}:\n"));
            for c in list {
                let mut first = true;
                let (lead, pad) = ("    - ", "      ");
                yaml_kv(&mut out, lead, pad, "name", &c.name, &mut first);
                if !c.dir.is_empty() {
                    yaml_kv(&mut out, lead, pad, "dir", &c.dir, &mut first);
                }
                yaml_kv(&mut out, lead, pad, "run", &c.run, &mut first);
                if !c.lane.is_empty() {
                    yaml_kv(&mut out, lead, pad, "lane", &c.lane, &mut first);
                }
                yaml_str_list(&mut out, 6, "when_changed", &c.when_changed);
                if c.timeout_seconds != 0 {
                    out.push_str(&format!("      timeout_seconds: {}\n", c.timeout_seconds));
                }
                if !c.hermetic {
                    out.push_str("      hermetic: false\n");
                }
            }
        }
    }
    if !cfg.forbidden_patterns.is_empty() {
        out.push_str("forbidden_patterns:\n");
        for r in &cfg.forbidden_patterns {
            let mut first = true;
            let (lead, pad) = ("  - ", "    ");
            if !r.id.is_empty() {
                yaml_kv(&mut out, lead, pad, "id", &r.id, &mut first);
            }
            yaml_kv(&mut out, lead, pad, "name", &r.name, &mut first);
            yaml_kv(&mut out, lead, pad, "pattern", &r.pattern, &mut first);
            yaml_str_list(&mut out, 4, "paths", &r.paths);
            yaml_str_list(&mut out, 4, "exclude_paths", &r.exclude_paths);
            if !r.message.is_empty() {
                yaml_kv(&mut out, lead, pad, "message", &r.message, &mut first);
            }
        }
    }
    yaml_str_list(&mut out, 0, "test_globs", &cfg.test_globs);
    yaml_str_list(&mut out, 0, "ignore_globs", &cfg.ignore_globs);
    out
}

#[cfg(test)]
#[path = "infer_tests.rs"]
mod tests;
