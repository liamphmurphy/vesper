import Foundation

// MARK: - Calendar, Reminders & Focus Models

/// A configured calendar/reminders source (native EventKit or CalDAV).
public struct CalendarSource: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var workspaceId: String
    public var userId: String
    public var kind: String
    public var name: String
    public var caldavUrl: String
    public var username: String
    public var hasPassword: Bool
    public var color: String
    public var enabled: Bool
    public var lastSyncedAt: String?
    public var lastError: String
    public var createdAt: String
    public var updatedAt: String

    enum CodingKeys: String, CodingKey {
        case id, kind, name, username, color, enabled
        case workspaceId = "workspace_id"
        case userId = "user_id"
        case caldavUrl = "caldav_url"
        case hasPassword = "has_password"
        case lastSyncedAt = "last_synced_at"
        case lastError = "last_error"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
    }

    public init(
        id: String,
        workspaceId: String = "",
        userId: String = "",
        kind: String = "caldav",
        name: String = "",
        caldavUrl: String = "",
        username: String = "",
        hasPassword: Bool = false,
        color: String = "#6366F1",
        enabled: Bool = true,
        lastSyncedAt: String? = nil,
        lastError: String = "",
        createdAt: String = "",
        updatedAt: String = ""
    ) {
        self.id = id
        self.workspaceId = workspaceId
        self.userId = userId
        self.kind = kind
        self.name = name
        self.caldavUrl = caldavUrl
        self.username = username
        self.hasPassword = hasPassword
        self.color = color
        self.enabled = enabled
        self.lastSyncedAt = lastSyncedAt
        self.lastError = lastError
        self.createdAt = createdAt
        self.updatedAt = updatedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        workspaceId = try c.decodeIfPresent(String.self, forKey: .workspaceId) ?? ""
        userId = try c.decodeIfPresent(String.self, forKey: .userId) ?? ""
        kind = try c.decodeIfPresent(String.self, forKey: .kind) ?? "caldav"
        name = try c.decodeIfPresent(String.self, forKey: .name) ?? ""
        caldavUrl = try c.decodeIfPresent(String.self, forKey: .caldavUrl) ?? ""
        username = try c.decodeIfPresent(String.self, forKey: .username) ?? ""
        hasPassword = try c.decodeIfPresent(Bool.self, forKey: .hasPassword) ?? false
        color = try c.decodeIfPresent(String.self, forKey: .color) ?? "#6366F1"
        enabled = try c.decodeIfPresent(Bool.self, forKey: .enabled) ?? true
        lastSyncedAt = try c.decodeIfPresent(String.self, forKey: .lastSyncedAt)
        lastError = try c.decodeIfPresent(String.self, forKey: .lastError) ?? ""
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
        updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt) ?? ""
    }
}

public struct CalendarSourceListResponse: Codable, Sendable, Equatable, Hashable {
    public var sources: [CalendarSource]

    public init(sources: [CalendarSource] = []) {
        self.sources = sources
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        sources = try c.decodeIfPresent([CalendarSource].self, forKey: .sources) ?? []
    }

    enum CodingKeys: String, CodingKey {
        case sources
    }
}

public struct CalendarAttendee: Codable, Sendable, Equatable, Hashable {
    public var email: String
    public var name: String
    public var status: String

    enum CodingKeys: String, CodingKey {
        case email, name, status
    }

    public init(email: String, name: String = "", status: String = "") {
        self.email = email
        self.name = name
        self.status = status
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        email = try c.decodeIfPresent(String.self, forKey: .email) ?? ""
        name = try c.decodeIfPresent(String.self, forKey: .name) ?? ""
        status = try c.decodeIfPresent(String.self, forKey: .status) ?? ""
    }
}

public struct CalendarEvent: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var workspaceId: String
    public var userId: String
    public var sourceId: String?
    public var externalId: String
    public var calendarName: String
    public var calendarColor: String
    public var title: String
    public var notes: String
    public var location: String
    public var locationTitle: String
    public var locationLat: Double?
    public var locationLng: Double?
    public var url: String
    public var startAt: String
    public var endAt: String
    public var allDay: Bool
    public var timezone: String
    public var status: String
    public var attendees: [CalendarAttendee]
    public var recurrenceRule: String
    public var createdAt: String
    public var updatedAt: String

    enum CodingKeys: String, CodingKey {
        case id, title, notes, location, url, timezone, status, attendees
        case locationTitle = "location_title"
        case locationLat = "location_lat"
        case locationLng = "location_lng"
        case workspaceId = "workspace_id"
        case userId = "user_id"
        case sourceId = "source_id"
        case externalId = "external_id"
        case calendarName = "calendar_name"
        case calendarColor = "calendar_color"
        case startAt = "start_at"
        case endAt = "end_at"
        case allDay = "all_day"
        case recurrenceRule = "recurrence_rule"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
    }

    public init(
        id: String,
        workspaceId: String = "",
        userId: String = "",
        sourceId: String? = nil,
        externalId: String = "",
        calendarName: String = "Calendar",
        calendarColor: String = "#6366F1",
        title: String = "",
        notes: String = "",
        location: String = "",
        locationTitle: String = "",
        locationLat: Double? = nil,
        locationLng: Double? = nil,
        url: String = "",
        startAt: String = "",
        endAt: String = "",
        allDay: Bool = false,
        timezone: String = "UTC",
        status: String = "confirmed",
        attendees: [CalendarAttendee] = [],
        recurrenceRule: String = "",
        createdAt: String = "",
        updatedAt: String = ""
    ) {
        self.id = id
        self.workspaceId = workspaceId
        self.userId = userId
        self.sourceId = sourceId
        self.externalId = externalId
        self.calendarName = calendarName
        self.calendarColor = calendarColor
        self.title = title
        self.notes = notes
        self.location = location
        self.locationTitle = locationTitle
        self.locationLat = locationLat
        self.locationLng = locationLng
        self.url = url
        self.startAt = startAt
        self.endAt = endAt
        self.allDay = allDay
        self.timezone = timezone
        self.status = status
        self.attendees = attendees
        self.recurrenceRule = recurrenceRule
        self.createdAt = createdAt
        self.updatedAt = updatedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        workspaceId = try c.decodeIfPresent(String.self, forKey: .workspaceId) ?? ""
        userId = try c.decodeIfPresent(String.self, forKey: .userId) ?? ""
        sourceId = try c.decodeIfPresent(String.self, forKey: .sourceId)
        externalId = try c.decodeIfPresent(String.self, forKey: .externalId) ?? ""
        calendarName = try c.decodeIfPresent(String.self, forKey: .calendarName) ?? "Calendar"
        calendarColor = try c.decodeIfPresent(String.self, forKey: .calendarColor) ?? "#6366F1"
        title = try c.decodeIfPresent(String.self, forKey: .title) ?? ""
        notes = try c.decodeIfPresent(String.self, forKey: .notes) ?? ""
        location = try c.decodeIfPresent(String.self, forKey: .location) ?? ""
        locationTitle = try c.decodeIfPresent(String.self, forKey: .locationTitle) ?? ""
        locationLat = try c.decodeIfPresent(Double.self, forKey: .locationLat)
        locationLng = try c.decodeIfPresent(Double.self, forKey: .locationLng)
        url = try c.decodeIfPresent(String.self, forKey: .url) ?? ""
        startAt = try c.decodeIfPresent(String.self, forKey: .startAt) ?? ""
        endAt = try c.decodeIfPresent(String.self, forKey: .endAt) ?? ""
        allDay = try c.decodeIfPresent(Bool.self, forKey: .allDay) ?? false
        timezone = try c.decodeIfPresent(String.self, forKey: .timezone) ?? "UTC"
        status = try c.decodeIfPresent(String.self, forKey: .status) ?? "confirmed"
        attendees = try c.decodeIfPresent([CalendarAttendee].self, forKey: .attendees) ?? []
        recurrenceRule = try c.decodeIfPresent(String.self, forKey: .recurrenceRule) ?? ""
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
        updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt) ?? ""
    }
}

public struct CalendarEventListResponse: Codable, Sendable, Equatable, Hashable {
    public var events: [CalendarEvent]

    public init(events: [CalendarEvent] = []) {
        self.events = events
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        events = try c.decodeIfPresent([CalendarEvent].self, forKey: .events) ?? []
    }

    enum CodingKeys: String, CodingKey {
        case events
    }
}

public struct CalendarReminder: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var workspaceId: String
    public var userId: String
    public var sourceId: String?
    public var externalId: String
    public var listName: String
    public var title: String
    public var notes: String
    public var dueAt: String?
    public var priority: Int
    public var completed: Bool
    public var completedAt: String?
    public var createdAt: String
    public var updatedAt: String

    enum CodingKeys: String, CodingKey {
        case id, title, notes, priority, completed
        case workspaceId = "workspace_id"
        case userId = "user_id"
        case sourceId = "source_id"
        case externalId = "external_id"
        case listName = "list_name"
        case dueAt = "due_at"
        case completedAt = "completed_at"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
    }

    public init(
        id: String,
        workspaceId: String = "",
        userId: String = "",
        sourceId: String? = nil,
        externalId: String = "",
        listName: String = "Reminders",
        title: String = "",
        notes: String = "",
        dueAt: String? = nil,
        priority: Int = 0,
        completed: Bool = false,
        completedAt: String? = nil,
        createdAt: String = "",
        updatedAt: String = ""
    ) {
        self.id = id
        self.workspaceId = workspaceId
        self.userId = userId
        self.sourceId = sourceId
        self.externalId = externalId
        self.listName = listName
        self.title = title
        self.notes = notes
        self.dueAt = dueAt
        self.priority = priority
        self.completed = completed
        self.completedAt = completedAt
        self.createdAt = createdAt
        self.updatedAt = updatedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        workspaceId = try c.decodeIfPresent(String.self, forKey: .workspaceId) ?? ""
        userId = try c.decodeIfPresent(String.self, forKey: .userId) ?? ""
        sourceId = try c.decodeIfPresent(String.self, forKey: .sourceId)
        externalId = try c.decodeIfPresent(String.self, forKey: .externalId) ?? ""
        listName = try c.decodeIfPresent(String.self, forKey: .listName) ?? "Reminders"
        title = try c.decodeIfPresent(String.self, forKey: .title) ?? ""
        notes = try c.decodeIfPresent(String.self, forKey: .notes) ?? ""
        dueAt = try c.decodeIfPresent(String.self, forKey: .dueAt)
        priority = try c.decodeIfPresent(Int.self, forKey: .priority) ?? 0
        completed = try c.decodeIfPresent(Bool.self, forKey: .completed) ?? false
        completedAt = try c.decodeIfPresent(String.self, forKey: .completedAt)
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
        updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt) ?? ""
    }
}

public struct CalendarReminderListResponse: Codable, Sendable, Equatable, Hashable {
    public var reminders: [CalendarReminder]

    public init(reminders: [CalendarReminder] = []) {
        self.reminders = reminders
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        reminders = try c.decodeIfPresent([CalendarReminder].self, forKey: .reminders) ?? []
    }

    enum CodingKeys: String, CodingKey {
        case reminders
    }
}

public struct CalendarProposal: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var workspaceId: String
    public var userId: String
    public var sessionId: String?
    public var personaId: String?
    public var kind: String
    public var payload: [String: JSONValue]
    public var reason: String
    public var status: String
    public var appliedEventId: String?
    public var appliedReminderId: String?
    public var createdAt: String
    public var decidedAt: String?

    enum CodingKeys: String, CodingKey {
        case id, kind, payload, reason, status
        case workspaceId = "workspace_id"
        case userId = "user_id"
        case sessionId = "session_id"
        case personaId = "persona_id"
        case appliedEventId = "applied_event_id"
        case appliedReminderId = "applied_reminder_id"
        case createdAt = "created_at"
        case decidedAt = "decided_at"
    }

    public init(
        id: String,
        workspaceId: String = "",
        userId: String = "",
        sessionId: String? = nil,
        personaId: String? = nil,
        kind: String = "create_event",
        payload: [String: JSONValue] = [:],
        reason: String = "",
        status: String = "pending",
        appliedEventId: String? = nil,
        appliedReminderId: String? = nil,
        createdAt: String = "",
        decidedAt: String? = nil
    ) {
        self.id = id
        self.workspaceId = workspaceId
        self.userId = userId
        self.sessionId = sessionId
        self.personaId = personaId
        self.kind = kind
        self.payload = payload
        self.reason = reason
        self.status = status
        self.appliedEventId = appliedEventId
        self.appliedReminderId = appliedReminderId
        self.createdAt = createdAt
        self.decidedAt = decidedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        workspaceId = try c.decodeIfPresent(String.self, forKey: .workspaceId) ?? ""
        userId = try c.decodeIfPresent(String.self, forKey: .userId) ?? ""
        sessionId = try c.decodeIfPresent(String.self, forKey: .sessionId)
        personaId = try c.decodeIfPresent(String.self, forKey: .personaId)
        kind = try c.decodeIfPresent(String.self, forKey: .kind) ?? "create_event"
        payload = (try? c.decodeIfPresent([String: JSONValue].self, forKey: .payload)) ?? [:]
        reason = try c.decodeIfPresent(String.self, forKey: .reason) ?? ""
        status = try c.decodeIfPresent(String.self, forKey: .status) ?? "pending"
        appliedEventId = try c.decodeIfPresent(String.self, forKey: .appliedEventId)
        appliedReminderId = try c.decodeIfPresent(String.self, forKey: .appliedReminderId)
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
        decidedAt = try c.decodeIfPresent(String.self, forKey: .decidedAt)
    }
}

public struct CalendarProposalListResponse: Codable, Sendable, Equatable, Hashable {
    public var proposals: [CalendarProposal]

    public init(proposals: [CalendarProposal] = []) {
        self.proposals = proposals
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        proposals = try c.decodeIfPresent([CalendarProposal].self, forKey: .proposals) ?? []
    }

    enum CodingKeys: String, CodingKey {
        case proposals
    }
}

public struct CalendarApproveProposalResponse: Codable, Sendable, Equatable, Hashable {
    public var proposal: CalendarProposal
    public var event: CalendarEvent?
    public var reminder: CalendarReminder?

    enum CodingKeys: String, CodingKey {
        case proposal, event, reminder
    }

    public init(
        proposal: CalendarProposal,
        event: CalendarEvent? = nil,
        reminder: CalendarReminder? = nil
    ) {
        self.proposal = proposal
        self.event = event
        self.reminder = reminder
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        proposal = try c.decode(CalendarProposal.self, forKey: .proposal)
        event = try c.decodeIfPresent(CalendarEvent.self, forKey: .event)
        reminder = try c.decodeIfPresent(CalendarReminder.self, forKey: .reminder)
    }
}

public struct CalendarBatchApproveProposalsBody: Codable, Sendable, Equatable, Hashable {
    public var ids: [String]

    public init(ids: [String]) {
        self.ids = ids
    }
}

public struct CalendarBatchProposalError: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var error: String

    public init(id: String, error: String) {
        self.id = id
        self.error = error
    }
}

public struct CalendarBatchApproveProposalsResponse: Codable, Sendable, Equatable, Hashable {
    public var approved: [CalendarApproveProposalResponse]
    public var failed: [CalendarBatchProposalError]

    public init(
        approved: [CalendarApproveProposalResponse] = [],
        failed: [CalendarBatchProposalError] = []
    ) {
        self.approved = approved
        self.failed = failed
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        approved = try c.decodeIfPresent([CalendarApproveProposalResponse].self, forKey: .approved) ?? []
        failed = try c.decodeIfPresent([CalendarBatchProposalError].self, forKey: .failed) ?? []
    }
}

public struct CalendarProposalDetails: Sendable, Equatable, Hashable {
    public var title: String
    public var kindLabel: String
    public var dateTimeText: String?
    public var calendarName: String?
    public var location: String?
    public var notes: String?
    public var reason: String?
    public var isAllDay: Bool

    public init(
        title: String,
        kindLabel: String,
        dateTimeText: String? = nil,
        calendarName: String? = nil,
        location: String? = nil,
        notes: String? = nil,
        reason: String? = nil,
        isAllDay: Bool = false
    ) {
        self.title = title
        self.kindLabel = kindLabel
        self.dateTimeText = dateTimeText
        self.calendarName = calendarName
        self.location = location
        self.notes = notes
        self.reason = reason
        self.isAllDay = isAllDay
    }
}

public struct CalendarFocusState: Codable, Sendable, Equatable, Hashable {
    public var workspaceId: String
    public var userId: String
    public var mode: String
    public var active: Bool
    public var suppressNotifications: Bool
    public var updatedAt: String

    enum CodingKeys: String, CodingKey {
        case mode, active
        case workspaceId = "workspace_id"
        case userId = "user_id"
        case suppressNotifications = "suppress_notifications"
        case updatedAt = "updated_at"
    }

    public init(
        workspaceId: String = "",
        userId: String = "",
        mode: String = "",
        active: Bool = false,
        suppressNotifications: Bool = false,
        updatedAt: String = ""
    ) {
        self.workspaceId = workspaceId
        self.userId = userId
        self.mode = mode
        self.active = active
        self.suppressNotifications = suppressNotifications
        self.updatedAt = updatedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        workspaceId = try c.decodeIfPresent(String.self, forKey: .workspaceId) ?? ""
        userId = try c.decodeIfPresent(String.self, forKey: .userId) ?? ""
        mode = try c.decodeIfPresent(String.self, forKey: .mode) ?? ""
        active = try c.decodeIfPresent(Bool.self, forKey: .active) ?? false
        suppressNotifications = try c.decodeIfPresent(Bool.self, forKey: .suppressNotifications) ?? false
        updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt) ?? ""
    }
}

public struct CalendarFreeSlot: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String { "\(startAt)|\(endAt)" }
    public var startAt: String
    public var endAt: String
    public var durationMins: Int

    enum CodingKeys: String, CodingKey {
        case startAt = "start_at"
        case endAt = "end_at"
        case durationMins = "duration_mins"
    }

    public init(startAt: String, endAt: String, durationMins: Int = 0) {
        self.startAt = startAt
        self.endAt = endAt
        self.durationMins = durationMins
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        startAt = try c.decodeIfPresent(String.self, forKey: .startAt) ?? ""
        endAt = try c.decodeIfPresent(String.self, forKey: .endAt) ?? ""
        durationMins = try c.decodeIfPresent(Int.self, forKey: .durationMins) ?? 0
    }
}

public struct CalendarFreeSlotListResponse: Codable, Sendable, Equatable, Hashable {
    public var slots: [CalendarFreeSlot]

    public init(slots: [CalendarFreeSlot] = []) {
        self.slots = slots
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        slots = try c.decodeIfPresent([CalendarFreeSlot].self, forKey: .slots) ?? []
    }

    enum CodingKeys: String, CodingKey {
        case slots
    }
}

public struct CalendarDailyBriefing: Codable, Sendable, Equatable, Hashable {
    public var date: String
    public var events: [CalendarEvent]
    public var overdueReminders: [CalendarReminder]
    public var dueTodayReminders: [CalendarReminder]
    public var pendingProposalsCount: Int
    public var focus: CalendarFocusState

    enum CodingKeys: String, CodingKey {
        case date, events, focus
        case overdueReminders = "overdue_reminders"
        case dueTodayReminders = "due_today_reminders"
        case pendingProposalsCount = "pending_proposals_count"
    }

    public init(
        date: String = "",
        events: [CalendarEvent] = [],
        overdueReminders: [CalendarReminder] = [],
        dueTodayReminders: [CalendarReminder] = [],
        pendingProposalsCount: Int = 0,
        focus: CalendarFocusState = CalendarFocusState()
    ) {
        self.date = date
        self.events = events
        self.overdueReminders = overdueReminders
        self.dueTodayReminders = dueTodayReminders
        self.pendingProposalsCount = pendingProposalsCount
        self.focus = focus
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        date = try c.decodeIfPresent(String.self, forKey: .date) ?? ""
        events = try c.decodeIfPresent([CalendarEvent].self, forKey: .events) ?? []
        overdueReminders = try c.decodeIfPresent([CalendarReminder].self, forKey: .overdueReminders) ?? []
        dueTodayReminders = try c.decodeIfPresent([CalendarReminder].self, forKey: .dueTodayReminders) ?? []
        pendingProposalsCount = try c.decodeIfPresent(Int.self, forKey: .pendingProposalsCount) ?? 0
        focus = try c.decodeIfPresent(CalendarFocusState.self, forKey: .focus) ?? CalendarFocusState()
    }
}

public struct CalendarSyncResult: Codable, Sendable, Equatable, Hashable {
    public var sourceId: String
    public var eventsUpserted: Int
    public var remindersUpserted: Int
    public var syncedAt: String

    enum CodingKeys: String, CodingKey {
        case sourceId = "source_id"
        case eventsUpserted = "events_upserted"
        case remindersUpserted = "reminders_upserted"
        case syncedAt = "synced_at"
    }

    public init(
        sourceId: String = "",
        eventsUpserted: Int = 0,
        remindersUpserted: Int = 0,
        syncedAt: String = ""
    ) {
        self.sourceId = sourceId
        self.eventsUpserted = eventsUpserted
        self.remindersUpserted = remindersUpserted
        self.syncedAt = syncedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        sourceId = try c.decodeIfPresent(String.self, forKey: .sourceId) ?? ""
        eventsUpserted = try c.decodeIfPresent(Int.self, forKey: .eventsUpserted) ?? 0
        remindersUpserted = try c.decodeIfPresent(Int.self, forKey: .remindersUpserted) ?? 0
        syncedAt = try c.decodeIfPresent(String.self, forKey: .syncedAt) ?? ""
    }
}

// MARK: - EventKit Sync Payloads

public struct EventKitSyncEventPayload: Codable, Sendable, Equatable, Hashable {
    public var externalId: String
    public var calendarName: String?
    public var calendarColor: String?
    public var title: String
    public var notes: String?
    public var location: String?
    public var locationTitle: String?
    public var locationLat: Double?
    public var locationLng: Double?
    public var url: String?
    public var startAt: String
    public var endAt: String
    public var allDay: Bool
    public var timezone: String?
    public var status: String?
    public var attendees: [CalendarAttendee]?
    public var recurrenceRule: String?
    /// Apple's last-modified date, which settles a conflict with a Vesper change still on its way.
    public var lastModifiedAt: String?

    enum CodingKeys: String, CodingKey {
        case title, notes, location, url, timezone, status, attendees
        case locationTitle = "location_title"
        case locationLat = "location_lat"
        case locationLng = "location_lng"
        case externalId = "external_id"
        case calendarName = "calendar_name"
        case calendarColor = "calendar_color"
        case startAt = "start_at"
        case endAt = "end_at"
        case allDay = "all_day"
        case recurrenceRule = "recurrence_rule"
        case lastModifiedAt = "last_modified_at"
    }

    public init(
        externalId: String,
        calendarName: String? = nil,
        calendarColor: String? = nil,
        title: String,
        notes: String? = nil,
        location: String? = nil,
        locationTitle: String? = nil,
        locationLat: Double? = nil,
        locationLng: Double? = nil,
        url: String? = nil,
        startAt: String,
        endAt: String,
        allDay: Bool = false,
        timezone: String? = nil,
        status: String? = nil,
        attendees: [CalendarAttendee]? = nil,
        recurrenceRule: String? = nil,
        lastModifiedAt: String? = nil
    ) {
        self.lastModifiedAt = lastModifiedAt
        self.externalId = externalId
        self.calendarName = calendarName
        self.calendarColor = calendarColor
        self.title = title
        self.notes = notes
        self.location = location
        self.locationTitle = locationTitle
        self.locationLat = locationLat
        self.locationLng = locationLng
        self.url = url
        self.startAt = startAt
        self.endAt = endAt
        self.allDay = allDay
        self.timezone = timezone
        self.status = status
        self.attendees = attendees
        self.recurrenceRule = recurrenceRule
    }
}

public struct EventKitSyncReminderPayload: Codable, Sendable, Equatable, Hashable {
    public var externalId: String
    public var listName: String?
    public var title: String
    public var notes: String?
    public var dueAt: String?
    public var priority: Int
    public var completed: Bool
    public var completedAt: String?
    /// Apple's last-modified date (see `EventKitSyncEventPayload.lastModifiedAt`).
    public var lastModifiedAt: String?

    enum CodingKeys: String, CodingKey {
        case title, notes, priority, completed
        case externalId = "external_id"
        case listName = "list_name"
        case dueAt = "due_at"
        case completedAt = "completed_at"
        case lastModifiedAt = "last_modified_at"
    }

    public init(
        externalId: String,
        listName: String? = nil,
        title: String,
        notes: String? = nil,
        dueAt: String? = nil,
        priority: Int = 0,
        completed: Bool = false,
        completedAt: String? = nil,
        lastModifiedAt: String? = nil
    ) {
        self.lastModifiedAt = lastModifiedAt
        self.externalId = externalId
        self.listName = listName
        self.title = title
        self.notes = notes
        self.dueAt = dueAt
        self.priority = priority
        self.completed = completed
        self.completedAt = completedAt
    }
}

public struct EventKitSyncRequest: Codable, Sendable, Equatable, Hashable {
    public var sourceName: String?
    public var windowStart: String?
    public var windowEnd: String?
    public var events: [EventKitSyncEventPayload]
    public var reminders: [EventKitSyncReminderPayload]
    public var pruneMissingReminders: Bool

    enum CodingKeys: String, CodingKey {
        case events, reminders
        case sourceName = "source_name"
        case windowStart = "window_start"
        case windowEnd = "window_end"
        case pruneMissingReminders = "prune_missing_reminders"
    }

    public init(
        sourceName: String? = nil,
        windowStart: String? = nil,
        windowEnd: String? = nil,
        events: [EventKitSyncEventPayload] = [],
        reminders: [EventKitSyncReminderPayload] = [],
        pruneMissingReminders: Bool = true
    ) {
        self.sourceName = sourceName
        self.windowStart = windowStart
        self.windowEnd = windowEnd
        self.events = events
        self.reminders = reminders
        self.pruneMissingReminders = pruneMissingReminders
    }
}

public struct EventKitSyncResponse: Codable, Sendable, Equatable, Hashable {
    public var sourceId: String
    public var eventsUpserted: Int
    public var eventsDeleted: Int
    public var remindersUpserted: Int
    public var remindersDeleted: Int
    /// Vesper changes waiting to be applied to Apple Calendar & Reminders.
    public var writebacks: [CalendarWriteback]
    /// Changes Apple refused too often to retry.
    public var writebacksFailed: Int
    public var syncedAt: String

    enum CodingKeys: String, CodingKey {
        case sourceId = "source_id"
        case eventsUpserted = "events_upserted"
        case eventsDeleted = "events_deleted"
        case remindersUpserted = "reminders_upserted"
        case remindersDeleted = "reminders_deleted"
        case writebacks
        case writebacksFailed = "writebacks_failed"
        case syncedAt = "synced_at"
    }

    public init(
        sourceId: String = "",
        eventsUpserted: Int = 0,
        eventsDeleted: Int = 0,
        remindersUpserted: Int = 0,
        remindersDeleted: Int = 0,
        writebacks: [CalendarWriteback] = [],
        writebacksFailed: Int = 0,
        syncedAt: String = ""
    ) {
        self.sourceId = sourceId
        self.eventsUpserted = eventsUpserted
        self.eventsDeleted = eventsDeleted
        self.remindersUpserted = remindersUpserted
        self.remindersDeleted = remindersDeleted
        self.writebacks = writebacks
        self.writebacksFailed = writebacksFailed
        self.syncedAt = syncedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        sourceId = try c.decodeIfPresent(String.self, forKey: .sourceId) ?? ""
        eventsUpserted = try c.decodeIfPresent(Int.self, forKey: .eventsUpserted) ?? 0
        eventsDeleted = try c.decodeIfPresent(Int.self, forKey: .eventsDeleted) ?? 0
        remindersUpserted = try c.decodeIfPresent(Int.self, forKey: .remindersUpserted) ?? 0
        remindersDeleted = try c.decodeIfPresent(Int.self, forKey: .remindersDeleted) ?? 0
        writebacks = try c.decodeIfPresent([CalendarWriteback].self, forKey: .writebacks) ?? []
        writebacksFailed = try c.decodeIfPresent(Int.self, forKey: .writebacksFailed) ?? 0
        syncedAt = try c.decodeIfPresent(String.self, forKey: .syncedAt) ?? ""
    }
}

/// One Vesper change for the EventKit bridge to apply to Apple Calendar or Reminders.
/// `event` or `reminder` carries the item's current state for creates and updates.
public struct CalendarWriteback: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    /// "event" or "reminder".
    public var itemKind: String
    /// "create", "update" or "delete".
    public var op: String
    /// Apple's identifier for updates and deletes.
    public var externalId: String
    /// Echoed back in the acknowledgement so a later Vesper edit isn't lost.
    public var queuedAt: String
    public var event: CalendarEvent?
    public var reminder: CalendarReminder?

    enum CodingKeys: String, CodingKey {
        case id, op, event, reminder
        case itemKind = "item_kind"
        case externalId = "external_id"
        case queuedAt = "queued_at"
    }

    public init(
        id: String,
        itemKind: String,
        op: String,
        externalId: String = "",
        queuedAt: String,
        event: CalendarEvent? = nil,
        reminder: CalendarReminder? = nil
    ) {
        self.id = id
        self.itemKind = itemKind
        self.op = op
        self.externalId = externalId
        self.queuedAt = queuedAt
        self.event = event
        self.reminder = reminder
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        itemKind = try c.decode(String.self, forKey: .itemKind)
        op = try c.decode(String.self, forKey: .op)
        externalId = try c.decodeIfPresent(String.self, forKey: .externalId) ?? ""
        queuedAt = try c.decode(String.self, forKey: .queuedAt)
        event = try c.decodeIfPresent(CalendarEvent.self, forKey: .event)
        reminder = try c.decodeIfPresent(CalendarReminder.self, forKey: .reminder)
    }
}

/// How the EventKit bridge applied one `CalendarWriteback`.
public struct CalendarWritebackAck: Codable, Sendable, Equatable, Hashable {
    public var id: String
    public var ok: Bool
    public var queuedAt: String
    /// Apple's identifier for a created item.
    public var externalId: String?
    /// The Apple calendar or list a created item landed in.
    public var calendarName: String?
    public var error: String?

    enum CodingKeys: String, CodingKey {
        case id, ok, error
        case queuedAt = "queued_at"
        case externalId = "external_id"
        case calendarName = "calendar_name"
    }

    public init(id: String, ok: Bool, queuedAt: String, externalId: String? = nil, calendarName: String? = nil, error: String? = nil) {
        self.id = id
        self.ok = ok
        self.queuedAt = queuedAt
        self.externalId = externalId
        self.calendarName = calendarName
        self.error = error
    }

    /// Success for `writeback`, carrying Apple's identifier and calendar for a create.
    public static func applied(_ writeback: CalendarWriteback, externalId: String? = nil, calendarName: String? = nil) -> Self {
        Self(id: writeback.id, ok: true, queuedAt: writeback.queuedAt, externalId: externalId, calendarName: calendarName)
    }

    /// Failure for `writeback`; the server retries it a few times before giving up.
    public static func failed(_ writeback: CalendarWriteback, _ message: String) -> Self {
        Self(id: writeback.id, ok: false, queuedAt: writeback.queuedAt, error: message)
    }
}

public struct CalendarWritebackAckBody: Codable, Sendable, Equatable {
    public var results: [CalendarWritebackAck]

    public init(results: [CalendarWritebackAck]) {
        self.results = results
    }
}

public struct CalendarWritebackAckResponse: Codable, Sendable, Equatable {
    public var applied: Int
    public var failed: Int
}

// MARK: - Mutation Bodies

public struct UpsertCalendarSourceBody: Codable, Sendable, Equatable {
    public var id: String?
    public var kind: String
    public var name: String
    public var caldavUrl: String?
    public var username: String?
    public var password: String?
    public var color: String?
    public var enabled: Bool?

    enum CodingKeys: String, CodingKey {
        case id, kind, name, username, password, color, enabled
        case caldavUrl = "caldav_url"
    }

    public init(
        id: String? = nil,
        kind: String,
        name: String,
        caldavUrl: String? = nil,
        username: String? = nil,
        password: String? = nil,
        color: String? = nil,
        enabled: Bool? = nil
    ) {
        self.id = id
        self.kind = kind
        self.name = name
        self.caldavUrl = caldavUrl
        self.username = username
        self.password = password
        self.color = color
        self.enabled = enabled
    }
}

public struct SyncCalDAVSourceBody: Codable, Sendable, Equatable {
    public var start: String?
    public var end: String?

    public init(start: String? = nil, end: String? = nil) {
        self.start = start
        self.end = end
    }
}

public struct CreateCalendarEventBody: Codable, Sendable, Equatable {
    public var sourceId: String?
    public var externalId: String?
    public var calendarName: String?
    public var calendarColor: String?
    public var title: String
    public var notes: String?
    public var location: String?
    public var locationTitle: String?
    public var locationLat: Double?
    public var locationLng: Double?
    public var url: String?
    public var startAt: String
    public var endAt: String
    public var allDay: Bool
    public var timezone: String?
    public var status: String?
    public var attendees: [CalendarAttendee]?
    public var recurrenceRule: String?

    enum CodingKeys: String, CodingKey {
        case title, notes, location, url, timezone, status, attendees
        case locationTitle = "location_title"
        case locationLat = "location_lat"
        case locationLng = "location_lng"
        case sourceId = "source_id"
        case externalId = "external_id"
        case calendarName = "calendar_name"
        case calendarColor = "calendar_color"
        case startAt = "start_at"
        case endAt = "end_at"
        case allDay = "all_day"
        case recurrenceRule = "recurrence_rule"
    }

    public init(
        sourceId: String? = nil,
        externalId: String? = nil,
        calendarName: String? = nil,
        calendarColor: String? = nil,
        title: String,
        notes: String? = nil,
        location: String? = nil,
        locationTitle: String? = nil,
        locationLat: Double? = nil,
        locationLng: Double? = nil,
        url: String? = nil,
        startAt: String,
        endAt: String,
        allDay: Bool = false,
        timezone: String? = nil,
        status: String? = nil,
        attendees: [CalendarAttendee]? = nil,
        recurrenceRule: String? = nil
    ) {
        self.sourceId = sourceId
        self.externalId = externalId
        self.calendarName = calendarName
        self.calendarColor = calendarColor
        self.title = title
        self.notes = notes
        self.location = location
        self.locationTitle = locationTitle
        self.locationLat = locationLat
        self.locationLng = locationLng
        self.url = url
        self.startAt = startAt
        self.endAt = endAt
        self.allDay = allDay
        self.timezone = timezone
        self.status = status
        self.attendees = attendees
        self.recurrenceRule = recurrenceRule
    }
}

public struct UpdateCalendarEventBody: Codable, Sendable, Equatable {
    public var calendarName: String?
    public var calendarColor: String?
    public var title: String?
    public var notes: String?
    public var location: String?
    public var locationTitle: String?
    public var locationLat: Double?
    public var locationLng: Double?
    public var clearCoords: Bool?
    public var url: String?
    public var startAt: String?
    public var endAt: String?
    public var allDay: Bool?
    public var timezone: String?
    public var status: String?
    public var attendees: [CalendarAttendee]?
    public var recurrenceRule: String?

    enum CodingKeys: String, CodingKey {
        case title, notes, location, url, timezone, status, attendees
        case locationTitle = "location_title"
        case locationLat = "location_lat"
        case locationLng = "location_lng"
        case clearCoords = "clear_coords"
        case calendarName = "calendar_name"
        case calendarColor = "calendar_color"
        case startAt = "start_at"
        case endAt = "end_at"
        case allDay = "all_day"
        case recurrenceRule = "recurrence_rule"
    }

    public init(
        calendarName: String? = nil,
        calendarColor: String? = nil,
        title: String? = nil,
        notes: String? = nil,
        location: String? = nil,
        locationTitle: String? = nil,
        locationLat: Double? = nil,
        locationLng: Double? = nil,
        clearCoords: Bool? = nil,
        url: String? = nil,
        startAt: String? = nil,
        endAt: String? = nil,
        allDay: Bool? = nil,
        timezone: String? = nil,
        status: String? = nil,
        attendees: [CalendarAttendee]? = nil,
        recurrenceRule: String? = nil
    ) {
        self.calendarName = calendarName
        self.calendarColor = calendarColor
        self.title = title
        self.notes = notes
        self.location = location
        self.locationTitle = locationTitle
        self.locationLat = locationLat
        self.locationLng = locationLng
        self.clearCoords = clearCoords
        self.url = url
        self.startAt = startAt
        self.endAt = endAt
        self.allDay = allDay
        self.timezone = timezone
        self.status = status
        self.attendees = attendees
        self.recurrenceRule = recurrenceRule
    }
}

public struct CreateCalendarReminderBody: Codable, Sendable, Equatable {
    public var sourceId: String?
    public var externalId: String?
    public var listName: String?
    public var title: String
    public var notes: String?
    public var dueAt: String?
    public var priority: Int
    public var completed: Bool

    enum CodingKeys: String, CodingKey {
        case title, notes, priority, completed
        case sourceId = "source_id"
        case externalId = "external_id"
        case listName = "list_name"
        case dueAt = "due_at"
    }

    public init(
        sourceId: String? = nil,
        externalId: String? = nil,
        listName: String? = nil,
        title: String,
        notes: String? = nil,
        dueAt: String? = nil,
        priority: Int = 0,
        completed: Bool = false
    ) {
        self.sourceId = sourceId
        self.externalId = externalId
        self.listName = listName
        self.title = title
        self.notes = notes
        self.dueAt = dueAt
        self.priority = priority
        self.completed = completed
    }
}

public struct UpdateCalendarReminderBody: Codable, Sendable, Equatable {
    public var listName: String?
    public var title: String?
    public var notes: String?
    public var dueAt: String?
    public var clearDue: Bool?
    public var priority: Int?
    public var completed: Bool?

    enum CodingKeys: String, CodingKey {
        case title, notes, priority, completed
        case listName = "list_name"
        case dueAt = "due_at"
        case clearDue = "clear_due"
    }

    public init(
        listName: String? = nil,
        title: String? = nil,
        notes: String? = nil,
        dueAt: String? = nil,
        clearDue: Bool? = nil,
        priority: Int? = nil,
        completed: Bool? = nil
    ) {
        self.listName = listName
        self.title = title
        self.notes = notes
        self.dueAt = dueAt
        self.clearDue = clearDue
        self.priority = priority
        self.completed = completed
    }
}

public struct SetCalendarFocusBody: Codable, Sendable, Equatable {
    public var mode: String
    public var active: Bool
    public var suppressNotifications: Bool

    enum CodingKeys: String, CodingKey {
        case mode, active
        case suppressNotifications = "suppress_notifications"
    }

    public init(mode: String, active: Bool, suppressNotifications: Bool) {
        self.mode = mode
        self.active = active
        self.suppressNotifications = suppressNotifications
    }
}

// MARK: - API Request Builders

public enum CalendarAPI {
    public static let invalidation = QueryInvalidation(prefixes: [["calendar"]])

    // --- Daily Briefing ---

    /// GET /api/v1/calendar/briefing
    public static func dailyBriefing(
        date: String? = nil,
        tz: String? = nil
    ) -> APIRequest<CalendarDailyBriefing> {
        APIRequest.get("/calendar/briefing", query: APIQuery.items(("date", date), ("tz", tz)))
    }

    // --- Sources ---

    /// GET /api/v1/calendar/sources
    public static func listSources() -> APIRequest<CalendarSourceListResponse> {
        APIRequest.get("/calendar/sources")
    }

    /// POST /api/v1/calendar/sources
    public static func upsertSource(
        id: String? = nil,
        kind: String,
        name: String,
        caldavUrl: String? = nil,
        username: String? = nil,
        password: String? = nil,
        color: String? = nil,
        enabled: Bool? = nil
    ) -> APIRequest<CalendarSource> {
        APIRequest.post(
            "/calendar/sources",
            body: .json(
                UpsertCalendarSourceBody(
                    id: id,
                    kind: kind,
                    name: name,
                    caldavUrl: caldavUrl,
                    username: username,
                    password: password,
                    color: color,
                    enabled: enabled
                )
            )
        )
    }

    /// DELETE /api/v1/calendar/sources/{id} (204 No Content)
    public static func deleteSource(id: String) -> APIRequest<APIEmpty> {
        APIRequest.delete("/calendar/sources/\(APIPath.escape(id))", template: "/calendar/sources/{id}", decode: .empty)
    }

    /// POST /api/v1/calendar/sources/{id}/sync
    public static func syncCalDAVSource(
        id: String,
        start: String? = nil,
        end: String? = nil
    ) -> APIRequest<CalendarSyncResult> {
        let body: APIRequestBody? = (start != nil || end != nil)
            ? .json(SyncCalDAVSourceBody(start: start, end: end))
            : nil
        return APIRequest.post(
            "/calendar/sources/\(APIPath.escape(id))/sync",
            template: "/calendar/sources/{id}/sync",
            body: body
        )
    }

    // --- EventKit Bridge Sync ---

    /// POST /api/v1/calendar/sync/eventkit
    public static func syncEventKit(_ payload: EventKitSyncRequest) -> APIRequest<EventKitSyncResponse> {
        APIRequest.post("/calendar/sync/eventkit", body: .json(payload))
    }

    /// POST /api/v1/calendar/sync/eventkit/writebacks/ack
    public static func ackEventKitWritebacks(_ body: CalendarWritebackAckBody) -> APIRequest<CalendarWritebackAckResponse> {
        APIRequest.post("/calendar/sync/eventkit/writebacks/ack", body: .json(body))
    }

    // --- Events ---

    /// GET /api/v1/calendar/events
    public static func listEvents(
        start: String? = nil,
        end: String? = nil,
        calendarName: String? = nil,
        query: String? = nil,
        limit: Int? = nil
    ) -> APIRequest<CalendarEventListResponse> {
        APIRequest.get(
            "/calendar/events",
            query: APIQuery.items(
                ("start", start),
                ("end", end),
                ("calendar_name", calendarName),
                ("q", query),
                ("limit", limit)
            )
        )
    }

    /// POST /api/v1/calendar/events
    public static func createEvent(
        body: CreateCalendarEventBody
    ) -> APIRequest<CalendarEvent> {
        APIRequest.post("/calendar/events", body: .json(body))
    }

    /// POST /api/v1/calendar/events
    public static func createEvent(
        title: String,
        startAt: String,
        endAt: String,
        allDay: Bool = false,
        calendarName: String? = nil,
        calendarColor: String? = nil,
        location: String? = nil,
        locationTitle: String? = nil,
        locationLat: Double? = nil,
        locationLng: Double? = nil,
        notes: String? = nil,
        url: String? = nil,
        timezone: String? = nil,
        attendees: [CalendarAttendee]? = nil
    ) -> APIRequest<CalendarEvent> {
        APIRequest.post(
            "/calendar/events",
            body: .json(
                CreateCalendarEventBody(
                    calendarName: calendarName,
                    calendarColor: calendarColor,
                    title: title,
                    notes: notes,
                    location: location,
                    locationTitle: locationTitle,
                    locationLat: locationLat,
                    locationLng: locationLng,
                    url: url,
                    startAt: startAt,
                    endAt: endAt,
                    allDay: allDay,
                    timezone: timezone,
                    attendees: attendees
                )
            )
        )
    }

    /// PATCH /api/v1/calendar/events/{id}
    public static func updateEvent(
        id: String,
        body: UpdateCalendarEventBody
    ) -> APIRequest<CalendarEvent> {
        APIRequest.patch("/calendar/events/\(APIPath.escape(id))", template: "/calendar/events/{id}", body: .json(body))
    }

    /// PATCH /api/v1/calendar/events/{id}
    public static func updateEvent(
        id: String,
        title: String? = nil,
        startAt: String? = nil,
        endAt: String? = nil,
        allDay: Bool? = nil,
        calendarName: String? = nil,
        calendarColor: String? = nil,
        location: String? = nil,
        locationTitle: String? = nil,
        locationLat: Double? = nil,
        locationLng: Double? = nil,
        clearCoords: Bool? = nil,
        notes: String? = nil,
        url: String? = nil,
        timezone: String? = nil,
        status: String? = nil,
        attendees: [CalendarAttendee]? = nil,
        recurrenceRule: String? = nil
    ) -> APIRequest<CalendarEvent> {
        updateEvent(
            id: id,
            body: UpdateCalendarEventBody(
                calendarName: calendarName,
                calendarColor: calendarColor,
                title: title,
                notes: notes,
                location: location,
                locationTitle: locationTitle,
                locationLat: locationLat,
                locationLng: locationLng,
                clearCoords: clearCoords,
                url: url,
                startAt: startAt,
                endAt: endAt,
                allDay: allDay,
                timezone: timezone,
                status: status,
                attendees: attendees,
                recurrenceRule: recurrenceRule
            )
        )
    }

    /// DELETE /api/v1/calendar/events/{id} (204 No Content)
    public static func deleteEvent(id: String) -> APIRequest<APIEmpty> {
        APIRequest.delete("/calendar/events/\(APIPath.escape(id))", template: "/calendar/events/{id}", decode: .empty)
    }

    // --- Free Slots ---

    /// GET /api/v1/calendar/free-slots
    public static func findFreeSlots(
        start: String? = nil,
        end: String? = nil,
        durationMins: Int? = nil,
        timezone: String? = nil,
        workStartHour: Int? = nil,
        workEndHour: Int? = nil,
        bufferMins: Int? = nil,
        maxSlots: Int? = nil
    ) -> APIRequest<CalendarFreeSlotListResponse> {
        APIRequest.get(
            "/calendar/free-slots",
            query: APIQuery.items(
                ("start", start),
                ("end", end),
                ("duration_mins", durationMins),
                ("timezone", timezone),
                ("work_start_hour", workStartHour),
                ("work_end_hour", workEndHour),
                ("buffer_mins", bufferMins),
                ("max_slots", maxSlots)
            )
        )
    }

    // --- Reminders ---

    /// GET /api/v1/calendar/reminders
    public static func listReminders(
        completed: Bool? = nil,
        listName: String? = nil,
        query: String? = nil,
        limit: Int? = nil
    ) -> APIRequest<CalendarReminderListResponse> {
        APIRequest.get(
            "/calendar/reminders",
            query: APIQuery.items(
                ("completed", completed),
                ("list_name", listName),
                ("q", query),
                ("limit", limit)
            )
        )
    }

    /// POST /api/v1/calendar/reminders
    public static func createReminder(
        body: CreateCalendarReminderBody
    ) -> APIRequest<CalendarReminder> {
        APIRequest.post("/calendar/reminders", body: .json(body))
    }

    /// POST /api/v1/calendar/reminders
    public static func createReminder(
        title: String,
        listName: String? = nil,
        notes: String? = nil,
        dueAt: String? = nil,
        priority: Int = 0,
        completed: Bool = false
    ) -> APIRequest<CalendarReminder> {
        APIRequest.post(
            "/calendar/reminders",
            body: .json(
                CreateCalendarReminderBody(
                    listName: listName,
                    title: title,
                    notes: notes,
                    dueAt: dueAt,
                    priority: priority,
                    completed: completed
                )
            )
        )
    }

    /// PATCH /api/v1/calendar/reminders/{id}
    public static func updateReminder(
        id: String,
        body: UpdateCalendarReminderBody
    ) -> APIRequest<CalendarReminder> {
        APIRequest.patch(
            "/calendar/reminders/\(APIPath.escape(id))",
            template: "/calendar/reminders/{id}",
            body: .json(body)
        )
    }

    /// PATCH /api/v1/calendar/reminders/{id}
    public static func updateReminder(
        id: String,
        completed: Bool? = nil,
        title: String? = nil,
        dueAt: String? = nil,
        notes: String? = nil,
        listName: String? = nil,
        priority: Int? = nil,
        clearDue: Bool? = nil
    ) -> APIRequest<CalendarReminder> {
        APIRequest.patch(
            "/calendar/reminders/\(APIPath.escape(id))",
            template: "/calendar/reminders/{id}",
            body: .json(
                UpdateCalendarReminderBody(
                    listName: listName,
                    title: title,
                    notes: notes,
                    dueAt: dueAt,
                    clearDue: clearDue,
                    priority: priority,
                    completed: completed
                )
            )
        )
    }

    /// DELETE /api/v1/calendar/reminders/{id} (204 No Content)
    public static func deleteReminder(id: String) -> APIRequest<APIEmpty> {
        APIRequest.delete("/calendar/reminders/\(APIPath.escape(id))", template: "/calendar/reminders/{id}", decode: .empty)
    }

    // --- Proposals ---

    /// GET /api/v1/calendar/proposals
    public static func listProposals(
        status: String? = nil,
        limit: Int? = nil,
        sessionId: String? = nil
    ) -> APIRequest<CalendarProposalListResponse> {
        APIRequest.get(
            "/calendar/proposals",
            query: APIQuery.items(("status", status), ("limit", limit), ("session_id", sessionId))
        )
    }

    /// POST /api/v1/calendar/proposals/approve-batch
    public static func approveProposalsBatch(ids: [String]) -> APIRequest<CalendarBatchApproveProposalsResponse> {
        APIRequest.post("/calendar/proposals/approve-batch", body: .json(CalendarBatchApproveProposalsBody(ids: ids)))
    }

    /// POST /api/v1/calendar/proposals/{id}/approve
    public static func approveProposal(id: String) -> APIRequest<CalendarApproveProposalResponse> {
        APIRequest.post("/calendar/proposals/\(APIPath.escape(id))/approve", template: "/calendar/proposals/{id}/approve")
    }

    /// POST /api/v1/calendar/proposals/{id}/reject
    public static func rejectProposal(id: String) -> APIRequest<CalendarProposal> {
        APIRequest.post("/calendar/proposals/\(APIPath.escape(id))/reject", template: "/calendar/proposals/{id}/reject")
    }

    // --- Focus State ---

    /// GET /api/v1/calendar/focus
    public static func getFocusState() -> APIRequest<CalendarFocusState> {
        APIRequest.get("/calendar/focus")
    }

    /// PUT /api/v1/calendar/focus
    public static func setFocusState(
        mode: String,
        active: Bool,
        suppressNotifications: Bool
    ) -> APIRequest<CalendarFocusState> {
        APIRequest.put(
            "/calendar/focus",
            body: .json(
                SetCalendarFocusBody(
                    mode: mode,
                    active: active,
                    suppressNotifications: suppressNotifications
                )
            )
        )
    }
}

// MARK: - Pure Calendar Logic

public enum CalendarLogic: Sendable {
    /// Splits the external ID the EventKit bridge gives one occurrence of a repeating event
    /// (`<eventIdentifier>@<start, Unix seconds>`) into the series identifier and the occurrence's
    /// start. A plain identifier has no occurrence start.
    public static func splitOccurrenceExternalId(_ externalId: String) -> (baseId: String, occurrenceStart: Date?) {
        guard let at = externalId.lastIndex(of: "@") else { return (externalId, nil) }
        let base = String(externalId[..<at])
        guard !base.isEmpty, let seconds = Int64(externalId[externalId.index(after: at)...]) else {
            return (externalId, nil)
        }
        return (base, Date(timeIntervalSince1970: TimeInterval(seconds)))
    }

    /// Formats a `Date` as an RFC 3339 UTC timestamp (`YYYY-MM-DDTHH:MM:SSZ`).
    public static func isoString(from date: Date) -> String {
        let formatter = ISO8601DateFormatter()
        formatter.formatOptions = [.withInternetDateTime]
        formatter.timeZone = TimeZone(secondsFromGMT: 0)
        return formatter.string(from: date)
    }

    /// Formats an event time range (e.g. `"9:00 AM – 10:30 AM"` or `"All day"`).
    public static func formatTimeRange(
        startISO: String,
        endISO: String,
        allDay: Bool,
        timeZone: TimeZone = .current
    ) -> String {
        if allDay {
            return "All day"
        }
        guard let start = APIDate.parse(startISO) else {
            return startISO.isEmpty ? "—" : startISO
        }
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.timeZone = timeZone
        formatter.dateFormat = "h:mm a"

        let startText = formatter.string(from: start)
        guard let end = APIDate.parse(endISO), end > start else {
            return startText
        }
        let endText = formatter.string(from: end)
        return "\(startText) \u{2013} \(endText)"
    }

    /// Groups events by local calendar day key (`YYYY-MM-DD`), sorted chronologically.
    /// Within each day, all-day events appear first, followed by timed events sorted by start time.
    public static func groupEventsByDay(
        _ events: [CalendarEvent],
        calendar: Calendar = .current
    ) -> [(dayKey: String, events: [CalendarEvent])] {
        var buckets: [String: [CalendarEvent]] = [:]
        for event in events {
            let key: String
            if let date = APIDate.parse(event.startAt) {
                let comps = calendar.dateComponents([.year, .month, .day], from: date)
                key = String(
                    format: "%04d-%02d-%02d",
                    comps.year ?? 1970,
                    comps.month ?? 1,
                    comps.day ?? 1
                )
            } else if event.startAt.count >= 10 {
                key = String(event.startAt.prefix(10))
            } else {
                key = "Undated"
            }
            buckets[key, default: []].append(event)
        }

        return buckets.keys.sorted().map { key in
            let sorted = (buckets[key] ?? []).sorted { lhs, rhs in
                if lhs.allDay != rhs.allDay {
                    return lhs.allDay && !rhs.allDay
                }
                let lt = APIDate.epoch(lhs.startAt)
                let rt = APIDate.epoch(rhs.startAt)
                if lt != rt {
                    return lt < rt
                }
                return lhs.title.localizedCaseInsensitiveCompare(rhs.title) == .orderedAscending
            }
            return (dayKey: key, events: sorted)
        }
    }

    /// Formats a `YYYY-MM-DD` day key into a friendly section heading (e.g. `"Today · Sun, Nov 29"`).
    public static func formatDayHeader(
        _ dayKey: String,
        now: Date = Date(),
        calendar: Calendar = .current
    ) -> String {
        guard let date = date(fromDayKey: dayKey, calendar: calendar) else {
            return dayKey
        }
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.timeZone = calendar.timeZone
        formatter.dateFormat = "EEE, MMM d"
        let formatted = formatter.string(from: date)

        if calendar.isDate(date, inSameDayAs: now) {
            return "Today \u{00B7} \(formatted)"
        }
        if let tomorrow = calendar.date(byAdding: .day, value: 1, to: now),
           calendar.isDate(date, inSameDayAs: tomorrow) {
            return "Tomorrow \u{00B7} \(formatted)"
        }
        if let yesterday = calendar.date(byAdding: .day, value: -1, to: now),
           calendar.isDate(date, inSameDayAs: yesterday) {
            return "Yesterday \u{00B7} \(formatted)"
        }
        return formatted
    }

    /// Parses a `YYYY-MM-DD` day key into start-of-day in `calendar`.
    public static func date(fromDayKey dayKey: String, calendar: Calendar = .current) -> Date? {
        let parts = dayKey.split(separator: "-").compactMap { Int($0) }
        guard parts.count == 3 else { return nil }
        return calendar.date(from: DateComponents(year: parts[0], month: parts[1], day: parts[2]))
    }

    /// Collects distinct `(name, color)` calendars from current events and sources, sorted alphabetically.
    public static func knownCalendars(
        from events: [CalendarEvent],
        sources: [CalendarSource] = []
    ) -> [(name: String, color: String)] {
        var byLower: [String: (name: String, color: String)] = [:]
        for ev in events {
            let name = ev.calendarName.trimmingCharacters(in: .whitespacesAndNewlines)
            let effectiveName = name.isEmpty ? "Calendar" : name
            let key = effectiveName.lowercased()
            let color = ev.calendarColor.trimmingCharacters(in: .whitespacesAndNewlines)
            if byLower[key] == nil {
                byLower[key] = (effectiveName, color.isEmpty ? "#6366F1" : color)
            }
        }
        for src in sources where src.kind != "eventkit" {
            let name = src.name.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !name.isEmpty else { continue }
            let key = name.lowercased()
            if byLower[key] == nil {
                let color = src.color.trimmingCharacters(in: .whitespacesAndNewlines)
                byLower[key] = (name, color.isEmpty ? "#6366F1" : color)
            }
        }
        return byLower.values.sorted {
            $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending
        }
    }

    /// Partitions reminders into Overdue, Today, Upcoming, and Anytime (`noDue`).
    public static func partitionReminders(
        _ reminders: [CalendarReminder],
        now: Date = Date(),
        calendar: Calendar = .current
    ) -> (
        overdue: [CalendarReminder],
        today: [CalendarReminder],
        upcoming: [CalendarReminder],
        noDue: [CalendarReminder]
    ) {
        var overdue: [CalendarReminder] = []
        var today: [CalendarReminder] = []
        var upcoming: [CalendarReminder] = []
        var noDue: [CalendarReminder] = []

        let startOfToday = calendar.startOfDay(for: now)
        let startOfTomorrow = calendar.date(byAdding: .day, value: 1, to: startOfToday) ?? now.addingTimeInterval(86_400)

        for reminder in reminders {
            guard let dueDate = APIDate.parse(reminder.dueAt) else {
                noDue.append(reminder)
                continue
            }
            if !reminder.completed && dueDate < now {
                overdue.append(reminder)
            } else if dueDate < startOfTomorrow {
                today.append(reminder)
            } else {
                upcoming.append(reminder)
            }
        }

        let sortByDue: (CalendarReminder, CalendarReminder) -> Bool = { lhs, rhs in
            if lhs.completed != rhs.completed {
                return !lhs.completed && rhs.completed
            }
            let lt = APIDate.epoch(lhs.dueAt)
            let rt = APIDate.epoch(rhs.dueAt)
            if lt != rt {
                return lt < rt
            }
            if lhs.priority != rhs.priority {
                return prioritySortRank(lhs.priority) < prioritySortRank(rhs.priority)
            }
            return lhs.title.localizedCaseInsensitiveCompare(rhs.title) == .orderedAscending
        }

        return (
            overdue: overdue.sorted(by: sortByDue),
            today: today.sorted(by: sortByDue),
            upcoming: upcoming.sorted(by: sortByDue),
            noDue: noDue.sorted { lhs, rhs in
                if lhs.completed != rhs.completed {
                    return !lhs.completed && rhs.completed
                }
                if lhs.priority != rhs.priority {
                    return prioritySortRank(lhs.priority) < prioritySortRank(rhs.priority)
                }
                return lhs.title.localizedCaseInsensitiveCompare(rhs.title) == .orderedAscending
            }
        )
    }

    /// RFC 5545 / EventKit priority ordering: 1 (highest) ... 9 (lowest), 0 (none) last.
    private static func prioritySortRank(_ priority: Int) -> Int {
        priority == 0 ? 100 : priority
    }

    /// Extracts a concise title and detail summary for a persona calendar/reminder proposal.
    public static func proposalSummary(
        _ proposal: CalendarProposal,
        timeZone: TimeZone = .current
    ) -> (title: String, detail: String) {
        let payload = proposal.payload
        let rawTitle = payload["title"]?.stringValue?.trimmingCharacters(in: .whitespacesAndNewlines)
        let reason = proposal.reason.trimmingCharacters(in: .whitespacesAndNewlines)

        let title: String
        if let rawTitle, !rawTitle.isEmpty {
            title = rawTitle
        } else {
            switch proposal.kind {
            case "create_event": title = "New Calendar Event"
            case "update_event": title = "Update Calendar Event"
            case "delete_event": title = "Delete Calendar Event"
            case "create_reminder": title = "New Reminder"
            case "complete_reminder": title = "Complete Reminder"
            default: title = proposal.kind.replacingOccurrences(of: "_", with: " ").capitalized
            }
        }

        var parts: [String] = []
        switch proposal.kind {
        case "create_event", "update_event":
            let startISO = payload["start_at"]?.stringValue ?? ""
            let endISO = payload["end_at"]?.stringValue ?? ""
            let allDay: Bool = {
                if case .bool(let b) = payload["all_day"] { return b }
                return false
            }()
            if !startISO.isEmpty {
                let range = formatTimeRange(startISO: startISO, endISO: endISO, allDay: allDay, timeZone: timeZone)
                if let startDate = APIDate.parse(startISO) {
                    let df = DateFormatter()
                    df.locale = Locale(identifier: "en_US_POSIX")
                    df.timeZone = timeZone
                    df.dateFormat = "MMM d"
                    parts.append("\(df.string(from: startDate)) \u{00B7} \(range)")
                } else {
                    parts.append(range)
                }
            }
            if let loc = payload["location"]?.stringValue?.trimmingCharacters(in: .whitespacesAndNewlines), !loc.isEmpty {
                parts.append(loc)
            }
            if let cal = payload["calendar_name"]?.stringValue?.trimmingCharacters(in: .whitespacesAndNewlines), !cal.isEmpty {
                parts.append(cal)
            }
        case "create_reminder":
            if let list = payload["list_name"]?.stringValue?.trimmingCharacters(in: .whitespacesAndNewlines), !list.isEmpty {
                parts.append(list)
            }
            if let dueISO = payload["due_at"]?.stringValue, let dueDate = APIDate.parse(dueISO) {
                let df = DateFormatter()
                df.locale = Locale(identifier: "en_US_POSIX")
                df.timeZone = timeZone
                df.dateFormat = "MMM d, h:mm a"
                parts.append("Due \(df.string(from: dueDate))")
            }
        case "delete_event":
            parts.append("Removes event from calendar")
        case "complete_reminder":
            parts.append("Marks reminder complete")
        default:
            break
        }

        if !reason.isEmpty {
            parts.append(reason)
        }

        let detail = parts.isEmpty ? proposal.kind.replacingOccurrences(of: "_", with: " ").capitalized : parts.joined(separator: " \u{00B7} ")
        return (title: title, detail: detail)
    }

    /// Human-readable short badge label for a calendar proposal kind.
    public static func proposalKindLabel(_ kind: String) -> String {
        switch kind {
        case "create_event": return "New Event"
        case "update_event": return "Update Event"
        case "delete_event": return "Delete Event"
        case "create_reminder": return "New Reminder"
        case "complete_reminder": return "Complete Reminder"
        default: return kind.replacingOccurrences(of: "_", with: " ").capitalized
        }
    }

    /// Extracts structured display fields for rendering a calendar proposal in chat cards and review modals.
    public static func proposalDetails(
        _ proposal: CalendarProposal,
        timeZone: TimeZone = .current
    ) -> CalendarProposalDetails {
        let payload = proposal.payload
        let rawTitle = payload["title"]?.stringValue?.trimmingCharacters(in: .whitespacesAndNewlines)
        let title: String
        if let rawTitle, !rawTitle.isEmpty {
            title = rawTitle
        } else {
            title = proposalKindLabel(proposal.kind)
        }

        let isAllDay: Bool = {
            if case .bool(let b) = payload["all_day"] { return b }
            return false
        }()

        let resolvedTZ: TimeZone = {
            if let tzName = payload["timezone"]?.stringValue?.trimmingCharacters(in: .whitespacesAndNewlines),
               !tzName.isEmpty,
               let parsed = TimeZone(identifier: tzName) {
                return parsed
            }
            return timeZone
        }()

        var dateTimeText: String?
        switch proposal.kind {
        case "create_event", "update_event":
            let startISO = payload["start_at"]?.stringValue ?? ""
            let endISO = payload["end_at"]?.stringValue ?? ""
            if !startISO.isEmpty {
                let range = formatTimeRange(startISO: startISO, endISO: endISO, allDay: isAllDay, timeZone: resolvedTZ)
                if let startDate = APIDate.parse(startISO) {
                    let df = DateFormatter()
                    df.locale = Locale(identifier: "en_US_POSIX")
                    df.timeZone = resolvedTZ
                    df.dateFormat = "EEE, MMM d"
                    dateTimeText = "\(df.string(from: startDate)) \u{00B7} \(range)"
                } else {
                    dateTimeText = range
                }
            }
        case "create_reminder":
            if let dueISO = payload["due_at"]?.stringValue, let dueDate = APIDate.parse(dueISO) {
                let df = DateFormatter()
                df.locale = Locale(identifier: "en_US_POSIX")
                df.timeZone = resolvedTZ
                df.dateFormat = "EEE, MMM d, h:mm a"
                dateTimeText = "Due \(df.string(from: dueDate))"
            }
        default:
            break
        }

        let calendarName: String? = {
            let key = proposal.kind == "create_reminder" ? "list_name" : "calendar_name"
            let raw = payload[key]?.stringValue?.trimmingCharacters(in: .whitespacesAndNewlines)
            return (raw?.isEmpty == false) ? raw : nil
        }()

        let location: String? = {
            let raw = payload["location"]?.stringValue?.trimmingCharacters(in: .whitespacesAndNewlines)
            return (raw?.isEmpty == false) ? raw : nil
        }()

        let notes: String? = {
            let raw = payload["notes"]?.stringValue?.trimmingCharacters(in: .whitespacesAndNewlines)
            return (raw?.isEmpty == false) ? raw : nil
        }()

        let reason: String? = {
            let raw = proposal.reason.trimmingCharacters(in: .whitespacesAndNewlines)
            return raw.isEmpty ? nil : raw
        }()

        return CalendarProposalDetails(
            title: title,
            kindLabel: proposalKindLabel(proposal.kind),
            dateTimeText: dateTimeText,
            calendarName: calendarName,
            location: location,
            notes: notes,
            reason: reason,
            isAllDay: isAllDay
        )
    }
}

/// Editable form draft for creating or editing a `CalendarEvent`, keeping payload construction
/// (including clearing optional text fields and MapKit coordinates) testable in `VesperCore`.
public struct CalendarEventDraft: Sendable, Equatable {
    public var title: String
    public var calendarName: String
    public var calendarColor: String
    public var location: String
    public var locationTitle: String
    public var locationLat: Double?
    public var locationLng: Double?
    public var url: String
    public var notes: String
    public var allDay: Bool
    public var startDate: Date
    public var endDate: Date
    public var timezone: String

    public init(
        title: String = "",
        calendarName: String = "Calendar",
        calendarColor: String = "#6366F1",
        location: String = "",
        locationTitle: String = "",
        locationLat: Double? = nil,
        locationLng: Double? = nil,
        url: String = "",
        notes: String = "",
        allDay: Bool = false,
        startDate: Date = Date(),
        endDate: Date? = nil,
        timezone: String = TimeZone.current.identifier
    ) {
        self.title = title
        self.calendarName = calendarName
        self.calendarColor = calendarColor
        self.location = location
        self.locationTitle = locationTitle
        self.locationLat = locationLat
        self.locationLng = locationLng
        self.url = url
        self.notes = notes
        self.allDay = allDay
        self.startDate = startDate
        if let endDate, endDate > startDate {
            self.endDate = endDate
        } else {
            self.endDate = startDate.addingTimeInterval(allDay ? 86_400 : 3600)
        }
        self.timezone = timezone
    }

    public init(event: CalendarEvent, fallbackNow: Date = Date(), fallbackTimezone: String = TimeZone.current.identifier) {
        let parsedStart = APIDate.parse(event.startAt) ?? fallbackNow
        let defaultEnd = parsedStart.addingTimeInterval(event.allDay ? 86_400 : 3600)
        let parsedEnd = APIDate.parse(event.endAt).flatMap { $0 > parsedStart ? $0 : nil } ?? defaultEnd
        let trimmedCal = event.calendarName.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedColor = event.calendarColor.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedTZ = event.timezone.trimmingCharacters(in: .whitespacesAndNewlines)

        self.title = event.title
        self.calendarName = trimmedCal.isEmpty ? "Calendar" : trimmedCal
        self.calendarColor = trimmedColor.isEmpty ? "#6366F1" : trimmedColor
        self.location = event.location
        self.locationTitle = event.locationTitle
        self.locationLat = event.locationLat
        self.locationLng = event.locationLng
        self.url = event.url
        self.notes = event.notes
        self.allDay = event.allDay
        self.startDate = parsedStart
        self.endDate = parsedEnd
        self.timezone = trimmedTZ.isEmpty ? fallbackTimezone : trimmedTZ
    }

    public var trimmedTitle: String {
        title.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    public var canSave: Bool {
        !trimmedTitle.isEmpty
    }

    public var effectiveEndDate: Date {
        endDate > startDate ? endDate : startDate.addingTimeInterval(allDay ? 86_400 : 3600)
    }

    /// Shifts `endDate` forward when the user moves `startDate` to or past `endDate`,
    /// preserving the prior duration (or a sensible minimum).
    public static func adjustedEndDate(oldStart: Date, newStart: Date, currentEnd: Date, allDay: Bool) -> Date {
        guard currentEnd <= newStart else { return currentEnd }
        let priorDuration = currentEnd.timeIntervalSince(oldStart)
        let fallbackDuration: TimeInterval = allDay ? 86_400 : 3600
        let duration = priorDuration > 0 ? priorDuration : fallbackDuration
        return newStart.addingTimeInterval(duration)
    }

    /// Computes a clean default start/end range for a newly created event:
    /// - If `anchorDate` is today, rounds `now` up to the next 30-minute boundary (+1h duration).
    /// - Otherwise, uses 9:00 AM – 10:00 AM on `anchorDate`.
    public static func defaultTimeRange(
        forAnchor anchorDate: Date,
        now: Date = Date(),
        calendar: Calendar = .current
    ) -> (start: Date, end: Date) {
        if calendar.isDate(anchorDate, inSameDayAs: now) {
            let comps = calendar.dateComponents([.year, .month, .day, .hour, .minute, .second], from: now)
            let minute = comps.minute ?? 0
            let second = comps.second ?? 0
            let base = calendar.date(from: DateComponents(
                year: comps.year,
                month: comps.month,
                day: comps.day,
                hour: comps.hour,
                minute: 0,
                second: 0
            )) ?? now
            let addMinutes: Int
            if minute == 0 && second == 0 {
                addMinutes = 0
            } else if minute < 30 || (minute == 30 && second == 0) {
                addMinutes = 30
            } else {
                addMinutes = 60
            }
            let start = calendar.date(byAdding: .minute, value: addMinutes, to: base) ?? now
            return (start, start.addingTimeInterval(3600))
        }
        let startOfDay = calendar.startOfDay(for: anchorDate)
        let start = calendar.date(bySettingHour: 9, minute: 0, second: 0, of: startOfDay)
            ?? startOfDay.addingTimeInterval(9 * 3600)
        return (start, start.addingTimeInterval(3600))
    }

    /// Normalizes start and end dates when toggling the `All-day event` checkbox so all-day events
    /// align cleanly to calendar days and toggling back to timed doesn't leave a 24-hour block.
    public static func normalizedDatesForAllDayToggle(
        allDay: Bool,
        startDate: Date,
        endDate: Date,
        calendar: Calendar = .current
    ) -> (start: Date, end: Date) {
        let dayStart = calendar.startOfDay(for: startDate)
        if allDay {
            let nextDay = calendar.date(byAdding: .day, value: 1, to: dayStart)
                ?? dayStart.addingTimeInterval(86_400)
            let endDayStart = calendar.startOfDay(for: endDate)
            let normalizedEnd = endDayStart >= nextDay ? endDayStart : nextDay
            return (dayStart, normalizedEnd)
        } else {
            let span = endDate.timeIntervalSince(startDate)
            if span >= 23 * 3600 || span <= 0 {
                let start = calendar.date(bySettingHour: 9, minute: 0, second: 0, of: dayStart)
                    ?? dayStart.addingTimeInterval(9 * 3600)
                return (start, start.addingTimeInterval(3600))
            }
            return (startDate, endDate)
        }
    }

    /// Builds a `PATCH /api/v1/calendar/events/{id}` body against the original event.
    /// Sends explicit empty strings when optional text fields are cleared and sets `clearCoords = true`
    /// whenever the original event had coordinates that were removed in the draft.
    public func makeUpdateBody(against original: CalendarEvent) -> UpdateCalendarEventBody {
        let trimmedCal = calendarName.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedColor = calendarColor.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedLocation = location.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedLocationTitle = locationTitle.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedURL = url.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedNotes = notes.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedTZ = timezone.trimmingCharacters(in: .whitespacesAndNewlines)

        let hadCoords = original.locationLat != nil || original.locationLng != nil
        let hasCoords = locationLat != nil && locationLng != nil
        let shouldClearCoords: Bool? = (hadCoords && !hasCoords) ? true : nil

        return UpdateCalendarEventBody(
            calendarName: trimmedCal.isEmpty ? "Calendar" : trimmedCal,
            calendarColor: trimmedColor.isEmpty ? "#6366F1" : trimmedColor,
            title: trimmedTitle,
            notes: trimmedNotes,
            location: trimmedLocation,
            locationTitle: trimmedLocationTitle,
            locationLat: hasCoords ? locationLat : nil,
            locationLng: hasCoords ? locationLng : nil,
            clearCoords: shouldClearCoords,
            url: trimmedURL,
            startAt: CalendarLogic.isoString(from: startDate),
            endAt: CalendarLogic.isoString(from: effectiveEndDate),
            allDay: allDay,
            timezone: trimmedTZ.isEmpty ? TimeZone.current.identifier : trimmedTZ
        )
    }
}
