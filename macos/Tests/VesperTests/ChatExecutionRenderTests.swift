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

    private func renderView<V: View>(
        _ view: V,
        mode: ColorMode,
        size: NSSize,
        context: NativeScreenContext,
        snapshotName: String? = nil
    ) throws -> NSBitmapImageRep {
        let theme = ThemeTokens(mode: mode)
        let host = NSHostingView(rootView: view
            .padding(12)
            .frame(width: size.width, height: size.height, alignment: .center)
            .background(theme.palette.background)
            .foregroundStyle(theme.palette.text)
            .environment(context)
            .environment(\.vesperTheme, theme)
            .environment(\.colorScheme, mode == .dark ? .dark : .light))
        host.frame = NSRect(origin: .zero, size: size)
        let window = NSWindow(contentRect: host.frame, styleMask: [.borderless], backing: .buffered, defer: false)
        window.contentView = host
        host.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.3))

        let rep = try #require(host.bitmapImageRepForCachingDisplay(in: host.bounds))
        host.cacheDisplay(in: host.bounds, to: rep)

        if let snapshotName,
           let dir = ProcessInfo.processInfo.environment["VESPER_UI_SNAPSHOT_DIR"], !dir.isEmpty {
            let url = URL(fileURLWithPath: dir, isDirectory: true)
            try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
            let png = try #require(rep.representation(using: .png, properties: [:]))
            try png.write(to: url.appendingPathComponent(snapshotName))
        }
        return rep
    }

    private static func amberPixelCount(in rep: NSBitmapImageRep) -> Int {
        var count = 0
        for x in 0..<rep.pixelsWide {
            for y in 0..<rep.pixelsHigh {
                if let c = rep.colorAt(x: x, y: y)?.usingColorSpace(.sRGB) {
                    if c.redComponent - c.blueComponent > 0.20, c.redComponent > 0.45 {
                        count += 1
                    }
                }
            }
        }
        return count
    }

    private static func distinctColorCount(in rep: NSBitmapImageRep) -> Int {
        var colors = Set<UInt32>()
        for x in stride(from: 0, to: rep.pixelsWide, by: 2) {
            for y in stride(from: 0, to: rep.pixelsHigh, by: 2) {
                if let c = rep.colorAt(x: x, y: y)?.usingColorSpace(.sRGB) {
                    colors.insert(UInt32(c.redComponent * 255) << 16 | UInt32(c.greenComponent * 255) << 8 | UInt32(c.blueComponent * 255))
                }
            }
        }
        return colors.count
    }

    private static func makeSession(chatId: String = "chat-1") -> API.ChatSession {
        API.ChatSession(
            agent: API.AgentRef(colorIndex: 1, handle: "iris", id: "agent-iris", name: "Iris"),
            archived: false,
            contextTokens: 1200,
            createdAt: "2026-12-10T16:00:00Z",
            harness: API.Harness(rawValue: "claude"),
            id: chatId,
            lastMessageAt: "2026-12-10T16:00:00Z",
            messageCount: 2,
            model: "claude-opus",
            revision: 1,
            state: .idle,
            title: "Install Firefox",
            unread: 0,
            updatedAt: "2026-12-10T16:00:00Z"
        )
    }

    @Test("Header execution pill renders in HostTone amber when backend is host")
    func headerPillRendersAmberForHost() throws {
        let node = API.HostNode(hostname: "mbp", id: "node-1", name: "This Mac", online: true, os: "darwin")
        let exec = API.ChatExecution(
            approvalMode: .prompt,
            backend: .host,
            containedRunIds: [],
            hostNode: node,
            hostNodes: [node],
            hostRunIds: [],
            hostToolAllows: [],
            locked: false,
            override: .host,
            spaceDefault: .microvm,
            waitingForHost: false
        )
        let store = QueryStore(client: nil)
        store.setData(exec, for: API.getChatExecution(id: "chat-1"))
        let ctx = NativeScreenContext(
            match: NativeRouteMatch(screen: .chatDetail, path: "/chat/chat-1", params: ["id": "chat-1"]),
            store: store
        ) { _, _ in }
        let session = Self.makeSession(chatId: "chat-1")

        for mode in [ColorMode.dark, ColorMode.light] {
            let suffix = mode == .dark ? "dark" : "light"
            let rep = try renderView(
                ChatExecutionHeaderPill(session: session),
                mode: mode,
                size: NSSize(width: 220, height: 60),
                context: ctx,
                snapshotName: "execution-header-pill-host-\(suffix).png"
            )
            #expect(Self.amberPixelCount(in: rep) > 40, "expected host header pill to render with amber HostTone in \(suffix) mode")

            // Side-by-side comparison with HostBadgeView for visual inspection.
            _ = try renderView(
                HStack(spacing: 12) {
                    ChatExecutionHeaderPill(session: session)
                    HostBadgeView()
                },
                mode: mode,
                size: NSSize(width: 300, height: 60),
                context: ctx,
                snapshotName: "execution-header-vs-badge-\(suffix).png"
            )
        }

        // Neutral microVM pill should render without amber pixels.
        let vmExec = API.ChatExecution(
            approvalMode: .prompt,
            backend: .microvm,
            containedRunIds: [],
            hostNodes: [node],
            hostRunIds: [],
            hostToolAllows: [],
            locked: false,
            spaceDefault: .microvm,
            waitingForHost: false
        )
        store.setData(vmExec, for: API.getChatExecution(id: "chat-1"))
        let vmRep = try renderView(
            ChatExecutionHeaderPill(session: session),
            mode: .dark,
            size: NSSize(width: 220, height: 60),
            context: ctx,
            snapshotName: "execution-header-pill-microvm-dark.png"
        )
        #expect(Self.amberPixelCount(in: vmRep) == 0, "expected microVM header pill to stay neutral")
        #expect(Self.distinctColorCount(in: vmRep) > 4, "expected microVM header pill to render visibly")
    }

    @Test("Composer accessory does not show a host pill when not waiting for host")
    func composerAccessoryHidesStragglingHostPill() throws {
        let node = API.HostNode(hostname: "mbp", id: "node-1", name: "This Mac", online: true, os: "darwin")
        let exec = API.ChatExecution(
            approvalMode: .prompt,
            backend: .host,
            containedRunIds: [],
            hostNode: node,
            hostNodes: [node],
            hostRunIds: [],
            hostToolAllows: [],
            locked: false,
            override: .host,
            spaceDefault: .microvm,
            waitingForHost: false
        )
        let store = QueryStore(client: nil)
        store.setData(exec, for: API.getChatExecution(id: "chat-1"))
        let ctx = NativeScreenContext(
            match: NativeRouteMatch(screen: .chatDetail, path: "/chat/chat-1", params: ["id": "chat-1"]),
            store: store
        ) { _, _ in }

        let rep = try renderView(
            ChatExecutionComposerAccessory(chatId: "chat-1", onCancelMessage: {}),
            mode: .dark,
            size: NSSize(width: 300, height: 60),
            context: ctx
        )
        #expect(Self.distinctColorCount(in: rep) == 1, "expected no composer host chip when waitingForHost is false")
    }
}
