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

    public static func reindex() -> APIRequest<SemanticReindexResponse> {
        .post(routePath("reindex", fallback: "/search/reindex"))
    }
}

