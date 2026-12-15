import AppKit
import SwiftUI
import Testing
import VesperCore
@testable import Vesper

/// Renders Mission Control's triage queue and a Space's work board from fixture data, offscreen.
///
/// Set `VESPER_UI_SNAPSHOT_DIR` to keep the PNGs and look at them:
/// `mac -e VESPER_UI_SNAPSHOT_DIR=.build/ui --pull macos/.build/ui swift test --package-path macos --filter TriageAndSpaceRender`
@MainActor
@Suite("TriageAndSpaceRender")
struct TriageAndSpaceRenderTests {
    private static let repo = "https://github.com/liamphmurphy/vesper.git"

    private static func chat(
        _ id: String,
        title: String,
        persona: String = "Judy",
        state: API.ChatState = .idle,
        spaceName: String? = "Vesper",
        at: String = "2026-12-06T11:40:00Z",
        preview: String? = nil
    ) -> API.ChatSession {
        API.ChatSession(
            agent: API.AgentRef(colorIndex: 1, handle: persona.lowercased(), id: "agent-\(persona)", name: persona),
            archived: false,
            contextTokens: 41_000,
            createdAt: at,
            harness: API.Harness(rawValue: "claude"),
            id: id,
            lastMessageAt: at,
            messageCount: 6,
            model: "claude-opus",
            persona: API.PersonaSummary(color: "#0a84ff", id: "p-\(persona.lowercased())", name: persona),
            preview: preview,
            repoUrl: repo,
            revision: 1,
            space: spaceName.map {
                API.ChatSpaceRef(color: API.ChatSpaceColor(rawValue: "blue"), hasInstructions: true, id: "sp-1", name: $0, sourceCount: 3, spaceMemory: true)
            },
            state: state,
            title: title,
            unread: 0,
            updatedAt: at
        )
    }

    // MARK: Mission Control

    @Test("Mission Control lays out the triage queue with lanes, a detail pane and the key bar")
    func rendersTriageQueue() throws {
        let store = QueryStore(client: nil)
        store.setData(API.ListInboxResponse(items: [
            API.InboxItem(
                chatId: "c-merge", createdAt: "2026-12-06T11:56:00Z", href: "/chat/c-merge", id: "q1",
                kind: .question, needsYou: true, read: false, resolved: false,
                spaceId: "sp-1", summary: "Merge conflict in PRDiffView.swift",
                title: "Judy asks: keep your PRDiffView or main's?"
            ),
            API.InboxItem(
                createdAt: "2026-12-04T10:00:00Z", href: "/inbox", id: "cap1", kind: .mention, needsYou: false,
                read: false, resolved: false, summary: "Mentioned you in the Vesper space",
                title: "Idea: a weekly review workflow"
            ),
        ]), for: API.listInbox())
        store.setData(API.ListChatsResponse(chats: [
            Self.chat("c-run1", title: "PR Workbench focus reader", state: .running),
            Self.chat("c-run2", title: "Umbra session 14 prep", persona: "Elminster", state: .running, spaceName: "Umbra"),
        ], hasMore: false), for: API.listChats(archived: false))
        store.setData(MissionPushRequestsResponse(requests: [
            MissionPushRequest(
                id: "push-1", chatId: "c-push", chatTitle: "Triage queue", repository: Self.repo,
                branch: "feat/triage-queue", baseBranch: "main", title: "Push feat/triage-queue and open the PR",
                state: .pending, createdAt: "2026-12-06T11:54:00Z",
                persona: API.PersonaSummary(color: "#0a84ff", id: "p-judy", name: "Judy")
            ),
        ]), for: MissionAPI.listPendingPushRequests())
        store.setData(PendingKnowledgeReviewsResponse(reviews: [
            PendingKnowledgeReview(
                id: "rev-1", pageId: "page-1", pageTitle: "PR Workbench: Focus Reader decision",
                pagePath: "Decisions/2026-12-06 PR Workbench", note: "Iris tightened the wording",
                createdAt: "2026-12-06T11:00:00Z"
            ),
        ]), for: KnowledgeAPI.listPendingReviews())
        store.setData(API.MailTriageLogList(entries: [
            API.MailTriageLogEntry(
                action: .move, createdAt: "2026-12-06T11:52:00Z", dryRun: false, fromEmail: "digest@news.example",
                fromName: "Weekly digest", id: "m1", imapUid: 7, messageId: "<m1>", reason: "Newsletter",
                sourceFolder: "INBOX", subject: "This week in Swift", targetFolder: "Newsletters", tier: .rule
            ),
        ]), for: API.listMailTriageLog(limit: 100))

        let rep = try render(Route(screen: .mission, path: "/mission", params: [:]), store: store)
        #expect(Self.distinctColors(in: rep, xRange: 0.03...0.45) > 8, "the queue is blank")
        #expect(Self.distinctColors(in: rep, xRange: 0.55...0.97) > 8, "the detail pane is blank")
        try Self.keep(rep, as: "mission-triage.png")
    }

    // MARK: Space work board

    @Test("A Space lays out its work board beside the Context panel")
    func rendersSpaceBoard() throws {
        let store = QueryStore(client: nil)
        let spaceId = "sp-1"
        let space = API.ChatSpace(
            chatCount: 6, color: API.ChatSpaceColor(rawValue: "blue"), connectorIds: [], coordinatorChatId: "c-coord",
            createdAt: "2026-11-01T00:00:00Z",
            description: "Native macOS app", id: spaceId, inlineTokens: 0,
            instructions: "Any work I request should end in a PR; don't wait for me to ask.",
            knowledgeCount: 5, memoryCount: 4, name: "Vesper",
            persona: API.ChatSpacePersonaRef(color: "#0a84ff", id: "p-judy", name: "Judy"), personaId: "p-judy",
            prGates: PRGateConfigDisplay.presetPolicy(.standard),
            repoCount: 1, sourceCount: 3, spaceMemory: true,
            updatedAt: "2026-12-06T11:00:00Z"
        )
        store.setData(space, for: API.getChatSpace(spaceId: spaceId))
        store.setData(.init(spaces: [space]), for: API.listChatSpaces())
        let chats = API.ListChatsResponse(chats: [
            Self.chat("c-wait", title: "PR Workbench focus reader", at: "2026-12-06T11:56:00Z"),
            Self.chat("c-run", title: "Triage queue + Spaces mockups", state: .running, at: "2026-12-06T11:58:00Z"),
            Self.chat("c-review", title: "Chat tables as cards", at: "2026-12-05T12:00:00Z"),
            Self.chat("c-talk", title: "Which apps need a UI rework next?", at: "2026-12-06T11:40:00Z", preview: "Mockups drafted for Mission Control and Spaces"),
        ], hasMore: false)
        store.setData(chats, for: SpacesLogic.spaceChatsRequest(spaceId: spaceId))
        store.setData(chats, for: SpacesLogic.allSpaceChatsRequest)
        store.setData(API.SpaceCoordinatorThreadsResponse(
            activeCount: 1, defaultTier: .standard, maxParallel: 3, spaceId: spaceId,
            threads: [
                Self.thread("c-wait", "PR Workbench focus reader", state: .waitingOnYou, pendingApprovals: 1, at: "2026-12-06T11:56:00Z"),
                Self.thread("c-run", "Triage queue + Spaces mockups", state: .working, chatState: .running, at: "2026-12-06T11:58:00Z"),
                Self.thread("c-review", "Chat tables as cards", state: .readyForReview, prNumber: 868, prState: "open", at: "2026-12-05T12:00:00Z"),
            ]
        ), for: API.listChatSpaceCoordinatorThreads(spaceId: spaceId))
        store.setData(API.ListChatSpaceTasksResponse(tasks: [
            API.ChatSpaceTask(createdAt: "2026-12-06T00:00:00Z", done: false, id: "t1", notes: "", position: 0, spaceId: spaceId, title: "Expandable hidden-lines gap in the PR diff", updatedAt: "2026-12-06T00:00:00Z"),
            API.ChatSpaceTask(createdAt: "2026-12-06T00:00:00Z", done: false, id: "t2", notes: "", position: 1, spaceId: spaceId, title: "Light-theme pass on the PR focus reader", updatedAt: "2026-12-06T00:00:00Z"),
        ]), for: API.listChatSpaceTasks(spaceId: spaceId))

        let route = Route(screen: .spaceDetail, path: "/spaces/\(spaceId)", params: ["id": spaceId])
        let directory = try render(Route(screen: .spacesHome, path: "/spaces", params: [:]), store: store)
        #expect(Self.distinctColors(in: directory, xRange: 0.15...0.50) > 8)
        try Self.keep(directory, as: "spaces-home.png")
        let overview = try render(route, store: store)
        try Self.keep(overview, as: "space-overview.png")
        let rep = try render(route, store: store, showContext: true)
        #expect(Self.distinctColors(in: rep, xRange: 0.03...0.70) > 8, "the work board is blank")
        #expect(Self.distinctColors(in: rep, xRange: 0.80...0.97) > 8, "the Context panel is blank")
        try Self.keep(rep, as: "space-board.png")
    }

    private static func thread(
        _ chatId: String,
        _ title: String,
        state: API.SpaceCoordinatorState,
        chatState: API.ChatState = .idle,
        pendingApprovals: Int = 0,
        prNumber: Int? = nil,
        prState: String? = nil,
        at: String
    ) -> API.SpaceCoordinatorThread {
        API.SpaceCoordinatorThread(
            branches: ["feat/\(chatId)"], chatId: chatId, chatState: chatState, coordinatorState: state,
            createdAt: "2026-12-01T00:00:00Z", harness: "claude", model: "opus", pendingApprovals: pendingApprovals,
            personaId: "p-judy", personaName: "Judy", prNumber: prNumber, prState: prState, tainted: false,
            tier: .standard, title: title, tokenBudgetCap: 200_000, tokensUsed: 41_000, updatedAt: at
        )
    }

    // MARK: Rendering

    private struct Route {
        var screen: NativeScreen
        var path: String
        var params: [String: String]
    }

    private func render(_ route: Route, store: QueryStore, showContext: Bool = false) throws -> NSBitmapImageRep {
        let context = NativeScreenContext(
            match: NativeRouteMatch(screen: route.screen, path: route.path, params: route.params),
            store: store
        ) { _, _ in }
        let theme = ThemeTokens(mode: .dark)
        let size = NSSize(width: 1440, height: 900)
        let defaults = try #require(UserDefaults(suiteName: "TriageAndSpaceRender.\(route.screen)"))

        let key = SpaceBoardLogic.contextPanelOpenDefaultsKey
        if showContext { defaults.set(true, forKey: key) }
        defer { defaults.removeObject(forKey: key) }
        let root: AnyView = switch route.screen {
        case .mission: AnyView(MissionControlScreen())
        case .spacesHome: AnyView(SpacesHomeScreen())
        default: AnyView(SpaceScreen())
        }
        let host = NSHostingView(rootView: root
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
