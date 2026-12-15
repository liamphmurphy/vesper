import AppKit
import SwiftUI
import Testing
import VesperCore
@testable import Vesper

@MainActor
@Suite("ChatComposerLayout")
struct ChatComposerLayoutTests {
    private struct ComposerHost: View {
        let width: CGFloat
        let docked: Bool
        let session: API.ChatSession?
        let persona: API.Persona
        let harnessModels: [API.ChatHarnessModels]
        let harnesses: [API.HarnessActivity]
        let repositories: [API.RepositoryEntry]
        let context: NativeScreenContext

        @State private var selectedHarness: API.Harness? = .claudeCode
        @State private var selectedModel: String? = "opus-5.5"
        @State private var selectedEffort: API.ChatEffort? = .high
        @State private var selectedRepoUrl: String?

        init(
            width: CGFloat,
            docked: Bool,
            session: API.ChatSession?,
            persona: API.Persona,
            harnessModels: [API.ChatHarnessModels],
            harnesses: [API.HarnessActivity],
            repositories: [API.RepositoryEntry],
            initialRepoUrl: String?,
            context: NativeScreenContext
        ) {
            self.width = width
            self.docked = docked
            self.session = session
            self.persona = persona
            self.harnessModels = harnessModels
            self.harnesses = harnesses
            self.repositories = repositories
            self._selectedRepoUrl = State(initialValue: initialRepoUrl)
            self.context = context
        }

        var body: some View {
            VStack(spacing: 0) {
                Spacer(minLength: 0)
                ChatComposerView(
                    chatId: session?.id,
                    session: session,
                    personas: [persona],
                    activePersona: persona,
                    harnessModels: harnessModels,
                    harnesses: harnesses,
                    workflows: [],
                    repositories: repositories,
                    selectedHarness: $selectedHarness,
                    selectedModel: $selectedModel,
                    selectedEffort: $selectedEffort,
                    selectedRepoUrl: $selectedRepoUrl,
                    onSelectNewChatPersona: { _ in },
                    onSend: { _ in nil },
                    onCancel: {},
                    onSetRepository: { _ in nil },
                    onCompact: { _ in nil },
                    onStartWorkflow: { _, _ in nil },
                    onStartMusic: { _ in nil },
                    onCompare: { _, _ in nil },
                    onStartLiveVoice: {},
                    docked: docked,
                    autoFocusOnSwitch: false
                )
            }
            .frame(width: width, height: 340, alignment: .bottom)
            .environment(context)
            .environment(\.vesperTheme, ThemeTokens(mode: .dark))
        }
    }

    private func makeFixture(
        state: API.ChatState = .idle,
        repoUrl: String = "https://github.com/liamphmurphy/Vesper.git",
        repoName: String = "liamphmurphy/Vesper"
    ) -> (
        session: API.ChatSession,
        persona: API.Persona,
        harnessModels: [API.ChatHarnessModels],
        harnesses: [API.HarnessActivity],
        repositories: [API.RepositoryEntry],
        context: NativeScreenContext
    ) {
        let persona = API.Persona(
            capabilities: API.PersonaCapabilities(code: true, images: false),
            chatCount: 1,
            color: "#ff55aa",
            createdAt: "2026-11-01T00:00:00Z",
            customInstructions: "",
            id: "persona-judy",
            inChatList: true,
            isDefault: true,
            name: "Judy",
            repos: [repoUrl],
            revision: 1,
            tone: .playful,
            updatedAt: "2026-11-01T00:00:00Z",
            voice: API.PersonaVoice(mode: .off, name: "", style: "")
        )
        let session = API.ChatSession(
            agent: API.AgentRef(colorIndex: 0, handle: "judy", id: "agent-1", name: "Judy"),
            archived: false,
            createdAt: "2026-11-29T00:00:00Z",
            currentRunId: state == .running ? "run-1" : nil,
            harness: .claudeCode,
            id: "chat-side-1",
            messageCount: 2,
            model: "opus-5.5",
            repoUrl: repoUrl,
            revision: 1,
            state: state,
            title: "Finances",
            unread: 0,
            updatedAt: "2026-11-29T00:10:00Z"
        )
        let harnessModels = [
            API.ChatHarnessModels(
                available: true,
                harness: .claudeCode,
                label: "Claude Code",
                models: [
                    API.ChatModel(default: true, defaultEffort: .high, efforts: [.low, .medium, .high], id: "opus-5.5", label: "opus-5.5")
                ]
            )
        ]
        let harnesses = [
            API.HarnessActivity(
                connected: true,
                harness: "claude-code",
                label: "Claude Code",
                plan: "max",
                running: state == .running ? 1 : 0,
                usageAvailable: true,
                usageChecking: false,
                windows: [
                    API.UsageWindow(id: "five_hour", kind: .session, label: "Session", resetsAt: nil, usedPercent: 39)
                ]
            )
        ]
        let repositories = [
            API.RepositoryEntry(name: repoName, url: repoUrl)
        ]
        let store = QueryStore()
        let streams = ChatStreamStore(throttleInterval: .zero)
        let context = NativeScreenContext(
            match: NativeRouteMatch(screen: .chat, path: "/companion", params: [:], query: [:]),
            store: store,
            chatStreams: streams,
            open: { _, _ in }
        )
        return (session, persona, harnessModels, harnesses, repositories, context)
    }

    private func collectSubviews<T: NSView>(of type: T.Type, in root: NSView) -> [T] {
        var found: [T] = []
        if let match = root as? T {
            found.append(match)
        }
        for sub in root.subviews {
            found.append(contentsOf: collectSubviews(of: type, in: sub))
        }
        return found
    }

    private func mountComposer(
        width: CGFloat,
        docked: Bool = true,
        state: API.ChatState = .idle,
        repoUrl: String = "https://github.com/liamphmurphy/Vesper.git",
        repoName: String = "liamphmurphy/Vesper",
        messages: [API.ChatMessage] = []
    ) -> (host: NSView, editorScrollFrame: NSRect, controlFrames: [NSRect], window: NSWindow) {
        let f = makeFixture(state: state, repoUrl: repoUrl, repoName: repoName)
        if !messages.isEmpty {
            f.context.store.setData(
                API.ListChatMessagesResponse(hasMore: false, messages: messages),
                for: API.listChatMessages(id: f.session.id, limit: 200)
            )
        }
        let root = ComposerHost(
            width: width,
            docked: docked,
            session: f.session,
            persona: f.persona,
            harnessModels: f.harnessModels,
            harnesses: f.harnesses,
            repositories: f.repositories,
            initialRepoUrl: repoUrl,
            context: f.context
        )
        let host = NSHostingView(rootView: root)
        host.sizingOptions = []
        host.frame = NSRect(x: 0, y: 0, width: width, height: 340)
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: width, height: 340),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.contentView = host
        host.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.08))
        host.layoutSubtreeIfNeeded()

        let textViews = collectSubviews(of: ComposerNSTextView.self, in: host)
        let editorScroll = textViews.first?.enclosingScrollView
        let editorFrame = editorScroll.map { $0.convert($0.bounds, to: host) } ?? .zero
        let controls = collectSubviews(of: NSControl.self, in: host).map { $0.convert($0.bounds, to: host) }
        return (host, editorFrame, controls, window)
    }

    @Test("docked composer fits strictly inside 360pt right-rail column without horizontal clipping")
    func composerFitsInDefaultSideChatWidth() throws {
        let width: CGFloat = 360
        let (_, editorFrame, controlFrames, window) = mountComposer(width: width, docked: true)
        withExtendedLifetime(window) {
            // 360 - 20 outer padding - 20 card padding = 320pt editor width.
            #expect(editorFrame.width >= 300 && editorFrame.width <= width)
            #expect(editorFrame.minX >= 0, "Composer editor overflowed past left edge (minX=\(editorFrame.minX))")
            #expect(editorFrame.maxX <= width + 0.5, "Composer editor overflowed past right edge (maxX=\(editorFrame.maxX), width=\(width))")
            for frame in controlFrames where frame.width > 0 && frame.height > 0 {
                #expect(frame.minX >= -0.5, "Control overflowed left edge: \(frame)")
                #expect(frame.maxX <= width + 0.5, "Control overflowed right edge: \(frame) in width \(width)")
            }
        }
    }

    @Test("docked composer fits inside 280pt minimum inspector width even while running with a long repository name")
    func composerFitsInMinSideChatWidthWhileRunning() throws {
        let width: CGFloat = 280
        let (_, editorFrame, controlFrames, window) = mountComposer(
            width: width,
            docked: true,
            state: .running,
            repoUrl: "https://github.com/liamphmurphy/a-very-long-repository-name-for-side-chat-testing.git",
            repoName: "liamphmurphy/a-very-long-repository-name-for-side-chat-testing"
        )
        withExtendedLifetime(window) {
            #expect(editorFrame.width >= 220 && editorFrame.width <= width)
            #expect(editorFrame.minX >= 0, "Running composer overflowed past left edge (minX=\(editorFrame.minX))")
            #expect(editorFrame.maxX <= width + 0.5, "Running composer overflowed past right edge (maxX=\(editorFrame.maxX), width=\(width))")
            for frame in controlFrames where frame.width > 0 && frame.height > 0 {
                #expect(frame.minX >= -0.5, "Control overflowed left edge: \(frame)")
                #expect(frame.maxX <= width + 0.5, "Control overflowed right edge: \(frame) in width \(width)")
            }
        }
    }

    @Test("non-docked composer also stays inside narrow windows and expands cleanly at wide chat width")
    func nonDockedComposerScalesAcrossNarrowAndWideWidths() throws {
        let narrowWidth: CGFloat = 360
        let (_, narrowEditor, _, narrowWindow) = mountComposer(width: narrowWidth, docked: false)
        withExtendedLifetime(narrowWindow) {
            #expect(narrowEditor.minX >= 0)
            #expect(narrowEditor.maxX <= narrowWidth + 0.5)
        }

        let wideWidth: CGFloat = 920
        let (_, wideEditor, _, wideWindow) = mountComposer(width: wideWidth, docked: false)
        withExtendedLifetime(wideWindow) {
            // The full-size composer and transcript share a 768 pt column.
            #expect(wideEditor.width >= 720 && wideEditor.width <= 768)
            #expect(abs(wideEditor.midX - wideWidth / 2) < 1)
            #expect(wideEditor.minX > 0)
            #expect(wideEditor.maxX < wideWidth)
        }
    }

    private func measureSuggestedPromptsRail(
        items: [API.ChatSuggestedPrompt],
        width: CGFloat,
        docked: Bool,
        theme: ThemeTokens
    ) -> CGSize {
        let root = ChatSuggestedPromptsRailView(
            items: items,
            clickAction: .send,
            docked: docked,
            disabled: false,
            onSend: { _ in },
            onPrefill: { _ in },
            onDismiss: {}
        )
        .frame(width: width, alignment: .topLeading)
        .environment(\.vesperTheme, theme)

        let host = NSHostingView(rootView: root)
        host.frame = NSRect(x: 0, y: 0, width: width, height: 600)
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: width, height: 600),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.contentView = host
        host.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))
        host.layoutSubtreeIfNeeded()
        return withExtendedLifetime(window) {
            host.fittingSize
        }
    }

    @Test("composer stays compact when latest reply carries suggested prompts (rail lives in transcript)")
    func composerDoesNotInflateForSuggestedPrompts() throws {
        let messages = [
            API.ChatMessage(bodyMd: "Why does FTS rebuild?", createdAt: "2026-12-03T00:00:01Z", id: "m1", role: .user, seq: 1),
            API.ChatMessage(
                bodyMd: "Found the whitespace mismatch.",
                createdAt: "2026-12-03T00:00:02Z",
                id: "m2",
                role: .assistant,
                seq: 2,
                suggestedPrompts: [
                    API.ChatSuggestedPrompt(label: "Fix hash & add test", prompt: "Patch schema_migrator.go and add a cold-boot test.", subtitle: "Trim SQL before sha256"),
                    API.ChatSuggestedPrompt(label: "Audit other startup hashes", prompt: "Scan store/ for raw SQL hashes.", subtitle: "Check store/ for whitespace mismatches"),
                    API.ChatSuggestedPrompt(label: "Add drift startup warning", prompt: "Log stored vs computed digests on mismatch.", subtitle: "Log both digests on mismatch"),
                ]
            ),
        ]

        let wideWidth: CGFloat = 920
        let (_, plainEditor, _, plainWindow) = mountComposer(width: wideWidth, docked: false, messages: [])
        let (_, withPromptsEditor, _, withPromptsWindow) = mountComposer(width: wideWidth, docked: false, messages: messages)
        withExtendedLifetime((plainWindow, withPromptsWindow)) {
            #expect(abs(plainEditor.minY - withPromptsEditor.minY) < 2)
            #expect(abs(plainEditor.height - withPromptsEditor.height) < 2)
        }
    }

    @Test("suggested prompts rail lays out horizontally on wide chat, stacks in docked width, and scales with shared text settings")
    func suggestedPromptsRailAdaptsWidthAndTextScale() throws {
        let items = [
            API.ChatSuggestedPrompt(
                label: "Wire up Hardened Runtime & notarization",
                prompt: "Update build-app.sh, mac-release.yml, and mac-release-local.sh for Developer ID + notarytool.",
                subtitle: "Update build-app.sh, mac-release.yml, and mac-release-local.sh for Developer ID + notarytool"
            ),
            API.ChatSuggestedPrompt(
                label: "Migrate macOS Keychain to Data Protection",
                prompt: "Eliminate legacy login-keychain prompts in BrowserAutofill and SecretsKey.",
                subtitle: "Eliminate legacy login-keychain prompts in BrowserAutofill and SecretsKey"
            ),
            API.ChatSuggestedPrompt(
                label: "Implement direct APNs push notifications",
                prompt: "Add Go HTTP/2 APNs client, device-token registration, and iOS Needs You actions.",
                subtitle: "Add Go HTTP/2 APNs client, device-token registration, and iOS Needs You actions"
            ),
        ]

        let defaultTheme = ThemeTokens(mode: .dark, textSize: "default", contentTextScale: 1.0)
        let wideSize = measureSuggestedPromptsRail(items: items, width: 812, docked: false, theme: defaultTheme)
        let narrowWindowSize = measureSuggestedPromptsRail(items: items, width: 480, docked: false, theme: defaultTheme)
        let dockedSize = measureSuggestedPromptsRail(items: items, width: 340, docked: true, theme: defaultTheme)

        // Wide rail lays 3 cards side-by-side in one equal-height row, so it stays much shorter than stacked narrow/docked rails.
        #expect(wideSize.width <= 812.5)
        #expect(narrowWindowSize.width <= 480.5)
        #expect(narrowWindowSize.height > wideSize.height + 70 && narrowWindowSize.height < 580)
        #expect(dockedSize.width <= 340.5)
        #expect(dockedSize.height > wideSize.height + 70, "Expected 3-up wide row (\(wideSize.height)pt) to be substantially shorter than stacked docked rail (\(dockedSize.height)pt)")

        // Scaling either Interface text size OR Content text size grows the rendered rail cleanly.
        let largerInterfaceTheme = ThemeTokens(mode: .dark, textSize: "larger", contentTextScale: 1.0)
        let largerContentTheme = ThemeTokens(mode: .dark, textSize: "default", contentTextScale: 1.35)
        let interfaceScaledSize = measureSuggestedPromptsRail(items: items, width: 812, docked: false, theme: largerInterfaceTheme)
        let contentScaledSize = measureSuggestedPromptsRail(items: items, width: 812, docked: false, theme: largerContentTheme)

        #expect(interfaceScaledSize.height > wideSize.height + 10, "Expected Interface text scale (125%) to increase rail height (\(interfaceScaledSize.height) vs \(wideSize.height))")
        #expect(contentScaledSize.height > wideSize.height + 15, "Expected Content text scale (135%) to increase rail height (\(contentScaledSize.height) vs \(wideSize.height))")
    }
}

extension ChatComposerLayoutTests {
    @Test("Standalone Chat keeps the same editor while live work settles into history")
    func standaloneTurnHandoff() throws {
        let fixture = makeFixture(state: .running)
        var session = fixture.session
        session.title = "Voice note playback"
        let store = fixture.context.store
        let route = NativeRouteMatch(screen: .chatDetail, path: "/chat/\(session.id)", params: ["id": session.id], query: [:])
        let context = NativeScreenContext(match: route, store: store) { _, _ in }
        store.setData(API.PersonaList(personas: [fixture.persona]), for: API.listPersonas())
        store.setData(fixture.harnessModels, for: API.listChatModels())
        store.setData(fixture.repositories, for: API.searchRepositories())
        let start = Date().addingTimeInterval(-8)
        func timestamp(_ second: TimeInterval) -> String { start.addingTimeInterval(second).ISO8601Format() }
        let ask = API.ChatMessage(bodyMd: "Add Skip Silence. Keep it off by default.",
                                  createdAt: timestamp(0), id: "ask", role: .user, runId: "run-1", seq: 1)
        let messages = API.listChatMessages(id: session.id, limit: 200)
        store.setData(session, for: API.getChat(id: session.id))
        store.setData(API.ListChatMessagesResponse(hasMore: false, messages: [ask]), for: messages)
        let note = API.RunEvent(at: timestamp(0), payload: ["role": .string("assistant"), "text": .string("I’m checking that skipping a pause leaves bookmarks intact.")],
                                seq: 0, type: .init(rawValue: "message"))
        let call = API.RunEvent(at: timestamp(1), payload: [
            "id": .string("tests"), "tool": .string("Bash"), "input": .object(["command": .string("swift test")])
        ], seq: 1, type: .init(rawValue: "tool_call"))
        store.setData(API.RunEventList(events: [note, call]), for: ChatTurnActivity.liveEventsRequest(runId: "run-1", since: ask.createdAt))
        let theme = ThemeTokens(mode: .dark, colors: [
            "bg": "#14141C", "surface": "#1B1B26", "surface-raised": "#232330",
            "text": "#F2F1F8", "text-secondary": "#ACAEC2", "text-tertiary": "#9395AB",
            "accent": "#BDAAFF", "border": "#424256", "state-done": "#65E1BA", "text-on-accent": "#14141C"
        ])
        let host = NSHostingView(rootView: ChatScreen()
            .frame(width: 992, height: 786)
            .background(theme.palette.background)
            .environment(context)
            .environment(\.vesperTheme, theme)
            .environment(\.colorScheme, .dark))
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 992, height: 786),
                              styleMask: [.borderless], backing: .buffered, defer: false)
        window.contentView = host
        func capture(_ name: String) throws -> ComposerNSTextView {
            host.layoutSubtreeIfNeeded()
            RunLoop.main.run(until: Date().addingTimeInterval(0.4))
            host.layoutSubtreeIfNeeded()
            let editor = try #require(collectSubviews(of: ComposerNSTextView.self, in: host).first)
            if let dir = ProcessInfo.processInfo.environment["VESPER_UI_SNAPSHOT_DIR"], !dir.isEmpty {
                let url = URL(fileURLWithPath: dir, isDirectory: true)
                try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
                let rep = try #require(host.bitmapImageRepForCachingDisplay(in: host.bounds))
                host.cacheDisplay(in: host.bounds, to: rep)
                let png = try #require(rep.representation(using: .png, properties: [:]))
                try png.write(to: url.appendingPathComponent("chat-\(name).png"))
            }
            return editor
        }
        let live = try capture("running")
        let reply = API.ChatMessage(
            bodyMd: "Skip Silence is off by default. Bookmarks still use the original recording time.",
            codeChanges: [.init(additions: 1, binary: false, deletions: 1, patch: "@@ -1 +1 @@\n-old\n+new",
                                path: "VoicePlayer.swift", status: .modified, truncated: false)],
            createdAt: timestamp(8), id: "reply", role: .assistant, runId: "run-1", seq: 2
        )
        let result = API.RunEvent(at: timestamp(7), payload: [
            "id": .string("tests"), "is_error": .bool(false), "output": .string("Passed")
        ], seq: 2, type: .init(rawValue: "tool_result"))
        store.setData(API.RunEventList(events: [note, call, result]), for: API.listRunEvents(id: "run-1"))
        session.state = .idle
        store.setData(session, for: API.getChat(id: session.id))
        store.setData(API.ListChatMessagesResponse(hasMore: false, messages: [ask, reply]), for: messages)
        let finished = try capture("finished")
        #expect(live === finished)
        if let dir = ProcessInfo.processInfo.environment["VESPER_UI_SNAPSHOT_DIR"], !dir.isEmpty {
            let target = ChatChangeTarget(runId: "run-1", message: reply,
                                          window: ChatTurnActivity.turnWindows(for: [ask, reply])[reply.id])
            let panel = NSHostingView(rootView: ChatTurnChangesView(chatId: session.id, target: target, showReview: {})
                .frame(width: 360, height: 720)
                .background(theme.palette.background)
                .environment(context)
                .environment(\.vesperTheme, theme)
                .environment(\.colorScheme, .dark))
            let review = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 360, height: 720),
                                  styleMask: [.borderless], backing: .buffered, defer: false)
            review.contentView = panel
            panel.layoutSubtreeIfNeeded()
            RunLoop.main.run(until: Date().addingTimeInterval(0.2))
            let rep = try #require(panel.bitmapImageRepForCachingDisplay(in: panel.bounds))
            panel.cacheDisplay(in: panel.bounds, to: rep)
            let png = try #require(rep.representation(using: .png, properties: [:]))
            try png.write(to: URL(fileURLWithPath: dir).appendingPathComponent("chat-inspector.png"))
        }
        #expect(collectSubviews(of: MarkdownTextView.self, in: host).contains { $0.string.contains("Bookmarks") })
    }

    @Test("An active conversation leaves one flat tab strip above its own pane header",
          arguments: [false, true])
    func wholeWindow(compact: Bool) async throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let app = AppModel(dataDirectory: dir, stack: nil, devConnection: nil)
        app.openWindowsAutomatically = false
        let store = app.system.store
        let f = makeFixture(state: .idle)
        var session = f.session
        session.title = "Chat redesign mockups"
        session.effort = .high
        session.space = API.ChatSpaceRef(color: .init(rawValue: "blue"), hasInstructions: true,
                                         id: "space", name: "Vesper", sourceCount: 3, spaceMemory: true)
        let space = API.ChatSpace(
            chatCount: 1, color: .blue, connectorIds: [], createdAt: session.createdAt, description: "",
            id: "space", inlineTokens: 0, instructions: "", memoryCount: 0, name: "Vesper",
            sourceCount: 3, spaceMemory: true, updatedAt: session.updatedAt
        )
        store.setData(.init(spaces: [space]), for: API.listChatSpaces())
        let chats = API.ListChatsResponse(chats: [session], hasMore: false)
        store.setData(chats, for: SpacesLogic.spaceChatsRequest(spaceId: space.id))
        store.setData(chats, for: SpacesLogic.allSpaceChatsRequest)
        session.effectiveAutoRolloverTokens = 500_000
        let exec = API.ChatExecution(approvalMode: .prompt, backend: .microvm, containedRunIds: [],
                                     hostNodes: [], hostRunIds: [], hostToolAllows: [], locked: false,
                                     spaceDefault: .microvm, waitingForHost: false)
        store.setData(exec, for: API.getChatExecution(id: session.id))
        store.setData(session, for: API.getChat(id: session.id))
        store.setData(API.PersonaList(personas: [f.persona]), for: API.listPersonas())
        store.setData(f.harnessModels, for: API.listChatModels())
        store.setData(f.repositories, for: API.searchRepositories())
        let message = API.ChatMessage(bodyMd: "Can we fix the header and move the model next to the microphone?",
                                      createdAt: session.createdAt, id: "msg", role: .user, seq: 1)
        let files = [API.ChatCodeChange(additions: 25, binary: false, deletions: 12, path: "Header.swift",
                                        status: .modified, truncated: false)]
        let reply = API.ChatMessage(
            bodyMd: """
            **Chat now has its own header.**

            The model and effort sit beside the microphone. Attachments and persona selection stay on the left.
            """,
            codeChanges: files, createdAt: session.updatedAt, id: "reply", role: .assistant, runId: "run", seq: 2,
            suggestedPrompts: ["Show the diff", "Explain the tests", "Compare layouts"].map { .init(label: $0, prompt: $0) }
        )
        store.setData(API.ListChatMessagesResponse(hasMore: false, messages: [message, reply]),
                      for: API.listChatMessages(id: session.id, limit: 200))
        let push = API.PushRequest(auto: true, body: "", branch: "fix/header", commits: [], createdAt: session.updatedAt,
                                   draft: false, files: files, id: "push", messageId: reply.id, prNumber: 1052,
                                   prUrl: "https://example.org/pull/1052", repository: "example", runId: "run",
                                   state: .pushed, title: "Keep Chat controls in the conversation")
        store.setData(API.PushRequestList(requests: [push]), for: API.listPushRequests(id: session.id))
        let designs = ["Chat history", "Space overview"].map { title in
            API.ChatCanvasSummary(createdAt: session.createdAt, id: title, kind: .design, seq: 1,
                                  title: title, updatedAt: session.updatedAt)
        }
        store.setData(API.ChatCanvases(canvases: designs), for: API.listChatCanvases(id: session.id))
        let tab = app.makeTab(kind: .vesper, path: "/chat/\(session.id)")
        tab.state.pageMode = .dark
        tab.state.theme = ThemeTokens(mode: .dark, colors: [
            "bg": "#1E1E1E", "surface": "#262626", "surface-raised": "#2C2C2C",
            "text": "#F1F1F3", "text-secondary": "#B0B0B2", "text-tertiary": "#98989B",
            "accent": "#4197FF", "border": "#424242"
        ])
        app.settings.update { $0.tabs.layout = compact ? .compact : .separate }
        let tabs = [tab, app.makeTab(kind: .vesper, path: "/")]
        let controller = app.makeWindow(tabs: tabs)
        let window = try #require(controller.window)
        defer {
            window.close()
            for item in tabs { item.teardown() }
        }
        window.appearance = NSAppearance(named: .darkAqua)
        let root = try #require(window.contentView?.superview)
        let toolbar = try #require((window.contentViewController as? WindowRootController)?.toolbar)
        let bar = try #require(toolbar.view)
        // The test store is populated locally, with no server connection.
        collectSubviews(of: NSHostingView<OfflineView>.self, in: tab.view).forEach { $0.isHidden = true }
        window.orderFront(nil)
        for width: CGFloat in [1280, 860, 760] {
            if width == 760 {
                session.title = "Chat redesign mockups with a very long title in a narrow window"
                store.setData(session, for: API.getChat(id: session.id))
            }
            window.setContentSize(NSSize(width: width, height: 720))
            root.layoutSubtreeIfNeeded()
            try await Task.sleep(for: .milliseconds(300))
            root.layoutSubtreeIfNeeded()
            #expect(window.toolbar == nil)
            #expect(window.tabbingMode == .disallowed)
            #expect(window.titleVisibility == .hidden)
            #expect(toolbar.tabs.list.count == 2)
            #expect(toolbar.tabs.list.active === tab)
            #expect(toolbar.compact == compact)
            #expect(toolbar.pageItems.isEmpty)
            #expect(toolbar.titleMenu.isEmpty)
            #expect(bar.frame.height == ToolbarController.height)
            #expect(bar.frame.width == window.contentView?.bounds.width)
            #expect(bar.frame.minY == controller.split.view.frame.maxY)
            #expect(tab.displayTitle == session.title)
            #expect(collectSubviews(of: ComposerNSTextView.self, in: root).count == 1)
            if let destination = ProcessInfo.processInfo.environment["VESPER_UI_SNAPSHOT_DIR"], !destination.isEmpty {
                let url = URL(fileURLWithPath: destination, isDirectory: true)
                try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
                let rep = try #require(root.bitmapImageRepForCachingDisplay(in: root.bounds))
                root.cacheDisplay(in: root.bounds, to: rep)
                let png = try #require(rep.representation(using: .png, properties: [:]))
                let layout = compact ? "compact" : "standard"
                try png.write(to: url.appendingPathComponent("chat-\(layout)-\(Int(width)).png"))
            }
        }
    }
}
