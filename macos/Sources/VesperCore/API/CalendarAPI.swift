import Foundation
import VesperClient

// MARK: - Calendar & Reminders Models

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

// MARK: - EventKit Sync Payloads

/// How the EventKit bridge applied one `CalendarWriteback`.
extension CalendarWritebackAck {
    public static func applied(_ writeback: CalendarWriteback, externalId: String? = nil, calendarName: String? = nil) -> Self {
        Self(id: writeback.id, ok: true, queuedAt: writeback.queuedAt, externalId: externalId, calendarName: calendarName)
    }
    public static func failed(_ writeback: CalendarWriteback, _ message: String) -> Self {
        Self(id: writeback.id, ok: false, queuedAt: writeback.queuedAt, error: message)
    }
}

// MARK: - API Request Builders

public enum CalendarAPI {
    public static let invalidation = QueryInvalidation(prefixes: [["calendar"]])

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

    /// DELETE /api/v1/calendar/events/{id} (204 No Content)
    public static func deleteEvent(id: String) -> APIRequest<APIEmpty> {
        APIRequest.delete("/calendar/events/\(APIPath.escape(id))", template: "/calendar/events/{id}", decode: .empty)
    }

    // --- Reminders ---

    /// POST /api/v1/calendar/reminders
    public static func createReminder(
        body: CreateCalendarReminderBody
    ) -> APIRequest<CalendarReminder> {
        APIRequest.post("/calendar/reminders", body: .json(body))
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

    // --- Saved Places (Offline Queue replay) ---

    /// POST /api/v1/calendar/places
    public static func upsertPlace(_ body: UpsertSavedPlaceBody) -> APIRequest<SavedPlace> {
        .post("/calendar/places", body: .json(body))
    }

    /// DELETE /api/v1/calendar/places/{id}
    public static func deletePlace(id: String) -> APIRequest<APIEmpty> {
        .delete("/calendar/places/\(APIPath.escape(id))", template: "/calendar/places/{id}", decode: .empty)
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
}

// MARK: - Pure Calendar Logic

public enum CalendarLogic: Sendable {
    private static func wireProposalPayload(_ payload: [String: JSONValue]) -> PeCalProposalPayload {
        let allDay: Bool? = if case .bool(let b) = payload["all_day"] { b } else { nil }
        return PeCalProposalPayload(
            title: payload["title"]?.stringValue,
            startAt: payload["start_at"]?.stringValue,
            endAt: payload["end_at"]?.stringValue,
            allDay: allDay,
            location: payload["location"]?.stringValue,
            calendarName: payload["calendar_name"]?.stringValue,
            listName: payload["list_name"]?.stringValue,
            dueAt: payload["due_at"]?.stringValue,
            notes: payload["notes"]?.stringValue
        )
    }

    /// Splits the external ID the EventKit bridge gives one occurrence of a repeating event
    /// (`<eventIdentifier>@<start, Unix seconds>`) into the series identifier and the occurrence's
    /// start. A plain identifier has no occurrence start.
    public static func splitOccurrenceExternalId(_ externalId: String) -> (baseId: String, occurrenceStart: Date?) {
        let res = peCalSplitOccurrenceExternalId(externalId: externalId)
        return (res.baseId, res.occurrenceStartEpoch.map { Date(timeIntervalSince1970: TimeInterval($0)) })
    }

    /// Formats a `Date` as an RFC 3339 UTC timestamp (`YYYY-MM-DDTHH:MM:SSZ`).
    public static func isoString(from date: Date) -> String {
        let secs = date.timeIntervalSince1970
        let epochSecs: Int64 = secs.isFinite ? Int64(floor(secs)) : 0
        return peCalIsoString(epochSecs: epochSecs)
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

        let res = peCalProposalSummary(
            kind: proposal.kind,
            payload: wireProposalPayload(proposal.payload),
            reason: proposal.reason,
            startTzOffsetSecs: startOffset,
            endTzOffsetSecs: endOffset,
            dueTzOffsetSecs: dueOffset
        )
        return (title: res.title, detail: res.detail)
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

        let res = peCalProposalDetails(
            kind: proposal.kind,
            payload: wireProposalPayload(proposal.payload),
            reason: proposal.reason,
            startTzOffsetSecs: startOffset,
            endTzOffsetSecs: endOffset,
            dueTzOffsetSecs: dueOffset
        )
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
}
