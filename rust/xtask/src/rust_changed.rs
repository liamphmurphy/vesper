//! Crate-scoped local Rust PR gates.
//!
//! `xtask rust-changed <lint|test|bins|sql>` narrows the four workspace-wide
//! cargo passes (`make lint-rust`, `test-rust`, `build-rust-bins`,
//! `check-rust-sql`) to the workspace packages affected by the changed files.
//! CI keeps the full sweeps. Anything that could affect every crate (workspace
//! manifests, toolchain config, API schemas, protocol fixtures, files owned by
//! no package) falls back to the whole workspace.
//!
//! `xtask rust-changed gpui` runs the desktop app's `make -C macos
//! gpui-check` when the change reaches it: its own workspace, a workspace
//! crate it path-depends on (directly or through other crates), or a file
//! that affects every crate.
//!
//! Layout: (a) changed-file discovery, (b) a pure planner, (c) execution.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};
use clap::ValueEnum;
use serde::Deserialize;

use crate::check_gates_parity::collect_rust_embedders;
use crate::check_sql::is_checked_sql_source;
use crate::glob::match_any_glob;
use crate::lint_macos::walk_files;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Mode {
    /// cargo fmt, the vesper-node zero-DB guard, and clippy.
    Lint,
    /// cargo nextest (or cargo test) plus doc tests.
    Test,
    /// cargo build --bins for affected binary crates.
    Bins,
    /// Verify Rust SQL literals against the migrated schema.
    Sql,
    /// Build and test the GPUI desktop app (`make -C macos gpui-check`).
    Gpui,
}

/// Paths that can affect every workspace crate.
const ALL_GLOBS: &[&str] = &[
    "rust/Cargo.toml",
    "rust/Cargo.lock",
    "rust/rust-toolchain*",
    "rust-toolchain*",
    ".cargo/**",
    "rust/.cargo/**",
    "rust/clippy.toml",
    "Makefile",
    ".vesper/gates.yaml",
    "api/openapi.yaml",
    "rust/vesper-client/domain-api-schemas.yaml",
    "protocol/**",
];

/// Directories under `rust/` that define their own standalone `[workspace]`
/// and are never built or tested by `rust/Cargo.toml`.
const STANDALONE_WORKSPACES: &[&str] = &["rust/vesper-gpui", "rust/contained-exec"];

/// The GPUI desktop app's standalone workspace.
const GPUI_DIR: &str = "rust/vesper-gpui";

/// Files outside GPUI's packages that its gate reads: the recipe itself and
/// the Swift route registry `scripts/check-parity.py` compares against.
const GPUI_GLOBS: &[&str] = &[
    "macos/Makefile",
    "macos/Sources/VesperCore/Model/NativeRoutes.swift",
];

const SQL_MARKERS: &[&str] = &[
    "sqlx::",
    "SELECT ",
    "INSERT ",
    "UPDATE ",
    "DELETE ",
    "ALTER TABLE",
    "CREATE TABLE",
];

// ---------------------------------------------------------------------------
// cargo metadata model
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct Metadata {
    workspace_members: Vec<String>,
    packages: Vec<MetaPackage>,
    resolve: Option<Resolve>,
}

#[derive(Deserialize)]
struct MetaPackage {
    id: String,
    name: String,
    manifest_path: String,
    #[serde(default)]
    targets: Vec<Target>,
    #[serde(default)]
    dependencies: Vec<MetaDependency>,
}

#[derive(Deserialize)]
struct MetaDependency {
    name: String,
    /// Set for a path dependency.
    #[serde(default)]
    path: Option<String>,
}

#[derive(Deserialize)]
struct Target {
    #[serde(default)]
    kind: Vec<String>,
}

#[derive(Deserialize)]
struct Resolve {
    nodes: Vec<Node>,
}

#[derive(Deserialize)]
struct Node {
    id: String,
    #[serde(default)]
    deps: Vec<NodeDep>,
}

#[derive(Deserialize)]
struct NodeDep {
    pkg: String,
    #[serde(default)]
    dep_kinds: Vec<DepKind>,
}

#[derive(Deserialize)]
struct DepKind {
    kind: Option<String>,
}

#[derive(Debug, Clone)]
struct Pkg {
    name: String,
    /// Package directory, repo-relative, no trailing slash.
    dir: String,
    has_bin: bool,
    has_lib: bool,
}

/// Workspace packages and their reverse dependency edges.
#[derive(Debug, Default)]
struct Workspace {
    pkgs: BTreeMap<String, Pkg>,
    /// dependency -> dependents through normal or build edges.
    rdeps_runtime: BTreeMap<String, BTreeSet<String>>,
    /// dependency -> dependents through dev edges.
    rdeps_dev: BTreeMap<String, BTreeSet<String>>,
    /// Standalone sub-workspace directories under `rust/` (e.g. `rust/vesper-gpui`).
    standalone_dirs: BTreeSet<String>,
}

impl Workspace {
    fn from_metadata(meta: &Metadata, root: &Path) -> Result<Self> {
        let canon_root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        let members: BTreeSet<&str> = meta.workspace_members.iter().map(String::as_str).collect();
        let mut ws = Workspace {
            standalone_dirs: STANDALONE_WORKSPACES
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            ..Workspace::default()
        };
        let mut id_to_name: BTreeMap<&str, &str> = BTreeMap::new();
        for p in &meta.packages {
            if !members.contains(p.id.as_str()) {
                continue;
            }
            id_to_name.insert(&p.id, &p.name);
            let manifest = Path::new(&p.manifest_path);
            let dir = manifest.parent().unwrap_or(manifest);
            let rel = dir
                .strip_prefix(&canon_root)
                .or_else(|_| dir.strip_prefix(root))
                .with_context(|| format!("package {} is outside the repo", p.name))?;
            let kinds = |k: &[&str]| {
                p.targets
                    .iter()
                    .any(|t| t.kind.iter().any(|x| k.contains(&x.as_str())))
            };
            ws.pkgs.insert(
                p.name.clone(),
                Pkg {
                    name: p.name.clone(),
                    dir: rel.to_string_lossy().replace('\\', "/"),
                    has_bin: kinds(&["bin"]),
                    has_lib: kinds(&["lib", "proc-macro"]),
                },
            );
        }
        let Some(resolve) = &meta.resolve else {
            bail!("cargo metadata returned no resolve graph");
        };
        for node in &resolve.nodes {
            let Some(&from) = id_to_name.get(node.id.as_str()) else {
                continue;
            };
            for dep in &node.deps {
                let Some(&to) = id_to_name.get(dep.pkg.as_str()) else {
                    continue;
                };
                for k in &dep.dep_kinds {
                    let map = if k.kind.as_deref() == Some("dev") {
                        &mut ws.rdeps_dev
                    } else {
                        &mut ws.rdeps_runtime
                    };
                    map.entry(to.to_string())
                        .or_default()
                        .insert(from.to_string());
                }
            }
        }
        Ok(ws)
    }

    /// Whether `path` belongs to a standalone Cargo workspace under `rust/`
    /// that `rust/Cargo.toml` does not build or test.
    fn is_standalone(&self, path: &str) -> bool {
        self.standalone_dirs.iter().any(|dir| {
            path == dir
                || path
                    .strip_prefix(dir.as_str())
                    .is_some_and(|r| r.starts_with('/'))
        })
    }

    /// The package whose directory is the longest prefix of `path`.
    fn owner(&self, path: &str) -> Option<&str> {
        self.pkgs
            .values()
            .filter(|p| {
                path == p.dir
                    || path
                        .strip_prefix(&p.dir)
                        .is_some_and(|r| r.starts_with('/'))
            })
            .max_by_key(|p| p.dir.len())
            .map(|p| p.name.as_str())
    }

    /// Transitive reverse-dependency closure over normal and build edges.
    fn affected_runtime(&self, direct: &BTreeSet<String>) -> BTreeSet<String> {
        let mut seen: BTreeSet<String> = direct.clone();
        let mut queue: Vec<String> = direct.iter().cloned().collect();
        while let Some(n) = queue.pop() {
            for d in self.rdeps_runtime.get(&n).into_iter().flatten() {
                if seen.insert(d.clone()) {
                    queue.push(d.clone());
                }
            }
        }
        seen
    }

    /// Runtime closure plus one hop of dev-dependents.
    fn affected_tests(&self, runtime: &BTreeSet<String>) -> BTreeSet<String> {
        let mut out = runtime.clone();
        for n in runtime {
            out.extend(self.rdeps_dev.get(n).into_iter().flatten().cloned());
        }
        out
    }
}

// ---------------------------------------------------------------------------
// (a) changed-file discovery
// ---------------------------------------------------------------------------

fn parse_changed_env(raw: &str) -> Vec<String> {
    let set: BTreeSet<String> = raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect();
    set.into_iter().collect()
}

fn git_lines(root: &Path, args: &[&str]) -> Vec<String> {
    Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn git_verifies(root: &Path, rev: &str) -> bool {
    Command::new("git")
        .current_dir(root)
        .args(["rev-parse", "--verify", "-q", rev])
        .output()
        .is_ok_and(|o| o.status.success())
}

fn discover_changed(root: &Path) -> Vec<String> {
    if let Ok(raw) = std::env::var("VESPER_CHANGED_FILES") {
        let files = parse_changed_env(&raw);
        if !files.is_empty() {
            return files;
        }
    }
    let mut set: BTreeSet<String> = BTreeSet::new();
    let base = if git_verifies(root, "origin/HEAD") {
        Some("origin/HEAD")
    } else if git_verifies(root, "main") {
        Some("main")
    } else {
        None
    };
    if let Some(base) = base {
        set.extend(git_lines(
            root,
            &["diff", "--name-only", &format!("{base}...HEAD")],
        ));
    }
    set.extend(git_lines(root, &["diff", "--name-only"]));
    set.extend(git_lines(root, &["diff", "--cached", "--name-only"]));
    set.extend(git_lines(
        root,
        &["ls-files", "--others", "--exclude-standard"],
    ));
    set.into_iter().collect()
}

// ---------------------------------------------------------------------------
// (b) pure planner
// ---------------------------------------------------------------------------

/// Why the whole workspace must be swept, if it must.
fn full_reason(changed: &[String], ws: Option<&Workspace>, full_flag: bool) -> Option<String> {
    if full_flag {
        return Some("VESPER_FULL_RUST_GATES=1".to_string());
    }
    for f in changed {
        if match_any_glob(ALL_GLOBS, f) {
            return Some(format!("{f} affects the whole workspace"));
        }
    }
    if let Some(ws) = ws {
        for f in changed {
            if f.starts_with("rust/")
                && !f.starts_with("rust/target/")
                && !f.ends_with(".md")
                && !ws.is_standalone(f)
                && ws.owner(f).is_none()
            {
                return Some(format!("{f} is not owned by any workspace package"));
            }
        }
    }
    None
}

/// Packages whose build is directly changed by `changed`.
fn direct_packages(
    changed: &[String],
    ws: &Workspace,
    embedders: &BTreeMap<String, BTreeSet<String>>,
) -> BTreeSet<String> {
    let mut direct = BTreeSet::new();
    for f in changed {
        if let Some(o) = ws.owner(f) {
            direct.insert(o.to_string());
        }
        if f.starts_with("migrations/") && ws.pkgs.contains_key("vesper-db") {
            direct.insert("vesper-db".to_string());
        }
        for rs in embedders.get(f).into_iter().flatten() {
            if let Some(o) = ws.owner(rs) {
                direct.insert(o.to_string());
            }
        }
    }
    direct
}

#[derive(Debug, PartialEq, Eq)]
enum Step {
    /// Arguments after `cargo`.
    Cargo(Vec<String>),
    /// In-process `check-node-deps`.
    NodeDeps,
    /// In-process `check-run-transitions`.
    RunTransitions,
    /// In-process `check-sql`.
    CheckSql,
    /// Arguments after `make`.
    Make(Vec<String>),
}

impl Step {
    fn display(&self) -> String {
        match self {
            Step::Cargo(a) => format!("cargo {}", a.join(" ")),
            Step::NodeDeps => "xtask check-node-deps".to_string(),
            Step::RunTransitions => "xtask check-run-transitions".to_string(),
            Step::CheckSql => "xtask check-sql".to_string(),
            Step::Make(a) => format!("make {}", a.join(" ")),
        }
    }
}

#[derive(Debug, Default)]
struct Plan {
    changed_count: usize,
    full_reason: Option<String>,
    direct: BTreeSet<String>,
    affected: BTreeSet<String>,
    steps: Vec<Step>,
    /// Set when there is nothing to run.
    skip: Option<String>,
}

fn cargo(parts: &[&str], pkgs: &BTreeSet<String>, tail: &[&str]) -> Step {
    let mut a: Vec<String> = parts.iter().map(|s| s.to_string()).collect();
    a.extend(["--manifest-path".into(), "rust/Cargo.toml".into()]);
    for p in pkgs {
        a.extend(["-p".into(), p.clone()]);
    }
    a.extend(tail.iter().map(|s| s.to_string()));
    Step::Cargo(a)
}

fn cargo_all(parts: &[&str], tail: &[&str]) -> Step {
    let mut a: Vec<String> = parts.iter().map(|s| s.to_string()).collect();
    a.extend(["--manifest-path".into(), "rust/Cargo.toml".into()]);
    a.extend(tail.iter().map(|s| s.to_string()));
    Step::Cargo(a)
}

fn cargo_workspace_excluding(parts: &[&str], excludes: &BTreeSet<String>, tail: &[&str]) -> Step {
    let mut a: Vec<String> = parts.iter().map(|s| s.to_string()).collect();
    a.extend([
        "--manifest-path".into(),
        "rust/Cargo.toml".into(),
        "--workspace".into(),
    ]);
    for p in excludes {
        a.extend(["--exclude".into(), p.clone()]);
    }
    a.extend(tail.iter().map(|s| s.to_string()));
    Step::Cargo(a)
}

/// Builds the plan for lint/test/bins. `doc_pkgs` holds packages whose sources
/// contain doc-test fences (only consulted for directly changed lib packages).
fn plan_mode(
    mode: Mode,
    changed: &[String],
    ws: &Workspace,
    embedders: &BTreeMap<String, BTreeSet<String>>,
    full_flag: bool,
    nextest: bool,
    doc_pkgs: &BTreeSet<String>,
) -> Plan {
    let mut plan = Plan {
        changed_count: changed.len(),
        ..Plan::default()
    };
    plan.full_reason = full_reason(changed, Some(ws), full_flag);
    let all = plan.full_reason.is_some();
    let empty = BTreeMap::new();
    plan.direct = direct_packages(changed, ws, if all { &empty } else { embedders });
    let runtime = ws.affected_runtime(&plan.direct);
    let tests = ws.affected_tests(&runtime);
    plan.affected = match mode {
        Mode::Bins => runtime.clone(),
        _ => tests.clone(),
    };
    if all {
        plan.affected = ws.pkgs.keys().cloned().collect();
    } else if plan.affected.is_empty() {
        plan.skip = Some("no affected Rust packages; skipping".to_string());
        return plan;
    }
    let pkgs = &plan.affected;
    match mode {
        Mode::Lint => {
            plan.steps
                .push(cargo_all(&["fmt"], &["--all", "--", "--check"]));
            if all || pkgs.contains("vesper-node") {
                plan.steps.push(Step::NodeDeps);
            }
            // A source scan, quick enough to run on every lint.
            plan.steps.push(Step::RunTransitions);
            plan.steps.push(if all {
                cargo_all(
                    &["clippy"],
                    &["--workspace", "--all-targets", "--", "-D", "warnings"],
                )
            } else {
                cargo(
                    &["clippy"],
                    pkgs,
                    &["--all-targets", "--", "-D", "warnings"],
                )
            });
        }
        Mode::Test => {
            // Run directly changed packages before transitive reverse dependents
            // so regressions in edited crates fail fast instead of waiting for
            // hundreds or thousands of downstream workspace tests.
            let nextest_tail = ["--no-tests=pass", "--retries", "1"];
            let test_pkgs = |set: &BTreeSet<String>| {
                if nextest {
                    cargo(&["nextest", "run"], set, &nextest_tail)
                } else {
                    cargo(&["test"], set, &[])
                }
            };
            if all {
                if !plan.direct.is_empty() && plan.direct.len() < ws.pkgs.len() {
                    plan.steps.push(test_pkgs(&plan.direct));
                    plan.steps.push(if nextest {
                        cargo_workspace_excluding(&["nextest", "run"], &plan.direct, &nextest_tail)
                    } else {
                        cargo_workspace_excluding(&["test"], &plan.direct, &[])
                    });
                } else if nextest {
                    plan.steps.push(cargo_all(
                        &["nextest", "run"],
                        &["--workspace", "--no-tests=pass", "--retries", "1"],
                    ));
                } else {
                    plan.steps.push(cargo_all(&["test"], &["--workspace"]));
                }
                if nextest {
                    plan.steps
                        .push(cargo_all(&["test"], &["--workspace", "--doc"]));
                }
            } else {
                let transitive: BTreeSet<String> = pkgs.difference(&plan.direct).cloned().collect();
                if !plan.direct.is_empty() {
                    plan.steps.push(test_pkgs(&plan.direct));
                }
                if nextest {
                    let docs: BTreeSet<String> = plan
                        .direct
                        .iter()
                        .filter(|n| ws.pkgs.get(*n).is_some_and(|p| p.has_lib))
                        .filter(|n| doc_pkgs.contains(*n))
                        .cloned()
                        .collect();
                    if !docs.is_empty() {
                        plan.steps.push(cargo(&["test"], &docs, &["--doc"]));
                    }
                }
                if !transitive.is_empty() {
                    plan.steps.push(test_pkgs(&transitive));
                }
            }
        }
        Mode::Bins => {
            let bins: BTreeSet<String> = pkgs
                .iter()
                .filter(|n| n.as_str() != "xtask")
                .filter(|n| ws.pkgs.get(*n).is_some_and(|p| p.has_bin))
                .cloned()
                .collect();
            if bins.is_empty() {
                plan.skip = Some("no affected binary crates".to_string());
            } else if all {
                plan.steps.push(cargo_all(&["build"], &["--bins"]));
            } else {
                plan.steps.push(cargo(&["build"], &bins, &["--bins"]));
            }
        }
        Mode::Sql | Mode::Gpui => unreachable!("{mode:?} has its own planner"),
    }
    plan
}

/// Whether `path` is `dir` or inside it.
fn is_under(path: &str, dir: &str) -> bool {
    path == dir || path.strip_prefix(dir).is_some_and(|r| r.starts_with('/'))
}

/// Why GPUI must be built and tested, if it must. `gpui_deps` holds the
/// workspace packages GPUI path-depends on.
fn gpui_reason(
    changed: &[String],
    ws: &Workspace,
    embedders: &BTreeMap<String, BTreeSet<String>>,
    gpui_deps: &BTreeSet<String>,
    full_flag: bool,
) -> Option<String> {
    if let Some(r) = full_reason(changed, Some(ws), full_flag) {
        return Some(r);
    }
    let gpui_target = format!("{GPUI_DIR}/target");
    for f in changed {
        if (is_under(f, GPUI_DIR) && !is_under(f, &gpui_target)) || match_any_glob(GPUI_GLOBS, f) {
            return Some(format!("{f} changed"));
        }
        if embedders
            .get(f)
            .into_iter()
            .flatten()
            .any(|rs| is_under(rs, GPUI_DIR))
        {
            return Some(format!("GPUI embeds {f}"));
        }
    }
    let direct = direct_packages(changed, ws, embedders);
    if let Some(dep) = direct.intersection(gpui_deps).next() {
        return Some(format!("GPUI depends on {dep}"));
    }
    ws.affected_runtime(&direct)
        .intersection(gpui_deps)
        .next()
        .map(|dep| format!("GPUI depends on {dep}, which depends on a changed crate"))
}

fn plan_gpui(
    changed: &[String],
    ws: &Workspace,
    embedders: &BTreeMap<String, BTreeSet<String>>,
    gpui_deps: &BTreeSet<String>,
    full_flag: bool,
) -> Plan {
    let mut plan = Plan {
        changed_count: changed.len(),
        ..Plan::default()
    };
    match gpui_reason(changed, ws, embedders, gpui_deps, full_flag) {
        Some(r) => {
            plan.full_reason = Some(r);
            plan.steps.push(Step::Make(vec![
                "-C".into(),
                "macos".into(),
                "gpui-check".into(),
            ]));
        }
        None => plan.skip = Some("the change doesn't reach GPUI; skipping gpui-check".to_string()),
    }
    plan
}

/// The workspace packages GPUI's own packages path-depend on, from its
/// `cargo metadata --no-deps`.
fn gpui_path_deps(gpui_meta: &Metadata, ws: &Workspace) -> BTreeSet<String> {
    gpui_meta
        .packages
        .iter()
        .flat_map(|p| &p.dependencies)
        .filter(|d| d.path.is_some() && ws.pkgs.contains_key(&d.name))
        .map(|d| d.name.clone())
        .collect()
}

/// Why `check-sql` must run, if it must. `read` returns a changed file's text.
fn sql_reason(
    changed: &[String],
    full_flag: bool,
    read: impl Fn(&str) -> Option<String>,
) -> Option<String> {
    if full_flag {
        return Some("VESPER_FULL_RUST_GATES=1".to_string());
    }
    for f in changed {
        if f.starts_with("migrations/") || f == "rust/Cargo.toml" || f == "rust/Cargo.lock" {
            return Some(format!("{f} changed"));
        }
    }
    for f in changed {
        if is_checked_sql_source(f)
            && let Some(text) = read(f)
            && let Some(m) = SQL_MARKERS.iter().find(|m| text.contains(**m))
        {
            return Some(format!("{f} contains {m:?}"));
        }
    }
    None
}

fn plan_sql(changed: &[String], full_flag: bool, read: impl Fn(&str) -> Option<String>) -> Plan {
    let mut plan = Plan {
        changed_count: changed.len(),
        ..Plan::default()
    };
    match sql_reason(changed, full_flag, read) {
        Some(r) => {
            plan.full_reason = Some(r);
            plan.steps.push(Step::CheckSql);
        }
        None => {
            plan.skip = Some("no SQL or migration changes; skipping check-sql".to_string());
        }
    }
    plan
}

/// Whether a package's sources have a doc comment line containing a code fence.
fn has_doc_tests(root: &Path, pkg_dir: &str) -> bool {
    let Ok(files) = walk_files(&root.join(pkg_dir), &["target"]) else {
        return false;
    };
    files
        .iter()
        .filter(|f| f.extension().and_then(|e| e.to_str()) == Some("rs"))
        .filter_map(|f| fs::read_to_string(f).ok())
        .any(|text| {
            text.lines().any(|l| {
                let l = l.trim_start();
                (l.starts_with("///") || l.starts_with("//!")) && l.contains("```")
            })
        })
}

// ---------------------------------------------------------------------------
// (c) execution
// ---------------------------------------------------------------------------

fn print_plan(mode: Mode, plan: &Plan, verbose: bool) {
    let list = |s: &BTreeSet<String>| s.iter().cloned().collect::<Vec<_>>().join(", ");
    // These modes run whole or not at all, on a trigger, instead of per package.
    let triggered = matches!(mode, Mode::Sql | Mode::Gpui);
    if verbose {
        println!(
            "rust-changed {mode:?}: {} changed file(s)",
            plan.changed_count
        );
        let label = if triggered {
            "trigger"
        } else {
            "full fallback"
        };
        match &plan.full_reason {
            Some(r) => println!("  {label}: {r}"),
            None => println!("  {label}: none"),
        }
        if !triggered {
            println!("  directly changed: {}", list(&plan.direct));
            println!("  affected: {}", list(&plan.affected));
        }
        match &plan.skip {
            Some(s) => println!("  skip: {s}"),
            None => {
                for s in &plan.steps {
                    println!("  run: {}", s.display());
                }
            }
        }
    } else {
        let scope = match &plan.full_reason {
            Some(r) if triggered => format!("running ({r})"),
            Some(r) => format!("full ({r})"),
            None if triggered => "scoped".to_string(),
            None => format!(
                "{} package(s): {}",
                plan.affected.len(),
                list(&plan.affected)
            ),
        };
        println!(
            "rust-changed {mode:?}: {} changed file(s); {scope}",
            plan.changed_count
        );
        if let Some(s) = &plan.skip {
            println!("{s}");
        }
    }
}

fn nextest_available(root: &Path) -> bool {
    Command::new(cargo_bin())
        .current_dir(root)
        .args(["nextest", "--version"])
        .output()
        .is_ok_and(|o| o.status.success())
}

fn cargo_bin() -> String {
    std::env::var("CARGO").unwrap_or_else(|_| "cargo".into())
}

fn cargo_metadata(root: &Path) -> Result<Metadata> {
    cargo_metadata_of(root, "rust/Cargo.toml", &[])
}

fn cargo_metadata_of(root: &Path, manifest: &str, extra: &[&str]) -> Result<Metadata> {
    let out = Command::new(cargo_bin())
        .current_dir(root)
        .args(["metadata", "--format-version", "1"])
        .args(extra)
        .arg("--manifest-path")
        .arg(root.join(manifest))
        .output()
        .with_context(|| format!("run cargo metadata for {manifest}"))?;
    if !out.status.success() {
        bail!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    serde_json::from_slice(&out.stdout).context("parse cargo metadata")
}

/// Target dir and job count for child cargo processes. xtask itself runs with
/// the xtask-only `CARGO_TARGET_DIR`; children must share `rust/target`.
fn child_env(rust_target_dir: Option<&str>, build_jobs: Option<&str>) -> (Option<String>, String) {
    let target = rust_target_dir
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let jobs = build_jobs
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("2")
        .to_string();
    (target, jobs)
}

fn run_tool(root: &Path, program: &str, args: &[String]) -> Result<bool> {
    let (target, jobs) = child_env(
        std::env::var("VESPER_RUST_TARGET_DIR").ok().as_deref(),
        std::env::var("CARGO_BUILD_JOBS").ok().as_deref(),
    );
    let mut cmd = Command::new(program);
    cmd.current_dir(root)
        .args(args)
        .env("CARGO_BUILD_JOBS", jobs);
    match target {
        Some(t) => cmd.env("CARGO_TARGET_DIR", t),
        None => cmd.env_remove("CARGO_TARGET_DIR"),
    };
    let status = cmd
        .status()
        .with_context(|| format!("run {program} {}", args.join(" ")))?;
    Ok(status.success())
}

fn execute(root: &Path, plan: &Plan) -> Result<bool> {
    for step in &plan.steps {
        println!("+ {}", step.display());
        let ok = match step {
            Step::Cargo(args) => run_tool(root, &cargo_bin(), args)?,
            Step::Make(args) => run_tool(root, "make", args)?,
            Step::NodeDeps => crate::check_node_deps::run(root)?,
            Step::RunTransitions => crate::check_run_transitions::run(root)?,
            Step::CheckSql => crate::check_sql::run(root, None)?,
        };
        if !ok {
            return Ok(false);
        }
    }
    Ok(true)
}

fn env_flag(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| v.trim() == "1")
}

/// Finds directories directly under `rust/` whose `Cargo.toml` declares its own `[workspace]`.
fn discover_standalone_workspaces(root: &Path) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let Ok(entries) = fs::read_dir(root.join("rust")) else {
        return out;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let manifest = path.join("Cargo.toml");
        if let Ok(text) = fs::read_to_string(&manifest)
            && text.lines().any(|l| l.trim() == "[workspace]")
            && let Some(name) = path.file_name().and_then(|n| n.to_str())
        {
            out.insert(format!("rust/{name}"));
        }
    }
    out
}

pub fn run(root: &Path, mode: Mode, plan_only: bool) -> Result<bool> {
    let changed = discover_changed(root);
    if changed.is_empty() {
        println!("rust-changed {mode:?}: no changed files; nothing to do");
        return Ok(true);
    }
    let full_flag = env_flag("VESPER_FULL_RUST_GATES");

    let plan = if mode == Mode::Sql {
        plan_sql(&changed, full_flag, |f| {
            fs::read_to_string(root.join(f)).ok()
        })
    } else if mode == Mode::Gpui {
        let mut ws = Workspace::from_metadata(&cargo_metadata(root)?, root)?;
        ws.standalone_dirs
            .extend(discover_standalone_workspaces(root));
        let gpui_meta = cargo_metadata_of(
            root,
            &format!("{GPUI_DIR}/Cargo.toml"),
            &["--no-deps", "--offline"],
        )?;
        let gpui_deps = gpui_path_deps(&gpui_meta, &ws);
        let mut errors = Vec::new();
        let embedders = collect_rust_embedders(root, &mut errors)?;
        plan_gpui(&changed, &ws, &embedders, &gpui_deps, full_flag)
    } else {
        let meta = cargo_metadata(root)?;
        let mut ws = Workspace::from_metadata(&meta, root)?;
        ws.standalone_dirs
            .extend(discover_standalone_workspaces(root));
        let embedders = if full_reason(&changed, Some(&ws), full_flag).is_some() {
            BTreeMap::new()
        } else {
            let mut errors = Vec::new();
            collect_rust_embedders(root, &mut errors)?
        };
        let direct = direct_packages(&changed, &ws, &embedders);
        let doc_pkgs: BTreeSet<String> = if mode == Mode::Test {
            direct
                .iter()
                .filter_map(|n| ws.pkgs.get(n))
                .filter(|p| p.has_lib && has_doc_tests(root, &p.dir))
                .map(|p| p.name.clone())
                .collect()
        } else {
            BTreeSet::new()
        };
        let nextest = mode == Mode::Test && nextest_available(root);
        plan_mode(
            mode, &changed, &ws, &embedders, full_flag, nextest, &doc_pkgs,
        )
    };

    print_plan(mode, &plan, plan_only);
    if plan_only || plan.skip.is_some() {
        return Ok(true);
    }
    execute(root, &plan)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::TempDir;

    fn set(items: &[&str]) -> BTreeSet<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    fn strs(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    /// `pkgs`: (name, dir, targets kinds); `edges`: (from, to, kind).
    fn meta_json(
        root: &str,
        pkgs: &[(&str, &str, &[&str])],
        edges: &[(&str, &str, Option<&str>)],
    ) -> Metadata {
        let id = |n: &str| format!("path+file:///{n}#0.1.0");
        let packages: Vec<_> = pkgs
            .iter()
            .map(|(n, d, kinds)| {
                json!({
                    "id": id(n), "name": n,
                    "manifest_path": format!("{root}/{d}/Cargo.toml"),
                    "targets": kinds.iter().map(|k| json!({"kind": [k]})).collect::<Vec<_>>(),
                })
            })
            .collect();
        let nodes: Vec<_> = pkgs
            .iter()
            .map(|(n, _, _)| {
                let deps: Vec<_> = edges
                    .iter()
                    .filter(|(f, _, _)| f == n)
                    .map(|(_, t, k)| json!({"pkg": id(t), "dep_kinds": [{"kind": k}]}))
                    .collect();
                json!({"id": id(n), "deps": deps})
            })
            .collect();
        let members: Vec<_> = pkgs.iter().map(|(n, _, _)| id(n)).collect();
        serde_json::from_value(json!({
            "workspace_members": members,
            "packages": packages,
            "resolve": {"nodes": nodes},
        }))
        .unwrap()
    }

    fn chain_ws() -> Workspace {
        // a <- b <- c (normal), d dev-depends on b, e build-depends on c.
        let meta = meta_json(
            "/repo",
            &[
                ("a", "rust/crates/a", &["lib"]),
                ("b", "rust/crates/b", &["lib"]),
                ("c", "rust/bins/c", &["bin"]),
                ("d", "rust/crates/d", &["lib"]),
                ("e", "rust/crates/e", &["lib"]),
            ],
            &[
                ("b", "a", None),
                ("c", "b", None),
                ("d", "b", Some("dev")),
                ("e", "c", Some("build")),
            ],
        );
        Workspace::from_metadata(&meta, Path::new("/repo")).unwrap()
    }

    #[test]
    fn closure_and_dev_hop() {
        let ws = chain_ws();
        let rt = ws.affected_runtime(&set(&["a"]));
        assert_eq!(rt, set(&["a", "b", "c", "e"]));
        assert_eq!(ws.affected_tests(&rt), set(&["a", "b", "c", "d", "e"]));
        let rt = ws.affected_runtime(&set(&["d"]));
        assert_eq!(rt, set(&["d"]));
        assert_eq!(ws.affected_tests(&rt), set(&["d"]));
        // dev edges do not propagate beyond one hop or into runtime
        let rt = ws.affected_runtime(&set(&["b"]));
        assert_eq!(rt, set(&["b", "c", "e"]));
    }

    #[test]
    fn longest_prefix_ownership() {
        let meta = meta_json(
            "/repo",
            &[
                ("vesper-client", "rust/vesper-client", &["lib"]),
                ("vesper-client-foo", "rust/vesper-client-foo", &["lib"]),
                ("client", "rust/crates/client", &["lib"]),
                ("x", "rust/crates/client/x", &["lib"]),
            ],
            &[],
        );
        let ws = Workspace::from_metadata(&meta, Path::new("/repo")).unwrap();
        assert_eq!(
            ws.owner("rust/vesper-client/src/lib.rs"),
            Some("vesper-client")
        );
        assert_eq!(
            ws.owner("rust/vesper-client-foo/src/lib.rs"),
            Some("vesper-client-foo")
        );
        assert_eq!(
            ws.owner("rust/vesper-client/Cargo.toml"),
            Some("vesper-client")
        );
        assert_eq!(ws.owner("rust/crates/client/src/a.rs"), Some("client"));
        assert_eq!(ws.owner("rust/crates/client/x/src/a.rs"), Some("x"));
        assert_eq!(ws.owner("rust/vesper-clientele/a.rs"), None);
        assert_eq!(ws.owner("docs/a.md"), None);
    }

    #[test]
    fn full_triggers() {
        let ws = chain_ws();
        for f in [
            "rust/Cargo.toml",
            "rust/Cargo.lock",
            "rust/rust-toolchain.toml",
            "rust-toolchain.toml",
            ".cargo/config.toml",
            "rust/.cargo/config.toml",
            "rust/clippy.toml",
            "Makefile",
            ".vesper/gates.yaml",
            "api/openapi.yaml",
            "rust/vesper-client/domain-api-schemas.yaml",
            "protocol/markdown/a.md",
            "rust/rustfmt.toml",
            "rust/deny.toml",
        ] {
            assert!(full_reason(&strs(&[f]), Some(&ws), false).is_some(), "{f}");
        }
        assert!(full_reason(&strs(&["docs/a.md"]), Some(&ws), true).is_some());
        assert!(full_reason(&strs(&["rust/README.md"]), Some(&ws), false).is_none());
        assert!(full_reason(&strs(&["rust/target/debug/x"]), Some(&ws), false).is_none());
        assert!(full_reason(&strs(&["rust/crates/a/src/lib.rs"]), Some(&ws), false).is_none());
        assert!(full_reason(&strs(&["rust/Cargo.toml.bak"]), None, false).is_none());
    }

    #[test]
    fn standalone_workspaces_do_not_trigger_full_sweep() {
        let ws = chain_ws();
        for f in [
            "rust/vesper-gpui/src/shell/host.rs",
            "rust/vesper-gpui/Cargo.toml",
            "rust/vesper-gpui/Cargo.lock",
            "rust/contained-exec/src/main.rs",
        ] {
            assert!(
                full_reason(&strs(&[f]), Some(&ws), false).is_none(),
                "standalone workspace file {f} must not trigger full sweep"
            );
            for mode in [Mode::Lint, Mode::Test, Mode::Bins] {
                let p = plan(mode, &[f], false, true, &[]);
                assert!(p.full_reason.is_none(), "{mode:?} on {f}");
                assert!(p.steps.is_empty(), "{mode:?} on {f}");
                assert_eq!(
                    p.skip.as_deref(),
                    Some("no affected Rust packages; skipping"),
                    "{mode:?} on {f}"
                );
            }
        }
        // Prefix boundary: a directory that merely starts with the same string is NOT standalone.
        assert!(
            full_reason(
                &strs(&["rust/vesper-gpui-extra/src/lib.rs"]),
                Some(&ws),
                false
            )
            .is_some()
        );
    }

    #[test]
    fn gpui_runs_only_when_the_change_reaches_it() {
        // GPUI path-depends on b; a <- b <- c, d dev-depends on b.
        let ws = chain_ws();
        let gpui_deps = set(&["b"]);
        let embedders = BTreeMap::from([(
            "assets/shell.css".to_string(),
            set(&["rust/vesper-gpui/src/theme.rs"]),
        )]);
        let gpui = |f: &str| plan_gpui(&strs(&[f]), &ws, &embedders, &gpui_deps, false);
        for (f, why) in [
            ("rust/vesper-gpui/src/shell/host.rs", "changed"),
            ("rust/vesper-gpui/PARITY.md", "changed"),
            ("rust/vesper-gpui/terminal/src/lib.rs", "changed"),
            ("macos/Makefile", "changed"),
            (
                "macos/Sources/VesperCore/Model/NativeRoutes.swift",
                "changed",
            ),
            ("assets/shell.css", "GPUI embeds"),
            ("rust/crates/b/src/lib.rs", "GPUI depends on b"),
            ("rust/crates/a/src/lib.rs", "GPUI depends on b"),
            ("rust/Cargo.lock", "affects the whole workspace"),
        ] {
            let p = gpui(f);
            let reason = p.full_reason.as_deref().unwrap_or_default();
            assert!(reason.contains(why), "{f}: {reason:?}");
            assert_eq!(
                p.steps,
                vec![Step::Make(strs(&["-C", "macos", "gpui-check"]))],
                "{f}"
            );
        }
        for f in [
            "rust/vesper-gpui/target/debug/vesper-gpui",
            "rust/bins/c/src/main.rs",
            "rust/crates/d/src/lib.rs",
            "macos/Sources/VesperCore/Chat/ChatView.swift",
            "docs/dev/native-mac-app.md",
        ] {
            let p = gpui(f);
            assert!(p.steps.is_empty(), "{f}: {:?}", p.full_reason);
            assert!(p.skip.is_some(), "{f}");
        }
        let p = plan_gpui(&strs(&["docs/a.md"]), &ws, &embedders, &gpui_deps, true);
        assert!(
            !p.steps.is_empty(),
            "VESPER_FULL_RUST_GATES=1 runs GPUI too"
        );
    }

    #[test]
    fn gpui_path_deps_keep_workspace_path_dependencies() {
        let ws = chain_ws();
        let gpui_meta: Metadata = serde_json::from_value(json!({
            "workspace_members": [],
            "packages": [
                {"id": "g", "name": "vesper-gpui", "manifest_path": "/repo/rust/vesper-gpui/Cargo.toml",
                 "dependencies": [
                    {"name": "b", "path": "/repo/rust/crates/b"},
                    {"name": "vesper-terminal", "path": "/repo/rust/vesper-gpui/terminal"},
                    {"name": "a"},
                 ]},
                {"id": "t", "name": "vesper-terminal", "manifest_path": "/repo/rust/vesper-gpui/terminal/Cargo.toml",
                 "dependencies": [{"name": "d", "path": "/repo/rust/crates/d"}]},
            ],
            "resolve": null,
        }))
        .unwrap();
        // `a` is a registry dependency here and vesper-terminal lives in GPUI's workspace.
        assert_eq!(gpui_path_deps(&gpui_meta, &ws), set(&["b", "d"]));
    }

    #[test]
    fn embedded_asset_marks_embedding_package() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        fs::create_dir_all(root.join("rust/crates/foo/src")).unwrap();
        fs::create_dir_all(root.join("assets")).unwrap();
        fs::write(root.join("assets/x.txt"), "x").unwrap();
        fs::write(
            root.join("rust/crates/foo/src/lib.rs"),
            "const X: &str = include_str!(\"../../../../assets/x.txt\");\n",
        )
        .unwrap();
        let mut errors = Vec::new();
        let embedders = collect_rust_embedders(root, &mut errors).unwrap();
        assert!(errors.is_empty());
        assert_eq!(
            embedders.get("assets/x.txt"),
            Some(&set(&["rust/crates/foo/src/lib.rs"]))
        );
        let meta = meta_json(
            &root.canonicalize().unwrap().to_string_lossy(),
            &[
                ("foo", "rust/crates/foo", &["lib"]),
                ("bar", "rust/crates/bar", &["lib"]),
            ],
            &[("bar", "foo", None)],
        );
        let ws = Workspace::from_metadata(&meta, root).unwrap();
        let plan = plan_mode(
            Mode::Test,
            &strs(&["assets/x.txt"]),
            &ws,
            &embedders,
            false,
            true,
            &BTreeSet::new(),
        );
        assert_eq!(plan.direct, set(&["foo"]));
        assert_eq!(plan.affected, set(&["bar", "foo"]));
    }

    #[test]
    fn migrations_mark_vesper_db() {
        let meta = meta_json(
            "/repo",
            &[("vesper-db", "rust/crates/vesper-db", &["lib"])],
            &[],
        );
        let ws = Workspace::from_metadata(&meta, Path::new("/repo")).unwrap();
        let d = direct_packages(&strs(&["migrations/00001_x.sql"]), &ws, &BTreeMap::new());
        assert_eq!(d, set(&["vesper-db"]));
    }

    #[test]
    fn sql_detector() {
        let none = |_: &str| None;
        assert!(sql_reason(&strs(&["migrations/1.sql"]), false, none).is_some());
        assert!(sql_reason(&strs(&["rust/Cargo.lock"]), false, none).is_some());
        assert!(sql_reason(&strs(&["docs/a.md"]), true, none).is_some());
        for m in SQL_MARKERS {
            let text = format!("let q = \"{m}x\";");
            assert!(
                sql_reason(&strs(&["rust/crates/vesper-db/src/a.rs"]), false, |_| Some(
                    text.clone()
                ))
                .is_some(),
                "{m}"
            );
        }
        assert!(
            sql_reason(&strs(&["rust/crates/vesper-db/src/a.rs"]), false, |_| Some(
                "fn main() {}".into()
            ))
            .is_none()
        );
        // Standalone workspaces, client crates, test files, and non-Postgres files never trigger.
        for ignored in [
            "rust/vesper-gpui/src/shell/hub.rs",
            "rust/contained-exec/src/main.rs",
            "rust/crates/client/vesper-client-chat/src/lib.rs",
            "rust/vesper-client/src/lib.rs",
            "rust/xtask/src/rust_changed.rs",
            "rust/crates/vesper-db/src/foo_tests.rs",
            "rust/crates/vesper-db/tests/integration.rs",
            "rust/crates/vesper-customapps/src/customapps/sqlite.rs",
        ] {
            assert!(
                sql_reason(&strs(&[ignored]), false, |_| Some(
                    "let action = \"DELETE item\";".into()
                ))
                .is_none(),
                "{ignored} must not trigger check-sql"
            );
        }
        // deleted file (unreadable) and non-rs file never trigger
        assert!(sql_reason(&strs(&["rust/crates/vesper-db/src/a.rs"]), false, none).is_none());
        assert!(sql_reason(&strs(&["docs/a.md"]), false, |_| Some("SELECT x".into())).is_none());
        let p = plan_sql(&strs(&["docs/a.md"]), false, none);
        assert_eq!(
            p.skip.as_deref(),
            Some("no SQL or migration changes; skipping check-sql")
        );
        assert!(p.steps.is_empty());
    }

    fn plan(mode: Mode, changed: &[&str], full: bool, nextest: bool, docs: &[&str]) -> Plan {
        plan_mode(
            mode,
            &strs(changed),
            &chain_ws(),
            &BTreeMap::new(),
            full,
            nextest,
            &set(docs),
        )
    }

    fn cargo_args(p: &Plan) -> Vec<String> {
        p.steps
            .iter()
            .filter_map(|s| match s {
                Step::Cargo(a) => Some(a.join(" ")),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn lint_commands() {
        let p = plan(Mode::Lint, &["rust/crates/d/src/lib.rs"], false, false, &[]);
        assert_eq!(
            cargo_args(&p),
            vec![
                "fmt --manifest-path rust/Cargo.toml --all -- --check",
                "clippy --manifest-path rust/Cargo.toml -p d --all-targets -- -D warnings",
            ]
        );
        assert!(!p.steps.contains(&Step::NodeDeps));
        let p = plan(Mode::Lint, &["Makefile"], false, false, &[]);
        assert!(p.steps.contains(&Step::NodeDeps));
        assert!(cargo_args(&p)[1].contains("--workspace --all-targets"));
    }

    #[test]
    fn test_commands_and_doc_selection() {
        // a changed: direct={a}, transitive={b,c,d,e}; direct tests and docs run before transitive rdeps.
        let p = plan(
            Mode::Test,
            &["rust/crates/a/src/lib.rs"],
            false,
            true,
            &["a", "d"],
        );
        assert_eq!(
            cargo_args(&p),
            vec![
                "nextest run --manifest-path rust/Cargo.toml -p a --no-tests=pass --retries 1",
                "test --manifest-path rust/Cargo.toml -p a --doc",
                "nextest run --manifest-path rust/Cargo.toml -p b -p c -p d -p e --no-tests=pass --retries 1",
            ]
        );
        // Leaf crate with no transitive dependents -> single nextest step (no empty second step).
        let p = plan(Mode::Test, &["rust/crates/d/src/lib.rs"], false, true, &[]);
        assert_eq!(
            cargo_args(&p),
            vec!["nextest run --manifest-path rust/Cargo.toml -p d --no-tests=pass --retries 1"]
        );
        // bin-only direct pkg -> no doc step, direct before transitive e.
        let p = plan(
            Mode::Test,
            &["rust/bins/c/src/main.rs"],
            false,
            true,
            &["c"],
        );
        assert_eq!(
            cargo_args(&p),
            vec![
                "nextest run --manifest-path rust/Cargo.toml -p c --no-tests=pass --retries 1",
                "nextest run --manifest-path rust/Cargo.toml -p e --no-tests=pass --retries 1",
            ]
        );
        // cargo test fallback also runs direct packages before transitive dependents.
        let p = plan(
            Mode::Test,
            &["rust/crates/a/src/lib.rs"],
            false,
            false,
            &["a"],
        );
        assert_eq!(
            cargo_args(&p),
            vec![
                "test --manifest-path rust/Cargo.toml -p a",
                "test --manifest-path rust/Cargo.toml -p b -p c -p d -p e",
            ]
        );
        // Full fallback with no directly-changed crate -> single workspace pass.
        let p = plan(Mode::Test, &["rust/Cargo.lock"], false, true, &[]);
        assert_eq!(
            cargo_args(&p),
            vec![
                "nextest run --manifest-path rust/Cargo.toml --workspace --no-tests=pass --retries 1",
                "test --manifest-path rust/Cargo.toml --workspace --doc",
            ]
        );
        // Full fallback WITH a directly-changed crate -> direct runs first, then remaining workspace.
        let p = plan(
            Mode::Test,
            &["rust/Cargo.lock", "rust/crates/d/src/lib.rs"],
            false,
            true,
            &[],
        );
        assert_eq!(
            cargo_args(&p),
            vec![
                "nextest run --manifest-path rust/Cargo.toml -p d --no-tests=pass --retries 1",
                "nextest run --manifest-path rust/Cargo.toml --workspace --exclude d --no-tests=pass --retries 1",
                "test --manifest-path rust/Cargo.toml --workspace --doc",
            ]
        );
        let p = plan(Mode::Test, &["rust/Cargo.lock"], false, false, &[]);
        assert_eq!(
            cargo_args(&p),
            vec!["test --manifest-path rust/Cargo.toml --workspace"]
        );
    }

    #[test]
    fn bins_commands() {
        let p = plan(Mode::Bins, &["rust/crates/a/src/lib.rs"], false, false, &[]);
        assert_eq!(
            cargo_args(&p),
            vec!["build --manifest-path rust/Cargo.toml -p c --bins"]
        );
        // d has no bin dependents
        let p = plan(Mode::Bins, &["rust/crates/d/src/lib.rs"], false, false, &[]);
        assert_eq!(p.skip.as_deref(), Some("no affected binary crates"));
        let p = plan(Mode::Bins, &["Makefile"], false, false, &[]);
        assert_eq!(
            cargo_args(&p),
            vec!["build --manifest-path rust/Cargo.toml --bins"]
        );
        // nothing affected at all
        let p = plan(Mode::Test, &["docs/a.md"], false, true, &[]);
        assert!(p.skip.is_some() && p.steps.is_empty());
    }

    #[test]
    fn xtask_excluded_from_bins() {
        let meta = meta_json(
            "/repo",
            &[
                ("xtask", "rust/xtask", &["bin"]),
                ("a", "rust/crates/a", &["lib"]),
            ],
            &[],
        );
        let ws = Workspace::from_metadata(&meta, Path::new("/repo")).unwrap();
        let p = plan_mode(
            Mode::Bins,
            &strs(&["rust/xtask/src/main.rs"]),
            &ws,
            &BTreeMap::new(),
            false,
            false,
            &BTreeSet::new(),
        );
        assert_eq!(p.skip.as_deref(), Some("no affected binary crates"));
    }

    #[test]
    fn changed_env_parsing_and_child_env() {
        assert_eq!(parse_changed_env(" a\n\nb \na\n"), strs(&["a", "b"]));
        assert_eq!(child_env(None, None), (None, "2".to_string()));
        assert_eq!(
            child_env(Some("/t"), Some("4")),
            (Some("/t".to_string()), "4".to_string())
        );
        assert_eq!(child_env(Some(" "), Some("")), (None, "2".to_string()));
    }

    #[test]
    fn vesper_node_proto_changes_do_not_affect_vesper_client() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("repo root");
        let meta = cargo_metadata(root).expect("cargo metadata");
        let ws = Workspace::from_metadata(&meta, root).expect("workspace");
        let p = plan_mode(
            Mode::Test,
            &strs(&["rust/crates/vesper-node-proto/src/runner_node.rs"]),
            &ws,
            &BTreeMap::new(),
            false,
            true,
            &BTreeSet::new(),
        );
        assert!(p.full_reason.is_none(), "{p:?}");
        assert_eq!(p.direct, set(&["vesper-node-proto"]));
        assert!(
            !p.affected.contains("vesper-client"),
            "vesper-client must stay decoupled from vesper-node-proto: {:?}",
            p.affected
        );
        assert!(
            !p.affected.contains("vesper-client-store"),
            "vesper-client-store must stay decoupled from vesper-node-proto: {:?}",
            p.affected
        );
    }
}
