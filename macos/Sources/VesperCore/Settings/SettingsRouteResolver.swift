import Foundation
import VesperClient

/// Every section shown in the unified native Settings window (personal, personas, integrations, workspace, account, and Mac App).


/// Typed destination resolved from `/settings*`, `/customization*`, `/memory`, or `/personas`.
public enum SettingsDestination: Sendable, Equatable {
    case pane(
        pane: SettingsPane,
        personaId: String? = nil,
        memoryFocusId: String? = nil,
        secretsTab: SettingsSecretsTab = .provider,
        secretId: String? = nil,
        spaceId: String? = nil,
        anchor: String? = nil,
        runnerRunId: String? = nil
    )

    public var pane: SettingsPane? {
        if case .pane(let pane, _, _, _, _, _, _, _) = self { return pane }
        return nil
    }
}

/// Swift adapter backed by `rust/vesper-client/src/shell/settings/route_resolver.rs`.
public enum SettingsRouteResolver {
    public static let defaultPane: SettingsPane = .you

    /// Extra keywords per pane for Settings sidebar filtering (`web/lib/settings-nav.ts`).
    public static let filterKeywords: [SettingsPane: String] = {
        var out: [SettingsPane: String] = [:]
        for (raw, kw) in shSetRouteFilterKeywords() {
            if let pane = SettingsPane(rawValue: raw) {
                out[pane] = kw
            }
        }
        return out
    }()

    /// Resolves an arbitrary path or URL string (`/settings?...`, `/customization?who=...`, `/memory`, etc.)
    /// into a `SettingsDestination`, or returns `nil` when the URL does not target Settings.
    public static func resolve(_ raw: String) -> SettingsDestination? {
        guard let resolved = shSetRouteResolve(raw: raw),
              let pane = SettingsPane(rawValue: resolved.pane)
        else { return nil }
        return .pane(
            pane: pane,
            personaId: resolved.personaId,
            memoryFocusId: resolved.memoryFocusId,
            secretsTab: SettingsSecretsTab(rawValue: resolved.secretsTab) ?? .provider,
            secretId: resolved.secretId,
            spaceId: resolved.spaceId,
            anchor: resolved.anchor,
            runnerRunId: resolved.runnerRunId
        )
    }

    /// Resolves a parsed `URL` (full origin or relative against a base URL).
    public static func resolve(_ url: URL) -> SettingsDestination? {
        resolve(url.absoluteString)
    }

    /// True when every whitespace-separated word in `query` matches `label` or `extra` (case-insensitive).
    public static func matchesFilter(_ query: String, label: String, extra: String? = nil) -> Bool {
        shSetRouteMatchesFilter(query: query, label: label, extra: extra)
    }

    /// Returns whether every word in `query` matches the pane's title or its indexed keywords.
    public static func matchesPane(_ pane: SettingsPane, title: String, query: String) -> Bool {
        shSetRouteMatchesPane(pane: pane.rawValue, title: title, query: query)
    }
}
