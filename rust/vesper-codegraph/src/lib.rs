//! Tree-sitter AST parser and ripgrep-backed grep engine for Vesper's
//! CodeGraph.
//!
//! Used both as a library by `vesper-runner` (in-process) and as a standalone
//! JSON-lines CLI sidecar (`vesper-codegraph`).

pub mod grep;
mod lang_go;
mod lang_kotlin;
mod lang_python;
mod lang_rust;
mod lang_swift;
mod lang_ts;
pub mod parser;
pub mod protocol;
mod util;

use rayon::prelude::*;

pub use grep::{GrepOptions, run_grep};
pub use parser::{SUPPORTED_LANGUAGES, parse_file};
pub use protocol::{
    FileInput, GrepResponse, ParseBatchResponse, ParsedFile, PingResponse, RawGrepHit, Reference,
    Request, Symbol,
};

pub const VERSION: &str = "vesper-codegraph/0.1";

/// Parses a batch of `(rel_path, content)` pairs using rayon parallelism for
/// batches of 16 or more files.
pub fn parse_batch<P: AsRef<str> + Sync, B: AsRef<[u8]> + Sync>(
    files: &[(P, B)],
) -> Vec<ParsedFile> {
    if files.len() >= 16 {
        files
            .par_iter()
            .map(|(path, bytes)| parse_file(path.as_ref(), bytes.as_ref()))
            .collect()
    } else {
        files
            .iter()
            .map(|(path, bytes)| parse_file(path.as_ref(), bytes.as_ref()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_go_swift_ts_kotlin_python_rust() {
        let go_pf = parse_file(
            "store/store.go",
            br#"package store
import "context"
// Storage persists records.
type Storage interface {
    Get(ctx context.Context, id string) error
}
type MemStore struct{}
func (m *MemStore) Get(ctx context.Context, id string) error { return nil }
"#,
        );
        assert_eq!(go_pf.package, "store");
        assert_eq!(go_pf.imports, vec!["context"]);
        let iface = go_pf.symbols.iter().find(|s| s.name == "Storage").unwrap();
        assert_eq!(iface.kind, "interface");
        assert_eq!(iface.methods, vec!["Get"]);
        assert!(iface.doc.contains("Storage persists records."));

        let swift_pf = parse_file(
            "macos/Sources/ChatStore.swift",
            br#"@testable import VesperCore
public import struct SwiftUI.View
protocol Persistable: Sendable {
    func save() throws
}
@MainActor
public final class ChatStore: ObservableObject {
    public init() { bootstrap() }
    public func send(_ text: String) { apiClient.post(text) }
}
extension ChatStore: Persistable {
    func save() throws {}
}
"#,
        );
        assert_eq!(swift_pf.imports, vec!["VesperCore", "SwiftUI"]);
        assert!(
            swift_pf
                .symbols
                .iter()
                .any(|s| s.name == "Persistable" && s.methods == vec!["save"])
        );
        assert!(
            swift_pf
                .symbols
                .iter()
                .any(|s| s.name == "send" && s.container == "ChatStore")
        );
        assert!(swift_pf.references.iter().any(|r| r.symbol == "post"
            && r.container == "apiClient"
            && r.caller == "ChatStore.send"));

        let ts_pf = parse_file(
            "web/src/client.ts",
            br#"import React from 'react';
export interface Transport { send(p: string): Promise<void>; }
export class HttpTransport implements Transport {
  async send(p: string) { await fetchWithRetry(p); }
}
export const fetchWithRetry = async (p: string) => performFetch(p);
"#,
        );
        assert_eq!(ts_pf.imports, vec!["react"]);
        assert!(
            ts_pf
                .symbols
                .iter()
                .any(|s| s.name == "Transport" && s.methods == vec!["send"])
        );
        assert!(
            ts_pf
                .symbols
                .iter()
                .any(|s| s.name == "fetchWithRetry" && s.kind == "func")
        );

        let kt_pf = parse_file(
            "shared/src/Sync.kt",
            br#"package com.vesper.sync
import kotlinx.coroutines.flow.Flow
interface SyncStore {
    fun pull(): List<String>
}
class LocalSyncStore : SyncStore {
    override fun pull(): List<String> = fetchRemote()
}
fun String.slugify(): String = lowercase()
"#,
        );
        assert_eq!(kt_pf.package, "com.vesper.sync");
        assert_eq!(kt_pf.imports, vec!["kotlinx.coroutines.flow.Flow"]);
        assert!(
            kt_pf.symbols.iter().any(|s| s.name == "SyncStore"
                && s.kind == "interface"
                && s.methods == vec!["pull"])
        );
        assert!(
            kt_pf
                .symbols
                .iter()
                .any(|s| s.name == "LocalSyncStore" && s.implements == vec!["SyncStore"])
        );
        assert!(
            kt_pf
                .symbols
                .iter()
                .any(|s| s.name == "slugify" && s.kind == "method" && s.container == "String")
        );
        assert!(
            kt_pf
                .references
                .iter()
                .any(|r| r.symbol == "fetchRemote" && r.caller == "LocalSyncStore.pull")
        );

        let py_pf = parse_file(
            "scripts/worker.py",
            br#"from pathlib import Path
MAX_RETRIES = 3
class BaseWorker:
    pass
class SyncWorker(BaseWorker):
    """Runs background sync."""
    def run(self):
        return self.client.fetch()
"#,
        );
        assert_eq!(py_pf.imports, vec!["pathlib"]);
        assert!(
            py_pf
                .symbols
                .iter()
                .any(|s| s.name == "MAX_RETRIES" && s.kind == "const")
        );
        let cls = py_pf
            .symbols
            .iter()
            .find(|s| s.name == "SyncWorker")
            .unwrap();
        assert_eq!(cls.implements, vec!["BaseWorker"]);
        assert!(cls.doc.contains("Runs background sync."));
        assert!(py_pf.references.iter().any(|r| r.symbol == "fetch"
            && r.container == "client"
            && r.caller == "SyncWorker.run"));

        let rs_pf = parse_file(
            "rust/src/store.rs",
            br#"use std::collections::HashMap;
/// Stores key-value entries.
pub trait Storage {
    fn get(&self, key: &str) -> Option<String>;
}
pub struct MemStore;
impl Storage for MemStore {
    fn get(&self, key: &str) -> Option<String> {
        self.lookup(key)
    }
}
"#,
        );
        assert_eq!(rs_pf.imports, vec!["std::collections::HashMap"]);
        assert!(
            rs_pf
                .symbols
                .iter()
                .any(|s| s.name == "Storage" && s.kind == "interface" && s.methods == vec!["get"])
        );
        assert!(rs_pf.symbols.iter().any(|s| s.name == "MemStore"
            && s.kind == "extension"
            && s.implements == vec!["Storage"]));
        assert!(
            rs_pf
                .references
                .iter()
                .any(|r| r.symbol == "lookup" && r.caller == "MemStore.get")
        );
    }

    #[test]
    fn malformed_sources_never_panic() {
        for (p, src) in [
            ("bad.go", "package broken\nfunc (x * struct { {{{{{"),
            (
                "bad.swift",
                "class Broken: {{{ /* unterminated\n\"unterminated",
            ),
            (
                "bad.ts",
                "export class Broken implements {{{ `unterminated\n/* unterminated",
            ),
            ("bad.kt", "class Broken : {{{ fun ("),
            ("bad.py", "def broken(:\n  class :::"),
            ("bad.rs", "pub fn broken<T: {{{ impl for"),
        ] {
            let pf = parse_file(p, src.as_bytes());
            assert_eq!(pf.path, p);
        }
    }

    #[test]
    fn parse_batch_handles_small_and_large_batches() {
        let small = vec![("a.rs", b"pub fn alpha() {}".as_slice())];
        let parsed_small = parse_batch(&small);
        assert_eq!(parsed_small.len(), 1);
        assert_eq!(parsed_small[0].symbols[0].name, "alpha");

        let large: Vec<(String, &'static [u8])> = (0..20)
            .map(|i| (format!("f{i}.rs"), b"pub fn beta() {}".as_slice()))
            .collect();
        let parsed_large = parse_batch(&large);
        assert_eq!(parsed_large.len(), 20);
        assert!(parsed_large.iter().all(|p| p.symbols[0].name == "beta"));
    }
}
