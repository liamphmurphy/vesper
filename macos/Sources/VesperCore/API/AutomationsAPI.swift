import Foundation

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

// MARK: - API Request Builders

public enum AutomationsAPI {
    public static let invalidation = QueryInvalidation(
        resources: ["workflows", "automations"],
        prefixes: [["automations"], ["workflows"]]
    )

    public static func listTriggers() -> APIRequest<WorkflowTriggersResponse> {
        APIRequest(
            method: "GET",
            template: "/automations/triggers",
            path: "/api/v1/automations/triggers",
            decode: .json
        )
    }

    public static func createTrigger(_ body: CreateTriggerBody) -> APIRequest<TriggerMutationResponse> {
        APIRequest(
            method: "POST",
            template: "/automations/triggers",
            path: "/api/v1/automations/triggers",
            body: .json(body),
            decode: .json
        )
    }

    public static func updateTrigger(id: String, body: UpdateTriggerBody) -> APIRequest<WorkflowTrigger> {
        APIRequest(
            method: "PATCH",
            template: "/automations/triggers/{id}",
            path: "/api/v1/automations/triggers/\(APIPath.escape(id))",
            body: .json(body),
            decode: .json
        )
    }

    public static func deleteTrigger(id: String) -> APIRequest<APIEmpty> {
        APIRequest(
            method: "DELETE",
            template: "/automations/triggers/{id}",
            path: "/api/v1/automations/triggers/\(APIPath.escape(id))",
            decode: .empty
        )
    }

    public static func rotateSecret(id: String) -> APIRequest<TriggerMutationResponse> {
        APIRequest(
            method: "POST",
            template: "/automations/triggers/{id}/rotate-secret",
            path: "/api/v1/automations/triggers/\(APIPath.escape(id))/rotate-secret",
            decode: .json
        )
    }

    public static func testTrigger(
        id: String,
        payload: [String: JSONValue]? = nil,
        dryRun: Bool = true
    ) -> APIRequest<TestTriggerResult> {
        APIRequest(
            method: "POST",
            template: "/automations/triggers/{id}/test",
            path: "/api/v1/automations/triggers/\(APIPath.escape(id))/test",
            body: .json(TestTriggerBody(payload: payload, dryRun: dryRun)),
            decode: .json
        )
    }

    public static func listEvents(triggerId: String? = nil, limit: Int = 50) -> APIRequest<AutomationEventsResponse> {
        var query = [URLQueryItem(name: "limit", value: String(limit))]
        if let triggerId, !triggerId.isEmpty {
            query.append(URLQueryItem(name: "trigger_id", value: triggerId))
        }
        return APIRequest(
            method: "GET",
            template: "/automations/events",
            path: "/api/v1/automations/events",
            query: query,
            decode: .json
        )
    }

    public static func listTemplates() -> APIRequest<AutomationTemplatesResponse> {
        APIRequest(
            method: "GET",
            template: "/automations/templates",
            path: "/api/v1/automations/templates",
            decode: .json
        )
    }

    public static func installTemplate(slug: String, spaceId: String? = nil) -> APIRequest<InstallTemplateResponse> {
        APIRequest(
            method: "POST",
            template: "/automations/templates/{slug}/install",
            path: "/api/v1/automations/templates/\(APIPath.escape(slug))/install",
            body: .json(InstallTemplateBody(spaceId: spaceId)),
            decode: .json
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

    public static let eventTriggerKinds: [TriggerKindMeta] = [
        TriggerKindMeta(
            kind: "recording_finished",
            label: "Recording Finished",
            shortLabel: "Recording",
            icon: "waveform",
            summary: "Fires when a local meeting or voice memo finishes transcribing.",
            untrusted: false,
            filterFields: [
                FieldSpec(key: "min_duration_sec", label: "Min duration (sec)", placeholder: "60"),
                FieldSpec(key: "title_contains", label: "Title contains", placeholder: "Standup"),
                FieldSpec(key: "source_kind", label: "Source kind", placeholder: "meeting, voice_memo, or session"),
            ]
        ),
        TriggerKindMeta(
            kind: "calendar_upcoming",
            label: "Meeting Starting Soon",
            shortLabel: "Pre-Meeting",
            icon: "calendar.badge.clock",
            summary: "Fires N minutes before a scheduled calendar event starts.",
            untrusted: false,
            filterFields: [
                FieldSpec(key: "lead_minutes", label: "Lead minutes", placeholder: "10"),
                FieldSpec(key: "calendar_name", label: "Calendar name", placeholder: "Work"),
                FieldSpec(key: "title_contains", label: "Title contains", placeholder: "1:1"),
                FieldSpec(key: "attendee_contains", label: "Attendee contains", placeholder: "Julia"),
            ]
        ),
        TriggerKindMeta(
            kind: "calendar_ended",
            label: "Meeting Ended",
            shortLabel: "Post-Meeting",
            icon: "calendar.badge.checkmark",
            summary: "Fires shortly after a calendar event concludes.",
            untrusted: false,
            filterFields: [
                FieldSpec(key: "calendar_name", label: "Calendar name", placeholder: "Work"),
                FieldSpec(key: "title_contains", label: "Title contains", placeholder: "Design Review"),
                FieldSpec(key: "attendee_contains", label: "Attendee contains", placeholder: "Julia"),
            ]
        ),
        TriggerKindMeta(
            kind: "mail_matched",
            label: "Mail Matched Rule",
            shortLabel: "Mail Rule",
            icon: "envelope.badge",
            summary: "Fires when Mail Butler triages or moves a matching email (strict untrusted framing).",
            untrusted: true,
            filterFields: [
                FieldSpec(key: "folder", label: "Target or source folder", placeholder: "Receipts"),
                FieldSpec(key: "sender", label: "Sender contains", placeholder: "airline.com"),
                FieldSpec(key: "subject_contains", label: "Subject contains", placeholder: "Receipt"),
                FieldSpec(key: "action", label: "Triage action", placeholder: "move or keep"),
            ]
        ),
        TriggerKindMeta(
            kind: "pr_event",
            label: "PR / CI Event",
            shortLabel: "PR / CI",
            icon: "arrow.triangle.pull",
            summary: "Fires on PR review comments, approvals, merges, or CI failures.",
            untrusted: false,
            filterFields: [
                FieldSpec(key: "event_type", label: "Event type", placeholder: "ci_failed, review_comment, merged"),
                FieldSpec(key: "repo_contains", label: "Repository contains", placeholder: "vesper"),
            ]
        ),
        TriggerKindMeta(
            kind: "knowledge_updated",
            label: "Knowledge Page Saved",
            shortLabel: "Knowledge",
            icon: "doc.text.magnifyingglass",
            summary: "Fires when a page matching a folder prefix or tag is saved.",
            untrusted: false,
            filterFields: [
                FieldSpec(key: "folder_prefix", label: "Folder prefix", placeholder: "Projects/Vesper"),
                FieldSpec(key: "tag", label: "Tag", placeholder: "decision"),
                FieldSpec(key: "path_contains", label: "Path contains", placeholder: "Roadmap"),
            ]
        ),
        TriggerKindMeta(
            kind: "webhook",
            label: "Local / Tailscale Webhook",
            shortLabel: "Webhook",
            icon: "network",
            summary: "Secret-authenticated inbound HTTP POST trigger (strict untrusted framing).",
            untrusted: true,
            filterFields: [
                FieldSpec(key: "event_type", label: "Expected event_type", placeholder: "deploy_done"),
            ]
        ),
    ]

    public static func triggerMeta(for kind: String) -> TriggerKindMeta {
        if let found = eventTriggerKinds.first(where: { $0.kind == kind }) {
            return found
        }
        switch kind {
        case "schedule":
            return TriggerKindMeta(kind: "schedule", label: "Schedule", shortLabel: "Schedule", icon: "clock", summary: "Scheduled cron trigger.", untrusted: false, filterFields: [])
        default:
            return TriggerKindMeta(kind: "chat", label: "Chat Message", shortLabel: "Chat", icon: "bubble.left", summary: "Started from a chat message or /workflow.", untrusted: false, filterFields: [])
        }
    }

    public static let actionKinds: [ActionKindMeta] = [
        ActionKindMeta(
            kind: "create_reminder",
            label: "Create Reminder",
            icon: "checklist",
            summary: "Creates a native Vesper/Apple Reminder immediately.",
            approvalGated: false,
            paramFields: [
                FieldSpec(key: "title", label: "Reminder title", placeholder: "Follow up on {{trigger.output}}"),
                FieldSpec(key: "due_at", label: "Due (ISO8601 or +24h)", placeholder: "+24h"),
                FieldSpec(key: "list_name", label: "Reminder list", placeholder: "Work"),
                FieldSpec(key: "notes", label: "Notes (empty uses parent output)", placeholder: "{{summarize.output}}", multiline: true),
            ]
        ),
        ActionKindMeta(
            kind: "append_sheet_row",
            label: "Append Sheet Row",
            icon: "tablecells",
            summary: "Appends a structured row to the next open line of a Native Sheet.",
            approvalGated: false,
            paramFields: [
                FieldSpec(key: "workbook_title", label: "Workbook title", placeholder: "Expenses 2026"),
                FieldSpec(key: "sheet_name", label: "Sheet tab name (optional)", placeholder: "Sheet 1"),
                FieldSpec(key: "values", label: "JSON array or CSV cells", placeholder: "[\"2026-11-30\", \"Delta\", \"420.00\"]", multiline: true),
            ]
        ),
        ActionKindMeta(
            kind: "propose_mail_draft",
            label: "Stage Mail Draft",
            icon: "envelope.arrow.triangle.branch",
            summary: "Stages an approval-gated email draft in Mail (never auto-sent).",
            approvalGated: true,
            paramFields: [
                FieldSpec(key: "to", label: "To (comma separated)", placeholder: "julia@example.com"),
                FieldSpec(key: "subject", label: "Subject", placeholder: "Meeting follow-up"),
                FieldSpec(key: "body", label: "Body (empty uses parent output)", placeholder: "{{summarize.output}}", multiline: true),
                FieldSpec(key: "reason", label: "Approval reason", placeholder: "Drafted by post-meeting workflow"),
            ]
        ),
        ActionKindMeta(
            kind: "propose_calendar_event",
            label: "Propose Calendar Event",
            icon: "calendar.badge.plus",
            summary: "Stages an approval-gated Calendar event proposal for review.",
            approvalGated: true,
            paramFields: [
                FieldSpec(key: "title", label: "Event title", placeholder: "Flight SFO -> SEA"),
                FieldSpec(key: "start_at", label: "Start (ISO8601 or +2h)", placeholder: "+24h"),
                FieldSpec(key: "end_at", label: "End (ISO8601 or +1h)", placeholder: "+25h"),
                FieldSpec(key: "location", label: "Location", placeholder: "SFO Terminal 2"),
                FieldSpec(key: "notes", label: "Notes (empty uses parent output)", placeholder: "{{extract.output}}", multiline: true),
            ]
        ),
        ActionKindMeta(
            kind: "export_knowledge",
            label: "Export Knowledge Note",
            icon: "doc.badge.plus",
            summary: "Creates or appends a permanent Markdown page in Knowledge.",
            approvalGated: false,
            paramFields: [
                FieldSpec(key: "path", label: "Knowledge path", placeholder: "Meetings/Summary"),
                FieldSpec(key: "mode", label: "Mode (replace or append)", placeholder: "append"),
                FieldSpec(key: "body", label: "Body (empty uses parent output)", placeholder: "{{summarize.output}}", multiline: true),
            ]
        ),
        ActionKindMeta(
            kind: "custom_app_sql",
            label: "Custom App SQL",
            icon: "cylinder.split.1x2",
            summary: "Runs a deterministic SQL statement against one of your Custom Apps.",
            approvalGated: false,
            paramFields: [
                FieldSpec(key: "slug", label: "Custom App slug", placeholder: "finance-tracker"),
                FieldSpec(key: "sql", label: "SQL query / statement", placeholder: "INSERT INTO ledger (note) VALUES ('{{input}}');", multiline: true),
            ]
        ),
        ActionKindMeta(
            kind: "http_webhook",
            label: "HTTP Webhook",
            icon: "paperplane",
            summary: "Sends a JSON POST/PUT/PATCH webhook to an HTTPS or local/Tailscale endpoint.",
            approvalGated: false,
            paramFields: [
                FieldSpec(key: "url", label: "Endpoint URL", placeholder: "https://hooks.example.com/vesper"),
                FieldSpec(key: "method", label: "HTTP method", placeholder: "POST"),
                FieldSpec(key: "body", label: "JSON payload (empty uses parent output)", placeholder: "{\"summary\":\"{{step.output}}\"}", multiline: true),
            ]
        ),
    ]

    public static func actionMeta(for kind: String?) -> ActionKindMeta? {
        guard let kind, !kind.isEmpty else { return nil }
        return actionKinds.first(where: { $0.kind == kind })
    }

    public static let conditionOps: [ConditionOpMeta] = [
        ConditionOpMeta(op: "contains", label: "Contains text", needsField: false, fieldLabel: "Source node ID (optional)", fieldPlaceholder: "Leave blank for parent output", valueLabel: "Contains substring", valuePlaceholder: "ACTION ITEMS:"),
        ConditionOpMeta(op: "not_contains", label: "Does not contain", needsField: false, fieldLabel: "Source node ID (optional)", fieldPlaceholder: "Leave blank for parent output", valueLabel: "Missing substring", valuePlaceholder: "NO ACTION ITEMS"),
        ConditionOpMeta(op: "equals", label: "Equals exactly", needsField: false, fieldLabel: "Source node ID (optional)", fieldPlaceholder: "Leave blank for parent output", valueLabel: "Expected value", valuePlaceholder: "urgent"),
        ConditionOpMeta(op: "matches", label: "Regex matches", needsField: false, fieldLabel: "Source node ID (optional)", fieldPlaceholder: "Leave blank for parent output", valueLabel: "Regular expression", valuePlaceholder: "(flight|hotel|receipt)"),
        ConditionOpMeta(op: "json_field", label: "JSON field / switch", needsField: true, fieldLabel: "JSON dot-path", fieldPlaceholder: "kind or receipt.category", valueLabel: "Expected value (blank = switch value)", valuePlaceholder: "travel"),
        ConditionOpMeta(op: "check_passed", label: "Upstream check passed", needsField: true, fieldLabel: "Check node ID (optional)", fieldPlaceholder: "check_1", valueLabel: "Unused", valuePlaceholder: ""),
    ]

    public static func conditionOpLabel(_ op: String?) -> String {
        conditionOps.first(where: { $0.op == op })?.label ?? (op ?? "contains")
    }

    public static let toolScopes: [ToolScopeMeta] = [
        ToolScopeMeta(scope: "knowledge", label: "Knowledge", icon: "doc.text"),
        ToolScopeMeta(scope: "workspace_search", label: "Context Fabric", icon: "sparkles"),
        ToolScopeMeta(scope: "calendar", label: "Calendar", icon: "calendar"),
        ToolScopeMeta(scope: "reminders", label: "Reminders", icon: "checklist"),
        ToolScopeMeta(scope: "mail_read", label: "Mail (Read)", icon: "envelope"),
        ToolScopeMeta(scope: "recordings", label: "Recordings", icon: "waveform"),
        ToolScopeMeta(scope: "sheets", label: "Sheets", icon: "tablecells"),
        ToolScopeMeta(scope: "custom_apps", label: "Custom Apps", icon: "app.dashed"),
        ToolScopeMeta(scope: "connectors", label: "MCP Connectors", icon: "puzzlepiece.extension"),
    ]

    public static func eventStatusMeta(_ status: String) -> (label: String, tone: String, icon: String) {
        switch status {
        case "fired": return ("Fired", "done", "bolt.fill")
        case "dry_run": return ("Dry Run", "accent", "flask")
        case "filtered": return ("Filtered", "neutral", "line.3.horizontal.decrease.circle")
        case "deduped": return ("Deduped", "neutral", "doc.on.doc")
        case "rate_limited": return ("Rate Limited", "human", "gauge.with.dots.needle.33percent")
        case "loop_blocked": return ("Loop Guard", "blocked", "hand.raised.fill")
        case "error": return ("Error", "blocked", "exclamationmark.triangle.fill")
        default: return (status.capitalized, "neutral", "circle")
        }
    }

    public static func defaultSamplePayloadJSON(for kind: String) -> String {
        switch kind {
        case "recording_finished":
            return """
            {
              "title": "Weekly Architecture Sync",
              "source_kind": "meeting",
              "duration_sec": 1800,
              "summary": "Agreed to ship Automations v1 and follow up with Julia on Q4 milestones."
            }
            """
        case "calendar_upcoming", "calendar_ended":
            return """
            {
              "title": "Design Review with Julia",
              "calendar_name": "Work",
              "attendees": "Julia, Liam",
              "notes": "Review Q4 roadmap and open action items"
            }
            """
        case "mail_matched":
            return """
            {
              "from_email": "receipts@airline.test",
              "from_name": "Airline Receipts",
              "subject": "Flight confirmation SFO -> SEA",
              "source_folder": "INBOX",
              "target_folder": "Receipts",
              "action": "move",
              "reason": "Travel receipt detected"
            }
            """
        case "pr_event":
            return """
            {
              "event_type": "ci_failed",
              "repo": "liamphmurphy/vesper",
              "pr_number": 758,
              "title": "feat: automations and context fabric"
            }
            """
        case "knowledge_updated":
            return """
            {
              "path": "Projects/Vesper/Roadmap",
              "title": "Roadmap",
              "tags": "roadmap, priority"
            }
            """
        default:
            return """
            {
              "event_type": "custom",
              "source": "dry-run",
              "message": "Sample webhook payload"
            }
            """
        }
    }
}
