import XCTest
@testable import VesperCore

final class ChatSuggestedPromptsTests: XCTestCase {
    private func makeMessage(
        id: String,
        seq: Int,
        role: API.ChatMessage.Role,
        body: String = "Reply body",
        prompts: [API.ChatSuggestedPrompt]? = nil
    ) -> API.ChatMessage {
        API.ChatMessage(
            bodyMd: body,
            createdAt: "2026-12-03T00:00:0\(seq)Z",
            id: id,
            role: role,
            seq: seq,
            suggestedPrompts: prompts
        )
    }

    func testActiveReturnsUpToThreeForLatestIdleAssistantMessage() {
        let prompts = [
            API.ChatSuggestedPrompt(label: "Fix hash & add test", prompt: "Patch schema_migrator.go and add a test.", subtitle: "Trim SQL before sha256"),
            API.ChatSuggestedPrompt(label: "Audit store/", prompt: "Audit other startup hashes in store/."),
            API.ChatSuggestedPrompt(label: "Add drift log", prompt: "Log digest diff on startup mismatch."),
            API.ChatSuggestedPrompt(label: "Overflow item", prompt: "Should be capped to 3."),
        ]
        let msgs = [
            makeMessage(id: "u1", seq: 1, role: .user, body: "Why does FTS rebuild?"),
            makeMessage(id: "a1", seq: 2, role: .assistant, body: "Found it.", prompts: prompts),
        ]

        let active = ChatSuggestedPromptsLogic.active(
            messages: msgs,
            sessionState: .idle,
            archived: false,
            hasDraftText: false,
            hasQueuedFollowups: false,
            hasLivePlan: false,
            dismissedMessageId: nil,
            enabled: true
        )
        XCTAssertEqual(active?.messageId, "a1")
        XCTAssertEqual(active?.items.count, 3)
        XCTAssertEqual(active?.items.first?.label, "Fix hash & add test")
    }

    func testActiveSuppressionGuards() {
        let prompt = [API.ChatSuggestedPrompt(label: "Next", prompt: "Do the next step.")]
        let msgs = [
            makeMessage(id: "u1", seq: 1, role: .user),
            makeMessage(id: "a1", seq: 2, role: .assistant, prompts: prompt),
        ]

        // Disabled globally
        XCTAssertNil(ChatSuggestedPromptsLogic.active(
            messages: msgs, sessionState: .idle, archived: false, hasDraftText: false,
            hasQueuedFollowups: false, hasLivePlan: false, dismissedMessageId: nil, enabled: false
        ))
        // Running or failed session
        XCTAssertNil(ChatSuggestedPromptsLogic.active(
            messages: msgs, sessionState: .running, archived: false, hasDraftText: false,
            hasQueuedFollowups: false, hasLivePlan: false, dismissedMessageId: nil, enabled: true
        ))
        XCTAssertNil(ChatSuggestedPromptsLogic.active(
            messages: msgs, sessionState: .failed, archived: false, hasDraftText: false,
            hasQueuedFollowups: false, hasLivePlan: false, dismissedMessageId: nil, enabled: true
        ))
        // Archived, typing, sending in-flight, queued followups, live plan, dismissed
        XCTAssertNil(ChatSuggestedPromptsLogic.active(
            messages: msgs, sessionState: .idle, archived: true, hasDraftText: false,
            hasQueuedFollowups: false, hasLivePlan: false, dismissedMessageId: nil, enabled: true
        ))
        XCTAssertNil(ChatSuggestedPromptsLogic.active(
            messages: msgs, sessionState: .idle, archived: false, hasDraftText: true,
            hasQueuedFollowups: false, hasLivePlan: false, dismissedMessageId: nil, enabled: true
        ))
        XCTAssertNil(ChatSuggestedPromptsLogic.active(
            messages: msgs, sessionState: .idle, archived: false, isSending: true,
            hasQueuedFollowups: false, hasLivePlan: false, dismissedMessageId: nil, enabled: true
        ))
        XCTAssertNil(ChatSuggestedPromptsLogic.active(
            messages: msgs, sessionState: .idle, archived: false, hasDraftText: false,
            hasQueuedFollowups: true, hasLivePlan: false, dismissedMessageId: nil, enabled: true
        ))
        XCTAssertNil(ChatSuggestedPromptsLogic.active(
            messages: msgs, sessionState: .idle, archived: false, hasDraftText: false,
            hasQueuedFollowups: false, hasLivePlan: true, dismissedMessageId: nil, enabled: true
        ))
        XCTAssertNil(ChatSuggestedPromptsLogic.active(
            messages: msgs, sessionState: .idle, archived: false, hasDraftText: false,
            hasQueuedFollowups: false, hasLivePlan: false, dismissedMessageId: "a1", enabled: true
        ))

        // Older assistant reply superseded by user message
        let withFollowupUser = msgs + [makeMessage(id: "u2", seq: 3, role: .user)]
        XCTAssertNil(ChatSuggestedPromptsLogic.active(
            messages: withFollowupUser, sessionState: .idle, archived: false, hasDraftText: false,
            hasQueuedFollowups: false, hasLivePlan: false, dismissedMessageId: nil, enabled: true
        ))

        // Reply already containing a choices or ask fence
        let withChoices = [
            makeMessage(id: "u1", seq: 1, role: .user),
            makeMessage(id: "a1", seq: 2, role: .assistant, body: "Pick:\n\n```choices\nWhich?\n- A\n- B\n```", prompts: prompt),
        ]
        XCTAssertNil(ChatSuggestedPromptsLogic.active(
            messages: withChoices, sessionState: .idle, archived: false, hasDraftText: false,
            hasQueuedFollowups: false, hasLivePlan: false, dismissedMessageId: nil, enabled: true
        ))
    }

    func testSubtitlePreviewPrefersSubtitleElseDistinctPrompt() {
        let explicit = API.ChatSuggestedPrompt(label: "Fix hash", prompt: "Patch schema_migrator.go", subtitle: "Trim SQL before sha256")
        XCTAssertEqual(ChatSuggestedPromptsLogic.subtitlePreview(for: explicit), "Trim SQL before sha256")

        let promptFallback = API.ChatSuggestedPrompt(label: "Audit hashes", prompt: "Check every other resource hash in store/")
        XCTAssertEqual(ChatSuggestedPromptsLogic.subtitlePreview(for: promptFallback), "Check every other resource hash in store/")

        let identical = API.ChatSuggestedPrompt(label: "Run tests", prompt: "Run tests")
        XCTAssertNil(ChatSuggestedPromptsLogic.subtitlePreview(for: identical))
    }

    func testStreamingHidesFollowupsFenceWithoutPlaceholder() {
        let partialOpener = ChatStreamingMarkdownLogic.prepareForDisplay("Found it.\n\n```fol")
        XCTAssertEqual(partialOpener.markdown, "Found it.")
        XCTAssertNil(partialOpener.pendingRichBlock)

        let unclosed = ChatStreamingMarkdownLogic.prepareForDisplay("Found it.\n\n```followups\n- Fix hash | Trim SQL | Patch it")
        XCTAssertEqual(unclosed.markdown, "Found it.")
        XCTAssertNil(unclosed.pendingRichBlock)

        let closed = ChatStreamingMarkdownLogic.prepareForDisplay("Found it.\n\n```followups\n- Fix hash | Trim SQL | Patch it\n```")
        XCTAssertEqual(closed.markdown, "Found it.")
        XCTAssertNil(closed.pendingRichBlock)

        let segments = ChatTranscriptLogic.parseSegments("Found it.\n\n```followups\n- Fix hash | Trim SQL | Patch it\n```")
        XCTAssertEqual(segments.count, 1)
        if case .markdown(let text) = segments.first {
            XCTAssertEqual(text, "Found it.")
        } else {
            XCTFail("Expected single markdown segment, got \(segments)")
        }
    }

    func testTypographyFollowsBothInterfaceAndContentTextScales() {
        let baseTheme = ThemeTokens(mode: .dark, textSize: "default", contentTextScale: 1.0)
        XCTAssertEqual(ChatSuggestedPromptsTypography.effectiveScale(for: baseTheme), 1.0, accuracy: 0.001)
        XCTAssertEqual(ChatSuggestedPromptsTypography.titleFontSize(scale: 1.0), 13.5, accuracy: 0.001)
        XCTAssertEqual(ChatSuggestedPromptsTypography.subtitleFontSize(scale: 1.0), 12.0, accuracy: 0.001)

        // Interface text size scaled up (e.g. Larger = 125%)
        let interfaceLarge = ThemeTokens(mode: .dark, textSize: "larger", contentTextScale: 1.0)
        let interfaceScale = ChatSuggestedPromptsTypography.effectiveScale(for: interfaceLarge)
        XCTAssertEqual(interfaceScale, 1.25, accuracy: 0.001)
        XCTAssertGreaterThan(ChatSuggestedPromptsTypography.titleFontSize(scale: interfaceScale), 16.0)
        XCTAssertGreaterThan(ChatSuggestedPromptsTypography.subtitleFontSize(scale: interfaceScale), 14.5)

        // Content text size scaled up independently (e.g. 135% chat reading scale)
        let contentLarge = ThemeTokens(mode: .dark, textSize: "default", contentTextScale: 1.35)
        let contentScale = ChatSuggestedPromptsTypography.effectiveScale(for: contentLarge)
        XCTAssertEqual(contentScale, 1.35, accuracy: 0.001)
        XCTAssertEqual(ChatSuggestedPromptsTypography.titleFontSize(scale: contentScale), 18.0, accuracy: 0.001)

        // Scaled down (Small interface = 92%) still shrinks cleanly
        let interfaceSmall = ThemeTokens(mode: .dark, textSize: "small", contentTextScale: 1.0)
        XCTAssertEqual(ChatSuggestedPromptsTypography.effectiveScale(for: interfaceSmall), 0.92, accuracy: 0.001)

        // Both scaled up uses the larger scale so prompts stay readable beside scaled chat prose
        let bothLarge = ThemeTokens(mode: .dark, textSize: "large", contentTextScale: 1.30)
        XCTAssertEqual(ChatSuggestedPromptsTypography.effectiveScale(for: bothLarge), 1.30, accuracy: 0.001)

        // Both scaled down uses the smaller scale
        let bothSmall = ThemeTokens(mode: .dark, textSize: "small", contentTextScale: 0.85)
        XCTAssertEqual(ChatSuggestedPromptsTypography.effectiveScale(for: bothSmall), 0.85, accuracy: 0.001)
    }
}
