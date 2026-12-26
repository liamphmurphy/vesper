import Foundation
import VesperClient

/// Pure `NavModel` builder and `NativeCommand` parser for Blind War Room (`/war-room`).
public enum WarRoomNav: Sendable {
    public static let navId = "war-room"
    public static let searchId = "war_room.search"
    public static let refreshActionId = "war_room.refresh"
    public static let newSessionActionId = "war_room.new_session"
    public static let rerunSessionMenuId = "war_room.rerun_session"
    public static let deleteSessionMenuId = "war_room.delete_session"

    public static let sessionPrefix = "session:"

    public enum Action: Sendable, Equatable {
        case refresh
        case newSession
        case search(String)
        case selectSession(id: String)
        case rerunSession(id: String)
        case deleteSession(id: String)
    }

    public static func navModel(
        sessions: [WarRoomSession],
        selectedSessionId: String?,
        search: String = "",
        loading: Bool = false,
        now: Date = Date()
    ) -> NavModel {
        let trimmed = search.trimmingCharacters(in: .whitespacesAndNewlines)

        let filteredSessions = WarRoomLogic.filterSessions(sessions, query: search)
        let sessionItems: [NavItem] = filteredSessions.map { session in
            let personaCount = max(session.personas.count, session.personaIds.count)
            let sub: String? = {
                if !session.updatedAt.isEmpty {
                    let t = APIDate.timeline(session.updatedAt, now: now)
                    if !t.isEmpty { return t }
                }
                return WarRoomLogic.statusLabel(for: session.status)
            }()
            return NavItem(
                id: "\(sessionPrefix)\(session.id)",
                title: session.title.isEmpty ? "Untitled War Room" : session.title,
                subtitle: sub,
                icon: "scale",
                status: WarRoomLogic.statusTone(for: session.status),
                trailing: personaCount > 0 ? "\(personaCount)" : nil,
                contextMenu: [
                    MenuItem(id: rerunSessionMenuId, label: "Re-run Deliberation", icon: "play"),
                    MenuItem(id: deleteSessionMenuId, label: "Delete Session\u{2026}", icon: "trash", destructive: true),
                ]
            )
        }

        let emptySessionsText: String = {
            if loading && sessions.isEmpty { return "Loading\u{2026}" }
            return trimmed.isEmpty ? "No War Room sessions yet." : "No matching sessions."
        }()

        return NavModel(
            id: navId,
            title: "War Room",
            actions: [
                NavAction(id: refreshActionId, label: "Refresh", icon: "refresh"),
                NavAction(id: newSessionActionId, label: "New War Room", icon: "plus", accent: true),
            ],
            search: NavSearch(
                id: searchId,
                placeholder: "Filter sessions\u{2026}",
                value: search
            ),
            sections: [
                NavSection(
                    id: "sessions",
                    title: "War Rooms",
                    items: sessionItems,
                    badge: filteredSessions.isEmpty ? nil : NavBadge(text: "\(filteredSessions.count)"),
                    emptyText: emptySessionsText
                ),
            ],
            selectedId: shNavWarRoomSelectedId(selectedSessionId: selectedSessionId)
        )
    }

    public static func action(for command: NativeCommand) -> Action? {
        guard let raw = shNavWarRoomRouteCommand(cmd: command.shNavInput) else { return nil }
        switch raw {
        case .refresh: return .refresh
        case .newSession: return .newSession
        case .search(let value): return .search(value)
        case .selectSession(let id): return .selectSession(id: id)
        case .rerunSession(let id): return .rerunSession(id: id)
        case .deleteSession(let id): return .deleteSession(id: id)
        }
    }
}
