import Foundation

/// Pure presentation and routing rules for Vesper's native Home Screen (/home).
public enum HomeLogic {
    public static let navId = "home"
    public static let lensDefaultsKey = "VesperHomeActiveLens"

    public struct SummaryPill: Sendable, Equatable, Identifiable {
        public var id: String
        public var label: String
        public var tone: String // "warning" | "danger" | "info" | "accent" | "done"
        public var href: String

        public init(id: String, label: String, tone: String, href: String) {
            self.id = id
            self.label = label
            self.tone = tone
            self.href = href
        }
    }

    /// Activity-adaptive rule:
    /// - `all`: surfaces the Right Now engineering hero ONLY when a coding run is active
    ///   or a PR push request awaits approval; auto-hides completely when idle.
    /// - `personal`: always hidden (zero engineering noise).
    /// - `engineering`: always pinned.
    public static func showsEngineeringHero(summary: HomeSummary, lens: HomeLens) -> Bool {
        switch lens {
        case .personal:
            return false
        case .engineering:
            return true
        case .all:
            return !summary.activeRuns.isEmpty || !summary.pendingPushes.isEmpty
        }
    }

    /// Compact Athena-style "Waiting for you" summary pills filtered by active lens.
    public static func waitingPills(counts: HomeCounts, lens: HomeLens) -> [SummaryPill] {
        var pills: [SummaryPill] = []
        switch lens {
        case .engineering:
            if counts.pendingPushes > 0 {
                pills.append(SummaryPill(
                    id: "pushes",
                    label: "\(counts.pendingPushes) push ready ›",
                    tone: "done",
                    href: "/mission"
                ))
            }
            if counts.approvals > counts.pendingPushes {
                let other = counts.approvals - counts.pendingPushes
                pills.append(SummaryPill(
                    id: "approvals",
                    label: "\(other) \(other == 1 ? "approval" : "approvals") ›",
                    tone: "warning",
                    href: "/mission"
                ))
            }
            if counts.knowledgeReviews > 0 {
                pills.append(SummaryPill(
                    id: "reviews",
                    label: "\(counts.knowledgeReviews) wiki \(counts.knowledgeReviews == 1 ? "review" : "reviews") ›",
                    tone: "accent",
                    href: "/mission"
                ))
            }
        case .personal:
            let rem = counts.overdueReminders + counts.todayReminders
            if rem > 0 {
                let label = counts.overdueReminders > 0
                    ? "\(counts.overdueReminders) overdue, \(counts.todayReminders) today ›"
                    : "\(rem) \(rem == 1 ? "reminder" : "reminders") ›"
                pills.append(SummaryPill(
                    id: "reminders",
                    label: label,
                    tone: counts.overdueReminders > 0 ? "danger" : "warning",
                    href: "/calendar"
                ))
            }
            if counts.mailFollowups > 0 {
                pills.append(SummaryPill(
                    id: "mail",
                    label: "\(counts.mailFollowups) mail \(counts.mailFollowups == 1 ? "follow-up" : "follow-ups") ›",
                    tone: "info",
                    href: "/mail"
                ))
            }
            if counts.calendarProposals > 0 {
                pills.append(SummaryPill(
                    id: "proposals",
                    label: "\(counts.calendarProposals) calendar \(counts.calendarProposals == 1 ? "proposal" : "proposals") ›",
                    tone: "accent",
                    href: "/calendar"
                ))
            }
        case .all:
            if counts.approvals > 0 {
                pills.append(SummaryPill(
                    id: "approvals",
                    label: "\(counts.approvals) \(counts.approvals == 1 ? "approval" : "approvals") ›",
                    tone: "warning",
                    href: "/mission"
                ))
            }
            if counts.mailFollowups > 0 {
                pills.append(SummaryPill(
                    id: "mail",
                    label: "\(counts.mailFollowups) mail \(counts.mailFollowups == 1 ? "follow-up" : "follow-ups") ›",
                    tone: "info",
                    href: "/mail"
                ))
            }
            let rem = counts.overdueReminders + counts.todayReminders
            if rem > 0 {
                let label = counts.overdueReminders > 0
                    ? "\(counts.overdueReminders) overdue, \(counts.todayReminders) today ›"
                    : "\(rem) due today ›"
                pills.append(SummaryPill(
                    id: "reminders",
                    label: label,
                    tone: counts.overdueReminders > 0 ? "danger" : "warning",
                    href: "/calendar"
                ))
            }
            if counts.knowledgeReviews > 0 && pills.count < 3 {
                pills.append(SummaryPill(
                    id: "reviews",
                    label: "\(counts.knowledgeReviews) wiki \(counts.knowledgeReviews == 1 ? "review" : "reviews") ›",
                    tone: "accent",
                    href: "/mission"
                ))
            }
        }
        return pills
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

    private static let itemPrefix = "nav:"
    private static let appHrefPrefix = "/apps/"

    /// Home's sidebar: the daily surfaces, every Custom App, the opted-in tools (with the rest
    /// collapsed under "More tools"), and Spaces. It replaces the old `/apps` hub, so the search
    /// field filters apps and every tool regardless of opt-in.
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
        let waitingBadge = counts.totalWaiting > 0 ? "\(counts.totalWaiting)" : nil
        let eventsBadge = (summary?.todayEvents.count ?? 0) > 0 ? "\(summary?.todayEvents.count ?? 0)" : nil
        let remTotal = counts.overdueReminders + counts.todayReminders
        let remBadge = remTotal > 0 ? "\(remTotal)" : nil
        let mailBadge = counts.mailFollowups > 0 ? "\(counts.mailFollowups)" : nil

        let trimmedSearch = search.trimmingCharacters(in: .whitespacesAndNewlines)
        let needle = trimmedSearch.lowercased()
        let searching = !needle.isEmpty
        func matches(_ fields: String...) -> Bool {
            !searching || fields.contains { $0.lowercased().contains(needle) }
        }

        let primaryItems = [
            NavItem(id: "nav:/home", title: "Home", icon: "home", href: "/home"),
            NavItem(id: "nav:/mission", title: "Mission Control", icon: "inbox", trailing: waitingBadge, href: "/mission"),
            NavItem(id: "nav:/calendar", title: "Calendar", icon: "calendar", trailing: eventsBadge, href: "/calendar"),
            NavItem(id: "nav:/maps", title: "Map & Places", icon: "map", href: "/maps"),
            NavItem(id: "nav:/reminders", title: "Reminders", icon: "checklist", trailing: remBadge, href: "/calendar"),
            NavItem(id: "nav:/mail", title: "Mail Butler", icon: "mail", trailing: mailBadge, href: "/mail"),
            NavItem(id: "nav:/workflows", title: "Workflows", icon: "bolt", href: "/workflows"),
        ].filter { matches($0.title) }

        var sections: [NavSection] = []
        if !primaryItems.isEmpty {
            sections.append(NavSection(id: "primary", items: primaryItems))
        }

        let feedHrefs = Set((summary?.homeApps ?? []).map(\.href))
        let appItems = apps
            .filter { matches($0.name, $0.slug, $0.description) }
            .map { appNavItem($0, onHomeFeed: feedHrefs.contains(appHrefPrefix + $0.slug)) }
        let appsEmptyText: String = {
            if appsLoading && apps.isEmpty { return "Loading\u{2026}" }
            if searching { return "No apps match." }
            return "No custom apps yet. Use New app or ask a persona to build one."
        }()
        sections.append(NavSection(
            id: "apps",
            title: "Apps",
            items: appItems,
            badge: appItems.isEmpty ? nil : NavBadge(text: "\(appItems.count)"),
            emptyText: appsEmptyText
        ))

        let secondaryTools = AppsHomeLogic.secondaryToolEntries(devWorkspaceEnabled: devWorkspaceEnabled)
        let shownTools: [AppsHomeLogic.ToolEntry]
        let tuckedTools: [AppsHomeLogic.ToolEntry]
        if searching {
            shownTools = secondaryTools.filter { matches($0.label, $0.href) }
            tuckedTools = []
        } else {
            shownTools = AppsHomeLogic.visibleSecondaryTools(
                devWorkspaceEnabled: devWorkspaceEnabled,
                showAllSecondary: showSecondaryTools,
                optedInHrefs: optedInToolHrefs
            )
            let shownHrefs = Set(shownTools.map(\.href))
            tuckedTools = secondaryTools.filter { !shownHrefs.contains($0.href) }
        }
        if !shownTools.isEmpty {
            sections.append(NavSection(
                id: "tools",
                title: "Tools",
                items: shownTools.map(toolNavItem),
                collapsible: true,
                collapsed: false
            ))
        }
        if !tuckedTools.isEmpty {
            sections.append(NavSection(
                id: "more-tools",
                title: "More tools",
                items: tuckedTools.map(toolNavItem),
                collapsible: true,
                collapsed: true,
                badge: NavBadge(text: "\(tuckedTools.count)")
            ))
        }

        if !spaces.isEmpty && !searching {
            sections.append(NavSection(
                id: "spaces",
                title: "Spaces",
                items: spaces.prefix(6).map { sp in
                    NavItem(
                        id: "nav:/spaces/\(sp.id)",
                        title: sp.name,
                        icon: "spaces",
                        href: "/spaces/\(sp.id)"
                    )
                }
            ))
        }

        return NavModel(
            id: navId,
            title: "Home \u{00B7} \(lens.label)",
            actions: [
                NavAction(id: quickCaptureAction, label: "Quick capture", icon: "plus"),
                NavAction(id: newAppAction, label: "New app", icon: "dashboard", accent: true, showsLabel: true),
            ],
            search: NavSearch(id: searchId, placeholder: "Filter apps & tools\u{2026}", value: search),
            sections: sections,
            selectedId: "nav:/home"
        )
    }

    private static func appNavItem(_ app: API.CustomAppSummary, onHomeFeed: Bool) -> NavItem {
        let href = appHrefPrefix + app.slug
        return NavItem(
            id: itemPrefix + href,
            title: app.name,
            icon: AppsHomeLogic.resolveIcon(app.icon),
            trailing: onHomeFeed ? homeFeedMarker : nil,
            href: href,
            contextMenu: [
                MenuItem(id: openStandaloneMenu, label: "Open in Standalone Window", icon: "window"),
                MenuItem(id: openNewTabMenu, label: "Open in New Tab", icon: "external"),
                MenuItem(id: "separator", separator: true),
                MenuItem(id: deleteAppMenu, label: "Delete App\u{2026}", icon: "trash", destructive: true),
            ]
        )
    }

    private static func toolNavItem(_ tool: AppsHomeLogic.ToolEntry) -> NavItem {
        NavItem(
            id: itemPrefix + tool.href,
            title: tool.label,
            icon: tool.icon,
            href: tool.href,
            contextMenu: [MenuItem(id: openNewTabMenu, label: "Open in New Tab", icon: "external")]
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
        switch command {
        case .navAction(navId, quickCaptureAction, _, _):
            return .navigate("/chat?new", newTab: false)
        case .navAction(navId, newAppAction, _, _):
            return .newApp
        case .navAction(navId, openStandaloneMenu, let itemId?, _):
            return appSlug(itemId: itemId).map { .openStandalone(slug: $0) }
        case .navAction(navId, deleteAppMenu, let itemId?, _):
            return appSlug(itemId: itemId).map { .deleteApp(slug: $0) }
        case .navAction(navId, openNewTabMenu, let itemId?, _):
            return path(itemId: itemId).map { .navigate($0, newTab: true) }
        case .navSearch(navId, searchId, let value):
            return .search(value)
        case .navActivate(navId, let itemId, let newTab):
            return path(itemId: itemId).map { .navigate($0, newTab: newTab) }
        default:
            return nil
        }
    }

    private static func path(itemId: String) -> String? {
        if itemId == "nav:/reminders" { return "/calendar" }
        guard itemId.hasPrefix(itemPrefix) else { return nil }
        return String(itemId.dropFirst(itemPrefix.count))
    }

    private static func appSlug(itemId: String) -> String? {
        guard let path = path(itemId: itemId), path.hasPrefix(appHrefPrefix) else { return nil }
        let slug = String(path.dropFirst(appHrefPrefix.count))
        return slug.isEmpty ? nil : slug
    }
}
