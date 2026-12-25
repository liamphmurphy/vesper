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

    public static func formatBytes(_ bytes: Int) -> String {
        ChatCodeReviewLogic.formatBytes(bytes)
    }

    // MARK: - Tools

    public static let showSecondaryToolsDefaultsKey = "VesperShowSecondaryTools"
    public static let pinnedSecondaryToolsDefaultsKey = "VesperPinnedSecondaryTools"

    public static func decodePinnedToolHrefs(_ raw: String) -> Set<String> {
        Set(shWsAppsDecodePinnedToolHrefs(raw: raw))
    }

    public static func encodePinnedToolHrefs(_ hrefs: Set<String>) -> String {
        shWsAppsEncodePinnedToolHrefs(hrefs: Array(hrefs))
    }
}

