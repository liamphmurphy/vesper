import AppKit
import SwiftUI
import Testing
import VesperCore
@testable import Vesper

/// Renders the host-switch proposal card offscreen (set `VESPER_UI_SNAPSHOT_DIR` to keep the PNG).
@MainActor
@Suite("ChatExecutionRender")
struct ChatExecutionRenderTests {
    private func render(_ mode: ColorMode, state: API.ExecutionBackendProposal.State, name: String) throws {
        let node = API.HostNode(hostname: "mbp", id: "node-1", name: "This Mac", online: true, os: "darwin")
        let proposal = API.ExecutionBackendProposal(
            approvalMode: .prompt,
            backend: .host,
            chatId: "chat-1",
            createdAt: "2026-12-10T16:00:00Z",
            hostNode: node,
            id: "prop-1",
            reason: "I need to run the iOS simulator and read ~/Library/Developer to reproduce the crash.",
            state: state
        )
        let theme = ThemeTokens(mode: mode)
        let ctx = NativeScreenContext(
            match: NativeRouteMatch(screen: .chatDetail, path: "/chat/chat-1", params: ["id": "chat-1"]),
            store: QueryStore(client: nil)
        ) { _, _ in }
        let size = NSSize(width: 560, height: 480)
        let host = NSHostingView(rootView: ChatExecutionProposalCardView(chatId: "chat-1", proposal: proposal)
            .padding(16)
            .frame(width: size.width, height: size.height, alignment: .topLeading)
            .background(theme.palette.background)
            .foregroundStyle(theme.palette.text)
            .environment(ctx)
            .environment(\.vesperTheme, theme)
            .environment(\.colorScheme, mode == .dark ? .dark : .light))
        host.frame = NSRect(origin: .zero, size: size)
        let window = NSWindow(contentRect: host.frame, styleMask: [.borderless], backing: .buffered, defer: false)
        window.contentView = host
        host.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.3))

        let rep = try #require(host.bitmapImageRepForCachingDisplay(in: host.bounds))
        host.cacheDisplay(in: host.bounds, to: rep)
        var colors = Set<UInt32>()
        for x in stride(from: 0, to: rep.pixelsWide, by: 3) {
            for y in stride(from: 0, to: rep.pixelsHigh, by: 3) {
                if let c = rep.colorAt(x: x, y: y)?.usingColorSpace(.sRGB) {
                    colors.insert(UInt32(c.redComponent * 255) << 16 | UInt32(c.greenComponent * 255) << 8 | UInt32(c.blueComponent * 255))
                }
            }
        }
        #expect(colors.count > 8, "the execution proposal card is blank")

        if let dir = ProcessInfo.processInfo.environment["VESPER_UI_SNAPSHOT_DIR"], !dir.isEmpty {
            let url = URL(fileURLWithPath: dir, isDirectory: true)
            try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
            let png = try #require(rep.representation(using: .png, properties: [:]))
            try png.write(to: url.appendingPathComponent(name))
        }
    }

    @Test("Pending host proposal card renders in light and dark")
    func rendersPending() throws {
        try render(.light, state: .pending, name: "execution-proposal-light.png")
        try render(.dark, state: .pending, name: "execution-proposal-dark.png")
    }

    @Test("Decided host proposal renders as a compact line")
    func rendersDecided() throws {
        try render(.light, state: .approved, name: "execution-proposal-approved.png")
    }
}
