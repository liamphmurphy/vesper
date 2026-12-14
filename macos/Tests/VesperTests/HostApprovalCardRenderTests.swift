import AppKit
import SwiftUI
import Testing
import VesperCore
@testable import Vesper

/// Renders host command approval cards (explanation loading, ready, and a risky command), offscreen.
///
/// Set `VESPER_UI_SNAPSHOT_DIR` to keep the PNGs and look at them:
/// `mac -e VESPER_UI_SNAPSHOT_DIR=.build/ui --pull macos/.build/ui swift test --package-path macos --filter HostApprovalCardRender`
@MainActor
@Suite("HostApprovalCardRender")
struct HostApprovalCardRenderTests {
    private static func approval(_ id: Int, command: String, kind: String? = nil, extra: String) throws -> API.Approval {
        let verb = kind == "install" ? "Install on your Mac" : "Run on your Mac"
        let commandJSON = String(data: try JSONEncoder().encode(command), encoding: .utf8) ?? "\"\""
        let summaryJSON = String(data: try JSONEncoder().encode("\(verb): \(command)"), encoding: .utf8) ?? "\"\""
        let json = """
        {"id":"00000000-0000-0000-0000-00000000000\(id)","run_id":"00000000-0000-0000-0000-000000000009",
         "chat_id":"00000000-0000-0000-0000-000000000008",
         "agent":{"id":"00000000-0000-0000-0000-000000000007","name":"Judy","handle":"judy","color_index":0},
         "scope":"tests:run","action_summary":\(summaryJSON),
         "action_detail":{"tool_name":"Bash","tool_input":{"command":\(commandJSON)}},
         \(kind.map { "\"command_kind\":\"\($0)\"," } ?? "")
         "risk_summary":"Harness tool requested this exact input","state":"pending","brokered":false,
         "created_at":"2026-12-14T10:00:00Z"\(extra)}
        """
        return try JSONDecoder().decode(API.Approval.self, from: Data(json.utf8))
    }

    @Test("Host cards paint the explanation, risk flags and Allow all", arguments: [false, true])
    func rendersHostCards(dark: Bool) throws {
        let loading = try Self.approval(
            1, command: "which brew && brew list --cask firefox || true",
            extra: #","risk_flags":["reads_only"],"explanation_state":"generating","agent_note":"Check whether Firefox is already installed""#)
        let ready = try Self.approval(
            2, command: "which brew && brew list --cask firefox || true",
            extra: #","risk_flags":["reads_only"],"explanation_state":"ready","explanation":"Checks whether Homebrew is installed, then lists Firefox if Homebrew installed it. It only looks; nothing on your Mac changes.","explanation_model":"claude-haiku-5-5","agent_note":"Check whether Firefox is already installed""#)
        let risky = try Self.approval(
            3, command: "rm -rf ~/Library/Caches/Homebrew && brew cleanup --prune=all",
            extra: #","risk_flags":["deletes_files","outside_project","irreversible"],"explanation_state":"ready","explanation":"Deletes Homebrew's download cache in your Library folder, then removes old versions of everything Homebrew installed. Those files are gone for good, but Homebrew downloads them again if needed.","explanation_model":"llama3.2""#)
        let install = try Self.approval(
            4, command: "brew install jq", kind: "install",
            extra: #","explanation_state":"unavailable""#)
        let exec = API.ChatExecution(
            approvalMode: .prompt, backend: .host, currentBackend: .host,
            hostNode: API.HostNode(hostname: "m", id: "1", name: "This Mac", online: true, os: "darwin"),
            hostNodes: [], hostRunIds: [], hostToolAllows: [], locked: false, spaceDefault: .microvm,
            waitingForHost: false)

        let theme = ThemeTokens(mode: dark ? .dark : .light)
        let ctx = NativeScreenContext(
            match: NativeRouteMatch(screen: .chatDetail, path: "/chat/c", params: ["id": "c"]),
            store: QueryStore(client: nil)
        ) { _, _ in }
        let size = NSSize(width: 640, height: 1180)
        let host = NSHostingView(rootView: VStack(alignment: .leading, spacing: 14) {
            ChatToolApprovalCardView(approval: loading, hostExecution: exec)
            ChatToolApprovalCardView(approval: ready, hostExecution: exec)
            ChatToolApprovalCardView(approval: risky, hostExecution: exec)
            ChatToolApprovalCardView(approval: install, hostExecution: exec)
            Spacer(minLength: 0)
        }
            .padding(16)
            .frame(width: size.width, height: size.height, alignment: .topLeading)
            .background(theme.palette.background)
            .foregroundStyle(theme.palette.text)
            .tint(theme.palette.accent)
            .environment(ctx)
            .environment(\.vesperTheme, theme)
            .environment(\.colorScheme, dark ? .dark : .light))
        host.frame = NSRect(origin: .zero, size: size)
        let window = NSWindow(contentRect: host.frame, styleMask: [.borderless], backing: .buffered, defer: false)
        window.contentView = host
        host.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.4))

        let rep = try #require(host.bitmapImageRepForCachingDisplay(in: host.bounds))
        host.cacheDisplay(in: host.bounds, to: rep)
        #expect(Self.distinctColors(in: rep) > 8, "the host approval cards are blank")

        if let dir = ProcessInfo.processInfo.environment["VESPER_UI_SNAPSHOT_DIR"], !dir.isEmpty {
            let url = URL(fileURLWithPath: dir, isDirectory: true)
            try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
            let png = try #require(rep.representation(using: .png, properties: [:]))
            try png.write(to: url.appendingPathComponent("host-approval-cards-\(dark ? "dark" : "light").png"))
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
