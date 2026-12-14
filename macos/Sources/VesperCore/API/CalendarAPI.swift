import Foundation
import VesperClient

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

// MARK: - API Request Builders (REST services ported to Rust `apiCalendar*`)

public enum CalendarAPI {
    public static let invalidation = QueryInvalidation(prefixes: [["calendar"]])

    // --- Sources ---

    public static func listSources() -> APIRequest<CalendarSourceListResponse> { .get("/calendar/sources") }

    public static func upsertSource(
        id: String? = nil, kind: String, name: String, caldavUrl: String? = nil,
        username: String? = nil, password: String? = nil, color: String? = nil, enabled: Bool? = nil
    ) -> APIRequest<CalendarSource> {
        .post("/calendar/sources", body: .json(UpsertCalendarSourceBody(
            id: id, kind: kind, name: name, caldavUrl: caldavUrl,
            username: username, password: password, color: color, enabled: enabled
        )))
    }

    public static func deleteSource(id: String) -> APIRequest<APIEmpty> {
        .delete("/calendar/sources/\(APIPath.escape(id))", template: "/calendar/sources/{id}", decode: .empty)
    }

    public static func syncCalDAVSource(id: String, start: String? = nil, end: String? = nil) -> APIRequest<CalendarSyncResult> {
        let body: APIRequestBody? = (start != nil || end != nil) ? .json(SyncCalDAVSourceBody(start: start, end: end)) : nil
        return .post("/calendar/sources/\(APIPath.escape(id))/sync", template: "/calendar/sources/{id}/sync", body: body)
    }

    // --- EventKit Bridge Sync ---

    public static func syncEventKit(_ payload: EventKitSyncRequest) -> APIRequest<EventKitSyncResponse> {
        .post("/calendar/sync/eventkit", body: .json(payload))
    }

    public static func ackEventKitWritebacks(_ body: CalendarWritebackAckBody) -> APIRequest<CalendarWritebackAckResponse> {
        .post("/calendar/sync/eventkit/writebacks/ack", body: .json(body))
    }

    // --- Events ---

    public static func listEvents(
        start: String? = nil, end: String? = nil, calendarName: String? = nil, query: String? = nil, limit: Int? = nil
    ) -> APIRequest<CalendarEventListResponse> {
        .get("/calendar/events", query: APIQuery.items(
            ("start", start), ("end", end), ("calendar_name", calendarName), ("q", query), ("limit", limit)
        ))
    }

    public static func createEvent(body: CreateCalendarEventBody) -> APIRequest<CalendarEvent> {
        .post("/calendar/events", body: .json(body))
    }

    public static func createEvent(
        title: String, startAt: String, endAt: String, allDay: Bool = false,
        calendarName: String? = nil, calendarColor: String? = nil, location: String? = nil,
        locationTitle: String? = nil, locationLat: Double? = nil, locationLng: Double? = nil,
        notes: String? = nil, url: String? = nil, timezone: String? = nil, attendees: [CalendarAttendee]? = nil
    ) -> APIRequest<CalendarEvent> {
        createEvent(body: CreateCalendarEventBody(
            calendarName: calendarName, calendarColor: calendarColor, title: title, notes: notes,
            location: location, locationTitle: locationTitle, locationLat: locationLat, locationLng: locationLng,
            url: url, startAt: startAt, endAt: endAt, allDay: allDay, timezone: timezone, attendees: attendees
        ))
    }

    public static func updateEvent(id: String, body: UpdateCalendarEventBody) -> APIRequest<CalendarEvent> {
        .patch("/calendar/events/\(APIPath.escape(id))", template: "/calendar/events/{id}", body: .json(body))
    }

    public static func deleteEvent(id: String) -> APIRequest<APIEmpty> {
        .delete("/calendar/events/\(APIPath.escape(id))", template: "/calendar/events/{id}", decode: .empty)
    }

    // --- Reminders ---

    public static func createReminder(body: CreateCalendarReminderBody) -> APIRequest<CalendarReminder> {
        .post("/calendar/reminders", body: .json(body))
    }

    public static func updateReminder(id: String, body: UpdateCalendarReminderBody) -> APIRequest<CalendarReminder> {
        .patch("/calendar/reminders/\(APIPath.escape(id))", template: "/calendar/reminders/{id}", body: .json(body))
    }

    public static func updateReminder(
        id: String, completed: Bool? = nil, title: String? = nil, dueAt: String? = nil,
        notes: String? = nil, listName: String? = nil, priority: Int? = nil, clearDue: Bool? = nil
    ) -> APIRequest<CalendarReminder> {
        updateReminder(id: id, body: UpdateCalendarReminderBody(
            listName: listName, title: title, notes: notes, dueAt: dueAt,
            clearDue: clearDue, priority: priority, completed: completed
        ))
    }

    public static func deleteReminder(id: String) -> APIRequest<APIEmpty> {
        .delete("/calendar/reminders/\(APIPath.escape(id))", template: "/calendar/reminders/{id}", decode: .empty)
    }

    // --- Saved Places ---

    public static func upsertPlace(_ body: UpsertSavedPlaceBody) -> APIRequest<SavedPlace> {
        .post("/calendar/places", body: .json(body))
    }

    public static func deletePlace(id: String) -> APIRequest<APIEmpty> {
        .delete("/calendar/places/\(APIPath.escape(id))", template: "/calendar/places/{id}", decode: .empty)
    }

    // --- Proposals ---

    public static func listProposals(
        status: String? = nil, limit: Int? = nil, sessionId: String? = nil
    ) -> APIRequest<CalendarProposalListResponse> {
        .get("/calendar/proposals", query: APIQuery.items(("status", status), ("limit", limit), ("session_id", sessionId)))
    }

    public static func approveProposalsBatch(ids: [String]) -> APIRequest<CalendarBatchApproveProposalsResponse> {
        .post("/calendar/proposals/approve-batch", body: .json(CalendarBatchApproveProposalsBody(ids: ids)))
    }

    public static func approveProposal(id: String) -> APIRequest<CalendarApproveProposalResponse> {
        .post("/calendar/proposals/\(APIPath.escape(id))/approve", template: "/calendar/proposals/{id}/approve")
    }

    public static func rejectProposal(id: String) -> APIRequest<CalendarProposal> {
        .post("/calendar/proposals/\(APIPath.escape(id))/reject", template: "/calendar/proposals/{id}/reject")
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
