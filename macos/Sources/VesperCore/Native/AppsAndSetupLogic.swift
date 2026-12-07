import Foundation
import VesperClient

/// Pure logic shared by Custom Apps and Home's tool list: starter templates, slugs, icons,
/// tool tiers, legacy route redirects (`/apps`, `/apps/docs|slides|designs`, `/sheets`),
/// `/` landing resolution, and `/setup` onboarding checks.
/// Backed by Rust core (`shell/workspace/apps_and_setup.rs`).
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
        shWsAppsResolveIcon(icon: icon)
    }

    public static func slugify(_ name: String) -> String {
        shWsAppsSlugify(name: name)
    }

    public static func validateSlug(_ slug: String) -> String? {
        shWsAppsValidateSlug(slug: slug)
    }

    public static func formatBytes(_ bytes: Int) -> String {
        ChatCodeReviewLogic.formatBytes(bytes)
    }

    /// Where a retired route now lives. `/apps` was the Custom Apps hub; its apps, tools and
    /// "New app" action moved into Home's sidebar, so old links land there.
    public static func legacyRedirectPath(for path: String) -> String? {
        shWsAppsLegacyRedirectPath(path: path)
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

        fileprivate init(_ raw: ShWsToolEntry) {
            self.href = raw.href
            self.label = raw.label
            self.icon = raw.icon
            self.tier = ToolTier(rawValue: raw.tier) ?? .secondary
        }
    }

    public static func toolEntries(devWorkspaceEnabled: Bool, includeSecondary: Bool = true) -> [ToolEntry] {
        shWsAppsToolEntries(devWorkspaceEnabled: devWorkspaceEnabled, includeSecondary: includeSecondary)
            .map(ToolEntry.init)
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
        shWsAppsVisibleSecondaryTools(
            devWorkspaceEnabled: devWorkspaceEnabled,
            showAllSecondary: showAllSecondary,
            optedInHrefs: Array(optedInHrefs)
        ).map(ToolEntry.init)
    }

    public static func decodePinnedToolHrefs(_ raw: String) -> Set<String> {
        Set(shWsAppsDecodePinnedToolHrefs(raw: raw))
    }

    public static func encodePinnedToolHrefs(_ hrefs: Set<String>) -> String {
        shWsAppsEncodePinnedToolHrefs(hrefs: Array(hrefs))
    }
}

public enum LandingLogic {
    public static func needsWizard(me: API.User?) -> Bool {
        OnboardingLogic.needsWizard(me: me)
    }

    public static func needsProfileSetup(name: String, email: String) -> Bool {
        shWsLandingNeedsProfileSetup(name: name, email: email)
    }

    public static func mostUsedPersona(personas: [API.Persona], fallback: String?) -> String? {
        let inputs = personas.map {
            ShWsLandingPersonaInput(id: $0.id, chatCount: Int64($0.chatCount), lastUsedAt: $0.lastUsedAt)
        }
        return shWsLandingMostUsedPersona(personas: inputs, fallback: fallback)
    }

    public static func landingPath(
        me: API.User?,
        personas: [API.Persona],
        defaultPersonaId: String?,
        preferChat: Bool = false
    ) -> String {
        let inputs = personas.map {
            ShWsLandingPersonaInput(id: $0.id, chatCount: Int64($0.chatCount), lastUsedAt: $0.lastUsedAt)
        }
        return shWsLandingPath(
            needsWizard: needsWizard(me: me),
            personas: inputs,
            defaultPersonaId: defaultPersonaId,
            preferChat: preferChat
        )
    }
}
