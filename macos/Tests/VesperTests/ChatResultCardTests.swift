import AppKit
import SwiftUI
import Testing
import VesperCore
@testable import Vesper

@MainActor
@Suite("Chat result cards")
struct ChatResultCardTests {
    private func attachment(_ id: String, _ type: String = "image/png") -> API.ChatAttachment {
        API.ChatAttachment(
            contentType: type, createdAt: "2026-12-10T16:00:00Z", filename: id,
            id: id, sizeBytes: 1024, source: .generated
        )
    }

    @Test func sourcesStartCollapsedAtOneRow() {
        let context = NativeScreenContext(
            match: NativeRouteMatch(screen: .chat, path: "/chat/test"),
            store: QueryStore(client: nil)
        ) { _, _ in }
        let sources = (1...8).map { (index: Int) in
            ChatListedSource(title: "Source \(index)", url: "https://example.org/\(index)", number: index)
        }
        for mode in [ColorMode.light, .dark] {
            let host = NSHostingView(rootView: ChatSourcesChipsView(sources: sources, citations: [])
                .environment(context)
                .environment(\.vesperTheme, ThemeTokens(mode: mode))
                .frame(width: 420)
                .fixedSize(horizontal: false, vertical: true))
            #expect(abs(host.fittingSize.height - 24) < 1)
        }
    }

    @Test func mixedAttachmentsKeepDistinctPreviewOrder() {
        let results = ChatAttachmentResults([
            attachment("first.pdf", "application/pdf"), attachment("b.png"),
            attachment("second.txt", "text/plain"), attachment("a.jpeg", "IMAGE/JPEG"),
            attachment("b.png"), attachment("first.pdf", "application/pdf"),
        ])
        #expect(results.images.map(\.id) == ["b.png", "a.jpeg"])
        #expect(results.files.map(\.id) == ["first.pdf", "second.txt"])
        let previews = ChatAttachmentResults.previewItems(results.images) { URL(string: "https://example.org" + $0) }
        #expect(previews.map(\.title) == ["b.png", "a.jpeg"])
        #expect(previews.last?.url == "https://example.org/api/v1/chat-attachments/a.jpeg/content")
        let files = ChatAttachmentResults.previewItems(results.files) { _ in nil }
        #expect(files.first?.url == "/api/v1/chat-attachments/first.pdf/content")
        #expect(files.last?.filename == "second.txt")
        #expect(files.last?.contentType == "text/plain")
    }

    @Test func galleryRespondsToWidthAndImageCount() {
        let pair = ChatAttachmentResults([attachment("a"), attachment("b")])
        #expect(pair.columns(width: 900) == 2)
        let many = ChatAttachmentResults(pair.images + [attachment("c"), attachment("d")])
        #expect(many.columns(width: 360) == 2)
        #expect(many.columns(width: 700) == 3)
        #expect(many.columns(width: 1400) == 3)
    }

    @Test func memoryReviewDistinguishesRemovalAndUndo() {
        #expect(ChatMemoryDiffPillsView.summary(actions: [.created, .updated], undone: 0) == "2 memories saved")
        #expect(ChatMemoryDiffPillsView.summary(actions: [.forgotten], undone: 0) == "1 memory forgotten")
        #expect(ChatMemoryDiffPillsView.summary(actions: [.forgotten, .created], undone: 0) == "2 memories changed")
        #expect(ChatMemoryDiffPillsView.summary(actions: [.created], undone: 1) == "1 memory · 1 undone")
    }

    @Test func retryIdentifiesOnlyTheFailedPermissionScope() {
        #expect(ChatApprovalAction.deny.label("Deny", retrying: .deny) == "Retry · Deny")
        #expect(ChatApprovalAction.once.label("Allow once", retrying: .deny) == "Allow once")
        #expect(ChatApprovalAction.always.label("Always allow reads", retrying: .once) == "Always allow reads")
        #expect(ChatApprovalAction.allInChat.label("Allow all", retrying: .inChat) == "Allow all")
        #expect(ChatApprovalAction.inChat.label("Allow in chat", retrying: .inChat) == "Retry · Allow in chat")
    }
}

extension ChatResultCardTests {
    @Test func compactSuggestionsAndActionableApproval() throws {
        let context = NativeScreenContext(
            match: NativeRouteMatch(screen: .chatDetail, path: "/chat/test"), store: QueryStore()
        ) { _, _ in }
        let theme = ThemeTokens(mode: .dark)
        let prompts = ["Show the diff", "Explain the tests", "Compare layouts"]
        let rail = ChatSuggestedPromptsRailView(
            items: prompts.map { .init(label: $0, prompt: $0) }, clickAction: .send, docked: false,
            disabled: false, onSend: { _ in }, onPrefill: { _ in }, onDismiss: {}
        )
        let chips = NSHostingView(rootView: rail.frame(width: 690).environment(\.vesperTheme, theme))
        #expect(chips.fittingSize.height <= 34)

        let approval = API.Approval(
            actionDetail: [:], actionSummary: "Save the images to your Library?",
            agent: .init(colorIndex: 0, handle: "judy", id: "agent", name: "Judy"),
            brokered: false, createdAt: "2026-12-10T16:00:00Z", id: "permission",
            riskSummary: "Create a collection with three originals.", runId: "run", scope: "library", state: .pending
        )
        let panel = ChatToolApprovalCardView(approval: approval)
        let host = NSHostingView(rootView: panel.frame(width: 340).environment(context).environment(\.vesperTheme, theme))
        #expect(host.fittingSize.height > 80, "A pending approval must expose the decision and controls")
        guard let dir = ProcessInfo.processInfo.environment["VESPER_UI_SNAPSHOT_DIR"], !dir.isEmpty else { return }
        let preview = NSHostingView(rootView: VStack(alignment: .leading, spacing: 10) {
            ChatAttachmentResultsView(attachments: [attachment("Palette.pdf", "application/pdf"), attachment("Notes.txt", "text/plain")])
            ChatSourcesChipsView(sources: [.init(title: "Guide", url: "https://example.org")], citations: [])
            panel
            rail
        }
        .padding()
        .frame(width: 710)
        .background(theme.palette.background)
        .environment(\.colorScheme, .dark)
        .environment(\.vesperTheme, theme)
        .environment(context))
        preview.frame.size = preview.fittingSize
        preview.layoutSubtreeIfNeeded()
        let rep = try #require(preview.bitmapImageRepForCachingDisplay(in: preview.bounds))
        preview.cacheDisplay(in: preview.bounds, to: rep)
        let png = try #require(rep.representation(using: .png, properties: [:]))
        let url = URL(fileURLWithPath: dir, isDirectory: true)
        try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
        try png.write(to: url.appendingPathComponent("chat-results.png"))
    }
}
