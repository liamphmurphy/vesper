import Foundation
import VesperClient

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
    private struct SplitOccReq: Encodable { let externalId: String }
    private struct SplitOccRes: Decodable {
        let baseId: String
        let occurrenceStartEpoch: Int64?
    }
    private struct IsoReq: Encodable { let epochSecs: Int64 }
    private struct TextRes: Decodable { let text: String }
    private struct FormatTimeRangeReq: Encodable {
        let startIso: String
        let endIso: String
        let allDay: Bool
        let startTzOffsetSecs: Int64
        let endTzOffsetSecs: Int64
    }
    private struct GroupEventInput: Encodable {
        let startAt: String
        let allDay: Bool
        let title: String
        let tzOffsetSecs: Int64
    }
    private struct GroupEventsReq: Encodable { let events: [GroupEventInput] }
    private struct DayGroupOut: Decodable {
        let dayKey: String
        let indices: [Int]
    }
    private struct FormatDayHeaderReq: Encodable {
        let dayKey: String
        let nowEpochSecs: Int64
        let nowTzOffsetSecs: Int64
    }
    private struct ParseDayKeyReq: Encodable { let dayKey: String }
    private struct ParseDayKeyRes: Decodable {
        let valid: Bool
        let year: Int?
        let month: Int?
        let day: Int?
    }
    private struct KnownEventInput: Encodable {
        let calendarName: String
        let calendarColor: String
    }
    private struct KnownSourceInput: Encodable {
        let kind: String
        let name: String
        let color: String
    }
    private struct KnownCalendarsReq: Encodable {
        let events: [KnownEventInput]
        let sources: [KnownSourceInput]
    }
    private struct KnownCalendarOut: Decodable {
        let name: String
        let color: String
    }
    private struct ReminderInput: Encodable {
        let dueAt: String?
        let priority: Int64
        let completed: Bool
        let title: String
    }
    private struct PartitionRemindersReq: Encodable {
        let reminders: [ReminderInput]
        let nowEpoch: Double
        let startOfTomorrowEpoch: Double
    }
    private struct PartitionRemindersRes: Decodable {
        let overdue: [Int]
        let today: [Int]
        let upcoming: [Int]
        let noDue: [Int]
    }
    private struct KindReq: Encodable { let kind: String }
    private struct ProposalReq: Encodable {
        let kind: String
        let payload: [String: JSONValue]
        let reason: String
        let startTzOffsetSecs: Int64
        let endTzOffsetSecs: Int64
        let dueTzOffsetSecs: Int64
    }
    private struct ProposalSummaryRes: Decodable {
        let title: String
        let detail: String
    }
    private struct ProposalDetailsRes: Decodable {
        let title: String
        let kindLabel: String
        let dateTimeText: String?
        let calendarName: String?
        let location: String?
        let notes: String?
        let reason: String?
        let isAllDay: Bool
    }

    /// Splits the external ID the EventKit bridge gives one occurrence of a repeating event
    /// (`<eventIdentifier>@<start, Unix seconds>`) into the series identifier and the occurrence's
    /// start. A plain identifier has no occurrence start.
    public static func splitOccurrenceExternalId(_ externalId: String) -> (baseId: String, occurrenceStart: Date?) {
        let json = peCommsCall(
            op: "calendar.split_occurrence_external_id",
            inputJson: RustBridge.encode(SplitOccReq(externalId: externalId))
        )
        guard let res = RustBridge.decode(SplitOccRes.self, from: json) else {
            return (externalId, nil)
        }
        return (res.baseId, res.occurrenceStartEpoch.map { Date(timeIntervalSince1970: TimeInterval($0)) })
    }

    /// Formats a `Date` as an RFC 3339 UTC timestamp (`YYYY-MM-DDTHH:MM:SSZ`).
    public static func isoString(from date: Date) -> String {
        let secs = date.timeIntervalSince1970
        let epochSecs: Int64 = secs.isFinite ? Int64(floor(secs)) : 0
        let json = peCommsCall(
            op: "calendar.iso_string",
            inputJson: RustBridge.encode(IsoReq(epochSecs: epochSecs))
        )
        return RustBridge.decode(TextRes.self, from: json)?.text ?? ""
    }

    /// Formats an event time range (e.g. `"9:00 AM – 10:30 AM"` or `"All day"`).
    public static func formatTimeRange(
        startISO: String,
        endISO: String,
        allDay: Bool,
        timeZone: TimeZone = .current
    ) -> String {
        let defaultOffset = Int64(timeZone.secondsFromGMT())
        let startOffset = APIDate.parse(startISO).map { Int64(timeZone.secondsFromGMT(for: $0)) } ?? defaultOffset
        let endOffset = APIDate.parse(endISO).map { Int64(timeZone.secondsFromGMT(for: $0)) } ?? defaultOffset
        let json = peCommsCall(
            op: "calendar.format_time_range",
            inputJson: RustBridge.encode(
                FormatTimeRangeReq(
                    startIso: startISO,
                    endIso: endISO,
                    allDay: allDay,
                    startTzOffsetSecs: startOffset,
                    endTzOffsetSecs: endOffset
                )
            )
        )
        return RustBridge.decode(TextRes.self, from: json)?.text ?? (startISO.isEmpty ? "—" : startISO)
    }

    /// Groups events by local calendar day key (`YYYY-MM-DD`), sorted chronologically.
    /// Within each day, all-day events appear first, followed by timed events sorted by start time.
    public static func groupEventsByDay(
        _ events: [CalendarEvent],
        calendar: Calendar = .current
    ) -> [(dayKey: String, events: [CalendarEvent])] {
        let defaultOffset = Int64(calendar.timeZone.secondsFromGMT())
        let inputs = events.map { ev in
            let offset = APIDate.parse(ev.startAt).map { Int64(calendar.timeZone.secondsFromGMT(for: $0)) } ?? defaultOffset
            return GroupEventInput(startAt: ev.startAt, allDay: ev.allDay, title: ev.title, tzOffsetSecs: offset)
        }
        let json = peCommsCall(
            op: "calendar.group_events_by_day",
            inputJson: RustBridge.encode(GroupEventsReq(events: inputs))
        )
        let groups = RustBridge.decode([DayGroupOut].self, from: json, fallback: [])
        return groups.map { group in
            let items = group.indices.compactMap { idx in
                events.indices.contains(idx) ? events[idx] : nil
            }
            return (dayKey: group.dayKey, events: items)
        }
    }

    /// Formats a `YYYY-MM-DD` day key into a friendly section heading (e.g. `"Today · Sun, Nov 29"`).
    public static func formatDayHeader(
        _ dayKey: String,
        now: Date = Date(),
        calendar: Calendar = .current
    ) -> String {
        let nowSecs = now.timeIntervalSince1970
        let epochSecs: Int64 = nowSecs.isFinite ? Int64(floor(nowSecs)) : 0
        let tzOffset = Int64(calendar.timeZone.secondsFromGMT(for: now))
        let json = peCommsCall(
            op: "calendar.format_day_header",
            inputJson: RustBridge.encode(
                FormatDayHeaderReq(dayKey: dayKey, nowEpochSecs: epochSecs, nowTzOffsetSecs: tzOffset)
            )
        )
        return RustBridge.decode(TextRes.self, from: json)?.text ?? dayKey
    }

    /// Parses a `YYYY-MM-DD` day key into start-of-day in `calendar`.
    public static func date(fromDayKey dayKey: String, calendar: Calendar = .current) -> Date? {
        let json = peCommsCall(
            op: "calendar.parse_day_key",
            inputJson: RustBridge.encode(ParseDayKeyReq(dayKey: dayKey))
        )
        guard let res = RustBridge.decode(ParseDayKeyRes.self, from: json),
              res.valid,
              let year = res.year,
              let month = res.month,
              let day = res.day
        else { return nil }
        return calendar.date(from: DateComponents(year: year, month: month, day: day))
    }

    /// Collects distinct `(name, color)` calendars from current events and sources, sorted alphabetically.
    public static func knownCalendars(
        from events: [CalendarEvent],
        sources: [CalendarSource] = []
    ) -> [(name: String, color: String)] {
        let req = KnownCalendarsReq(
            events: events.map { KnownEventInput(calendarName: $0.calendarName, calendarColor: $0.calendarColor) },
            sources: sources.map { KnownSourceInput(kind: $0.kind, name: $0.name, color: $0.color) }
        )
        let json = peCommsCall(
            op: "calendar.known_calendars",
            inputJson: RustBridge.encode(req)
        )
        return RustBridge.decode([KnownCalendarOut].self, from: json, fallback: []).map {
            (name: $0.name, color: $0.color)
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
        let startOfToday = calendar.startOfDay(for: now)
        let startOfTomorrow = calendar.date(byAdding: .day, value: 1, to: startOfToday) ?? now.addingTimeInterval(86_400)
        let nowEpoch = now.timeIntervalSince1970.isFinite ? now.timeIntervalSince1970 : 0
        let tomorrowEpoch = startOfTomorrow.timeIntervalSince1970.isFinite ? startOfTomorrow.timeIntervalSince1970 : nowEpoch + 86_400

        let req = PartitionRemindersReq(
            reminders: reminders.map {
                ReminderInput(dueAt: $0.dueAt, priority: Int64($0.priority), completed: $0.completed, title: $0.title)
            },
            nowEpoch: nowEpoch,
            startOfTomorrowEpoch: tomorrowEpoch
        )
        let json = peCommsCall(
            op: "calendar.partition_reminders",
            inputJson: RustBridge.encode(req)
        )
        guard let res = RustBridge.decode(PartitionRemindersRes.self, from: json) else {
            return ([], [], [], reminders)
        }
        let pick: ([Int]) -> [CalendarReminder] = { idxs in
            idxs.compactMap { reminders.indices.contains($0) ? reminders[$0] : nil }
        }
        return (
            overdue: pick(res.overdue),
            today: pick(res.today),
            upcoming: pick(res.upcoming),
            noDue: pick(res.noDue)
        )
    }

    /// Extracts a concise title and detail summary for a persona calendar/reminder proposal.
    public static func proposalSummary(
        _ proposal: CalendarProposal,
        timeZone: TimeZone = .current
    ) -> (title: String, detail: String) {
        let defaultOffset = Int64(timeZone.secondsFromGMT())
        let startOffset = proposal.payload["start_at"]?.stringValue
            .flatMap { APIDate.parse($0) }
            .map { Int64(timeZone.secondsFromGMT(for: $0)) } ?? defaultOffset
        let endOffset = proposal.payload["end_at"]?.stringValue
            .flatMap { APIDate.parse($0) }
            .map { Int64(timeZone.secondsFromGMT(for: $0)) } ?? defaultOffset
        let dueOffset = proposal.payload["due_at"]?.stringValue
            .flatMap { APIDate.parse($0) }
            .map { Int64(timeZone.secondsFromGMT(for: $0)) } ?? defaultOffset

        let json = peCommsCall(
            op: "calendar.proposal_summary",
            inputJson: RustBridge.encode(
                ProposalReq(
                    kind: proposal.kind,
                    payload: proposal.payload,
                    reason: proposal.reason,
                    startTzOffsetSecs: startOffset,
                    endTzOffsetSecs: endOffset,
                    dueTzOffsetSecs: dueOffset
                )
            )
        )
        if let res = RustBridge.decode(ProposalSummaryRes.self, from: json) {
            return (title: res.title, detail: res.detail)
        }
        return (title: proposalKindLabel(proposal.kind), detail: proposal.reason)
    }

    /// Human-readable short badge label for a calendar proposal kind.
    public static func proposalKindLabel(_ kind: String) -> String {
        let json = peCommsCall(
            op: "calendar.proposal_kind_label",
            inputJson: RustBridge.encode(KindReq(kind: kind))
        )
        return RustBridge.decode(TextRes.self, from: json)?.text ?? kind
    }

    /// Extracts structured display fields for rendering a calendar proposal in chat cards and review modals.
    public static func proposalDetails(
        _ proposal: CalendarProposal,
        timeZone: TimeZone = .current
    ) -> CalendarProposalDetails {
        let resolvedTZ: TimeZone = {
            if let tzName = proposal.payload["timezone"]?.stringValue?.trimmingCharacters(in: .whitespacesAndNewlines),
               !tzName.isEmpty,
               let parsed = TimeZone(identifier: tzName) {
                return parsed
            }
            return timeZone
        }()

        let defaultOffset = Int64(resolvedTZ.secondsFromGMT())
        let startOffset = proposal.payload["start_at"]?.stringValue
            .flatMap { APIDate.parse($0) }
            .map { Int64(resolvedTZ.secondsFromGMT(for: $0)) } ?? defaultOffset
        let endOffset = proposal.payload["end_at"]?.stringValue
            .flatMap { APIDate.parse($0) }
            .map { Int64(resolvedTZ.secondsFromGMT(for: $0)) } ?? defaultOffset
        let dueOffset = proposal.payload["due_at"]?.stringValue
            .flatMap { APIDate.parse($0) }
            .map { Int64(resolvedTZ.secondsFromGMT(for: $0)) } ?? defaultOffset

        let json = peCommsCall(
            op: "calendar.proposal_details",
            inputJson: RustBridge.encode(
                ProposalReq(
                    kind: proposal.kind,
                    payload: proposal.payload,
                    reason: proposal.reason,
                    startTzOffsetSecs: startOffset,
                    endTzOffsetSecs: endOffset,
                    dueTzOffsetSecs: dueOffset
                )
            )
        )
        if let res = RustBridge.decode(ProposalDetailsRes.self, from: json) {
            return CalendarProposalDetails(
                title: res.title,
                kindLabel: res.kindLabel,
                dateTimeText: res.dateTimeText,
                calendarName: res.calendarName,
                location: res.location,
                notes: res.notes,
                reason: res.reason,
                isAllDay: res.isAllDay
            )
        }
        return CalendarProposalDetails(title: proposalKindLabel(proposal.kind), kindLabel: proposalKindLabel(proposal.kind))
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

    private struct AdjustedEndReq: Encodable {
        let oldStartEpoch: Double
        let newStartEpoch: Double
        let currentEndEpoch: Double
        let allDay: Bool
    }
    private struct EpochRes: Decodable { let epoch: Double }
    private struct DefaultTimeRangeReq: Encodable {
        let isSameDay: Bool
        let nowHourBaseEpoch: Double
        let nowMinute: Int64
        let nowSecond: Int64
        let anchorNineAmEpoch: Double
    }
    private struct NormalizeAllDayReq: Encodable {
        let allDay: Bool
        let startEpoch: Double
        let endEpoch: Double
        let dayStartEpoch: Double
        let nextDayEpoch: Double
        let endDayStartEpoch: Double
        let nineAmEpoch: Double
    }
    private struct DateRangeRes: Decodable {
        let startEpoch: Double
        let endEpoch: Double
    }
    private struct MakeUpdateBodyReq: Encodable {
        let title: String
        let calendarName: String
        let calendarColor: String
        let location: String
        let locationTitle: String
        let locationLat: Double?
        let locationLng: Double?
        let url: String
        let notes: String
        let allDay: Bool
        let startEpoch: Double
        let endEpoch: Double
        let timezone: String
        let fallbackTimezone: String
        let originalHadCoords: Bool
    }
    private struct MakeUpdateBodyRes: Decodable {
        let calendarName: String
        let calendarColor: String
        let title: String
        let notes: String
        let location: String
        let locationTitle: String
        let locationLat: Double?
        let locationLng: Double?
        let clearCoords: Bool?
        let url: String
        let startAt: String
        let endAt: String
        let allDay: Bool
        let timezone: String
    }

    /// Shifts `endDate` forward when the user moves `startDate` to or past `endDate`,
    /// preserving the prior duration (or a sensible minimum).
    public static func adjustedEndDate(oldStart: Date, newStart: Date, currentEnd: Date, allDay: Bool) -> Date {
        let oldS = oldStart.timeIntervalSince1970
        let newS = newStart.timeIntervalSince1970
        let curE = currentEnd.timeIntervalSince1970
        guard oldS.isFinite, newS.isFinite, curE.isFinite else { return currentEnd }
        let json = peCommsCall(
            op: "calendar.adjusted_end_date",
            inputJson: RustBridge.encode(
                AdjustedEndReq(oldStartEpoch: oldS, newStartEpoch: newS, currentEndEpoch: curE, allDay: allDay)
            )
        )
        if let epoch = RustBridge.decode(EpochRes.self, from: json)?.epoch, epoch.isFinite {
            return Date(timeIntervalSince1970: epoch)
        }
        return currentEnd
    }

    /// Computes a clean default start/end range for a newly created event:
    /// - If `anchorDate` is today, rounds `now` up to the next 30-minute boundary (+1h duration).
    /// - Otherwise, uses 9:00 AM – 10:00 AM on `anchorDate`.
    public static func defaultTimeRange(
        forAnchor anchorDate: Date,
        now: Date = Date(),
        calendar: Calendar = .current
    ) -> (start: Date, end: Date) {
        let isSameDay = calendar.isDate(anchorDate, inSameDayAs: now)
        let comps = calendar.dateComponents([.year, .month, .day, .hour, .minute, .second], from: now)
        let base = calendar.date(from: DateComponents(
            year: comps.year,
            month: comps.month,
            day: comps.day,
            hour: comps.hour,
            minute: 0,
            second: 0
        )) ?? now
        let startOfAnchorDay = calendar.startOfDay(for: anchorDate)
        let anchorNineAm = calendar.date(bySettingHour: 9, minute: 0, second: 0, of: startOfAnchorDay)
            ?? startOfAnchorDay.addingTimeInterval(9 * 3600)

        let baseEpoch = base.timeIntervalSince1970.isFinite ? base.timeIntervalSince1970 : 0
        let nineAmEpoch = anchorNineAm.timeIntervalSince1970.isFinite ? anchorNineAm.timeIntervalSince1970 : 0
        let json = peCommsCall(
            op: "calendar.default_time_range",
            inputJson: RustBridge.encode(
                DefaultTimeRangeReq(
                    isSameDay: isSameDay,
                    nowHourBaseEpoch: baseEpoch,
                    nowMinute: Int64(comps.minute ?? 0),
                    nowSecond: Int64(comps.second ?? 0),
                    anchorNineAmEpoch: nineAmEpoch
                )
            )
        )
        if let res = RustBridge.decode(DateRangeRes.self, from: json),
           res.startEpoch.isFinite, res.endEpoch.isFinite {
            return (Date(timeIntervalSince1970: res.startEpoch), Date(timeIntervalSince1970: res.endEpoch))
        }
        return (anchorNineAm, anchorNineAm.addingTimeInterval(3600))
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
        let nextDay = calendar.date(byAdding: .day, value: 1, to: dayStart)
            ?? dayStart.addingTimeInterval(86_400)
        let endDayStart = calendar.startOfDay(for: endDate)
        let nineAm = calendar.date(bySettingHour: 9, minute: 0, second: 0, of: dayStart)
            ?? dayStart.addingTimeInterval(9 * 3600)

        let sEpoch = startDate.timeIntervalSince1970
        let eEpoch = endDate.timeIntervalSince1970
        let dStart = dayStart.timeIntervalSince1970
        let nDay = nextDay.timeIntervalSince1970
        let eDay = endDayStart.timeIntervalSince1970
        let nAm = nineAm.timeIntervalSince1970
        guard sEpoch.isFinite, eEpoch.isFinite, dStart.isFinite, nDay.isFinite, eDay.isFinite, nAm.isFinite else {
            return (startDate, endDate)
        }
        let json = peCommsCall(
            op: "calendar.normalize_all_day_toggle",
            inputJson: RustBridge.encode(
                NormalizeAllDayReq(
                    allDay: allDay,
                    startEpoch: sEpoch,
                    endEpoch: eEpoch,
                    dayStartEpoch: dStart,
                    nextDayEpoch: nDay,
                    endDayStartEpoch: eDay,
                    nineAmEpoch: nAm
                )
            )
        )
        if let res = RustBridge.decode(DateRangeRes.self, from: json),
           res.startEpoch.isFinite, res.endEpoch.isFinite {
            return (Date(timeIntervalSince1970: res.startEpoch), Date(timeIntervalSince1970: res.endEpoch))
        }
        return (startDate, endDate)
    }

    /// Builds a `PATCH /api/v1/calendar/events/{id}` body against the original event.
    /// Sends explicit empty strings when optional text fields are cleared and sets `clearCoords = true`
    /// whenever the original event had coordinates that were removed in the draft.
    public func makeUpdateBody(against original: CalendarEvent) -> UpdateCalendarEventBody {
        let safeLat = locationLat.flatMap { $0.isFinite ? $0 : nil }
        let safeLng = locationLng.flatMap { $0.isFinite ? $0 : nil }
        let sEpoch = startDate.timeIntervalSince1970.isFinite ? startDate.timeIntervalSince1970 : 0
        let eEpoch = endDate.timeIntervalSince1970.isFinite ? endDate.timeIntervalSince1970 : sEpoch
        let req = MakeUpdateBodyReq(
            title: title,
            calendarName: calendarName,
            calendarColor: calendarColor,
            location: location,
            locationTitle: locationTitle,
            locationLat: safeLat,
            locationLng: safeLng,
            url: url,
            notes: notes,
            allDay: allDay,
            startEpoch: sEpoch,
            endEpoch: eEpoch,
            timezone: timezone,
            fallbackTimezone: TimeZone.current.identifier,
            originalHadCoords: original.locationLat != nil || original.locationLng != nil
        )
        let json = peCommsCall(
            op: "calendar.make_update_body",
            inputJson: RustBridge.encode(req)
        )
        if let res = RustBridge.decode(MakeUpdateBodyRes.self, from: json) {
            return UpdateCalendarEventBody(
                calendarName: res.calendarName,
                calendarColor: res.calendarColor,
                title: res.title,
                notes: res.notes,
                location: res.location,
                locationTitle: res.locationTitle,
                locationLat: res.locationLat,
                locationLng: res.locationLng,
                clearCoords: res.clearCoords,
                url: res.url,
                startAt: res.startAt,
                endAt: res.endAt,
                allDay: res.allDay,
                timezone: res.timezone
            )
        }
        return UpdateCalendarEventBody(title: trimmedTitle)
    }
}
