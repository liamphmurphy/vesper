import Foundation
import VesperClient

/// Pure presentation and routing rules for Vesper's native Home Screen (/home).
/// Backed by Rust core (`shell/workspace/home.rs`).
public enum HomeLogic {
    public static let navId = "home"
    public static let lensDefaultsKey = "VesperHomeActiveLens"

    /// The Mission Control glance on Home: one line on how much of the queue needs you, from
    /// the summary counts Home already loads.
    public struct QueueGlance: Sendable, Equatable {
        /// "3 need you", or "All clear".
        public var title: String
        /// "2 approvals · 1 review", or a calm line when nothing waits.
        public var detail: String
        public var isClear: Bool

        public init(title: String, detail: String, isClear: Bool) {
            self.title = title
            self.detail = detail
            self.isClear = isClear
        }
    }

    public static func showsEngineeringHero(summary: HomeSummary, lens: HomeLens) -> Bool {
        shWsHomeShowsEngineeringHero(
            lens: lens.rawValue,
            hasActiveRuns: !summary.activeRuns.isEmpty,
            hasPendingPushes: !summary.pendingPushes.isEmpty
        )
    }

    public static func queueGlance(counts: HomeCounts) -> QueueGlance {
        let g = shWsHomeQueueGlance(
            approvals: Int64(counts.approvals),
            knowledgeReviews: Int64(counts.knowledgeReviews),
            mailFollowups: Int64(counts.mailFollowups)
        )
        return QueueGlance(title: g.title, detail: g.detail, isClear: g.isClear)
    }

    /// Compact `"Next: Standup 10:00 (42m)"` header chip for the Engineering lens.
    public static func nextEventChip(summary: HomeSummary, now: Date = Date()) -> String? {
        guard let ev = summary.nextEvent, let start = APIDate.parse(ev.startAt) else { return nil }
        let df = DateFormatter()
        df.dateFormat = "HH:mm"
        let timeStr = df.string(from: start)
        let mins = Int(start.timeIntervalSince(now) / 60)
        if mins > 0 && mins < 180 {
            return "Next: \(ev.title) \(timeStr) (\(mins)m)"
        }
        return "Next: \(ev.title) \(timeStr)"
    }

    /// Formats an ISO timestamp as `"HH:mm"` for Today's agenda rows.
    public static func shortTime(_ iso: String) -> String {
        guard let date = APIDate.parse(iso) else { return "" }
        let df = DateFormatter()
        df.dateFormat = "HH:mm"
        return df.string(from: date)
    }

    /// Compact left sidebar model when viewing `/home`.
    public static let searchId = "home-search"
    public static let quickCaptureAction = "quick-capture"
    public static let newAppAction = "new-app"
    public static let openNewTabMenu = "open-new-tab"
    public static let openStandaloneMenu = "open-standalone"
    public static let deleteAppMenu = "delete-app"
    /// Trailing marker on apps whose `manifest.home_feed` posts cards to "For you".
    public static let homeFeedMarker = "\u{25CF}"

    public static func navModel(
        summary: HomeSummary?,
        spaces: [API.ChatSpace],
        lens: HomeLens,
        apps: [API.CustomAppSummary] = [],
        appsLoading: Bool = false,
        search: String = "",
        devWorkspaceEnabled: Bool = false,
        showSecondaryTools: Bool = false,
        optedInToolHrefs: Set<String> = []
    ) -> NavModel {
        let counts = summary?.counts ?? HomeCounts()
        let built = shWsHomeBuildNavModel(
            lens: lens.rawValue,
            totalWaiting: Int64(counts.totalWaiting),
            todayEventsCount: Int64(summary?.todayEvents.count ?? 0),
            overdueReminders: Int64(counts.overdueReminders),
            todayReminders: Int64(counts.todayReminders),
            mailFollowups: Int64(counts.mailFollowups),
            homeFeedHrefs: (summary?.homeApps ?? []).map(\.href),
            spaces: spaces.map { ShWsHomeSpaceInput(id: $0.id, name: $0.name) },
            apps: apps.map { ShWsHomeAppInput(slug: $0.slug, name: $0.name, description: $0.description, icon: $0.icon) },
            appsLoading: appsLoading,
            search: search,
            devWorkspaceEnabled: devWorkspaceEnabled,
            showSecondaryTools: showSecondaryTools,
            optedInToolHrefs: Array(optedInToolHrefs)
        )

        let sections = built.sections.map { sec in
            NavSection(
                id: sec.id,
                title: sec.title,
                items: sec.items.map { item in
                    let contextMenu: [MenuItem]?
                    if item.isApp {
                        contextMenu = [
                            MenuItem(id: openStandaloneMenu, label: "Open in Standalone Window", icon: "window"),
                            MenuItem(id: openNewTabMenu, label: "Open in New Tab", icon: "external"),
                            MenuItem(id: "separator", separator: true),
                            MenuItem(id: deleteAppMenu, label: "Delete App\u{2026}", icon: "trash", destructive: true),
                        ]
                    } else if item.isTool {
                        contextMenu = [MenuItem(id: openNewTabMenu, label: "Open in New Tab", icon: "external")]
                    } else {
                        contextMenu = nil
                    }
                    return NavItem(
                        id: item.id,
                        title: item.title,
                        icon: item.icon,
                        trailing: item.trailing,
                        href: item.href,
                        contextMenu: contextMenu
                    )
                },
                collapsible: sec.collapsible,
                collapsed: sec.collapsed,
                badge: sec.badgeText.map { NavBadge(text: $0) },
                emptyText: sec.emptyText
            )
        }

        return NavModel(
            id: built.id,
            title: built.title,
            actions: [
                NavAction(id: quickCaptureAction, label: "Quick capture", icon: "plus"),
                NavAction(id: newAppAction, label: "New app", icon: "dashboard", accent: true, showsLabel: true),
            ],
            search: NavSearch(id: searchId, placeholder: "Filter apps & tools\u{2026}", value: search),
            sections: sections,
            selectedId: built.selectedId
        )
    }

    /// What a sidebar command on Home asks for.
    public enum SidebarIntent: Sendable, Equatable {
        case navigate(String, newTab: Bool)
        case newApp
        case openStandalone(slug: String)
        case deleteApp(slug: String)
        case search(String)
    }

    public static func sidebarIntent(for command: NativeCommand) -> SidebarIntent? {
        let raw: ShWsHomeSidebarIntent?
        switch command {
        case .navAction(let nId, let actionId, let itemId, _):
            raw = shWsHomeSidebarIntent(commandKind: "navAction", navigatorId: nId, controlId: actionId, itemId: itemId, value: "", newTab: false)
        case .navSearch(let nId, let sId, let value):
            raw = shWsHomeSidebarIntent(commandKind: "navSearch", navigatorId: nId, controlId: sId, itemId: nil, value: value, newTab: false)
        case .navActivate(let nId, let itemId, let newTab):
            raw = shWsHomeSidebarIntent(commandKind: "navActivate", navigatorId: nId, controlId: itemId, itemId: nil, value: "", newTab: newTab)
        default:
            return nil
        }
        switch raw {
        case .navigate(let path, let newTab): return .navigate(path, newTab: newTab)
        case .newApp: return .newApp
        case .openStandalone(let slug): return .openStandalone(slug: slug)
        case .deleteApp(let slug): return .deleteApp(slug: slug)
        case .search(let value): return .search(value)
        case nil: return nil
        }
    }
}
