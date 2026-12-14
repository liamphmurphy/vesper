import AppKit
import SwiftUI
import Testing
import VesperCore
@testable import Vesper

/// Renders the push card's two-stage gate pipeline from fixture reports, offscreen.
///
/// Set `VESPER_UI_SNAPSHOT_DIR` to keep the PNG and look at it:
/// `mac -e VESPER_UI_SNAPSHOT_DIR=.build/ui --pull macos/.build/ui swift test --package-path macos --filter PRGatePipelineRender`
@MainActor
@Suite("PRGatePipelineRender")
struct PRGatePipelineRenderTests {
    private static let selfCheck = """
      "self_check": {
        "head_sha": "a1b2c3d4e5f6", "status": "passed",
        "passed_count": 5, "failed_count": 0, "total_count": 5, "duration_ms": 1700,
        "checks": [
          { "id": "pr_contract", "tier": 1, "status": "passed", "duration_ms": 1 },
          { "id": "clean_worktree", "tier": 1, "status": "passed", "duration_ms": 9 },
          { "id": "no_secrets_and_patterns", "tier": 1, "status": "passed", "duration_ms": 12 },
          { "id": "lint", "tier": 2, "status": "passed", "duration_ms": 30 },
          { "id": "tests", "tier": 2, "status": "passed", "duration_ms": 1500 }
        ]
      },
    """

    private static func report(_ extra: String, lint: String, tests: String, status: String, passed: Int, running: Int) throws -> API.PRGateReport {
        let json = """
        {
          "status": "\(status)", "duration_ms": 40, "head_sha": "a1b2c3d4e5f6", "preset": "custom",
          \(extra)
          \(selfCheck)
          "passed_count": \(passed), "failed_count": 0, "skipped_count": 0, "running_count": \(running), "total_count": 5,
          "block_auto_push": false, "require_override": false,
          "checks": [
            { "id": "pr_contract", "name": "PR contract", "tier": 1, "category": "structure", "status": "passed", "duration_ms": 2, "blocking": true },
            { "id": "clean_worktree", "name": "Clean worktree", "tier": 1, "category": "structure", "status": "passed", "duration_ms": 8, "blocking": true },
            { "id": "no_secrets_and_patterns", "name": "No secrets", "tier": 1, "category": "security", "status": "passed", "duration_ms": 14, "blocking": true },
            \(lint),
            \(tests)
          ]
        }
        """
        return try JSONDecoder().decode(API.PRGateReport.self, from: Data(json.utf8))
    }

    @Test("Reused and re-run staging both paint a stage row and gate grid")
    func rendersPipelineStates() throws {
        let reused = try Self.report(
            "",
            lint: #"{ "id": "lint", "name": "Lint & format clean", "tier": 2, "category": "verification", "status": "passed", "reused": true, "blocking": true }"#,
            tests: #"{ "id": "tests", "name": "Tests pass", "tier": 2, "category": "verification", "status": "passed", "reused": true, "blocking": true }"#,
            status: "passed", passed: 5, running: 0
        )
        let rerun = try Self.report(
            #""reuse_miss_reason": "HEAD moved a1b2c3d4 → e4f5a6b7 after run_pr_gates","#,
            lint: #"{ "id": "lint", "name": "Lint & format clean", "tier": 2, "category": "verification", "status": "running", "command": "make lint-rust", "progress_label": "2/3", "blocking": true }"#,
            tests: #"{ "id": "tests", "name": "Tests pass", "tier": 2, "category": "verification", "status": "pending", "command": "mac make test-mac-changed", "blocking": true }"#,
            status: "running", passed: 3, running: 1
        )
        let inconclusive = try Self.report(
            #""verdict": "inconclusive", "error_count": 1, "deferred_count": 1,"#,
            lint: #"{ "id": "lint", "name": "Lint & format clean", "tier": 2, "category": "verification", "status": "passed", "command": "make lint-rust", "reused": true, "blocking": true }"#,
            tests: #"{ "id": "tests", "name": "macOS Swift tests", "tier": 2, "category": "verification", "status": "failed", "command": "mac make test-mac-changed", "outcome": "error", "cause_code": "probe_failed", "detail": "sandbox-exec: profile error", "blocking": true }"#,
            status: "failed", passed: 4, running: 0
        )
        let liveSelfCheck = ChatPRGateLiveState(
            phase: "progress",
            status: "running",
            preset: "custom",
            repository: "https://github.com/liamphmurphy/vesper.git",
            branch: "feat/unify-pr-gate-pipeline-card",
            configSource: ".vesper/gates.yaml",
            draftPRURL: "https://github.com/liamphmurphy/vesper/pull/858",
            draftPRNumber: 858,
            passedCount: 3,
            runningCount: 1,
            totalCount: 5,
            checks: [
                ChatPRGateCheck(id: "pr_contract", name: "PR contract enforced", tier: 1, status: .passed, durationMs: 2),
                ChatPRGateCheck(id: "clean_worktree", name: "Clean worktree", tier: 1, status: .passed, durationMs: 4),
                ChatPRGateCheck(id: "no_secrets_and_patterns", name: "No secrets or forbidden patterns", tier: 1, status: .passed, durationMs: 6),
                ChatPRGateCheck(id: "lint", name: "Lint & format clean", tier: 2, status: .running, command: "make lint-rust", progressLabel: "1/2", activeDetail: "cargo clippy --workspace"),
                ChatPRGateCheck(id: "tests", name: "macOS Swift tests", tier: 2, status: .pending, command: "mac make test-mac-changed"),
            ],
            stage: "self_check",
            headSHA: "a1b2c3d4e5f6",
            deferredCount: 2
        )

        let theme = ThemeTokens(mode: .dark)
        let size = NSSize(width: 680, height: 1240)
        let host = NSHostingView(rootView: VStack(alignment: .leading, spacing: 18) {
            ChatPRGatesLivePipelineCardView(state: liveSelfCheck, live: true)
            ChatPRGatesReceiptView(report: reused, pushState: .pushed)
            ChatPRGatesReceiptView(report: inconclusive, pushState: .pending)
            ChatPRGatesReceiptView(report: rerun, live: true, pushState: .staging)
            Spacer(minLength: 0)
        }
            .padding(16)
            .frame(width: size.width, height: size.height, alignment: .topLeading)
            .background(theme.palette.background)
            .foregroundStyle(theme.palette.text)
            .tint(theme.palette.accent)
            .environment(\.vesperTheme, theme)
            .environment(\.colorScheme, .dark))
        host.frame = NSRect(origin: .zero, size: size)
        let window = NSWindow(contentRect: host.frame, styleMask: [.borderless], backing: .buffered, defer: false)
        window.contentView = host
        host.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.5))

        let rep = try #require(host.bitmapImageRepForCachingDisplay(in: host.bounds))
        host.cacheDisplay(in: host.bounds, to: rep)
        #expect(Self.distinctColors(in: rep) > 12, "the pipeline cards are blank")

        if let dir = ProcessInfo.processInfo.environment["VESPER_UI_SNAPSHOT_DIR"], !dir.isEmpty {
            let url = URL(fileURLWithPath: dir, isDirectory: true)
            try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
            let png = try #require(rep.representation(using: .png, properties: [:]))
            try png.write(to: url.appendingPathComponent("pr-gate-pipeline.png"))
        }
    }

    @Test("Space PR gate proposal card renders Space badge, preset pill, and gate chips")
    func rendersSpaceProposalCard() throws {
        let proposal = API.PRGateProposal(
            chatId: "chat-1",
            createdAt: "2026-12-10T16:00:00Z",
            id: "prop-space-1",
            proposedSpacePrGates: PRGateConfigDisplay.presetPolicy(.standard),
            state: .pending,
            summary: "Enforce Standard PR quality gates as a floor across every persona in Vesper.",
            targetSpace: API.PRGateSpaceSummary(color: .blue, id: "space-1", name: "Vesper")
        )
        let theme = ThemeTokens(mode: .dark)
        let store = QueryStore(client: nil)
        let ctx = NativeScreenContext(
            match: NativeRouteMatch(screen: .chatDetail, path: "/chat/chat-1", params: ["id": "chat-1"]),
            store: store
        ) { _, _ in }
        let size = NSSize(width: 580, height: 280)
        let host = NSHostingView(rootView: ChatPRGateProposalCardView(chatId: "chat-1", proposal: proposal)
            .padding(16)
            .frame(width: size.width, height: size.height, alignment: .topLeading)
            .background(theme.palette.background)
            .foregroundStyle(theme.palette.text)
            .tint(theme.palette.accent)
            .environment(ctx)
            .environment(\.vesperTheme, theme)
            .environment(\.colorScheme, .dark))
        host.frame = NSRect(origin: .zero, size: size)
        let window = NSWindow(contentRect: host.frame, styleMask: [.borderless], backing: .buffered, defer: false)
        window.contentView = host
        host.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.3))

        let rep = try #require(host.bitmapImageRepForCachingDisplay(in: host.bounds))
        host.cacheDisplay(in: host.bounds, to: rep)
        #expect(Self.distinctColors(in: rep) > 8, "the space proposal card is blank")

        if let dir = ProcessInfo.processInfo.environment["VESPER_UI_SNAPSHOT_DIR"], !dir.isEmpty {
            let url = URL(fileURLWithPath: dir, isDirectory: true)
            try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
            let png = try #require(rep.representation(using: .png, properties: [:]))
            try png.write(to: url.appendingPathComponent("pr-gate-space-proposal.png"))
        }
    }

    private static func distinctColors(in rep: NSBitmapImageRep) -> Int {
        var seen = Set<String>()
        for xi in 0..<40 {
            for yi in 0..<40 {
                let x = Int(Double(xi) / 39 * Double(rep.pixelsWide - 1))
                let y = Int(Double(yi) / 39 * Double(rep.pixelsHigh - 1))
                guard let color = rep.colorAt(x: x, y: y) else { continue }
                seen.insert("\(Int(color.redComponent * 255)),\(Int(color.greenComponent * 255)),\(Int(color.blueComponent * 255))")
            }
        }
        return seen.count
    }
}

private extension ChatPRGateCheck {
    init(
        id: String, name: String, tier: Int64, status: ChatPRGateCheckStatus,
        command: String? = nil, durationMs: Int64? = nil, progressLabel: String? = nil, activeDetail: String? = nil
    ) {
        self.init(
            id: id, name: name, tier: tier, category: "verification", status: status, summary: nil, detail: nil,
            command: command, source: nil, durationMs: durationMs, blocking: true, startedAt: nil, lastOutputAt: nil,
            progressLabel: progressLabel, progressDone: nil, progressTotal: nil, activeDetail: activeDetail,
            tailLines: [], tailTotalLines: 0, reused: false, subcommands: [], outcome: nil, causeCode: nil, retried: false
        )
    }
}

private extension ChatPRGateLiveState {
    init(
        phase: String, status: String, preset: String?, repository: String?, branch: String?, configSource: String?,
        draftPRURL: String?, draftPRNumber: Int64?, passedCount: Int64, runningCount: Int64, totalCount: Int64,
        checks: [ChatPRGateCheck], stage: String?, headSHA: String?, deferredCount: Int64
    ) {
        self.init(
            phase: phase, status: status, preset: preset, personaName: nil, repository: repository, branch: branch,
            configSource: configSource, configModified: false, draftPrUrl: draftPRURL, draftPrNumber: draftPRNumber,
            remediationAttempt: nil, maxRemediationAttempts: nil, durationMs: nil, passedCount: passedCount,
            failedCount: 0, skippedCount: 0, runningCount: runningCount, totalCount: totalCount, checks: checks,
            updatedAt: 0, stage: stage, headSha: headSHA, verdict: nil, errorCount: 0, deferredCount: deferredCount
        )
    }
}
