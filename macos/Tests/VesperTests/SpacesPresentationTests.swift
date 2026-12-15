import Foundation
import Testing
import VesperCore
@testable import Vesper

@MainActor
@Suite("Spaces presentation")
struct SpacesPresentationTests {
    private let today = "2026-12-14T12:00:00Z"

    private func space(_ id: String) -> API.ChatSpace {
        API.ChatSpace(
            chatCount: 2, color: .blue, connectorIds: [], createdAt: today, description: "",
            id: id, inlineTokens: 0, instructions: "", memoryCount: 0, name: id,
            sourceCount: 0, spaceMemory: true, updatedAt: today
        )
    }

    private func chat(
        _ id: String, at: String, spaceId: String = "Garden", unread: Int = 0,
        participants: [API.PersonaSummary] = []
    ) -> API.ChatSession {
        API.ChatSession(
            agent: API.AgentRef(colorIndex: 1, handle: "iris", id: "agent", name: "Iris"),
            archived: false, createdAt: at, harness: .claudeCode, id: id, lastMessageAt: at,
            messageCount: 2, model: "opus", participants: participants,
            persona: API.PersonaSummary(color: "#0a84ff", id: "iris", name: "Iris"),
            preview: "Spring planting", revision: 1,
            space: API.ChatSpaceRef(color: .blue, hasInstructions: false, id: spaceId, name: spaceId, sourceCount: 0, spaceMemory: true),
            state: .idle, title: id, unread: unread, updatedAt: at
        )
    }

    @Test func sidebarPartitionsPinsAndKeepsRecentChatRouting() {
        let nav = SpacesLogic.navModel(
            spaces: [space("Garden"), space("Travel")], activeSpaceId: "Garden",
            chats: [chat("Café", at: today)], viewedChatId: "Café"
        )
        let sections = SpacesSidebar.sections(in: nav, pins: ["space:Travel"], search: "")
        #expect(sections.map(\.id) == ["pinned", "other", "recent"])
        #expect(sections.first?.items.map(\.id) == ["space:Travel"])
        #expect(sections.first { $0.id == "other" }?.items.map(\.id) == ["space:Garden"])
        let matches = SpacesSidebar.sections(in: nav, pins: [], search: " cafe ")
        #expect(matches.flatMap(\.items).map(\.id) == ["chat:Café"])
        #expect(nav.selectedId == "chat:Café")
        let command = NativeCommand.navActivate(navigatorId: nav.id, itemId: "chat:Café", newTab: true)
        guard case .openChat(let id, let newTab) = SpacesLogic.navAction(for: command) else {
            Issue.record("Expected the filtered row to open a chat")
            return
        }
        #expect(id == "Café")
        #expect(newTab)
    }

    @Test func allSpacesRecentsExcludeUnknownSpacesAndSortByActivity() {
        let nav = SpacesLogic.navModel(
            spaces: [space("Garden")], activeSpaceId: nil, allSpaceChats: [
                chat("Old", at: "2026-10-01T12:00:00Z"),
                chat("Other", at: today, spaceId: "Removed"),
                chat("Newest", at: today),
            ], showingAllSpaces: true
        )
        #expect(nav.selectedId == "all")
        let recent = SpacesSidebar.sections(in: nav, pins: [], search: "").first { $0.id == "recent" }
        #expect(recent?.items.map(\.id) == ["chat:Newest", "chat:Old"])
    }

    @Test func waitingUsesInboxDestinationOnceAndIgnoresUpdatesAndReadItems() {
        func question(_ id: String, read: Bool = false, needsYou: Bool = true) -> API.InboxItem {
            API.InboxItem(
                chatId: "beds", createdAt: today, href: "/chat/beds?question=1", id: id, kind: .question,
                needsYou: needsYou, read: read, resolved: false, summary: "Which soil?", title: "Planting"
            )
        }
        let rows = SpaceAttention.rows(
            spaces: [space("Garden")],
            chats: [chat("beds", at: today, unread: 1), chat("trees", at: "2026-12-01T11:00:00Z", unread: 2)],
            inbox: [question("open"), question("read", read: true), question("news", needsYou: false)]
        )
        #expect(rows.map(\.href) == ["/chat/beds?question=1", "/chat/trees"])
        #expect(rows.map(\.action) == ["Answer", "Open"])
    }

    @Test func taskGroupsKeepPositionAndIncludeOlderCompletions() {
        func task(_ id: String, _ position: Int, linked: Bool = false, done: Bool = false) -> API.ChatSpaceTask {
            API.ChatSpaceTask(
                chatId: linked ? "chat" : nil, createdAt: today, done: done, id: id,
                notes: "", position: position, spaceId: "Garden", title: id, updatedAt: today
            )
        }
        let tasks = [task("last", 2), task("linked", 1, linked: true), task("first", 0), task("old", 3, done: true)]
        let board = SpaceBoardLogic.build(
            chats: [], threads: [], branches: [], inbox: [], tasks: tasks, coordinatorChatId: nil,
            now: Date(timeIntervalSince1970: APIDate.epoch(today) + 10 * 86400)
        )
        #expect(board.doneTasks.isEmpty)
        let groups = SpaceTaskGroups(open: board.backlog, all: tasks)
        #expect(groups.pending.map(\.id) == ["first", "last"])
        #expect(groups.linked.map(\.id) == ["linked"])
        #expect(groups.completed.map(\.id) == ["old"])
    }

    @Test func historyUsesLocalMidnightAndCombinesPreviewAndParticipantFilters() throws {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = try #require(TimeZone(secondsFromGMT: -8 * 3600))
        let now = try #require(APIDate.parse(today))
        let guest = API.PersonaSummary(color: "#ff7700", id: "guest", name: "Pat")
        let chats = [
            chat("Evening", at: "2026-12-14T07:59:00Z", participants: [guest]),
            chat("Morning", at: "2026-12-14T08:00:00Z"),
            chat("Autumn", at: "2026-10-01T12:00:00Z"),
        ]
        let history = SpaceChatHistory(chats: chats, search: "", personaId: "", now: now, calendar: calendar)
        #expect(history.groups.map(\.id) == ["Today", "Yesterday", "Earlier"])
        #expect(history.groups.flatMap(\.chats).map(\.id) == ["Morning", "Evening", "Autumn"])
        let filtered = SpaceChatHistory(chats: chats, search: "SPRING", personaId: "guest", now: now, calendar: calendar)
        #expect(filtered.groups.flatMap(\.chats).map(\.id) == ["Evening"])
        #expect(Set(filtered.personas.map(\.id)) == ["guest", "iris"])
        let none = SpaceChatHistory(chats: chats, search: "Morning", personaId: "guest", now: now, calendar: calendar)
        #expect(none.groups.isEmpty)
    }
}
