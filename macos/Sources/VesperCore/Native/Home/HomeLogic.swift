import Foundation
import VesperClient

/// Pure presentation and routing rules for Vesper's native Home Screen (/home).
/// Backed by Rust core (`shell/workspace/home.rs`).
public enum HomeLogic {
    public static let navId = "home"

    /// Compact left sidebar model when viewing `/home`.
    public static let searchId = "home-search"
    public static let quickCaptureAction = "quick-capture"
    public static let newAppAction = "new-app"
    public static let openNewTabMenu = "open-new-tab"
    public static let openStandaloneMenu = "open-standalone"
    public static let deleteAppMenu = "delete-app"

    public static func navModel(
        summary: HomeSummary?,
        spaces: [API.ChatSpace],
        lens: HomeLens,
        apps: [API.CustomAppSummary] = [],
        appsLoading: Bool = false,
        search: String = "",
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
}
