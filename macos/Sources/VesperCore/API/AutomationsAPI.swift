import Foundation
import VesperClient

// MARK: - Event-Driven Automations API Models


public struct AutomationTemplate: Codable, Sendable, Equatable, Identifiable {
    public var id: String { slug }
    public var slug: String
    public var name: String
    public var tagline: String
    public var description: String
    public var triggerKind: String
    public var triggerFilter: [String: String]
    public var category: String
    public var graph: API.WorkflowGraph

    enum CodingKeys: String, CodingKey {
        case slug, name, tagline, description, category, graph
        case triggerKind = "trigger_kind"
        case triggerFilter = "trigger_filter"
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        slug = try c.decode(String.self, forKey: .slug)
        name = try c.decodeIfPresent(String.self, forKey: .name) ?? ""
        tagline = try c.decodeIfPresent(String.self, forKey: .tagline) ?? ""
        description = try c.decodeIfPresent(String.self, forKey: .description) ?? ""
        triggerKind = try c.decodeIfPresent(String.self, forKey: .triggerKind) ?? ""
        triggerFilter = try c.decodeIfPresent([String: String].self, forKey: .triggerFilter) ?? [:]
        category = try c.decodeIfPresent(String.self, forKey: .category) ?? ""
        graph = try c.decodeIfPresent(API.WorkflowGraph.self, forKey: .graph) ?? API.WorkflowGraph(edges: [], nodes: [])
    }
}

public struct AutomationTemplatesResponse: Codable, Sendable, Equatable {
    public var templates: [AutomationTemplate]

    public init(templates: [AutomationTemplate] = []) {
        self.templates = templates
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        templates = try c.decodeIfPresent([AutomationTemplate].self, forKey: .templates) ?? []
    }

    enum CodingKeys: String, CodingKey { case templates }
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

    public static func listTriggers() -> APIRequest<WorkflowTriggersResponse> {
        .get(routePath("triggers", fallback: "/automations/triggers"))
    }

    public static func createTrigger(_ body: CreateTriggerBody) -> APIRequest<TriggerMutationResponse> {
        .post(routePath("triggers", fallback: "/automations/triggers"), body: .json(body))
    }

    public static func updateTrigger(id: String, body: UpdateTriggerBody) -> APIRequest<WorkflowTrigger> {
        .patch(routePath("trigger", id: id, fallback: "/automations/triggers/\(APIPath.escape(id))"), template: "/automations/triggers/{id}", body: .json(body))
    }

    public static func deleteTrigger(id: String) -> APIRequest<APIEmpty> {
        .delete(routePath("trigger", id: id, fallback: "/automations/triggers/\(APIPath.escape(id))"), template: "/automations/triggers/{id}", decode: .empty)
    }

    public static func rotateSecret(id: String) -> APIRequest<TriggerMutationResponse> {
        .post(routePath("rotate_secret", id: id, fallback: "/automations/triggers/\(APIPath.escape(id))/rotate-secret"), template: "/automations/triggers/{id}/rotate-secret")
    }

    public static func testTrigger(
        id: String,
        payload: [String: JSONValue]? = nil,
        dryRun: Bool = true
    ) -> APIRequest<TestTriggerResult> {
        .post(
            routePath("test_trigger", id: id, fallback: "/automations/triggers/\(APIPath.escape(id))/test"),
            template: "/automations/triggers/{id}/test",
            body: .json(TestTriggerBody(payload: payload, dryRun: dryRun))
        )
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

    public static func listTemplates() -> APIRequest<AutomationTemplatesResponse> {
        .get(routePath("templates", fallback: "/automations/templates"))
    }

    public static func installTemplate(slug: String, spaceId: String? = nil) -> APIRequest<InstallTemplateResponse> {
        .post(
            routePath("install_template", id: slug, fallback: "/automations/templates/\(APIPath.escape(slug))/install"),
            template: "/automations/templates/{slug}/install",
            body: .json(InstallTemplateBody(spaceId: spaceId))
        )
    }
}

// MARK: - Catalog & Display Metadata

public enum AutomationsCatalog {
    public struct FieldSpec: Sendable, Equatable, Identifiable {
        public var id: String { key }
        public let key: String
        public let label: String
        public let placeholder: String
        public let multiline: Bool

        public init(key: String, label: String, placeholder: String, multiline: Bool = false) {
            self.key = key
            self.label = label
            self.placeholder = placeholder
            self.multiline = multiline
        }
    }

    public struct TriggerKindMeta: Sendable, Equatable, Identifiable {
        public var id: String { kind }
        public let kind: String
        public let label: String
        public let shortLabel: String
        public let icon: String
        public let summary: String
        public let untrusted: Bool
        public let filterFields: [FieldSpec]
    }

    public struct ActionKindMeta: Sendable, Equatable, Identifiable {
        public var id: String { kind }
        public let kind: String
        public let label: String
        public let icon: String
        public let summary: String
        public let approvalGated: Bool
        public let paramFields: [FieldSpec]
    }

    public struct ConditionOpMeta: Sendable, Equatable, Identifiable {
        public var id: String { op }
        public let op: String
        public let label: String
        public let needsField: Bool
        public let fieldLabel: String
        public let fieldPlaceholder: String
        public let valueLabel: String
        public let valuePlaceholder: String
    }

    public struct ToolScopeMeta: Sendable, Equatable, Identifiable {
        public var id: String { scope }
        public let scope: String
        public let label: String
        public let icon: String
    }

    private static func mapField(_ f: PeAutoFieldSpec) -> FieldSpec {
        FieldSpec(key: f.key, label: f.label, placeholder: f.placeholder, multiline: f.multiline)
    }

    private static func mapTrigger(_ t: PeAutoTriggerKindMeta) -> TriggerKindMeta {
        TriggerKindMeta(
            kind: t.kind,
            label: t.label,
            shortLabel: t.shortLabel,
            icon: t.icon,
            summary: t.summary,
            untrusted: t.untrusted,
            filterFields: t.filterFields.map(mapField)
        )
    }

    private static func mapAction(_ a: PeAutoActionKindMeta) -> ActionKindMeta {
        ActionKindMeta(
            kind: a.kind,
            label: a.label,
            icon: a.icon,
            summary: a.summary,
            approvalGated: a.approvalGated,
            paramFields: a.paramFields.map(mapField)
        )
    }

    private static let loadedCatalog: (
        triggers: [TriggerKindMeta],
        actions: [ActionKindMeta],
        conditions: [ConditionOpMeta],
        scopes: [ToolScopeMeta]
    ) = {
        let decoded = peAutoCatalog()
        return (
            decoded.eventTriggerKinds.map(mapTrigger),
            decoded.actionKinds.map(mapAction),
            decoded.conditionOps.map {
                ConditionOpMeta(
                    op: $0.op,
                    label: $0.label,
                    needsField: $0.needsField,
                    fieldLabel: $0.fieldLabel,
                    fieldPlaceholder: $0.fieldPlaceholder,
                    valueLabel: $0.valueLabel,
                    valuePlaceholder: $0.valuePlaceholder
                )
            },
            decoded.toolScopes.map {
                ToolScopeMeta(scope: $0.scope, label: $0.label, icon: $0.icon)
            }
        )
    }()

    public static var eventTriggerKinds: [TriggerKindMeta] { loadedCatalog.triggers }

    public static func triggerMeta(for kind: String) -> TriggerKindMeta {
        mapTrigger(peAutoTriggerMeta(kind: kind))
    }

    public static var actionKinds: [ActionKindMeta] { loadedCatalog.actions }

    public static func actionMeta(for kind: String?) -> ActionKindMeta? {
        peAutoActionMeta(kind: kind).map(mapAction)
    }

    public static var conditionOps: [ConditionOpMeta] { loadedCatalog.conditions }

    public static func conditionOpLabel(_ op: String?) -> String {
        peAutoConditionOpLabel(op: op)
    }

    public static var toolScopes: [ToolScopeMeta] { loadedCatalog.scopes }

    public static func eventStatusMeta(_ status: String) -> (label: String, tone: String, icon: String) {
        let meta = peAutoEventStatusMeta(status: status)
        return (meta.label, meta.tone, meta.icon)
    }

    public static func defaultSamplePayloadJSON(for kind: String) -> String {
        peAutoSamplePayloadJson(kind: kind)
    }
}
