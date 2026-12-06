import Foundation
import XCTest
@testable import VesperCore

final class OfflineCalendarMapsQueueTests: XCTestCase {
    private func makeTempQueueURL() -> URL {
        FileManager.default.temporaryDirectory
            .appendingPathComponent("vesper-offline-cal-tests-\(UUID().uuidString)", isDirectory: true)
            .appendingPathComponent("offline-queue.json")
    }

    private func makeClient(
        handler: @escaping @Sendable (URLRequest) async throws -> (Int, Data)
    ) -> APIClient {
        APIClient(
            baseURL: URL(string: "https://127.0.0.1:8443")!,
            auth: .bearer("test-token"),
            transport: { req in
                let (status, data) = try await handler(req)
                let resp = HTTPURLResponse(
                    url: req.url!,
                    statusCode: status,
                    httpVersion: "HTTP/1.1",
                    headerFields: ["Content-Type": "application/json"]
                )!
                return (data, resp)
            }
        )
    }

    @MainActor
    func testCalendarEventCreateUpdateCoalesceAndDeleteCancellation() {
        let url = makeTempQueueURL()
        let queue = OfflineActionQueue(fileURL: url)

        let created = queue.enqueueCreateCalendarEvent(
            CreateCalendarEventBody(
                calendarName: "Personal",
                title: "Dentist",
                location: "Downtown",
                startAt: "2026-12-10T16:00:00Z",
                endAt: "2026-12-10T17:00:00Z"
            ),
            localId: "local-event-1"
        )
        XCTAssertEqual(queue.pendingCount, 1)
        XCTAssertEqual(created.kindLabel, "New Event")
        XCTAssertEqual(created.category, .calendar)

        // Updating a locally created event coalesces directly into the create payload.
        _ = queue.enqueueUpdateCalendarEvent(
            eventId: "local-event-1",
            title: "Dentist",
            payload: UpdateCalendarEventBody(title: "Dentist (Rescheduled)", notes: "Bring insurance card")
        )
        XCTAssertEqual(queue.pendingCount, 1)
        if case .createCalendarEvent(_, let lid, let body, _) = queue.items[0] {
            XCTAssertEqual(lid, "local-event-1")
            XCTAssertEqual(body.title, "Dentist (Rescheduled)")
            XCTAssertEqual(body.notes, "Bring insurance card")
        } else {
            XCTFail("Expected coalesced createCalendarEvent")
        }

        // Deleting an unsynced local event cancels its creation cleanly with nothing left to send.
        let deleteAction = queue.enqueueDeleteCalendarEvent(eventId: "local-event-1", title: "Dentist")
        XCTAssertNil(deleteAction)
        XCTAssertEqual(queue.pendingCount, 0)

        // Multiple updates on a server event coalesce into one PATCH; deleting drops the PATCH and queues DELETE.
        _ = queue.enqueueUpdateCalendarEvent(
            eventId: "srv-ev-1",
            title: "Lunch",
            payload: UpdateCalendarEventBody(location: "Cafe A")
        )
        _ = queue.enqueueUpdateCalendarEvent(
            eventId: "srv-ev-1",
            title: "Lunch",
            payload: UpdateCalendarEventBody(notes: "Patio table")
        )
        XCTAssertEqual(queue.pendingCount, 1)
        if case .updateCalendarEvent(_, let eid, _, let body, _) = queue.items[0] {
            XCTAssertEqual(eid, "srv-ev-1")
            XCTAssertEqual(body.location, "Cafe A")
            XCTAssertEqual(body.notes, "Patio table")
        } else {
            XCTFail("Expected coalesced updateCalendarEvent")
        }

        let serverDel = queue.enqueueDeleteCalendarEvent(eventId: "srv-ev-1", title: "Lunch")
        XCTAssertNotNil(serverDel)
        XCTAssertEqual(queue.pendingCount, 1)
        if case .deleteCalendarEvent(_, let eid, _, _) = queue.items[0] {
            XCTAssertEqual(eid, "srv-ev-1")
        } else {
            XCTFail("Expected deleteCalendarEvent")
        }
    }

    @MainActor
    func testReminderAndPlaceCoalescingAndPersistence() {
        let url = makeTempQueueURL()
        let q1 = OfflineActionQueue(fileURL: url)

        _ = q1.enqueueCreateCalendarReminder(
            CreateCalendarReminderBody(listName: "Errands", title: "Buy milk", priority: 1),
            localId: "local-reminder-1"
        )
        _ = q1.enqueueUpdateCalendarReminder(
            reminderId: "local-reminder-1",
            title: "Buy milk",
            payload: UpdateCalendarReminderBody(completed: true)
        )
        XCTAssertEqual(q1.pendingCount, 1)
        if case .createCalendarReminder(_, _, let body, _) = q1.items[0] {
            XCTAssertTrue(body.completed)
        } else {
            XCTFail("Expected coalesced reminder create")
        }

        _ = q1.enqueueUpsertSavedPlace(
            UpsertSavedPlaceBody(label: "Hotel", kind: "stay", address: "123 Main St", lat: 45.52, lng: -122.68),
            localId: "local-place-1"
        )
        _ = q1.enqueueUpsertSavedPlace(
            UpsertSavedPlaceBody(id: "local-place-1", label: "Hotel Downtown", kind: "stay", address: "123 Main St", lat: 45.52, lng: -122.68)
        )
        XCTAssertEqual(q1.pendingCount, 2)

        // Reload from disk and confirm full persistence.
        let q2 = OfflineActionQueue(fileURL: url)
        XCTAssertEqual(q2.pendingCount, 2)
        XCTAssertEqual(q2.items[1].summary, "Hotel Downtown")
        if case .upsertSavedPlace(_, let lid, let body, _) = q2.items[1] {
            XCTAssertEqual(lid, "local-place-1")
            XCTAssertNil(body.id)
        } else {
            XCTFail("Expected coalesced upsertSavedPlace")
        }

        // Deleting local place cancels its create.
        XCTAssertNil(q2.enqueueDeleteSavedPlace(placeId: "local-place-1", label: "Hotel Downtown"))
        XCTAssertEqual(q2.pendingCount, 1)
    }

    @MainActor
    func testFlushReplaysCalendarReminderAndPlaceMutationsAndRemapsLocalIDs() async {
        let url = makeTempQueueURL()
        let queue = OfflineActionQueue(fileURL: url)

        _ = queue.enqueueCreateCalendarEvent(
            CreateCalendarEventBody(
                title: "Flight Home",
                startAt: "2026-12-12T18:00:00Z",
                endAt: "2026-12-12T21:00:00Z"
            ),
            localId: "local-event-abc"
        )
        _ = queue.enqueueCreateCalendarReminder(
            CreateCalendarReminderBody(title: "Pack charger"),
            localId: "local-rem-abc"
        )
        _ = queue.enqueueUpsertSavedPlace(
            UpsertSavedPlaceBody(label: "PDX Airport", kind: "saved", address: "7000 NE Airport Way", lat: 45.589, lng: -122.595),
            localId: "local-place-abc"
        )
        _ = queue.enqueueUpdateCalendarEvent(
            eventId: "srv-existing-1",
            title: "Standup",
            payload: UpdateCalendarEventBody(notes: "Moved to 10am")
        )
        _ = queue.enqueueDeleteCalendarReminder(reminderId: "srv-rem-old", title: "Old task")

        let recorded = LockedArray<(String, String)>()
        let client = makeClient { req in
            let method = req.httpMethod ?? "GET"
            let path = req.url?.path ?? ""
            recorded.append((method, path))

            if method == "POST" && path == "/api/v1/calendar/events" {
                let ev = CalendarEvent(
                    id: "srv-created-ev-1",
                    title: "Flight Home",
                    startAt: "2026-12-12T18:00:00Z",
                    endAt: "2026-12-12T21:00:00Z"
                )
                return (201, try JSONEncoder().encode(ev))
            }
            if method == "POST" && path == "/api/v1/calendar/reminders" {
                let rem = CalendarReminder(id: "srv-created-rem-1", title: "Pack charger")
                return (201, try JSONEncoder().encode(rem))
            }
            if method == "POST" && path == "/api/v1/calendar/places" {
                let place = SavedPlace(id: "srv-created-place-1", label: "PDX Airport", lat: 45.589, lng: -122.595)
                return (200, try JSONEncoder().encode(place))
            }
            if method == "PATCH" && path == "/api/v1/calendar/events/srv-existing-1" {
                let ev = CalendarEvent(id: "srv-existing-1", title: "Standup", notes: "Moved to 10am")
                return (200, try JSONEncoder().encode(ev))
            }
            if method == "DELETE" && path == "/api/v1/calendar/reminders/srv-rem-old" {
                return (204, Data())
            }
            return (404, Data())
        }

        let flushed = await queue.flush(using: client)
        XCTAssertEqual(flushed, 5)
        XCTAssertEqual(queue.pendingCount, 0)
        XCTAssertNotNil(queue.lastSyncedAt)
        XCTAssertNil(queue.lastFlushError)

        let calls = recorded.snapshot()
        XCTAssertEqual(calls.map(\.0), ["POST", "POST", "POST", "PATCH", "DELETE"])
        XCTAssertEqual(calls.map(\.1), [
            "/api/v1/calendar/events",
            "/api/v1/calendar/reminders",
            "/api/v1/calendar/places",
            "/api/v1/calendar/events/srv-existing-1",
            "/api/v1/calendar/reminders/srv-rem-old",
        ])
    }

    @MainActor
    func testFlushStopsOnTransientErrorAndDropsPermanent4xx() async {
        let url = makeTempQueueURL()
        let queue = OfflineActionQueue(fileURL: url)

        _ = queue.enqueueDeleteCalendarEvent(eventId: "already-gone-404", title: "Ghost")
        _ = queue.enqueueUpdateCalendarEvent(
            eventId: "srv-ev-2",
            title: "Keep me",
            payload: UpdateCalendarEventBody(title: "Still queued")
        )

        let client = makeClient { req in
            let path = req.url?.path ?? ""
            if path.contains("already-gone-404") {
                return (404, Data("{\"error\":\"not found\"}".utf8))
            }
            throw URLError(.notConnectedToInternet)
        }

        let flushed = await queue.flush(using: client)
        XCTAssertEqual(flushed, 0)
        // The 404 item was dropped so it doesn't poison the queue; the second item stayed queued!
        XCTAssertEqual(queue.pendingCount, 1)
        XCTAssertEqual(queue.items[0].summary, "Still queued")
    }

    func testOverlayProjectionsApplyCreatesUpdatesAndDeletes() {
        let cachedEvents = [
            CalendarEvent(
                id: "ev-1",
                title: "Morning Sync",
                location: "Office",
                startAt: "2026-12-10T17:00:00Z",
                endAt: "2026-12-10T17:30:00Z"
            ),
            CalendarEvent(
                id: "ev-2",
                title: "Cancel Me",
                startAt: "2026-12-10T19:00:00Z",
                endAt: "2026-12-10T20:00:00Z"
            ),
        ]
        let queue: [OfflineQueuedAction] = [
            .updateCalendarEvent(
                id: UUID(),
                eventId: "ev-1",
                title: "Morning Sync",
                payload: UpdateCalendarEventBody(title: "Morning Sync (Updated)", notes: "Offline note"),
                createdAt: Date()
            ),
            .deleteCalendarEvent(id: UUID(), eventId: "ev-2", title: "Cancel Me", createdAt: Date()),
            .createCalendarEvent(
                id: UUID(),
                localId: "local-ev-3",
                payload: CreateCalendarEventBody(
                    title: "Coffee Walk",
                    location: "Home",
                    startAt: "2026-12-10T15:00:00Z",
                    endAt: "2026-12-10T15:30:00Z"
                ),
                createdAt: Date()
            ),
        ]

        let projected = CompanionOfflineCalendarMapsLogic.applyEventOverlay(cached: cachedEvents, queue: queue)
        XCTAssertEqual(projected.items.map(\.id), ["local-ev-3", "ev-1"])
        XCTAssertEqual(projected.items[1].title, "Morning Sync (Updated)")
        XCTAssertEqual(projected.items[1].notes, "Offline note")
        XCTAssertEqual(projected.pendingIds, ["local-ev-3", "ev-1"])

        // Offline saved place matching resolves event coordinates when location matches a saved place.
        let cachedPlaces = [
            SavedPlace(id: "p-home", label: "Home", kind: "home", address: "100 Oak St", lat: 45.52, lng: -122.68)
        ]
        let resolved = CompanionOfflineCalendarMapsLogic.resolveLocation(for: projected.items[0], places: cachedPlaces)
        XCTAssertEqual(resolved?.lat, 45.52)
        XCTAssertEqual(resolved?.lng, -122.68)
        XCTAssertEqual(resolved?.fromSavedPlace, true)
    }

    func testReminderAndPlaceOverlaysAndOfflineErrorClassification() {
        let cachedReminders = [
            CalendarReminder(id: "r-1", title: "Call vet", dueAt: "2026-12-10T18:00:00Z", completed: false),
            CalendarReminder(id: "r-2", title: "Remove me", completed: false),
        ]
        let remQueue: [OfflineQueuedAction] = [
            .updateCalendarReminder(
                id: UUID(),
                reminderId: "r-1",
                title: "Call vet",
                payload: UpdateCalendarReminderBody(clearDue: true, completed: true),
                createdAt: Date()
            ),
            .deleteCalendarReminder(id: UUID(), reminderId: "r-2", title: "Remove me", createdAt: Date()),
            .createCalendarReminder(
                id: UUID(),
                localId: "local-r-3",
                payload: CreateCalendarReminderBody(listName: "Travel", title: "Download boarding pass", priority: 1),
                createdAt: Date()
            ),
        ]
        let remOverlay = CompanionOfflineCalendarMapsLogic.applyReminderOverlay(cached: cachedReminders, queue: remQueue)
        XCTAssertEqual(Set(remOverlay.items.map(\.id)), ["r-1", "local-r-3"])
        let updatedR1 = remOverlay.items.first { $0.id == "r-1" }
        XCTAssertEqual(updatedR1?.completed, true)
        XCTAssertNil(updatedR1?.dueAt)
        XCTAssertEqual(remOverlay.pendingIds, ["r-1", "local-r-3"])

        let cachedPlaces = [
            SavedPlace(id: "p-1", label: "Work", kind: "work", address: "500 Broadway", lat: 45.51, lng: -122.67),
            SavedPlace(id: "p-2", label: "Old Cafe", kind: "saved", address: "12 Elm", lat: 45.50, lng: -122.66),
        ]
        let placeQueue: [OfflineQueuedAction] = [
            .upsertSavedPlace(
                id: UUID(),
                localId: "local-p-3",
                payload: UpsertSavedPlaceBody(label: "Home", kind: "home", address: "100 Oak", lat: 45.52, lng: -122.68),
                createdAt: Date()
            ),
            .deleteSavedPlace(id: UUID(), placeId: "p-2", label: "Old Cafe", createdAt: Date()),
        ]
        let placeOverlay = CompanionOfflineCalendarMapsLogic.applyPlaceOverlay(cached: cachedPlaces, queue: placeQueue)
        XCTAssertEqual(placeOverlay.items.map(\.label), ["Home", "Work"])
        XCTAssertEqual(placeOverlay.pendingIds, ["local-p-3"])

        XCTAssertTrue(OfflineActionQueue.shouldQueueOffline(for: APIError.unreachable))
        XCTAssertTrue(OfflineActionQueue.shouldQueueOffline(for: APIError.timeout))
        XCTAssertTrue(OfflineActionQueue.shouldQueueOffline(for: APIError.http(status: 503, message: "unavailable")))
        XCTAssertFalse(OfflineActionQueue.shouldQueueOffline(for: APIError.http(status: 400, message: "bad request")))
        XCTAssertTrue(OfflineActionQueue.shouldQueueOffline(for: URLError(.notConnectedToInternet)))
    }

    func testOfflineWindowStabilityAndDaySlicing() {
        var utc = Calendar(identifier: .gregorian)
        utc.timeZone = TimeZone(secondsFromGMT: 0)!
        let d1 = utc.date(from: DateComponents(year: 2026, month: 12, day: 5, hour: 10))!
        let d2 = utc.date(from: DateComponents(year: 2026, month: 12, day: 28, hour: 22))!

        // Both dates in December produce the exact same cache key for reliable offline SQLite hits.
        let req1 = CompanionOfflineCalendarMapsLogic.offlineEventsRequest(referenceDate: d1)
        let req2 = CompanionOfflineCalendarMapsLogic.offlineEventsRequest(referenceDate: d2)
        XCTAssertEqual(req1.key, req2.key)

        let evToday = CalendarEvent(id: "1", title: "Today", startAt: "2026-12-05T15:00:00Z", endAt: "2026-12-05T16:00:00Z")
        let evNextWeek = CalendarEvent(id: "2", title: "Next Week", startAt: "2026-12-12T15:00:00Z", endAt: "2026-12-12T16:00:00Z")
        let evLater = CalendarEvent(id: "3", title: "Next Month", startAt: "2027-01-10T15:00:00Z", endAt: "2027-01-10T16:00:00Z")

        let dayEvents = CompanionOfflineCalendarMapsLogic.events(
            in: [evToday, evNextWeek, evLater],
            range: .day,
            anchorDate: d1,
            calendar: utc
        )
        XCTAssertEqual(dayEvents.map(\.id), ["1"])

        let upcomingEvents = CompanionOfflineCalendarMapsLogic.events(
            in: [evToday, evNextWeek, evLater],
            range: .upcoming,
            anchorDate: d1,
            calendar: utc
        )
        XCTAssertEqual(upcomingEvents.map(\.id), ["1", "2"])
    }

    func testCalendarAndMapsDeepLinks() {
        XCTAssertEqual(DeepLinks.parse("vesper://calendar"), .ok(.navigate(path: "/calendar")))
        XCTAssertEqual(DeepLinks.parse("vesper://maps"), .ok(.navigate(path: "/maps")))
        XCTAssertEqual(DeepLinks.hrefToVesperLink("/calendar"), "vesper://calendar")
        XCTAssertEqual(DeepLinks.hrefToVesperLink("/maps"), "vesper://maps")
    }
}

private final class LockedArray<Element: Sendable>: @unchecked Sendable {
    private let lock = NSLock()
    private var storage: [Element] = []

    func append(_ element: Element) {
        lock.lock()
        storage.append(element)
        lock.unlock()
    }

    func snapshot() -> [Element] {
        lock.lock()
        defer { lock.unlock() }
        return storage
    }
}
