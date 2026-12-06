import Foundation

/// Agenda window options for the iOS Companion Calendar screen, sliced client-side from the cached
/// offline events snapshot so navigating days and weeks works with zero network calls.
public enum CompanionAgendaRange: String, CaseIterable, Sendable, Equatable, Hashable {
    case day
    case week
    case upcoming

    public var label: String {
        switch self {
        case .day: return "Day"
        case .week: return "Week"
        case .upcoming: return "Upcoming"
        }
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
        var utc = Calendar(identifier: .gregorian)
        utc.timeZone = TimeZone(secondsFromGMT: 0) ?? .gmt
        let comps = utc.dateComponents([.year, .month], from: referenceDate)
        let monthStart = utc.date(from: DateComponents(year: comps.year, month: comps.month, day: 1)) ?? referenceDate
        let start = utc.date(byAdding: .month, value: -1, to: monthStart) ?? monthStart.addingTimeInterval(-31 * 86_400)
        let end = utc.date(byAdding: .month, value: 3, to: monthStart) ?? monthStart.addingTimeInterval(92 * 86_400)
        return (start, end)
    }

    /// Canonical `GET /calendar/events` request cached in `QueryStore` / `QuerySnapshotCache` for offline Calendar & Maps.
    public static func offlineEventsRequest(referenceDate: Date = Date()) -> APIRequest<CalendarEventListResponse> {
        let window = offlineEventsWindow(referenceDate: referenceDate)
        return CalendarAPI.listEvents(
            start: CalendarLogic.isoString(from: window.start),
            end: CalendarLogic.isoString(from: window.end),
            limit: offlineEventLimit
        )
    }

    /// Fallback request key for the previous month in case the device went offline right before a month boundary.
    public static func previousMonthEventsRequest(referenceDate: Date = Date()) -> APIRequest<CalendarEventListResponse> {
        var utc = Calendar(identifier: .gregorian)
        utc.timeZone = TimeZone(secondsFromGMT: 0) ?? .gmt
        let prevRef = utc.date(byAdding: .month, value: -1, to: referenceDate) ?? referenceDate.addingTimeInterval(-31 * 86_400)
        return offlineEventsRequest(referenceDate: prevRef)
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
        allEvents
            .filter { ev in
                guard let evStart = APIDate.parse(ev.startAt) else { return false }
                let parsedEnd = APIDate.parse(ev.endAt)
                let evEnd: Date
                if let parsedEnd, parsedEnd > evStart {
                    evEnd = parsedEnd
                } else {
                    evEnd = evStart.addingTimeInterval(1)
                }
                return evStart < windowEnd && evEnd > windowStart
            }
            .sorted { lhs, rhs in
                if lhs.allDay != rhs.allDay {
                    return lhs.allDay && !rhs.allDay
                }
                let lt = APIDate.epoch(lhs.startAt)
                let rt = APIDate.epoch(rhs.startAt)
                if lt != rt { return lt < rt }
                return lhs.title.localizedCaseInsensitiveCompare(rhs.title) == .orderedAscending
            }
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

        result.sort { lhs, rhs in
            let lt = APIDate.epoch(lhs.startAt)
            let rt = APIDate.epoch(rhs.startAt)
            if lt != rt { return lt < rt }
            let cmp = lhs.title.localizedCaseInsensitiveCompare(rhs.title)
            if cmp != .orderedSame { return cmp == .orderedAscending }
            return lhs.id < rhs.id
        }

        return OfflineOverlayResult(items: result, pendingIds: pendingIds)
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
        if let lat = event.locationLat, let lng = event.locationLng {
            let title = event.locationTitle.trimmingCharacters(in: .whitespacesAndNewlines)
            let address = event.location.trimmingCharacters(in: .whitespacesAndNewlines)
            return ResolvedEventLocation(
                lat: lat,
                lng: lng,
                title: title.isEmpty ? (address.isEmpty ? event.title : address) : title,
                address: address,
                fromSavedPlace: false
            )
        }
        let rawLocation = event.location.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !rawLocation.isEmpty, !MapAnchorLogic.isVirtualLocation(rawLocation) else {
            return nil
        }
        if let matched = SavedPlaceMatcher.exactMatch(for: rawLocation, in: places) {
            let title = matched.locationTitle.trimmingCharacters(in: .whitespacesAndNewlines)
            return ResolvedEventLocation(
                lat: matched.lat,
                lng: matched.lng,
                title: title.isEmpty ? matched.label : title,
                address: matched.address.isEmpty ? matched.label : matched.address,
                fromSavedPlace: true
            )
        }
        return nil
    }
}
