import Foundation
import VesperClient

// MARK: - Event-Driven Automations API Models

extension AutomationTemplate: Identifiable {
    public var id: String { slug }
}

// MARK: - API Request Builders

public enum AutomationsAPI {
    public static let invalidation = QueryInvalidation(
        resources: ["workflows", "automations"],
        prefixes: [["automations"], ["workflows"]]
    )

    private static func routePath(_ route: String, id: String? = nil, fallback: String) -> String {
        peAutoRoutePath(route: route, id: id) ?? fallback
    }

    public static func listEvents(triggerId: String? = nil, limit: Int = 50) -> APIRequest<AutomationEventsResponse> {
        .get(
            routePath("events", fallback: "/automations/events"),
            query: APIQuery.items(
                ("limit", limit),
                ("trigger_id", triggerId.flatMap { $0.isEmpty ? nil : $0 })
            )
        )
    }
}

// MARK: - Catalog & Display Metadata

