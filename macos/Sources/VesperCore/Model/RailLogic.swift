import Foundation
import VesperClient

/// Pure model builder, filtering, and action routing for the native macOS right rail.
/// Swift counterpart of `web/lib/native-shell/models/rail.ts` and `web/lib/github-reviews.ts`
/// so the native shell owns the rail without needing `AppShell` mounted in a hidden `WKWebView`.
/// Backed by the Rust core (`shell/nav/rail.rs`).
public enum RailLogic {
    // MARK: - Item ids

    public static let dockTabPrefix = "dock.tab:"
    public static let prItemId = "pr"
    public static let prSetupId = "pr.setup"
    public static let prOpenPrefix = "pr:"
    public static let prDismissPrefix = "pr.dismiss:"
    public static let prClearId = "pr.clear"
    public static let prRestoreId = "pr.restore"
    public static let prRefreshId = "pr.refresh"
    public static let prDirectId = "pr.direct"
    public static let prTeamId = "pr.team"
    public static let needsYouItemId = "needsYou"
    public static let customizationItemId = "customization"
    public static let settingsItemId = "settings"

    public static let maxListedPRs = 15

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

    // MARK: - Dock items

    /// Builds the top rail items (`dock.tab:<id>`) directly from an `InspectorModel`.
    public static func dockItems(from model: InspectorModel?, poppedOut: Bool = false) -> [RailItem] {
        guard let model, !model.tabs.isEmpty else { return [] }
        let activeId = InspectorLogic.activeTab(in: model)?.id
        let inputs = model.tabs.map { tab in
            ShNavRailDockTabInput(
                id: tab.id,
                label: tab.label,
                icon: tab.icon,
                busy: tab.busy == true,
                unread: tab.unread == true
            )
        }
        return shNavRailDockItems(
            tabs: inputs,
            open: model.open,
            poppedOut: poppedOut,
            activeTabId: activeId
        ).map { item in
            RailItem(
                id: item.id,
                label: item.label,
                icon: item.icon,
                badge: item.hasUnreadBadge ? AreaBadge(tone: .human) : nil,
                status: item.isBusyAccent ? .accent : nil,
                active: item.active
            )
        }
    }

    /// Chooses the top dock items for the active tab: native screens always derive them from their
    /// effective inspector; web screens keep the page's own dock items (including web action tabs
    /// like "Start playground") when present.
    public static func effectiveRailTop(
        nativeActive: Bool,
        inspector: InspectorModel?,
        poppedOut: Bool = false,
        pageRailTop: [RailItem]? = nil
    ) -> [RailItem] {
        if nativeActive {
            return dockItems(from: inspector, poppedOut: poppedOut)
        }
        if let pageRailTop, !pageRailTop.isEmpty {
            return pageRailTop
        }
        return dockItems(from: inspector, poppedOut: poppedOut)
    }

    // MARK: - GitHub review requests

    public static func dismissMarker(_ updatedAt: String) -> String {
        shNavRailDismissMarker(updatedAt: updatedAt)
    }

    public static func parseReviewFilterPrefs(_ raw: String?) -> ReviewFilterPrefs {
        let parsed = shNavRailParseReviewFilterPrefs(raw: raw)
        return ReviewFilterPrefs(direct: parsed.direct, team: parsed.team)
    }

    public static func encodeReviewFilterPrefs(_ prefs: ReviewFilterPrefs) -> String? {
        shNavRailEncodeReviewFilterPrefs(prefs: ShNavReviewFilterPrefs(direct: prefs.direct, team: prefs.team))
    }

    public static func parseDismissedReviews(_ raw: String?) -> [String: String] {
        shNavRailParseDismissedReviews(raw: raw)
    }

    public static func encodeDismissedReviews(_ dismissed: [String: String]) -> String? {
        shNavRailEncodeDismissedReviews(dismissed: dismissed)
    }

    public static func isDismissed(_ item: API.GitHubReviewRequest, in dismissed: [String: String]) -> Bool {
        shNavRailIsDismissed(id: item.id, updatedAt: item.updatedAt, dismissed: dismissed)
    }

    public static func excludeDismissed(
        _ items: [API.GitHubReviewRequest],
        dismissed: [String: String]
    ) -> [API.GitHubReviewRequest] {
        items.filter { !isDismissed($0, in: dismissed) }
    }

    public static func dismiss(
        _ items: [API.GitHubReviewRequest],
        in dismissed: [String: String]
    ) -> [String: String] {
        guard !items.isEmpty else { return dismissed }
        var next = dismissed
        for item in items {
            next[item.id] = dismissMarker(item.updatedAt)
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

    public static func filterReviews(
        _ items: [API.GitHubReviewRequest],
        prefs: ReviewFilterPrefs
    ) -> [API.GitHubReviewRequest] {
        items.filter { (prefs.direct && $0.direct) || (prefs.team && $0.team) }
    }

    public static func countReviews(_ items: [API.GitHubReviewRequest]) -> ReviewCounts {
        let summary = shNavRailSummarizeReviews(
            items: items.map(rustReviewInput),
            dismissed: [:],
            prefs: ShNavReviewFilterPrefs(direct: true, team: true)
        )
        return ReviewCounts(direct: Int(summary.counts.direct), team: Int(summary.counts.team))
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

    // MARK: - Settings attention

    /// Sidebar/rail attention dot: secrets can't be stored, or a required harness key is missing.
    public static func settingsNeedAttention(_ list: API.SecretList?) -> Bool {
        guard let list else { return false }
        return !list.keyConfigured || !ProviderSecretsHelpers.missingConnections(list.secrets).isEmpty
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

    // MARK: - Actions

    public static func resolveAction(
        itemId: String,
        menuItemId: String?,
        reviewURL: (String) -> String?
    ) -> RailAction? {
        var resolvedURL: String?
        if itemId == prItemId, let menuItemId, menuItemId.hasPrefix(prOpenPrefix) {
            let id = String(menuItemId.dropFirst(prOpenPrefix.count))
            if !id.isEmpty {
                resolvedURL = reviewURL(id)
            }
        }
        guard let raw = shNavRailResolveAction(
            itemId: itemId,
            menuItemId: menuItemId,
            resolvedReviewUrl: resolvedURL
        ) else { return nil }
        switch raw {
        case .dockTab(let tabId):
            return .dockTab(tabId)
        case .openSettings(let pane):
            guard let pane else { return .openSettings(nil) }
            switch pane {
            case "memory": return .openSettings(.pane(pane: .memory))
            case "secrets": return .openSettings(.pane(pane: .secrets))
            default: return .openSettings(nil)
            }
        case .openExternalUrl(let urlStr):
            guard let url = URL(string: urlStr) else { return nil }
            return .openExternalURL(url)
        case .refreshReviews:
            return .refreshReviews
        case .clearReviews:
            return .clearReviews
        case .dismissReview(let id):
            return .dismissReview(id)
        case .restoreReviews:
            return .restoreReviews
        case .toggleReviewPref(let key):
            return ReviewPrefKey(rawValue: key).map { .toggleReviewPref($0) }
        case .navigate(let path):
            return .navigate(path)
        }
    }

    // MARK: - Formatting helpers

    /// Keyboard shortcut hint shown beside a right-rail hover tooltip when a global shortcut exists.
    public static func tooltipHint(for item: RailItem) -> String? {
        shNavRailTooltipHint(
            itemId: item.id,
            active: item.active == true,
            outlineTabId: ChatInspectorLogic.outlineTabId,
            defaultCompanionTabId: InspectorLogic.defaultCompanionTabId
        )
    }
}
