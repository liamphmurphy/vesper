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
}
