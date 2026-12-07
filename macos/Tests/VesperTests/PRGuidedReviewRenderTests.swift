import AppKit
import SwiftUI
import Testing
import VesperCore
@testable import Vesper

/// Renders the PR Workbench's focus reader from fixture data, offscreen.
///
/// Set `VESPER_UI_SNAPSHOT_DIR` to keep the PNG and look at it:
/// `mac -e VESPER_UI_SNAPSHOT_DIR=.build/ui --pull macos/.build/ui swift test --package-path macos --filter PRGuidedReviewRender`
@MainActor
@Suite("PRGuidedReviewRender")
struct PRGuidedReviewRenderTests {
    private static let loginPatch = """
    @@ -38,7 +38,9 @@ func Login(ctx context.Context, db DB, name string) (*Session, error) {
     	user, err := db.FindUser(ctx, name)
    -	if err != nil {
    -		return nil, err
    -	}
    +	tok := issue(user)
    +	go func() {
    +		refresh(ctx, tok)
    +	}()
     	return &Session{User: user}, nil
     }
    """

    private static var envelope: PRDetailEnvelope {
        let files = [
            PRFile(filename: "README.md", status: "modified", additions: 1, deletions: 0, patch: "@@ -1,2 +1,3 @@\n # Vesper\n+Sessions refresh themselves."),
            PRFile(filename: "go.sum", status: "modified", additions: 2, deletions: 0, patch: "@@ -1,1 +1,3 @@\n+example.test/mod v1.0.0 h1:abc"),
            PRFile(filename: "server/internal/auth/login.go", status: "modified", additions: 4, deletions: 3, patch: loginPatch),
            PRFile(filename: "server/internal/widgets/format.go", status: "modified", additions: 1, deletions: 1, patch: "@@ -10,3 +10,3 @@\n-func Title(s string) string { return s }\n+func Title(s string) string { return strings.TrimSpace(s) }"),
        ]
        let guide = PRReviewGuide(
            headSha: "abc1234567890",
            stops: [
                PRGuideStop(
                    id: "server/internal/auth/login.go#0", path: "server/internal/auth/login.go", line: 39, endLine: 42,
                    additions: 4, deletions: 3, risk: 90, level: "high",
                    reasons: ["Touches auth, secrets or sandboxing", "No test changed alongside it", "Concurrency", "Removes error handling"],
                    evidence: [PRGuideEvidence(kind: "no_test", label: "No test changed alongside it")]
                ),
                PRGuideStop(
                    id: "server/internal/widgets/format.go#0", path: "server/internal/widgets/format.go", line: 10, endLine: 10,
                    additions: 1, deletions: 1, risk: 10, level: "low",
                    evidence: [PRGuideEvidence(kind: "test", label: "format_test.go", path: "server/internal/widgets/format_test.go")]
                ),
                PRGuideStop(id: "README.md#0", path: "README.md", line: 2, endLine: 2, additions: 1, risk: 0, level: "low"),
            ],
            files: [
                PRGuideFile(path: "README.md", category: "docs", stops: 1, patchHash: "h1", view: "viewed"),
                PRGuideFile(path: "go.sum", category: "mechanical", mechanicalReason: "Lockfile", patchHash: "h2"),
                PRGuideFile(path: "server/internal/auth/login.go", category: "code", risk: 90, level: "high", stops: 1, patchHash: "h3", view: "changed"),
                PRGuideFile(path: "server/internal/widgets/format.go", category: "code", risk: 10, level: "low", stops: 1, patchHash: "h4"),
            ],
            summary: PRGuideSummary(files: 4, viewed: 1, changedSinceViewed: 1, mechanical: 1, stops: 3, highRiskStops: 1, failingChecks: ["go test"], passingChecks: 2)
        )
        let loginPath = "server/internal/auth/login.go"
        let suggestion = PRReviewCommentRecord(
            id: "s1", path: loginPath, line: 41,
            body: "This goroutine outlives the request: `ctx` is cancelled when Login returns, so `refresh` fails at once.",
            source: "ai", angle: "correctness", severity: "warning", status: "suggested"
        )
        let thread = PRReviewThreadItem(
            threadNodeId: "t1", rootId: 11, path: loginPath, line: 39,
            comments: [PRReviewCommentItem(id: 11, path: loginPath, line: 39, authorLogin: "julia", body: "Where did the error check go?")]
        )
        return PRDetailEnvelope(
            pr: PRDetail(
                owner: "acme", repo: "vesper", repository: "acme/vesper", number: 7,
                title: "Refresh sessions in the background", mergeableState: "unstable", authorLogin: "julia",
                headRef: "feat/session-refresh", baseRef: "main", additions: 8, deletions: 4,
                files: files,
                checkRuns: [PRCheckRun(id: 1, name: "go test", status: "completed", conclusion: "failure")],
                statuses: [PRCommitStatus(context: "vercel", state: "success", description: "Preview ready")],
                ci: PRCISummary(state: "failing", total: 2, passing: 1, failing: 1),
                mergeMethods: ["squash", "merge"],
                viewerCanMerge: true,
                threads: [thread]
            ),
            activeReview: PRActiveReviewState(comments: [suggestion]),
            guide: guide
        )
    }

    @Test("The focus reader lays out without a server and paints the diff beside its notes")
    func rendersDiffBesideNotes() throws {
        let rep = try Self.render(diffMode: .unified)

        // The reader opens on the riskiest unread file, login.go, whose AI note
        // and thread sit in the notes lane (the right 300pt) beside the diff.
        #expect(Self.distinctColors(in: rep, xRange: 0.05...0.65) > 8, "the diff area is blank")
        #expect(Self.distinctColors(in: rep, xRange: 0.79...0.97) > 8, "the notes lane is blank")
        try Self.keep(rep, as: "pr-guided-review.png")
    }

    @Test("Split mode paints both sides and folds the notes in under their lines")
    func rendersSplitWithInlineNotes() throws {
        let rep = try Self.render(diffMode: .split)

        // At 1280pt there's no room for a lane beside two columns, so the right
        // half is the new side of the diff, not a blank lane.
        #expect(Self.distinctColors(in: rep, xRange: 0.05...0.45) > 8, "the old side is blank")
        #expect(Self.distinctColors(in: rep, xRange: 0.55...0.95) > 8, "the new side is blank")
        try Self.keep(rep, as: "pr-focus-reader-split.png")
    }

    private static func render(diffMode: PRDiffView.Mode) throws -> NSBitmapImageRep {
        let store = QueryStore(client: nil)
        store.setData(envelope, for: PRWorkbenchAPI.getPRDetail(owner: "acme", repo: "vesper", number: 7))
        let context = NativeScreenContext(
            match: NativeRouteMatch(
                screen: .prWorkbenchDetail,
                path: "/prs/acme/vesper/7",
                params: ["owner": "acme", "repo": "vesper", "number": "7"]
            ),
            store: store
        ) { _, _ in }
        let theme = ThemeTokens(mode: .dark)
        let size = NSSize(width: 1280, height: 800)
        // The reader keeps its layout in app storage; a throwaway suite keeps the
        // test off the real defaults.
        let defaults = try #require(UserDefaults(suiteName: "PRGuidedReviewRender.\(diffMode.rawValue)"))
        defaults.set(diffMode.rawValue, forKey: "prWorkbench.diffMode")

        let host = NSHostingView(rootView: PRWorkbenchScreen()
            .frame(width: size.width, height: size.height)
            .background(theme.palette.background)
            .foregroundStyle(theme.palette.text)
            .tint(theme.palette.accent)
            .defaultAppStorage(defaults)
            .environment(\.vesperTheme, theme)
            .environment(\.colorScheme, .dark)
            .environment(context))
        host.frame = NSRect(origin: .zero, size: size)
        let window = NSWindow(contentRect: host.frame, styleMask: [.borderless], backing: .buffered, defer: false)
        window.contentView = host
        host.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.5))

        let rep = try #require(host.bitmapImageRepForCachingDisplay(in: host.bounds))
        host.cacheDisplay(in: host.bounds, to: rep)
        return rep
    }

    /// Writes the PNG when `VESPER_UI_SNAPSHOT_DIR` is set.
    private static func keep(_ rep: NSBitmapImageRep, as name: String) throws {
        guard let dir = ProcessInfo.processInfo.environment["VESPER_UI_SNAPSHOT_DIR"], !dir.isEmpty else { return }
        let url = URL(fileURLWithPath: dir, isDirectory: true)
        try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
        let png = try #require(rep.representation(using: .png, properties: [:]))
        try png.write(to: url.appendingPathComponent(name))
    }

    /// Counts the distinct colors on a coarse grid across a horizontal band of the bitmap.
    private static func distinctColors(in rep: NSBitmapImageRep, xRange: ClosedRange<Double>) -> Int {
        var seen = Set<String>()
        for xi in 0..<40 {
            for yi in 0..<40 {
                let x = Int((xRange.lowerBound + (xRange.upperBound - xRange.lowerBound) * Double(xi) / 39) * Double(rep.pixelsWide - 1))
                let y = Int(Double(yi) / 39 * Double(rep.pixelsHigh - 1))
                guard let color = rep.colorAt(x: x, y: y) else { continue }
                seen.insert("\(Int(color.redComponent * 255)),\(Int(color.greenComponent * 255)),\(Int(color.blueComponent * 255))")
            }
        }
        return seen.count
    }
}
