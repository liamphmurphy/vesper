import Foundation

/// Pure logic shared by Custom Apps and Home's tool list: starter templates, slugs, icons,
/// tool tiers, legacy route redirects (`/apps`, `/apps/docs|slides|designs`, `/sheets`),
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

    /// Where a retired route now lives. `/apps` was the Custom Apps hub; its apps, tools and
    /// "New app" action moved into Home's sidebar, so old links land there.
    public static func legacyRedirectPath(for path: String) -> String? {
        switch path {
        case "/apps": return "/home"
        case "/apps/docs": return "/knowledge?kind=document"
        case "/apps/slides": return "/knowledge?kind=deck"
        case "/apps/designs": return "/knowledge?kind=design"
        case "/sheets", "/apps/sheets": return "/knowledge?kind=sheet"
        default: return nil
        }
    }

    // MARK: - Tools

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
