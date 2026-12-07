import Foundation
import VesperClient

// MARK: - Event-Driven Automations API Models

public struct WorkflowTrigger: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var workflowId: String
    public var workflowName: String
    public var workflowPublishedVersion: Int
    public var spaceId: String?
    public var name: String
    public var kind: String
    public var filter: [String: String]
    public var enabled: Bool
    public var cooldownSeconds: Int
    public var maxRunsPerHour: Int
    public var hasWebhookSecret: Bool
    public var webhookPath: String
    public var lastFiredAt: String?
    public var runCount: Int
    public var lastError: String
    public var createdAt: String
    public var updatedAt: String

    enum CodingKeys: String, CodingKey {
        case id, name, kind, filter, enabled
        case workflowId = "workflow_id"
        case workflowName = "workflow_name"
        case workflowPublishedVersion = "workflow_published_version"
        case spaceId = "space_id"
        case cooldownSeconds = "cooldown_seconds"
        case maxRunsPerHour = "max_runs_per_hour"
        case hasWebhookSecret = "has_webhook_secret"
        case webhookPath = "webhook_path"
        case lastFiredAt = "last_fired_at"
        case runCount = "run_count"
        case lastError = "last_error"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
    }

    public init(
        id: String,
        workflowId: String,
        workflowName: String = "",
        workflowPublishedVersion: Int = 0,
        spaceId: String? = nil,
        name: String,
        kind: String,
        filter: [String: String] = [:],
        enabled: Bool = true,
        cooldownSeconds: Int = 0,
        maxRunsPerHour: Int = 20,
        hasWebhookSecret: Bool = false,
        webhookPath: String = "",
        lastFiredAt: String? = nil,
        runCount: Int = 0,
        lastError: String = "",
        createdAt: String = "",
        updatedAt: String = ""
    ) {
        self.id = id
        self.workflowId = workflowId
        self.workflowName = workflowName
        self.workflowPublishedVersion = workflowPublishedVersion
        self.spaceId = spaceId
        self.name = name
        self.kind = kind
        self.filter = filter
        self.enabled = enabled
        self.cooldownSeconds = cooldownSeconds
        self.maxRunsPerHour = maxRunsPerHour
        self.hasWebhookSecret = hasWebhookSecret
        self.webhookPath = webhookPath
        self.lastFiredAt = lastFiredAt
        self.runCount = runCount
        self.lastError = lastError
        self.createdAt = createdAt
        self.updatedAt = updatedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        workflowId = try c.decodeIfPresent(String.self, forKey: .workflowId) ?? ""
        workflowName = try c.decodeIfPresent(String.self, forKey: .workflowName) ?? ""
        workflowPublishedVersion = try c.decodeIfPresent(Int.self, forKey: .workflowPublishedVersion) ?? 0
        spaceId = try c.decodeIfPresent(String.self, forKey: .spaceId)
        name = try c.decodeIfPresent(String.self, forKey: .name) ?? ""
        kind = try c.decodeIfPresent(String.self, forKey: .kind) ?? ""
        filter = try c.decodeIfPresent([String: String].self, forKey: .filter) ?? [:]
        enabled = try c.decodeIfPresent(Bool.self, forKey: .enabled) ?? false
        cooldownSeconds = try c.decodeIfPresent(Int.self, forKey: .cooldownSeconds) ?? 0
        maxRunsPerHour = try c.decodeIfPresent(Int.self, forKey: .maxRunsPerHour) ?? 20
        hasWebhookSecret = try c.decodeIfPresent(Bool.self, forKey: .hasWebhookSecret) ?? false
        webhookPath = try c.decodeIfPresent(String.self, forKey: .webhookPath) ?? ""
        lastFiredAt = try c.decodeIfPresent(String.self, forKey: .lastFiredAt)
        runCount = try c.decodeIfPresent(Int.self, forKey: .runCount) ?? 0
        lastError = try c.decodeIfPresent(String.self, forKey: .lastError) ?? ""
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
        updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt) ?? ""
    }
}

public struct WorkflowTriggersResponse: Codable, Sendable, Equatable {
    public var triggers: [WorkflowTrigger]

    public init(triggers: [WorkflowTrigger] = []) {
        self.triggers = triggers
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        triggers = try c.decodeIfPresent([WorkflowTrigger].self, forKey: .triggers) ?? []
    }

    enum CodingKeys: String, CodingKey { case triggers }
}

public struct TriggerMutationResponse: Codable, Sendable, Equatable {
    public var trigger: WorkflowTrigger
    public var webhookSecret: String?

    enum CodingKeys: String, CodingKey {
        case trigger
        case webhookSecret = "webhook_secret"
    }
}

public struct CreateTriggerBody: Encodable, Sendable, Equatable {
    public var workflowId: String
    public var spaceId: String?
    public var name: String
    public var kind: String
    public var filter: [String: String]
    public var enabled: Bool
    public var cooldownSeconds: Int
    public var maxRunsPerHour: Int

    enum CodingKeys: String, CodingKey {
        case workflowId = "workflow_id"
        case spaceId = "space_id"
        case name, kind, filter, enabled
        case cooldownSeconds = "cooldown_seconds"
        case maxRunsPerHour = "max_runs_per_hour"
    }

    public init(
        workflowId: String,
        spaceId: String? = nil,
        name: String,
        kind: String,
        filter: [String: String] = [:],
        enabled: Bool = true,
        cooldownSeconds: Int = 0,
        maxRunsPerHour: Int = 20
    ) {
        self.workflowId = workflowId
        self.spaceId = spaceId
        self.name = name
        self.kind = kind
        self.filter = filter
        self.enabled = enabled
        self.cooldownSeconds = cooldownSeconds
        self.maxRunsPerHour = maxRunsPerHour
    }
}

public struct UpdateTriggerBody: Encodable, Sendable, Equatable {
    public var name: String?
    public var spaceId: String?
    public var clearSpace: Bool?
    public var filter: [String: String]?
    public var enabled: Bool?
    public var cooldownSeconds: Int?
    public var maxRunsPerHour: Int?

    enum CodingKeys: String, CodingKey {
        case name, filter, enabled
        case spaceId = "space_id"
        case clearSpace = "clear_space"
        case cooldownSeconds = "cooldown_seconds"
        case maxRunsPerHour = "max_runs_per_hour"
    }

    public init(
        name: String? = nil,
        spaceId: String? = nil,
        clearSpace: Bool? = nil,
        filter: [String: String]? = nil,
        enabled: Bool? = nil,
        cooldownSeconds: Int? = nil,
        maxRunsPerHour: Int? = nil
    ) {
        self.name = name
        self.spaceId = spaceId
        self.clearSpace = clearSpace
        self.filter = filter
        self.enabled = enabled
        self.cooldownSeconds = cooldownSeconds
        self.maxRunsPerHour = maxRunsPerHour
    }
}

public struct TestTriggerBody: Encodable, Sendable, Equatable {
    public var payload: [String: JSONValue]?
    public var dryRun: Bool

    enum CodingKeys: String, CodingKey {
        case payload
        case dryRun = "dry_run"
    }

    public init(payload: [String: JSONValue]? = nil, dryRun: Bool = true) {
        self.payload = payload
        self.dryRun = dryRun
    }
}

public struct TestTriggerResult: Codable, Sendable, Equatable {
    public var matched: Bool
    public var dryRun: Bool
    public var status: String
    public var reason: String
    public var formattedInput: String
    public var eventId: String?
    public var workflowRunId: String?

    enum CodingKeys: String, CodingKey {
        case matched, status, reason
        case dryRun = "dry_run"
        case formattedInput = "formatted_input"
        case eventId = "event_id"
        case workflowRunId = "workflow_run_id"
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        matched = try c.decodeIfPresent(Bool.self, forKey: .matched) ?? false
        dryRun = try c.decodeIfPresent(Bool.self, forKey: .dryRun) ?? true
        status = try c.decodeIfPresent(String.self, forKey: .status) ?? ""
        reason = try c.decodeIfPresent(String.self, forKey: .reason) ?? ""
        formattedInput = try c.decodeIfPresent(String.self, forKey: .formattedInput) ?? ""
        eventId = try c.decodeIfPresent(String.self, forKey: .eventId)
        workflowRunId = try c.decodeIfPresent(String.self, forKey: .workflowRunId)
    }
}

public struct AutomationEvent: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var triggerId: String
    public var triggerName: String
    public var workflowName: String
    public var workflowRunId: String?
    public var eventKind: String
    public var dedupKey: String
    public var causationDepth: Int
    public var status: String
    public var detail: String
    public var createdAt: String

    enum CodingKeys: String, CodingKey {
        case id, status, detail
        case triggerId = "trigger_id"
        case triggerName = "trigger_name"
        case workflowName = "workflow_name"
        case workflowRunId = "workflow_run_id"
        case eventKind = "event_kind"
        case dedupKey = "dedup_key"
        case causationDepth = "causation_depth"
        case createdAt = "created_at"
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        triggerId = try c.decodeIfPresent(String.self, forKey: .triggerId) ?? ""
        triggerName = try c.decodeIfPresent(String.self, forKey: .triggerName) ?? ""
        workflowName = try c.decodeIfPresent(String.self, forKey: .workflowName) ?? ""
        workflowRunId = try c.decodeIfPresent(String.self, forKey: .workflowRunId)
        eventKind = try c.decodeIfPresent(String.self, forKey: .eventKind) ?? ""
        dedupKey = try c.decodeIfPresent(String.self, forKey: .dedupKey) ?? ""
        causationDepth = try c.decodeIfPresent(Int.self, forKey: .causationDepth) ?? 0
        status = try c.decodeIfPresent(String.self, forKey: .status) ?? ""
        detail = try c.decodeIfPresent(String.self, forKey: .detail) ?? ""
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
    }
}

public struct AutomationEventsResponse: Codable, Sendable, Equatable {
    public var events: [AutomationEvent]

    public init(events: [AutomationEvent] = []) {
        self.events = events
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        events = try c.decodeIfPresent([AutomationEvent].self, forKey: .events) ?? []
    }

    enum CodingKeys: String, CodingKey { case events }
}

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

public struct InstallTemplateBody: Encodable, Sendable, Equatable {
    public var spaceId: String?

    enum CodingKeys: String, CodingKey {
        case spaceId = "space_id"
    }

    public init(spaceId: String? = nil) {
        self.spaceId = spaceId
    }
}

public struct InstallTemplateResponse: Codable, Sendable, Equatable {
    public var workflow: API.Workflow
    public var trigger: WorkflowTrigger
}

private struct AutoRouteReq: Encodable { let route: String; let id: String? }
private struct AutoPathResp: Decodable { let path: String }
private struct AutoKindReq: Encodable { let kind: String }
private struct AutoOptKindReq: Encodable { let kind: String? }
private struct AutoOptOpReq: Encodable { let op: String? }
private struct AutoStatusReq: Encodable { let status: String }
private struct AutoLabelResp: Decodable { let label: String }
private struct AutoPayloadResp: Decodable { let json: String }
private struct AutoEventStatusResp: Decodable { let label: String; let tone: String; let icon: String }
private struct AutoFieldSpecDec: Decodable {
    let key: String
    let label: String
    let placeholder: String
    let multiline: Bool
}
private struct AutoTriggerKindDec: Decodable {
    let kind: String
    let label: String
    let shortLabel: String
    let icon: String
    let summary: String
    let untrusted: Bool
    let filterFields: [AutoFieldSpecDec]
}
private struct AutoActionKindDec: Decodable {
    let kind: String
    let label: String
    let icon: String
    let summary: String
    let approvalGated: Bool
    let paramFields: [AutoFieldSpecDec]
}
private struct AutoActionMetaWrap: Decodable { let meta: AutoActionKindDec? }
private struct AutoConditionOpDec: Decodable {
    let op: String
    let label: String
    let needsField: Bool
    let fieldLabel: String
    let fieldPlaceholder: String
    let valueLabel: String
    let valuePlaceholder: String
}
private struct AutoToolScopeDec: Decodable {
    let scope: String
    let label: String
    let icon: String
}
private struct AutoCatalogResp: Decodable {
    let eventTriggerKinds: [AutoTriggerKindDec]
    let actionKinds: [AutoActionKindDec]
    let conditionOps: [AutoConditionOpDec]
    let toolScopes: [AutoToolScopeDec]
}

// MARK: - API Request Builders

public enum AutomationsAPI {
    public static let invalidation = QueryInvalidation(
        resources: ["workflows", "automations"],
        prefixes: [["automations"], ["workflows"]]
    )

    private static func routePath(_ route: String, id: String? = nil, fallback: String) -> String {
        let json = peAgentsCall(
            op: "automations.route_path",
            inputJson: RustBridge.encode(AutoRouteReq(route: route, id: id))
        )
        return RustBridge.decode(AutoPathResp.self, from: json)?.path ?? fallback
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

    private static func mapField(_ f: AutoFieldSpecDec) -> FieldSpec {
        FieldSpec(key: f.key, label: f.label, placeholder: f.placeholder, multiline: f.multiline)
    }

    private static func mapTrigger(_ t: AutoTriggerKindDec) -> TriggerKindMeta {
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

    private static func mapAction(_ a: AutoActionKindDec) -> ActionKindMeta {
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
        let json = peAgentsCall(op: "automations.catalog", inputJson: "{}")
        guard let decoded = RustBridge.decode(AutoCatalogResp.self, from: json) else {
            return ([], [], [], [])
        }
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
        let json = peAgentsCall(op: "automations.trigger_meta", inputJson: RustBridge.encode(AutoKindReq(kind: kind)))
        if let decoded = RustBridge.decode(AutoTriggerKindDec.self, from: json) {
            return mapTrigger(decoded)
        }
        return TriggerKindMeta(kind: "chat", label: "Chat Message", shortLabel: "Chat", icon: "bubble.left", summary: "Started from a chat message or /workflow.", untrusted: false, filterFields: [])
    }

    public static var actionKinds: [ActionKindMeta] { loadedCatalog.actions }

    public static func actionMeta(for kind: String?) -> ActionKindMeta? {
        let json = peAgentsCall(op: "automations.action_meta", inputJson: RustBridge.encode(AutoOptKindReq(kind: kind)))
        return RustBridge.decode(AutoActionMetaWrap.self, from: json)?.meta.map(mapAction)
    }

    public static var conditionOps: [ConditionOpMeta] { loadedCatalog.conditions }

    public static func conditionOpLabel(_ op: String?) -> String {
        let json = peAgentsCall(op: "automations.condition_op_label", inputJson: RustBridge.encode(AutoOptOpReq(op: op)))
        return RustBridge.decode(AutoLabelResp.self, from: json)?.label ?? (op ?? "contains")
    }

    public static var toolScopes: [ToolScopeMeta] { loadedCatalog.scopes }

    public static func eventStatusMeta(_ status: String) -> (label: String, tone: String, icon: String) {
        let json = peAgentsCall(op: "automations.event_status_meta", inputJson: RustBridge.encode(AutoStatusReq(status: status)))
        if let decoded = RustBridge.decode(AutoEventStatusResp.self, from: json) {
            return (decoded.label, decoded.tone, decoded.icon)
        }
        return (status.capitalized, "neutral", "circle")
    }

    public static func defaultSamplePayloadJSON(for kind: String) -> String {
        let json = peAgentsCall(op: "automations.sample_payload", inputJson: RustBridge.encode(AutoKindReq(kind: kind)))
        return RustBridge.decode(AutoPayloadResp.self, from: json)?.json ?? "{}"
    }
}
