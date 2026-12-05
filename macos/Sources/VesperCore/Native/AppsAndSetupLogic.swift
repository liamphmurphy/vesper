import Foundation

/// Pure logic for `/apps` (Custom Apps Home), `/apps/docs|slides|designs` redirects,
/// `/` landing resolution, and `/setup` onboarding checks.
public enum AppsHomeLogic {
    public struct StarterSpec: Sendable, Equatable, Identifiable {
        public let template: API.NewCustomApp.Template
        public let label: String
        public let icon: String
        public let defaultIcon: String
        public let detail: String

        public var id: String { template.rawValue }
    }

    public static let icons: [String] = [
        "dashboard", "dollar", "board", "graph", "bolt", "compass",
        "briefcase", "server", "clock", "tickets", "gamepad", "dice",
    ]

    public static let reservedSlugs: Set<String> = ["new", "api", "slides", "designs", "docs", "sheets"]

    public static let starters: [StarterSpec] = [
        StarterSpec(
            template: .blank,
            label: "Blank",
            icon: "code",
            defaultIcon: "dashboard",
            detail: "Clean React + TypeScript + SQLite canvas ready for custom views."
        ),
        StarterSpec(
            template: .tracker,
            label: "Tracker",
            icon: "tickets",
            defaultIcon: "tickets",
            detail: "Status views, quick entry, and SQLite persistence out of the box."
        ),
        StarterSpec(
            template: .ledger,
            label: "Ledger",
            icon: "dollar",
            defaultIcon: "dollar",
            detail: "Accounts, transactions, and category summaries in embedded SQLite."
        ),
    ]

    public static func resolveIcon(_ icon: String?) -> String {
        if let icon, icons.contains(icon) { return icon }
        return "dashboard"
    }

    public static func slugify(_ name: String) -> String {
        let lower = name.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        let replaced = lower.replacingOccurrences(of: "[^a-z0-9]+", with: "-", options: .regularExpression)
        let trimmed = replaced.trimmingCharacters(in: CharacterSet(charactersIn: "-"))
        return String(trimmed.prefix(48)).trimmingCharacters(in: CharacterSet(charactersIn: "-"))
    }

    public static func validateSlug(_ slug: String) -> String? {
        let s = slug.trimmingCharacters(in: .whitespacesAndNewlines)
        guard s.range(of: #"^[a-z0-9][a-z0-9-]{0,47}$"#, options: .regularExpression) != nil else {
            return "Use 1\u{2013}48 lowercase letters, digits, or hyphens starting with a letter or digit."
        }
        if reservedSlugs.contains(s) {
            return "\"\(s)\" is a reserved Vesper route."
        }
        return nil
    }

    public static func formatBytes(_ bytes: Int) -> String {
        ChatCodeReviewLogic.formatBytes(bytes)
    }

    public static func knowledgeRedirectPath(for path: String) -> String? {
        switch path {
        case "/apps/docs": return "/knowledge?kind=document"
        case "/apps/slides": return "/knowledge?kind=deck"
        case "/apps/designs": return "/knowledge?kind=design"
        case "/sheets", "/apps/sheets": return "/knowledge?kind=sheet"
        default: return nil
        }
    }

    // MARK: - Sidebar NavModel

    public static let navId = "apps-home"
    public static let newAppAction = "new-app"
    public static let searchId = "apps-search"
    public static let appPrefix = "app:"
    public static let toolPrefix = "tool:"
    public static let starterPrefix = "starter:"
    public static let openNewTabMenu = "open-new-tab"
    public static let openStandaloneMenu = "open-standalone"
    public static let deleteAppMenu = "delete-app"

    public static let showSecondaryToolsDefaultsKey = "VesperShowSecondaryTools"
    public static let pinnedSecondaryToolsDefaultsKey = "VesperPinnedSecondaryTools"

    public enum ToolTier: String, Sendable, Equatable {
        case core
        case secondary
    }

    public struct ToolEntry: Sendable, Equatable, Identifiable {
        public let href: String
        public let label: String
        public let icon: String
        public let tier: ToolTier

        public var id: String { href }

        public init(href: String, label: String, icon: String, tier: ToolTier = .secondary) {
            self.href = href
            self.label = label
            self.icon = icon
            self.tier = tier
        }
    }

    public static func toolEntries(devWorkspaceEnabled: Bool, includeSecondary: Bool = true) -> [ToolEntry] {
        var tools: [ToolEntry] = [
            ToolEntry(href: "/mission", label: "Mission Control", icon: "dashboard", tier: .core),
            ToolEntry(href: "/war-room", label: "War Room", icon: "scale", tier: .secondary),
            ToolEntry(href: "/prs", label: "PR Review Workbench", icon: "git", tier: .secondary),
            ToolEntry(href: "/codegraph", label: "CodeGraph", icon: "graph", tier: .secondary),
            ToolEntry(href: "/db-studio", label: "Database Studio", icon: "database", tier: .secondary),
            ToolEntry(href: "/calendar", label: "Calendar & Reminders", icon: "calendar", tier: .core),
            ToolEntry(href: "/recorder", label: "Meeting Recorder", icon: "mic", tier: .secondary),
            ToolEntry(href: "/mail", label: "Mail & Drafts", icon: "mail", tier: .core),
            ToolEntry(href: "/workflows", label: "Workflows", icon: "graph", tier: .core),
            ToolEntry(href: "/scheduled", label: "Scheduled", icon: "clock", tier: .secondary),
            ToolEntry(href: "/learn", label: "Learn", icon: "learn", tier: .secondary),
            ToolEntry(href: "/evals", label: "Eval Lab", icon: "compare", tier: .secondary),
            ToolEntry(href: "/reports", label: "Reports", icon: "dollar", tier: .secondary),
            ToolEntry(href: "/http", label: "HTTP Client", icon: "plug", tier: .secondary),
        ]
        if devWorkspaceEnabled {
            tools.append(ToolEntry(href: "/dev", label: "Dev workspace", icon: "terminal", tier: .secondary))
        }
        if includeSecondary {
            return tools
        }
        return tools.filter { $0.tier == .core }
    }

    public static func secondaryToolEntries(devWorkspaceEnabled: Bool) -> [ToolEntry] {
        toolEntries(devWorkspaceEnabled: devWorkspaceEnabled, includeSecondary: true)
            .filter { $0.tier == .secondary }
    }

    public static func visibleSecondaryTools(
        devWorkspaceEnabled: Bool,
        showAllSecondary: Bool,
        optedInHrefs: Set<String> = []
    ) -> [ToolEntry] {
        let secondary = secondaryToolEntries(devWorkspaceEnabled: devWorkspaceEnabled)
        if showAllSecondary {
            return secondary
        }
        guard !optedInHrefs.isEmpty else { return [] }
        return secondary.filter { optedInHrefs.contains($0.href) }
    }

    public static func decodePinnedToolHrefs(_ raw: String) -> Set<String> {
        Set(
            raw.split(separator: ",")
                .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
                .filter { !$0.isEmpty }
        )
    }

    public static func encodePinnedToolHrefs(_ hrefs: Set<String>) -> String {
        hrefs
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
            .sorted()
            .joined(separator: ",")
    }

    public static func navModel(
        apps: [API.CustomAppSummary],
        search: String = "",
        devWorkspaceEnabled: Bool = false,
        loading: Bool = false,
        showSecondaryTools: Bool = true
    ) -> NavModel {
        let trimmed = search.trimmingCharacters(in: .whitespacesAndNewlines)
        let needle = trimmed.lowercased()

        let filteredApps = needle.isEmpty ? apps : apps.filter {
            $0.name.lowercased().contains(needle)
                || $0.slug.lowercased().contains(needle)
                || $0.description.lowercased().contains(needle)
        }
        let allTools = toolEntries(devWorkspaceEnabled: devWorkspaceEnabled, includeSecondary: true)
        let filteredTools: [ToolEntry]
        let collapsedSecondaryTools: [ToolEntry]
        if !needle.isEmpty {
            // Search always finds every tool regardless of progressive disclosure tier.
            filteredTools = allTools.filter {
                $0.label.lowercased().contains(needle) || $0.href.lowercased().contains(needle)
            }
            collapsedSecondaryTools = []
        } else if showSecondaryTools {
            filteredTools = allTools
            collapsedSecondaryTools = []
        } else {
            filteredTools = allTools.filter { $0.tier == .core }
            collapsedSecondaryTools = allTools.filter { $0.tier == .secondary }
        }
        let filteredStarters = starters.filter {
            needle.isEmpty || $0.label.lowercased().contains(needle) || $0.detail.lowercased().contains(needle)
        }

        let appItems = filteredApps.map { app in
            NavItem(
                id: "\(appPrefix)\(app.slug)",
                title: app.name,
                subtitle: app.description.isEmpty ? nil : app.description,
                icon: resolveIcon(app.icon),
                href: "/apps/\(app.slug)",
                contextMenu: [
                    MenuItem(id: openStandaloneMenu, label: "Open in Standalone Window", icon: "window"),
                    MenuItem(id: openNewTabMenu, label: "Open in New Tab", icon: "external"),
                    MenuItem(id: deleteAppMenu, label: "Delete\u{2026}", icon: "trash", destructive: true),
                ]
            )
        }
        let appEmptyText: String = {
            if loading && apps.isEmpty { return "Loading\u{2026}" }
            return trimmed.isEmpty ? "No custom apps yet." : "No custom apps match."
        }()

        var sections: [NavSection] = [
            NavSection(
                id: "your-apps",
                title: "Your apps",
                items: appItems,
                badge: appItems.isEmpty ? nil : NavBadge(text: "\(appItems.count)"),
                emptyText: appEmptyText
            ),
        ]

        func toolNavItem(_ tool: ToolEntry) -> NavItem {
            NavItem(
                id: "\(toolPrefix)\(tool.href)",
                title: tool.label,
                icon: tool.icon,
                href: tool.href,
                contextMenu: [MenuItem(id: openNewTabMenu, label: "Open in New Tab", icon: "external")]
            )
        }

        if !filteredTools.isEmpty {
            sections.append(NavSection(
                id: "tools",
                title: "Tools",
                items: filteredTools.map(toolNavItem)
            ))
        }

        if !collapsedSecondaryTools.isEmpty {
            sections.append(NavSection(
                id: "secondary-tools",
                title: "More tools",
                items: collapsedSecondaryTools.map(toolNavItem),
                collapsible: true,
                collapsed: true,
                badge: NavBadge(text: "\(collapsedSecondaryTools.count)")
            ))
        }

        if !filteredStarters.isEmpty {
            sections.append(NavSection(
                id: "starters",
                title: "Starter templates",
                items: filteredStarters.map { starter in
                    NavItem(id: "\(starterPrefix)\(starter.template.rawValue)", title: starter.label, icon: starter.icon)
                }
            ))
        }

        return NavModel(
            id: navId,
            title: "Apps",
            actions: [NavAction(id: newAppAction, label: "New app", icon: "plus", accent: true)],
            search: NavSearch(id: searchId, placeholder: "Filter apps\u{2026}", value: search),
            sections: sections
        )
    }

    public enum NavActionResult: Sendable, Equatable {
        case newApp(API.NewCustomApp.Template)
        case openPath(String, newTab: Bool)
        case openStandalone(slug: String)
        case deleteApp(slug: String)
        case search(String)
    }

    public static func navAction(for command: NativeCommand) -> NavActionResult? {
        switch command {
        case .navAction(navId, newAppAction, _, _):
            return .newApp(.blank)
        case .navAction(navId, openStandaloneMenu, let itemId?, _):
            guard itemId.hasPrefix(appPrefix) else { return nil }
            return .openStandalone(slug: String(itemId.dropFirst(appPrefix.count)))
        case .navAction(navId, openNewTabMenu, let itemId?, _):
            if itemId.hasPrefix(appPrefix) {
                return .openPath("/apps/\(itemId.dropFirst(appPrefix.count))", newTab: true)
            }
            if itemId.hasPrefix(toolPrefix) {
                return .openPath(String(itemId.dropFirst(toolPrefix.count)), newTab: true)
            }
            return nil
        case .navAction(navId, deleteAppMenu, let itemId?, _):
            guard itemId.hasPrefix(appPrefix) else { return nil }
            return .deleteApp(slug: String(itemId.dropFirst(appPrefix.count)))
        case .navSearch(navId, searchId, let value):
            return .search(value)
        case .navActivate(navId, let itemId, let newTab):
            if itemId.hasPrefix(appPrefix) {
                return .openPath("/apps/\(itemId.dropFirst(appPrefix.count))", newTab: newTab)
            }
            if itemId.hasPrefix(toolPrefix) {
                return .openPath(String(itemId.dropFirst(toolPrefix.count)), newTab: newTab)
            }
            if itemId.hasPrefix(starterPrefix) {
                let raw = String(itemId.dropFirst(starterPrefix.count))
                return .newApp(API.NewCustomApp.Template(rawValue: raw))
            }
            return nil
        default:
            return nil
        }
    }
}

public enum LandingLogic {
    public static func needsWizard(me: API.User?) -> Bool {
        OnboardingLogic.needsWizard(me: me)
    }

    public static func needsProfileSetup(name: String, email: String) -> Bool {
        let lowerEmail = email.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        return name.trimmingCharacters(in: .whitespacesAndNewlines) == "Local user"
            || lowerEmail == "me@localhost"
            || lowerEmail == "me@localhost.com"
    }

    public static func mostUsedPersona(personas: [API.Persona], fallback: String?) -> String? {
        var best: API.Persona?
        var bestDate: Date = .distantPast
        for p in personas where p.chatCount >= 1 {
            let used = p.lastUsedAt.flatMap { APIDate.parse($0) } ?? .distantPast
            if best == nil
                || p.chatCount > best!.chatCount
                || (p.chatCount == best!.chatCount && used > bestDate) {
                best = p
                bestDate = used
            }
        }
        return best?.id ?? fallback
    }

    public static func landingPath(
        me: API.User?,
        personas: [API.Persona],
        defaultPersonaId: String?,
        preferChat: Bool = false
    ) -> String {
        if needsWizard(me: me) {
            return "/chat?new"
        }
        if !preferChat {
            return "/home"
        }
        if let persona = mostUsedPersona(personas: personas, fallback: defaultPersonaId),
           let encoded = persona.addingPercentEncoding(withAllowedCharacters: .urlQueryAllowed) {
            return "/chat?new&persona=\(encoded)"
        }
        return "/chat?new"
    }
}
