import Foundation
import VesperClient

/// Agenda window options for the iOS Companion Calendar screen, sliced client-side from the cached
/// offline events snapshot so navigating days and weeks works with zero network calls.
public enum CompanionAgendaRange: String, CaseIterable, Sendable, Equatable, Hashable {
    case day
    case week
    case upcoming

    public var label: String {
        let rust: CcCompAgendaRange = switch self {
        case .day: .day
        case .week: .week
        case .upcoming: .upcoming
        }
        return ccCompAgendaRangeLabel(range: rust)
    }
}

/// Overlay result pairing projected local items (SQLite cache + queued offline mutations) with the
/// set of item IDs that have unsynced local changes waiting to push to the Mac.
public struct OfflineOverlayResult<Item: Sendable>: Sendable {
    public let items: [Item]
    public let pendingIds: Set<String>

    public init(items: [Item], pendingIds: Set<String>) {
        self.items = items
        self.pendingIds = pendingIds
    }
}

/// Resolved map coordinates for a calendar event (either stored directly on the event or matched
/// offline against cached `SavedPlace` records).
public struct ResolvedEventLocation: Sendable, Equatable {
    public let lat: Double
    public let lng: Double
    public let title: String
    public let address: String
    public let fromSavedPlace: Bool

    public init(lat: Double, lng: Double, title: String, address: String, fromSavedPlace: Bool) {
        self.lat = lat
        self.lng = lng
        self.title = title
        self.address = address
        self.fromSavedPlace = fromSavedPlace
    }
}

/// Pure offline-first caching, windowing, and optimistic queue-overlay logic for iOS Calendar and Map & Places.
public enum CompanionOfflineCalendarMapsLogic: Sendable {
    public static let offlineEventLimit = 1000
    public static let offlineReminderLimit = 500

    /// Returns a deterministic 4-month UTC window (`[monthStart - 1m, monthStart + 3m)`) so the
    /// `QuerySnapshotCache` SQLite key stays stable across relaunches, offline mode, and timezone
    /// changes while traveling.
    public static func offlineEventsWindow(referenceDate: Date = Date()) -> (start: Date, end: Date) {
        let w = ccCompOfflineEventsWindowUtc(referenceEpochSecs: referenceDate.timeIntervalSince1970)
        return (
            Date(timeIntervalSince1970: TimeInterval(w.startEpochSecs)),
            Date(timeIntervalSince1970: TimeInterval(w.endEpochSecs))
        )
    }

    /// Canonical `GET /calendar/events` request cached in `QueryStore` / `QuerySnapshotCache` for offline Calendar & Maps.
    public static func offlineEventsRequest(referenceDate: Date = Date()) -> APIRequest<CalendarEventListResponse> {
        let w = ccCompOfflineEventsWindowUtc(referenceEpochSecs: referenceDate.timeIntervalSince1970)
        return CalendarAPI.listEvents(
            start: w.startIso,
            end: w.endIso,
            limit: offlineEventLimit
        )
    }

    /// Fallback request key for the previous month in case the device went offline right before a month boundary.
    public static func previousMonthEventsRequest(referenceDate: Date = Date()) -> APIRequest<CalendarEventListResponse> {
        let w = ccCompPreviousMonthEventsWindowUtc(referenceEpochSecs: referenceDate.timeIntervalSince1970)
        return CalendarAPI.listEvents(
            start: w.startIso,
            end: w.endIso,
            limit: offlineEventLimit
        )
    }

    /// Canonical `GET /calendar/reminders` request cached for offline use.
    public static func offlineRemindersRequest() -> APIRequest<CalendarReminderListResponse> {
        CalendarAPI.listReminders(limit: offlineReminderLimit)
    }

    /// Canonical `GET /calendar/places` request cached for offline use.
    public static func offlinePlacesRequest() -> APIRequest<SavedPlaceListResponse> {
        CalendarAPI.listPlaces()
    }

    /// Canonical `GET /calendar/sources` request cached for offline use.
    public static func offlineSourcesRequest() -> APIRequest<CalendarSourceListResponse> {
        CalendarAPI.listSources()
    }

    // MARK: - Client-Side Date Slicing

    /// Filters events overlapping the selected Day, Week, or Upcoming (14-day) window.
    public static func events(
        in allEvents: [CalendarEvent],
        range: CompanionAgendaRange,
        anchorDate: Date,
        calendar: Calendar = .current
    ) -> [CalendarEvent] {
        let dayStart = calendar.startOfDay(for: anchorDate)
        let windowStart: Date
        let windowEnd: Date

        switch range {
        case .day:
            windowStart = dayStart
            windowEnd = calendar.date(byAdding: .day, value: 1, to: dayStart) ?? dayStart.addingTimeInterval(86_400)
        case .week:
            let weekInterval = calendar.dateInterval(of: .weekOfYear, for: anchorDate)
            windowStart = weekInterval?.start ?? dayStart
            windowEnd = calendar.date(byAdding: .day, value: 7, to: windowStart) ?? windowStart.addingTimeInterval(7 * 86_400)
        case .upcoming:
            windowStart = dayStart
            windowEnd = calendar.date(byAdding: .day, value: 14, to: dayStart) ?? dayStart.addingTimeInterval(14 * 86_400)
        }

        return filterEvents(allEvents, overlappingStart: windowStart, end: windowEnd)
    }

    /// Filters events occurring on `date` (used by Map & Places day itinerary).
    public static func eventsOnDay(
        _ allEvents: [CalendarEvent],
        date: Date,
        calendar: Calendar = .current
    ) -> [CalendarEvent] {
        events(in: allEvents, range: .day, anchorDate: date, calendar: calendar)
    }

    private static func filterEvents(
        _ allEvents: [CalendarEvent],
        overlappingStart windowStart: Date,
        end windowEnd: Date
    ) -> [CalendarEvent] {
        let inputs = allEvents.map {
            CcCompEventSliceInput(
                id: $0.id,
                title: $0.title,
                startAt: $0.startAt,
                endAt: $0.endAt,
                allDay: $0.allDay
            )
        }
        let indices = ccCompFilterEventsOverlapping(
            events: inputs,
            windowStartEpoch: windowStart.timeIntervalSince1970,
            windowEndEpoch: windowEnd.timeIntervalSince1970
        )
        return indices.map { allEvents[Int($0)] }
    }

    // MARK: - Offline Queue Overlay Projections

    /// Projects queued offline event creations, updates, and deletions onto the cached event list.
    public static func applyEventOverlay(
        cached: [CalendarEvent],
        queue: [OfflineQueuedAction]
    ) -> OfflineOverlayResult<CalendarEvent> {
        var result = cached
        var pendingIds: Set<String> = []

        for action in queue {
            switch action {
            case .createCalendarEvent(_, let localId, let payload, let createdAt):
                let ts = CalendarLogic.isoString(from: createdAt)
                let synthesized = CalendarEvent(
                    id: localId,
                    sourceId: payload.sourceId,
                    externalId: payload.externalId ?? "",
                    calendarName: payload.calendarName ?? "Calendar",
                    calendarColor: payload.calendarColor ?? "#6366F1",
                    title: payload.title,
                    notes: payload.notes ?? "",
                    location: payload.location ?? "",
                    locationTitle: payload.locationTitle ?? "",
                    locationLat: payload.locationLat,
                    locationLng: payload.locationLng,
                    url: payload.url ?? "",
                    startAt: payload.startAt,
                    endAt: payload.endAt,
                    allDay: payload.allDay,
                    timezone: payload.timezone ?? TimeZone.current.identifier,
                    status: payload.status ?? "confirmed",
                    attendees: payload.attendees ?? [],
                    recurrenceRule: payload.recurrenceRule ?? "",
                    createdAt: ts,
                    updatedAt: ts
                )
                if let idx = result.firstIndex(where: { $0.id == localId }) {
                    result[idx] = synthesized
                } else {
                    result.append(synthesized)
                }
                pendingIds.insert(localId)

            case .updateCalendarEvent(_, let eventId, _, let payload, let createdAt):
                guard let idx = result.firstIndex(where: { $0.id == eventId }) else { continue }
                var ev = result[idx]
                if let v = payload.calendarName { ev.calendarName = v }
                if let v = payload.calendarColor { ev.calendarColor = v }
                if let v = payload.title { ev.title = v }
                if let v = payload.notes { ev.notes = v }
                if let v = payload.location { ev.location = v }
                if let v = payload.locationTitle { ev.locationTitle = v }
                if payload.clearCoords == true {
                    ev.locationLat = nil
                    ev.locationLng = nil
                } else {
                    if let v = payload.locationLat { ev.locationLat = v }
                    if let v = payload.locationLng { ev.locationLng = v }
                }
                if let v = payload.url { ev.url = v }
                if let v = payload.startAt { ev.startAt = v }
                if let v = payload.endAt { ev.endAt = v }
                if let v = payload.allDay { ev.allDay = v }
                if let v = payload.timezone { ev.timezone = v }
                if let v = payload.status { ev.status = v }
                if let v = payload.attendees { ev.attendees = v }
                if let v = payload.recurrenceRule { ev.recurrenceRule = v }
                ev.updatedAt = CalendarLogic.isoString(from: createdAt)
                result[idx] = ev
                pendingIds.insert(eventId)

            case .deleteCalendarEvent(_, let eventId, _, _):
                result.removeAll { $0.id == eventId }
                pendingIds.remove(eventId)

            default:
                break
            }
        }

        let sortedIndices = ccCompSortEventOverlayIndices(
            events: result.map {
                CcCompEventSliceInput(
                    id: $0.id,
                    title: $0.title,
                    startAt: $0.startAt,
                    endAt: $0.endAt,
                    allDay: $0.allDay
                )
            }
        )
        let sorted = sortedIndices.map { result[Int($0)] }
        return OfflineOverlayResult(items: sorted, pendingIds: pendingIds)
    }

    /// Projects queued offline reminder creations, edits/completions, and deletions onto cached reminders.
    public static func applyReminderOverlay(
        cached: [CalendarReminder],
        queue: [OfflineQueuedAction]
    ) -> OfflineOverlayResult<CalendarReminder> {
        var result = cached
        var pendingIds: Set<String> = []

        for action in queue {
            switch action {
            case .createCalendarReminder(_, let localId, let payload, let createdAt):
                let ts = CalendarLogic.isoString(from: createdAt)
                let synthesized = CalendarReminder(
                    id: localId,
                    sourceId: payload.sourceId,
                    externalId: payload.externalId ?? "",
                    listName: payload.listName ?? "Reminders",
                    title: payload.title,
                    notes: payload.notes ?? "",
                    dueAt: payload.dueAt,
                    priority: payload.priority,
                    completed: payload.completed,
                    completedAt: payload.completed ? ts : nil,
                    createdAt: ts,
                    updatedAt: ts
                )
                if let idx = result.firstIndex(where: { $0.id == localId }) {
                    result[idx] = synthesized
                } else {
                    result.append(synthesized)
                }
                pendingIds.insert(localId)

            case .updateCalendarReminder(_, let reminderId, _, let payload, let createdAt):
                guard let idx = result.firstIndex(where: { $0.id == reminderId }) else { continue }
                var rem = result[idx]
                let ts = CalendarLogic.isoString(from: createdAt)
                if let v = payload.listName { rem.listName = v }
                if let v = payload.title { rem.title = v }
                if let v = payload.notes { rem.notes = v }
                if payload.clearDue == true {
                    rem.dueAt = nil
                } else if let v = payload.dueAt {
                    rem.dueAt = v
                }
                if let v = payload.priority { rem.priority = v }
                if let completed = payload.completed {
                    rem.completed = completed
                    rem.completedAt = completed ? ts : nil
                }
                rem.updatedAt = ts
                result[idx] = rem
                pendingIds.insert(reminderId)

            case .deleteCalendarReminder(_, let reminderId, _, _):
                result.removeAll { $0.id == reminderId }
                pendingIds.remove(reminderId)

            default:
                break
            }
        }

        return OfflineOverlayResult(items: result, pendingIds: pendingIds)
    }

    /// Projects queued offline saved-place upserts and deletions onto cached saved places.
    public static func applyPlaceOverlay(
        cached: [SavedPlace],
        queue: [OfflineQueuedAction]
    ) -> OfflineOverlayResult<SavedPlace> {
        var result = cached
        var pendingIds: Set<String> = []

        for action in queue {
            switch action {
            case .upsertSavedPlace(let id, let localId, let payload, let createdAt):
                let targetId = payload.id ?? localId ?? "\(OfflineActionQueue.localIdPrefix)place-\(id.uuidString.lowercased())"
                let ts = CalendarLogic.isoString(from: createdAt)
                let synthesized = SavedPlace(
                    id: targetId,
                    label: payload.label,
                    kind: payload.kind,
                    locationTitle: payload.locationTitle ?? "",
                    address: payload.address ?? "",
                    lat: payload.lat,
                    lng: payload.lng,
                    activeFrom: payload.activeFrom,
                    activeTo: payload.activeTo,
                    notes: payload.notes ?? "",
                    createdAt: ts,
                    updatedAt: ts
                )
                if let idx = result.firstIndex(where: { $0.id == targetId }) {
                    var updated = synthesized
                    updated.workspaceId = result[idx].workspaceId
                    updated.userId = result[idx].userId
                    updated.createdAt = result[idx].createdAt.isEmpty ? ts : result[idx].createdAt
                    result[idx] = updated
                } else {
                    result.append(synthesized)
                }
                pendingIds.insert(targetId)

            case .deleteSavedPlace(_, let placeId, _, _):
                result.removeAll { $0.id == placeId }
                pendingIds.remove(placeId)

            default:
                break
            }
        }

        return OfflineOverlayResult(
            items: SavedPlaceMatcher.sortedForQuickPick(result),
            pendingIds: pendingIds
        )
    }

    // MARK: - Offline Map Location Resolution

    /// Resolves map coordinates for a calendar event, falling back offline to an exact cached
    /// `SavedPlace` match when the event references a known place label/alias without explicit coords.
    public static func resolveLocation(
        for event: CalendarEvent,
        places: [SavedPlace]
    ) -> ResolvedEventLocation? {
        let rawLocation = event.location.trimmingCharacters(in: .whitespacesAndNewlines)
        let isVirtual = !rawLocation.isEmpty && MapAnchorLogic.isVirtualLocation(rawLocation)
        guard let resolved = ccCompResolveEventLocation(
            eventTitle: event.title,
            location: event.location,
            locationTitle: event.locationTitle,
            locationLat: event.locationLat,
            locationLng: event.locationLng,
            isVirtual: isVirtual,
            places: places.map {
                CcCompSavedPlaceInput(
                    label: $0.label,
                    kind: $0.kind,
                    locationTitle: $0.locationTitle,
                    address: $0.address,
                    lat: $0.lat,
                    lng: $0.lng
                )
            }
        ) else {
            return nil
        }
        return ResolvedEventLocation(
            lat: resolved.lat,
            lng: resolved.lng,
            title: resolved.title,
            address: resolved.address,
            fromSavedPlace: resolved.fromSavedPlace
        )
    }
}
