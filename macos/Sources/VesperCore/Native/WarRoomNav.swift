import Foundation

/// Pure `NavModel` builder and `NativeCommand` parser for Blind War Room & Calibrated Decision Ledger (`/war-room`).
public enum WarRoomNav: Sendable {
    public static let navId = "war-room"
    public static let sectionPickerId = "war_room.section"
    public static let searchId = "war_room.search"
    public static let refreshActionId = "war_room.refresh"
    public static let newSessionActionId = "war_room.new_session"
    public static let rerunSessionMenuId = "war_room.rerun_session"
    public static let deleteSessionMenuId = "war_room.delete_session"
    public static let openKnowledgeMenuId = "war_room.open_knowledge"

    public static let overviewLedgerItemId = "overview:ledger"
    public static let overviewCalibrationItemId = "overview:calibration"
    public static let overviewSessionsItemId = "overview:sessions"
    public static let sessionPrefix = "session:"
    public static let filterPrefix = "filter:"
    public static let decisionPrefix = "decision:"

    public enum Section: String, CaseIterable, Sendable, Equatable, Hashable {
        case sessions
        case ledger
        case calibration

        public var label: String {
            switch self {
            case .sessions: return "War Rooms"
            case .ledger: return "Decisions"
            case .calibration: return "Calibration"
            }
        }
    }

    public enum Action: Sendable, Equatable {
        case refresh
        case newSession
        case search(String)
        case selectSection(Section)
        case selectSession(id: String)
        case rerunSession(id: String)
        case deleteSession(id: String)
        case selectLedgerFilter(WarRoomDecisionFilter)
        case selectDecision(id: String)
        case openKnowledge(decisionId: String)
    }

    public static func navModel(
        section: Section,
        sessions: [WarRoomSession],
        selectedSessionId: String?,
        decisions: [WarRoomDecisionEntry],
        selectedDecisionId: String?,
        ledgerFilter: WarRoomDecisionFilter = .all,
        calibration: WarRoomCalibrationStats? = nil,
        search: String = "",
        loading: Bool = false,
        now: Date = Date()
    ) -> NavModel {
        let trimmed = search.trimmingCharacters(in: .whitespacesAndNewlines)
        let dueDecisions = decisions.filter { WarRoomLogic.isDecisionDue($0, now: now) }
        let dueCount = max(dueDecisions.count, calibration?.dueCount ?? 0)
        let totalDecisions = max(decisions.count, calibration?.totalDecisions ?? 0)

        let sections: [NavSection]
        let selectedId: String?

        switch section {
        case .sessions:
            let ledgerBadge: NavBadge? = {
                if dueCount > 0 {
                    return NavBadge(text: "\(dueCount) due", tone: .blocked)
                }
                if totalDecisions > 0 {
                    return NavBadge(text: "\(totalDecisions)", tone: .neutral)
                }
                return nil
            }()

            let overviewItems: [NavItem] = [
                NavItem(
                    id: overviewLedgerItemId,
                    title: "Decision Ledger",
                    subtitle: dueCount > 0 ? "\(dueCount) review\(dueCount == 1 ? "" : "s") due" : "\(totalDecisions) logged",
                    icon: "checklist",
                    badge: ledgerBadge
                ),
                NavItem(
                    id: overviewCalibrationItemId,
                    title: "Calibration Curve",
                    subtitle: calibration.map { WarRoomLogic.calibrationGrade(for: $0) } ?? "Brier & Prescience",
                    icon: "activity",
                    trailing: WarRoomLogic.calibrationSidebarTrailing(for: calibration)
                ),
            ]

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

            sections = [
                NavSection(id: "overview", title: "Overview", items: overviewItems),
                NavSection(
                    id: "sessions",
                    title: "War Rooms",
                    items: sessionItems,
                    badge: filteredSessions.isEmpty ? nil : NavBadge(text: "\(filteredSessions.count)"),
                    emptyText: emptySessionsText
                ),
            ]
            selectedId = selectedSessionId.map { "\(sessionPrefix)\($0)" }

        case .ledger:
            let openCount = decisions.filter { $0.status == "open" && !WarRoomLogic.isDecisionDue($0, now: now) }.count
            let reviewedCount = decisions.filter { $0.status == "reviewed" }.count

            let filterItems: [NavItem] = WarRoomDecisionFilter.allCases.map { filter in
                let count: Int = switch filter {
                case .all: decisions.count
                case .due: dueDecisions.count
                case .open: openCount
                case .reviewed: reviewedCount
                }
                let badge: NavBadge? = (filter == .due && count > 0)
                    ? NavBadge(text: "\(count)", tone: .blocked)
                    : nil
                return NavItem(
                    id: "\(filterPrefix)\(filter.rawValue)",
                    title: filter.label,
                    icon: filter.icon,
                    badge: badge,
                    trailing: (filter == .due && count > 0) ? nil : "\(count)"
                )
            }

            let filteredDecisions = WarRoomLogic.filterDecisions(decisions, filter: ledgerFilter, query: search, now: now)
            let decisionItems: [NavItem] = filteredDecisions.map { decision in
                var menu: [MenuItem] = []
                if !decision.knowledgePath.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    menu.append(MenuItem(id: openKnowledgeMenuId, label: "Open in Knowledge", icon: "wiki"))
                }
                return NavItem(
                    id: "\(decisionPrefix)\(decision.id)",
                    title: decision.title.isEmpty ? "Untitled Decision" : decision.title,
                    subtitle: WarRoomLogic.reviewCountdownText(for: decision, now: now),
                    icon: "doc",
                    status: WarRoomLogic.decisionStatusTone(for: decision, now: now),
                    trailing: "\(decision.confidencePct)%",
                    contextMenu: menu.isEmpty ? nil : menu
                )
            }

            let emptyDecisionsText: String = {
                if loading && decisions.isEmpty { return "Loading\u{2026}" }
                return trimmed.isEmpty ? "No decisions in this view." : "No matching decisions."
            }()

            sections = [
                NavSection(id: "filters", title: "Filter Ledger", items: filterItems),
                NavSection(
                    id: "decisions",
                    title: ledgerFilter.label,
                    items: decisionItems,
                    badge: filteredDecisions.isEmpty ? nil : NavBadge(text: "\(filteredDecisions.count)"),
                    emptyText: emptyDecisionsText
                ),
            ]
            if let selectedDecisionId, filteredDecisions.contains(where: { $0.id == selectedDecisionId }) {
                selectedId = "\(decisionPrefix)\(selectedDecisionId)"
            } else {
                selectedId = "\(filterPrefix)\(ledgerFilter.rawValue)"
            }

        case .calibration:
            let brierText = WarRoomLogic.brierScoreText(calibration?.brierScore)
            let grade = calibration.map { WarRoomLogic.calibrationGrade(for: $0) } ?? "Uncalibrated"
            let reviewed = calibration?.reviewedCount ?? decisions.filter { $0.status == "reviewed" }.count

            let summaryItems: [NavItem] = [
                NavItem(
                    id: overviewCalibrationItemId,
                    title: "Brier Calibration",
                    subtitle: grade,
                    icon: "activity",
                    status: WarRoomLogic.calibrationGradeTone(for: calibration?.brierScore, reviewedCount: reviewed),
                    trailing: brierText
                ),
                NavItem(
                    id: overviewLedgerItemId,
                    title: "Reviewed Decisions",
                    subtitle: "\(totalDecisions) total in ledger",
                    icon: "check",
                    trailing: "\(reviewed)"
                ),
                NavItem(
                    id: overviewSessionsItemId,
                    title: "War Room Sessions",
                    subtitle: "Back to deliberations",
                    icon: "scale",
                    trailing: "\(sessions.count)"
                ),
            ]

            let filteredDue = WarRoomLogic.filterDecisions(dueDecisions, filter: .due, query: search, now: now)
            let dueItems: [NavItem] = filteredDue.map { decision in
                var menu: [MenuItem] = []
                if !decision.knowledgePath.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    menu.append(MenuItem(id: openKnowledgeMenuId, label: "Open in Knowledge", icon: "wiki"))
                }
                return NavItem(
                    id: "\(decisionPrefix)\(decision.id)",
                    title: decision.title.isEmpty ? "Untitled Decision" : decision.title,
                    subtitle: WarRoomLogic.reviewCountdownText(for: decision, now: now),
                    icon: "clock",
                    status: .blocked,
                    trailing: "\(decision.confidencePct)%",
                    contextMenu: menu.isEmpty ? nil : menu
                )
            }

            sections = [
                NavSection(id: "calibration_summary", title: "Calibration Overview", items: summaryItems),
                NavSection(
                    id: "due_reviews",
                    title: "Due Reviews",
                    items: dueItems,
                    badge: filteredDue.isEmpty ? nil : NavBadge(text: "\(filteredDue.count)", tone: .blocked),
                    emptyText: trimmed.isEmpty ? "All decisions are up to date." : "No matching due reviews."
                ),
            ]
            selectedId = overviewCalibrationItemId
        }

        return NavModel(
            id: navId,
            title: "War Room",
            actions: [
                NavAction(id: refreshActionId, label: "Refresh", icon: "refresh"),
                NavAction(id: newSessionActionId, label: "New War Room", icon: "plus", accent: true),
            ],
            picker: NavPicker(
                id: sectionPickerId,
                value: section.rawValue,
                options: Section.allCases.map { NavPickerOption(value: $0.rawValue, label: $0.label) }
            ),
            search: NavSearch(
                id: searchId,
                placeholder: "Filter sessions & decisions\u{2026}",
                value: search
            ),
            sections: sections,
            selectedId: selectedId
        )
    }

    public static func action(for command: NativeCommand) -> Action? {
        switch command {
        case .navAction(navId, refreshActionId, _, _):
            return .refresh
        case .navAction(navId, newSessionActionId, _, _):
            return .newSession
        case .navAction(navId, rerunSessionMenuId, let itemId?, _):
            guard itemId.hasPrefix(sessionPrefix) else { return nil }
            return .rerunSession(id: String(itemId.dropFirst(sessionPrefix.count)))
        case .navAction(navId, deleteSessionMenuId, let itemId?, _):
            guard itemId.hasPrefix(sessionPrefix) else { return nil }
            return .deleteSession(id: String(itemId.dropFirst(sessionPrefix.count)))
        case .navAction(navId, openKnowledgeMenuId, let itemId?, _):
            guard itemId.hasPrefix(decisionPrefix) else { return nil }
            return .openKnowledge(decisionId: String(itemId.dropFirst(decisionPrefix.count)))
        case .navPicker(navId, sectionPickerId, let value):
            return Section(rawValue: value).map(Action.selectSection)
        case .navSearch(navId, searchId, let value):
            return .search(value)
        case .navActivate(navId, let itemId, _):
            if itemId == overviewLedgerItemId {
                return .selectSection(.ledger)
            }
            if itemId == overviewCalibrationItemId {
                return .selectSection(.calibration)
            }
            if itemId == overviewSessionsItemId {
                return .selectSection(.sessions)
            }
            if itemId.hasPrefix(sessionPrefix) {
                return .selectSession(id: String(itemId.dropFirst(sessionPrefix.count)))
            }
            if itemId.hasPrefix(filterPrefix) {
                let raw = String(itemId.dropFirst(filterPrefix.count))
                return WarRoomDecisionFilter(rawValue: raw).map(Action.selectLedgerFilter)
            }
            if itemId.hasPrefix(decisionPrefix) {
                return .selectDecision(id: String(itemId.dropFirst(decisionPrefix.count)))
            }
            return nil
        default:
            return nil
        }
    }
}
