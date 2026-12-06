package codegraph

import (
	"reflect"
	"testing"
)

func TestImportExtractionGoTSSwift(t *testing.T) {
	goPF := ParseFile("server/internal/app/app.go", []byte(`package app

import (
	"context"
	"fmt"
	store "github.com/liamphmurphy/vesper/server/internal/store"
	_ "github.com/liamphmurphy/vesper/server/internal/side"
)

func Run(ctx context.Context) { fmt.Println(ctx, store.ID) }
`))
	wantGo := []string{
		"context",
		"fmt",
		"github.com/liamphmurphy/vesper/server/internal/store",
		"github.com/liamphmurphy/vesper/server/internal/side",
	}
	if !reflect.DeepEqual(goPF.Imports, wantGo) {
		t.Fatalf("Go imports = %v, want %v", goPF.Imports, wantGo)
	}

	tsPF := ParseFile("web/src/pages/Home.tsx", []byte(`
// import { Fake } from './commented'
/*
import { AlsoFake } from './block-commented'
*/
import React from 'react';
import {
  Button,
  Card,
} from '../components/ui';
import './styles.css';
export { helper } from '../utils/helper';
const legacy = require('../legacy/mod');
const lazy = () => import('../lazy/chunk');
`))
	wantTS := []string{
		"react",
		"../components/ui",
		"./styles.css",
		"../utils/helper",
		"../legacy/mod",
		"../lazy/chunk",
	}
	if !reflect.DeepEqual(tsPF.Imports, wantTS) {
		t.Fatalf("TS imports = %v, want %v", tsPF.Imports, wantTS)
	}

	swiftPF := ParseFile("macos/Sources/Vesper/Native/Chat/ChatView.swift", []byte(`
// import IgnoredModule
import Foundation
@testable import VesperCore
public import struct SwiftUI.View
import Combine
`))
	wantSwift := []string{"Foundation", "VesperCore", "SwiftUI", "Combine"}
	if !reflect.DeepEqual(swiftPF.Imports, wantSwift) {
		t.Fatalf("Swift imports = %v, want %v", swiftPF.Imports, wantSwift)
	}
}

func TestPackageGraphAndTarjanCycles(t *testing.T) {
	files := []FileEntry{
		// Cycle in Go: pkgA -> pkgB -> pkgC -> pkgA, plus leaf pkgD (not in cycle)
		{
			Path: "server/internal/pkga/a.go",
			Content: []byte(`package pkga
import (
	"github.com/liamphmurphy/vesper/server/internal/pkgb"
	"github.com/liamphmurphy/vesper/server/internal/pkgd"
)
func Alpha() { pkgb.Beta(); pkgd.Delta() }
`),
		},
		{
			Path: "server/internal/pkgb/b.go",
			Content: []byte(`package pkgb
import "github.com/liamphmurphy/vesper/server/internal/pkgc"
func Beta() { pkgc.Gamma() }
`),
		},
		{
			Path: "server/internal/pkgc/c.go",
			Content: []byte(`package pkgc
import "github.com/liamphmurphy/vesper/server/internal/pkga"
func Gamma() { pkga.Alpha() }
`),
		},
		{
			Path: "server/internal/pkgd/d.go",
			Content: []byte(`package pkgd
func Delta() {}
`),
		},
		// TS relative import cycle: web/a -> web/b -> web/a
		{
			Path: "web/a/index.ts",
			Content: []byte(`import { fromB } from '../b/mod'
export function fromA() { return fromB() }
`),
		},
		{
			Path: "web/b/mod.ts",
			Content: []byte(`import { fromA } from '../a'
export function fromB() { return fromA() }
`),
		},
		// Swift module import + cross-package symbol reference
		{
			Path: "macos/Sources/CoreKit/Core.swift",
			Content: []byte(`public struct CoreEngine {
	public func bootEngine() {}
}
`),
		},
		{
			Path: "macos/Sources/FeatureUI/View.swift",
			Content: []byte(`import CoreKit
public struct MainView {
	public func render() { bootEngine() }
}
`),
		},
	}

	idx := BuildFromFiles("abc123", files)
	g := idx.PackageGraph("")

	if g.Commit != "abc123" {
		t.Fatalf("commit = %q, want abc123", g.Commit)
	}
	if g.TotalPackages != 8 {
		t.Fatalf("TotalPackages = %d, want 8", g.TotalPackages)
	}
	if g.CycleCount != 2 {
		t.Fatalf("CycleCount = %d, want 2 (cycles=%v)", g.CycleCount, g.Cycles)
	}

	wantCycles := [][]string{
		{"server/internal/pkga", "server/internal/pkgb", "server/internal/pkgc"},
		{"web/a", "web/b"},
	}
	if !reflect.DeepEqual(g.Cycles, wantCycles) {
		t.Fatalf("Cycles = %v, want %v", g.Cycles, wantCycles)
	}

	nodeByID := make(map[string]PackageNode, len(g.Nodes))
	for _, n := range g.Nodes {
		nodeByID[n.ID] = n
	}
	for _, id := range []string{"server/internal/pkga", "server/internal/pkgb", "server/internal/pkgc", "web/a", "web/b"} {
		if !nodeByID[id].InCycle {
			t.Errorf("expected node %q to have InCycle=true", id)
		}
	}
	for _, id := range []string{"server/internal/pkgd", "macos/Sources/CoreKit", "macos/Sources/FeatureUI"} {
		if nodeByID[id].InCycle {
			t.Errorf("expected node %q to have InCycle=false", id)
		}
	}
	if nodeByID["server/internal/pkgd"].InDegree != 1 || nodeByID["server/internal/pkgd"].OutDegree != 0 {
		t.Errorf("pkgd degrees = in:%d out:%d, want in:1 out:0", nodeByID["server/internal/pkgd"].InDegree, nodeByID["server/internal/pkgd"].OutDegree)
	}

	// Verify cycle edge marking and Swift import edge.
	foundSwiftEdge := false
	foundNonCycleEdge := false
	for _, e := range g.Edges {
		if e.From == "macos/Sources/FeatureUI" && e.To == "macos/Sources/CoreKit" {
			foundSwiftEdge = true
			if e.Kind != EdgeKindImport {
				t.Errorf("swift edge kind = %q, want import", e.Kind)
			}
			if e.InCycle {
				t.Errorf("swift edge should not be in cycle")
			}
		}
		if e.From == "server/internal/pkga" && e.To == "server/internal/pkgd" {
			foundNonCycleEdge = true
			if e.InCycle {
				t.Errorf("edge pkga -> pkgd should not be in cycle")
			}
		}
		if e.From == "server/internal/pkga" && e.To == "server/internal/pkgb" && !e.InCycle {
			t.Errorf("edge pkga -> pkgb should be marked InCycle=true")
		}
	}
	if !foundSwiftEdge {
		t.Errorf("missing Swift import edge FeatureUI -> CoreKit")
	}
	if !foundNonCycleEdge {
		t.Errorf("missing edge pkga -> pkgd")
	}

	// Verify pathPrefix scoping.
	sub := idx.PackageGraph("server/internal")
	if sub.TotalPackages != 4 || sub.CycleCount != 1 {
		t.Fatalf("scoped graph packages=%d cycles=%d, want 4 and 1", sub.TotalPackages, sub.CycleCount)
	}
}

func TestBlastRadiusMultiHopAndAffectedTests(t *testing.T) {
	files := []FileEntry{
		{
			Path: "server/internal/store/repo.go",
			Content: []byte(`package store
type Repo struct{}
func (r *Repo) SaveOrder(id string) error { return nil }
`),
		},
		{
			Path: "server/internal/orders/service.go",
			Content: []byte(`package orders
type OrderService struct{}
func (s *OrderService) CreateOrder(id string) error {
	return s.repo.SaveOrder(id)
}
`),
		},
		{
			Path: "server/internal/httpapi/orders_handler.go",
			Content: []byte(`package httpapi
func HandleCreateOrder() {
	svc.CreateOrder("42")
}
`),
		},
		{
			Path: "server/internal/httpapi/orders_handler_test.go",
			Content: []byte(`package httpapi
func TestHandleCreateOrder() {
	HandleCreateOrder()
}
`),
		},
	}

	idx := BuildFromFiles("rev-blast", files)
	res := idx.BlastRadius(BlastRadiusRequest{
		ChangedFiles: []string{"server/internal/store/repo.go"},
		MaxDepth:     3,
	})

	if res.MaxDepth != 3 {
		t.Fatalf("MaxDepth = %d, want 3", res.MaxDepth)
	}
	if len(res.DirectCallers) != 1 || res.DirectCallers[0].Symbol != "CreateOrder" || res.DirectCallers[0].Hop != 1 {
		t.Fatalf("DirectCallers = %+v, want single hop-1 CreateOrder", res.DirectCallers)
	}
	if len(res.TransitiveImpact) != 2 {
		t.Fatalf("TransitiveImpact = %+v, want 2 (HandleCreateOrder hop 2, TestHandleCreateOrder hop 3)", res.TransitiveImpact)
	}
	if res.TransitiveImpact[0].Symbol != "HandleCreateOrder" || res.TransitiveImpact[0].Hop != 2 {
		t.Errorf("hop-2 caller = %+v, want HandleCreateOrder at hop 2", res.TransitiveImpact[0])
	}
	if res.TransitiveImpact[1].Symbol != "TestHandleCreateOrder" || res.TransitiveImpact[1].Hop != 3 {
		t.Errorf("hop-3 caller = %+v, want TestHandleCreateOrder at hop 3", res.TransitiveImpact[1])
	}

	wantTests := []string{"server/internal/httpapi/orders_handler_test.go"}
	if !reflect.DeepEqual(res.AffectedTests, wantTests) {
		t.Fatalf("AffectedTests = %v, want %v", res.AffectedTests, wantTests)
	}

	roleByFile := make(map[string]string)
	for _, f := range res.AffectedFiles {
		roleByFile[f.Path] = f.Role
	}
	if roleByFile["server/internal/orders/service.go"] != RoleService {
		t.Errorf("orders/service.go role = %q, want service", roleByFile["server/internal/orders/service.go"])
	}
	if roleByFile["server/internal/httpapi/orders_handler.go"] != RoleHandler {
		t.Errorf("orders_handler.go role = %q, want handler", roleByFile["server/internal/httpapi/orders_handler.go"])
	}
	if roleByFile["server/internal/httpapi/orders_handler_test.go"] != RoleTest {
		t.Errorf("orders_handler_test.go role = %q, want test", roleByFile["server/internal/httpapi/orders_handler_test.go"])
	}
	if res.ImpactScore <= 0 || res.RiskLevel == RiskLow {
		t.Errorf("expected elevated impact score & risk level, got score=%d risk=%s", res.ImpactScore, res.RiskLevel)
	}

	// Verify MaxDepth=1 stops at direct callers only.
	shallow := idx.BlastRadius(BlastRadiusRequest{
		Symbol:   "SaveOrder",
		MaxDepth: 1,
	})
	if len(shallow.DirectCallers) != 1 || len(shallow.TransitiveImpact) != 0 {
		t.Fatalf("shallow blast radius direct=%d transitive=%d, want 1 and 0", len(shallow.DirectCallers), len(shallow.TransitiveImpact))
	}

	wantCmds := []string{"go -C server test ./internal/httpapi -run '^(TestHandleCreateOrder)$'"}
	if !reflect.DeepEqual(res.SuggestedTestCommands, wantCmds) {
		t.Fatalf("SuggestedTestCommands = %v, want %v", res.SuggestedTestCommands, wantCmds)
	}
}

func TestBlastRadiusIncludesChangedAndSiblingTestsWithSuggestedCommands(t *testing.T) {
	files := []FileEntry{
		{
			Path: "server/internal/httpapi/recipes.go",
			Content: []byte(`package httpapi
func formatRecipe(s string) string { return s }
`),
		},
		{
			Path: "server/internal/httpapi/recipes_test.go",
			Content: []byte(`package httpapi
import "testing"
func TestRecipeRoundTrip(t *testing.T) {}
func TestRecipeValidation(t *testing.T) {}
`),
		},
		{
			Path: "server/internal/httpapi/direct_only_test.go",
			Content: []byte(`package httpapi
import "testing"
func TestDirectEdit(t *testing.T) {}
`),
		},
		{
			Path: "macos/Sources/VesperCore/Native/GateLogic.swift",
			Content: []byte(`struct GateLogic {
    static func summary() -> String { "ok" }
}
`),
		},
		{
			Path: "macos/Tests/VesperCoreTests/GateLogicTests.swift",
			Content: []byte(`import Testing
@Suite("Gate Logic")
struct GateLogicTests {
    @Test func formatsSummary() {}
}
`),
		},
	}

	idx := BuildFromFiles("rev-siblings", files)
	res := idx.BlastRadius(BlastRadiusRequest{
		ChangedFiles: []string{
			"server/internal/httpapi/recipes.go",
			"server/internal/httpapi/direct_only_test.go",
			"macos/Sources/VesperCore/Native/GateLogic.swift",
		},
	})

	wantTests := []string{
		"macos/Tests/VesperCoreTests/GateLogicTests.swift",
		"server/internal/httpapi/direct_only_test.go",
		"server/internal/httpapi/recipes_test.go",
	}
	if !reflect.DeepEqual(res.AffectedTests, wantTests) {
		t.Fatalf("AffectedTests = %v, want %v", res.AffectedTests, wantTests)
	}
	wantCmds := []string{
		"go -C server test ./internal/httpapi -run '^(TestDirectEdit|TestRecipeRoundTrip|TestRecipeValidation)$'",
		"swift test --package-path macos --filter 'GateLogicTests'",
	}
	if !reflect.DeepEqual(res.SuggestedTestCommands, wantCmds) {
		t.Fatalf("SuggestedTestCommands = %v, want %v", res.SuggestedTestCommands, wantCmds)
	}
}

func TestDeadSymbolsExclusionsAndSymbolTree(t *testing.T) {
	files := []FileEntry{
		{
			Path: "server/internal/svc/svc.go",
			Content: []byte(`package svc

type Worker interface {
	Execute() error
}

type ConcreteWorker struct{}

func (w *ConcreteWorker) Execute() error { return nil }
func (w *ConcreteWorker) ExtraHelper() {}

func UsedHelper() {}
func UnusedExportedFunc() {}
func unexportedHelper() {}
func init() {}
func main() { UsedHelper() }
`),
		},
		{
			Path: "server/internal/svc/svc_test.go",
			Content: []byte(`package svc
func TestSomething() {}
func UnusedTestHelper() {}
`),
		},
		{
			Path: "server/internal/httpapi/api.go",
			Content: []byte(`package httpapi
import "github.com/liamphmurphy/vesper/server/internal/svc"
func Handle(w svc.Worker) {
	svc.UsedHelper()
	_ = w.Execute()
}
`),
		},
	}

	idx := BuildFromFiles("rev-dead", files)

	dead := idx.DeadSymbols(DeadSymbolsRequest{})
	got := make(map[string]bool)
	for _, s := range dead.Symbols {
		got[s.Symbol] = true
	}

	// UnusedExportedFunc must be flagged.
	if !got["UnusedExportedFunc"] {
		t.Errorf("expected UnusedExportedFunc to be reported dead, got %+v", dead.Symbols)
	}
	// UsedHelper is referenced -> must NOT be dead.
	if got["UsedHelper"] {
		t.Errorf("UsedHelper is referenced and must not be reported dead")
	}
	// Entrypoints & unexported -> must NOT be dead.
	for _, excluded := range []string{"main", "init", "unexportedHelper", "TestSomething", "UnusedTestHelper"} {
		if got[excluded] {
			t.Errorf("symbol %q should be excluded from DeadSymbols", excluded)
		}
	}
	// Interface method Execute and conforming type ConcreteWorker's methods -> excluded.
	if got["Execute"] {
		t.Errorf("interface method Execute should be excluded from DeadSymbols")
	}
	if got["ExtraHelper"] {
		t.Errorf("method on interface-conforming container ConcreteWorker should be excluded")
	}

	// With IncludeTests=true, UnusedTestHelper should appear (but TestSomething still excluded).
	deadWithTests := idx.DeadSymbols(DeadSymbolsRequest{IncludeTests: true})
	gotTests := make(map[string]bool)
	for _, s := range deadWithTests.Symbols {
		gotTests[s.Symbol] = true
	}
	if !gotTests["UnusedTestHelper"] {
		t.Errorf("expected UnusedTestHelper when IncludeTests=true, got %+v", deadWithTests.Symbols)
	}
	if gotTests["TestSomething"] {
		t.Errorf("TestSomething must still be excluded as test entrypoint")
	}

	// SymbolTree check for Worker interface.
	tree := idx.SymbolTree("Worker", "", "")
	if len(tree.Definitions) != 1 {
		t.Fatalf("SymbolTree definitions = %d, want 1", len(tree.Definitions))
	}
	if len(tree.Definitions[0].Implementers) != 1 || tree.Definitions[0].Implementers[0].Name != "ConcreteWorker" {
		t.Fatalf("SymbolTree implementers = %+v, want [ConcreteWorker]", tree.Definitions[0].Implementers)
	}
	if tree.TotalCallers < 1 || len(tree.CallerGroups) != 1 || tree.CallerGroups[0].File != "server/internal/httpapi/api.go" {
		t.Fatalf("SymbolTree callers = total:%d groups:%+v", tree.TotalCallers, tree.CallerGroups)
	}
	if tree.CallerGroups[0].Role != RoleHandler {
		t.Errorf("caller group role = %q, want handler", tree.CallerGroups[0].Role)
	}
}
