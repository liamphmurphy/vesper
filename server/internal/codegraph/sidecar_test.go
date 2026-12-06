package codegraph

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestSidecarPolyglotKotlinPythonRust(t *testing.T) {
	if ResolveSidecarBin() == "" {
		t.Skip("vesper-codegraph binary not built; skipping Rust sidecar polyglot test")
	}

	files := []FileEntry{
		{
			Path: "shared/src/Sync.kt",
			Content: []byte(`package com.vesper.sync
import kotlinx.coroutines.flow.Flow

/// Synchronizes remote entities.
interface SyncStore {
    fun pull(): List<String>
    fun push(items: List<String>)
}

class LocalSyncStore : SyncStore {
    override fun pull(): List<String> = fetchRemote()
    override fun push(items: List<String>) {}
}

fun String.slugify(): String = lowercase()
`),
		},
		{
			Path: "scripts/worker.py",
			Content: []byte(`from pathlib import Path

MAX_RETRIES = 3

class BaseWorker:
    pass

class SyncWorker(BaseWorker):
    """Runs background sync."""
    def run(self):
        return self.client.fetch_items()
`),
		},
		{
			Path: "rust/src/store.rs",
			Content: []byte(`use std::collections::HashMap;

/// Persists key-value records.
pub trait Storage {
    fn get(&self, key: &str) -> Option<String>;
    fn put(&mut self, key: String, val: String);
}

pub struct MemStore;

impl Storage for MemStore {
    fn get(&self, key: &str) -> Option<String> {
        self.lookup_entry(key)
    }
    fn put(&mut self, _key: String, _val: String) {}
}
`),
		},
	}

	idx := BuildFromFiles("poly-sha", files)
	if idx.FileCount() != 3 {
		t.Fatalf("FileCount = %d, want 3", idx.FileCount())
	}

	// Kotlin interface + implementer + extension method + caller.
	ktIface := idx.QueryDefinition(DefinitionQuery{Symbol: "SyncStore"})
	if len(ktIface.Definitions) != 1 || ktIface.Definitions[0].Kind != KindInterface {
		t.Fatalf("SyncStore defs = %+v", ktIface.Definitions)
	}
	if len(ktIface.Definitions[0].Implementers) != 1 || ktIface.Definitions[0].Implementers[0].Name != "LocalSyncStore" {
		t.Errorf("SyncStore implementers = %+v, want LocalSyncStore", ktIface.Definitions[0].Implementers)
	}
	slugDef := idx.QueryDefinition(DefinitionQuery{Symbol: "slugify"})
	if len(slugDef.Definitions) != 1 || slugDef.Definitions[0].Container != "String" {
		t.Errorf("slugify def = %+v, want container String", slugDef.Definitions)
	}
	ktCallers := idx.QueryCallers(CallersQuery{Symbol: "fetchRemote"})
	if ktCallers.Total != 1 || ktCallers.References[0].Caller != "LocalSyncStore.pull" {
		t.Errorf("fetchRemote callers = %+v", ktCallers.References)
	}

	// Python inheritance + docstring + const + method caller.
	pyBase := idx.QueryDefinition(DefinitionQuery{Symbol: "BaseWorker"})
	if len(pyBase.Definitions) != 1 || len(pyBase.Definitions[0].Implementers) != 1 || pyBase.Definitions[0].Implementers[0].Name != "SyncWorker" {
		t.Errorf("BaseWorker implementers = %+v, want SyncWorker", pyBase.Definitions)
	}
	pyWorker := idx.QueryDefinition(DefinitionQuery{Symbol: "SyncWorker"})
	if len(pyWorker.Definitions) != 1 || !strings.Contains(pyWorker.Definitions[0].Doc, "Runs background sync.") {
		t.Errorf("SyncWorker doc = %+v", pyWorker.Definitions)
	}
	pyConst := idx.QueryDefinition(DefinitionQuery{Symbol: "MAX_RETRIES"})
	if len(pyConst.Definitions) != 1 || pyConst.Definitions[0].Kind != KindConst {
		t.Errorf("MAX_RETRIES = %+v, want const", pyConst.Definitions)
	}
	pyCallers := idx.QueryCallers(CallersQuery{Symbol: "fetch_items"})
	if pyCallers.Total != 1 || pyCallers.References[0].Caller != "SyncWorker.run" {
		t.Errorf("fetch_items callers = %+v", pyCallers.References)
	}

	// Rust trait + impl Trait for Struct conformance propagation + caller.
	rsTrait := idx.QueryDefinition(DefinitionQuery{Symbol: "Storage"})
	if len(rsTrait.Definitions) != 1 || rsTrait.Definitions[0].Kind != KindInterface {
		t.Fatalf("Storage trait = %+v", rsTrait.Definitions)
	}
	if len(rsTrait.Definitions[0].Methods) != 2 || rsTrait.Definitions[0].Methods[0] != "get" {
		t.Errorf("Storage methods = %v", rsTrait.Definitions[0].Methods)
	}
	if len(rsTrait.Definitions[0].Implementers) != 1 || rsTrait.Definitions[0].Implementers[0].Name != "MemStore" {
		t.Errorf("Storage implementers = %+v, want MemStore", rsTrait.Definitions[0].Implementers)
	}
	rsCallers := idx.QueryCallers(CallersQuery{Symbol: "lookup_entry"})
	if rsCallers.Total != 1 || rsCallers.References[0].Caller != "MemStore.get" {
		t.Errorf("lookup_entry callers = %+v", rsCallers.References)
	}
}

func TestCodeGraphGoFallbackWhenSidecarDisabled(t *testing.T) {
	t.Setenv("VESPER_CODEGRAPH_BACKEND", "go")
	if got := ResolveSidecarBin(); got != "" {
		t.Fatalf("ResolveSidecarBin() = %q, want empty when VESPER_CODEGRAPH_BACKEND=go", got)
	}
	idx := BuildFromFiles("fallback-sha", []FileEntry{
		{Path: "pkg/a.go", Content: []byte("package pkg\nfunc Hello() {}\n")},
		{Path: "app/View.swift", Content: []byte("public struct AppView { public func render() {} }\n")},
		{Path: "web/app.ts", Content: []byte("export function boot() { return 1; }\n")},
	})
	for _, sym := range []string{"Hello", "AppView", "boot"} {
		res := idx.QueryDefinition(DefinitionQuery{Symbol: sym})
		if len(res.Definitions) != 1 {
			t.Errorf("fallback missing symbol %q: %+v", sym, res.Definitions)
		}
	}
}

func TestSidecarGrepMatchesAndIgnoresBuildDirs(t *testing.T) {
	if ResolveSidecarBin() == "" {
		t.Skip("vesper-codegraph binary not built; skipping sidecar grep test")
	}
	dir := t.TempDir()
	if err := os.MkdirAll(filepath.Join(dir, "src"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(filepath.Join(dir, "target"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "src", "main.rs"), []byte("pub fn target_needle() {}\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "target", "ignored.rs"), []byte("pub fn target_needle() {}\n"), 0o644); err != nil {
		t.Fatal(err)
	}

	hits, trunc, used, err := GrepDirSidecar(dir, GrepQuery{
		Pattern: "target_needle",
		Literal: true,
		Glob:    "*.rs",
	}, 100)
	if err != nil {
		t.Fatalf("GrepDirSidecar: %v", err)
	}
	if !used {
		t.Fatalf("expected sidecar grep to be used")
	}
	if trunc || len(hits) != 1 || hits[0].File != "src/main.rs" || hits[0].Line != 1 {
		t.Fatalf("hits = %+v trunc=%v", hits, trunc)
	}
}

func TestSupportedFilePolyglotExtensionsAndBuildDirs(t *testing.T) {
	for _, wantTrue := range []string{
		"shared/Sync.kt",
		"build.gradle.kts",
		"scripts/eval.py",
		"rust/src/main.rs",
	} {
		if !SupportedFile(wantTrue) {
			t.Errorf("SupportedFile(%q) = false, want true", wantTrue)
		}
	}
	for _, wantFalse := range []string{
		"rust/target/debug/out.rs",
		"scripts/__pycache__/mod.py",
		".venv/lib/a.py",
		".gradle/cache/a.kt",
	} {
		if SupportedFile(wantFalse) {
			t.Errorf("SupportedFile(%q) = true, want false", wantFalse)
		}
	}
}
