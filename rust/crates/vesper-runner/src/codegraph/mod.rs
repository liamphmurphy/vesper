//! Host-side CodeGraph index, analysis, native [`CodeGraphEngine`], and
//! [`Explorer`] backed in-process by `vesper-codegraph`.
//!
//! Port of `server/internal/codegraph/`.

pub mod analysis;
pub mod explorer;
pub mod index;

pub use analysis::{
    BlastImpactFile, BlastImpactSymbol, BlastRadiusRequest, BlastRadiusResult, DeadSymbol,
    DeadSymbolsRequest, DeadSymbolsResult, EDGE_KIND_IMPORT, EDGE_KIND_REFERENCE, PackageEdge,
    PackageGraphResult, PackageNode, RISK_CRITICAL, RISK_HIGH, RISK_LOW, RISK_MEDIUM, ROLE_HANDLER,
    ROLE_OTHER, ROLE_SERVICE, ROLE_TEST, ROLE_UI, SymbolCallerGroup, SymbolTreeResult,
};
pub use explorer::{
    AddRepoInput, Explorer, ExplorerBlastRadiusRequest, IndexCache, REPO_SOURCE_WATCHED,
    REPO_SOURCE_WORKSPACE, WatchedRepo, git_changed_files,
};
pub use index::{Index, NativeCodeGraphEngine, ParsedFile};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::codegraph_worker::{
        CallersQuery, CodeGraphEngine, DefinitionQuery, FileEntry, GrepQuery, SearchQuery,
        SymbolsQuery,
    };

    #[test]
    fn index_queries_packages_blast_dead_and_symbol_tree() {
        let files = vec![
            FileEntry {
                path: "pkg/store/store.go".into(),
                content: br#"package store
type Store interface {
    Get(id string) error
}
type MemStore struct{}
func (m *MemStore) Get(id string) error { return nil }
func UnusedExported() {}
"#
                .to_vec(),
            },
            FileEntry {
                path: "pkg/api/handler.go".into(),
                content: br#"package api
import "example.com/app/pkg/store"
func HandleGet(s store.Store) error {
    return s.Get("123")
}
"#
                .to_vec(),
            },
            FileEntry {
                path: "pkg/api/handler_test.go".into(),
                content: br#"package api
import "testing"
func TestHandleGet(t *testing.T) {
    _ = HandleGet(nil)
}
"#
                .to_vec(),
            },
        ];

        let idx = Index::build_from_files("abc123", &files);
        assert_eq!(idx.file_count(), 3);
        assert!(idx.symbol_count() >= 5);

        // Symbols query
        let syms = idx.query_symbols(&SymbolsQuery {
            query: "HandleGet".into(),
            ..Default::default()
        });
        assert!(syms.symbols.iter().any(|s| s.name == "HandleGet"));

        // Definition + Go structural implementer (`package store` also matches case-insensitively)
        let defs = idx.query_definition(&DefinitionQuery {
            symbol: "Store".into(),
            ..Default::default()
        });
        let iface = defs
            .definitions
            .iter()
            .find(|d| d.symbol.kind == "interface")
            .expect("Store interface definition");
        assert!(iface.implementers.iter().any(|s| s.name == "MemStore"));

        // Callers
        let callers = idx.query_callers(&CallersQuery {
            symbol: "Get".into(),
            ..Default::default()
        });
        assert!(
            callers
                .references
                .iter()
                .any(|r| r.file == "pkg/api/handler.go")
        );

        // Package graph
        let graph = idx.package_graph("");
        assert_eq!(graph.total_packages, 2);
        assert!(
            graph
                .edges
                .iter()
                .any(|e| e.from == "pkg/api" && e.to == "pkg/store")
        );

        // Blast radius
        let blast = idx.blast_radius(&BlastRadiusRequest {
            changed_files: vec!["pkg/store/store.go".into()],
            ..Default::default()
        });
        assert!(
            blast
                .affected_files
                .iter()
                .any(|f| f.path == "pkg/api/handler.go")
        );
        assert!(
            blast
                .affected_tests
                .contains(&"pkg/api/handler_test.go".to_string())
        );
        assert!(
            blast
                .suggested_test_commands
                .iter()
                .any(|c| c.contains("TestHandleGet"))
        );

        // Dead symbols
        let dead = idx.dead_symbols(&DeadSymbolsRequest::default());
        assert!(dead.symbols.iter().any(|d| d.symbol == "UnusedExported"));
        assert!(!dead.symbols.iter().any(|d| d.symbol == "HandleGet"));

        // Symbol tree
        let tree = idx.symbol_tree("HandleGet", "", "");
        assert_eq!(tree.definitions.len(), 1);
        assert!(tree.total_callers >= 1);
        assert_eq!(tree.caller_groups.len(), 1);

        // Hybrid search
        let search = idx.query_search_sync(&SearchQuery {
            query: "store handle get".into(),
            ..Default::default()
        });
        assert!(!search.results.is_empty());
    }

    #[test]
    fn native_engine_builds_and_greps_directory() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(
            dir.path().join("src/lib.rs"),
            "pub fn find_me_now() -> usize { 42 }\n",
        )
        .unwrap();

        let engine = NativeCodeGraphEngine::new();
        let idx = engine.build_from_files(
            "deadbeef",
            &[FileEntry {
                path: "src/lib.rs".into(),
                content: b"pub fn find_me_now() -> usize { 42 }\n".to_vec(),
            }],
        );
        let enc = idx.enclosing_symbol("src/lib.rs", 1).unwrap();
        assert_eq!(enc.name, "find_me_now");

        let (hits, truncated) = engine
            .grep_dir_sidecar(
                dir.path(),
                &GrepQuery {
                    pattern: "find_me_now".into(),
                    literal: true,
                    ..Default::default()
                },
                100,
            )
            .unwrap()
            .unwrap();
        assert!(!truncated);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].file, "src/lib.rs");
    }

    #[tokio::test]
    async fn explorer_queries_local_repo_without_db() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(
            dir.path().join("src/app.rs"),
            "pub fn greet() {}\npub fn unused_fn() {}\nfn caller() { greet(); }\n",
        )
        .unwrap();

        let explorer = Explorer::new(None, Some(dir.path().to_path_buf()));
        let ws = uuid::Uuid::nil();
        let user = uuid::Uuid::nil();

        let repos = explorer.list_repos(ws, user).await.unwrap();
        assert_eq!(repos.len(), 1);
        assert_eq!(repos[0].source, REPO_SOURCE_WORKSPACE);

        let (_, pkg) = explorer.packages(ws, user, "", "").await.unwrap();
        assert_eq!(pkg.total_packages, 1);

        let (_, syms) = explorer
            .symbols(
                ws,
                user,
                "",
                SymbolsQuery {
                    query: "greet".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(syms.symbols.iter().any(|s| s.name == "greet"));

        let (_, tree) = explorer
            .definition(ws, user, "", "greet", "", "")
            .await
            .unwrap();
        assert_eq!(tree.definitions.len(), 1);
        assert_eq!(tree.total_callers, 1);

        let (_, dead) = explorer
            .dead_symbols(ws, user, "", DeadSymbolsRequest::default())
            .await
            .unwrap();
        assert!(dead.symbols.iter().any(|d| d.symbol == "unused_fn"));

        let (_, blast) = explorer
            .blast_radius(
                ws,
                user,
                ExplorerBlastRadiusRequest {
                    symbol: "greet".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(blast.direct_callers.len(), 1);
    }
}
