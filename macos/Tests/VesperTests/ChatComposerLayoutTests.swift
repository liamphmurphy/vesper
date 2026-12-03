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
            loopSeconds: 5,
            name: "Judy",
            repos: [repoUrl],
            revealPace: .auto,
            revision: 1,
            stateMedia: API.PersonaStateMediaSummary(generating: false, headUrl: nil, loops: [:]),
            stateMediaEnabled: false,
            tone: .playful,
            updatedAt: "2026-11-01T00:00:00Z",
            voice: API.PersonaVoice(mode: .off, name: "", style: ""),
            work: .none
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
            // Wide composer keeps the centered maxWidth 860 spine (card 860 - 24 inner = 836).
            #expect(wideEditor.width >= 820 && wideEditor.width <= 860)
            #expect(wideEditor.minX > 0)
            #expect(wideEditor.maxX < wideWidth)
        }
    }

    @Test("composer with suggested follow-up prompts rail fits cleanly in both wide and docked layouts")
    func composerWithSuggestedPromptsRailFitsWideAndDocked() throws {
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
        let (_, wideEditor, wideControls, wideWindow) = mountComposer(width: wideWidth, docked: false, messages: messages)
        withExtendedLifetime(wideWindow) {
            #expect(wideEditor.minX > 0 && wideEditor.maxX < wideWidth)
            for frame in wideControls where frame.width > 0 && frame.height > 0 {
                #expect(frame.minX >= -0.5)
                #expect(frame.maxX <= wideWidth + 0.5)
            }
        }

        let dockedWidth: CGFloat = 360
        let (_, dockedEditor, dockedControls, dockedWindow) = mountComposer(width: dockedWidth, docked: true, messages: messages)
        withExtendedLifetime(dockedWindow) {
            #expect(dockedEditor.minX >= 0 && dockedEditor.maxX <= dockedWidth + 0.5)
            for frame in dockedControls where frame.width > 0 && frame.height > 0 {
                #expect(frame.minX >= -0.5)
                #expect(frame.maxX <= dockedWidth + 0.5)
            }
        }
    }
}
