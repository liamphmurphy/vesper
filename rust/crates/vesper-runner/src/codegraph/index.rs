//! Structural symbol & reference index, lexical + local-concept hybrid search,
//! and native [`CodeGraphEngine`] implementation backed by `vesper-codegraph`.
//!
//! Port of `server/internal/codegraph/{types,index,query,search}.go`.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::Path;
use std::sync::{Arc, OnceLock};

use futures_util::future::BoxFuture;

use super::analysis::BlastRadiusRequest;
use crate::engine::codegraph_worker::{
    CallersQuery, CallersResult, CodeGraphEngine, CodeGraphIndex, DEFAULT_MAX_RAW_GREP_HITS,
    DefinitionDetail, DefinitionQuery, DefinitionResult, EnclosingSymbolRef, FILE_CATEGORY_CODE,
    FILE_CATEGORY_CONFIG, FILE_CATEGORY_DOC, FILE_CATEGORY_GENERATED, FILE_CATEGORY_TEST,
    FileEntry, GrepQuery, MAX_FILE_SIZE, RawGrepHit, Reference, SearchHit, SearchQuery,
    SearchResult, Symbol, SymbolsQuery, SymbolsResult, classify_file, normalize_rel_path,
    read_dir_files, supported_file,
};
use crate::engine::execution::Ctx;

// Symbol kinds (Go `codegraph.Kind*`).
pub const KIND_PACKAGE: &str = "package";
pub const KIND_FUNC: &str = "func";
pub const KIND_METHOD: &str = "method";
pub const KIND_STRUCT: &str = "struct";
pub const KIND_INTERFACE: &str = "interface";
pub const KIND_CLASS: &str = "class";
pub const KIND_ENUM: &str = "enum";
pub const KIND_ACTOR: &str = "actor";
pub const KIND_PROTOCOL: &str = "protocol";
pub const KIND_EXTENSION: &str = "extension";
pub const KIND_TYPE: &str = "type";
pub const KIND_CONST: &str = "const";
pub const KIND_VAR: &str = "var";

// Reference kinds (Go `codegraph.RefKind*`).
pub const REF_KIND_CALL: &str = "call";
pub const REF_KIND_TYPE_REF: &str = "type_ref";
pub const REF_KIND_CONFORMANCE: &str = "conformance";

// Languages (Go `codegraph.Lang*`).
pub const LANG_GO: &str = "go";
pub const LANG_SWIFT: &str = "swift";
pub const LANG_TS: &str = "ts";
pub const LANG_JS: &str = "js";
pub const LANG_KOTLIN: &str = "kotlin";
pub const LANG_PYTHON: &str = "python";
pub const LANG_RUST: &str = "rust";

const DEFAULT_SYMBOLS_LIMIT: usize = 40;
const MAX_SYMBOLS_LIMIT: usize = 200;
const DEFAULT_DEFINITION_LIMIT: usize = 20;
const MAX_DEFINITION_LIMIT: usize = 100;
pub(crate) const DEFAULT_CALLERS_LIMIT: usize = 60;
pub(crate) const MAX_CALLERS_LIMIT: usize = 200;

const DEFAULT_SEARCH_LIMIT: usize = 20;
const MAX_SEARCH_LIMIT: usize = 100;
const SEARCH_RRF_K: f64 = 60.0;
const MIN_CODE_SEMANTIC_SIM: f64 = 0.14;
const MAX_SEMANTIC_SYMBOLS: usize = 6000;
const SEARCH_CANDIDATE_POOL: usize = 200;
const LOCAL_CODE_EMBED_DIM: usize = 384;
const LOCAL_CODE_EMBED_MODEL: &str = "local-code-concept-v1";

/// Immutable parsed file snapshot converted from `vesper_codegraph::ParsedFile`.
#[derive(Clone, Debug)]
pub struct ParsedFile {
    pub path: String,
    pub language: String,
    pub package: String,
    pub imports: Vec<String>,
    pub symbols: Vec<Symbol>,
    pub references: Vec<Reference>,
}

impl From<vesper_codegraph::ParsedFile> for ParsedFile {
    fn from(pf: vesper_codegraph::ParsedFile) -> Self {
        Self {
            path: pf.path,
            language: pf.language,
            package: pf.package,
            imports: pf.imports,
            symbols: pf
                .symbols
                .into_iter()
                .map(|s| Symbol {
                    name: s.name,
                    kind: s.kind,
                    container: s.container,
                    signature: s.signature,
                    doc: s.doc,
                    file: s.file,
                    line: s.line,
                    end_line: s.end_line,
                    exported: s.exported,
                    language: s.language,
                    implements: s.implements,
                    methods: s.methods,
                })
                .collect(),
            references: pf
                .references
                .into_iter()
                .map(|r| Reference {
                    symbol: r.symbol,
                    container: r.container,
                    file: r.file,
                    line: r.line,
                    caller: r.caller,
                    kind: r.kind,
                    snippet: r.snippet,
                })
                .collect(),
        }
    }
}

/// Immutable repository snapshot index (Go `*codegraph.Index`).
pub struct Index {
    pub commit: String,
    pub dirty_files: usize,

    pub(crate) files: HashMap<String, Arc<ParsedFile>>,
    pub(crate) symbols: Vec<Symbol>,
    pub(crate) by_name: HashMap<String, Vec<usize>>,
    pub(crate) by_container: HashMap<String, Vec<usize>>,
    pub(crate) by_file: HashMap<String, Vec<usize>>,
    pub(crate) implementers: HashMap<String, Vec<usize>>,
    pub(crate) implementers_by_sym: HashMap<usize, Vec<usize>>,
    pub(crate) refs_by_symbol: HashMap<String, Vec<Reference>>,

    search_index: OnceLock<LexicalSearchIndex>,
}

impl Index {
    /// Parses `files` in-process via `vesper-codegraph` and constructs a finalized index.
    pub fn build_from_files(commit: &str, files: &[FileEntry]) -> Self {
        let valid: Vec<(String, &[u8])> = files
            .iter()
            .filter_map(|f| {
                let norm = normalize_rel_path(&f.path);
                if !supported_file(&norm) || f.content.len() > MAX_FILE_SIZE {
                    return None;
                }
                Some((norm, f.content.as_slice()))
            })
            .collect();

        let parsed_vec = vesper_codegraph::parse_batch(&valid);
        let mut parsed_map = HashMap::with_capacity(parsed_vec.len());
        for pf in parsed_vec {
            let converted: ParsedFile = pf.into();
            parsed_map.insert(converted.path.clone(), Arc::new(converted));
        }

        build_index_from_parsed(commit, 0, parsed_map)
    }

    /// Walks `root`, reads up to `MAX_FILES` supported source files, and builds an index.
    pub fn build_from_dir(root: &Path, commit: &str) -> io::Result<Self> {
        let entries = read_dir_files(root)?;
        Ok(Self::build_from_files(commit, &entries))
    }

    /// Returns a new index sharing unchanged `Arc<ParsedFile>` entries while
    /// replacing dirty files and removing deleted paths.
    pub fn overlay(&self, dirty: &[FileEntry], deleted: &[String]) -> Self {
        let mut next_files = self.files.clone();
        let mut touched: HashSet<String> = HashSet::with_capacity(dirty.len() + deleted.len());

        for del in deleted {
            let norm = normalize_rel_path(del);
            if norm.is_empty() {
                continue;
            }
            next_files.remove(&norm);
            touched.insert(norm);
        }

        let mut to_parse: Vec<(String, &[u8])> = Vec::with_capacity(dirty.len());
        for f in dirty {
            let norm = normalize_rel_path(&f.path);
            if norm.is_empty() {
                continue;
            }
            touched.insert(norm.clone());
            if !supported_file(&norm) || f.content.len() > MAX_FILE_SIZE {
                next_files.remove(&norm);
                continue;
            }
            to_parse.push((norm, f.content.as_slice()));
        }

        if !to_parse.is_empty() {
            for pf in vesper_codegraph::parse_batch(&to_parse) {
                let converted: ParsedFile = pf.into();
                next_files.insert(converted.path.clone(), Arc::new(converted));
            }
        }

        build_index_from_parsed(&self.commit, touched.len(), next_files)
    }

    /// Returns a copy with `dirty_files` updated (for uncached dirty working-tree builds).
    pub fn clone_with_dirty_files(&self, dirty_files: usize) -> Self {
        Self {
            commit: self.commit.clone(),
            dirty_files,
            files: self.files.clone(),
            symbols: self.symbols.clone(),
            by_name: self.by_name.clone(),
            by_container: self.by_container.clone(),
            by_file: self.by_file.clone(),
            implementers: self.implementers.clone(),
            implementers_by_sym: self.implementers_by_sym.clone(),
            refs_by_symbol: self.refs_by_symbol.clone(),
            search_index: OnceLock::new(),
        }
    }

    pub fn file_count(&self) -> usize {
        self.files.len()
    }

    pub fn symbol_count(&self) -> usize {
        self.symbols.len()
    }

    pub fn reference_count(&self) -> usize {
        self.refs_by_symbol.values().map(Vec::len).sum()
    }

    /// Searches and ranks symbols matching `q` (Go `Index.QuerySymbols`).
    pub fn query_symbols(&self, q: &SymbolsQuery) -> SymbolsResult {
        let limit = clamp_limit(q.limit, DEFAULT_SYMBOLS_LIMIT, MAX_SYMBOLS_LIMIT);
        let query = q.query.trim();
        let query_lower = query.to_lowercase();
        let kind_filter = q.kind.trim().to_lowercase();
        let path_prefix = normalize_path_prefix(&q.path_prefix);

        struct Scored<'a> {
            sym: &'a Symbol,
            rank: usize,
        }
        let mut matches: Vec<Scored<'_>> = Vec::new();

        for sym in &self.symbols {
            if q.exported_only && !sym.exported {
                continue;
            }
            if !kind_filter.is_empty() && sym.kind.to_lowercase() != kind_filter {
                continue;
            }
            if !path_prefix.is_empty() && !has_path_prefix(&sym.file, &path_prefix) {
                continue;
            }
            let rank = if !query.is_empty() {
                match match_symbol_query(sym, query, &query_lower) {
                    Some(r) => r,
                    None => continue,
                }
            } else {
                0
            };
            matches.push(Scored { sym, rank });
        }

        matches.sort_by(|a, b| {
            a.rank
                .cmp(&b.rank)
                .then_with(|| b.sym.exported.cmp(&a.sym.exported))
                .then_with(|| a.sym.name.len().cmp(&b.sym.name.len()))
                .then_with(|| a.sym.file.cmp(&b.sym.file))
                .then_with(|| a.sym.line.cmp(&b.sym.line))
        });

        let total = matches.len();
        matches.truncate(limit);

        SymbolsResult {
            commit: self.commit.clone(),
            dirty_files: self.dirty_files,
            cache_hit: false,
            total,
            symbols: matches.into_iter().map(|m| m.sym.clone()).collect(),
        }
    }

    /// Resolves definitions of `q.symbol` along with their members and implementers
    /// (Go `Index.QueryDefinition`).
    pub fn query_definition(&self, q: &DefinitionQuery) -> DefinitionResult {
        let mut res = DefinitionResult {
            commit: self.commit.clone(),
            definitions: Vec::new(),
        };
        let target = q.symbol.trim();
        if target.is_empty() {
            return res;
        }
        let container_filter = q.container.trim();
        let path_hint = normalize_rel_path(&q.path_hint);
        let limit = clamp_limit(q.limit, DEFAULT_DEFINITION_LIMIT, MAX_DEFINITION_LIMIT);

        let Some(cand_indices) = self.by_name.get(&target.to_lowercase()) else {
            return res;
        };

        struct ScoredDef<'a> {
            idx: usize,
            sym: &'a Symbol,
            case_rank: usize,
            path_rank: usize,
            ext_rank: usize,
        }
        let mut cands: Vec<ScoredDef<'_>> = Vec::new();
        for &sym_idx in cand_indices {
            let Some(sym) = self.symbols.get(sym_idx) else {
                continue;
            };
            if !container_filter.is_empty() && !sym.container.eq_ignore_ascii_case(container_filter)
            {
                continue;
            }
            let case_rank = usize::from(sym.name != target);
            let path_rank = path_hint_rank(&sym.file, &path_hint);
            let ext_rank = usize::from(sym.kind == KIND_EXTENSION);
            cands.push(ScoredDef {
                idx: sym_idx,
                sym,
                case_rank,
                path_rank,
                ext_rank,
            });
        }

        cands.sort_by(|a, b| {
            a.case_rank
                .cmp(&b.case_rank)
                .then_with(|| a.path_rank.cmp(&b.path_rank))
                .then_with(|| a.ext_rank.cmp(&b.ext_rank))
                .then_with(|| b.sym.exported.cmp(&a.sym.exported))
                .then_with(|| a.sym.file.cmp(&b.sym.file))
                .then_with(|| a.sym.line.cmp(&b.sym.line))
        });
        cands.truncate(limit);

        res.definitions = Vec::with_capacity(cands.len());
        for c in cands {
            let mut members = Vec::new();
            if is_container_kind(&c.sym.kind) {
                let def_dir = posix_dir(&c.sym.file);
                if let Some(member_indices) = self.by_container.get(&c.sym.name.to_lowercase()) {
                    for &m_idx in member_indices {
                        let Some(m) = self.symbols.get(m_idx) else {
                            continue;
                        };
                        if m.language != c.sym.language {
                            continue;
                        }
                        if c.sym.language == LANG_GO && posix_dir(&m.file) != def_dir {
                            continue;
                        }
                        members.push(m.clone());
                    }
                    members.sort_by(|a, b| a.file.cmp(&b.file).then_with(|| a.line.cmp(&b.line)));
                }
            }

            let mut implementers = Vec::new();
            if matches!(
                c.sym.kind.as_str(),
                KIND_INTERFACE | KIND_PROTOCOL | KIND_CLASS
            ) {
                let impl_indices = if c.sym.language == LANG_GO && c.sym.kind == KIND_INTERFACE {
                    self.implementers_by_sym.get(&c.idx)
                } else {
                    self.implementers.get(&c.sym.name.to_lowercase())
                };
                if let Some(indices) = impl_indices {
                    for &impl_idx in indices {
                        if impl_idx == c.idx {
                            continue;
                        }
                        let Some(impl_sym) = self.symbols.get(impl_idx) else {
                            continue;
                        };
                        if impl_sym.language != c.sym.language {
                            continue;
                        }
                        implementers.push(impl_sym.clone());
                    }
                    implementers
                        .sort_by(|a, b| a.file.cmp(&b.file).then_with(|| a.line.cmp(&b.line)));
                }
            }

            res.definitions.push(DefinitionDetail {
                symbol: c.sym.clone(),
                members,
                implementers,
            });
        }

        res
    }

    /// Finds call sites and references to `q.symbol` (Go `Index.QueryCallers`).
    pub fn query_callers(&self, q: &CallersQuery) -> CallersResult {
        let mut res = CallersResult {
            commit: self.commit.clone(),
            total: 0,
            references: Vec::new(),
        };
        let target = q.symbol.trim();
        if target.is_empty() {
            return res;
        }
        let container = q.container.trim();
        let path_prefix = normalize_path_prefix(&q.path_prefix);
        let limit = clamp_limit(q.limit, DEFAULT_CALLERS_LIMIT, MAX_CALLERS_LIMIT);

        let Some(raw_refs) = self.refs_by_symbol.get(&target.to_lowercase()) else {
            return res;
        };

        struct ScoredRef<'a> {
            r: &'a Reference,
            cont_rank: usize,
            case_rank: usize,
            kind_rank: usize,
        }
        let mut matches: Vec<ScoredRef<'_>> = Vec::new();
        for r in raw_refs {
            if !path_prefix.is_empty() && !has_path_prefix(&r.file, &path_prefix) {
                continue;
            }
            let cont_rank = if container.is_empty() || r.container.eq_ignore_ascii_case(container) {
                0
            } else if r.container.is_empty() {
                1
            } else {
                2
            };
            let case_rank = usize::from(r.symbol != target);
            let kind_rank = ref_kind_rank(&r.kind);
            matches.push(ScoredRef {
                r,
                cont_rank,
                case_rank,
                kind_rank,
            });
        }

        matches.sort_by(|a, b| {
            a.cont_rank
                .cmp(&b.cont_rank)
                .then_with(|| a.case_rank.cmp(&b.case_rank))
                .then_with(|| a.kind_rank.cmp(&b.kind_rank))
                .then_with(|| a.r.file.cmp(&b.r.file))
                .then_with(|| a.r.line.cmp(&b.r.line))
        });

        res.total = matches.len();
        matches.truncate(limit);
        res.references = matches.into_iter().map(|m| m.r.clone()).collect();
        res
    }

    /// Tightest non-package declaration enclosing `line` (1-based) in `file`
    /// (Go `Index.EnclosingSymbol`).
    pub fn enclosing_symbol_at(&self, file: &str, line: usize) -> Option<EnclosingSymbolRef> {
        if line == 0 {
            return None;
        }
        let norm = normalize_rel_path(file);
        if norm.is_empty() {
            return None;
        }
        let indices = self.by_file.get(&norm)?;

        let mut best: Option<(usize, usize, usize)> = None; // (sym_idx, span, prio)
        for &sym_idx in indices {
            let Some(sym) = self.symbols.get(sym_idx) else {
                continue;
            };
            if sym.kind == KIND_PACKAGE || sym.line == 0 {
                continue;
            }
            let end = sym.end_line.max(sym.line);
            if line < sym.line || line > end {
                continue;
            }
            let span = end - sym.line;
            let prio = enclosing_kind_priority(&sym.kind);
            let replace = match best {
                None => true,
                Some((best_idx, best_span, best_prio)) => {
                    span < best_span
                        || (span == best_span && prio > best_prio)
                        || (span == best_span
                            && prio == best_prio
                            && self
                                .symbols
                                .get(best_idx)
                                .is_some_and(|b| sym.line > b.line))
                }
            };
            if replace {
                best = Some((sym_idx, span, prio));
            }
        }
        let (best_idx, _, _) = best?;
        let sym = self.symbols.get(best_idx)?;
        Some(EnclosingSymbolRef {
            name: sym.name.clone(),
            kind: sym.kind.clone(),
            container: sym.container.clone(),
            line: sym.line,
            end_line: sym.end_line,
        })
    }

    /// Runs hybrid BM25 lexical + local code-concept semantic search fused with RRF
    /// (Go `Index.QuerySearch`).
    pub fn query_search_sync(&self, q: &SearchQuery) -> SearchResult {
        let mut res = SearchResult {
            commit: self.commit.clone(),
            dirty_files: self.dirty_files,
            cache_hit: false,
            model: LOCAL_CODE_EMBED_MODEL.to_string(),
            total: 0,
            results: Vec::new(),
        };

        let query = q.query.trim();
        if query.is_empty() {
            return res;
        }

        let limit = clamp_limit(q.limit, DEFAULT_SEARCH_LIMIT, MAX_SEARCH_LIMIT);
        let kind_filter = q.kind.trim().to_lowercase();
        let path_prefix = normalize_path_prefix(&q.path_prefix);
        let include_tests = q.include_tests.unwrap_or(true);

        let li = self
            .search_index
            .get_or_init(|| build_lexical_search_index(&self.symbols));
        if li.docs.is_empty() {
            return res;
        }

        let mut eligible = vec![false; li.docs.len()];
        let mut eligible_indices = Vec::with_capacity(li.docs.len());
        for (doc_idx, d) in li.docs.iter().enumerate() {
            let Some(sym) = self.symbols.get(d.sym_idx) else {
                continue;
            };
            if !kind_filter.is_empty() && sym.kind.to_lowercase() != kind_filter {
                continue;
            }
            if !path_prefix.is_empty() && !has_path_prefix(&sym.file, &path_prefix) {
                continue;
            }
            if !include_tests && d.category == FILE_CATEGORY_TEST {
                continue;
            }
            eligible[doc_idx] = true;
            eligible_indices.push(doc_idx);
        }
        if eligible_indices.is_empty() {
            return res;
        }

        // 1. BM25 lexical ranking.
        const BM25_K1: f64 = 1.5;
        const BM25_B: f64 = 0.75;
        let query_terms = unique_strings(tokenize_code_text(query));
        let n_docs = li.docs.len() as f64;
        let mut lex_scores: HashMap<usize, f64> = HashMap::new();
        for term in &query_terms {
            let Some(postings) = li.postings.get(term) else {
                continue;
            };
            let df = *li.df.get(term).unwrap_or(&0) as f64;
            let idf = (1.0 + (n_docs - df + 0.5) / (df + 0.5)).ln();
            for &doc_idx in postings {
                if !eligible.get(doc_idx).copied().unwrap_or(false) {
                    continue;
                }
                let Some(d) = li.docs.get(doc_idx) else {
                    continue;
                };
                let tf = *d.tf.get(term).unwrap_or(&0.0);
                let num = tf * (BM25_K1 + 1.0);
                let den = tf + BM25_K1 * (1.0 - BM25_B + BM25_B * (d.doc_len / li.avg_len));
                *lex_scores.entry(doc_idx).or_insert(0.0) += idf * (num / den);
            }
        }

        let mut lex_ranked: Vec<(usize, f64)> =
            lex_scores.into_iter().filter(|(_, sc)| *sc > 0.0).collect();
        lex_ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        lex_ranked.truncate(SEARCH_CANDIDATE_POOL);

        // 2. Local semantic concept sketch ranking.
        let sem_ranked =
            rank_semantic_docs_local(&self.symbols, li, &eligible_indices, &lex_ranked, query);

        // 3. Reciprocal Rank Fusion (RRF).
        struct FusedDoc {
            doc_idx: usize,
            fused: f64,
            lex_score: f64,
            sem_score: f64,
            has_lex: bool,
            has_sem: bool,
        }
        let mut by_doc: HashMap<usize, FusedDoc> =
            HashMap::with_capacity(lex_ranked.len() + sem_ranked.len());
        for (i, &(doc_idx, score)) in lex_ranked.iter().enumerate() {
            by_doc.insert(
                doc_idx,
                FusedDoc {
                    doc_idx,
                    fused: 1.0 / (SEARCH_RRF_K + (i + 1) as f64),
                    lex_score: score,
                    sem_score: 0.0,
                    has_lex: true,
                    has_sem: false,
                },
            );
        }
        for (i, &(doc_idx, score)) in sem_ranked.iter().enumerate() {
            let entry = by_doc.entry(doc_idx).or_insert(FusedDoc {
                doc_idx,
                fused: 0.0,
                lex_score: 0.0,
                sem_score: 0.0,
                has_lex: false,
                has_sem: false,
            });
            entry.fused += 1.0 / (SEARCH_RRF_K + (i + 1) as f64);
            entry.sem_score = score;
            entry.has_sem = true;
        }

        let mut hits: Vec<SearchHit> = Vec::with_capacity(by_doc.len());
        for f in by_doc.into_values() {
            let Some(d) = li.docs.get(f.doc_idx) else {
                continue;
            };
            let Some(sym) = self.symbols.get(d.sym_idx) else {
                continue;
            };
            let final_score = f.fused
                * search_category_multiplier(d.category)
                * search_kind_multiplier(&sym.kind);
            let reason = match (f.has_lex, f.has_sem) {
                (true, true) => "hybrid",
                (false, true) => "semantic",
                _ => "lexical",
            };
            hits.push(SearchHit {
                symbol: sym.clone(),
                category: d.category.to_string(),
                score: (final_score * 100_000.0).round() / 100_000.0,
                lexical_score: (f.lex_score * 1_000.0).round() / 1_000.0,
                semantic_score: (f.sem_score * 1_000.0).round() / 1_000.0,
                match_reason: reason.to_string(),
            });
        }

        hits.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| b.semantic_score.total_cmp(&a.semantic_score))
                .then_with(|| b.lexical_score.total_cmp(&a.lexical_score))
                .then_with(|| a.symbol.file.cmp(&b.symbol.file))
                .then_with(|| a.symbol.line.cmp(&b.symbol.line))
        });

        res.total = hits.len();
        hits.truncate(limit);
        res.results = hits;
        res
    }
}

impl CodeGraphIndex for Index {
    fn commit(&self) -> &str {
        &self.commit
    }

    fn dirty_files(&self) -> usize {
        self.dirty_files
    }

    fn with_dirty_files(&self, dirty_files: usize) -> Arc<dyn CodeGraphIndex> {
        Arc::new(self.clone_with_dirty_files(dirty_files))
    }

    fn overlay(&self, dirty: &[FileEntry], deleted: &[String]) -> Arc<dyn CodeGraphIndex> {
        Arc::new(Index::overlay(self, dirty, deleted))
    }

    fn query_symbols(&self, q: &SymbolsQuery) -> SymbolsResult {
        Index::query_symbols(self, q)
    }

    fn query_definition(&self, q: &DefinitionQuery) -> DefinitionResult {
        Index::query_definition(self, q)
    }

    fn query_callers(&self, q: &CallersQuery) -> CallersResult {
        Index::query_callers(self, q)
    }

    fn query_search<'a>(
        &'a self,
        _ctx: &'a Ctx,
        q: &'a SearchQuery,
    ) -> BoxFuture<'a, SearchResult> {
        let res = self.query_search_sync(q);
        Box::pin(async move { res })
    }

    fn query_search_blocking(&self, q: &SearchQuery) -> Option<SearchResult> {
        Some(self.query_search_sync(q))
    }

    fn enclosing_symbol(&self, file: &str, line: usize) -> Option<EnclosingSymbolRef> {
        self.enclosing_symbol_at(file, line)
    }

    fn supported_file(&self, rel_path: &str) -> bool {
        crate::engine::codegraph_worker::supported_file(rel_path)
    }

    fn affected_tests(&self, changed_files: &[String], max_depth: usize) -> Vec<String> {
        self.blast_radius(&BlastRadiusRequest {
            changed_files: changed_files.to_vec(),
            max_depth,
            ..Default::default()
        })
        .affected_tests
    }
}

/// Native in-process [`CodeGraphEngine`] backed by `vesper-codegraph`
/// (tree-sitter AST parsing + ripgrep-library grep).
#[derive(Clone, Debug, Default)]
pub struct NativeCodeGraphEngine;

impl NativeCodeGraphEngine {
    pub fn new() -> Self {
        Self
    }
}

impl CodeGraphEngine for NativeCodeGraphEngine {
    fn build_from_files(&self, commit: &str, files: &[FileEntry]) -> Arc<dyn CodeGraphIndex> {
        Arc::new(Index::build_from_files(commit, files))
    }

    fn grep_dir_sidecar(
        &self,
        root: &Path,
        q: &GrepQuery,
        max_raw: usize,
    ) -> Option<Result<(Vec<RawGrepHit>, bool), String>> {
        let root_str = root.to_str()?;
        let limit = if max_raw == 0 {
            DEFAULT_MAX_RAW_GREP_HITS
        } else {
            max_raw
        };
        let opts = vesper_codegraph::GrepOptions {
            root: root_str,
            pattern: &q.pattern,
            literal: q.literal,
            case_insensitive: q.case_insensitive,
            path_prefix: &q.path_prefix,
            glob: &q.glob,
            max_hits: limit,
        };
        Some(vesper_codegraph::run_grep(&opts).map(|(hits, trunc)| {
            let mapped = hits
                .into_iter()
                .map(|h| RawGrepHit {
                    file: h.file,
                    line: h.line,
                    column: h.column,
                    text: h.text,
                })
                .collect();
            (mapped, trunc)
        }))
    }
}

// ---------------------------------------------------------------------------
// Index construction helpers

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct GoPkgKey {
    dir: String,
    pkg: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct GoTypeKey {
    pkg: GoPkgKey,
    name: String,
}

fn build_index_from_parsed(
    commit: &str,
    dirty_files: usize,
    files: HashMap<String, Arc<ParsedFile>>,
) -> Index {
    let mut paths: Vec<String> = files.keys().cloned().collect();
    paths.sort();

    let mut symbols: Vec<Symbol> = Vec::new();
    let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
    let mut by_container: HashMap<String, Vec<usize>> = HashMap::new();
    let mut by_file: HashMap<String, Vec<usize>> = HashMap::with_capacity(files.len());
    let mut implementers: HashMap<String, Vec<usize>> = HashMap::new();
    let mut implementers_by_sym: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut refs_by_symbol: HashMap<String, Vec<Reference>> = HashMap::new();

    let mut go_type_idx: HashMap<GoTypeKey, usize> = HashMap::new();
    let mut go_type_methods: HashMap<GoTypeKey, HashSet<String>> = HashMap::new();
    let mut go_interfaces: Vec<(usize, GoPkgKey)> = Vec::new();

    for p in &paths {
        let Some(pf) = files.get(p) else {
            continue;
        };
        let pkg_key = GoPkgKey {
            dir: posix_dir(p).to_string(),
            pkg: pf.package.clone(),
        };
        for s in &pf.symbols {
            let sym_idx = symbols.len();
            symbols.push(s.clone());

            by_name
                .entry(s.name.to_lowercase())
                .or_default()
                .push(sym_idx);
            by_file.entry(s.file.clone()).or_default().push(sym_idx);
            if !s.container.is_empty() {
                by_container
                    .entry(s.container.to_lowercase())
                    .or_default()
                    .push(sym_idx);
            }

            if s.language == LANG_GO {
                match s.kind.as_str() {
                    KIND_STRUCT | KIND_TYPE => {
                        go_type_idx.insert(
                            GoTypeKey {
                                pkg: pkg_key.clone(),
                                name: s.name.clone(),
                            },
                            sym_idx,
                        );
                    }
                    KIND_METHOD if !s.container.is_empty() => {
                        go_type_methods
                            .entry(GoTypeKey {
                                pkg: pkg_key.clone(),
                                name: s.container.clone(),
                            })
                            .or_default()
                            .insert(s.name.clone());
                    }
                    KIND_INTERFACE if !s.methods.is_empty() => {
                        go_interfaces.push((sym_idx, pkg_key.clone()));
                    }
                    _ => {}
                }
            }
        }

        for r in &pf.references {
            refs_by_symbol
                .entry(r.symbol.to_lowercase())
                .or_default()
                .push(r.clone());
        }
    }

    // Compute Go structural interface implementation.
    for (iface_idx, iface_pkg) in go_interfaces {
        let Some(iface_sym) = symbols.get(iface_idx).cloned() else {
            continue;
        };
        let all_exported = iface_sym.methods.iter().all(|m| is_go_exported_name(m));

        for (tk, &type_sym_idx) in &go_type_idx {
            if tk.pkg != iface_pkg && !all_exported {
                continue;
            }
            let Some(mset) = go_type_methods.get(tk) else {
                continue;
            };
            if mset.len() < iface_sym.methods.len() {
                continue;
            }
            if !iface_sym.methods.iter().all(|m| mset.contains(m)) {
                continue;
            }
            if let Some(type_sym) = symbols.get_mut(type_sym_idx) {
                push_unique_str(&mut type_sym.implements, &iface_sym.name);
            }
            push_unique_usize(
                implementers_by_sym.entry(iface_idx).or_default(),
                type_sym_idx,
            );
        }
    }

    // Propagate Swift/Rust extension conformances to matching base type declarations.
    let sym_count = symbols.len();
    for i in 0..sym_count {
        let (is_ext, sym_name, sym_lang, sym_impls) = match symbols.get(i) {
            Some(s) if s.kind == KIND_EXTENSION && !s.implements.is_empty() => (
                true,
                s.name.clone(),
                s.language.clone(),
                s.implements.clone(),
            ),
            _ => (false, String::new(), String::new(), Vec::new()),
        };
        if !is_ext {
            continue;
        }
        let mut matched_base = false;
        if let Some(cands) = by_name.get(&sym_name.to_lowercase()) {
            for &cand_idx in cands {
                if let Some(cand) = symbols.get_mut(cand_idx)
                    && cand.language == sym_lang
                    && matches!(
                        cand.kind.as_str(),
                        KIND_CLASS | KIND_STRUCT | KIND_ENUM | KIND_ACTOR
                    )
                {
                    for proto in &sym_impls {
                        push_unique_str(&mut cand.implements, proto);
                    }
                    matched_base = true;
                }
            }
        }
        if !matched_base {
            for proto in &sym_impls {
                push_unique_usize(implementers.entry(proto.to_lowercase()).or_default(), i);
            }
        }
    }

    // Populate nominal implementers lookup map from non-Go non-extension symbols.
    for (i, sym) in symbols.iter_mut().enumerate() {
        if sym.implements.len() > 1 {
            sym.implements.sort();
        }
        if sym.kind == KIND_EXTENSION || sym.language == LANG_GO {
            continue;
        }
        for target in &sym.implements {
            push_unique_usize(implementers.entry(target.to_lowercase()).or_default(), i);
        }
    }

    Index {
        commit: commit.to_string(),
        dirty_files,
        files,
        symbols,
        by_name,
        by_container,
        by_file,
        implementers,
        implementers_by_sym,
        refs_by_symbol,
        search_index: OnceLock::new(),
    }
}

fn is_go_exported_name(name: &str) -> bool {
    name.chars().next().is_some_and(char::is_uppercase)
}

fn push_unique_str(vec: &mut Vec<String>, val: &str) {
    if !vec.iter().any(|existing| existing == val) {
        vec.push(val.to_string());
    }
}

fn push_unique_usize(vec: &mut Vec<usize>, val: usize) {
    if !vec.contains(&val) {
        vec.push(val);
    }
}

pub(crate) fn clamp_limit(val: usize, def: usize, max: usize) -> usize {
    if val == 0 { def } else { val.min(max) }
}

pub(crate) fn normalize_path_prefix(prefix: &str) -> String {
    let trimmed = prefix.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    normalize_rel_path(trimmed)
        .trim_start_matches('/')
        .to_string()
}

pub(crate) fn has_path_prefix(file_path: &str, prefix: &str) -> bool {
    file_path == prefix || file_path.starts_with(prefix)
}

pub(crate) fn posix_dir(p: &str) -> &str {
    match p.rfind('/') {
        Some(0) => "/",
        Some(i) => &p[..i],
        None => ".",
    }
}

pub(crate) fn posix_base(p: &str) -> &str {
    let trimmed = p.trim_end_matches('/');
    match trimmed.rfind('/') {
        Some(i) => &trimmed[i + 1..],
        None => trimmed,
    }
}

fn path_hint_rank(file_path: &str, hint: &str) -> usize {
    if hint.is_empty() || file_path == hint {
        return 0;
    }
    if posix_dir(file_path) == posix_dir(hint) {
        return 1;
    }
    let dir = posix_dir(file_path);
    if file_path.starts_with(hint)
        || (dir != "." && hint.starts_with(dir) && hint.as_bytes().get(dir.len()) == Some(&b'/'))
    {
        return 2;
    }
    3
}

fn is_container_kind(kind: &str) -> bool {
    matches!(
        kind,
        KIND_STRUCT
            | KIND_INTERFACE
            | KIND_CLASS
            | KIND_ENUM
            | KIND_ACTOR
            | KIND_PROTOCOL
            | KIND_EXTENSION
            | KIND_TYPE
    )
}

fn ref_kind_rank(kind: &str) -> usize {
    match kind {
        REF_KIND_CALL => 0,
        REF_KIND_CONFORMANCE => 1,
        _ => 2,
    }
}

fn enclosing_kind_priority(kind: &str) -> usize {
    match kind {
        KIND_METHOD | KIND_FUNC => 2,
        KIND_STRUCT | KIND_INTERFACE | KIND_CLASS | KIND_ENUM | KIND_ACTOR | KIND_PROTOCOL
        | KIND_EXTENSION | KIND_TYPE => 1,
        _ => 0,
    }
}

fn match_symbol_query(sym: &Symbol, query: &str, query_lower: &str) -> Option<usize> {
    let name = sym.name.as_str();
    let name_lower = name.to_lowercase();
    let (qualified, qualified_lower) = if sym.container.is_empty() {
        (name.to_string(), name_lower.clone())
    } else {
        let q = format!("{}.{name}", sym.container);
        let ql = q.to_lowercase();
        (q, ql)
    };

    if name == query || qualified == query {
        return Some(0);
    }
    if name_lower == query_lower || qualified_lower == query_lower {
        return Some(1);
    }
    if name.starts_with(query) || qualified.starts_with(query) {
        return Some(2);
    }
    if name_lower.starts_with(query_lower) || qualified_lower.starts_with(query_lower) {
        return Some(3);
    }
    if match_camel_or_boundary(name, query_lower) {
        return Some(4);
    }
    if name_lower.contains(query_lower) {
        return Some(5);
    }
    if !sym.container.is_empty() && qualified_lower.contains(query_lower) {
        return Some(6);
    }
    None
}

fn match_camel_or_boundary(name: &str, query_lower: &str) -> bool {
    let q_chars: Vec<char> = query_lower.chars().collect();
    if q_chars.len() < 2 {
        return false;
    }
    let mut initials: Vec<char> = Vec::new();
    let mut prev = '\0';
    for (i, r) in name.chars().enumerate() {
        if i == 0 || prev == '_' || (r.is_uppercase() && !prev.is_uppercase()) {
            initials.extend(r.to_lowercase());
        }
        prev = r;
    }
    if initials.len() < q_chars.len() {
        return false;
    }
    let mut qi = 0;
    for r in initials {
        if r == q_chars[qi] {
            qi += 1;
            if qi == q_chars.len() {
                return true;
            }
        }
    }
    false
}

// ---------------------------------------------------------------------------
// Hybrid BM25 + Local Code Concept Embedder (Go `server/internal/codegraph/search.go`)

struct Bm25Doc {
    sym_idx: usize,
    category: &'static str,
    doc_len: f64,
    tf: HashMap<String, f64>,
    embed_txt: String,
    embed_vec: OnceLock<[f32; LOCAL_CODE_EMBED_DIM]>,
}

struct LexicalSearchIndex {
    docs: Vec<Bm25Doc>,
    df: HashMap<String, usize>,
    avg_len: f64,
    postings: HashMap<String, Vec<usize>>,
}

fn build_lexical_search_index(symbols: &[Symbol]) -> LexicalSearchIndex {
    let mut docs = Vec::with_capacity(symbols.len());
    let mut df: HashMap<String, usize> = HashMap::with_capacity(symbols.len() * 2);
    let mut postings: HashMap<String, Vec<usize>> = HashMap::with_capacity(symbols.len() * 2);
    let mut total_len = 0.0;

    for (sym_idx, sym) in symbols.iter().enumerate() {
        if sym.kind == KIND_PACKAGE || sym.name.trim().is_empty() {
            continue;
        }
        let mut tf: HashMap<String, f64> = HashMap::with_capacity(16);
        let mut add_weighted = |text: &str, weight: f64| {
            for tok in tokenize_code_text(text) {
                *tf.entry(tok).or_insert(0.0) += weight;
            }
        };
        add_weighted(&sym.name, 3.0);
        if !sym.container.is_empty() {
            add_weighted(&sym.container, 2.5);
        }
        if !sym.doc.is_empty() {
            add_weighted(&sym.doc, 2.0);
        }
        add_weighted(&sym.file, 1.5);
        if !sym.signature.is_empty() {
            add_weighted(&sym.signature, 1.0);
        }
        for imp in &sym.implements {
            add_weighted(imp, 1.2);
        }
        for m in &sym.methods {
            add_weighted(m, 1.0);
        }
        if tf.is_empty() {
            continue;
        }
        let doc_idx = docs.len();
        let mut doc_len = 0.0;
        for (term, &w) in &tf {
            doc_len += w;
            *df.entry(term.clone()).or_insert(0) += 1;
            postings.entry(term.clone()).or_default().push(doc_idx);
        }
        total_len += doc_len;
        docs.push(Bm25Doc {
            sym_idx,
            category: classify_file(&sym.file),
            doc_len,
            tf,
            embed_txt: symbol_embed_text(sym),
            embed_vec: OnceLock::new(),
        });
    }

    let avg_len = if docs.is_empty() || total_len <= 0.0 {
        1.0
    } else {
        total_len / docs.len() as f64
    };

    LexicalSearchIndex {
        docs,
        df,
        avg_len,
        postings,
    }
}

fn symbol_embed_text(sym: &Symbol) -> String {
    let mut b = String::new();
    let qual = if sym.container.is_empty() {
        sym.name.clone()
    } else {
        format!("{}.{}", sym.container, sym.name)
    };
    b.push_str(&qual);
    let words = split_identifier_words(&qual);
    if !words.is_empty() {
        b.push_str(" (");
        b.push_str(&words.join(" "));
        b.push(')');
    }
    b.push(' ');
    b.push_str(&sym.kind);
    if !sym.file.is_empty() {
        b.push_str(" in ");
        b.push_str(&sym.file);
    }
    if !sym.doc.is_empty() {
        b.push('\n');
        b.push_str(&sym.doc);
    }
    if !sym.signature.is_empty() {
        b.push('\n');
        b.push_str(&sym.signature);
    }
    if !sym.implements.is_empty() {
        b.push_str("\nimplements ");
        b.push_str(&sym.implements.join(", "));
    }
    b
}

fn rank_semantic_docs_local(
    symbols: &[Symbol],
    li: &LexicalSearchIndex,
    eligible_indices: &[usize],
    lex_ranked: &[(usize, f64)],
    query: &str,
) -> Vec<(usize, f64)> {
    let candidates: Vec<usize> = if eligible_indices.len() > MAX_SEMANTIC_SYMBOLS {
        select_semantic_candidates(
            symbols,
            li,
            eligible_indices,
            lex_ranked,
            MAX_SEMANTIC_SYMBOLS,
        )
    } else {
        eligible_indices.to_vec()
    };

    let q_vec = embed_local_code(query);
    let mut scored: Vec<(usize, f64)> = Vec::new();
    for doc_idx in candidates {
        let Some(d) = li.docs.get(doc_idx) else {
            continue;
        };
        let d_vec = d.embed_vec.get_or_init(|| embed_local_code(&d.embed_txt));
        let sim: f64 = q_vec
            .iter()
            .zip(d_vec.iter())
            .map(|(&a, &b)| f64::from(a * b))
            .sum();
        if sim >= MIN_CODE_SEMANTIC_SIM {
            scored.push((doc_idx, sim));
        }
    }
    scored.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    scored.truncate(SEARCH_CANDIDATE_POOL);
    scored
}

fn select_semantic_candidates(
    symbols: &[Symbol],
    li: &LexicalSearchIndex,
    eligible_indices: &[usize],
    lex_ranked: &[(usize, f64)],
    cap_limit: usize,
) -> Vec<usize> {
    let mut selected = Vec::with_capacity(cap_limit);
    let mut seen: HashSet<usize> = HashSet::with_capacity(cap_limit);
    for &(doc_idx, _) in lex_ranked {
        if seen.insert(doc_idx) {
            selected.push(doc_idx);
        }
    }
    let mut remaining: Vec<usize> = eligible_indices
        .iter()
        .copied()
        .filter(|id| !seen.contains(id))
        .collect();
    remaining.sort_by(|&a, &b| {
        let (da, db) = (&li.docs[a], &li.docs[b]);
        file_category_rank(da.category)
            .cmp(&file_category_rank(db.category))
            .then_with(|| {
                let sa = symbols.get(da.sym_idx);
                let sb = symbols.get(db.sym_idx);
                let pa = sa.map(|s| enclosing_kind_priority(&s.kind)).unwrap_or(0);
                let pb = sb.map(|s| enclosing_kind_priority(&s.kind)).unwrap_or(0);
                pb.cmp(&pa).then_with(|| {
                    let ea = sa.is_some_and(|s| s.exported);
                    let eb = sb.is_some_and(|s| s.exported);
                    eb.cmp(&ea)
                })
            })
            .then_with(|| a.cmp(&b))
    });
    let need = cap_limit.saturating_sub(selected.len());
    selected.extend(remaining.into_iter().take(need));
    selected
}

fn file_category_rank(cat: &str) -> usize {
    match cat {
        FILE_CATEGORY_CODE => 0,
        FILE_CATEGORY_CONFIG => 1,
        FILE_CATEGORY_DOC => 2,
        FILE_CATEGORY_TEST => 3,
        FILE_CATEGORY_GENERATED => 4,
        _ => 5,
    }
}

fn search_category_multiplier(cat: &str) -> f64 {
    match cat {
        FILE_CATEGORY_CODE => 1.0,
        FILE_CATEGORY_CONFIG => 0.95,
        FILE_CATEGORY_DOC => 0.92,
        FILE_CATEGORY_TEST => 0.78,
        FILE_CATEGORY_GENERATED => 0.60,
        _ => 0.90,
    }
}

fn search_kind_multiplier(kind: &str) -> f64 {
    match kind {
        KIND_FUNC | KIND_METHOD | KIND_STRUCT | KIND_INTERFACE | KIND_CLASS | KIND_PROTOCOL
        | KIND_ENUM | KIND_ACTOR | KIND_EXTENSION => 1.0,
        KIND_TYPE => 0.95,
        _ => 0.85,
    }
}

fn embed_local_code(text: &str) -> [f32; LOCAL_CODE_EMBED_DIM] {
    let mut vec = [0.0f32; LOCAL_CODE_EMBED_DIM];
    let (tokens, head_end) = match text.find('\n') {
        Some(nl) if nl > 0 => {
            let mut head = tokenize_code_text(&text[..nl]);
            let head_end = head.len();
            head.extend(tokenize_code_text(&text[nl + 1..]));
            (head, head_end)
        }
        _ => (tokenize_code_text(text), 0),
    };
    if tokens.is_empty() {
        return vec;
    }
    let concepts = code_concept_index();
    let mut ngram_buf = [0u8; 128];

    for (idx, stem) in tokens.iter().enumerate() {
        let weight: f32 = if idx < head_end { 1.4 } else { 1.0 };
        let stem_bytes = stem.as_bytes();
        add_sketch_feature_parts(&mut vec, &[b"w:", stem_bytes], weight);
        if let Some(cs) = concepts.get(stem.as_str()) {
            for &c in cs {
                add_sketch_feature_parts(&mut vec, &[b"c:", c.as_bytes()], weight * 1.2);
            }
        }
        if stem.len() >= 4 && stem.is_ascii() {
            let padded_len = stem_bytes.len() + 2;
            let mut overflow_buf: Vec<u8>;
            let bytes: &[u8] = if padded_len <= ngram_buf.len() {
                ngram_buf[0] = b'^';
                ngram_buf[1..1 + stem_bytes.len()].copy_from_slice(stem_bytes);
                ngram_buf[1 + stem_bytes.len()] = b'$';
                &ngram_buf[..padded_len]
            } else {
                overflow_buf = Vec::with_capacity(padded_len);
                overflow_buf.push(b'^');
                overflow_buf.extend_from_slice(stem_bytes);
                overflow_buf.push(b'$');
                &overflow_buf
            };
            for i in 0..=bytes.len().saturating_sub(3) {
                add_sketch_feature_parts(&mut vec, &[b"g3:", &bytes[i..i + 3]], weight * 0.20);
            }
            for i in 0..=bytes.len().saturating_sub(4) {
                add_sketch_feature_parts(&mut vec, &[b"g4:", &bytes[i..i + 4]], weight * 0.16);
            }
        }
        if let Some(next) = tokens.get(idx + 1) {
            add_sketch_feature_parts(
                &mut vec,
                &[b"bi:", stem_bytes, b"_", next.as_bytes()],
                weight * 0.55,
            );
        }
    }
    normalize_vec(&mut vec);
    vec
}

fn add_sketch_feature_parts(vec: &mut [f32; LOCAL_CODE_EMBED_DIM], parts: &[&[u8]], weight: f32) {
    let h1 = fnv64a_parts(0xcbf2_9ce4_8422_2325, parts);
    let h2 = fnv64a_parts(fnv64a_step(0xcbf2_9ce4_8422_2325, b"s:"), parts);

    let idx1 = (h1 as usize) % LOCAL_CODE_EMBED_DIM;
    let sign1 = if (h1 >> 63) & 1 == 1 { -1.0 } else { 1.0 };
    vec[idx1] += sign1 * weight;

    let idx2 = (h2 as usize) % LOCAL_CODE_EMBED_DIM;
    let sign2 = if (h2 >> 63) & 1 == 1 { -1.0 } else { 1.0 };
    vec[idx2] += sign2 * weight * 0.5;
}

fn fnv64a_step(mut hash: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn fnv64a_parts(mut hash: u64, parts: &[&[u8]]) -> u64 {
    for part in parts {
        hash = fnv64a_step(hash, part);
    }
    hash
}

fn normalize_vec(vec: &mut [f32; LOCAL_CODE_EMBED_DIM]) {
    let sum: f64 = vec.iter().map(|&x| f64::from(x) * f64::from(x)).sum();
    if sum <= 0.0 {
        return;
    }
    let inv = (1.0 / sum.sqrt()) as f32;
    for x in vec.iter_mut() {
        *x *= inv;
    }
}

fn code_concept_index() -> &'static HashMap<String, Vec<&'static str>> {
    static INDEX: OnceLock<HashMap<String, Vec<&'static str>>> = OnceLock::new();
    INDEX.get_or_init(|| {
        const GROUPS: &[(&str, &[&str])] = &[
            (
                "auth",
                &[
                    "auth",
                    "authenticate",
                    "login",
                    "logout",
                    "signin",
                    "signout",
                    "oauth",
                    "token",
                    "bearer",
                    "credential",
                    "password",
                    "passkey",
                    "session",
                    "jwt",
                    "cookie",
                    "revoke",
                    "keychain",
                    "verify",
                ],
            ),
            (
                "security",
                &[
                    "secure",
                    "encrypt",
                    "decrypt",
                    "privacy",
                    "secret",
                    "vault",
                    "cipher",
                    "tls",
                    "cert",
                    "sandbox",
                    "permission",
                    "policy",
                    "scope",
                    "acl",
                    "audit",
                    "redact",
                    "ssrf",
                    "sanitize",
                ],
            ),
            (
                "database",
                &[
                    "database",
                    "db",
                    "postgres",
                    "postgresql",
                    "sqlite",
                    "sql",
                    "schema",
                    "migrate",
                    "migration",
                    "query",
                    "index",
                    "table",
                    "column",
                    "transaction",
                    "tx",
                    "pool",
                    "pgx",
                    "wal",
                ],
            ),
            (
                "cache",
                &[
                    "cache",
                    "lru",
                    "ttl",
                    "evict",
                    "memoize",
                    "warm",
                    "stale",
                    "invalidate",
                    "overlay",
                    "snapshot",
                ],
            ),
            (
                "concurrency",
                &[
                    "lock",
                    "mutex",
                    "rwmutex",
                    "atomic",
                    "channel",
                    "chan",
                    "goroutine",
                    "worker",
                    "queue",
                    "sem",
                    "semaphore",
                    "waitgroup",
                    "concurrent",
                    "parallel",
                    "race",
                    "sync",
                    "batch",
                ],
            ),
            (
                "resilience",
                &[
                    "retry",
                    "backoff",
                    "timeout",
                    "deadline",
                    "cancel",
                    "shutdown",
                    "drain",
                    "graceful",
                    "ratelimit",
                    "throttle",
                    "circuit",
                    "fallback",
                    "recover",
                    "hold",
                ],
            ),
            (
                "git",
                &[
                    "git",
                    "github",
                    "branch",
                    "commit",
                    "diff",
                    "patch",
                    "pr",
                    "pull",
                    "merge",
                    "rebase",
                    "conflict",
                    "worktree",
                    "checkout",
                    "clone",
                    "push",
                    "synthesize",
                ],
            ),
            (
                "http",
                &[
                    "http",
                    "https",
                    "handler",
                    "route",
                    "router",
                    "mux",
                    "middleware",
                    "request",
                    "response",
                    "header",
                    "status",
                    "endpoint",
                    "rest",
                    "api",
                    "cors",
                    "proxy",
                    "client",
                ],
            ),
            (
                "streaming",
                &[
                    "stream",
                    "sse",
                    "websocket",
                    "realtime",
                    "delta",
                    "events",
                    "notify",
                    "listen",
                    "pubsub",
                    "broadcast",
                    "live",
                    "chunk",
                    "flush",
                ],
            ),
            (
                "search",
                &[
                    "search",
                    "find",
                    "lookup",
                    "grep",
                    "ripgrep",
                    "regex",
                    "match",
                    "semantic",
                    "vector",
                    "embed",
                    "embedding",
                    "rrf",
                    "bm25",
                    "rank",
                    "lexical",
                    "symbol",
                    "caller",
                    "ast",
                ],
            ),
            (
                "ui",
                &[
                    "view",
                    "screen",
                    "window",
                    "pane",
                    "split",
                    "tab",
                    "sidebar",
                    "inspector",
                    "popover",
                    "modal",
                    "sheet",
                    "toolbar",
                    "button",
                    "theme",
                    "color",
                    "layout",
                    "scroll",
                    "render",
                    "animation",
                ],
            ),
            (
                "browser",
                &[
                    "browser",
                    "webview",
                    "wkwebview",
                    "copilot",
                    "dom",
                    "shadow",
                    "click",
                    "type",
                    "navigate",
                    "captcha",
                    "screenshot",
                    "overlay",
                    "tab",
                    "safari",
                ],
            ),
            (
                "vm",
                &[
                    "microvm",
                    "vm",
                    "vz",
                    "vsock",
                    "guest",
                    "agent",
                    "cgroup",
                    "container",
                    "docker",
                    "sandbox",
                    "exec",
                    "runner",
                    "harness",
                ],
            ),
            (
                "storage",
                &[
                    "blob",
                    "file",
                    "disk",
                    "upload",
                    "download",
                    "attachment",
                    "export",
                    "import",
                    "archive",
                    "backup",
                    "gzip",
                    "tar",
                    "zip",
                ],
            ),
            (
                "retention",
                &[
                    "fsrs",
                    "flashcard",
                    "card",
                    "review",
                    "retention",
                    "spaced",
                    "repetition",
                    "interval",
                    "stability",
                    "difficulty",
                    "highlight",
                    "annotation",
                    "bookmark",
                    "reader",
                    "transcript",
                ],
            ),
            (
                "knowledge",
                &[
                    "wiki",
                    "page",
                    "note",
                    "base",
                    "frontmatter",
                    "property",
                    "backlink",
                    "graph",
                    "markdown",
                    "canvas",
                    "vault",
                    "obsidian",
                    "capture",
                    "inbox",
                ],
            ),
            (
                "mail",
                &[
                    "mail", "email", "imap", "carddav", "mailbox", "rule", "triage", "butler",
                    "sender", "subject", "contact", "move", "undo",
                ],
            ),
        ];
        let mut idx: HashMap<String, Vec<&'static str>> = HashMap::with_capacity(256);
        for &(concept, words) in GROUPS {
            for &raw in words {
                let lower = raw.to_lowercase();
                let stem = stem_code_token(&lower);
                for key in [lower, stem] {
                    if key.is_empty() {
                        continue;
                    }
                    let entry = idx.entry(key).or_default();
                    if !entry.contains(&concept) {
                        entry.push(concept);
                    }
                }
            }
        }
        idx
    })
}

fn is_stopword(w: &str) -> bool {
    matches!(
        w,
        "the"
            | "and"
            | "for"
            | "that"
            | "this"
            | "with"
            | "from"
            | "are"
            | "was"
            | "were"
            | "will"
            | "into"
            | "when"
            | "where"
            | "what"
            | "which"
            | "how"
            | "does"
            | "not"
            | "but"
            | "can"
            | "all"
            | "any"
            | "our"
            | "your"
            | "its"
            | "func"
            | "return"
            | "var"
            | "const"
            | "let"
            | "err"
            | "error"
            | "ctx"
            | "context"
            | "string"
            | "bool"
            | "int"
            | "int64"
            | "nil"
            | "true"
            | "false"
    )
}

fn split_identifier_words(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut cur = String::new();
    let flush = |cur: &mut String, out: &mut Vec<String>| {
        if !cur.is_empty() {
            out.push(cur.to_lowercase());
            cur.clear();
        }
    };
    for (i, &r) in chars.iter().enumerate() {
        if !r.is_alphabetic() && !r.is_numeric() {
            flush(&mut cur, &mut out);
            continue;
        }
        if !cur.is_empty() {
            let prev = chars[i - 1];
            let next_is_lower = chars.get(i + 1).is_some_and(|c| c.is_lowercase());
            if (prev.is_lowercase() && r.is_uppercase())
                || (prev.is_uppercase() && r.is_uppercase() && next_is_lower)
                || (prev.is_numeric() != r.is_numeric())
            {
                flush(&mut cur, &mut out);
            }
        }
        cur.push(r);
    }
    flush(&mut cur, &mut out);
    out
}

fn tokenize_code_text(text: &str) -> Vec<String> {
    let raw = split_identifier_words(text);
    let mut out = Vec::with_capacity(raw.len());
    for w in raw {
        if w.len() <= 1 || is_stopword(&w) {
            continue;
        }
        out.push(stem_code_token(&w));
    }
    out
}

fn stem_code_token(w: &str) -> String {
    if w.len() <= 3 {
        return w.to_string();
    }
    if w.ends_with("ations") && w.len() > 8 {
        return w[..w.len() - 6].to_string();
    }
    if w.ends_with("ation") && w.len() > 7 {
        return w[..w.len() - 5].to_string();
    }
    if w.ends_with("ing") && w.len() > 5 {
        return w[..w.len() - 3].to_string();
    }
    if w.ends_with("ies") && w.len() > 4 {
        return format!("{}y", &w[..w.len() - 3]);
    }
    if w.ends_with("ed") && w.len() > 4 {
        return w[..w.len() - 2].to_string();
    }
    if w.ends_with("es") && w.len() > 4 {
        return w[..w.len() - 2].to_string();
    }
    if w.ends_with('s') && !w.ends_with("ss") && w.len() > 3 {
        return w[..w.len() - 1].to_string();
    }
    w.to_string()
}

fn unique_strings(input: Vec<String>) -> Vec<String> {
    if input.len() <= 1 {
        return input;
    }
    let mut seen: HashSet<String> = HashSet::with_capacity(input.len());
    let mut out = Vec::with_capacity(input.len());
    for s in input {
        if seen.insert(s.clone()) {
            out.push(s);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reference_fnv64a(bytes: &[u8]) -> u64 {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for &b in bytes {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        hash
    }

    fn reference_embed_local_code(text: &str) -> [f32; LOCAL_CODE_EMBED_DIM] {
        let mut vec = [0.0f32; LOCAL_CODE_EMBED_DIM];
        let tokens = tokenize_code_text(text);
        if tokens.is_empty() {
            return vec;
        }
        let head_end = match text.find('\n') {
            Some(nl) if nl > 0 => tokenize_code_text(&text[..nl]).len(),
            _ => 0,
        };
        let concepts = code_concept_index();
        let mut add = |key: &str, weight: f32| {
            let h1 = reference_fnv64a(key.as_bytes());
            let h2 = reference_fnv64a(format!("s:{key}").as_bytes());
            let idx1 = (h1 as usize) % LOCAL_CODE_EMBED_DIM;
            let sign1 = if (h1 >> 63) & 1 == 1 { -1.0 } else { 1.0 };
            vec[idx1] += sign1 * weight;
            let idx2 = (h2 as usize) % LOCAL_CODE_EMBED_DIM;
            let sign2 = if (h2 >> 63) & 1 == 1 { -1.0 } else { 1.0 };
            vec[idx2] += sign2 * weight * 0.5;
        };
        for (idx, stem) in tokens.iter().enumerate() {
            let weight: f32 = if idx < head_end { 1.4 } else { 1.0 };
            add(&format!("w:{stem}"), weight);
            if let Some(cs) = concepts.get(stem.as_str()) {
                for &c in cs {
                    add(&format!("c:{c}"), weight * 1.2);
                }
            }
            if stem.len() >= 4 {
                let padded = format!("^{stem}$");
                if padded.is_ascii() {
                    let bytes = padded.as_bytes();
                    for i in 0..=bytes.len().saturating_sub(3) {
                        add(
                            &format!("g3:{}", std::str::from_utf8(&bytes[i..i + 3]).unwrap()),
                            weight * 0.20,
                        );
                    }
                    for i in 0..=bytes.len().saturating_sub(4) {
                        add(
                            &format!("g4:{}", std::str::from_utf8(&bytes[i..i + 4]).unwrap()),
                            weight * 0.16,
                        );
                    }
                }
            }
            if let Some(next) = tokens.get(idx + 1) {
                add(&format!("bi:{stem}_{next}"), weight * 0.55);
            }
        }
        normalize_vec(&mut vec);
        vec
    }

    #[test]
    fn embed_local_code_zero_alloc_matches_reference_bit_for_bit() {
        let samples = [
            "AuthService.RevokeSessionToken (auth service revoke session token) method in auth/session.rs\nRevokes active bearer cookies and OAuth tokens",
            "single line query without newline",
            "supercalifragilisticexpialidocious_identifier_longer_than_128_bytes_abcdefghijklmnopqrstuvwxyz_0123456789_abcdefghijklmnopqrstuvwxyz_extra_tail",
            "",
        ];
        for sample in samples {
            let got = embed_local_code(sample);
            let want = reference_embed_local_code(sample);
            assert_eq!(got, want, "mismatch for sample: {sample:?}");
        }
    }

    #[test]
    fn query_search_caches_per_doc_embeddings_across_queries() {
        let files = vec![
            FileEntry {
                path: "src/auth.rs".to_string(),
                content: b"pub fn revoke_browser_cookie(id: &str) {}\npub fn refresh_token() {}\n"
                    .to_vec(),
            },
            FileEntry {
                path: "src/db.rs".to_string(),
                content: b"pub fn run_migration() {}\n".to_vec(),
            },
        ];
        let idx = Index::build_from_files("deadbeef", &files);
        let q = SearchQuery {
            query: "revoke cookie".to_string(),
            kind: String::new(),
            path_prefix: String::new(),
            include_tests: Some(true),
            limit: 10,
        };
        let r1 = idx.query_search_sync(&q);
        let r2 = idx.query_search_sync(&q);
        assert_eq!(r1.results.len(), r2.results.len());
        assert!(!r1.results.is_empty());
        assert_eq!(r1.results[0].symbol.name, "revoke_browser_cookie");
        let li = idx.search_index.get().expect("search index initialized");
        assert!(
            li.docs.iter().all(|d| d.embed_vec.get().is_some()),
            "expected all candidate doc embeddings to be cached after first search"
        );
    }

    #[test]
    fn code_graph_index_trait_exposes_supported_file_and_affected_tests() {
        let files = vec![
            FileEntry {
                path: "Sources/Foo.swift".to_string(),
                content: b"public func computeScore() -> Int { return 1 }\n".to_vec(),
            },
            FileEntry {
                path: "Tests/BarTests.swift".to_string(),
                content: b"func testScore() { _ = computeScore() }\n".to_vec(),
            },
        ];
        let idx: Arc<dyn CodeGraphIndex> = Arc::new(Index::build_from_files("deadbeef", &files));
        assert!(idx.supported_file("Sources/Foo.swift"));
        assert!(idx.supported_file("src/lib.rs"));
        assert!(!idx.supported_file("README.md"));
        assert!(!idx.supported_file("node_modules/pkg/index.js"));
        assert_eq!(
            idx.affected_tests(&["Sources/Foo.swift".to_string()], 3),
            vec!["Tests/BarTests.swift".to_string()]
        );
    }
}
