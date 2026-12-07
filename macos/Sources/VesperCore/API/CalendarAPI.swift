import Foundation
import VesperClient

// MARK: - Calendar, Reminders & Focus Models

/// A configured calendar/reminders source (native EventKit or CalDAV).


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


extension CalendarFreeSlot: Identifiable {
    public var id: String { "\(startAt)|\(endAt)" }
}


// MARK: - EventKit Sync Payloads


/// One Vesper change for the EventKit bridge to apply to Apple Calendar or Reminders.
/// `event` or `reminder` carries the item's current state for creates and updates.

/// How the EventKit bridge applied one `CalendarWriteback`.
extension CalendarWritebackAck {
    public static func applied(_ writeback: CalendarWriteback, externalId: String? = nil, calendarName: String? = nil) -> Self {
        Self(id: writeback.id, ok: true, queuedAt: writeback.queuedAt, externalId: externalId, calendarName: calendarName)
    }
    public static func failed(_ writeback: CalendarWriteback, _ message: String) -> Self {
        Self(id: writeback.id, ok: false, queuedAt: writeback.queuedAt, error: message)
    }
}


// MARK: - Mutation Bodies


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
        return peCalFormatTimeRange(
            startIso: startISO,
            endIso: endISO,
            allDay: allDay,
            startTzOffsetSecs: startOffset,
            endTzOffsetSecs: endOffset
        )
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
            return PeCalGroupEventInput(startAt: ev.startAt, allDay: ev.allDay, title: ev.title, tzOffsetSecs: offset)
        }
        return peCalGroupEventsByDay(events: inputs).map { group in
            let items = group.indices.compactMap { rawIdx -> CalendarEvent? in
                let idx = Int(rawIdx)
                return events.indices.contains(idx) ? events[idx] : nil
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
        return peCalFormatDayHeader(dayKey: dayKey, nowEpochSecs: epochSecs, nowTzOffsetSecs: tzOffset)
    }

    /// Parses a `YYYY-MM-DD` day key into start-of-day in `calendar`.
    public static func date(fromDayKey dayKey: String, calendar: Calendar = .current) -> Date? {
        guard let parts = peCalParseDayKey(dayKey: dayKey) else { return nil }
        return calendar.date(from: DateComponents(year: Int(parts.year), month: Int(parts.month), day: Int(parts.day)))
    }

    /// Collects distinct `(name, color)` calendars from current events and sources, sorted alphabetically.
    public static func knownCalendars(
        from events: [CalendarEvent],
        sources: [CalendarSource] = []
    ) -> [(name: String, color: String)] {
        peCalKnownCalendars(
            events: events.map { PeCalKnownEventInput(calendarName: $0.calendarName, calendarColor: $0.calendarColor) },
            sources: sources.map { PeCalKnownSourceInput(kind: $0.kind, name: $0.name, color: $0.color) }
        ).map { (name: $0.name, color: $0.color) }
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

        let res = peCalPartitionReminders(
            reminders: reminders.map {
                PeCalReminderInput(dueAt: $0.dueAt, priority: Int64($0.priority), completed: $0.completed, title: $0.title)
            },
            nowEpoch: nowEpoch,
            startOfTomorrowEpoch: tomorrowEpoch
        )
        let pick: ([UInt32]) -> [CalendarReminder] = { idxs in
            idxs.compactMap { rawIdx in
                let idx = Int(rawIdx)
                return reminders.indices.contains(idx) ? reminders[idx] : nil
            }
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

    /// Human-readable short badge label for a calendar proposal kind.
    public static func proposalKindLabel(_ kind: String) -> String {
        peCalProposalKindLabel(kind: kind)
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

/// Editable form draft for creating or editing a `CalendarEvent`, keeping payload construction
/// (including clearing optional text fields and MapKit coordinates) testable in `VesperCore`.
extension CalendarEventDraft {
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
        let resolvedEnd: Date
        if let endDate, endDate > startDate {
            resolvedEnd = endDate
        } else {
            resolvedEnd = startDate.addingTimeInterval(allDay ? 86_400 : 3600)
        }
        self.init(
            title: title,
            calendarName: calendarName,
            calendarColor: calendarColor,
            location: location,
            locationTitle: locationTitle,
            locationLat: locationLat,
            locationLng: locationLng,
            url: url,
            notes: notes,
            allDay: allDay,
            startDate: startDate,
            endDate: resolvedEnd,
            timezone: timezone
        )
    }
    public init(event: CalendarEvent, fallbackNow: Date = Date(), fallbackTimezone: String = TimeZone.current.identifier) {
        let parsedStart = APIDate.parse(event.startAt) ?? fallbackNow
        let defaultEnd = parsedStart.addingTimeInterval(event.allDay ? 86_400 : 3600)
        let parsedEnd = APIDate.parse(event.endAt).flatMap { $0 > parsedStart ? $0 : nil } ?? defaultEnd
        let trimmedCal = event.calendarName.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedColor = event.calendarColor.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedTZ = event.timezone.trimmingCharacters(in: .whitespacesAndNewlines)

        self.init(
            title: event.title,
            calendarName: trimmedCal.isEmpty ? "Calendar" : trimmedCal,
            calendarColor: trimmedColor.isEmpty ? "#6366F1" : trimmedColor,
            location: event.location,
            locationTitle: event.locationTitle,
            locationLat: event.locationLat,
            locationLng: event.locationLng,
            url: event.url,
            notes: event.notes,
            allDay: event.allDay,
            startDate: parsedStart,
            endDate: parsedEnd,
            timezone: trimmedTZ.isEmpty ? fallbackTimezone : trimmedTZ
        )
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
    public static func adjustedEndDate(oldStart: Date, newStart: Date, currentEnd: Date, allDay: Bool) -> Date {
        let oldS = oldStart.timeIntervalSince1970
        let newS = newStart.timeIntervalSince1970
        let curE = currentEnd.timeIntervalSince1970
        guard oldS.isFinite, newS.isFinite, curE.isFinite else { return currentEnd }
        let epoch = peCalAdjustedEndDate(oldStartEpoch: oldS, newStartEpoch: newS, currentEndEpoch: curE, allDay: allDay)
        return epoch.isFinite ? Date(timeIntervalSince1970: epoch) : currentEnd
    }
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
        let res = peCalDefaultTimeRange(
            isSameDay: isSameDay,
            nowHourBaseEpoch: baseEpoch,
            nowMinute: Int64(comps.minute ?? 0),
            nowSecond: Int64(comps.second ?? 0),
            anchorNineAmEpoch: nineAmEpoch
        )
        if res.startEpoch.isFinite, res.endEpoch.isFinite {
            return (Date(timeIntervalSince1970: res.startEpoch), Date(timeIntervalSince1970: res.endEpoch))
        }
        return (anchorNineAm, anchorNineAm.addingTimeInterval(3600))
    }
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
        let res = peCalNormalizeAllDayToggle(
            allDay: allDay,
            startEpoch: sEpoch,
            endEpoch: eEpoch,
            dayStartEpoch: dStart,
            nextDayEpoch: nDay,
            endDayStartEpoch: eDay,
            nineAmEpoch: nAm
        )
        if res.startEpoch.isFinite, res.endEpoch.isFinite {
            return (Date(timeIntervalSince1970: res.startEpoch), Date(timeIntervalSince1970: res.endEpoch))
        }
        return (startDate, endDate)
    }
    public func makeUpdateBody(against original: CalendarEvent) -> UpdateCalendarEventBody {
        let safeLat = locationLat.flatMap { $0.isFinite ? $0 : nil }
        let safeLng = locationLng.flatMap { $0.isFinite ? $0 : nil }
        let sEpoch = startDate.timeIntervalSince1970.isFinite ? startDate.timeIntervalSince1970 : 0
        let eEpoch = endDate.timeIntervalSince1970.isFinite ? endDate.timeIntervalSince1970 : sEpoch
        let res = peCalMakeUpdateBody(
            input: PeCalUpdateBodyInput(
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
        )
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
}
