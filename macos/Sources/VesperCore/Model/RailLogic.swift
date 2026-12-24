import Foundation
import VesperClient

/// Pure model builder, filtering, and action routing for the native macOS right rail.
/// Swift model for the right rail,
/// so the native shell owns the rail without needing `AppShell` mounted in a hidden `WKWebView`.
/// Backed by the Rust core (`shell/nav/rail.rs`).
public enum RailLogic {
    // MARK: - Item ids

    public static let prItemId = "pr"
    public static let needsYouItemId = "needsYou"
    public static let settingsItemId = "settings"

    // MARK: - Types

    public struct ReviewFilterPrefs: Codable, Sendable, Equatable {
        public var direct: Bool
        public var team: Bool

        public init(direct: Bool = true, team: Bool = true) {
            self.direct = direct
            self.team = team
        }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            direct = try c.decodeIfPresent(Bool.self, forKey: .direct) ?? true
            team = try c.decodeIfPresent(Bool.self, forKey: .team) ?? true
        }
    }

    public enum ReviewPrefKey: String, Sendable, Equatable {
        case direct
        case team
    }

    public struct ReviewCounts: Sendable, Equatable {
        public var direct: Int
        public var team: Int

        public init(direct: Int = 0, team: Int = 0) {
            self.direct = direct
            self.team = team
        }
    }

    public struct ReviewInput: Sendable, Equatable {
        public var configured: Bool
        public var requests: [API.GitHubReviewRequest]
        public var approved: Int
        public var prefs: ReviewFilterPrefs
        public var counts: ReviewCounts
        public var dismissed: Int

        public init(
            configured: Bool = false,
            requests: [API.GitHubReviewRequest] = [],
            approved: Int = 0,
            prefs: ReviewFilterPrefs = ReviewFilterPrefs(),
            counts: ReviewCounts = ReviewCounts(),
            dismissed: Int = 0
        ) {
            self.configured = configured
            self.requests = requests
            self.approved = approved
            self.prefs = prefs
            self.counts = counts
            self.dismissed = dismissed
        }
    }

    public enum RailAction: Sendable, Equatable {
        case dockTab(String)
        case openSettings(SettingsDestination?)
        case openExternalURL(URL)
        case refreshReviews
        case clearReviews
        case dismissReview(String)
        case restoreReviews
        case toggleReviewPref(ReviewPrefKey)
        case navigate(String)
    }

    // MARK: - GitHub review requests

    public static func dismiss(
        _ items: [API.GitHubReviewRequest],
        in dismissed: [String: String]
    ) -> [String: String] {
        guard !items.isEmpty else { return dismissed }
        var next = dismissed
        for item in items {
            next[item.id] = shNavRailDismissMarker(updatedAt: item.updatedAt)
        }
        return next
    }

    public static func restore(
        _ items: [API.GitHubReviewRequest],
        from dismissed: [String: String]
    ) -> [String: String] {
        var next = dismissed
        for item in items {
            next.removeValue(forKey: item.id)
        }
        return next
    }

    public static func buildReviewInput(
        response: API.GitHubReviewRequestsResponse?,
        dismissed: [String: String],
        prefs: ReviewFilterPrefs,
        approved: Int
    ) -> ReviewInput {
        let all = response?.items ?? []
        let summary = shNavRailSummarizeReviews(
            items: all.map(rustReviewInput),
            dismissed: dismissed,
            prefs: ShNavReviewFilterPrefs(direct: prefs.direct, team: prefs.team)
        )
        let visible = summary.visibleIndices.compactMap { idx -> API.GitHubReviewRequest? in
            let i = Int(idx)
            return i < all.count ? all[i] : nil
        }
        return ReviewInput(
            configured: response?.configured ?? false,
            requests: visible,
            approved: approved,
            prefs: prefs,
            counts: ReviewCounts(direct: Int(summary.counts.direct), team: Int(summary.counts.team)),
            dismissed: Int(summary.dismissedCount)
        )
    }

    private static func rustReviewInput(_ pr: API.GitHubReviewRequest) -> ShNavReviewItemInput {
        ShNavReviewItemInput(
            id: pr.id,
            repository: pr.repository,
            number: Int64(pr.number),
            title: pr.title,
            updatedAt: pr.updatedAt,
            direct: pr.direct,
            team: pr.team
        )
    }

    private static func swiftBadge(_ raw: ShNavRailBadge?) -> AreaBadge? {
        guard let raw else { return nil }
        let tone: Tone? = switch raw.tone {
        case "human": .human
        case "accent": .accent
        case "done": .done
        default: nil
        }
        return AreaBadge(text: raw.text, tone: tone)
    }

    // MARK: - Whole rail model

    public static func buildModel(
        dock: [RailItem],
        pathname: String,
        review: ReviewInput,
        needsYou: Int,
        unreadUpdates: Int = 0,
        settingsNeedYou: Bool
    ) -> RailModel {
        let chrome = shNavRailBuildChrome(
            pathname: pathname,
            needsYou: Int64(needsYou),
            unreadUpdates: Int64(unreadUpdates),
            settingsNeedYou: settingsNeedYou
        )
        let settings = RailItem(
            id: settingsItemId,
            label: chrome.settingsLabel,
            icon: "gear",
            badge: swiftBadge(chrome.settingsBadge),
            active: chrome.settingsActive
        )
        let needsItem = RailItem(
            id: needsYouItemId,
            label: chrome.needsLabel,
            icon: "inbox",
            badge: swiftBadge(chrome.needsBadge),
            kind: .needsYou
        )
        let middle: [RailItem] = [reviewItem(review), needsItem]
        return RailModel(top: dock, middle: middle, foot: [settings])
    }

    private static func reviewItem(_ r: ReviewInput) -> RailItem {
        let pres = shNavRailBuildReviewPresentation(
            configured: r.configured,
            visible: r.requests.map(rustReviewInput),
            counts: ShNavReviewCounts(direct: Int64(r.counts.direct), team: Int64(r.counts.team)),
            prefs: ShNavReviewFilterPrefs(direct: r.prefs.direct, team: r.prefs.team),
            dismissedCount: Int64(r.dismissed),
            approved: Int64(r.approved)
        )
        let menu: [MenuItem] = pres.menu.map { item in
            if item.separator {
                return MenuItem(id: item.id, separator: true)
            }
            let children: [MenuItem]? = item.children.isEmpty ? nil : item.children.map { child in
                MenuItem(id: child.id, label: child.label, icon: child.icon)
            }
            return MenuItem(
                id: item.id,
                label: item.label,
                icon: item.icon,
                disabled: item.disabled ? true : nil,
                checked: item.checked,
                children: children
            )
        }
        return RailItem(
            id: prItemId,
            label: pres.label,
            icon: "pr",
            badge: swiftBadge(pres.badge),
            menu: menu
        )
    }
}
