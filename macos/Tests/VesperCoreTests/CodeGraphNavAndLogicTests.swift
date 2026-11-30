import Foundation
import Testing
@testable import VesperCore

@Suite("CodeGraphNavAndLogic")
struct CodeGraphNavAndLogicTests {
    // MARK: - CodeGraphNav

    @Test("CodeGraphNav builds repo section and cycles-first packages in architecture mode")
    func navArchitectureMode() {
        let workspaceRepo = CodeGraphRepo(
            id: "workspace",
            source: "workspace",
            name: "vesper",
            localPath: "/Users/dev/vesper",
            defaultBranch: "main",
            currentBranch: "feat/codegraph",
            commit: "abcdef123456",
            symbolCount: 1420
        )
        let watchedRepo = CodeGraphRepo(
            id: "repo-2",
            source: "watched",
            name: "sidecar",
            localPath: "/Users/dev/sidecar",
            defaultBranch: "main",
            currentBranch: "main",
            commit: "998877665544",
            symbolCount: 310
        )
        let packages = [
            CodeGraphPackageNode(id: "server/internal/httpapi", name: "httpapi", dir: "server/internal/httpapi", language: "go", fileCount: 12, symbolCount: 95, inCycle: false),
            CodeGraphPackageNode(id: "server/internal/cyclea", name: "cyclea", dir: "server/internal/cyclea", language: "go", fileCount: 3, symbolCount: 18, inCycle: true),
            CodeGraphPackageNode(id: "macos/Sources/VesperCore", name: "VesperCore", dir: "macos/Sources/VesperCore", language: "swift", fileCount: 24, symbolCount: 210, inCycle: false),
        ]

        let nav = CodeGraphNav.navModel(
            repos: [workspaceRepo, watchedRepo],
            selectedRepoId: "workspace",
            mode: .architecture,
            packages: packages,
            selectedPackageId: "server/internal/cyclea",
            pathPrefix: "server/internal"
        )

        #expect(nav.id == CodeGraphNav.navId)
        #expect(nav.title == "CodeGraph")
        #expect(nav.actions?.map(\.id) == [CodeGraphNav.refreshActionId, CodeGraphNav.addRepoActionId])
        #expect(nav.picker?.id == CodeGraphNav.modePickerId)
        #expect(nav.picker?.value == "architecture")
        #expect(nav.picker?.options.map(\.value) == ["architecture", "blast", "dead", "symbols"])
        #expect(nav.search?.id == CodeGraphNav.searchId)

        // Section 1: repos
        #expect(nav.sections.count == 2)
        #expect(nav.sections[0].id == "repos")
        #expect(nav.sections[0].items.count == 2)
        #expect(nav.sections[0].items[0].status == .accent)
        #expect(nav.sections[0].items[0].contextMenu == nil)
        #expect(nav.sections[0].items[1].status == nil)
        #expect(nav.sections[0].items[1].contextMenu?.first?.id == CodeGraphNav.removeRepoMenuId)

        // Section 2: packages (cycles sorted first, then symbol density)
        let pkgSection = nav.sections[1]
        #expect(pkgSection.id == "packages")
        #expect(pkgSection.badge == NavBadge(text: "1 cycle", tone: .danger))
        #expect(pkgSection.items.map(\.id) == [
            "pkg:server/internal/cyclea",
            "pkg:macos/Sources/VesperCore",
            "pkg:server/internal/httpapi",
        ])
        #expect(pkgSection.items[0].status == .danger)
        #expect(pkgSection.items[0].subtitle == "cyclea")
        #expect(pkgSection.items[1].trailing == "210")
        #expect(nav.selectedId == "pkg:server/internal/cyclea")
    }

    @Test("CodeGraphNav builds blast presets and hop badges in blast mode")
    func navBlastMode() {
        let repo = CodeGraphRepo(id: "workspace", source: "workspace", name: "vesper", localPath: "/tmp/vesper")
        let files = [
            BlastImpactFile(path: "server/internal/httpapi/routes.go", language: "go", role: "handler", minHop: 1, referenceCount: 4),
            BlastImpactFile(path: "server/internal/service/sync.go", language: "go", role: "service", minHop: 2, referenceCount: 2),
            BlastImpactFile(path: "server/internal/codegraph/analysis_test.go", language: "go", role: "test", minHop: 1, referenceCount: 7),
        ]

        let nav = CodeGraphNav.navModel(
            repos: [repo],
            selectedRepoId: "workspace",
            mode: .blast,
            selectedPackageId: "server/internal/codegraph",
            affectedFiles: files,
            selectedBlastFile: "server/internal/httpapi/routes.go"
        )

        #expect(nav.picker?.value == "blast")
        let blastSection = nav.sections[1]
        #expect(blastSection.id == "blast-presets")
        #expect(blastSection.items.count == 5)
        #expect(blastSection.items[0].id == CodeGraphNav.blastBranchDiffId)
        #expect(blastSection.items[1].id == CodeGraphNav.blastSelectedPackageId)
        #expect(blastSection.items[1].disabled == false)
        #expect(blastSection.items[2].badge == NavBadge(text: "H1", tone: .danger))
        #expect(blastSection.items[3].badge == NavBadge(text: "H2", tone: .warning))
        #expect(blastSection.items[4].badge == NavBadge(text: "Test", tone: .done))
        #expect(nav.selectedId == "blast:file:server/internal/httpapi/routes.go")
    }

    @Test("CodeGraphNav builds language counts in dead mode and symbol mode packages")
    func navDeadAndSymbolsModes() {
        let repo = CodeGraphRepo(id: "workspace", source: "workspace", name: "vesper", localPath: "/tmp/vesper")
        let dead = [
            CodeGraphDeadSymbol(symbol: "UnusedGo", kind: "func", file: "server/a.go", line: 10, language: "go"),
            CodeGraphDeadSymbol(symbol: "UnusedSwift", kind: "struct", file: "macos/A.swift", line: 20, language: "swift"),
            CodeGraphDeadSymbol(symbol: "UnusedTS", kind: "func", file: "web/a.ts", line: 30, language: "ts"),
            CodeGraphDeadSymbol(symbol: "UnusedJS", kind: "func", file: "web/b.js", line: 40, language: "js"),
        ]

        let deadNav = CodeGraphNav.navModel(
            repos: [repo],
            selectedRepoId: "workspace",
            mode: .dead,
            deadSymbols: dead,
            deadLanguageFilter: "swift"
        )
        #expect(deadNav.sections[1].id == "dead-summary")
        #expect(deadNav.sections[1].items.map(\.trailing) == ["4", "1", "1", "2"])
        #expect(deadNav.selectedId == "dead:lang:swift")

        let symNav = CodeGraphNav.navModel(
            repos: [repo],
            selectedRepoId: "workspace",
            mode: .symbols,
            packages: [CodeGraphPackageNode(id: "server/internal/codegraph", name: "codegraph", dir: "server/internal/codegraph", language: "go", symbolCount: 42)],
            search: "codegraph"
        )
        #expect(symNav.picker?.value == "symbols")
        #expect(symNav.sections[1].id == "packages")
        #expect(symNav.sections[1].items.count == 1)
    }

    @Test("CodeGraphNav parses all NativeCommand variants")
    func navCommandParsing() {
        let navId = CodeGraphNav.navId
        #expect(CodeGraphNav.action(for: .navAction(navigatorId: navId, actionId: CodeGraphNav.refreshActionId, itemId: nil, menuItemId: nil)) == .refresh)
        #expect(CodeGraphNav.action(for: .navAction(navigatorId: navId, actionId: CodeGraphNav.addRepoActionId, itemId: nil, menuItemId: nil)) == .addRepo)
        #expect(CodeGraphNav.action(for: .navAction(navigatorId: navId, actionId: CodeGraphNav.removeRepoMenuId, itemId: "repo:r-42", menuItemId: nil)) == .removeRepo(id: "r-42"))
        #expect(CodeGraphNav.action(for: .navPicker(navigatorId: navId, pickerId: CodeGraphNav.modePickerId, value: "blast")) == .selectMode(.blast))
        #expect(CodeGraphNav.action(for: .navSearch(navigatorId: navId, searchId: CodeGraphNav.searchId, value: "tarjan")) == .search("tarjan"))
        #expect(CodeGraphNav.action(for: .navActivate(navigatorId: navId, itemId: "repo:workspace", newTab: false)) == .selectRepo(id: "workspace"))
        #expect(CodeGraphNav.action(for: .navActivate(navigatorId: navId, itemId: "pkg:server/internal/api", newTab: false)) == .selectPackage(id: "server/internal/api"))
        #expect(CodeGraphNav.action(for: .navActivate(navigatorId: navId, itemId: CodeGraphNav.blastBranchDiffId, newTab: false)) == .runBlastBranchDiff)
        #expect(CodeGraphNav.action(for: .navActivate(navigatorId: navId, itemId: CodeGraphNav.blastSelectedPackageId, newTab: false)) == .runBlastSelectedPackage)
        #expect(CodeGraphNav.action(for: .navActivate(navigatorId: navId, itemId: "blast:file:server/main.go", newTab: false)) == .selectBlastFile(path: "server/main.go"))
        #expect(CodeGraphNav.action(for: .navActivate(navigatorId: navId, itemId: "dead:lang:go", newTab: false)) == .selectDeadLanguage("go"))
        #expect(CodeGraphNav.action(for: .navActivate(navigatorId: navId, itemId: "dead:lang:all", newTab: false)) == .selectDeadLanguage(""))
        #expect(CodeGraphNav.action(for: .navActivate(navigatorId: "other-nav", itemId: "repo:workspace", newTab: false)) == nil)
    }

    // MARK: - CodeGraphLogic

    @Test("CodeGraphLogic produces deterministic, non-overlapping layered coordinates")
    func deterministicLayoutAndHitTesting() {
        let nodes = [
            CodeGraphPackageNode(id: "server/cmd/vesper", name: "vesper", dir: "server/cmd/vesper", language: "go", fileCount: 3, symbolCount: 25, inDegree: 0, outDegree: 2),
            CodeGraphPackageNode(id: "server/internal/httpapi", name: "httpapi", dir: "server/internal/httpapi", language: "go", fileCount: 15, symbolCount: 120, inDegree: 1, outDegree: 1),
            CodeGraphPackageNode(id: "server/internal/codegraph", name: "codegraph", dir: "server/internal/codegraph", language: "go", fileCount: 9, symbolCount: 88, inDegree: 2, outDegree: 0),
        ]
        let edges = [
            CodeGraphPackageEdge(from: "server/cmd/vesper", to: "server/internal/httpapi", weight: 3, kind: "import"),
            CodeGraphPackageEdge(from: "server/cmd/vesper", to: "server/internal/codegraph", weight: 1, kind: "import"),
            CodeGraphPackageEdge(from: "server/internal/httpapi", to: "server/internal/codegraph", weight: 4, kind: "import"),
        ]

        let layoutA = CodeGraphLogic.layout(nodes: nodes, edges: edges)
        let layoutB = CodeGraphLogic.layout(nodes: nodes.reversed(), edges: edges.reversed())

        #expect(layoutA == layoutB)
        #expect(layoutA.nodes.count == 3)

        let cmd = layoutA.nodes.first { $0.id == "server/cmd/vesper" }!
        let api = layoutA.nodes.first { $0.id == "server/internal/httpapi" }!
        let cg = layoutA.nodes.first { $0.id == "server/internal/codegraph" }!

        // Topological layering: cmd (0) < api (1) < cg (2)
        #expect(cmd.layer == 0)
        #expect(api.layer == 1)
        #expect(cg.layer == 2)
        #expect(cmd.y < api.y && api.y < cg.y)

        // Hit-testing at card center succeeds, far outside returns nil
        let hit = CodeGraphLogic.hitTest(worldX: api.x, worldY: api.y, nodes: layoutA.nodes)
        #expect(hit?.id == "server/internal/httpapi")
        let miss = CodeGraphLogic.hitTest(worldX: api.x + 10_000, worldY: api.y + 10_000, nodes: layoutA.nodes)
        #expect(miss == nil)

        // 1-hop neighborhood calculation
        let hood = CodeGraphLogic.neighborhood(of: "server/internal/httpapi", edges: edges)
        #expect(hood.incomingNodeIds == ["server/cmd/vesper"])
        #expect(hood.outgoingNodeIds == ["server/internal/codegraph"])
        #expect(hood.allNodeIds == ["server/cmd/vesper", "server/internal/httpapi", "server/internal/codegraph"])
        #expect(hood.incomingEdges.count == 1)
        #expect(hood.outgoingEdges.count == 1)
    }

    @Test("CodeGraphLogic risk, test command, and navigation jump helpers")
    func riskAndJumpHelpers() {
        #expect(CodeGraphLogic.riskLabel("critical") == "CRITICAL")
        #expect(CodeGraphLogic.riskTone("critical") == .danger)
        #expect(CodeGraphLogic.riskTone("high") == .blocked)
        #expect(CodeGraphLogic.riskTone("medium") == .warning)
        #expect(CodeGraphLogic.riskTone("low") == .done)

        #expect(CodeGraphLogic.devWorkspaceHref() == "/dev")
        #expect(CodeGraphLogic.devWorkspaceHref(repoPath: "/Users/dev/vesper").hasPrefix("/dev?cwd="))
        #expect(CodeGraphLogic.prWorkbenchHref() == "/prs")

        let goCmd = CodeGraphLogic.suggestedTestCommand(for: ["server/internal/codegraph/analysis_test.go"])
        #expect(goCmd == "cd server && go test ./internal/codegraph")
    }

    // MARK: - JSON Decoding

    @Test("Decodes PackageGraphResult and BlastRadiusResult from server JSON")
    func decodesServerJSONPayloads() throws {
        let graphJSON = """
        {
          "commit": "abc123456789",
          "total_packages": 2,
          "total_edges": 2,
          "cycle_count": 1,
          "nodes": [
            {
              "id": "pkg/a",
              "name": "a",
              "dir": "pkg/a",
              "language": "go",
              "file_count": 2,
              "symbol_count": 14,
              "exported_count": 6,
              "in_degree": 1,
              "out_degree": 1,
              "in_cycle": true,
              "sample_files": ["pkg/a/a.go"]
            },
            {
              "id": "pkg/b",
              "name": "b",
              "dir": "pkg/b",
              "language": "go",
              "file_count": 1,
              "symbol_count": 8,
              "exported_count": 4,
              "in_degree": 1,
              "out_degree": 1,
              "in_cycle": true,
              "sample_files": ["pkg/b/b.go"]
            }
          ],
          "edges": [
            { "from": "pkg/a", "to": "pkg/b", "weight": 2, "kind": "import", "in_cycle": true },
            { "from": "pkg/b", "to": "pkg/a", "weight": 1, "kind": "reference", "in_cycle": true }
          ],
          "cycles": [["pkg/a", "pkg/b"]]
        }
        """
        let graph = try JSONDecoder().decode(PackageGraphResult.self, from: Data(graphJSON.utf8))
        #expect(graph.commit == "abc123456789")
        #expect(graph.totalPackages == 2)
        #expect(graph.cycleCount == 1)
        #expect(graph.nodes.count == 2)
        #expect(graph.nodes[0].inCycle == true)
        #expect(graph.edges[1].kind == "reference")
        #expect(graph.cycles == [["pkg/a", "pkg/b"]])

        let blastJSON = """
        {
          "commit": "abc123456789",
          "seed_files": ["server/internal/codegraph/analysis.go"],
          "seed_symbols": ["Index.PackageGraph"],
          "max_depth": 3,
          "direct_callers": [
            {
              "symbol": "codeGraphRoutes",
              "container": "Server",
              "file": "server/internal/httpapi/codegraph_explorer.go",
              "line": 93,
              "hop": 1,
              "via_symbol": "Index.PackageGraph",
              "kind": "call"
            }
          ],
          "transitive_impact": [
            {
              "symbol": "NewServer",
              "file": "server/internal/httpapi/server.go",
              "line": 42,
              "hop": 2,
              "via_symbol": "Server.codeGraphRoutes",
              "kind": "call"
            }
          ],
          "affected_files": [
            {
              "path": "server/internal/httpapi/codegraph_explorer.go",
              "language": "go",
              "role": "handler",
              "min_hop": 1,
              "trigger_symbols": ["Index.PackageGraph"],
              "reference_count": 1
            }
          ],
          "affected_tests": ["server/internal/codegraph/analysis_test.go"],
          "impact_score": 25,
          "risk_level": "medium"
        }
        """
        let blast = try JSONDecoder().decode(BlastRadiusResult.self, from: Data(blastJSON.utf8))
        #expect(blast.commit == "abc123456789")
        #expect(blast.seedSymbols == ["Index.PackageGraph"])
        #expect(blast.directCallers.count == 1)
        #expect(blast.directCallers[0].qualifiedName == "Server.codeGraphRoutes")
        #expect(blast.transitiveImpact.count == 1)
        #expect(blast.affectedFiles[0].role == "handler")
        #expect(blast.affectedTests == ["server/internal/codegraph/analysis_test.go"])
        #expect(blast.impactScore == 25)
        #expect(blast.riskLevel == "medium")
    }
}
