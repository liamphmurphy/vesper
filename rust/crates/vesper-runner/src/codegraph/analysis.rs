//! Architecture graph, transitive blast-radius, dead-symbol scanner, and
//! file-grouped symbol tree analysis.
//!
//! Port of `server/internal/codegraph/analysis.go`.

use std::collections::{HashMap, HashSet, VecDeque};

use serde::{Deserialize, Serialize};

use super::index::{
    Index, KIND_CLASS, KIND_FUNC, KIND_INTERFACE, KIND_METHOD, KIND_PACKAGE, KIND_PROTOCOL,
    KIND_STRUCT, LANG_GO, LANG_JS, LANG_SWIFT, LANG_TS, MAX_CALLERS_LIMIT, ParsedFile, clamp_limit,
    has_path_prefix, normalize_path_prefix, posix_base, posix_dir,
};
use crate::engine::codegraph_worker::{
    CallersQuery, DefinitionDetail, DefinitionQuery, Reference, Symbol, normalize_rel_path,
};

pub const EDGE_KIND_IMPORT: &str = "import";
pub const EDGE_KIND_REFERENCE: &str = "reference";

pub const ROLE_HANDLER: &str = "handler";
pub const ROLE_SERVICE: &str = "service";
pub const ROLE_UI: &str = "ui";
pub const ROLE_TEST: &str = "test";
pub const ROLE_OTHER: &str = "other";

pub const RISK_LOW: &str = "low";
pub const RISK_MEDIUM: &str = "medium";
pub const RISK_HIGH: &str = "high";
pub const RISK_CRITICAL: &str = "critical";

const DEFAULT_BLAST_MAX_DEPTH: usize = 3;
const MAX_BLAST_MAX_DEPTH: usize = 5;
const DEFAULT_DEAD_LIMIT: usize = 100;
const MAX_DEAD_LIMIT: usize = 500;
const MAX_SAMPLE_FILES: usize = 5;

/// A package/module directory in the architecture graph (Go `codegraph.PackageNode`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageNode {
    pub id: String,
    pub name: String,
    pub dir: String,
    pub language: String,
    pub file_count: usize,
    pub symbol_count: usize,
    pub exported_count: usize,
    pub in_degree: usize,
    pub out_degree: usize,
    pub in_cycle: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sample_files: Vec<String>,
}

/// Directed dependency between two package directories (Go `codegraph.PackageEdge`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageEdge {
    pub from: String,
    pub to: String,
    pub weight: usize,
    pub kind: String,
    pub in_cycle: bool,
}

/// Directed package dependency graph and Tarjan SCC cycles (Go `codegraph.PackageGraphResult`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageGraphResult {
    pub commit: String,
    pub total_packages: usize,
    pub total_edges: usize,
    pub cycle_count: usize,
    pub nodes: Vec<PackageNode>,
    pub edges: Vec<PackageEdge>,
    pub cycles: Vec<Vec<String>>,
}

/// Configures a transitive reverse-reference impact analysis (Go `codegraph.BlastRadiusRequest`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlastRadiusRequest {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed_files: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub symbol: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub container: String,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub max_depth: usize,
}

/// Summarizes how a file is impacted by a change (Go `codegraph.BlastImpactFile`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlastImpactFile {
    pub path: String,
    pub language: String,
    pub role: String,
    pub min_hop: usize,
    pub trigger_symbols: Vec<String>,
    pub reference_count: usize,
}

/// A single caller or referencing symbol in the impact wave (Go `codegraph.BlastImpactSymbol`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlastImpactSymbol {
    pub symbol: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub container: String,
    pub file: String,
    pub line: usize,
    pub hop: usize,
    pub via_symbol: String,
    pub kind: String,
}

/// Direct and transitive callers, affected files, tests, and risk score (Go `codegraph.BlastRadiusResult`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlastRadiusResult {
    pub commit: String,
    pub seed_files: Vec<String>,
    pub seed_symbols: Vec<String>,
    pub max_depth: usize,
    pub direct_callers: Vec<BlastImpactSymbol>,
    pub transitive_impact: Vec<BlastImpactSymbol>,
    pub affected_files: Vec<BlastImpactFile>,
    pub affected_tests: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub suggested_test_commands: Vec<String>,
    pub impact_score: usize,
    pub risk_level: String,
}

/// Configures dead-code detection (Go `codegraph.DeadSymbolsRequest`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeadSymbolsRequest {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path_prefix: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub language: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub include_tests: bool,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub limit: usize,
}

/// An exported symbol with zero external references (Go `codegraph.DeadSymbol`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeadSymbol {
    pub symbol: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub container: String,
    pub file: String,
    pub line: usize,
    pub language: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub signature: String,
}

/// Dead-code scan results (Go `codegraph.DeadSymbolsResult`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeadSymbolsResult {
    pub commit: String,
    pub total: usize,
    pub symbols: Vec<DeadSymbol>,
}

/// Groups references to a symbol by referencing file (Go `codegraph.SymbolCallerGroup`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolCallerGroup {
    pub file: String,
    pub role: String,
    pub references: Vec<Reference>,
}

/// Resolved definitions + file-grouped callers (Go `codegraph.SymbolTreeResult`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolTreeResult {
    pub commit: String,
    pub symbol: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub container: String,
    pub definitions: Vec<DefinitionDetail>,
    pub total_callers: usize,
    pub caller_groups: Vec<SymbolCallerGroup>,
}

fn is_zero_usize(v: &usize) -> bool {
    *v == 0
}

fn is_false(v: &bool) -> bool {
    !*v
}

impl Index {
    /// Computes the directory-level dependency graph for files matching `path_prefix`,
    /// combining direct import resolution (Go/TS/JS/Swift) with cross-package symbol
    /// references and Tarjan's SCC cycle detection (Go `Index.PackageGraph`).
    pub fn package_graph(&self, path_prefix: &str) -> PackageGraphResult {
        let mut res = PackageGraphResult {
            commit: self.commit.clone(),
            ..PackageGraphResult::default()
        };
        let prefix = normalize_path_prefix(path_prefix);

        struct DirAcc {
            go_pkg: String,
            lang_counts: HashMap<String, usize>,
            files: Vec<String>,
            sym_count: usize,
            exp_count: usize,
        }

        let mut dirs: HashMap<String, DirAcc> = HashMap::new();
        for (file_path, pf) in &self.files {
            if !prefix.is_empty() && !has_path_prefix(file_path, &prefix) {
                continue;
            }
            let d = package_dir_of(file_path).to_string();
            let acc = dirs.entry(d).or_insert_with(|| DirAcc {
                go_pkg: String::new(),
                lang_counts: HashMap::new(),
                files: Vec::new(),
                sym_count: 0,
                exp_count: 0,
            });
            acc.files.push(file_path.clone());
            if !pf.language.is_empty() {
                *acc.lang_counts.entry(pf.language.clone()).or_insert(0) += 1;
            }
            if pf.language == LANG_GO
                && !pf.package.is_empty()
                && acc.go_pkg.is_empty()
                && !pf.package.ends_with("_test")
            {
                acc.go_pkg = pf.package.clone();
            }
            for s in &pf.symbols {
                if s.kind == KIND_PACKAGE {
                    continue;
                }
                acc.sym_count += 1;
                if s.exported {
                    acc.exp_count += 1;
                }
            }
        }

        if dirs.is_empty() {
            return res;
        }

        let dir_set: HashSet<String> = dirs.keys().cloned().collect();
        let mut swift_base_to_dirs: HashMap<String, Vec<String>> = HashMap::new();
        for d in &dir_set {
            let base = posix_base(d);
            if !base.is_empty() && base != "." {
                swift_base_to_dirs
                    .entry(base.to_string())
                    .or_default()
                    .push(d.clone());
            }
        }
        for v in swift_base_to_dirs.values_mut() {
            v.sort();
        }

        let mut edges_map: HashMap<(String, String), PackageEdge> = HashMap::new();
        let mut add_edge = |from: &str, to: &str, kind: &str| {
            if from.is_empty() || to.is_empty() || from == to {
                return;
            }
            if !dir_set.contains(from) || !dir_set.contains(to) {
                return;
            }
            let key = (from.to_string(), to.to_string());
            if let Some(existing) = edges_map.get_mut(&key) {
                if kind == EDGE_KIND_IMPORT {
                    existing.weight += 1;
                    if existing.kind != EDGE_KIND_IMPORT {
                        existing.kind = EDGE_KIND_IMPORT.to_string();
                    }
                } else if existing.kind == EDGE_KIND_REFERENCE {
                    existing.weight += 1;
                }
                return;
            }
            edges_map.insert(
                key,
                PackageEdge {
                    from: from.to_string(),
                    to: to.to_string(),
                    weight: 1,
                    kind: kind.to_string(),
                    in_cycle: false,
                },
            );
        };

        // 1. Direct import edges (Go, TS/JS, Swift).
        for (file_path, pf) in &self.files {
            if !prefix.is_empty() && !has_path_prefix(file_path, &prefix) {
                continue;
            }
            let from_dir = package_dir_of(file_path);
            for imp in &pf.imports {
                match pf.language.as_str() {
                    LANG_GO => {
                        if let Some(target) = resolve_go_import_dir(imp, &dir_set) {
                            add_edge(from_dir, &target, EDGE_KIND_IMPORT);
                        }
                    }
                    LANG_TS | LANG_JS => {
                        if let Some(target) =
                            resolve_ts_import_dir(from_dir, imp, &dir_set, &self.files)
                        {
                            add_edge(from_dir, &target, EDGE_KIND_IMPORT);
                        }
                    }
                    LANG_SWIFT => {
                        for target in resolve_swift_import_dirs(imp, &dir_set, &swift_base_to_dirs)
                        {
                            add_edge(from_dir, &target, EDGE_KIND_IMPORT);
                        }
                    }
                    _ => {}
                }
            }
        }

        // 2. Supplement with cross-package symbol reference edges when a referenced
        // symbol resolves unambiguously to a single target package directory.
        for (file_path, pf) in &self.files {
            if !prefix.is_empty() && !has_path_prefix(file_path, &prefix) {
                continue;
            }
            let from_dir = package_dir_of(file_path);
            for r in &pf.references {
                if let Some(target_dir) = self.resolve_unique_symbol_dir(r, &pf.language, &dir_set)
                    && target_dir != from_dir
                {
                    add_edge(from_dir, &target_dir, EDGE_KIND_REFERENCE);
                }
            }
        }

        let mut node_ids: Vec<String> = dirs.keys().cloned().collect();
        node_ids.sort();

        let mut adj: HashMap<String, Vec<String>> = HashMap::with_capacity(node_ids.len());
        let mut in_deg: HashMap<String, usize> = HashMap::with_capacity(node_ids.len());
        let mut out_deg: HashMap<String, usize> = HashMap::with_capacity(node_ids.len());
        let mut edges: Vec<PackageEdge> = Vec::with_capacity(edges_map.len());
        for e in edges_map.into_values() {
            adj.entry(e.from.clone()).or_default().push(e.to.clone());
            *out_deg.entry(e.from.clone()).or_insert(0) += 1;
            *in_deg.entry(e.to.clone()).or_insert(0) += 1;
            edges.push(e);
        }
        for v in adj.values_mut() {
            v.sort();
        }

        let sccs = tarjan_scc(&node_ids, &adj);
        let mut cycle_comp: HashMap<String, usize> = HashMap::new();
        let mut cycles: Vec<Vec<String>> = Vec::new();
        for mut comp in sccs {
            if comp.len() < 2 {
                continue;
            }
            comp.sort();
            let comp_id = cycles.len() + 1;
            for id in &comp {
                cycle_comp.insert(id.clone(), comp_id);
            }
            cycles.push(comp);
        }
        cycles.sort_by(|a, b| a.first().cmp(&b.first()));

        for e in &mut edges {
            let cf = cycle_comp.get(&e.from).copied().unwrap_or(0);
            let ct = cycle_comp.get(&e.to).copied().unwrap_or(0);
            if cf != 0 && cf == ct {
                e.in_cycle = true;
            }
        }
        edges.sort_by(|a, b| a.from.cmp(&b.from).then_with(|| a.to.cmp(&b.to)));

        let mut nodes = Vec::with_capacity(node_ids.len());
        for d in node_ids {
            if let Some(mut acc) = dirs.remove(&d) {
                acc.files.sort();
                let samples: Vec<String> =
                    acc.files.iter().take(MAX_SAMPLE_FILES).cloned().collect();
                let name = if !acc.go_pkg.is_empty() {
                    acc.go_pkg
                } else if d == "." {
                    "root".to_string()
                } else {
                    posix_base(&d).to_string()
                };
                nodes.push(PackageNode {
                    id: d.clone(),
                    name,
                    dir: d.clone(),
                    language: dominant_language(&acc.lang_counts),
                    file_count: acc.files.len(),
                    symbol_count: acc.sym_count,
                    exported_count: acc.exp_count,
                    in_degree: in_deg.get(&d).copied().unwrap_or(0),
                    out_degree: out_deg.get(&d).copied().unwrap_or(0),
                    in_cycle: cycle_comp.get(&d).copied().unwrap_or(0) != 0,
                    sample_files: samples,
                });
            }
        }

        res.total_packages = nodes.len();
        res.total_edges = edges.len();
        res.cycle_count = cycles.len();
        res.nodes = nodes;
        res.edges = edges;
        res.cycles = cycles;
        res
    }

    /// Runs a multi-hop BFS over reverse references starting from symbols in
    /// `req.changed_files` and/or `req.symbol` (+ `req.container`) (Go `Index.BlastRadius`).
    pub fn blast_radius(&self, req: &BlastRadiusRequest) -> BlastRadiusResult {
        let max_depth = clamp_limit(req.max_depth, DEFAULT_BLAST_MAX_DEPTH, MAX_BLAST_MAX_DEPTH);
        let mut res = BlastRadiusResult {
            commit: self.commit.clone(),
            max_depth,
            risk_level: RISK_LOW.to_string(),
            ..BlastRadiusResult::default()
        };

        struct QueueItem {
            symbol: String,
            container: String,
            file: String,
            line: usize,
            hop: usize,
        }

        let mut visited: HashSet<String> = HashSet::new();
        let mut seed_keys: HashSet<String> = HashSet::new();
        let mut queue: VecDeque<QueueItem> = VecDeque::new();
        let mut seed_file_set: HashSet<String> = HashSet::new();
        let mut seed_sym_set: HashSet<String> = HashSet::new();

        let mut enqueue_seed = |sym: &str, container: &str, file: &str, line: usize| {
            let sym = sym.trim();
            if sym.is_empty() {
                return;
            }
            let key = symbol_visit_key(sym, container);
            if !visited.insert(key.clone()) {
                return;
            }
            seed_keys.insert(key);
            let label = qualified_symbol_name(container, sym);
            if seed_sym_set.insert(label.clone()) {
                res.seed_symbols.push(label);
            }
            queue.push_back(QueueItem {
                symbol: sym.to_string(),
                container: container.to_string(),
                file: file.to_string(),
                line,
                hop: 0,
            });
        };

        for f in &req.changed_files {
            let norm = normalize_rel_path(f);
            if norm.is_empty() {
                continue;
            }
            if seed_file_set.insert(norm.clone()) {
                res.seed_files.push(norm.clone());
            }
            if let Some(indices) = self.by_file.get(&norm) {
                for &sym_idx in indices {
                    if let Some(s) = self.symbols.get(sym_idx)
                        && s.kind != KIND_PACKAGE
                    {
                        enqueue_seed(&s.name, &s.container, &s.file, s.line);
                    }
                }
            }
        }

        let target = req.symbol.trim();
        if !target.is_empty() {
            let cont = req.container.trim();
            let mut matched = false;
            if let Some(indices) = self.by_name.get(&target.to_lowercase()) {
                for &sym_idx in indices {
                    let Some(s) = self.symbols.get(sym_idx) else {
                        continue;
                    };
                    if s.kind == KIND_PACKAGE {
                        continue;
                    }
                    if !cont.is_empty() && !s.container.eq_ignore_ascii_case(cont) {
                        continue;
                    }
                    matched = true;
                    if !s.file.is_empty() && seed_file_set.insert(s.file.clone()) {
                        res.seed_files.push(s.file.clone());
                    }
                    enqueue_seed(&s.name, &s.container, &s.file, s.line);
                }
            }
            if !matched {
                enqueue_seed(target, cont, "", 0);
            }
        }

        res.seed_files.sort();
        res.seed_symbols.sort();

        struct ImpactFileAcc {
            path: String,
            lang: String,
            role: &'static str,
            min_hop: usize,
            triggers: HashSet<String>,
            ref_count: usize,
        }
        let mut affected_files: HashMap<String, ImpactFileAcc> = HashMap::new();
        let mut seen_impact: HashSet<String> = HashSet::new();

        while let Some(cur) = queue.pop_front() {
            if cur.hop >= max_depth {
                continue;
            }
            let next_hop = cur.hop + 1;
            let Some(refs) = self.refs_by_symbol.get(&cur.symbol.to_lowercase()) else {
                continue;
            };
            let via_label = qualified_symbol_name(&cur.container, &cur.symbol);

            for r in refs {
                // Skip self-reference on the exact definition line.
                if !cur.file.is_empty() && r.file == cur.file && cur.line > 0 && r.line == cur.line
                {
                    continue;
                }

                let (caller_cont, mut caller_name, caller_line) = self.resolve_enclosing_caller(r);
                if caller_name.is_empty() {
                    caller_name = r.caller.clone();
                }
                // Skip direct self-recursion or references from another seed symbol (hop 0).
                if !cur.file.is_empty()
                    && r.file == cur.file
                    && caller_name.eq_ignore_ascii_case(&cur.symbol)
                    && (cur.container.is_empty()
                        || caller_cont.eq_ignore_ascii_case(&cur.container))
                {
                    continue;
                }
                if !caller_name.is_empty()
                    && seed_keys.contains(&symbol_visit_key(&caller_name, &caller_cont))
                {
                    continue;
                }

                let sym_display = if caller_name.is_empty() {
                    posix_base(&r.file).to_string()
                } else {
                    caller_name.clone()
                };
                let impact_sym = BlastImpactSymbol {
                    symbol: sym_display,
                    container: caller_cont.clone(),
                    file: r.file.clone(),
                    line: r.line,
                    hop: next_hop,
                    via_symbol: via_label.clone(),
                    kind: r.kind.clone(),
                };

                let dedup_key = format!(
                    "{}:{}.{}@{}",
                    impact_sym.file.to_lowercase(),
                    impact_sym.container.to_lowercase(),
                    impact_sym.symbol.to_lowercase(),
                    via_label.to_lowercase()
                );
                if seen_impact.insert(dedup_key) {
                    if next_hop == 1 {
                        res.direct_callers.push(impact_sym);
                    } else {
                        res.transitive_impact.push(impact_sym);
                    }
                }

                let acc = affected_files.entry(r.file.clone()).or_insert_with(|| {
                    let lang = self
                        .files
                        .get(&r.file)
                        .map(|pf| pf.language.clone())
                        .unwrap_or_default();
                    ImpactFileAcc {
                        path: r.file.clone(),
                        lang,
                        role: classify_file_role(&r.file),
                        min_hop: next_hop,
                        triggers: HashSet::new(),
                        ref_count: 0,
                    }
                });
                if next_hop < acc.min_hop {
                    acc.min_hop = next_hop;
                }
                acc.triggers.insert(via_label.clone());
                acc.ref_count += 1;

                if !caller_name.is_empty() && next_hop < max_depth {
                    let visit_key = symbol_visit_key(&caller_name, &caller_cont);
                    if visited.insert(visit_key) {
                        queue.push_back(QueueItem {
                            symbol: caller_name,
                            container: caller_cont,
                            file: r.file.clone(),
                            line: caller_line,
                            hop: next_hop,
                        });
                    }
                }
            }
        }

        let sort_impact = |list: &mut Vec<BlastImpactSymbol>| {
            list.sort_by(|a, b| {
                a.hop
                    .cmp(&b.hop)
                    .then_with(|| a.file.cmp(&b.file))
                    .then_with(|| a.line.cmp(&b.line))
                    .then_with(|| a.symbol.cmp(&b.symbol))
            });
        };
        sort_impact(&mut res.direct_callers);
        sort_impact(&mut res.transitive_impact);

        let mut has_handler_or_ui = false;
        let mut affected_test_set: HashSet<String> = HashSet::new();
        for acc in affected_files.into_values() {
            let mut triggers: Vec<String> = acc.triggers.into_iter().collect();
            triggers.sort();
            if acc.role == ROLE_TEST {
                affected_test_set.insert(acc.path.clone());
            }
            if acc.role == ROLE_HANDLER || acc.role == ROLE_UI {
                has_handler_or_ui = true;
            }
            res.affected_files.push(BlastImpactFile {
                path: acc.path,
                language: acc.lang,
                role: acc.role.to_string(),
                min_hop: acc.min_hop,
                trigger_symbols: triggers,
                reference_count: acc.ref_count,
            });
        }

        for sf in &res.seed_files {
            if is_test_file(sf) {
                affected_test_set.insert(sf.clone());
                continue;
            }
            for sib in self.sibling_test_files(sf) {
                affected_test_set.insert(sib);
            }
        }
        res.affected_tests = affected_test_set.into_iter().collect();
        res.affected_files
            .sort_by(|a, b| a.min_hop.cmp(&b.min_hop).then_with(|| a.path.cmp(&b.path)));
        res.affected_tests.sort();
        res.suggested_test_commands = self.suggest_test_commands(&res.affected_tests);

        let mut score = res.direct_callers.len() * 3
            + res.transitive_impact.len() * 2
            + res.affected_files.len() * 5;
        if has_handler_or_ui && score > 0 {
            score += 10;
        }
        res.impact_score = score;
        res.risk_level = match score {
            60.. => RISK_CRITICAL,
            30..=59 => RISK_HIGH,
            10..=29 => RISK_MEDIUM,
            _ => RISK_LOW,
        }
        .to_string();

        res
    }

    /// Finds exported non-package symbols with zero references outside their own
    /// file+line, excluding entrypoints, interface/protocol methods, and (by default)
    /// test files (Go `Index.DeadSymbols`).
    pub fn dead_symbols(&self, req: &DeadSymbolsRequest) -> DeadSymbolsResult {
        let mut res = DeadSymbolsResult {
            commit: self.commit.clone(),
            total: 0,
            symbols: Vec::new(),
        };
        let prefix = normalize_path_prefix(&req.path_prefix);
        let lang_filter = req.language.trim().to_lowercase();
        let limit = clamp_limit(req.limit, DEFAULT_DEAD_LIMIT, MAX_DEAD_LIMIT);

        let mut iface_method_names: HashSet<&str> = HashSet::new();
        let mut conforming_containers: HashSet<String> = HashSet::new();
        for s in &self.symbols {
            if matches!(s.kind.as_str(), KIND_INTERFACE | KIND_PROTOCOL) && !s.methods.is_empty() {
                for m in &s.methods {
                    iface_method_names.insert(m.as_str());
                }
            }
            if !s.implements.is_empty() && !s.name.is_empty() {
                conforming_containers.insert(s.name.to_lowercase());
            }
        }

        let mut dead: Vec<DeadSymbol> = Vec::new();
        for sym in &self.symbols {
            if !sym.exported || sym.kind == KIND_PACKAGE {
                continue;
            }
            if !prefix.is_empty() && !has_path_prefix(&sym.file, &prefix) {
                continue;
            }
            if !lang_filter.is_empty() && sym.language.to_lowercase() != lang_filter {
                continue;
            }
            if !req.include_tests && is_test_file(&sym.file) {
                continue;
            }
            if is_entrypoint_symbol(sym) {
                continue;
            }
            if sym.kind == KIND_METHOD {
                if iface_method_names.contains(sym.name.as_str()) {
                    continue;
                }
                if !sym.container.is_empty()
                    && conforming_containers.contains(&sym.container.to_lowercase())
                {
                    continue;
                }
            }
            if self.has_external_ref(sym) {
                continue;
            }
            dead.push(DeadSymbol {
                symbol: sym.name.clone(),
                kind: sym.kind.clone(),
                container: sym.container.clone(),
                file: sym.file.clone(),
                line: sym.line,
                language: sym.language.clone(),
                signature: sym.signature.clone(),
            });
        }

        dead.sort_by(|a, b| {
            a.file
                .cmp(&b.file)
                .then_with(|| a.line.cmp(&b.line))
                .then_with(|| a.symbol.cmp(&b.symbol))
        });

        res.total = dead.len();
        dead.truncate(limit);
        res.symbols = dead;
        res
    }

    /// Resolves definitions, members, implementers, and file-grouped callers
    /// for a symbol (Go `Index.SymbolTree`).
    pub fn symbol_tree(&self, symbol: &str, container: &str, path_hint: &str) -> SymbolTreeResult {
        let trimmed_sym = symbol.trim().to_string();
        let trimmed_cont = container.trim().to_string();
        let mut res = SymbolTreeResult {
            commit: self.commit.clone(),
            symbol: trimmed_sym.clone(),
            container: trimmed_cont.clone(),
            definitions: Vec::new(),
            total_callers: 0,
            caller_groups: Vec::new(),
        };
        if trimmed_sym.is_empty() {
            return res;
        }

        let defs = self.query_definition(&DefinitionQuery {
            symbol: trimmed_sym.clone(),
            container: trimmed_cont.clone(),
            path_hint: path_hint.to_string(),
            limit: 0,
        });
        res.definitions = defs.definitions;

        let callers = self.query_callers(&CallersQuery {
            symbol: trimmed_sym,
            container: trimmed_cont,
            path_prefix: String::new(),
            limit: MAX_CALLERS_LIMIT,
        });
        res.total_callers = callers.total;

        let mut by_file: HashMap<String, Vec<Reference>> = HashMap::new();
        for r in callers.references {
            by_file.entry(r.file.clone()).or_default().push(r);
        }
        let mut files: Vec<String> = by_file.keys().cloned().collect();
        files.sort();

        let mut groups = Vec::with_capacity(files.len());
        for f in files {
            if let Some(mut refs) = by_file.remove(&f) {
                refs.sort_by_key(|r| r.line);
                groups.push(SymbolCallerGroup {
                    role: classify_file_role(&f).to_string(),
                    file: f,
                    references: refs,
                });
            }
        }
        res.caller_groups = groups;
        res
    }

    fn resolve_unique_symbol_dir(
        &self,
        r: &Reference,
        lang: &str,
        dir_set: &HashSet<String>,
    ) -> Option<String> {
        let cands = self.by_name.get(&r.symbol.to_lowercase())?;
        let mut matched_dir: Option<String> = None;
        for &sym_idx in cands {
            let Some(sym) = self.symbols.get(sym_idx) else {
                continue;
            };
            if sym.kind == KIND_PACKAGE || !sym.exported || sym.language != lang {
                continue;
            }
            if !r.container.is_empty()
                && !sym.container.is_empty()
                && !sym.container.eq_ignore_ascii_case(&r.container)
            {
                continue;
            }
            let d = package_dir_of(&sym.file);
            if !dir_set.contains(d) {
                continue;
            }
            match &matched_dir {
                None => matched_dir = Some(d.to_string()),
                Some(prev) if prev != d => return None, // ambiguous
                Some(_) => {}
            }
        }
        matched_dir
    }

    fn resolve_enclosing_caller(&self, r: &Reference) -> (String, String, usize) {
        if !r.caller.is_empty() {
            let (cont, name) = match r.caller.rfind('.') {
                Some(dot) => (r.caller[..dot].to_string(), r.caller[dot + 1..].to_string()),
                None => (String::new(), r.caller.clone()),
            };
            if let Some(indices) = self.by_file.get(&r.file) {
                for &sym_idx in indices {
                    if let Some(s) = self.symbols.get(sym_idx)
                        && s.name.eq_ignore_ascii_case(&name)
                        && (cont.is_empty() || s.container.eq_ignore_ascii_case(&cont))
                    {
                        return (s.container.clone(), s.name.clone(), s.line);
                    }
                }
            }
            return (cont, name, r.line);
        }

        let mut best_span = usize::MAX;
        let mut best = (String::new(), String::new(), 0usize);
        if let Some(indices) = self.by_file.get(&r.file) {
            for &sym_idx in indices {
                let Some(s) = self.symbols.get(sym_idx) else {
                    continue;
                };
                if s.kind == KIND_PACKAGE {
                    continue;
                }
                if s.line <= r.line && (s.end_line == 0 || r.line <= s.end_line) {
                    let span = if s.end_line == 0 {
                        r.line.saturating_sub(s.line) + 10_000
                    } else {
                        s.end_line.saturating_sub(s.line)
                    };
                    if span < best_span {
                        best_span = span;
                        best = (s.container.clone(), s.name.clone(), s.line);
                    }
                }
            }
        }
        best
    }

    fn sibling_test_files(&self, src_path: &str) -> Vec<String> {
        if src_path.is_empty() {
            return Vec::new();
        }
        let base = posix_base(src_path);
        let dir = posix_dir(src_path);
        let (stem, ext) = match base.rfind('.') {
            Some(dot) if dot > 0 => (&base[..dot], &base[dot..]),
            _ => return Vec::new(),
        };
        let lower_ext = ext.to_ascii_lowercase();
        let join_dir = |name: &str| {
            if dir == "." {
                name.to_string()
            } else {
                format!("{dir}/{name}")
            }
        };

        let mut out = Vec::new();
        match lower_ext.as_str() {
            ".go" => {
                let cand = join_dir(&format!("{stem}_test.go"));
                if self.files.contains_key(&cand) {
                    out.push(cand);
                }
            }
            ".swift" => {
                let want_a = format!("{stem}tests.swift").to_lowercase();
                let want_b = format!("{stem}test.swift").to_lowercase();
                for p in self.files.keys() {
                    if !is_test_file(p) {
                        continue;
                    }
                    let b = posix_base(p).to_lowercase();
                    if b == want_a || b == want_b {
                        out.push(p.clone());
                    }
                }
                out.sort();
            }
            ".ts" | ".tsx" | ".js" | ".jsx" | ".mjs" | ".cjs" => {
                for suffix in [format!(".test{ext}"), format!(".spec{ext}")] {
                    let cand = join_dir(&format!("{stem}{suffix}"));
                    if self.files.contains_key(&cand) {
                        out.push(cand);
                    }
                }
            }
            _ => {}
        }
        out
    }

    fn suggest_test_commands(&self, affected_tests: &[String]) -> Vec<String> {
        if affected_tests.is_empty() {
            return Vec::new();
        }
        let mut go_funcs: HashMap<(String, String), HashSet<String>> = HashMap::new();
        let mut go_pkgs_seen: HashSet<(String, String)> = HashSet::new();
        let mut swift_suites: HashMap<String, HashSet<String>> = HashMap::new();
        let mut swift_roots_seen: HashSet<String> = HashSet::new();
        let mut node_tests: Vec<String> = Vec::new();

        for tf in affected_tests {
            let lower = tf.to_lowercase();
            if lower.ends_with("_test.go") {
                let (mod_dir, rel) = match tf.strip_prefix("server/") {
                    Some(rest) => ("server".to_string(), rest),
                    None => (String::new(), tf.as_str()),
                };
                let dir = posix_dir(rel);
                let pkg = if dir == "." || dir.is_empty() {
                    ".".to_string()
                } else {
                    format!("./{dir}")
                };
                let k = (mod_dir, pkg);
                go_pkgs_seen.insert(k.clone());
                let entry = go_funcs.entry(k).or_default();
                if let Some(indices) = self.by_file.get(tf) {
                    for &sym_idx in indices {
                        if let Some(s) = self.symbols.get(sym_idx)
                            && s.kind == KIND_FUNC
                            && s.container.is_empty()
                            && s.name.starts_with("Test")
                            && s.name.len() > 4
                        {
                            entry.insert(s.name.clone());
                        }
                    }
                }
            } else if lower.ends_with("tests.swift") || lower.ends_with("test.swift") {
                let pkg_root = match tf.split_once("/Tests/") {
                    Some((before, _)) => before.to_string(),
                    None => String::new(),
                };
                swift_roots_seen.insert(pkg_root.clone());
                let entry = swift_suites.entry(pkg_root).or_default();
                let mut found = false;
                if let Some(indices) = self.by_file.get(tf) {
                    for &sym_idx in indices {
                        if let Some(s) = self.symbols.get(sym_idx)
                            && matches!(s.kind.as_str(), KIND_CLASS | KIND_STRUCT)
                            && s.container.is_empty()
                            && (s.name.ends_with("Tests") || s.name.ends_with("Test"))
                        {
                            entry.insert(s.name.clone());
                            found = true;
                        }
                    }
                }
                if !found {
                    let base = posix_base(tf);
                    let stem = base.rsplit_once('.').map(|(s, _)| s).unwrap_or(base);
                    if !stem.is_empty() {
                        entry.insert(stem.to_string());
                    }
                }
            } else if lower.ends_with(".test.mjs") {
                node_tests.push(tf.clone());
            }
        }

        let mut cmds = Vec::new();

        let mut go_keys: Vec<(String, String)> = go_pkgs_seen.into_iter().collect();
        go_keys.sort();
        for k in go_keys {
            let mut funcs: Vec<String> = go_funcs
                .remove(&k)
                .map(|s| s.into_iter().collect())
                .unwrap_or_default();
            funcs.sort();
            let prefix = if k.0.is_empty() {
                "go test".to_string()
            } else {
                format!("go -C {} test", k.0)
            };
            if !funcs.is_empty() && funcs.len() <= 40 {
                cmds.push(format!("{prefix} {} -run '^({})$'", k.1, funcs.join("|")));
            } else {
                cmds.push(format!("{prefix} {}", k.1));
            }
        }

        let mut swift_roots: Vec<String> = swift_roots_seen.into_iter().collect();
        swift_roots.sort();
        for r in swift_roots {
            let mut suites: Vec<String> = swift_suites
                .remove(&r)
                .map(|s| s.into_iter().collect())
                .unwrap_or_default();
            suites.sort();
            let mut cmd = "swift test".to_string();
            if !r.is_empty() {
                cmd.push_str(" --package-path ");
                cmd.push_str(&r);
            }
            if !suites.is_empty() && suites.len() <= 30 {
                cmd.push_str(" --filter '");
                cmd.push_str(&suites.join("|"));
                cmd.push('\'');
            }
            cmds.push(cmd);
        }

        if !node_tests.is_empty() {
            node_tests.sort();
            cmds.push(format!("node --test {}", node_tests.join(" ")));
        }

        cmds
    }

    fn has_external_ref(&self, sym: &Symbol) -> bool {
        let Some(refs) = self.refs_by_symbol.get(&sym.name.to_lowercase()) else {
            return false;
        };
        refs.iter()
            .any(|r| !(r.file == sym.file && r.line == sym.line))
    }
}

fn package_dir_of(file_path: &str) -> &str {
    let d = posix_dir(file_path);
    if d.is_empty() { "." } else { d }
}

fn dominant_language(counts: &HashMap<String, usize>) -> String {
    let mut best_lang = String::new();
    let mut best_count: usize = 0;
    for (lang, &c) in counts {
        if c > best_count || (c == best_count && (best_lang.is_empty() || lang < &best_lang)) {
            best_lang = lang.clone();
            best_count = c;
        }
    }
    best_lang
}

fn resolve_go_import_dir(imp: &str, dir_set: &HashSet<String>) -> Option<String> {
    let imp = imp.trim();
    if imp.is_empty() {
        return None;
    }
    if dir_set.contains(imp) {
        return Some(imp.to_string());
    }
    let parts: Vec<&str> = imp.split('/').collect();
    if parts.len() < 2 {
        return None;
    }
    let has_domain = parts[0].contains('.');
    for i in 1..parts.len() {
        let rem = parts.len() - i;
        if rem == 1 && !has_domain {
            continue;
        }
        let suffix = parts[i..].join("/");
        if dir_set.contains(&suffix) {
            return Some(suffix);
        }
    }
    None
}

fn resolve_ts_import_dir(
    from_dir: &str,
    imp: &str,
    dir_set: &HashSet<String>,
    files: &HashMap<String, std::sync::Arc<ParsedFile>>,
) -> Option<String> {
    let mut imp = imp.trim();
    if imp.is_empty() {
        return None;
    }
    if let Some(q) = imp.find(['?', '#']) {
        imp = &imp[..q];
    }

    let raw_candidate =
        if imp.starts_with("./") || imp.starts_with("../") || imp == "." || imp == ".." {
            if from_dir == "." {
                normalize_rel_path(imp)
            } else {
                normalize_rel_path(&format!("{from_dir}/{imp}"))
            }
        } else {
            let trimmed = imp.strip_prefix("@/").or_else(|| imp.strip_prefix("~/"))?;
            if dir_set.contains(trimmed) {
                return Some(trimmed.to_string());
            }
            let parent = posix_dir(trimmed);
            if parent != "." && dir_set.contains(parent) {
                return Some(parent.to_string());
            }
            let suffix_trimmed = format!("/{trimmed}");
            let suffix_parent = format!("/{parent}");
            let mut sorted_dirs: Vec<&String> = dir_set.iter().collect();
            sorted_dirs.sort();
            for d in sorted_dirs {
                if d.ends_with(&suffix_trimmed) {
                    return Some(d.clone());
                }
                if parent != "." && d.ends_with(&suffix_parent) {
                    return Some(d.clone());
                }
            }
            return None;
        };

    let candidate = if raw_candidate.is_empty() {
        ".".to_string()
    } else {
        raw_candidate
    };
    if dir_set.contains(&candidate) {
        return Some(candidate);
    }
    for ext in [
        "",
        ".ts",
        ".tsx",
        ".js",
        ".jsx",
        "/index.ts",
        "/index.tsx",
        "/index.js",
        "/index.jsx",
    ] {
        let full = format!("{candidate}{ext}");
        if files.contains_key(&full) {
            let d = package_dir_of(&full);
            if dir_set.contains(d) {
                return Some(d.to_string());
            }
        }
    }
    let parent = package_dir_of(&candidate);
    if dir_set.contains(parent) {
        return Some(parent.to_string());
    }
    None
}

fn resolve_swift_import_dirs(
    module_name: &str,
    dir_set: &HashSet<String>,
    base_to_dirs: &HashMap<String, Vec<String>>,
) -> Vec<String> {
    let module_name = module_name.trim();
    if module_name.is_empty() {
        return Vec::new();
    }
    if dir_set.contains(module_name) {
        return vec![module_name.to_string()];
    }
    base_to_dirs.get(module_name).cloned().unwrap_or_default()
}

fn tarjan_scc(nodes: &[String], adj: &HashMap<String, Vec<String>>) -> Vec<Vec<String>> {
    struct State<'a> {
        adj: &'a HashMap<String, Vec<String>>,
        index: usize,
        indices: HashMap<String, usize>,
        lowlink: HashMap<String, usize>,
        on_stack: HashSet<String>,
        stack: Vec<String>,
        result: Vec<Vec<String>>,
    }

    fn strong_cc(state: &mut State<'_>, v: &str) {
        state.index += 1;
        let idx = state.index;
        state.indices.insert(v.to_string(), idx);
        state.lowlink.insert(v.to_string(), idx);
        state.stack.push(v.to_string());
        state.on_stack.insert(v.to_string());

        let neighbors: Vec<String> = state.adj.get(v).cloned().unwrap_or_default();
        for w in neighbors {
            if !state.indices.contains_key(&w) {
                strong_cc(state, &w);
                let lw = state.lowlink.get(&w).copied().unwrap_or(usize::MAX);
                let lv = state.lowlink.get(v).copied().unwrap_or(usize::MAX);
                if lw < lv {
                    state.lowlink.insert(v.to_string(), lw);
                }
            } else if state.on_stack.contains(&w) {
                let iw = state.indices.get(&w).copied().unwrap_or(usize::MAX);
                let lv = state.lowlink.get(v).copied().unwrap_or(usize::MAX);
                if iw < lv {
                    state.lowlink.insert(v.to_string(), iw);
                }
            }
        }

        if state.lowlink.get(v) == state.indices.get(v) {
            let mut comp = Vec::new();
            while let Some(w) = state.stack.pop() {
                state.on_stack.remove(&w);
                let done = w == v;
                comp.push(w);
                if done {
                    break;
                }
            }
            state.result.push(comp);
        }
    }

    let mut state = State {
        adj,
        index: 0,
        indices: HashMap::with_capacity(nodes.len()),
        lowlink: HashMap::with_capacity(nodes.len()),
        on_stack: HashSet::with_capacity(nodes.len()),
        stack: Vec::new(),
        result: Vec::new(),
    };
    for n in nodes {
        if !state.indices.contains_key(n) {
            strong_cc(&mut state, n);
        }
    }
    state.result
}

fn symbol_visit_key(sym: &str, container: &str) -> String {
    if container.is_empty() {
        sym.to_lowercase()
    } else {
        format!("{}.{}", container.to_lowercase(), sym.to_lowercase())
    }
}

fn qualified_symbol_name(container: &str, sym: &str) -> String {
    if container.is_empty() {
        sym.to_string()
    } else {
        format!("{container}.{sym}")
    }
}

fn is_test_file(p: &str) -> bool {
    let lower = p.to_lowercase();
    let base = posix_base(&lower);
    if base.ends_with("_test.go")
        || base.ends_with("tests.swift")
        || base.ends_with("test.swift")
        || base.contains(".test.")
        || base.contains(".spec.")
    {
        return true;
    }
    lower.contains("/__tests__/") || lower.starts_with("tests/") || lower.contains("/tests/")
}

fn classify_file_role(p: &str) -> &'static str {
    if is_test_file(p) {
        return ROLE_TEST;
    }
    let lower = p.to_lowercase();
    if lower.contains("httpapi")
        || lower.contains("agentapi")
        || lower.contains("/routes")
        || lower.starts_with("routes/")
        || lower.contains("/handlers")
        || lower.starts_with("handlers/")
    {
        return ROLE_HANDLER;
    }
    if p.contains("macos/Sources/Vesper/Native")
        || lower.starts_with("web/")
        || lower.contains("/web/")
        || lower.contains("/components/")
        || lower.contains("/views/")
        || lower.ends_with(".tsx")
        || lower.ends_with(".jsx")
    {
        return ROLE_UI;
    }
    if lower.contains("internal/") || lower.contains("/services/") || lower.starts_with("services/")
    {
        return ROLE_SERVICE;
    }
    ROLE_OTHER
}

fn is_entrypoint_symbol(sym: &Symbol) -> bool {
    if matches!(sym.name.as_str(), "main" | "init" | "constructor") {
        return true;
    }
    ["Test", "Benchmark", "Example", "Fuzz"]
        .iter()
        .any(|p| sym.name.starts_with(p))
}
