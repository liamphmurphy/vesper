//! Guards the Plane 2 boundary: `vesper-node` (the zero-DB compute runner)
//! must never depend on `sqlx` or `vesper-db`, directly or transitively.
//!
//! Reads `cargo metadata`'s resolved graph and walks the normal (non-dev,
//! non-build) dependencies of `vesper-node`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

/// The crate whose dependency closure is checked.
const ROOT_CRATE: &str = "vesper-node";

/// Returns true for a crate `vesper-node` must not reach.
fn is_banned(name: &str) -> bool {
    name == "vesper-db" || name == "sqlx" || name.starts_with("sqlx-")
}

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
    resolve: Option<Resolve>,
}

#[derive(Deserialize)]
struct Package {
    id: String,
    name: String,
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
    /// `None` for a normal dependency, `"dev"` or `"build"` otherwise.
    kind: Option<String>,
}

/// Runs the check. Returns `Ok(false)` (and prints the offending paths) when
/// `vesper-node` reaches a banned crate.
pub fn run(root: &Path) -> Result<bool> {
    let manifest = root.join("rust/Cargo.toml");
    let out = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
        .args(["metadata", "--format-version", "1", "--manifest-path"])
        .arg(&manifest)
        .output()
        .context("run cargo metadata")?;
    if !out.status.success() {
        bail!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let meta: Metadata = serde_json::from_slice(&out.stdout).context("parse cargo metadata")?;
    let violations = banned_paths(&meta)?;
    if violations.is_empty() {
        println!("check-node-deps: {ROOT_CRATE} has no sqlx or vesper-db dependency");
        return Ok(true);
    }
    eprintln!("check-node-deps: {ROOT_CRATE} must stay zero-DB, but it depends on a banned crate:");
    for path in violations {
        eprintln!("  {}", path.join(" -> "));
    }
    Ok(false)
}

/// Every shortest normal-dependency path from `vesper-node` to a banned crate.
fn banned_paths(meta: &Metadata) -> Result<Vec<Vec<String>>> {
    let names: BTreeMap<&str, &str> = meta
        .packages
        .iter()
        .map(|p| (p.id.as_str(), p.name.as_str()))
        .collect();
    let resolve = meta
        .resolve
        .as_ref()
        .context("cargo metadata has no resolve graph")?;
    let edges: BTreeMap<&str, Vec<&str>> = resolve
        .nodes
        .iter()
        .map(|n| {
            let normal = n
                .deps
                .iter()
                .filter(|d| d.dep_kinds.is_empty() || d.dep_kinds.iter().any(|k| k.kind.is_none()))
                .map(|d| d.pkg.as_str())
                .collect();
            (n.id.as_str(), normal)
        })
        .collect();
    let start = names
        .iter()
        .find(|(_, name)| **name == ROOT_CRATE)
        .map(|(id, _)| *id)
        .with_context(|| format!("{ROOT_CRATE} is not in the workspace"))?;

    // Breadth-first, remembering each node's parent so a violation can be
    // reported as a readable chain.
    let mut parent: BTreeMap<&str, &str> = BTreeMap::new();
    let mut seen: BTreeSet<&str> = BTreeSet::from([start]);
    let mut queue = VecDeque::from([start]);
    let mut out = Vec::new();
    while let Some(id) = queue.pop_front() {
        for &dep in edges.get(id).map(Vec::as_slice).unwrap_or_default() {
            if !seen.insert(dep) {
                continue;
            }
            parent.insert(dep, id);
            let name = names.get(dep).copied().unwrap_or(dep);
            if is_banned(name) {
                let mut chain = vec![name.to_string()];
                let mut cur = dep;
                while let Some(&p) = parent.get(cur) {
                    chain.push(names.get(p).copied().unwrap_or(p).to_string());
                    cur = p;
                }
                chain.reverse();
                out.push(chain);
                // Don't walk below a banned crate: its own deps add noise.
                continue;
            }
            queue.push_back(dep);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(json: &str) -> Metadata {
        serde_json::from_str(json).unwrap()
    }

    const PKGS: &str = r#"[
        {"id":"node","name":"vesper-node"},
        {"id":"harness","name":"vesper-harness"},
        {"id":"db","name":"vesper-db"},
        {"id":"sqlxc","name":"sqlx-core"},
        {"id":"serde","name":"serde"}
    ]"#;

    #[test]
    fn clean_graph_passes() {
        let m = meta(&format!(
            r#"{{"packages":{PKGS},"resolve":{{"nodes":[
                {{"id":"node","deps":[{{"pkg":"harness","dep_kinds":[{{"kind":null}}]}}]}},
                {{"id":"harness","deps":[{{"pkg":"serde","dep_kinds":[{{"kind":null}}]}}]}}
            ]}}}}"#
        ));
        assert!(banned_paths(&m).unwrap().is_empty());
    }

    #[test]
    fn transitive_sqlx_is_reported_with_its_chain() {
        let m = meta(&format!(
            r#"{{"packages":{PKGS},"resolve":{{"nodes":[
                {{"id":"node","deps":[{{"pkg":"harness","dep_kinds":[{{"kind":null}}]}}]}},
                {{"id":"harness","deps":[{{"pkg":"sqlxc","dep_kinds":[{{"kind":null}}]}}]}}
            ]}}}}"#
        ));
        assert_eq!(
            banned_paths(&m).unwrap(),
            vec![vec!["vesper-node", "vesper-harness", "sqlx-core"]]
        );
    }

    #[test]
    fn dev_dependencies_are_allowed() {
        let m = meta(&format!(
            r#"{{"packages":{PKGS},"resolve":{{"nodes":[
                {{"id":"node","deps":[{{"pkg":"db","dep_kinds":[{{"kind":"dev"}}]}}]}}
            ]}}}}"#
        ));
        assert!(banned_paths(&m).unwrap().is_empty());
    }
}
