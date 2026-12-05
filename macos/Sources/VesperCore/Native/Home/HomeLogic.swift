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
    public static func navModel(
        summary: HomeSummary?,
        spaces: [API.ChatSpace],
        lens: HomeLens,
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

        let extraTools = AppsHomeLogic.visibleSecondaryTools(
            devWorkspaceEnabled: devWorkspaceEnabled,
            showAllSecondary: showSecondaryTools,
            optedInHrefs: optedInToolHrefs
        )

        var primaryItems: [NavItem] = [
            NavItem(id: "nav:/home", title: "Home", icon: "home", href: "/home"),
            NavItem(id: "nav:/mission", title: "Mission Control", icon: "inbox", trailing: waitingBadge, href: "/mission"),
            NavItem(id: "nav:/calendar", title: "Calendar", icon: "calendar", trailing: eventsBadge, href: "/calendar"),
            NavItem(id: "nav:/maps", title: "Map & Places", icon: "map", href: "/maps"),
            NavItem(id: "nav:/reminders", title: "Reminders", icon: "checklist", trailing: remBadge, href: "/calendar"),
            NavItem(id: "nav:/mail", title: "Mail Butler", icon: "mail", trailing: mailBadge, href: "/mail"),
            NavItem(id: "nav:/workflows", title: "Workflows", icon: "bolt", href: "/workflows"),
            NavItem(id: "nav:/apps", title: "Custom Apps", icon: "dashboard", href: "/apps"),
        ]
        if extraTools.isEmpty {
            primaryItems.append(
                NavItem(id: "nav:more-tools", title: "More tools\u{2026}", icon: "more", href: "/apps")
            )
        }

        var sections: [NavSection] = [
            NavSection(id: "primary", items: primaryItems),
        ]

        let homeApps = summary?.homeApps ?? []
        if !homeApps.isEmpty {
            sections.append(NavSection(
                id: "apps",
                title: "Custom Apps on Home",
                items: homeApps.map { app in
                    NavItem(
                        id: "nav:\(app.href)",
                        title: app.name,
                        icon: "dashboard",
                        trailing: app.category.capitalized,
                        href: app.href
                    )
                }
            ))
        }

        if !extraTools.isEmpty {
            sections.append(NavSection(
                id: "tools",
                title: "Tools",
                items: extraTools.map { tool in
                    NavItem(
                        id: "nav:\(tool.href)",
                        title: tool.label,
                        icon: tool.icon,
                        href: tool.href
                    )
                },
                collapsible: true,
                collapsed: false
            ))
        }

        if !spaces.isEmpty {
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
            title: "Home · \(lens.label)",
            actions: [NavAction(id: "quick-capture", label: "Quick capture", icon: "plus")],
            sections: sections,
            selectedId: "nav:/home"
        )
    }

    public static func destination(for command: NativeCommand) -> String? {
        switch command {
        case .navAction(navId, "quick-capture", _, _):
            return "/chat?new"
        case .navActivate(navId, let itemId, _):
            if itemId == "nav:/reminders" { return "/calendar" }
            if itemId == "nav:more-tools" { return "/apps" }
            if itemId.hasPrefix("nav:") {
                return String(itemId.dropFirst(4))
            }
            return nil
        default:
            return nil
        }
    }
}
