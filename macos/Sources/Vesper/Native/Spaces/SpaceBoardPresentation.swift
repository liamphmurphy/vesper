import Foundation
import VesperCore

/// Display order also defines the order of matches for the window's Find bar.
enum SpaceBoardTab: String {
    case overview = "Overview"
    case tasks = "Tasks"
    case chats = "Chats"
}

struct SpaceTaskGroups {
    let linked: [API.ChatSpaceTask]
    let pending: [API.ChatSpaceTask]
    let completed: [API.ChatSpaceTask]

    init(open: [API.ChatSpaceTask], all: [API.ChatSpaceTask]) {
        linked = open.filter { $0.chatId?.isEmpty == false }
        pending = open.filter { $0.chatId?.isEmpty != false }
        // The board's doneTasks only covers this week. Tasks includes the full list.
        completed = all.filter(\.done).sorted { APIDate.epoch($0.updatedAt) > APIDate.epoch($1.updatedAt) }
    }
}

struct SpaceChatHistory {
    struct Group: Identifiable {
        let id: String
        let chats: [API.ChatSession]
    }

    let groups: [Group]
    let personas: [API.PersonaSummary]
    let hasAssistant: Bool

    init(chats: [API.ChatSession], search: String, personaId: String,
         now: Date = Date(), calendar: Calendar = .current) {
        let query = search.trimmingCharacters(in: .whitespacesAndNewlines)
        var people: [String: API.PersonaSummary] = [:]
        var assistant = false
        let matches = chats.filter { chat in
            var participants = chat.participants ?? []
            if let host = chat.persona { participants.append(host) } else { assistant = true }
            for person in participants { people[person.id] = person }
            let includesPersona = personaId.isEmpty || (personaId == "none" && chat.persona == nil)
                || participants.contains { $0.id == personaId }
            return includesPersona && (query.isEmpty || SpaceBoardLogic.findText(chat).localizedStandardContains(query)
                || participants.contains { $0.name.localizedStandardContains(query) })
        }
        personas = people.values.sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
        hasAssistant = assistant

        let today = calendar.startOfDay(for: now)
        let yesterday = calendar.date(byAdding: .day, value: -1, to: today) ?? today
        let week = calendar.date(byAdding: .day, value: -7, to: today) ?? yesterday
        let buckets = Dictionary(grouping: SpacesLogic.sortChats(matches, sort: .newest)) { chat -> String in
            guard let date = APIDate.parse(chat.lastMessageAt ?? chat.createdAt) else { return "Earlier" }
            if date >= today { return "Today" }
            if date >= yesterday { return "Yesterday" }
            if date >= week { return "Previous 7 days" }
            return "Earlier"
        }
        groups = ["Today", "Yesterday", "Previous 7 days", "Earlier"].compactMap { title in
            buckets[title].map { Group(id: title, chats: $0) }
        }
    }
}

struct SpaceAttention: Identifiable {
    let id: String
    let space: API.ChatSpace
    let title: String
    let detail: String
    let timestamp: String
    let href: String
    let action: String

    /// Inbox actions retain their own destination. An unread chat already represented
    /// by a question or approval doesn't need a second row for the same reply.
    static func rows(
        spaces: [API.ChatSpace], chats: [API.ChatSession], inbox: [API.InboxItem], branches: [API.ChatSpaceBranch] = []
    ) -> [SpaceAttention] {
        let byId = Dictionary(spaces.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let byChatId = Dictionary(chats.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        var covered: Set<String> = []
        var rows: [SpaceAttention] = []
        for item in inbox where item.needsYou && InboxLogic.isOpen(item) {
            let spaceId = item.spaceId ?? item.chatId.flatMap { byChatId[$0]?.space?.id }
            guard let spaceId, let space = byId[spaceId] else { continue }
            if let chatId = item.chatId { covered.insert(chatId) }
            rows.append(SpaceAttention(
                id: "inbox:" + item.id, space: space, title: item.title, detail: item.summary,
                timestamp: item.createdAt, href: item.href.isEmpty ? "/spaces/\(space.id)" : item.href,
                action: item.kind == .question ? "Answer" : "Open"
            ))
        }
        // Use the same classification as Overview for failed turns, unread
        // replies and branches waiting for push approval.
        let board = SpaceBoardLogic.build(
            chats: chats.filter { !covered.contains($0.id) }, threads: [], branches: branches,
            inbox: [], tasks: [], coordinatorChatId: nil
        )
        for row in board.waitingOnYou {
            guard let spaceId = byChatId[row.chatId]?.space?.id, let space = byId[spaceId] else { continue }
            rows.append(SpaceAttention(
                id: "chat:" + row.chatId, space: space, title: row.title,
                detail: row.meta.isEmpty ? row.status.label : row.meta,
                timestamp: row.timestamp, href: "/chat/\(row.chatId)", action: "Open"
            ))
        }
        return rows.sorted { APIDate.epoch($0.timestamp) > APIDate.epoch($1.timestamp) }
    }
}
