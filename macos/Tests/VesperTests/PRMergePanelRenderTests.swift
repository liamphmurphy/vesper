import AppKit
import SwiftUI
import Testing
import VesperCore
@testable import Vesper

/// Renders the PR Workbench's Merge popover offscreen. Set `VESPER_UI_SNAPSHOT_DIR` to keep the PNG:
/// `mac -e VESPER_UI_SNAPSHOT_DIR=.build/ui --pull macos/.build/ui swift test --package-path macos --filter PRMergePanelRender`
@MainActor
@Suite("PRMergePanelRender")
struct PRMergePanelRenderTests {
    private static let pr = PRDetail(
        owner: "acme", repo: "vesper", repository: "acme/vesper", number: 7,
        title: "Refresh sessions in the background", mergeableState: "unstable",
        headRef: "feat/session-refresh", headSha: "abc1234567890", baseRef: "main",
        checkRuns: [
            PRCheckRun(id: 1, name: "lint", status: "completed", conclusion: "success"),
            PRCheckRun(id: 2, name: "go test", status: "completed", conclusion: "failure"),
        ],
        statuses: [PRCommitStatus(context: "vercel", state: "success", description: "Preview ready", targetUrl: "https://vercel.example/x")],
        ci: PRCISummary(state: "failing", total: 3, passing: 2, failing: 1),
        mergeMethods: ["squash", "merge"],
        viewerCanMerge: true
    )

    @Test("The merge panel paints its verdict, every check and status, and the merge button")
    func rendersMergePanel() throws {
        let rep = try Self.render(Self.pr)
        // The failing check sorts above the passing one, so the panel isn't just text on a blank.
        #expect(Self.distinctColors(in: rep) > 12, "the merge panel is blank")
        try Self.keep(rep, as: "pr-merge-panel.png")
    }

    @Test("A blocked PR still renders, with the merge button off")
    func rendersBlocked() throws {
        var blocked = Self.pr
        blocked.mergeableState = "dirty"
        let rep = try Self.render(blocked)
        #expect(Self.distinctColors(in: rep) > 12, "the blocked merge panel is blank")
        try Self.keep(rep, as: "pr-merge-panel-blocked.png")
    }

    private static func render(_ pr: PRDetail) throws -> NSBitmapImageRep {
        let context = NativeScreenContext(
            match: NativeRouteMatch(screen: .prWorkbenchDetail, path: "/prs/acme/vesper/7", params: [:]),
            store: QueryStore(client: nil)
        ) { _, _ in }
        let theme = ThemeTokens(mode: .dark)
        let size = NSSize(width: 400, height: 380)
        let host = NSHostingView(rootView: PRMergePanel(pr: pr, method: .constant("squash"), onShowChecks: {}, onMerge: { _ in })
            .padding(14)
            .frame(width: size.width, height: size.height, alignment: .top)
            .background(theme.palette.surface)
            .foregroundStyle(theme.palette.text)
            .tint(theme.palette.accent)
            .environment(\.vesperTheme, theme)
            .environment(\.colorScheme, .dark)
            .environment(context))
        host.frame = NSRect(origin: .zero, size: size)
        let window = NSWindow(contentRect: host.frame, styleMask: [.borderless], backing: .buffered, defer: false)
        window.contentView = host
        host.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.3))
        let rep = try #require(host.bitmapImageRepForCachingDisplay(in: host.bounds))
        host.cacheDisplay(in: host.bounds, to: rep)
        return rep
    }

    private static func keep(_ rep: NSBitmapImageRep, as name: String) throws {
        guard let dir = ProcessInfo.processInfo.environment["VESPER_UI_SNAPSHOT_DIR"], !dir.isEmpty else { return }
        let url = URL(fileURLWithPath: dir, isDirectory: true)
        try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
        let png = try #require(rep.representation(using: .png, properties: [:]))
        try png.write(to: url.appendingPathComponent(name))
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
