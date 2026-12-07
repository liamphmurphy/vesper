import Foundation
import VesperClient

/// One semantically related Knowledge page, Memory, or Chat surfaced by the local vector index.


/// One pinned or muted Auto-RAG source preference (global or chat-scoped).


/// Decay/freshness telemetry for one live memory from the Living Memory Engine.


/// Per-source Auto-RAG recall privacy setting combined with live index counts.
extension SemanticSourceSetting: Identifiable {
    public var id: String { sourceKind }
}


public enum SemanticSearchAPI {
    private static func routePath(_ route: String, id: String? = nil, fallback: String) -> String {
        peSrchRoutePath(route: route, id: id) ?? fallback
    }

    public static func related(
        kind: String,
        id: String,
        limit: Int = 10,
        includeAgent: Bool = false
    ) -> APIRequest<SemanticRelatedResponse> {
        .get(routePath("related", fallback: "/search/related"), query: APIQuery.items(
            ("kind", kind),
            ("id", id),
            ("limit", limit),
            ("include_agent", includeAgent ? true : nil)
        ))
    }

    public static func status() -> APIRequest<SemanticSearchStatus> {
        .get(routePath("status", fallback: "/search/status"))
    }

    public static func setPowerState(throttled: Bool) -> APIRequest<SemanticPowerStateResponse> {
        .post(routePath("power_state", fallback: "/search/power-state"), body: .json(SemanticPowerStateBody(throttled: throttled)))
    }

    public static func contextPreferences(chatId: String? = nil) -> APIRequest<ContextPreferencesResponse> {
        .get(routePath("context_preferences", fallback: "/search/context-preferences"), query: APIQuery.items(
            ("chat_id", chatId.flatMap { $0.isEmpty ? nil : $0 })
        ))
    }

    public static func setContextPreference(
        kind: String,
        id: String,
        mode: String,
        chatId: String? = nil
    ) -> APIRequest<ContextPreferenceMutationResponse> {
        .put(routePath("context_preferences", fallback: "/search/context-preferences"), body: .json(SetContextPreferenceBody(chatId: chatId, kind: kind, id: id, mode: mode)))
    }

    public static func deleteContextPreference(
        kind: String,
        id: String,
        chatId: String? = nil
    ) -> APIRequest<APIEmpty> {
        .delete(
            routePath("context_preferences", fallback: "/search/context-preferences"),
            query: APIQuery.items(
                ("kind", kind),
                ("id", id),
                ("chat_id", chatId.flatMap { $0.isEmpty ? nil : $0 })
            ),
            decode: .empty
        )
    }

    public static func memoryInsights(status: String = "open", kind: String? = nil) -> APIRequest<MemoryInsightsResponse> {
        .get(routePath("memory_insights", fallback: "/memories/insights"), query: APIQuery.items(
            ("status", status),
            ("kind", kind.flatMap { $0.isEmpty ? nil : $0 })
        ))
    }

    public static func runMemorySleepPass() -> APIRequest<SleepPassResponse> {
        .post(routePath("run_memory_sleep_pass", fallback: "/memories/insights/run"))
    }

    public static func resolveMemoryInsight(id: String, action: String) -> APIRequest<MemoryInsight> {
        .post(
            routePath("resolve_memory_insight", id: id, fallback: "/memories/insights/\(APIPath.escape(id))/resolve"),
            template: "/memories/insights/{id}/resolve",
            body: .json(ResolveMemoryInsightBody(action: action))
        )
    }

    public static func workspaceSearch(
        query: String,
        kinds: [String] = [],
        spaceId: String? = nil,
        limit: Int = 15
    ) -> APIRequest<SemanticWorkspaceSearchResponse> {
        .get(routePath("workspace_search", fallback: "/search/workspace"), query: APIQuery.items(
            ("q", query),
            ("limit", limit),
            ("kinds", kinds.isEmpty ? nil : kinds.joined(separator: ",")),
            ("space_id", spaceId.flatMap { $0.isEmpty ? nil : $0 })
        ))
    }

    public static func sourceSettings() -> APIRequest<SemanticSourceSettingsResponse> {
        .get(routePath("source_settings", fallback: "/search/source-settings"))
    }

    public static func updateSourceSetting(
        sourceKind: String,
        enabled: Bool,
        localOnly: Bool,
        excludedFolders: [String]
    ) -> APIRequest<SemanticSourceSetting> {
        .put(routePath("source_settings", fallback: "/search/source-settings"), body: .json(UpdateSemanticSourceSettingBody(
            sourceKind: sourceKind,
            enabled: enabled,
            localOnly: localOnly,
            excludedFolders: excludedFolders
        )))
    }

    public static func reindex() -> APIRequest<SemanticReindexResponse> {
        .post(routePath("reindex", fallback: "/search/reindex"))
    }
}

/// Pure grouping and formatting helpers for the opt-in Related Context inspector drawer.
public enum RelatedContextLogic {
    public static let enabledDefaultsKey = "VesperRelatedContextDrawerEnabled"

    public struct Section: Sendable, Equatable, Identifiable {
        public let id: String
        public let title: String
        public let icon: String
        public let items: [SemanticRelatedItem]
    }

    public static func sections(from items: [SemanticRelatedItem]) -> [Section] {
        peSrchGroupSections(kinds: items.map(\.kind)).map { sec in
            let grouped = sec.indices.compactMap { rawIdx -> SemanticRelatedItem? in
                let idx = Int(rawIdx)
                return idx >= 0 && idx < items.count ? items[idx] : nil
            }
            return Section(id: sec.id, title: sec.title, icon: sec.icon, items: grouped)
        }
    }

    public static func kindDisplayName(_ kind: String) -> String {
        peSrchKindDisplayName(kind: kind)
    }

    public static func kindIcon(_ kind: String) -> String {
        peSrchKindIcon(kind: kind)
    }

    public static func similarityBadge(_ score: Double) -> String {
        peSrchSimilarityBadge(score: score)
    }

    public static func modelDisplayName(_ model: String) -> String {
        peSrchModelDisplayName(model: model)
    }

    /// Local UI override state for a recalled-context pill after the person pins,
    /// mutes, or clears a rule during the current session (persisted turn payloads
    /// are immutable, so unpinning a server-pinned item requires an explicit `.cleared`
    /// override rather than only removing from a local set).
    public enum RecalledContextPrefOverride: Sendable, Equatable {
        case pinned(chatScoped: Bool)
        case muted(chatScoped: Bool)
        case cleared
    }

    private static func encodeOverride(_ override: RecalledContextPrefOverride?) -> PeSrchPrefOverride? {
        switch override {
        case .pinned(let chatScoped): return .pinned(chatScoped: chatScoped)
        case .muted(let chatScoped): return .muted(chatScoped: chatScoped)
        case .cleared: return .cleared
        case nil: return nil
        }
    }

    private static func decodeOverride(_ value: PeSrchPrefOverride?) -> RecalledContextPrefOverride? {
        switch value {
        case .pinned(let chatScoped): return .pinned(chatScoped: chatScoped)
        case .muted(let chatScoped): return .muted(chatScoped: chatScoped)
        case .cleared: return .cleared
        case nil: return nil
        }
    }

    private static func pinState(
        itemPinned: Bool,
        itemPinScope: String?,
        override: RecalledContextPrefOverride?
    ) -> PeSrchPinState {
        peSrchPinState(
            itemPinned: itemPinned,
            itemPinScope: itemPinScope,
            prefOverride: encodeOverride(override)
        )
    }

    public static func isPinned(
        item: ChatRecalledContextItem,
        override: RecalledContextPrefOverride?
    ) -> Bool {
        pinState(itemPinned: item.pinned, itemPinScope: item.pinScope, override: override).isPinned
    }

    public static func isMuted(override: RecalledContextPrefOverride?) -> Bool {
        pinState(itemPinned: false, itemPinScope: nil, override: override).isMuted
    }

    public static func pinScopeLabel(
        item: ChatRecalledContextItem,
        override: RecalledContextPrefOverride?
    ) -> String? {
        pinState(itemPinned: item.pinned, itemPinScope: item.pinScope, override: override).pinScopeLabel
    }

    /// Returns the `chatId` scope targets (`nil` = global) to `DELETE` when clearing
    /// a pill's pin or mute preference. Exact scopes avoid wiping unrelated rules;
    /// legacy persisted items without `pinScope` clear both scopes.
    public static func clearChatScopes(
        for item: ChatRecalledContextItem,
        override: RecalledContextPrefOverride?,
        chatId: String
    ) -> [String?] {
        peSrchClearChatScopes(
            itemPinScope: item.pinScope,
            prefOverride: encodeOverride(override),
            chatId: chatId
        )
    }

    /// Returns the local override to store after `clearChatScopes` succeeds.
    /// Clearing a chat-scoped mute over a globally-pinned item restores the
    /// underlying server global pin (`nil` override); otherwise `.cleared`.
    public static func overrideAfterClearing(
        item: ChatRecalledContextItem,
        previousOverride: RecalledContextPrefOverride?
    ) -> RecalledContextPrefOverride? {
        decodeOverride(pinState(itemPinned: item.pinned, itemPinScope: item.pinScope, override: previousOverride).overrideAfterClearing)
    }
}
